#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

//! Kernel unparser unit tests for internal suspensions, prefix lengths, choice
//! dispatch, separator suppression, defaulting, and error classification.
//!
//! This test module exercises the internal invariants of `UnparserEngine` and its
//! supporting suspension, measurement, and group-dispatch helpers that cannot be
//! observed solely through coarse-grained schema round-trips. Each test function
//! targets a cluster of DFDL 1.0 edge cases across the unparse pipeline:
//!
//! - **Suspension and OVC resolution**: forward-reference suspension for
//!   `dfdl:outputValueCalc` (`OVC`), zero-suspension backward OVC fast paths,
//!   dependency-guided segment ordering (`order_ready_segments`), unordered
//!   sequence rollback/width-replay, sub-byte `write_bit_chunk` bit-order
//!   preservation, and idempotent variable writes after OVC evaluation
//!   (`execute_set_variables_after_ovc`).
//! - **Prefix-length framing**: sub-byte `LengthUnits::Bytes` padding with
//!   packed `PrefixLengthDescriptor` headers, nested `prefixIncludesPrefixLength`
//!   digit-carry propagation (`8 -> 11`), and single-prefix emission for nilled
//!   `NilKind::LogicalValue` elements.
//! - **Choice dispatch and defaulting**: `branch_can_be_empty` and
//!   `branch_matches_element` behavior over hidden `inputValueCalc` (`IVC`),
//!   visible `IVC`, hidden default arrays, required nillables without
//!   `useNilForDefault`, absent complex element defaulting, and
//!   `OccursCountKind::Expression` / `StopValue` / `Parsed` rules.
//! - **Length functions and error classification**: `dfdl:contentLength` vs.
//!   `dfdl:valueLength` over padded containers, prefixed strings, empty
//!   elements, and `LengthUnits::Bits` truncation, plus exact `DFDLErrorKind`
//!   distinctions between `SchemaDefinition`, `Unparse`, and `Validation`.
//!
//! # Architecture Role
//!
//! These tests sit inside `dfdl_core::kernel::unparser::tests` with crate-local
//! visibility (`pub(crate)`), allowing direct unit verification of internal
//! helpers such as `write_bit_chunk`, `order_ready_segments`,
//! `branch_can_be_empty`, `branch_matches_element`,
//! `execute_set_variables_after_ovc`, `measure_element_content_bits_ex`, and
//! `SemanticSchema::term_can_suspend_refined` alongside end-to-end
//! `UnparserEngine::unparse_document` runs.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Infoset and element representation states
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Element defaulting during unparsing
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — `dfdl:lengthKind` including `prefixed` and `explicit`
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) — Nillable elements and `dfdl:nilKind`
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — Separator suppression policy
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice branches and hidden groups
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc` and `dfdl:outputValueCalc`
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — DFDL length and property functions
//!
//! # Suspension Lifecycle & Replay Pipeline
//!
//! Forward-referencing `dfdl:outputValueCalc` (`OVC`) expressions and runtime
//! property expressions follow a two-phase deferred execution model:
//!
//! 1. **Static refinement (`term_can_suspend_refined`)**: `SemanticSchema`
//!    computes a `SuspensionPlan` per term. Backward-only OVCs (such as
//!    `{ ../a + 5 }`) mark `can_suspend_refined == false` and evaluate inline
//!    without suspension overhead.
//! 2. **Inline capture (`SuspendedOvc` / `DeferredSegment`)**: When a term
//!    cannot yet resolve its target value or length, `UnparserEngine` records
//!    the element's `InfosetPath`, `BitOrder`/`ByteOrder`, occurrence context,
//!    and a fixed or variable `assumed_ovc_bits` placeholder, then continues
//!    unparsing trailing sequence members into a buffered tail segment.
//! 3. **Dependency-guided scheduling (`order_ready_segments`)**: Once trailing
//!    elements materialize, pending segments are topologically partitioned into
//!    unblocked `ready` producers and `deferred` consumers so chained OVCs
//!    (`ovc_a -> ovc_b -> tail_box`) resolve in producer-before-consumer order.
//! 4. **Bit-exact splicing (`write_bit_chunk`)**: Resolved segments are spliced
//!    back into the primary `BitWriter` while preserving each chunk's original
//!    `BitOrder` (`LeastSignificantBitFirst` vs. `MostSignificantBitFirst`)
//!    across partial-byte boundaries.
//! 5. **Idempotent variable replay (`execute_set_variables_after_ovc`)**:
//!    `dfdl:setVariable` statements re-executed after OVC resolution permit
//!    matching coerced values on already-`Read` variables while rejecting
//!    conflicting mutations as `DFDLErrorKind::SchemaDefinition`.
//!
//! # Test Suite Structure
//!
//! - `test_wave_pu5a_suspensions_and_prefixes`: dynamic property error
//!   propagation, `ParseOnly` variable skipping, `write_bit_chunk`, unordered
//!   OVC rollback/replay, packed sub-byte prefix padding, nested prefix carry,
//!   nilled single-prefix emission, and dynamic escape errors.
//! - `test_wave_pu5a_defaulting_arrays_separators_and_choices`: absent complex
//!   defaulting, `Expression` default guards, `AnyEmpty` postfix separator
//!   suppression, choice emptiness/matching over hidden default arrays, empty
//!   `xs:int` errors, and unordered hidden element shadowing.
//! - `test_wave_pu5b_content_value_length_property_and_error_classification`:
//!   `dfdl:contentLength` vs. `dfdl:valueLength`, `dfdl:property('byteOrder')`,
//!   root namespace `Unparse` errors, static vs. dynamic escape/delimiter
//!   conflicts, `Expression` choice emptiness, and `occursStopValue` bytes.
//! - `test_wave_pu35_domain6_unparser`: `Parsed` validation counts,
//!   `LengthUnits::Bits` truncation, `NilKind::LiteralCharacter` measurement,
//!   hidden vs. visible IVC choice matching, and `execute_set_variables_after_ovc`.
//! - `test_wave4a_unparser_framing_val_len_defaults_ivc_and_suspend`: escaped
//!   `%%NL;` delimiters, binary-rep `dfdl:valueLength`, `NoValue` defaults
//!   under `evdp="none"`, absent IVC in unordered sequences, and dynamic
//!   `binaryFloatRep` suspension checks.
//! - `test_gate4_zero_suspension_backward_ovc_and_dependency_guided_chain`:
//!   zero-suspension backward OVC fast path and `order_ready_segments` over
//!   chained forward OVCs.
//!
//! # Error Classification Invariants
//!
//! Several tests in this module assert exact `DFDLErrorKind` variants rather
//! than generic failure because schema authors and TDML suites distinguish
//! compile/static errors from runtime unparse and validation failures:
//!
//! - `DFDLErrorKind::SchemaDefinition` (`SDE`): statically determinable errors
//!   such as colliding constant `escapeCharacter` vs. `separator`, or
//!   re-writing an already-`Read` DFDL variable with an inconsistent value.
//!   These must NOT be wrapped with an `"Unparse Error:"` prefix.
//! - `DFDLErrorKind::Unparse` (`UE`): runtime data/context failures such as
//!   missing dynamic property targets (`../bad_node`), runtime-evaluated
//!   delimiter conflicts (`{ '#' }`), root namespace mismatches against the
//!   infoset, missing required choice branches, or empty numeric elements.
//! - `DFDLErrorKind::Validation` (`VE`): schema facet/cardinality violations
//!   (such as `occurs 0 times, less than minOccurs 1` under
//!   `OccursCountKind::Parsed`) surfaced when `validation_mode != Off`.

use super::*;
#[allow(unused_imports)]
use alloc::boxed::Box;

    /// Verifies Wave PU5A suspension, dynamic property, bit-chunk, and prefix-length
    /// behaviors in the unparser kernel.
    ///
    /// # Scenarios Covered
    ///
    /// 1. **Dynamic decimal separator error (`P0-28`)**: A dynamic expression
    ///    `{ ../bad_node }` on `textStandardDecimalSeparator` fails with a
    ///    missing forward-dependency error instead of silently falling back or
    ///    hanging in suspension replay.
    /// 2. **`ParseOnly` variable skip (`P0-28`, `P1-39`)**: A `dfdl:setVariable`
    ///    targeting a `VariableDirection::ParseOnly` variable with a failing
    ///    expression (`1 div 0`) is skipped prior to expression evaluation during
    ///    unparsing.
    /// 3. **Bit-chunk `BitOrder` preservation (`P0-29`, `P1-44`)**:
    ///    `write_bit_chunk` unpacks a trailing 3-bit `LeastSignificantBitFirst`
    ///    fragment into a `MostSignificantBitFirst` `BitWriter` without
    ///    flipping bit significance (`0b101` remains `0x05` in the low 3 bits).
    /// 4. **Unordered sequence OVC suspension (`P0-29`)**: An unordered sequence
    ///    whose first schema member `ovc` forward-references sibling `val`
    ///    suspends `ovc`, unparses `val`, rolls back/replays width cleanly, and
    ///    emits `"42,42"`.
    /// 5. **Prefixed length edge cases (`P0-30`, `P1-43`)**:
    ///    - Sub-byte `LengthUnits::Bytes` content (`5` bits) rounds up to `1`
    ///      byte with `fillByte` padding and a `BinaryNumberRep::Packed`
    ///      prefix (`0x1F, 0xA8`).
    ///    - Nested text `prefixIncludesPrefixLength="yes"` carries a 1-digit
    ///      outer length (`8`) across the 2-digit boundary (`11`) because the
    ///      2-byte outer header itself adds to the reported length (`"211ABCDEFGH"`).
    ///    - Nilled prefixed element with `NilKind::LogicalValue` writes its
    ///      length prefix exactly once (`\x0299`).
    /// 6. **Dynamic `escapeCharacter` error (`P0-28`)**: A missing forward node
    ///    in a dynamic escape character expression propagates an unparse error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — Dynamic runtime property expressions
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) — `dfdl:setVariable` direction rules
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"` and `prefixIncludesPrefixLength`
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) — `dfdl:nilKind="logicalValue"`
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — `dfdl:sequenceKind="unordered"`
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:outputValueCalc` suspensions
    #[test]
    fn test_wave_pu5a_suspensions_and_prefixes() {
        use dfdl_core::schema::common::{CompiledEscapeScheme, PrefixLengthDescriptor};
        use dfdl_core::schema::types::{BinaryNumberRep, DfdlProp, EscapeKind, LengthKind, LengthUnits, NilKind, Representation, SequenceKind, TextJustification, TextPadKind};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

        // ---------------------------------------------------------------------
        // Case 1 (P0-28): Dynamic separator error propagation via
        // `eval_runtime_dfdl_prop`.
        //
        // Schema topology:
        //   /root (complex) -> s (sequence) -> item (xs:decimal, Text)
        //     └─ textStandardDecimalSeparator = { ../bad_node }
        //
        // Expected execution trace:
        //   1. `UnparserEngine` visits `/root` and `/root/item = 12.3`.
        //   2. `item` evaluates `textStandardDecimalSeparator` via `eval_runtime_dfdl_prop`.
        //   3. Path `../bad_node` resolves to `/bad_node`, which is missing from both
        //      the compiled schema and the infoset; `UnparserEngine` must fail instead
        //      of spinning indefinitely in suspension retries.
        // ---------------------------------------------------------------------
        let mut bs = SchemaBuilder::new();
        // Configure text representation for `item` so text-number decimal separator applies.
        let mut item_props = ResolvedProperties {
            representation: Representation::Text,
            ..Default::default()
        };
        // Attach a runtime expression pointing to a non-existent sibling node `../bad_node`.
        // During unparsing, `eval_runtime_dfdl_prop` must treat a missing target path as an
        // unparse/schema-context failure rather than spinning in suspension retries.
        item_props
            .text_number_extras_mut()
            .text_standard_decimal_separator_prop =
            DfdlProp::<String>::parse_str("{ ../bad_node }").unwrap();
        // Register the required scalar `xs:decimal` leaf `item` carrying the dynamic property.
        let dyn_sep_el = bs
            .add_term_with_props(
                dfdl_core::types::QName::local("item"),
                TermKind::Element(CompiledElement {
                    // Local element QName `item` inside sequence `s`.
                    name: dfdl_core::types::QName::local("item"),
                    // `DfdlSimpleType::Decimal` triggers `text_standard_decimal_separator_prop` lookup.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Decimal),
                    // Required scalar (`[1..1]`): must be unparsed directly from the infoset child.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable with no default so value formatting is always reached.
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        // Wrap `item` in a sequence `s` and complex root `root` so `../bad_node`
        // resolves relative to `/root` (one level up from `/root/item`).
        let bad_node_seq = bs
            .add_term(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    // Single-member ordered sequence containing `item`.
                    members: alloc::vec![dyn_sep_el],
                }),
            )
            .unwrap();
        // Complex root element owning sequence `s` (`minOccurs=1`, `maxOccurs=1`).
        let bs_root = bs
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName enclosing sequence `s`.
                    name: dfdl_core::types::QName::local("root"),
                    // Complex type pointing to sequence `s`.
                    type_ir: CompiledType::Complex(bad_node_seq),
                    // Scalar root occurrence bounds `[1..1]`.
                    min_occurs: 1,
                    // Upper bound matches scalar occurrence.
                    max_occurs: Some(1),
                    // Root element is non-nillable and carries no default.
                    is_nillable: false,
                    // Complex containers carry no simple default literal.
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize root and compile semantic schema (includes suspension planning).
        bs.set_root(bs_root);
        let bs_schema = bs.build_semantic().unwrap();
        // Populate `/root/item = Decimal("12.3")`; `bad_node` is absent from both schema and infoset.
        let mut bs_root_elem = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        bs_root_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("item"),
                // Decimal value `"12.3"` contains a decimal point requiring decimal-separator formatting.
                ElementState::Value(DfdlValue::Decimal("12.3".into())),
            )))
            .unwrap();
        // Initialize big-endian MSBF `BitWriter` backed by an in-memory `VecByteSink`.
        let mut w_bad = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: unparsing must fail immediately or after suspension draining rather than hanging on `bad_node`.
        let dyn_err = UnparserEngine::new(&bs_schema, &mut w_bad)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(bs_root_elem))
            .unwrap_err();
        // Assert: returned error diagnostic identifies the missing `bad_node` target.
        assert!(
            dyn_err.message.as_str().contains("bad_node")
                || dyn_err.message.as_str().contains("does not exist"),
            "P0-28: expected missing forward property dependency error, got {:?}",
            dyn_err
        );

        // ---------------------------------------------------------------------
        // Case 2 (P0-28 & P1-39): `ParseOnly` `setVariable` statements are
        // skipped prior to expression evaluation during unparsing.
        //
        // Schema topology:
        //   var parseVar : xs:int (direction = ParseOnly)
        //   /v (xs:string, Text) + setVariable(parseVar, { 1 div 0 })
        //
        // Even though `{ 1 div 0 }` would fail at runtime if evaluated, the
        // `VariableDirection::ParseOnly` guard prevents evaluation in unparse mode.
        // ---------------------------------------------------------------------
        let mut bp = SchemaBuilder::new();
        // Declare `parseVar` (`xs:int`, no default) restricted to parse-direction execution.
        bp.define_variable_with_direction(
            dfdl_core::types::QName::local("parseVar"),
            dfdl_core::infoset::DfdlSimpleType::Int,
            None,
            dfdl_core::expr::variables::VariableDirection::ParseOnly,
        );
        // Attach a `setVariable` with a division-by-zero expression (`1 div 0`) to root `v`.
        // The unparser's `execute_set_variables_inner` checks variable direction before evaluating
        // the compiled AST, so `ParseOnly` avoids triggering a runtime arithmetic error.
        let po_el = bp
            .add_term_with_props(
                dfdl_core::types::QName::local("v"),
                TermKind::Element(CompiledElement {
                    // Single element `/v` hosting a `ParseOnly` `dfdl:setVariable` statement.
                    name: dfdl_core::types::QName::local("v"),
                    // Scalar text string element `v`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Value `"ok"` supplied explicitly by the infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation writes `"ok"` verbatim without length prefix or delimiter.
                    representation: Representation::Text,
                    // Pre-compiled AST + raw expression `{ 1 div 0 }` targeting `parseVar`.
                    set_variables_compiled: alloc::vec![(
                        // Target variable QName whose direction is `ParseOnly`.
                        dfdl_core::types::QName::local("parseVar"),
                        // Deliberate `1 div 0` AST that must never be evaluated during unparse.
                        Some(dfdl_core::expr::parse_expr("1 div 0").unwrap()),
                        // Raw DFDL expression string retained for diagnostics.
                        alloc::string::String::from("{ 1 div 0 }"),
                    )],
                    ..Default::default()
                },
            )
            .unwrap();
        // Set `v` as the single-element document root and build semantic IR.
        bp.set_root(po_el);
        let po_schema = bp.build_semantic().unwrap();
        // Build a single-element infoset `/v = "ok"`.
        let po_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::simple(
            dfdl_core::types::QName::local("v"),
            ElementState::Value(DfdlValue::String("ok".into())),
        ));
        // Big-endian MSBF writer for ASCII text output.
        let mut w_po = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: unparsing succeeds and emits `"ok"` without evaluating `1 div 0`.
        UnparserEngine::new(&po_schema, &mut w_po)
            .unparse_document(&po_doc)
            .unwrap();
        // Verify exact 2-byte UTF-8/ASCII output `"ok"`.
        assert_eq!(w_po.into_sink().into_vec(), b"ok");

        // ---------------------------------------------------------------------
        // Case 3 (P0-29 & P1-44): `write_bit_chunk` unpacks a trailing partial
        // byte using the source chunk's `BitOrder` (`LSBF -> MSBF`).
        //
        // Bit layout detail:
        //   - Source writer writes 3 bits `0b101` in `LeastSignificantBitFirst`:
        //     bits populate positions 0..3 (LSB-first), flushing to `0x05` (`0b0000_0101`).
        //   - `write_bit_chunk` reads `bit_len = 3` from `src_bytes` at `start_bit = 0`
        //     using `src_bo = LeastSignificantBitFirst`, extracting `0b101` (value 5).
        //   - Destination writer (`MostSignificantBitFirst`) receives `write_bits(5, 3)`
        //     or equivalently writes the 3 bits; flushing places them at `0x05` when
        //     destination preserves the chunk bit order or pads MSBF/LSBF accordingly.
        // ---------------------------------------------------------------------
        let mut src_w = BitWriter::new(
            VecByteSink::new(),
            // Least-significant bit first: low bits of byte 0 are filled first.
            BitOrder::LeastSignificantBitFirst,
            // Little-endian byte order for multi-byte integer fields.
            ByteOrder::LittleEndian,
        );
        // Write 3 bits (`0b101`) into the LSBF source writer and flush to a byte (`0x05`).
        src_w.write_bits(0b101, 3).unwrap();
        // Capture `src_w`'s bit order before consuming it into the byte vector.
        let src_bo = src_w.bit_order();
        // Flush partial byte (3 valid bits + 5 zero pad bits in MSBs = 0x05).
        src_w.flush().unwrap();
        let src_bytes = src_w.into_sink().into_vec();
        // Destination writer uses MSBF/BigEndian to test cross-bitOrder splicing.
        let mut dst_w = BitWriter::new(
            VecByteSink::new(),
            // Destination uses MSBF to verify `write_bit_chunk` honors `src_bo`.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Copy 3 bits starting at bit offset 0 (`start_bit_offset = 0`) using `src_bo`
        // as both the chunk's recorded bit order and the trailing-bit extraction order.
        crate::suspensions::write_bit_chunk(
            &mut dst_w,
            // Byte slice containing the 3 LSBF bits in byte 0 (`0x05`).
            &src_bytes,
            // Total bit length to copy (`3` bits, leaving a partial byte).
            3,
            // Starting bit offset inside `src_bytes` (`0`).
            0,
            // Source chunk's `BitOrder` (`LeastSignificantBitFirst`).
            src_bo,
            // Effective trailing-byte `BitOrder` (`LeastSignificantBitFirst`).
            src_bo,
        )
        .unwrap();
        // Flush destination writer's 3-bit accumulator into a full byte for byte-slice comparison.
        dst_w.flush().unwrap();
        // Preserves LSBF bitOrder from source chunk: 0b101 in low 3 bits = 0x05.
        assert_eq!(dst_w.into_sink().into_vec(), alloc::vec![0x05]);

        // ---------------------------------------------------------------------
        // Case 4 (P0-29): Unordered sequence OVC suspension with rollback,
        // width replay, and nested group cursor handling.
        //
        // Schema topology:
        //   /root (complex) -> us (sequence, Unordered, separator=",")
        //     ├─ ovc (xs:string, OVC={ xs:string(../val) })
        //     └─ val (xs:string)
        //
        // Infoset: `/root/val = "42"` (`ovc` is omitted).
        // Execution trace:
        //   1. Unordered sequence emits required absent/OVC member `ovc` (suspends
        //      because `../val` is not yet unparsed in this pass).
        //   2. Trailing sequence tail records `DeferredSegment`, writes `","`, and
        //      unparses `val = "42"`.
        //   3. Suspension drains: `ovc` evaluates `{ xs:string(../val) }` -> `"42"`,
        //      replays segment width/separators cleanly, and outputs `"42,42"`.
        // ---------------------------------------------------------------------
        let mut bu = SchemaBuilder::new();
        // First schema member: `ovc`, forward-referencing sibling `val` via `../val`.
        // Because `val` has not yet been serialized when `ovc` is synthesized in
        // unordered member emission, `ovc` suspends and records a `DeferredSegment`.
        let ovc_u = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("ovc"),
                TermKind::Element(CompiledElement {
                    // Forward-referencing unordered member computed from sibling `../val`.
                    name: dfdl_core::types::QName::local("ovc"),
                    // Delimited string representation (`"42"`).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar `[1..1]` synthesized via `outputValueCalc`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable computed element.
                    is_nillable: false,
                    // Computed dynamically once `../val` finishes unparsing.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation matching sibling `val`.
                    representation: Representation::Text,
                    // Expression converts sibling `../val` to `xs:string` once `val` is visited.
                    output_value_calc_prop: Some(
                        DfdlProp::<String>::parse_str("{ xs:string(../val) }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        // Second schema member: `val`, supplied directly by the infoset.
        let val_u = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("val"),
                TermKind::Element(CompiledElement {
                    // Infoset-backed sibling whose unparsing unblocks `ovc`.
                    name: dfdl_core::types::QName::local("val"),
                    // Delimited string payload (`"42"`).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Value `"42"` supplied directly by the infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation writing ASCII `"42"`.
                    representation: Representation::Text,
                    ..Default::default()
                },
            )
            .unwrap();
        // Comma-separated unordered sequence containing `[ovc, val]`.
        // Unordered groups maintain per-member occurrence cursors and must preserve
        // separator state across OVC suspension rollback and width replay.
        let unord_seq = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("us"),
                TermKind::Sequence(CompiledSequence {
                    // Schema declaration order puts `ovc` before `val`.
                    members: alloc::vec![ovc_u, val_u],
                }),
                ResolvedProperties {
                    // Unordered dispatch processes infoset child `val` and required OVC `ovc`.
                    sequence_kind: SequenceKind::Unordered,
                    // Infix separator `","` must appear once between `ovc` (`"42"`) and `val` (`"42"`).
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex root `root` wrapping `us`.
        let bu_root = bu
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Top-level complex root `/root`.
                    name: dfdl_core::types::QName::local("root"),
                    // Encloses unordered sequence `us`.
                    type_ir: CompiledType::Complex(unord_seq),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable complex root.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        bu.set_root(bu_root);
        let bu_schema = bu.build_semantic().unwrap();
        // Infoset omits `ovc` (computed via OVC) and supplies `val = "42"`.
        let mut u_root = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        u_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("val"),
                ElementState::Value(DfdlValue::String("42".into())),
            )))
            .unwrap();
        let mut wu = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: `ovc` resolves to `"42"` after `val` is visited -> `"42,42"`.
        UnparserEngine::new(&bu_schema, &mut wu)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(u_root))
            .unwrap();
        assert_eq!(wu.into_sink().into_vec(), b"42,42");

        // ---------------------------------------------------------------------
        // Case 5 (P0-30 & P1-43): Sub-byte `Bytes` prefix padding with a
        // `BinaryNumberRep::Packed` `PrefixLengthDescriptor`.
        //
        // Schema topology:
        //   /box (complex, Binary, lengthKind=Prefixed, lengthUnits=Bytes, fillByte=0x00)
        //     ├─ prefixLengthType: pfxPacked (1 byte, Binary, BinaryNumberRep::Packed)
        //     └─ s (sequence, alignmentUnits=Bits)
        //          └─ bits5 (xs:unsignedInt, Binary, Explicit, 5 bits, alignmentUnits=Bits)
        //
        // Byte layout:
        //   - `bits5 = 0b10101` consumes 5 bits.
        //   - `box` measures content in `Bytes`: 5 bits pads with 3 zero fill bits (`0b000`)
        //     to 1 byte (`0b10101_000 = 0xA8`).
        //   - Packed unsigned prefix length `1` encodes as `0x1F` (`1` magnitude + `F` sign).
        //   - Final stream: `[0x1F, 0xA8]`.
        // ---------------------------------------------------------------------
        let mut bpx = SchemaBuilder::new();
        // 5-bit binary unsigned integer child with bit-granular alignment (`AlignmentUnits::Bits`).
        // Explicit `5`-bit length leaves the writer sub-byte aligned after `bits5`.
        let sub_bytes_el = bpx
            .add_term_with_props(
                dfdl_core::types::QName::local("bits5"),
                TermKind::Element(CompiledElement {
                    // Sub-byte 5-bit binary child inside byte-counted prefixed container `box`.
                    name: dfdl_core::types::QName::local("bits5"),
                    // Unsigned binary integer holds 5-bit value `0b10101`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedInt),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable integer field.
                    is_nillable: false,
                    // Value `0b10101` comes from the infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary representation writes raw big-endian bits.
                    representation: Representation::Binary,
                    // Explicit bit-counted width of exactly 5 bits.
                    length_kind: LengthKind::Explicit,
                    // Measure explicit `length: 5` in bits rather than bytes.
                    length_units: LengthUnits::Bits,
                    length: Some(5),
                    // Bit-level alignment prevents auto-aligning to 8 bits before `box` pads.
                    alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        // Bit-aligned sequence wrapping `bits5` so no implicit byte alignment fires
        // between the child and the enclosing `box` container's byte rounding.
        let sub_bytes_seq = bpx
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    // Single bit-aligned integer member `bits5`.
                    members: alloc::vec![sub_bytes_el],
                }),
                ResolvedProperties {
                    // Keep sequence itself bit-aligned so `box` owns the trailing 3-bit padding.
                    alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        // Prefixed complex container measuring content in `Bytes` (`ceil(5 / 8) = 1` byte)
        // with `fillByte = 0x00` and a 1-byte `BinaryNumberRep::Packed` prefix length.
        // Packed unsigned `1` encodes high nibble `1` + unsigned sign nibble `0xF` -> `0x1F`.
        let pfx_bytes_box = bpx
            .add_term_with_props(
                dfdl_core::types::QName::local("box"),
                TermKind::Element(CompiledElement {
                    // Prefixed complex container element `/box`.
                    name: dfdl_core::types::QName::local("box"),
                    // Complex type enclosing `sub_bytes_seq`.
                    type_ir: CompiledType::Complex(sub_bytes_seq),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable container.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary framing aligns sub-byte fill to byte boundary via `length_units: Bytes`.
                    representation: Representation::Binary,
                    // Prefixed length wraps the byte-rounded child content.
                    length_kind: LengthKind::Prefixed,
                    // Length measured in `Bytes` causes 5-bit content to round up to 1 byte (`8` bits).
                    length_units: LengthUnits::Bytes,
                    // Fill byte 0x00 supplies the 3 trailing bits (0b000) to complete 1 byte.
                    fill_byte: 0x00,
                    prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                        // Custom simple-type descriptor name for packed binary length header.
                        name: "pfxPacked".into(),
                        // Binary packed-decimal length prefix.
                        representation: Representation::Binary,
                        // 1-byte packed integer (2 BCD nibbles: magnitude `1`, sign `0xF`).
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        // Packed decimal representation emits `0x1F` for unsigned length `1`.
                        binary_number_rep: BinaryNumberRep::Packed,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        bpx.set_root(pfx_bytes_box);
        let pfx_bytes_schema = bpx.build_semantic().unwrap();
        // Populate `/box/bits5 = 0b10101` (21 decimal, 5 bits).
        let mut pb_root = InfosetElement::complex(dfdl_core::types::QName::local("box"));
        pb_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("bits5"),
                ElementState::Value(DfdlValue::UnsignedInt(0b10101)),
            )))
            .unwrap();
        let mut w_pb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&pfx_bytes_schema, &mut w_pb)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(pb_root))
            .unwrap();
        // Flush writer so all buffered bits are materialized into the sink.
        w_pb.flush().unwrap();
        // Packed length 1 -> 0x1F (unsigned), followed by 5 bits (0b10101) + 3 fill bits (0b000) = 0xA8
        assert_eq!(w_pb.into_sink().into_vec(), alloc::vec![0x1F, 0xA8]);

        // ---------------------------------------------------------------------
        // Case 5b: Nested text `prefixIncludesPrefixLength="yes"` digit carry.
        //
        // Fixed-point convergence trace:
        //   - Payload `"ABCDEFGH"` = 8 bytes.
        //   - Inner prefix `nested_carry_inner` = fixed 1 byte (length of `outer`).
        //   - Initial guess with 1-digit `outer`: `8 + 1 + 1 = 10` (requires 2 digits!).
        //   - Carry triggers recomputation with 2-digit `outer`: `8 + 1 + 2 = 11`.
        //   - Outer prefix = `"11"` (2 bytes); inner prefix = `'2'` (1 byte).
        //   - Final wire bytes: `"2" + "11" + "ABCDEFGH" = "211ABCDEFGH"` (11 bytes total).
        // ---------------------------------------------------------------------
        let mut bcar = SchemaBuilder::new();
        // Inner 1-byte fixed-width text prefix describing the byte length of `outer`
        // (`'0'` right-justified padding, though `'2'` already fills the 1-byte slot).
        let nested_carry_inner = PrefixLengthDescriptor {
            // Built-in unsigned byte length type formatted in text.
            name: "xs:unsignedByte".into(),
            // Text representation emits `'2'` rather than raw binary `0x02`.
            representation: Representation::Text,
            // Fixed 1-byte width for the inner length-of-length field.
            length: Some(1),
            // Explicit length measured in bytes.
            length_units: LengthUnits::Bytes,
            // Zero-pad right-justified text digits if ever narrower than 1 byte.
            text_pad_kind: Some(TextPadKind::PadChar),
            // ASCII `'0'` pad character when single-digit padding applies.
            pad_char: Some('0'),
            // Right-justify formatted prefix digits within the 1-byte field.
            text_number_justification: Some(TextJustification::Right),
            ..Default::default()
        };
        // Outer variable-width delimited/text `xs:int` prefix wrapping `nested_carry_inner`.
        // Its byte width grows from 1 digit (`9`) to 2 digits (`11`) when self-included.
        let nested_carry_outer = PrefixLengthDescriptor {
            // Variable-width decimal integer (`xs:int`) whose digit count depends on value.
            name: "xs:int".into(),
            // Decimal ASCII text formatting (`"11"` takes 2 bytes vs `"9"` taking 1).
            representation: Representation::Text,
            // Measured in bytes so self-inclusion triggers fixed-point digit-carry iteration.
            length_units: LengthUnits::Bytes,
            // Chain `nested_carry_inner` as the prefix of this outer length prefix.
            nested: Some(alloc::boxed::Box::new(nested_carry_inner)),
            ..Default::default()
        };
        // Root element `msg` with `prefix_includes_prefix_length: true`.
        let carry_id = bcar
            .add_term_with_props(
                dfdl_core::types::QName::local("msg"),
                TermKind::Element(CompiledElement {
                    // Top-level prefixed message element `/msg`.
                    name: dfdl_core::types::QName::local("msg"),
                    // Text payload (`"ABCDEFGH"`, 8 bytes).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Supplied by infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation matching outer/inner text length prefixes.
                    representation: Representation::Text,
                    // Prefixed length mode resolves recursive `nested` prefix chain.
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    // Forces length calculation to include both outer & inner prefix widths.
                    prefix_includes_prefix_length: true,
                    // Two-level prefix hierarchy: inner 1B `'2'` -> outer 2B `"11"` -> `"ABCDEFGH"`.
                    prefix_length_type: Some(alloc::boxed::Box::new(nested_carry_outer)),
                    ..Default::default()
                },
            )
            .unwrap();
        bcar.set_root(carry_id);
        let carry_schema = bcar.build_semantic().unwrap();
        // Payload is exactly 8 ASCII bytes (`"ABCDEFGH"`), right on the 1->2 digit carry boundary.
        let carry_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::simple(
            dfdl_core::types::QName::local("msg"),
            ElementState::Value(DfdlValue::String("ABCDEFGH".into())),
        ));
        let mut w_car = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&carry_schema, &mut w_car)
            .unparse_document(&carry_doc)
            .unwrap();
        // innerLen='2' ("11"), outerLen="11", payload="ABCDEFGH" -> "211ABCDEFGH" (11 bytes!)
        assert_eq!(w_car.into_sink().into_vec(), b"211ABCDEFGH");

        // ---------------------------------------------------------------------
        // Case 5c (P1-43): Nilled prefixed element with `NilKind::LogicalValue`
        // writes its length prefix only once.
        //
        // Element `n` is `xs:int` with `nilKind="logicalValue"`, `nilValue="99"`,
        // and a 1-byte `xs:unsignedByte` prefix. Unparsing `ElementState::Nil`
        // formats `"99"` (2 bytes) and prepends a single `\x02` prefix byte.
        // ---------------------------------------------------------------------
        let mut bnil = SchemaBuilder::new();
        // Nillable text `xs:int` whose nil representation is the logical value `"99"`.
        // Earlier regressions emitted the prefix twice (once in nil handling, once in prefix wrapper).
        let nil_el = bnil
            .add_term_with_props(
                dfdl_core::types::QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Nillable prefixed integer `/n` verifying single prefix emission on nil.
                    name: dfdl_core::types::QName::local("n"),
                    // Logical integer value (`"99"`) formats as 2 ASCII bytes.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Must be nillable to accept `ElementState::Nil`.
                    is_nillable: true,
                    // No default literal; `ElementState::Nil` selects `nil_value_prop`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation encoding `"99"`.
                    representation: Representation::Text,
                    // Prefixed framing emits `\x02` header once around nil payload `"99"`.
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    // `LogicalValue` formats `nilValue` using the element's simple type (`xs:int` text).
                    nil_kind: NilKind::LogicalValue,
                    // Static nil marker `"99"` (2 bytes).
                    nil_value_prop: Some(DfdlProp::Constant("99".into())),
                    prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                        // Standard 1-byte binary length header type.
                        name: "xs:unsignedByte".into(),
                        representation: Representation::Binary,
                        // 1-byte binary unsigned length prefix (`0x02` for `"99"`).
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        bnil.set_root(nil_el);
        let nil_schema = bnil.build_semantic().unwrap();
        // Supply `ElementState::Nil` on `/n`.
        let nil_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::simple(
            dfdl_core::types::QName::local("n"),
            ElementState::Nil,
        ));
        let mut w_nil = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&nil_schema, &mut w_nil)
            .unparse_document(&nil_doc)
            .unwrap();
        // Assert: 1-byte prefix 0x02 + ASCII nil literal "99" (never duplicated).
        assert_eq!(w_nil.into_sink().into_vec(), b"\x0299");

        // ---------------------------------------------------------------------
        // Case 6 (P0-28): Dynamic `escapeCharacter` error propagation.
        //
        // When `escapeCharacter` uses an expression referencing an absent node
        // (`{ ../missing_esc }`), unparsing must return an error rather than
        // ignoring the escape scheme or writing unescaped delimiters.
        // ---------------------------------------------------------------------
        let mut bes = SchemaBuilder::new();
        // Text element `s` terminated by `","`, with dynamic `escapeCharacter` expression.
        // Value `"a,b"` contains terminator `","`, exercising escape-scheme evaluation.
        let esc_el = bes
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Standalone delimited element exercising dynamic `escapeCharacter` error path.
                    name: dfdl_core::types::QName::local("s"),
                    // String payload containing literal `,` delimiter (`"a,b"`).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Value `"a,b"` supplied directly by the infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text encoding required for delimiter escape-scheme evaluation.
                    representation: Representation::Text,
                    // Delimiter `","` forces escaping scan on `"a,b"`.
                    terminator_prop: Some(DfdlProp::Constant(",".into())),
                    escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                        // Single-character escaping mode requiring runtime evaluation of `escape_character`.
                        escape_kind: EscapeKind::EscapeCharacter,
                        // Dynamic expression referencing an absent node `../missing_esc`.
                        escape_character: Some("{ ../missing_esc }".into()),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        bes.set_root(esc_el);
        let esc_schema = bes.build_semantic().unwrap();
        // Infoset value `"a,b"` includes the terminator character `','`, ensuring escaping runs.
        let esc_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::simple(
            dfdl_core::types::QName::local("s"),
            ElementState::Value(DfdlValue::String("a,b".into())),
        ));
        let mut w_esc = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: unparsing `"a,b"` with terminator `,` fails on `{ ../missing_esc }`.
        assert!(UnparserEngine::new(&esc_schema, &mut w_esc)
            .unparse_document(&esc_doc)
            .is_err());
    }


    /// Verifies Wave PU5A defaulting, array occurrence, separator suppression,
    /// and choice branch-matching rules in the unparser kernel.
    ///
    /// # Scenarios Covered
    ///
    /// 1. **Required complex defaulting (`P0-31`)**: An absent required complex
    ///    element `cpx` whose child `leaf` has a default value (`"D"`) is
    ///    synthesized cleanly during unparsing.
    /// 2. **`OccursCountKind::Expression` default guard (`P1-40`)**: An absent
    ///    element with `occursCountKind="expression"` (`minOccurs=1`,
    ///    `default="X"`, `occursCount=0`) does not synthesize defaults and fails
    ///    with an error.
    /// 3. **`AnyEmpty` + `Postfix` separator suppression (`P1-41`)**: Required
    ///    empty element `req` retains its postfix `"|"` separator, whereas an
    ///    absent optional nested sequence `nseq` (even containing an optional
    ///    element with a default) is suppressed and rolls back its separator.
    /// 4. **Choice branch emptiness and matching (`P1-42`)**:
    ///    `branch_can_be_empty` returns `false` for a required nillable element
    ///    when `useNilForDefault="no"`, and `branch_matches_element` skips a
    ///    leading hidden default array to match visible member `vb`.
    /// 5. **Empty non-string errors, hidden OVC arrays, `fixed_value`, and
    ///    unordered hidden shadowing (`P1-45`, `P2-18`)**:
    ///    - An empty `xs:int` without a default returns an `Unparse` error.
    ///    - A hidden OVC array with `minOccurs=2` emits both occurrences and the
    ///      between-occurrence sequence separator (`"7,7"`).
    ///    - An unordered sequence containing a hidden `dup` and visible `dup`
    ///      matches the visible infoset element (`"V"`) without colliding with
    ///      the hidden member (`"H"`), producing `"7,7,V:H"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Default values during unparsing
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) — `dfdl:useNilForDefault`
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — `dfdl:separatorPosition` and `dfdl:separatorSuppressionPolicy`
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice branch resolution
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCountKind`
    #[test]
    fn test_wave_pu5a_defaulting_arrays_separators_and_choices() {
        use dfdl_core::schema::types::{DfdlProp, OccursCountKind, Representation, SequenceKind, SeparatorPosition, SeparatorSuppressionPolicy};
        use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType};

        // ---------------------------------------------------------------------
        // Case 1 (P0-31): Required absent complex element whose children can
        // default synthesizes cleanly.
        //
        // Schema hierarchy:
        //   root (complex) -> rseq -> cpx (complex, minOccurs=1, absent)
        //     -> subseq -> leaf (xs:string, minOccurs=1, default="D")
        //
        // Under DFDL §9.4.2, when a required complex element is absent from the
        // infoset, unparsing synthesizes the container if all of its required
        // descendants have valid defaults or computed values.
        // ---------------------------------------------------------------------
        let mut bc = SchemaBuilder::new();
        // Required simple leaf `leaf` carrying default string `"D"`.
        let def_leaf = bc
            .add_term(
                dfdl_core::types::QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    // Leaf element synthesized inside `cpx/subseq`.
                    name: dfdl_core::types::QName::local("leaf"),
                    // Simple string type uses `default_value` when absent from infoset.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required occurrence (`[1..1]`) triggers defaulting when absent.
                    min_occurs: 1,
                    // Upper bound matches scalar occurrence.
                    max_occurs: Some(1),
                    // Non-nillable leaf forces value defaulting rather than nil defaulting.
                    is_nillable: false,
                    // Default value `"D"` emitted when `cpx` is synthesized.
                    default_value: Some(DfdlValue::String("D".into())),
                }),
            )
            .unwrap();
        // Inner sequence owning `def_leaf`.
        let sub_seq = bc
            .add_term(
                dfdl_core::types::QName::local("subseq"),
                TermKind::Sequence(CompiledSequence {
                    // Single required child `leaf` inside complex type `cpx`.
                    members: alloc::vec![def_leaf],
                }),
            )
            .unwrap();
        // Required complex element `cpx` with no explicit infoset presence and no element default.
        // Defaultability is determined recursively from its child sequence `subseq`.
        let req_complex = bc
            .add_term(
                dfdl_core::types::QName::local("cpx"),
                TermKind::Element(CompiledElement {
                    // Absent complex container synthesized recursively during unparse.
                    name: dfdl_core::types::QName::local("cpx"),
                    // Complex type wraps `subseq`; absent `cpx` recurses into `subseq`.
                    type_ir: CompiledType::Complex(sub_seq),
                    // Required `[1..1]` complex element forces unparser synthesis when absent.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable container must construct default child structure.
                    is_nillable: false,
                    // Complex elements cannot carry simple defaults; children supply defaults.
                    default_value: None,
                }),
            )
            .unwrap();
        // Root model group wrapping `cpx`.
        let root_seq = bc
            .add_term(
                dfdl_core::types::QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // Direct child container `cpx` required by document root.
                    members: alloc::vec![req_complex],
                }),
            )
            .unwrap();
        // Top-level root element `root` enclosing `rseq`.
        let bc_root = bc
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Top-level document root QName.
                    name: dfdl_core::types::QName::local("root"),
                    // Root complex content model points to `rseq`.
                    type_ir: CompiledType::Complex(root_seq),
                    // Document root is always a `[1..1]` non-nillable element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable root container.
                    is_nillable: false,
                    // Complex type has no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        // Register root and compile semantic schema IR.
        bc.set_root(bc_root);
        let bc_schema = bc.build_semantic().unwrap();
        // Arrange: empty `root` infoset (no `cpx` child) forces recursive complex-element defaulting.
        let bc_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::complex(
            dfdl_core::types::QName::local("root"),
        ));
        // Configure big-endian MSBF writer for ASCII default output.
        let mut w_bc = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: unparse `root`, synthesizing `cpx` and defaulting `leaf`.
        UnparserEngine::new(&bc_schema, &mut w_bc)
            .unparse_document(&bc_doc)
            .unwrap();
        // Assert: synthesized `cpx/leaf` writes `"D"`.
        assert_eq!(w_bc.into_sink().into_vec(), b"D");

        // ---------------------------------------------------------------------
        // Case 2 (P1-40): `occursCountKind="expression"` with `minOccurs=1` and
        // `default="X"` does NOT synthesize defaults when absent.
        //
        // Schema topology:
        //   root -> s -> e (xs:string, minOccurs=1, maxOccurs=3, default="X")
        //     └─ occursCountKind=Expression, occursCount=0
        //
        // Under DFDL §9.4.2 / §16.1, occurrence counts for `expression` arrays
        // are governed strictly by the infoset count / `occursCount` expression,
        // so an empty infoset cannot fabricate occurrences from `default`.
        // ---------------------------------------------------------------------
        let mut be = SchemaBuilder::new();
        // Declare `e` with `minOccurs=1`, `maxOccurs=3`, `default="X"`, and `occursCount=0`.
        // Even though `minOccurs=1` and a default exists, `OccursCountKind::Expression` forbids defaulting.
        let expr_arr = be
            .add_term_with_props(
                dfdl_core::types::QName::local("e"),
                TermKind::Element(CompiledElement {
                    // Array element with conflicting `minOccurs=1` and `occursCount=0`.
                    name: dfdl_core::types::QName::local("e"),
                    // Simple string element with a default value that must NOT be used.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // `min_occurs: 1` triggers error if unparser checks occurrence bounds without defaulting.
                    min_occurs: 1,
                    // Upper bound `maxOccurs=3` marks `e` as an array.
                    max_occurs: Some(3),
                    // Non-nillable element cannot fall back to nil fill.
                    is_nillable: false,
                    // Present default must be ignored under `OccursCountKind::Expression`.
                    default_value: Some(DfdlValue::String("X".into())),
                }),
                ResolvedProperties {
                    // `Expression` disables default occurrence synthesis when infoset count is 0.
                    occurs_count_kind: OccursCountKind::Expression,
                    // Constant `occursCount=0` matches the 0-child infoset, yet `minOccurs=1` still fails.
                    occurs_count_prop: Some(DfdlProp::Constant(0)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence and complex root containing `expr_arr`.
        let be_seq = be
            .add_term(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered container holding array member `e`.
                    members: alloc::vec![expr_arr],
                }),
            )
            .unwrap();
        // Complex root `root` wrapping `be_seq`.
        let be_root = be
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Empty document root `/root`.
                    name: dfdl_core::types::QName::local("root"),
                    // Complex sequence enclosing `expr_arr`.
                    type_ir: CompiledType::Complex(be_seq),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    // Upper bound matches scalar occurrence.
                    max_occurs: Some(1),
                    // Non-nillable root element.
                    is_nillable: false,
                    // Complex elements carry no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize schema root and compile.
        be.set_root(be_root);
        let be_schema = be.build_semantic().unwrap();
        // Arrange: empty `root` infoset (0 occurrences of `e`).
        let be_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::complex(
            dfdl_core::types::QName::local("root"),
        ));
        // Configure MSBF/BigEndian writer.
        let mut w_be = BitWriter::new(
            // Output buffer sink capturing any partial bytes before error.
            VecByteSink::new(),
            // Standard big-endian MSBF bit ordering.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: unparsing fails rather than emitting `"X"`.
        assert!(UnparserEngine::new(&be_schema, &mut w_be)
            .unparse_document(&be_doc)
            .is_err());

        // ---------------------------------------------------------------------
        // Case 3 (P1-41): `anyEmpty` + `postfix` keeps required simple empty
        // separator; nested empty optional sequence rolls back its separator.
        //
        // Schema topology:
        //   root -> oseq (separator="|", Postfix, AnyEmpty)
        //     ├─ req (xs:string, minOccurs=1, ElementState::Empty -> keeps "|")
        //     └─ nseq (sequence) -> opt (xs:string, minOccurs=0, default="DEF", absent -> suppressed)
        //
        // Expected wire bytes: `"|"` (`req` keeps its postfix `|`; `nseq` suppresses).
        // ---------------------------------------------------------------------
        let mut bsep = SchemaBuilder::new();
        // Required empty element `req` (`minOccurs=1`, no default).
        // Under `AnyEmpty`, a present-but-empty required element keeps its postfix separator.
        let req_empty = bsep
            .add_term(
                dfdl_core::types::QName::local("req"),
                TermKind::Element(CompiledElement {
                    // Required simple element present as empty string in infoset.
                    name: dfdl_core::types::QName::local("req"),
                    // String accepts `ElementState::Empty` without raising a lexical error.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required `[1..1]` present in `ElementState::Empty`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar element.
                    is_nillable: false,
                    // No default value; `ElementState::Empty` remains empty content.
                    default_value: None,
                }),
            )
            .unwrap();
        // Optional element `opt` (`minOccurs=0`) with `default="DEF"`:
        // absent optional elements must NOT synthesize defaults during unparsing.
        let opt_with_def = bsep
            .add_term(
                dfdl_core::types::QName::local("opt"),
                TermKind::Element(CompiledElement {
                    // Absent optional child nested inside `nseq`.
                    name: dfdl_core::types::QName::local("opt"),
                    // Simple string whose schema default applies only if required.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Optional (`min_occurs: 0`) so absence omits `opt` instead of defaulting `"DEF"`.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    // Non-nillable optional element.
                    is_nillable: false,
                    // Default `"DEF"` must remain unused when `opt` is absent and `minOccurs=0`.
                    default_value: Some(DfdlValue::String("DEF".into())),
                }),
            )
            .unwrap();
        // Nested sequence `nseq` whose only member is absent optional `opt`.
        // Because `nseq` emits zero occurrences/bits, its enclosing separator must roll back.
        let empty_opt_nested_seq = bsep
            .add_term(
                dfdl_core::types::QName::local("nseq"),
                TermKind::Sequence(CompiledSequence {
                    // Single optional member producing zero content when omitted.
                    members: alloc::vec![opt_with_def],
                }),
            )
            .unwrap();
        // Postfix-separated outer sequence with `SeparatorSuppressionPolicy::AnyEmpty`.
        let outer_sep_seq = bsep
            .add_term_with_props(
                dfdl_core::types::QName::local("oseq"),
                TermKind::Sequence(CompiledSequence {
                    // Pair of empty-emitting required `req` and absent optional group `nseq`.
                    members: alloc::vec![req_empty, empty_opt_nested_seq],
                }),
                ResolvedProperties {
                    // Separator `"|"` emitted in `Postfix` position after non-suppressed members.
                    separator_prop: Some(DfdlProp::Constant("|".into())),
                    // Place separator after each emitted member slot.
                    separator_position: SeparatorPosition::Postfix,
                    // `AnyEmpty` suppresses separators for absent/zero-length optional groups
                    // while retaining separators for required/present empty elements.
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex root owning `oseq`.
        let bsep_root = bsep
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Top-level root `/root` containing `oseq`.
                    name: dfdl_core::types::QName::local("root"),
                    // Complex type enclosing `oseq`.
                    type_ir: CompiledType::Complex(outer_sep_seq),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable root element.
                    is_nillable: false,
                    // Complex element carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        bsep.set_root(bsep_root);
        let bsep_schema = bsep.build_semantic().unwrap();
        // Arrange: infoset provides `req` in `ElementState::Empty` and omits `opt`.
        let mut r_sep = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        r_sep
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                // Child `req` has an explicit empty-string node state.
                dfdl_core::types::QName::local("req"),
                // Empty state for required scalar keeps postfix separator `"|"` under `AnyEmpty`.
                ElementState::Empty,
            )))
            .unwrap();
        // Standard MSBF/BigEndian writer capturing emitted separators.
        let mut w_sep = BitWriter::new(
            VecByteSink::new(),
            // Standard big-endian MSBF framing.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: unparse `r_sep` under `AnyEmpty` + `Postfix`.
        UnparserEngine::new(&bsep_schema, &mut w_sep)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(r_sep))
            .unwrap();
        // Required empty `req` keeps postfix `|`; absent `nseq` (with optional `opt` having default) suppresses!
        assert_eq!(w_sep.into_sink().into_vec(), b"|");

        // ---------------------------------------------------------------------
        // Case 4 (P1-42): `branch_can_be_empty` rejects required nillable with
        // `useNilForDefault="no"`, and `branch_matches_element` skips a leading
        // hidden default array.
        //
        // Schema topology:
        //   root -> ch (Choice)
        //     ├─ nn (xs:int, minOccurs=1, isNillable=true, useNilForDefault=no)
        //     └─ brseq (Sequence) -> [ha (hidden, minOccurs=2, default=7), vb (visible)]
        // ---------------------------------------------------------------------
        let mut bch = SchemaBuilder::new();
        // Branch 0: required nillable `nn` without `useNilForDefault="yes"` (`false` by default).
        // Cannot be empty when absent from the infoset.
        let nil_no_def = bch
            .add_term(
                dfdl_core::types::QName::local("nn"),
                TermKind::Element(CompiledElement {
                    // Choice branch 0: required nillable element without `useNilForDefault="yes"`.
                    name: dfdl_core::types::QName::local("nn"),
                    // Integer element cannot be emptyable without nil default or default value.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required `[1..1]` cannot reduce to 0 occurrences.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable, but `use_nil_for_default` defaults to `false`.
                    is_nillable: true,
                    // No default literal; `branch_can_be_empty` must return `false`.
                    default_value: None,
                }),
            )
            .unwrap();
        // Leading hidden array `ha` (`minOccurs=2`, `maxOccurs=2`, `default=7`):
        // projects no infoset node, so choice dispatch must look past it to `vb`.
        let hidden_arr = bch
            .add_term_with_props(
                dfdl_core::types::QName::local("ha"),
                TermKind::Element(CompiledElement {
                    // Hidden prefix array omitted from infoset matching.
                    name: dfdl_core::types::QName::local("ha"),
                    // Integer array synthesized purely on the wire (`7`).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Fixed 2-element hidden array (`[2..2]`) synthesized from `default_value`.
                    min_occurs: 2,
                    max_occurs: Some(2),
                    // Non-nillable hidden array element.
                    is_nillable: false,
                    // Default value `7` allows both hidden occurrences to materialize.
                    default_value: Some(DfdlValue::Int(7)),
                }),
                ResolvedProperties {
                    // Hidden group member produces zero infoset children.
                    is_hidden: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // First visible element `vb` inside branch sequence `brseq` after hidden `ha`.
        let vis_br = bch
            .add_term(
                dfdl_core::types::QName::local("vb"),
                TermKind::Element(CompiledElement {
                    // Visible branch-identifying element QName (`vb`).
                    name: dfdl_core::types::QName::local("vb"),
                    // String payload following hidden prefix array `ha`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required visible element `[1..1]` whose QName identifies branch `brseq`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // No default literal needed; matched by QName alone.
                    default_value: None,
                }),
            )
            .unwrap();
        // Branch 1: sequence `[ha (hidden), vb (visible)]`.
        let br_seq = bch
            .add_term(
                dfdl_core::types::QName::local("brseq"),
                TermKind::Sequence(CompiledSequence {
                    // Hidden `ha` precedes visible `vb` in schema order.
                    members: alloc::vec![hidden_arr, vis_br],
                }),
            )
            .unwrap();
        // Choice uniting `[nn, brseq]`.
        let ch_id = bch
            .add_term(
                dfdl_core::types::QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    // Two candidate branches tested via `branch_can_be_empty` and `branch_matches_element`.
                    branches: alloc::vec![nil_no_def, br_seq],
                }),
            )
            .unwrap();
        // Root element wrapping choice `ch`.
        let bch_root = bch
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Document root enclosing choice model group `ch`.
                    name: dfdl_core::types::QName::local("root"),
                    // Complex type directly hosting choice `ch`.
                    type_ir: CompiledType::Complex(ch_id),
                    // Required root element (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable root element.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        bch.set_root(bch_root);
        let bch_schema = bch.build_semantic().unwrap();
        // Construct an `UnparserEngine` purely to probe internal choice-dispatch predicates.
        let mut w_dummy = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&bch_schema, &mut w_dummy);
        // Assert: `nil_no_def` cannot match an empty infoset branch.
        assert!(
            !eng.branch_can_be_empty(nil_no_def),
            "required nillable with useNilForDefault=no cannot be empty"
        );
        // Assert: `br_seq` matches visible `vb` by skipping leading hidden `ha`.
        assert!(
            eng.branch_matches_element(br_seq, &dfdl_core::types::QName::local("vb")),
            "leading hidden default array must not stop branch_matches_element"
        );

        // ---------------------------------------------------------------------
        // Case 5 (P1-45 & P2-18): Empty `xs:int` errors, `fixed_value` defaults,
        // hidden OVC array retains separators, and unordered sequence skips
        // hidden same-name elements when matching infoset children.
        // ---------------------------------------------------------------------
        let mut bmi = SchemaBuilder::new();
        // Required `xs:int` without default cannot unparse `ElementState::Empty`
        // (unlike `xs:string`, which maps `Empty` to `""`).
        let empty_int = bmi
            .add_term(
                dfdl_core::types::QName::local("ei"),
                TermKind::Element(CompiledElement {
                    // Required integer element lacking any valid empty lexical representation.
                    name: dfdl_core::types::QName::local("ei"),
                    // Numeric `xs:int` rejects empty lexical representation unless defaulted.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable integer element.
                    is_nillable: false,
                    // No default value: `ElementState::Empty` has no valid numeric encoding.
                    default_value: None,
                }),
            )
            .unwrap();
        // Set `ei` as root and compile semantic schema IR.
        bmi.set_root(empty_int);
        let bmi_schema = bmi.build_semantic().unwrap();
        // Writer capturing failed integer serialization attempt.
        let mut w_ei = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: unparsing `ElementState::Empty` for `xs:int` without a default returns `Err`.
        assert!(
            UnparserEngine::new(&bmi_schema, &mut w_ei)
                .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                    InfosetElement::simple(dfdl_core::types::QName::local("ei"), ElementState::Empty),
                ))
                .is_err(),
            "empty non-string xs:int without default must return Unparse Error"
        );

        // Sub-case 5b: Hidden OVC array (`h`, minOccurs=2, OVC={ 7 }) emits `"7,7"`,
        // followed by outer `","` separator, then unordered inner sequence `s`
        // (`separator=":"`) containing hidden `dup` (default="H") and visible
        // `dup` (`fixed_value="FIX"`, infoset `"V"`).
        //
        // Schema topology:
        //   root -> os (ordered, separator=",")
        //     ├─ h (hidden xs:int, [2..2], OVC={ 7 }) -> emits "7,7"
        //     └─ s (unordered, separator=":")
        //          ├─ dup (hidden xs:string, default="H")
        //          └─ dup (visible xs:string, fixed="FIX", infoset="V")
        //
        // Expected wire bytes: `"7,7,V:H"`.
        let mut bhov = SchemaBuilder::new();
        // Hidden 2-occurrence `xs:int` array computed via `outputValueCalc="{ 7 }"`.
        // Must preserve the outer sequence separator `","` between its two occurrences.
        let hid_ovc_arr = bhov
            .add_term_with_props(
                dfdl_core::types::QName::local("h"),
                TermKind::Element(CompiledElement {
                    // Hidden OVC array `/root/os/h` whose occurrences produce `"7,7"`.
                    name: dfdl_core::types::QName::local("h"),
                    // Integer element formatted as `"7"` in text representation.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Exact 2 occurrences `[2..2]` both synthesized via hidden OVC `{ 7 }`.
                    min_occurs: 2,
                    max_occurs: Some(2),
                    // Non-nillable hidden array member.
                    is_nillable: false,
                    // Values come from `outputValueCalc`, not static default.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Hidden group member omitted from infoset, synthesized twice.
                    is_hidden: true,
                    // Text encoding so numeric `7` serializes as `'7'`.
                    representation: Representation::Text,
                    // Constant OVC `{ 7 }` emits `"7"` for each occurrence.
                    output_value_calc_prop: Some(DfdlProp::<String>::parse_str("{ 7 }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut fix_props = ResolvedProperties {
            // Text representation for visible child `dup`.
            representation: Representation::Text,
            ..Default::default()
        };
        // Visible `dup` has `fixed_value` set on extension properties (defaults if absent/empty).
        fix_props.ext_mut().fixed_value = Some(DfdlValue::String("FIX".into()));
        let vis_fixed = bhov
            .add_term_with_props(
                dfdl_core::types::QName::local("dup"),
                TermKind::Element(CompiledElement {
                    // Visible `dup` that must capture infoset value `"V"` despite hidden `dup` preceding it.
                    name: dfdl_core::types::QName::local("dup"),
                    // String payload element.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // `fixed_value` (`"FIX"`) does not override explicit infoset value `"V"`.
                    default_value: None,
                }),
                fix_props,
            )
            .unwrap();
        // Hidden `dup` shares the exact same local QName `"dup"` as `vis_fixed`,
        // but carries `is_hidden: true` and `default_value: "H"`.
        let hid_same_name = bhov
            .add_term_with_props(
                dfdl_core::types::QName::local("dup"),
                TermKind::Element(CompiledElement {
                    // Same-name hidden sibling testing unordered shadowing protection.
                    name: dfdl_core::types::QName::local("dup"),
                    // String type emitting synthesized `"H"`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required hidden occurrence (`[1..1]`) synthesized after visible children.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable hidden element.
                    is_nillable: false,
                    // Synthesized as `"H"` after the visible `dup` child consumes `"V"`.
                    default_value: Some(DfdlValue::String("H".into())),
                }),
                ResolvedProperties {
                    // Hidden member must NOT consume the visible infoset child `"dup"`.
                    is_hidden: true,
                    // Text representation emitting `"H"`.
                    representation: Representation::Text,
                    ..Default::default()
                },
            )
            .unwrap();
        // Unordered sequence places hidden `dup` before visible `dup` to verify
        // infoset child `"dup"` binds to `vis_fixed` (`"V"`) rather than `hid_same_name`,
        // while `hid_same_name` subsequently synthesizes its default (`"H"`).
        let u_seq_dup = bhov
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    // Hidden `dup` declared first in schema order to test visible-first binding.
                    members: alloc::vec![hid_same_name, vis_fixed],
                }),
                ResolvedProperties {
                    // Unordered dispatch processes present infoset children first, then defaults hidden members.
                    sequence_kind: SequenceKind::Unordered,
                    // Colon separator emits `"V:H"` between present visible `dup` and defaulted hidden `dup`.
                    separator_prop: Some(DfdlProp::Constant(":".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Outer ordered sequence joining `hid_ovc_arr` and `u_seq_dup` with `","`.
        let o_seq_hov = bhov
            .add_term_with_props(
                dfdl_core::types::QName::local("os"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered pair `[hidden_arr, unordered_group]` separated by `","`.
                    members: alloc::vec![hid_ovc_arr, u_seq_dup],
                }),
                ResolvedProperties {
                    // Comma separates both occurrences of `h` (`"7,7"`) and `u_seq_dup` (`"V:H"`).
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex root `root` wrapping `o_seq_hov`.
        let bhov_root = bhov
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Document root `/root`.
                    name: dfdl_core::types::QName::local("root"),
                    // Outer ordered sequence `os`.
                    type_ir: CompiledType::Complex(o_seq_hov),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable root container.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        bhov.set_root(bhov_root);
        let bhov_schema = bhov.build_semantic().unwrap();
        // Infoset supplies only the visible child `dup = "V"` (hidden `h` and `dup` are absent).
        let mut bhov_elem = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        bhov_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("dup"),
                ElementState::Value(DfdlValue::String("V".into())),
            )))
            .unwrap();
        let mut w_bhov = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: unparse `bhov_elem`.
        UnparserEngine::new(&bhov_schema, &mut w_bhov)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(bhov_elem))
            .unwrap();
        // Hidden OVC array (7,7) + outer sep (,) + unordered visible `dup`="V" + hidden `dup`="H" ("V:H")
        assert_eq!(w_bhov.into_sink().into_vec(), b"7,7,V:H");
    }


    /// Verifies Wave PU5B and Wave PU11 kernel conformance across length
    /// functions, runtime property inspection, error classification, choice
    /// emptiness/matching, and stop-value repetition.
    ///
    /// # Scenarios Covered
    ///
    /// 1. **`dfdl:contentLength` vs. `dfdl:valueLength` (`P0-33`)**:
    ///    - On a fixed-length complex container `box` (`length=5`, `fillByte='.'`,
    ///      child `s="hi"`), `dfdl:contentLength(../box, 'bytes')` returns `5`
    ///      (including 3 `ElementUnused` `.` fill bytes), while
    ///      `dfdl:valueLength(../box, 'bytes')` returns `2` (excluding `ElementUnused`).
    ///    - On a prefixed string `pstr="ABCD"`, `dfdl:contentLength(../pstr, 'bytes')`
    ///      returns `4` (excluding the 1-byte length prefix `\x04`).
    ///    - On an empty explicit-length string `emp` (`length=3`, `fillByte='_'`),
    ///      `dfdl:valueLength(../emp, 'bytes')` returns `0` while unparsing emits `"___"`.
    ///    - All forward OVC length queries suspend cleanly until target elements emit.
    /// 2. **`dfdl:property` during live parsing (`P0-32`)**:
    ///    `dfdl:inputValueCalc="{ dfdl:property('byteOrder') }"` resolves the
    ///    effective `byteOrder` property (`"littleEndian"`) inside `ParserEngine`.
    /// 3. **Root namespace mismatch classification (`P1-47`)**: Unparsing an
    ///    infoset whose root namespace differs from the schema root returns
    ///    `DFDLErrorKind::Unparse`.
    /// 4. **Static vs. dynamic delimiter/escape conflict (`P1-47`)**: When
    ///    `separator` equals `escapeCharacter` (`"#"`), a constant separator
    ///    reports `DFDLErrorKind::SchemaDefinition` (without `"Unparse Error:"`),
    ///    whereas a dynamic expression `{ '#' }` reports `DFDLErrorKind::Unparse`.
    /// 5. **Wave PU11 choice rules (`P1-55`, `P1-56`)**:
    ///    `occursCountKind="expression"` with `minOccurs=1` and a default value
    ///    is NOT emptyable in a choice, and an unordered sequence branch matches
    ///    any member (`ub`) regardless of schema order.
    /// 6. **`occursStopValue` raw byte token (`P2-37`)**:
    ///    `occursCountKind="stopValue"` with `occursStopValue="%#r0A;"` emits the
    ///    exact `0x0A` stop token when zero elements are present in the infoset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) — Schema Definition Error vs. Processing/Unparse Error
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL character entities (`%#r0A;`)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — `dfdl:escapeScheme` delimiter conflicts
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice branch matching
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="stopValue"` and `occursStopValue`
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) — `dfdl:contentLength` and `dfdl:valueLength`
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) — `dfdl:property`
    #[test]
    fn test_wave_pu5b_content_value_length_property_and_error_classification() {
        use alloc::string::String;
        use dfdl_core::error::DFDLErrorKind;
        use dfdl_core::infoset::state::ElementState;
        use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
        use dfdl_core::io::{BitReader, SliceByteSource};
        use dfdl_parser::ParserEngine;
        use dfdl_core::schema::common::{PrefixLengthDescriptor};
        use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

        // ---------------------------------------------------------------------
        // Case 1 (P0-33): Unparse complex `contentLength` includes explicit
        // `ElementUnused` `fillByte` while `valueLength` excludes it; simple
        // prefixed `contentLength` excludes `PrefixLength`; empty explicit
        // `valueLength` returns `0`; forward OVCs suspend until targets emit.
        //
        // Sequence `oseq` (separator `","`) emits:
        //   [clen (OVC), vlen (OVC), pclen (OVC), evlen (OVC), box, pstr, emp]
        // All four OVC headers appear ahead of their targets, so each OVC must
        // suspend until `box`, `pstr`, and `emp` are unparsed and measured.
        // ---------------------------------------------------------------------
        let mut b = SchemaBuilder::new();
        // Delimited child `s` (`"hi"`, 2 bytes) inside fixed-length complex container `box`.
        let inner_s_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Unqualified element QName matching infoset child `"s"`.
                    name: dfdl_core::types::QName::local("s"),
                    // String simple type whose byte representation supplies `valueLength = 2`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar child (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable so nil content never alters `valueLength`.
                    is_nillable: false,
                    // No default value; supplied directly by the test infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited framing writes exact content without implicit right-padding.
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Inner complex-type sequence wrapping `s`.
        let inner_seq_id = b
            .add_term(
                dfdl_core::types::QName::local("iseq"),
                TermKind::Sequence(CompiledSequence {
                    // Single ordered member inside `box`'s anonymous model group.
                    members: alloc::vec![inner_s_id],
                }),
            )
            .unwrap();
        // Explicit 5-byte container `box` padded with `fillByte = '.'` after `s="hi"` -> `"hi..."`.
        // Note: `contentLength` spans the full 5 bytes (`"hi..."`), while `valueLength` spans only 2 (`"hi"`).
        let box_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("box"),
                TermKind::Element(CompiledElement {
                    // Parent container QName referenced by `../box` length queries.
                    name: dfdl_core::types::QName::local("box"),
                    // Complex type enclosing `iseq` (`s="hi"`).
                    type_ir: CompiledType::Complex(inner_seq_id),
                    // Required scalar element (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Complex element cannot be nilled here.
                    is_nillable: false,
                    // Complex elements do not carry a simple default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit 5-byte container width forces 3 `'.'` `ElementUnused` bytes after `"hi"`.
                    length_kind: LengthKind::Explicit,
                    // Compiled constant width used directly by sizing helpers.
                    length: Some(5),
                    // Property AST form matching explicit constant width of 5 bytes.
                    length_prop: Some(DfdlProp::Constant(5)),
                    // Measure explicit width and `ElementUnused` padding in byte units.
                    length_units: LengthUnits::Bytes,
                    // Pad the trailing 3 `ElementUnused` bytes with ASCII `.` (`0x2E`).
                    fill_byte: b'.',
                    ..Default::default()
                },
            )
            .unwrap();
        // Forward OVC measuring `box` contentLength (includes the 3 `.` `ElementUnused` bytes -> `5`).
        let clen_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("clen"),
                TermKind::Element(CompiledElement {
                    // Forward-calculated `box` content-length header element.
                    name: dfdl_core::types::QName::local("clen"),
                    // Signed integer receiving `5` bytes (`"hi..."`).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Calculated output length cannot be nilled.
                    is_nillable: false,
                    // Computed solely via `outputValueCalc`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Compile `dfdl:contentLength(../box, 'bytes')` as a suspendable OVC expression.
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        dfdl_core::schema::types::DfdlPropExpr {
                            // Raw DFDL expression string retained for suspension diagnostics.
                            raw: String::from("{ dfdl:contentLength(../box, 'bytes') }"),
                            // Compiled XPath AST targeting `../box` content span in bytes.
                            ast: dfdl_core::expr::parse_expr("dfdl:contentLength(../box, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Forward OVC measuring `box` valueLength (excludes the 3 `.` `ElementUnused` bytes -> `2`).
        let vlen_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("vlen"),
                TermKind::Element(CompiledElement {
                    // Forward-calculated `box` value-length header element.
                    name: dfdl_core::types::QName::local("vlen"),
                    // Signed integer receiving `2` bytes (`"hi"`).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Calculated output length cannot be nilled.
                    is_nillable: false,
                    // Computed solely via `outputValueCalc`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Compile `dfdl:valueLength(../box, 'bytes')` as a suspendable OVC expression.
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        dfdl_core::schema::types::DfdlPropExpr {
                            // Raw DFDL expression string measuring value bytes only.
                            raw: String::from("{ dfdl:valueLength(../box, 'bytes') }"),
                            // Compiled XPath AST excluding `ElementUnused` `.` fill bytes.
                            ast: dfdl_core::expr::parse_expr("dfdl:valueLength(../box, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Prefixed string `pstr` with 1-byte `xs:unsignedByte` header (`\x04ABCD`).
        let pfx_str_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("pstr"),
                TermKind::Element(CompiledElement {
                    // Prefixed payload string measured by forward OVC `pclen`.
                    name: dfdl_core::types::QName::local("pstr"),
                    // String payload (`"ABCD"`, 4 bytes).
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Value `"ABCD"` comes from the infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // `LengthKind::Prefixed` prepends 1-byte `xs:unsignedByte` length prefix (`\x04`).
                    length_kind: LengthKind::Prefixed,
                    // Prefix descriptor excluded from `dfdl:contentLength(../pstr, 'bytes')` per §18.5.3.
                    prefix_length_type: Some(alloc::boxed::Box::new(
                        PrefixLengthDescriptor::for_builtin("xs:unsignedByte"),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // Forward OVC measuring `pstr` contentLength (DFDL §18.5.3: excludes the 1-byte `PrefixLength` -> `4`).
        let pclen_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("pclen"),
                TermKind::Element(CompiledElement {
                    // Target element holding the measured byte count of `../pstr`.
                    name: dfdl_core::types::QName::local("pclen"),
                    // Integer result type (`xs:int`) emitted once `pstr` is unparsed.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Calculated output length cannot be nilled.
                    is_nillable: false,
                    // Computed dynamically via `outputValueCalc`; no schema default.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Forward OVC suspends here until `../pstr` resolves and records its content span.
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        dfdl_core::schema::types::DfdlPropExpr {
                            // Raw DFDL expression string retained for diagnostics.
                            raw: String::from("{ dfdl:contentLength(../pstr, 'bytes') }"),
                            // Pre-parsed XPath AST targeting sibling `pstr` in byte units.
                            ast: dfdl_core::expr::parse_expr("dfdl:contentLength(../pstr, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Forward OVC inside complex boxchild so measuring a container with an unresolved OVC child suspends cleanly.
        // Here `emp` is an empty 3-byte explicit string padded with `'_'` (`"___"`).
        let emp_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("emp"),
                TermKind::Element(CompiledElement {
                    // Empty-value element exercising zero `valueLength` with non-zero `contentLength`.
                    name: dfdl_core::types::QName::local("emp"),
                    // String simple type whose infoset value is `""`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable so the 3 fill bytes count as `ElementUnused`, not nil representation.
                    is_nillable: false,
                    // No default value; supplied as `""` by the infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Fixed 3-byte slot forces 3 fill bytes when unparsing `""`.
                    length_kind: LengthKind::Explicit,
                    // Static length value of 3 bytes.
                    length: Some(3),
                    // Property representation matching `length: Some(3)`.
                    length_prop: Some(DfdlProp::Constant(3)),
                    // Underscore padding character (`0x5F`) filling the unused 3-byte region.
                    fill_byte: b'_',
                    ..Default::default()
                },
            )
            .unwrap();
        // Forward OVC measuring empty `emp` valueLength (`0` despite 3 `_` `ElementUnused` bytes).
        let evlen_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("evlen"),
                TermKind::Element(CompiledElement {
                    // Target element recording `../emp`'s zero-byte value length.
                    name: dfdl_core::types::QName::local("evlen"),
                    // Signed integer result type receiving `0`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Calculated output length cannot be nilled.
                    is_nillable: false,
                    // Derived solely from `outputValueCalc`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Forward OVC verifies `dfdl:valueLength` excludes `ElementUnused` padding bytes.
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        dfdl_core::schema::types::DfdlPropExpr {
                            // Raw expression measuring `emp` value region only.
                            raw: String::from("{ dfdl:valueLength(../emp, 'bytes') }"),
                            // Compiled XPath AST evaluated during suspension replay.
                            ast: dfdl_core::expr::parse_expr("dfdl:valueLength(../emp, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Comma-separated sequence placing all four OVC elements ahead of their targets.
        let oseq = b
            .add_term_with_props(
                dfdl_core::types::QName::local("oseq"),
                TermKind::Sequence(CompiledSequence {
                    // Four forward-referencing OVCs followed by their three physical target elements.
                    members: alloc::vec![clen_id, vlen_id, pclen_id, evlen_id, box_id, pfx_str_id, emp_id],
                }),
                ResolvedProperties {
                    // Comma separates every adjacent field in the serialized ASCII/binary record.
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Top-level root element `root`.
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Top-level complex container `/root`.
                    name: dfdl_core::types::QName::local("root"),
                    // Complex type enclosing `oseq`.
                    type_ir: CompiledType::Complex(oseq),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable root element.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Construct infoset containing `box/s = "hi"`, `pstr = "ABCD"`, and `emp = Empty`.
        // The four OVC elements (`clen`, `vlen`, `pclen`, `evlen`) are omitted and synthesized.
        let mut box_elem = InfosetElement::complex(dfdl_core::types::QName::local("box"));
        box_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("s"),
                ElementState::Value(DfdlValue::String("hi".into())),
            )))
            .unwrap();
        let mut doc_root = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        doc_root.try_add_child(InfosetNode::Element(box_elem)).unwrap();
        doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("pstr"),
                ElementState::Value(DfdlValue::String("ABCD".into())),
            )))
            .unwrap();
        doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("emp"),
                ElementState::Empty,
            )))
            .unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(doc_root);
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: unparse document; forward OVCs suspend and resolve after `box`, `pstr`, and `emp`.
        UnparserEngine::new(&schema, &mut w)
            .unparse_document(&doc)
            .unwrap();
        let bytes = w.into_sink().into_vec();
        // clen=5 (includes 3 '.' unused bytes), vlen=2 (excludes '.' unused bytes),
        // pclen=4 (excludes 1-byte length prefix \x04), evlen=0 (empty element),
        // box="hi...", pstr="\x04ABCD", emp="___" (3 explicit fillByte '_' chars).
        assert_eq!(bytes, b"5,2,4,0,hi...,\x04ABCD,___");

        // ---------------------------------------------------------------------
        // Case 2 (P0-32): `dfdl:property` inside live `ParserEngine`.
        //
        // Element `p` overrides `byteOrder="littleEndian"` and computes its
        // value via `inputValueCalc="{ dfdl:property('byteOrder') }"`, consuming
        // zero input bits.
        // ---------------------------------------------------------------------
        let mut bp = SchemaBuilder::new();
        // Set both `byte_order` and `byte_order_prop` on `p` so `dfdl:property('byteOrder')`
        // resolves to the canonical DFDL enum string `"littleEndian"`.
        let prop_read_id = bp
            .add_term_with_props(
                dfdl_core::types::QName::local("p"),
                TermKind::Element(CompiledElement {
                    // Element whose `inputValueCalc` inspects its own resolved `dfdl:byteOrder`.
                    name: dfdl_core::types::QName::local("p"),
                    // String result matching `"littleEndian"` returned by `dfdl:property('byteOrder')`.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable derived element.
                    is_nillable: false,
                    // Computed by `inputValueCalc`; no default literal.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Lowered concrete `ByteOrder` field used by physical I/O readers.
                    byte_order: ByteOrder::LittleEndian,
                    // Property-level `ByteOrder` queried by `dfdl:property('byteOrder')`.
                    byte_order_prop: DfdlProp::constant(ByteOrder::LittleEndian),
                    // Evaluate `dfdl:property('byteOrder')` on `p` at parse time.
                    input_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        dfdl_core::schema::types::DfdlPropExpr {
                            // Raw DFDL expression requesting the context node's byteOrder property.
                            raw: String::from("{ dfdl:property('byteOrder') }"),
                            // Parsed XPath call verified to resolve without error on `p`.
                            ast: dfdl_core::expr::parse_expr("dfdl:property('byteOrder')").unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Set `p` as root element and compile semantic parser IR.
        bp.set_root(prop_read_id);
        let p_schema = bp.build_semantic().unwrap();
        // Empty byte slice: IVC elements consume 0 input bits during parsing.
        let src = SliceByteSource::new(&[]);
        // Reader defaults to BigEndian/MSBF so `p`'s `byteOrder="littleEndian"` must come from `p`.
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Act: parse root IVC element without consuming wire bytes.
        let p_doc = ParserEngine::new(&p_schema, &mut r).parse_document().unwrap();
        // Assert: `ParserEngine` populates `/p = "littleEndian"`.
        assert_eq!(
            p_doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String("littleEndian".into()))
        );

        // ---------------------------------------------------------------------
        // Case 3 (P1-47): Unparser root namespace mismatch returns
        // `DFDLErrorKind::Unparse`.
        //
        // Schema expects `{http://expected.example}r`, while infoset supplies
        // `{http://wrong.example}r`.
        // ---------------------------------------------------------------------
        let mut bm = SchemaBuilder::new();
        // Schema root expects namespace `http://expected.example`.
        let ns_root = bm
            .add_term(
                dfdl_core::types::QName::with_namespace("http://expected.example", "r", None),
                TermKind::Element(CompiledElement {
                    // Namespaced root QName `{http://expected.example}r` that must match infoset root.
                    name: dfdl_core::types::QName::with_namespace("http://expected.example", "r", None),
                    // Simple string root element.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Value `"x"` supplied by infoset with wrong namespace.
                    default_value: None,
                }),
            )
            .unwrap();
        // Register namespaced root and compile semantic IR.
        bm.set_root(ns_root);
        let ns_schema = bm.build_semantic().unwrap();
        // Infoset root carries mismatched namespace `http://wrong.example`.
        let bad_ns_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::simple(
            // Deliberately supply identical local name `"r"` under a non-matching namespace URI.
            dfdl_core::types::QName::with_namespace("http://wrong.example", "r", None),
            ElementState::Value(DfdlValue::String("x".into())),
        ));
        // Output writer capturing any bytes before root validation fails.
        let mut w_ns = BitWriter::new(
            // In-memory sink for unparse error check.
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: root QName mismatch during unparse is an `Unparse` error, not SDE.
        let ns_err = UnparserEngine::new(&ns_schema, &mut w_ns)
            .unparse_document(&bad_ns_doc)
            .unwrap_err();
        // Confirm exact `Unparse` error classification.
        assert_eq!(ns_err.kind, DFDLErrorKind::Unparse);

        // ---------------------------------------------------------------------
        // Case 4 (P1-47): Static delimiter/escape conflict => `SchemaDefinition`
        // (without `"Unparse Error:"` prefix); dynamic delimiter/escape conflict
        // => `Unparse`.
        //
        // Under DFDL §2 and §13.2, an `escapeCharacter` cannot match an
        // in-scope enclosing `separator` because escape sequences would become
        // ambiguous with delimiter boundaries:
        //   - When both `separator` and `escapeCharacter` are static literals,
        //     the collision is schema-detectable and must fail as `SDE` with a
        //     direct schema diagnostic (never re-wrapped as `"Unparse Error:"`).
        //   - When `separator` is a dynamic expression (`{ '#' }`), the engine
        //     discovers the equality only during unparse-time evaluation and
        //     raises a runtime `DFDLErrorKind::Unparse`.
        // ---------------------------------------------------------------------
        let make_conflict_schema = |sep_expr: &str| {
            let mut bc = SchemaBuilder::new();
            // Delimited child `s1` with static `escapeCharacter="#"`.
            let s1 = bc
                .add_term_with_props(
                    dfdl_core::types::QName::local("s1"),
                    TermKind::Element(CompiledElement {
                        // Delimited child whose escape character will collide with parent separator `"#"`.
                        name: dfdl_core::types::QName::local("s1"),
                        // String simple type subject to delimiter/escape scanning.
                        type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                        // Required scalar child (`[1..1]`).
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Non-nillable delimited string.
                        is_nillable: false,
                        // No default value; supplied by infoset during unparsing.
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Delimited scanning requires escape-scheme conflict checking against parent delimiters.
                        length_kind: LengthKind::Delimited,
                        // Attach an explicit `escapeCharacter` scheme using `#`.
                        escape_scheme: Some(alloc::boxed::Box::new(
                            dfdl_core::schema::common::CompiledEscapeScheme {
                                // Single-character escape mode (rather than block start/end).
                                escape_kind: dfdl_core::schema::types::EscapeKind::EscapeCharacter,
                                // Static `#` character colliding with the enclosing separator `#`.
                                escape_character: Some(String::from("#")),
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Build either a dynamic expression (`{ ... }`) or static constant separator.
            let sep_prop = if sep_expr.starts_with('{') {
                // Dynamic separator expression (`{ '#' }`) defers delimiter conflict detection to runtime (`UE`).
                DfdlProp::Expression(alloc::boxed::Box::new(dfdl_core::schema::types::DfdlPropExpr {
                    // Retain original braced expression string.
                    raw: String::from(sep_expr),
                    // Strip braces before parsing the underlying XPath expression.
                    ast: dfdl_core::expr::parse_expr(sep_expr.trim_matches(['{', '}'])).unwrap(),
                }))
            } else {
                // Static constant separator (`"#"`) makes the delimiter/escape collision statically provable (`SDE`).
                DfdlProp::Constant(String::from(sep_expr))
            };
            // Enclosing sequence `sq` supplies the conflicting separator.
            let seq = bc
                .add_term_with_props(
                    dfdl_core::types::QName::local("sq"),
                    TermKind::Sequence(CompiledSequence {
                        // Single child `s1` inheriting enclosing sequence separator `#`.
                        members: alloc::vec![s1],
                    }),
                    ResolvedProperties {
                        // Sequence separator colliding with `s1`'s `escapeCharacter = "#"`.
                        separator_prop: Some(sep_prop),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex conflict-test root `cr` wrapping conflicting sequence `sq`.
            let cr = bc
                .add_term(
                    dfdl_core::types::QName::local("cr"),
                    TermKind::Element(CompiledElement {
                        // Top-level conflict test root `/cr`.
                        name: dfdl_core::types::QName::local("cr"),
                        // Encloses sequence `sq` with colliding separator `#`.
                        type_ir: CompiledType::Complex(seq),
                        // Required scalar root (`[1..1]`).
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Non-nillable container.
                        is_nillable: false,
                        // Complex type carries no simple default.
                        default_value: None,
                    }),
                )
                .unwrap();
            bc.set_root(cr);
            bc.build_semantic().unwrap()
        };
        // Populate `/cr/s1 = "v"` so delimited unparsing runs delimiter/escape collision validation.
        let mut cr_elem = InfosetElement::complex(dfdl_core::types::QName::local("cr"));
        cr_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("s1"),
                ElementState::Value(DfdlValue::String("v".into())),
            )))
            .unwrap();
        // Wrap `/cr` into an `InfosetDocument` reused across static vs. dynamic checks.
        let cr_doc = dfdl_core::infoset::InfosetDocument::with_root(cr_elem);

        // Static conflict: constant separator `"#"` collides with `escapeCharacter="#"` -> SDE.
        let mut w_stat = BitWriter::new(
            // Isolated sink for static-conflict attempt.
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: static separator `#` triggers SDE at escape/delimiter conflict check.
        let static_err = UnparserEngine::new(&make_conflict_schema("#"), &mut w_stat)
            .unparse_document(&cr_doc)
            .unwrap_err();
        // Assert: classified as `SchemaDefinition` with no misleading `"Unparse Error:"` prefix.
        assert_eq!(static_err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(!static_err.message.as_str().contains("Unparse Error:"));

        // Dynamic conflict: expression separator `"{ '#' }"` collides at runtime -> `Unparse`.
        let mut w_dyn = BitWriter::new(
            // Isolated sink for dynamic-conflict attempt.
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: expression separator `{ '#' }` evaluates `#` at runtime and collides -> `UE`.
        let dyn_err = UnparserEngine::new(&make_conflict_schema("{ '#' }"), &mut w_dyn)
            .unparse_document(&cr_doc)
            .unwrap_err();
        // Assert: runtime delimiter/escape collision reports `DFDLErrorKind::Unparse`.
        assert_eq!(dyn_err.kind, DFDLErrorKind::Unparse);

        // ---------------------------------------------------------------------
        // Wave PU11 Case 1 (P1-55 & P1-56): `occursCountKind="expression"` with
        // `minOccurs=1` and a default is NOT emptyable in a Choice, and an
        // unordered sequence branch matches any member regardless of position.
        // ---------------------------------------------------------------------
        let mut bch_pu = SchemaBuilder::new();
        // Required `ed` with `OccursCountKind::Expression` and default `7`:
        // must NOT report `branch_can_be_empty == true` because `Expression` disables defaulting.
        let expr_def_el = bch_pu
            .add_term_with_props(
                dfdl_core::types::QName::local("ed"),
                TermKind::Element(CompiledElement {
                    // Required `ed` with `default="7"` guarded by `OccursCountKind::Expression`.
                    name: dfdl_core::types::QName::local("ed"),
                    // Integer element whose `default_value` cannot make the branch emptyable.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    // Required occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Present default `7` does not enable defaulting under `Expression`.
                    default_value: Some(DfdlValue::Int(7)),
                }),
                ResolvedProperties {
                    // Expression-controlled occurs count never synthesizes missing occurrences.
                    occurs_count_kind: dfdl_core::schema::types::OccursCountKind::Expression,
                    ..Default::default()
                },
            )
            .unwrap();
        // First unordered member `ua`.
        let unord_a = bch_pu
            .add_term(
                dfdl_core::types::QName::local("ua"),
                TermKind::Element(CompiledElement {
                    // First declared member in unordered choice branch `useq`.
                    name: dfdl_core::types::QName::local("ua"),
                    // String element.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // No default literal.
                    default_value: None,
                }),
            )
            .unwrap();
        // Second unordered member `ub`.
        let unord_b = bch_pu
            .add_term(
                dfdl_core::types::QName::local("ub"),
                TermKind::Element(CompiledElement {
                    // Second declared member `ub`; must still match `useq` as first child!
                    name: dfdl_core::types::QName::local("ub"),
                    // String element.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // No default literal.
                    default_value: None,
                }),
            )
            .unwrap();
        // Unordered sequence branch `[ua, ub]`: either `ua` or `ub` may appear first
        // in the infoset, so `branch_matches_element` checks all members of `useq`.
        let br_unord_seq = bch_pu
            .add_term_with_props(
                dfdl_core::types::QName::local("useq"),
                TermKind::Sequence(CompiledSequence {
                    // Unordered member set `[ua, ub]`.
                    members: alloc::vec![unord_a, unord_b],
                }),
                ResolvedProperties {
                    // Unordered sequence lets any member appear first in the infoset.
                    sequence_kind: dfdl_core::schema::types::SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice uniting `[ed, useq]`.
        let pu_ch = bch_pu
            .add_term(
                dfdl_core::types::QName::local("ch"),
                TermKind::Choice(dfdl_hir::ir::CompiledChoice {
                    // Branches verified for emptyability (`ed`) and unordered matching (`useq`).
                    branches: alloc::vec![expr_def_el, br_unord_seq],
                }),
            )
            .unwrap();
        // Root element wrapping choice `ch`.
        let pu_root = bch_pu
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Top-level document root `/root`.
                    name: dfdl_core::types::QName::local("root"),
                    // Choice model group `ch`.
                    type_ir: CompiledType::Complex(pu_ch),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable root.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        bch_pu.set_root(pu_root);
        let pu_sch = bch_pu.build_semantic().unwrap();
        let mut w_pu = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng_pu = UnparserEngine::new(&pu_sch, &mut w_pu);
        // Assert: `ed` cannot match an empty branch; `useq` matches second member `ub`.
        assert!(!eng_pu.branch_can_be_empty(expr_def_el));
        assert!(eng_pu.branch_matches_element(br_unord_seq, &dfdl_core::types::QName::local("ub")));

        // ---------------------------------------------------------------------
        // Wave PU11 Case 2 (P2-37): `occursStopValue` with raw `%#r0A;` byte
        // unparses the exact `0x0A` stop token after 0 occurrences.
        //
        // Schema topology:
        //   root -> seq -> item (xs:string, Explicit 1B, [0..*], StopValue="%#r0A;")
        //
        // Execution trace:
        //   1. `root` has 0 `item` children (`minOccurs=0` permits 0 occurrences).
        //   2. After unparsing 0 occurrences, `OccursCountKind::StopValue` emits
        //      the decoded `occursStopValue` byte `0x0A` (`\n`).
        // ---------------------------------------------------------------------
        let mut bstop = SchemaBuilder::new();
        // Configure `OccursCountKind::StopValue` on 1-byte explicit `item` (`minOccurs=0`).
        let mut item_stop_props = ResolvedProperties {
            // Stop-value terminated repetition array.
            occurs_count_kind: dfdl_core::schema::types::OccursCountKind::StopValue,
            // Each item occurrence (if present) occupies 1 explicit byte.
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: dfdl_core::schema::types::LengthUnits::Bytes,
            ..Default::default()
        };
        // Set raw hex byte entity `%#r0A;` (LF / 0x0A) as the stop value marker.
        // Unparser must decode `%#r0A;` to raw byte `0x0A` rather than literal ASCII text.
        item_stop_props.ext_mut().occurs_stop_value = Some("%#r0A;".into());
        let item_stop = bstop
            .add_term_with_props(
                dfdl_core::types::QName::local("item"),
                TermKind::Element(CompiledElement {
                    // Stop-value terminated repetition element `[0..*]`.
                    name: dfdl_core::types::QName::local("item"),
                    // String type emitting raw stop marker after 0 occurrences.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Zero occurrences allowed so the stop marker alone terminates the array.
                    min_occurs: 0,
                    // Unbounded repetition (`maxOccurs="unbounded"`).
                    max_occurs: None,
                    // Non-nillable element.
                    is_nillable: false,
                    // No default literal; absent items yield 0 occurrences plus stop token.
                    default_value: None,
                }),
                item_stop_props,
            )
            .unwrap();
        // Sequence enclosing stop-value array `item`.
        let seq_stop = bstop
            .add_term(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single stop-terminated array member `item`.
                    members: alloc::vec![item_stop],
                }),
            )
            .unwrap();
        // Root element `root` wrapping `seq_stop`.
        let root_stop = bstop
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Empty document root `/root` producing `[0x0A]`.
                    name: dfdl_core::types::QName::local("root"),
                    // Encloses stop-value sequence `seq`.
                    type_ir: CompiledType::Complex(seq_stop),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable root element.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        bstop.set_root(root_stop);
        let stop_sch = bstop.build_semantic().unwrap();
        // Arrange: empty `root` produces 0 `item` occurrences, emitting only the stop token.
        let stop_doc = dfdl_core::infoset::InfosetDocument::with_root(
            InfosetElement::complex(dfdl_core::types::QName::local("root")),
        );
        // MSBF/BigEndian writer collects the single raw `0x0A` byte.
        let mut w_stop = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&stop_sch, &mut w_stop)
            .unparse_document(&stop_doc)
            .unwrap();
        // Assert: 0 items emitted, followed by single raw 0x0A stop byte.
        assert_eq!(w_stop.into_sink().into_vec(), alloc::vec![0x0A]);
    }


/// Verifies Wave PU35 Domain-6 unparser behaviors covering validation counts,
/// bit-unit text measurement, choice branch matching over IVC/hidden terms, and
/// post-OVC variable write idempotency.
///
/// # Scenarios Covered
///
/// 1. **`OccursCountKind::Parsed` validation (`P1-32`)**: Under
///    `ValidationMode::Limited`, an absent element declared with `minOccurs=1`
///    and `occursCountKind="parsed"` fails with `DFDLErrorKind::Validation`
///    reporting `"occurs 0 times, less than minOccurs 1"`.
/// 2. **Bit-unit text measurement and `NilKind::LiteralCharacter` (`P1-33`)**:
///    - `measure_element_content_bits_ex` on an `8`-bit explicit ASCII string
///      returns `8` bits (does not divide `LengthUnits::Bits` by `8` during
///      text truncation).
///    - `measure_element_content_bits_ex` on a 3-byte nilled string using
///      `NilKind::LiteralCharacter` (`"-"`) returns `24` bits (real padded
///      length rather than 1 char).
/// 3. **Choice branch matching, UPA parity, and missing choice error
///    (`P1-34`, `P1-36`)**:
///    - `branch_matches_element` skips a leading hidden `inputValueCalc` (`IVC`)
///      element to match `real` (`b1`), whereas a leading visible (non-hidden)
///      `IVC` emits infoset events and must NOT be skipped (`b_vis`).
///    - A hidden nillable element without `useNilForDefault="yes"` is not
///      emptyable (`!branch_can_be_empty(hidden_nillable)`).
///    - Unparsing an empty complex element with a required choice returns
///      `DFDLErrorKind::Unparse` instead of defaulting to branch 0.
/// 4. **Post-OVC idempotent `setVariable` re-writes (`P2-22`)**:
///    - Non-OVC `execute_set_variables` always rejects writing an already-`Read`
///      variable (`SchemaDefinition`).
///    - `execute_set_variables_after_ovc` permits an idempotent re-write when
///      the coerced value matches (`42 == 42`), and rejects a mismatched write
///      (`99 != 42`) as `DFDLErrorKind::SchemaDefinition`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) — `dfdl:setVariable` single-assignment and read-before-write rules
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind="explicit"` and `dfdl:lengthUnits="bits"`
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) — `dfdl:nilKind="literalCharacter"`
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice branch dispatch and hidden groups
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="parsed"` validation
#[test]
fn test_wave_pu35_domain6_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use crate::UnparserEngine;
    use dfdl_parser::ValidationMode;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits, NilKind, OccursCountKind, Representation};
    use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind};
    use dfdl_core::types::QName;

    // -------------------------------------------------------------------------
    // Case 1 (P1-32): `OccursCountKind::Parsed` with `minOccurs > 0` and 0
    // infoset children records a `Validation` error under `ValidationMode::Limited`.
    //
    // Under DFDL §16.1, `occursCountKind="parsed"` determines occurrence count
    // purely from the data (when parsing) or the infoset (when unparsing). Unlike
    // `fixed` or `implicit` in some defaulting contexts, missing infoset nodes do
    // not synthesize defaults, and when `validation_mode != Off` (`Limited` or
    // `Full`), falling below `minOccurs` must emit `DFDLErrorKind::Validation`.
    // -------------------------------------------------------------------------
    {
        let mut b = SchemaBuilder::new();
        // Required delimited item (`minOccurs=1`, `maxOccurs=3`, `OccursCountKind::Parsed`).
        // ASCII text encoding ensures standard delimited unparse path is exercised.
        let item = b
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    // Element QName expected in parent infoset sequence.
                    name: QName::local("item"),
                    // Delimited string element whose missing occurrence triggers validation error.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Lower bound requiring at least 1 occurrence in the infoset.
                    min_occurs: 1,
                    // Upper bound allowing up to 3 array occurrences.
                    max_occurs: Some(3),
                    // Non-nillable element (`ElementState::Nil` not permitted).
                    is_nillable: false,
                    // No schema default, so absent occurrences cannot be synthesized.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Textual representation for the array items.
                    representation: Representation::Text,
                    // Single-byte ASCII encoding.
                    encoding: EncodingKind::Ascii,
                    // Delimited framing driven by infoset item boundaries.
                    length_kind: LengthKind::Delimited,
                    // `parsed` occurrence count strictly reflects infoset child count.
                    occurs_count_kind: OccursCountKind::Parsed,
                    ..Default::default()
                },
            )
            .unwrap();
        // Enclosing sequence `seq` holding the `Parsed` array `item`.
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![item] }),
            )
            .unwrap();
        // Top-level complex root `root`.
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root complex container name.
                    name: QName::local("root"),
                    // Wraps sequence `seq` directly.
                    type_ir: CompiledType::Complex(seq),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Document root is non-nillable.
                    is_nillable: false,
                    // Complex type carries no simple default value.
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Arrange: empty `root` provides 0 occurrences of `item` (violating `minOccurs=1`).
        let doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Enable `ValidationMode::Limited` so minOccurs violations surface as `Validation`.
        let mut eng = UnparserEngine::new(&sch, &mut bw);
        eng.validation_mode = ValidationMode::Limited;
        // Act & Assert: `unparse_document` fails with `DFDLErrorKind::Validation`
        // and reports the exact `0 < minOccurs 1` diagnostic.
        let err = eng.unparse_document(&doc).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Validation);
        assert!(err.message.as_str().contains("occurs 0 times, less than minOccurs 1"));
    }

    // -------------------------------------------------------------------------
    // Case 2 (P1-33): Text truncation in `LengthUnits::Bits` does not divide
    // by `8`, and `NilKind::LiteralCharacter` uses the real declared length.
    //
    // Directly invokes `measure_element_content_bits_ex` to verify internal
    // bit-length calculation without going through a full document write.
    // -------------------------------------------------------------------------
    {
        let mut b = SchemaBuilder::new();
        // 8-bit explicit ASCII string with `truncate_specified_length_string: true`.
        // Value `"A"` is 1 byte (8 bits); length is specified as 8 *bits* (`LengthUnits::Bits`).
        // Regression guard: truncation must compare bits-to-bits rather than dividing
        // `length=8` by 8 (which would wrongly truncate to 1 bit!).
        let bits_str = b
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Element QName `/root/s`.
                    name: QName::local("s"),
                    // String type exercising bit-unit text truncation guard.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar element.
                    is_nillable: false,
                    // No schema default; value `"A"` comes from the infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation in ASCII (8 bits per character).
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    // Explicit 8-bit length (`LengthUnits::Bits`, NOT bytes).
                    length_kind: LengthKind::Explicit,
                    // Numeric bit width copied to length evaluator.
                    length: Some(8),
                    // Constant length AST expression (`8`).
                    length_prop: Some(DfdlProp::Constant(8)),
                    // Bit-unit specification: truncation logic must keep units in bits (`8`), not `8 / 8`.
                    length_units: LengthUnits::Bits,
                    // Enable text truncation so bit-vs-byte conversion bug would shrink `"A"`.
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // 3-byte explicit nillable string filled with `'-'` (`nilKind="literalCharacter"`).
        // Under DFDL §13.11.2, `literalCharacter` repeats `nilValue` across the entire
        // explicit length (3 bytes = 24 bits), rather than emitting a single `'-'` (8 bits).
        let nil_char = b
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Nillable element `/root/n` measured under `ElementState::Nil`.
                    name: QName::local("n"),
                    // String simple type supporting literalCharacter nil repetition.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Must be `true` so `ElementState::Nil` selects the nil representation branch.
                    is_nillable: true,
                    // No default value; infoset explicitly supplies `ElementState::Nil`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // ASCII text encoding for repeated `'-'` nil characters.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    // Explicit 3-byte slot (`3 * 8 = 24` bits).
                    length_kind: LengthKind::Explicit,
                    // Explicit byte width of 3.
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    // Explicit width measured in bytes (contrast with `LengthUnits::Bits` on `s`).
                    length_units: LengthUnits::Bytes,
                    // `literalCharacter` fills all 3 bytes (`"---"`) instead of a single `"-"`.
                    nil_kind: NilKind::LiteralCharacter,
                    // Single nil fill character repeated across the 3-byte explicit box.
                    nil_value_prop: Some("-".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence pairing bit-length string `s` and literalCharacter-nillable `n`.
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![bits_str, nil_char] }),
            )
            .unwrap();
        // Root wrapper element owning `seq`.
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element QName.
                    name: QName::local("root"),
                    // Complex type containing `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Required root element (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable document root.
                    is_nillable: false,
                    // No default for complex element.
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Populate `/root/s = "A"` (children[0]) and `/root/n = Nil` (children[1]).
        let mut r_el = InfosetElement::complex(QName::local("root"));
        r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("A".into())),
        )))
        .unwrap();
        r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("n"),
            ElementState::Nil,
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(r_el);
        let cur = dfdl_core::types::InfosetPath::parse("/root");
        let InfosetNode::Element(s_el) = &doc.root.as_ref().unwrap().children[0];
        let InfosetNode::Element(n_el) = &doc.root.as_ref().unwrap().children[1];
        // Assert: `s` measures exactly 8 bits (1 ASCII byte, `include_element_unused: false`).
        assert_eq!(
            crate::measure::measure_element_content_bits_ex(
                &crate::measure::MeasurementRequest {
                    // Semantic schema compiled for `/root`.
                    schema: &sch,
                    // Full infoset document containing `/root/s` and `/root/n`.
                    doc: Some(&doc),
                    // Target element `/root/s` (`ElementState::Value("A")`).
                    elem: s_el,
                    // Absolute infoset path to `/root/s`.
                    path: &dfdl_core::types::InfosetPath::parse("/root/s"),
                    // No runtime variable overrides needed.
                    vmap: None,
                    // No pre-populated measurement cache.
                    cache: None,
                    // Measure content length (excluding `ElementUnused` padding).
                    include_element_unused: false,
                    // Element begins on byte boundary (bit offset 0).
                    start_bit_offset: 0,
                    // 1-based occurrence index inside parent group.
                    occurs_index: 1,
                    // Scalar element (`minOccurs=1`, `maxOccurs=1`).
                    in_array_context: false,
                    // No deferred OVC values or unparsed bit anchors needed.
                    ovc_values: None,
                    unparsed_start_bits: None,
                    // Empty in-scope namespace table.
                    in_scope_namespaces: &[],
                    // Built-in DFDL functions & layers only.
                    function_registry: None,
                    layer_registry: None,
                },
            )
            .unwrap(),
            8
        );
        // Assert: `n` measures 24 bits (3 repeated `'-'` bytes across the 3-byte explicit width).
        assert_eq!(
            crate::measure::measure_element_content_bits_ex(
                &crate::measure::MeasurementRequest {
                    // Semantic schema compiled for `/root`.
                    schema: &sch,
                    // Full infoset document containing `/root/n`.
                    doc: Some(&doc),
                    // Target nilled element `/root/n` (`ElementState::Nil`).
                    elem: n_el,
                    // Absolute infoset path to `/root/n`.
                    path: &dfdl_core::types::InfosetPath::parse("/root/n"),
                    // No runtime variable overrides or measurement cache.
                    vmap: None,
                    cache: None,
                    // Even without `ElementUnused`, `NilKind::LiteralCharacter` spans full 3-byte width.
                    include_element_unused: false,
                    start_bit_offset: 0,
                    // 1-based scalar occurrence index.
                    occurs_index: 1,
                    in_array_context: false,
                    ovc_values: None,
                    unparsed_start_bits: None,
                    in_scope_namespaces: &[],
                    function_registry: None,
                    layer_registry: None,
                },
            )
            .unwrap(),
            24
        );
        let _ = cur;
    }

    // -------------------------------------------------------------------------
    // Case 3 (P1-36 / P1-34): Choice skips leading hidden IVC when matching
    // an element, does NOT skip visible non-hidden IVC (`TestLayersBomb.tdml`
    // `root2` UPA parity), rejects hidden nillable without `useNilForDefault`
    // as emptyable, and returns `Unparse` on missing choice branch.
    // -------------------------------------------------------------------------
    {
        let mut b = SchemaBuilder::new();
        // Hidden IVC member: `is_hidden: true` means no infoset child is expected,
        // so `branch_matches_element` skips `ivc` and matches subsequent `real`.
        let ivc_props = ResolvedProperties {
            // Hidden flag keeps `ivc` out of the visible infoset event stream.
            is_hidden: true,
            // Constant IVC expression `{ 1 }` computes the element on parse without wire bits.
            input_value_calc_prop: Some(DfdlProp::Constant("1".into())),
            ..Default::default()
        };
        let ivc_el = b
            .add_term_with_props(
                QName::local("ivc"),
                TermKind::Element(CompiledElement {
                    // Hidden element QName skipped during choice branch first-element matching.
                    name: QName::local("ivc"),
                    // Integer element computed purely at parse time via IVC.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Required inside hidden group (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable hidden element.
                    is_nillable: false,
                    // No default literal; value comes from `inputValueCalc`.
                    default_value: None,
                }),
                ivc_props,
            )
            .unwrap();
        // Visible (non-hidden) IVC member: projects `vis_ivc` into the infoset on parse
        // and therefore forms the first expected infoset child of `b_vis` (must NOT skip!).
        let vis_ivc_el = b
            .add_term_with_props(
                QName::local("vis_ivc"),
                TermKind::Element(CompiledElement {
                    // Visible IVC element QName that must appear first in `b_vis` infoset events.
                    name: QName::local("vis_ivc"),
                    // Integer simple type matching `inputValueCalc="{ 1 }"`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Derived via `inputValueCalc`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // `is_hidden` defaults to `false`; visible IVC must be present in infoset.
                    input_value_calc_prop: Some(DfdlProp::Constant("1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        // Visible delimited payload element `real`.
        let real_el = b
            .add_term_with_props(
                QName::local("real"),
                TermKind::Element(CompiledElement {
                    // Visible payload QName tested as the target of `branch_matches_element`.
                    name: QName::local("real"),
                    // Delimited string element following `ivc` or `vis_ivc`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable payload string.
                    is_nillable: false,
                    // No schema default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Standard ASCII delimited text payload.
                    representation: Representation::Text,
                    // Single-byte ASCII text encoding.
                    encoding: EncodingKind::Ascii,
                    // Delimited length kind for payload string.
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Branch `b1`: `[hidden ivc, real]` -> matches `real`.
        let b1 = b
            .add_term(
                QName::local("b1"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![ivc_el, real_el] }),
            )
            .unwrap();
        // Branch `b_vis`: `[visible vis_ivc, real]` -> does NOT match `real`.
        let b_vis = b
            .add_term(
                QName::local("b_vis"),
                TermKind::Sequence(CompiledSequence {
                    // Leading visible IVC blocks skipping ahead to `real`.
                    members: alloc::vec![vis_ivc_el, real_el],
                }),
            )
            .unwrap();
        // Hidden required nillable without `useNilForDefault="yes"`:
        // even with `nilValue="%ES;"`, a hidden required nillable cannot default to nil
        // unless `useNilForDefault="yes"`, so `branch_can_be_empty` must return `false`.
        let hidden_nillable = b
            .add_term_with_props(
                QName::local("hn"),
                TermKind::Element(CompiledElement {
                    // Hidden nillable branch candidate testing `branch_can_be_empty` rules.
                    name: QName::local("hn"),
                    // String type permitting `%ES;` nil marker.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required occurrence (`minOccurs = 1`) cannot simply vanish as 0 occurrences.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable, but `use_nil_for_default` defaults to `false`.
                    is_nillable: true,
                    // No default literal; cannot default to nil without `useNilForDefault="yes"`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Hidden group member has no infoset representation.
                    is_hidden: true,
                    // ASCII text representation.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    // Empty-string nil indicator `%ES;` does not make a required element emptyable.
                    nil_value_prop: Some("%ES;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice over `[b1, hidden_nillable]`.
        let ch = b
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice { branches: alloc::vec![b1, hidden_nillable] }),
            )
            .unwrap();
        // Complex root enclosing the choice model group `ch`.
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Top-level root QName matching empty/populated test infosets.
                    name: QName::local("root"),
                    // Choice model group directly inside root complex type.
                    type_ir: CompiledType::Complex(ch),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Document root is non-nillable.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Construct temporary writer/engine solely to query branch-matching predicates.
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&sch, &mut bw);
        // Assert: `b1` skips hidden `ivc` and matches `real`; `b_vis` refuses to skip visible `vis_ivc`;
        // and `hidden_nillable` cannot match an empty infoset without `useNilForDefault="yes"`.
        assert!(eng.branch_matches_element(b1, &QName::local("real")));
        assert!(!eng.branch_matches_element(b_vis, &QName::local("real")));
        assert!(!eng.branch_can_be_empty(hidden_nillable));

        // Arrange: empty complex `root` provides no child to select either branch of `ch`.
        let empty_doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        // Fresh writer for checking error kind when unparsing missing choice content.
        let mut bw2 = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: Missing choice content raises Unparse Error instead of defaulting to branch 0.
        let err = UnparserEngine::new(&sch, &mut bw2).unparse_document(&empty_doc).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    // -------------------------------------------------------------------------
    // Case 4 (P2-22, TDML parity exclusion for `test_dfdlschema_pcap`):
    // `execute_set_variables_after_ovc` allows an idempotent write to an
    // already-`Read` variable with matching coerced value, rejects a mismatched
    // value as `SchemaDefinition`, and non-OVC `execute_set_variables` always
    // rejects writing an already-`Read` variable.
    // -------------------------------------------------------------------------
    {
        let mut b = SchemaBuilder::new();
        let v_qn = QName::local("v");
        // Define `xs:int` variable `v` with default value `42`.
        b.define_variable(v_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(42)));
        // Term `x`: sets `v = "42"` (coerces to `Int(42)`, matching already-read value `42`).
        let mut same_props = ResolvedProperties::default();
        // Record `(var_qname, None /* raw expression */, literal "42")` for `dfdl:setVariable`.
        same_props.set_variables_compiled.push((v_qn.clone(), None, "42".into()));
        let t_same = b
            .add_term_with_props(
                QName::local("x"),
                TermKind::Element(CompiledElement {
                    // Host element carrying an idempotent `dfdl:setVariable` annotation.
                    name: QName::local("x"),
                    // Signed integer host element (`[1..1]`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar element.
                    is_nillable: false,
                    // No default value needed; term object is exercised directly.
                    default_value: None,
                }),
                same_props,
            )
            .unwrap();
        // Term `y`: sets `v = "99"` (coerces to `Int(99)`, conflicting with already-read `42`).
        let mut diff_props = ResolvedProperties::default();
        // Conflicting literal `"99"` triggers SDE even under `execute_set_variables_after_ovc`.
        diff_props.set_variables_compiled.push((v_qn.clone(), None, "99".into()));
        let t_diff = b
            .add_term_with_props(
                QName::local("y"),
                TermKind::Element(CompiledElement {
                    // Host element carrying a conflicting `dfdl:setVariable` annotation.
                    name: QName::local("y"),
                    // Signed integer host element (`[1..1]`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar element.
                    is_nillable: false,
                    // No default value needed.
                    default_value: None,
                }),
                diff_props,
            )
            .unwrap();
        // Mark `t_same` as root so `build_semantic()` compiles the variable table and terms.
        b.set_root(t_same);
        let sch: dfdl_core::schema::semantic::SemanticSchema = b.build_semantic().unwrap();
        // Backing bit writer and engine instance holding mutable `VariableMap` state.
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = UnparserEngine::new(&sch, &mut bw);
        // Transition variable `v` into `Read` state before testing `setVariable` calls
        // (simulating an OVC expression that read `v` before `setVariable` replayed).
        let _ = eng.variable_map_mut().get_variable_validated_qname(&v_qn, false).unwrap();
        // Resolve compiled `SemanticTerm` handles for direct execution tests.
        let sem = &sch;
        let term_same = sem.semantic_term(t_same).unwrap();
        let term_diff = sem.semantic_term(t_diff).unwrap();
        // Normal `execute_set_variables` must reject any write after `Read`.
        assert_eq!(
            eng.execute_set_variables(term_same).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Post-OVC replay permits idempotent `42 -> 42` write.
        assert!(eng.execute_set_variables_after_ovc(term_same).is_ok());
        // Post-OVC replay rejects conflicting `42 -> 99` write with SDE.
        assert_eq!(
            eng.execute_set_variables_after_ovc(term_diff).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }
}


/// Verifies Wave 4A unparser framing, `dfdl:valueLength` under binary
/// representation, `NoValue` defaulting with `emptyValueDelimiterPolicy`,
/// absent `inputValueCalc` handling in unordered sequences, and suspension
/// refinement for dynamic `binaryFloatRep`.
///
/// # Scenarios Covered
///
/// 1. **Escaped `%%NL;` delimiter (`P1-5`)**: When `initiator="%%NL;"` is
///    literal (escaped `%`), unparsing does not validate `outputNewLine`
///    (avoiding a spurious SDE on `outputNewLine="INVALID"`) and emits `"%NL;x"`.
/// 2. **`dfdl:valueLength` on `xs:string` under binary representation (`P1-24`)**:
///    An explicit 5-byte `xs:string` with `representation="binary"`, space pad
///    char, and `Left` justification evaluates `dfdl:valueLength(s, 'bytes')`
///    to `2` (unpadded content length of `"ab"`) rather than `5`.
/// 3. **`ElementState::NoValue` with default under `evdp="none"` (`P1-27`)**:
///    A `NoValue` simple element with `default="DEF"`, `initiator="["`,
///    `terminator="]"`, and `emptyValueDelimiterPolicy="none"` synthesizes the
///    non-empty default and retains both delimiters (`"[DEF]"`).
/// 4. **Absent `inputValueCalc` in unordered sequence (`P1-28`)**: An absent
///    `IVC` element inside an unordered sequence unparses cleanly to empty
///    bytes without failing on missing infoset content.
/// 5. **Dynamic `binaryFloatRep` suspension analysis (`P2-19`)**:
///    `SemanticSchema::term_can_suspend_refined` returns `true` when
///    `binaryFloatRep` is a runtime expression `{ ../rep }`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Escaped `%%` in DFDL string literals and `%NL;`
/// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) — `dfdl:emptyValueDelimiterPolicy` with defaults
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — `dfdl:binaryFloatRep`
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc` during unparsing
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) — `dfdl:valueLength` on padded strings
#[test]
fn test_wave4a_unparser_framing_val_len_defaults_ivc_and_suspend() {
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::schema::types::{BinaryFloatRep, DfdlProp, EmptyValueDelimiterPolicy, LengthKind, LengthUnits, Representation, SequenceKind, TextJustification, TextPadKind};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties};
    use dfdl_core::types::QName;

    // -------------------------------------------------------------------------
    // Case 1 (P1-5): Escaped `%%NL;` in a delimiter does not trigger an
    // invalid `outputNewLine` SDE and emits literal `"%NL;"`.
    //
    // Under DFDL §6.3.1, `%%` escapes the percent sign so `%%NL;` is NOT the
    // `%NL;` newline entity. Consequently, the unparser must not validate or
    // dereference `dfdl:outputNewLine` when expanding `initiator_prop`.
    // -------------------------------------------------------------------------
    {
        let mut sb = SchemaBuilder::new();
        let mut el_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            initiator_prop: Some("%%NL;".into()),
            ..Default::default()
        };
        // Intentionally set an invalid `outputNewLine`; literal `%%NL;` must not inspect it.
        el_props.ext_mut().output_new_line_prop = Some(DfdlProp::Constant("INVALID".into()));
        let el = sb
            .add_term_with_props(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    // Standalone delimited root element carrying literal `%%NL;` initiator.
                    name: QName::local("e"),
                    // String type emitting raw ASCII `"%NL;x"`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // No default literal; value `"x"` comes from the infoset.
                    default_value: None,
                }),
                el_props,
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        // Arrange: `/e = "x"`.
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("e"),
            ElementState::Value(DfdlValue::String("x".into())),
        ));
        let mut w = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Act & Assert: emits literal `"%NL;"` initiator followed by `"x"`.
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        assert_eq!(w.into_sink().into_vec(), b"%NL;x");
    }

    // -------------------------------------------------------------------------
    // Case 2 (P1-24): `dfdl:valueLength` on `xs:string` under inherited
    // `representation="binary"` returns the unpadded value length (`2`).
    //
    // Even when `representation` is `Binary` (e.g., inherited from a parent
    // container), `xs:string` elements still apply `textPadKind` /
    // `textStringJustification` when measuring `dfdl:valueLength`.
    // -------------------------------------------------------------------------
    {
        let mut sb = SchemaBuilder::new();
        // 5-byte space-padded string under `Representation::Binary`.
        let s_props = ResolvedProperties {
            // Inherited binary representation does not disable string padding/justification.
            representation: Representation::Binary,
            // Explicit 5-byte fixed field width.
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(5),
            length_prop: Some(DfdlProp::Constant(5)),
            // Pad with trailing ASCII spaces (`' '`) on the right (left-justified value).
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: " ".into(),
            text_string_justification: TextJustification::Left,
            ..Default::default()
        };
        let s_el = sb
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Target padded string `/r/s` inside binary-default parent `r`.
                    name: QName::local("s"),
                    // String type remains sensitive to padding/justification even with binary repr.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable string element.
                    is_nillable: false,
                    // No schema default; infoset supplies `"ab"`.
                    default_value: None,
                }),
                s_props,
            )
            .unwrap();
        // Sequence and complex root `r` enclosing `s`.
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single child sequence wrapping `/r/s`.
                    members: alloc::vec![s_el],
                }),
            )
            .unwrap();
        // Complex parent element `/r`.
        let root = sb
            .add_term(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    // Root element name matching XPath expression evaluation context `/r`.
                    name: QName::local("r"),
                    // Enclosing complex sequence `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable container.
                    is_nillable: false,
                    // Complex type carries no simple default value.
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Populate `/r/s = "ab"` (2 bytes before 3 trailing pad spaces).
        let mut r = InfosetElement::complex(QName::local("r"));
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("ab".into())),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(r);
        let rp = dfdl_core::types::InfosetPath::parse("/r");
        // Evaluate `dfdl:valueLength(s, 'bytes')` directly via `ExprContext`.
        let mut ctx = dfdl_expression::ExprContext::new(Some(&doc), &rp, &[]);
        ctx.schema = Some(&sch);
        // Assert: `valueLength(s, 'bytes')` returns 2 bytes (excludes trailing pad spaces).
        assert_eq!(
            dfdl_expression::eval_expr(&dfdl_core::expr::parse_expr("dfdl:valueLength(s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
    }

    // -------------------------------------------------------------------------
    // Case 3 (P1-27): `NoValue` simple element with non-empty default keeps
    // `initiator` and `terminator` even under `emptyValueDelimiterPolicy="none"`.
    //
    // Under DFDL §9.4.3, `emptyValueDelimiterPolicy="none"` omits delimiters
    // only when the element representation is actually empty (`""`). Because
    // `NoValue` synthesizes non-empty default `"DEF"`, `[` and `]` are retained.
    // -------------------------------------------------------------------------
    {
        let mut sb = SchemaBuilder::new();
        let el = sb
            .add_term_with_props(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    // Standalone element defaulted from `NoValue` -> `"DEF"`.
                    name: QName::local("e"),
                    // String type emitting framed default text `"[DEF]"`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable element.
                    is_nillable: false,
                    // Non-empty default value `"DEF"` prevents empty-value delimiter suppression.
                    default_value: Some(DfdlValue::String("DEF".into())),
                }),
                ResolvedProperties {
                    // Text representation in delimited mode.
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    // Delimiters `[` and `]` frame non-empty content `"DEF"`.
                    initiator_prop: Some("[".into()),
                    terminator_prop: Some("]".into()),
                    // `None` suppresses delimiters ONLY when value representation is empty.
                    empty_value_delimiter_policy: EmptyValueDelimiterPolicy::None,
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        // Arrange: `/e` is in `ElementState::NoValue`, triggering default `"DEF"`.
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("e"),
            ElementState::NoValue,
        ));
        let mut w = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        // Assert: initiator `[`, default `"DEF"`, and terminator `]` are all written.
        assert_eq!(w.into_sink().into_vec(), b"[DEF]");
    }

    // -------------------------------------------------------------------------
    // Case 4 (P1-28): Absent `inputValueCalc` element in an unordered sequence
    // unparses cleanly with zero output bytes.
    //
    // Elements with `dfdl:inputValueCalc` have no physical representation on
    // the wire (DFDL §17); unordered sequence dispatch must tolerate their
    // absence in the unparse infoset without raising a missing-element error.
    // -------------------------------------------------------------------------
    {
        let mut sb = SchemaBuilder::new();
        // Computed element `calc` with `inputValueCalc="{ 1 }"`.
        let ivc = sb
            .add_term_with_props(
                QName::local("calc"),
                TermKind::Element(CompiledElement {
                    // Required computed element absent from the unparse infoset.
                    name: QName::local("calc"),
                    // Integer result type matching `{ 1 }`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // `minOccurs = 1` inside unordered sequence must not fail on unparse when IVC is set.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable computed element.
                    is_nillable: false,
                    // No default value; computed purely at parse time.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Constant IVC expression evaluated at parse time (emits 0 bytes on unparse).
                    input_value_calc_prop: Some(DfdlProp::parse_str("{ 1 }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        // Unordered sequence `u` containing only `calc`.
        let seq = sb
            .add_term_with_props(
                QName::local("u"),
                TermKind::Sequence(CompiledSequence {
                    // Single member `calc` inside unordered sequence model group.
                    members: alloc::vec![ivc],
                }),
                ResolvedProperties {
                    // Unordered sequence dispatch uses separate child-matching logic than ordered sequences.
                    sequence_kind: SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex root enclosing unordered sequence `u`.
        let root = sb
            .add_term(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    // Top-level root `/r` provided empty in the test infoset.
                    name: QName::local("r"),
                    // Wraps unordered sequence `u`.
                    type_ir: CompiledType::Complex(seq),
                    // Required document root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable complex root.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Arrange: empty `/r` infoset (no `calc` child).
        let doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("r")));
        let mut w = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        // Assert: zero bytes emitted.
        assert!(w.into_sink().into_vec().is_empty());
    }

    // -------------------------------------------------------------------------
    // Case 5 (P2-19): `term_can_suspend_refined` returns `true` when
    // `binaryFloatRep` is a dynamic expression (`{ ../rep }`).
    //
    // Static suspension analysis must scan `binary_float_rep_prop` as a
    // potentially forward-referencing runtime property expression.
    // -------------------------------------------------------------------------
    {
        let mut sb = SchemaBuilder::new();
        let mut f_props = ResolvedProperties::default();
        // Attach a runtime expression `{ ../rep }` to `binary_float_rep_prop`.
        f_props.ext_mut().binary_float_rep_prop =
            Some(DfdlProp::parse_with("{ ../rep }", |_| Ok(BinaryFloatRep::Ieee)).unwrap());
        let f_el = sb
            .add_term_with_props(
                QName::local("f"),
                TermKind::Element(CompiledElement {
                    // Float element whose wire representation depends dynamically on `../rep`.
                    name: QName::local("f"),
                    // IEEE/IBM float simple type exercising `binary_float_rep_prop`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable binary float.
                    is_nillable: false,
                    // No default value needed for static suspension analysis.
                    default_value: None,
                }),
                f_props,
            )
            .unwrap();
        sb.set_root(f_el);
        let sch = sb.build_semantic().unwrap();
        let _ = BinaryFloatRep::Ieee;
        // Assert: `term_can_suspend_refined` flags `f` as potentially suspendable.
        assert!(sch.term_can_suspend_refined(f_el));
    }
}

/// Verifies Gate 4 suspension optimization invariants: zero-suspension backward
/// OVC evaluation and dependency-guided ordering for chained forward OVCs.
///
/// # Scenarios Covered
///
/// 1. **Backward OVC fast path**: When element `b` (`xs:unsignedByte`) computes
///    `{ ../a + 5 }` referencing preceding sibling `a`, static suspension
///    analysis yields `term_can_suspend_refined(b) == false` so `b` evaluates
///    inline with zero suspension allocation, emitting `[10, 15]`.
/// 2. **Chained forward OVCs and `order_ready_segments`**:
///    - Element `ovc_a` computes `{ ../ovc_b + 1 }`, `ovc_b` computes
///      `{ dfdl:contentLength(../tail_box, 'bytes') }`, and `tail_box` holds a
///      5-byte text element `"hello"`.
///    - Both `ovc_a` and `ovc_b` report `term_can_suspend_refined == true`.
///    - `order_ready_segments([ovc_a, ovc_b])` schedules unblocked producer
///      `ovc_b` (index `1`) ahead of blocked consumer `ovc_a` (index `0`).
///    - End-to-end unparsing resolves `ovc_b = 5` and `ovc_a = 6`, producing
///      `b"\x06\x05hello"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:outputValueCalc` dependency resolution
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) — `dfdl:contentLength` forward evaluation
#[test]
fn test_gate4_zero_suspension_backward_ovc_and_dependency_guided_chain() {
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    use dfdl_core::schema::types::{AlignmentKind, DfdlProp, LengthKind, LengthUnits, Representation};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};
    use dfdl_core::types::QName;

    // -------------------------------------------------------------------------
    // Case 1: Backward OVC has `can_suspend_refined == false` (zero suspension
    // overhead).
    //
    // Both `a` and `b` are fixed 8-bit binary unsigned bytes with
    // `AlignmentKind::Manual`. Because `b` references earlier sibling `a`
    // (`{ ../a + 5 }`), static suspension analysis confirms `a` is already
    // unparsed when `b` executes, so `b` evaluates inline without allocating
    // a `SuspendedOvc` or `DeferredSegment`.
    // -------------------------------------------------------------------------
    {
        let mut sb = SchemaBuilder::new();
        // First 8-bit binary unsigned byte `a` (`AlignmentKind::Manual`).
        let a_el = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Preceding sibling element `/root/a` supplying input value `10`.
                    name: QName::local("a"),
                    // 8-bit unsigned integer matching single-byte wire slot `[10]`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable binary byte.
                    is_nillable: false,
                    // Supplied explicitly in the infoset (`10`).
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary integer encoding.
                    representation: Representation::Binary,
                    // Fixed 8-bit width (`LengthUnits::Bits`).
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    // Manual alignment eliminates alignment-wait suspension false positives.
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // `b` depends strictly on backward sibling `a`, requiring no suspension.
        let b_el = sb
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    // Following sibling `/root/b` computed inline via backward OVC `{ ../a + 5 }`.
                    name: QName::local("b"),
                    // 8-bit unsigned integer receiving `10 + 5 = 15`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable calculated element.
                    is_nillable: false,
                    // Computed dynamically from `outputValueCalc`.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary integer encoding.
                    representation: Representation::Binary,
                    // Fixed 8-bit explicit width.
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    // Manual alignment avoids unrelated alignment suspension triggers.
                    alignment_kind: AlignmentKind::Manual,
                    // Strictly backward sibling reference `../a` already resolved when `b` runs.
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ ../a + 5 }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence ordering `[a, b]` so `a` strictly precedes `b`.
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Physical sequence order guarantees `a` is written before `b` evaluates.
                    members: alloc::vec![a_el, b_el],
                }),
            )
            .unwrap();
        // Complex root enclosing `[a, b]`.
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Document root `/root`.
                    name: QName::local("root"),
                    // Complex type enclosing sequence `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Required root element (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable complex root.
                    is_nillable: false,
                    // Complex elements carry no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Assert: static analysis proves `b` never suspends.
        assert!(!sch.term_can_suspend_refined(b_el));

        use dfdl_core::infoset::tree::InfosetNode;
        // Arrange: `/root/a = 10` and `/root/b = NoValue` (to be computed via OVC).
        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::UnsignedByte(10)),
        )))
        .unwrap();
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::NoValue,
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(root_el);
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        // Assert: `a=10`, `b=10+5=15`.
        assert_eq!(w.into_sink().into_vec(), vec![10, 15]);
    }

    // -------------------------------------------------------------------------
    // Case 2: Chained forward dependencies (`ovc_a -> ovc_b ->
    // contentLength(../tail_box)`) and dependency-guided segment ordering.
    //
    // Sequence: `[ovc_a, ovc_b, tail_box]`.
    // When `tail_box` finishes unparsing `"hello"` (5 bytes), `ovc_b` becomes
    // unblocked while `ovc_a` still depends on `ovc_b`. `order_ready_segments`
    // inspects each segment's `SuspensionPlan` (`forward_target_nodes` /
    // `subtree_ovc_nodes`) and routes `ovc_b` ahead of `ovc_a`, avoiding an
    // unnecessary retry pass.
    // -------------------------------------------------------------------------
    {
        let mut sb = SchemaBuilder::new();
        // Shared 8-bit manual-aligned binary unsigned byte baseline properties.
        let bin8 = ResolvedProperties {
            // Binary integer representation.
            representation: Representation::Binary,
            // Fixed 8-bit width (`LengthUnits::Bits`).
            length_kind: LengthKind::Explicit,
            length: Some(8),
            length_units: LengthUnits::Bits,
            // Manual alignment prevents implicit alignment waits.
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        };
        // `ovc_a` forward-references `ovc_b` (`{ ../ovc_b + 1 }`).
        let mut ovc_a_props = bin8.clone();
        ovc_a_props.output_value_calc_prop = Some(DfdlProp::parse_str("{ ../ovc_b + 1 }").unwrap());
        let ovc_a = sb
            .add_term_with_props(
                QName::local("ovc_a"),
                TermKind::Element(CompiledElement {
                    // Downstream OVC consumer computing `ovc_b + 1` (`5 + 1 = 6`).
                    name: QName::local("ovc_a"),
                    // Unsigned 8-bit byte slot reserved while suspended.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable calculated element.
                    is_nillable: false,
                    // Computed dynamically by `outputValueCalc`.
                    default_value: None,
                }),
                ovc_a_props,
            )
            .unwrap();
        // `ovc_b` forward-references `contentLength(../tail_box, 'bytes')`.
        let mut ovc_b_props = bin8;
        ovc_b_props.output_value_calc_prop =
            Some(DfdlProp::parse_str("{ dfdl:contentLength(../tail_box, 'bytes') }").unwrap());
        let ovc_b = sb
            .add_term_with_props(
                QName::local("ovc_b"),
                TermKind::Element(CompiledElement {
                    // Intermediate OVC producer measuring `tail_box`'s byte length (`5`).
                    name: QName::local("ovc_b"),
                    // Unsigned 8-bit byte slot resolved before `ovc_a`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable calculated element.
                    is_nillable: false,
                    // Computed dynamically by `outputValueCalc`.
                    default_value: None,
                }),
                ovc_b_props,
            )
            .unwrap();
        // 5-byte explicit text element `"hello"` inside `tail_box`.
        let tail_text = sb
            .add_term_with_props(
                QName::local("tail_text"),
                TermKind::Element(CompiledElement {
                    // Leaf string `"hello"` giving `tail_box` a 5-byte content span.
                    name: QName::local("tail_text"),
                    // ASCII text simple type.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable leaf text element.
                    is_nillable: false,
                    // Supplied as `"hello"` in test infoset.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation in explicit 5-byte frame.
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(5),
                    length_units: LengthUnits::Bytes,
                    // Manual alignment keeps total byte count of `tail_box` strictly `5`.
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // Anonymous sequence inside complex container `tail_box`.
        let tail_box_seq = sb
            .add_term(
                QName::local("tail_box_seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single text child `tail_text`.
                    members: alloc::vec![tail_text],
                }),
            )
            .unwrap();
        // Complex container `tail_box` measured by `ovc_b`.
        let tail_box = sb
            .add_term_with_props(
                QName::local("tail_box"),
                TermKind::Element(CompiledElement {
                    // Forward-measured complex container whose end unblocks `ovc_b`.
                    name: QName::local("tail_box"),
                    // Complex body enclosing `tail_text`.
                    type_ir: CompiledType::Complex(tail_box_seq),
                    // Required scalar occurrence (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable container.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Manual alignment preserves exact 5-byte `contentLength`.
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        // Outer ordered sequence `[ovc_a, ovc_b, tail_box]`.
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Both OVCs suspend until `tail_box` finishes unparsing `"hello"`.
                    members: alloc::vec![ovc_a, ovc_b, tail_box],
                }),
            )
            .unwrap();
        // Document root wrapping `[ovc_a, ovc_b, tail_box]`.
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Top-level root `/root`.
                    name: QName::local("root"),
                    // Complex sequence holding the dependency chain.
                    type_ir: CompiledType::Complex(seq),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable complex root.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Assert: both `ovc_a` and `ovc_b` are flagged as suspendable.
        assert!(sch.term_can_suspend_refined(ovc_a));
        assert!(sch.term_can_suspend_refined(ovc_b));

        // Verify `order_ready_segments` prioritizes ready producer `ovc_b` (idx 1) ahead of consumer `ovc_a` (idx 0).
        // Construct minimal synthetic `DeferredSegment` placeholders for `ovc_a` and `ovc_b`
        // to isolate `order_ready_segments`'s static `SuspensionPlan` dependency sorting.
        let mk_seg = |term_id| crate::suspensions::DeferredSegment {
            // Core suspended OVC descriptor identifying which schema node is deferred.
            suspended: crate::suspensions::SuspendedOvc {
                // Schema `NodeId` (`ovc_a` or `ovc_b`) whose `SuspensionPlan` drives ordering.
                term_id,
                // Infoset parent path `/` for relative expression lookup.
                base_path: dfdl_core::types::InfosetPath::root(),
                // No custom namespace bindings on this test schema.
                namespaces: alloc::vec![],
                // Scalar occurrence (not inside a multi-occurrence array slot).
                occurs_index: None,
                // 1-based context occurrence index (`dfdl:occursIndex()` = 1).
                context_occurs_index: 1,
                // Standalone sequence child (not inside a multi-occurrence array loop).
                in_array_context: false,
                // MSBF / BigEndian matches the primary writer state.
                bit_order: BitOrder::MostSignificantBitFirst,
                byte_order: ByteOrder::BigEndian,
                // Placeholder start bit offset in the output stream.
                start_bit_pos: 0,
                // No materialized child element snapshot needed for static ordering check.
                child_elem: None,
                // Infoset child cursor within parent element (`0`).
                parent_child_cursor: 0,
            },
            // Buffered byte payload of trailing sequence remainder (empty for synthetic check).
            trailing_bytes: alloc::vec![],
            // Total valid bit length within `trailing_bytes`.
            trailing_bits: 0,
            // Leading sub-byte alignment offset before `trailing_bytes`.
            trailing_start_pad: 0,
            // Initial bit order at start of trailing fragment.
            trailing_init_bit_order: BitOrder::MostSignificantBitFirst,
            // Final trailing bit order for partial-byte splicing via `write_bit_chunk`.
            trailing_bit_order: BitOrder::MostSignificantBitFirst,
            // Fixed-width 8-bit `xs:unsignedByte` slot reserved for the suspended OVC.
            assumed_ovc_bits: 8,
            // Sequence continuation index of the next member after the suspended OVC.
            next_m_idx: 0,
            // Infoset child cursor position when the trailing segment begins.
            tail_start_cursor: 0,
            // Cumulative emitted item count for separator logic before the tail.
            tail_start_total_count: 0,
            // Pre-separator bit-writer checkpoint for separator suppression rollback.
            pre_sep_cp: None,
            // Item count snapshot prior to tentative separator emission.
            pre_sep_total_count: 0,
            // Deferred prefix/infix separator pending confirmation by non-empty tail content.
            write_leading_prefix_infix: false,
            // Deferred postfix separator attached to the suspended slot.
            write_leading_postfix: false,
            // Flag indicating only a trailing postfix separator precedes the next member.
            write_only_postfix: false,
            // Tracks whether subsequent members follow the deferred postfix separator.
            leading_postfix_has_subsequent: false,
            // Remaining infoset children queued for the enclosing group member.
            remaining_member_children: None,
            // Remaining synthesized default/OVC elements after suspension.
            remaining_synth: None,
            // Remaining omitted sequence member indices.
            remaining_omitted_slots: None,
            // Snapshot of `VariableMap` at start of tail segment (unused in ordering).
            tail_start_vmap: None,
            // Recorded element start-bit positions captured prior to tail segment.
            tail_start_unparsed_start_bits: alloc::collections::BTreeMap::new(),
            // Previously resolved OVC values captured prior to tail segment.
            tail_start_ovc_values: alloc::collections::BTreeMap::new(),
            // Per-member occurrence counts captured for unordered sequence tails.
            unordered_tail_counts: None,
            // Resume member index for unordered missing-member synthesis.
            unordered_missing_m_idx: None,
            // Diagnostic high-water marks for rollback-safe validation/warning tracking.
            pre_tail_val_err_len: 0,
            // Warning vector high-water mark restored on width-retry rollback.
            pre_tail_warn_len: 0,
        };
        // Dependency chain in `order_ready_segments`:
        //   - `segments[0]` (`ovc_a`): depends on unresolved sibling `ovc_b` (`../ovc_b + 1`).
        //   - `segments[1]` (`ovc_b`): depends on `tail_box` (not in unresolved segments slice).
        // Because `segments` are passed with `resolved = [false, false]`:
        //   - `ovc_b` has 0 unresolved intra-slice dependencies -> placed in `ready` (`[1]`).
        //   - `ovc_a` references `ovc_b` -> placed in `deferred` (`[0]`).
        // Resulting schedule `[1, 0]` resolves `ovc_b` first so `ovc_a` succeeds immediately next.
        let order = crate::groups::order_ready_segments(
            // Compiled semantic schema supplying per-term `SuspensionPlan` dependencies.
            &sch,
            // Synthetic suspended segments ordered `[consumer, producer]`.
            &[mk_seg(ovc_a), mk_seg(ovc_b)],
            // Neither suspended segment has resolved yet (`resolved[i] == false`).
            &[false, false],
        );
        // Assert: ready producer `ovc_b` (index 1) executes before blocked consumer `ovc_a` (index 0).
        assert_eq!(order, vec![1, 0]);

        // End-to-end unparse check: `ovc_b = 5`, `ovc_a = 6`, `tail_box = "hello"`.
        use dfdl_core::infoset::tree::InfosetNode;
        // Build `/root/tail_box/tail_text = "hello"` (5 bytes).
        let mut box_el = InfosetElement::complex(QName::local("tail_box"));
        box_el
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                // Leaf element supplying 5 bytes measured by `ovc_b`.
                QName::local("tail_text"),
                // Explicit 5-byte ASCII payload written directly during main pass.
                ElementState::Value(DfdlValue::String(alloc::string::String::from("hello"))),
            )))
            .unwrap();
        // Build `/root` with `ovc_a` and `ovc_b` in `ElementState::NoValue` (triggering OVC).
        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Forward consumer waiting on `ovc_b`.
            QName::local("ovc_a"),
            // `NoValue` triggers `outputValueCalc` evaluation (`5 + 1 = 6`).
            ElementState::NoValue,
        )))
        .unwrap();
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Intermediate producer waiting on `tail_box` content length.
            QName::local("ovc_b"),
            // `NoValue` triggers `outputValueCalc` evaluation (`contentLength = 5`).
            ElementState::NoValue,
        )))
        .unwrap();
        // Attach populated `tail_box` container after both OVC nodes.
        root_el.try_add_child(InfosetNode::Element(box_el)).unwrap();
        // Wrap `/root` into an `InfosetDocument` for full unparser pipeline execution.
        let doc = InfosetDocument::with_root(root_el);
        // Primary MSBF/BigEndian `BitWriter` collecting final resolved byte stream.
        let mut w = BitWriter::new(
            // In-memory sink receiving spliced `[0x06, 0x05, b'h', b'e', b'l', b'l', b'o']`.
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: unparse `/root`; `ovc_b` resolves to 5, then `ovc_a` resolves to 5 + 1 = 6.
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        // Assert: `ovc_a` (0x06), `ovc_b` (0x05), `tail_box/tail_text` ("hello").
        assert_eq!(w.into_sink().into_vec(), b"\x06\x05hello");
    }
}

/// Verifies `suspensions::write_bit_chunk` stitches an offset-seeded sub-writer
/// fragment back onto a 3-bit prefixed destination writer across a bit-order switch.
#[test]
fn test_wave_pu6_write_bit_chunk_stitches_offset_fragment() {
    let mut sub_w = BitWriter::with_bit_offset(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
        3,
    );
    sub_w.write_bits(0b1_1010, 5).unwrap();
    assert_eq!(sub_w.position().0, 8);
    assert!(sub_w.is_byte_aligned());
    sub_w.set_bit_order(BitOrder::LeastSignificantBitFirst);
    sub_w.write_bits(0b1011, 4).unwrap();
    assert_eq!(sub_w.position().0, 12);
    sub_w.flush().unwrap();
    let raw = sub_w.into_sink().into_vec();
    assert_eq!(raw, alloc::vec![0b0001_1010, 0x0B]);

    // Stitch the suspended fragment back onto a 3-bit prefixed destination writer.
    let mut dst = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    dst.write_bits(0b101, 3).unwrap();
    crate::suspensions::write_bit_chunk(
        &mut dst,
        &raw,
        9,
        3,
        BitOrder::MostSignificantBitFirst,
        BitOrder::LeastSignificantBitFirst,
    )
    .unwrap();
    // Assert: destination writer adopts ending LSBF bit order and matches stitched bytes.
    assert_eq!(dst.bit_order(), BitOrder::LeastSignificantBitFirst);
    dst.flush().unwrap();
    assert_eq!(dst.into_sink().into_vec(), alloc::vec![0b1011_1010, 0x0B]);
}

/// Verifies `UnparserEngine` fails fast with `InternalInvariant` when a term's compiled
/// Semantic IR validation plan is missing.
#[test]
fn test_unparser_fails_fast_with_internal_invariant_on_missing_sir() {
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_hir::ir::{CompiledElement, CompiledType};
    use dfdl_core::types::QName;
    let mut builder = SchemaBuilder::new();
    let elem = CompiledElement {
        name: QName::local("e1"),
        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let elem_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        ..ResolvedProperties::default()
    };
    let root_id = builder
        .add_term_with_props(QName::local("e1"), TermKind::Element(elem), elem_props)
        .unwrap();
    builder.set_root(root_id);
    let mut schema = builder.build_semantic().unwrap();
    schema.clear_term_for_test(root_id);

    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let unparser = UnparserEngine::new(&schema, &mut writer);
    assert_eq!(
        unparser.require_validation_plan(root_id).unwrap_err().kind,
        dfdl_core::error::DFDLErrorKind::InternalInvariant
    );
}

