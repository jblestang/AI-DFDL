//! Reusable [`InfosetArena`] unparsing entrypoints executing natively inside [`UnparserEngine`]
//! over borrowed [`InfosetNodeRef`](dfdl_core::infoset::InfosetNodeRef) handles (zero tree rebuild).
//!
//! # Architecture Role
//!
//! All DFDL 1.0 runtime unparsing semantics live in **one** general engine ([`UnparserEngine`]).
//! Arena nodes are traversed directly without materializing an intermediate `InfosetDocument`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)

extern crate alloc;
use alloc::vec::Vec;

use super::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::InfosetArena;
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_sir::semantic::SemanticSchema;

/// Unparses from a populated [`InfosetArena`] into `writer` via [`UnparserEngine`].
pub fn unparse_arena<BS: ByteSink, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    writer: &mut BitWriter<BS>,
    arena: &InfosetArena,
) -> DFDLResult<()> {
    let mut engine = UnparserEngine::new(schema.as_ref(), writer);
    let mut errs = engine.unparse_arena_root_with_diagnostics(arena)?.1;
    if !errs.is_empty() {
        return Err(errs.remove(0));
    }
    Ok(())
}

impl<'a> UnparserEngine<'a> {
    /// Unparses from a reusable [`InfosetArena`], returning validation diagnostics.
    ///
    /// Forks a lightweight stack sub-engine borrowing `arena` and `self.writer` directly
    /// with zero `InfosetBuilder` / `InfosetDocument` materialization.
    pub fn unparse_arena_with_diagnostics(
        &mut self,
        arena: &InfosetArena,
    ) -> DFDLResult<Vec<DFDLError>> {
        self.core.diagnostics.errors.clear();
        self.core.diagnostics.errors_dropped = 0;

        let ctrl = self.control.fork_isolated();
        let dbg = self.debug_trace;
        let mut sub = UnparserEngine::from_dyn_writer(self.core.schema, &mut *self.writer);
        sub.core = self.core.fork_for_subengine(false, false);
        sub.control = ctrl;
        sub.debug_trace = dbg;
        sub.core.active_variable_map = self.core.active_variable_map.take();
        let res = sub.unparse_arena_root_with_diagnostics(arena);
        self.core.merge_subengine(sub.core, false);
        Ok(res?.1)
    }

    /// Unparses from a reusable [`InfosetArena`], failing on the first validation
    /// error when [`ValidationMode`](dfdl_core::kernel::ValidationMode) is `Limited` or `Full`.
    pub fn unparse_arena(&mut self, arena: &InfosetArena) -> DFDLResult<()> {
        let mut errs = self.unparse_arena_with_diagnostics(arena)?;
        if !errs.is_empty() {
            return Err(errs.remove(0));
        }
        Ok(())
    }
}

/// Unit tests verifying [`InfosetArena`] unparsing parity, OVC `fn:count(../item)`
/// recomputation, explicit `fillByte` padding, and boolean/hexBinary widths.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::{ArenaValue, DfdlSimpleType, InfosetArena};
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::io::{BitWriter, VecByteSink};
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::{
        DfdlProp, DfdlPropExpr, LengthKind, LengthUnits, OccursCountKind, Representation,
    };

    fn bin_props() -> ResolvedProperties {
        ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Ascii,
            byte_order: ByteOrder::BigEndian,
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        }
    }

    #[test]
    fn test_wave9_unparser_conformance_fixes() {
        let mut sb_bool = SchemaBuilder::new();
        let b_id = sb_bool
            .add_term_with_props(
                QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props(),
            )
            .unwrap();
        sb_bool.set_root(b_id);
        let bool_sch = sb_bool.build_semantic().unwrap();
        assert_eq!(
            crate::UnparserEngine::fixed_term_bit_width(&bool_sch, b_id),
            Some(32)
        );

        let mut sb_hex = SchemaBuilder::new();
        let mut hex_props = bin_props();
        hex_props.length_kind = LengthKind::Explicit;
        hex_props.length = Some(4);
        hex_props.length_units = LengthUnits::Bytes;
        hex_props.fill_byte = 0xFF;
        hex_props.fill_byte_defined = true;
        let h_id = sb_hex
            .add_term_with_props(
                QName::local("hex"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hex"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                hex_props,
            )
            .unwrap();
        sb_hex.set_root(h_id);
        let hex_sch = sb_hex.build_semantic().unwrap();
        let mut arena = InfosetArena::new();
        let span = arena.push_bytes(&[0xAB, 0xCD]).unwrap();
        arena
            .push_simple_arena_value(
                QName::local("hex"),
                ArenaValue::HexBinary(span),
                false,
                None,
            )
            .unwrap();
        let mut sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&hex_sch, &mut w, &arena).unwrap();
        }
        assert_eq!(sink.as_slice(), &[0xAB, 0xCD, 0xFF, 0xFF]);

        assert_eq!(
            dfdl_core::encoding::encoding_char_width_bits(
                dfdl_core::encoding::EncodingKind::Ucs2Be
            ) / 8,
            2
        );
        assert_eq!(
            dfdl_core::encoding::encoding_char_width_bits(
                dfdl_core::encoding::EncodingKind::Ucs2Le
            ) / 8,
            2
        );
    }

    #[test]
    fn test_arena_unparse_ovc_count_present_and_omitted() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let mut count_props = base.clone();
        count_props.output_value_calc_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ fn:count(../item) }"),
                ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
            })));
        let count_el = sb
            .add_term_with_props(
                QName::local("count"),
                TermKind::Element(CompiledElement {
                    name: QName::local("count"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                count_props,
            )
            .unwrap();
        let mut item_props = base.clone();
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ ../count }"),
                ast: dfdl_core::expr::parse_expr("../count").unwrap(),
            })));
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(8),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![count_el, item_el],
                }),
                base.clone(),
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
                base,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        // Case 1: stale `<count>99</count>` present — OVC must emit `2`.
        let mut a1 = InfosetArena::new();
        a1.bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
            schema.term_qname(i)
        })
        .unwrap();
        a1.start_element(QName::local("root"), false, None).unwrap();
        a1.push_simple_arena_value(
            QName::local("count"),
            ArenaValue::UnsignedShort(99),
            false,
            None,
        )
        .unwrap();
        a1.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x11223344),
            false,
            None,
        )
        .unwrap();
        a1.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x55667788),
            false,
            None,
        )
        .unwrap();
        a1.end_element(&QName::local("root")).unwrap();

        let mut sink1 = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink1,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &a1).unwrap();
        }
        let expected = [0x00, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        assert_eq!(sink1.as_slice(), &expected);

        // Case 2: `<count>` omitted completely — OVC must still emit `2`.
        let mut a2 = InfosetArena::new();
        a2.bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
            schema.term_qname(i)
        })
        .unwrap();
        a2.start_element(QName::local("root"), false, None).unwrap();
        a2.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x11223344),
            false,
            None,
        )
        .unwrap();
        a2.push_simple_arena_value(
            QName::local("item"),
            ArenaValue::UnsignedInt(0x55667788),
            false,
            None,
        )
        .unwrap();
        a2.end_element(&QName::local("root")).unwrap();

        let mut sink2 = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink2,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &a2).unwrap();
        }
        assert_eq!(sink2.as_slice(), &expected);
        // Verify general engine parity via `unparse_document`.
        let doc = a1.to_document().unwrap();
        let mut sink_gen = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink_gen,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        assert_eq!(sink2.as_slice(), sink_gen.as_slice());
    }

    #[test]
    fn test_arena_unparse_ovc_content_length_suspension_and_parity() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let mut len_props = base.clone();
        len_props.output_value_calc_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ dfdl:contentLength(../payload, 'bytes') }"),
                ast: dfdl_core::expr::parse_expr("dfdl:contentLength(../payload, 'bytes')")
                    .unwrap(),
            })));
        let len_el = sb
            .add_term_with_props(
                QName::local("len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                len_props,
            )
            .unwrap();

        let p_count_el = sb
            .add_term_with_props(
                QName::local("count"),
                TermKind::Element(CompiledElement {
                    name: QName::local("count"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base.clone(),
            )
            .unwrap();
        let mut item_props = base.clone();
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ ../count }"),
                ast: dfdl_core::expr::parse_expr("../count").unwrap(),
            })));
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 0,
                    max_occurs: Some(16),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let p_seq = sb
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![p_count_el, item_el],
                }),
                base.clone(),
            )
            .unwrap();
        let payload_el = sb
            .add_term_with_props(
                QName::local("payload"),
                TermKind::Element(CompiledElement {
                    name: QName::local("payload"),
                    type_ir: CompiledType::Complex(p_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base.clone(),
            )
            .unwrap();
        let root_seq = sb
            .add_term_with_props(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![len_el, payload_el],
                }),
                base.clone(),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let mut arena = InfosetArena::new();
        arena
            .bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
                schema.term_qname(i)
            })
            .unwrap();
        arena
            .start_element(QName::local("root"), false, None)
            .unwrap();
        arena
            .start_element(QName::local("payload"), false, None)
            .unwrap();
        arena
            .push_simple_arena_value(
                QName::local("count"),
                ArenaValue::UnsignedByte(3),
                false,
                None,
            )
            .unwrap();
        for v in [0x0102u16, 0x0304, 0x0506] {
            arena
                .push_simple_arena_value(
                    QName::local("item"),
                    ArenaValue::UnsignedShort(v),
                    false,
                    None,
                )
                .unwrap();
        }
        arena.end_element(&QName::local("payload")).unwrap();
        arena.end_element(&QName::local("root")).unwrap();

        let mut s_arena = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut s_arena,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        let doc = arena.to_document().unwrap();
        let mut s_doc = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut s_doc,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        assert_eq!(
            s_arena.as_slice(),
            &[0x00, 0x07, 0x03, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]
        );
        assert_eq!(s_arena.as_slice(), s_doc.as_slice());
    }

    #[test]
    fn test_arena_unparse_large_array_sequential_cache() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();
        let item = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 80,
                    max_occurs: Some(80),
                    is_nillable: false,
                    default_value: None,
                }),
                base.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item],
                }),
                base.clone(),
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
                base,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let mut arena = InfosetArena::new();
        arena
            .bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
                schema.term_qname(i)
            })
            .unwrap();
        arena
            .start_element(QName::local("root"), false, None)
            .unwrap();
        let expected: Vec<u8> = (0u8..80).collect();
        for &b in &expected {
            arena
                .push_simple_arena_value(
                    QName::local("item"),
                    ArenaValue::UnsignedByte(b),
                    false,
                    None,
                )
                .unwrap();
        }
        arena.end_element(&QName::local("root")).unwrap();

        let mut sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        assert_eq!(sink.as_slice(), expected.as_slice());
    }

    #[test]
    fn test_arena_unparse_unaligned_bitfield_fixed_binary_parity() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();
        let mk_bits = |name: &'static str, bits: usize, st: DfdlSimpleType| {
            let mut p = base.clone();
            p.alignment = 1;
            p.alignment_units = dfdl_sir::types::AlignmentUnits::Bits;
            p.length_kind = LengthKind::Explicit;
            p.length_units = LengthUnits::Bits;
            p.length = Some(bits);
            (name, st, p)
        };
        let specs = [
            mk_bits("a", 3, DfdlSimpleType::UnsignedByte),
            mk_bits("b", 5, DfdlSimpleType::UnsignedByte),
            mk_bits("c", 12, DfdlSimpleType::UnsignedShort),
            mk_bits("d", 4, DfdlSimpleType::UnsignedByte),
        ];
        let mut members = Vec::new();
        for (name, st, props) in specs {
            members.push(
                sb.add_term_with_props(
                    QName::local(name),
                    TermKind::Element(CompiledElement {
                        name: QName::local(name),
                        type_ir: CompiledType::Simple(st),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap(),
            );
        }
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members }),
                base.clone(),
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
                base,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let mut arena = InfosetArena::new();
        arena
            .bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
                schema.term_qname(i)
            })
            .unwrap();
        arena
            .start_element(QName::local("root"), false, None)
            .unwrap();
        arena
            .push_simple_arena_value(
                QName::local("a"),
                ArenaValue::UnsignedByte(0b101),
                false,
                None,
            )
            .unwrap();
        arena
            .push_simple_arena_value(
                QName::local("b"),
                ArenaValue::UnsignedByte(0b10011),
                false,
                None,
            )
            .unwrap();
        arena
            .push_simple_arena_value(
                QName::local("c"),
                ArenaValue::UnsignedShort(0xABC),
                false,
                None,
            )
            .unwrap();
        arena
            .push_simple_arena_value(
                QName::local("d"),
                ArenaValue::UnsignedByte(0xD),
                false,
                None,
            )
            .unwrap();
        arena.end_element(&QName::local("root")).unwrap();

        let mut s_arena = VecByteSink::new();
        let hits = {
            let mut w = BitWriter::new(
                &mut s_arena,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng = UnparserEngine::new(&schema, &mut w);
            eng.unparse_arena(&arena).unwrap();
            eng.fused_sequence_stats().0
        };
        assert_eq!(hits, 1, "expected unaligned FixedBinarySequencePlan hit");
        assert_eq!(s_arena.as_slice(), &[0b1011_0011, 0xAB, 0xCD]);

        let doc = arena.to_document().unwrap();
        let mut s_doc = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut s_doc,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        assert_eq!(s_arena.as_slice(), s_doc.as_slice());
    }

    #[test]
    fn test_arena_unparse_complex_explicit_length_fill_byte() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();
        let f_el = sb
            .add_term_with_props(
                QName::local("f"),
                TermKind::Element(CompiledElement {
                    name: QName::local("f"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![f_el],
                }),
                base.clone(),
            )
            .unwrap();
        let mut root_props = base;
        root_props.length_kind = LengthKind::Explicit;
        root_props.length_units = LengthUnits::Bytes;
        root_props.length = Some(6);
        root_props.fill_byte = 0xAA;
        root_props.fill_byte_defined = true;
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
                root_props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let mut arena = InfosetArena::new();
        arena
            .bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
                schema.term_qname(i)
            })
            .unwrap();
        arena
            .start_element(QName::local("root"), false, None)
            .unwrap();
        arena
            .push_simple_arena_value(
                QName::local("f"),
                ArenaValue::UnsignedShort(0x1234),
                false,
                None,
            )
            .unwrap();
        arena.end_element(&QName::local("root")).unwrap();

        let mut sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        assert_eq!(sink.as_slice(), &[0x12, 0x34, 0xAA, 0xAA, 0xAA, 0xAA]);
    }

    #[test]
    fn test_arena_unparse_borrowed_string_and_hex_binary_parity() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let mut str_props = ResolvedProperties {
            representation: dfdl_sir::types::Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(6),
            text_pad_kind: dfdl_sir::types::TextPadKind::PadChar,
            ..Default::default()
        };
        str_props.text_pad_char = alloc::string::String::from(" ");
        let s_el = sb
            .add_term_with_props(
                QName::local("tag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                str_props,
            )
            .unwrap();

        let mut hex_props = base.clone();
        hex_props.length_kind = LengthKind::Explicit;
        hex_props.length_units = LengthUnits::Bytes;
        hex_props.length = Some(4);
        hex_props.fill_byte = 0xEE;
        hex_props.fill_byte_defined = true;
        let h_el = sb
            .add_term_with_props(
                QName::local("blob"),
                TermKind::Element(CompiledElement {
                    name: QName::local("blob"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                hex_props,
            )
            .unwrap();

        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s_el, h_el],
                }),
                base.clone(),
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
                base,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let mut arena = InfosetArena::new();
        arena
            .bind_schema_names(schema.schema_uid(), schema.term_slot_count(), |i| {
                schema.term_qname(i)
            })
            .unwrap();
        let tag_span = arena.push_str("HI").unwrap();
        let blob_span = arena.push_bytes(&[0xDE, 0xAD]).unwrap();
        arena
            .start_element_id(dfdl_core::infoset::ArenaNameId(root.0), false, None)
            .unwrap();
        arena
            .push_simple_arena_value_id(
                dfdl_core::infoset::ArenaNameId(s_el.0),
                ArenaValue::String(tag_span),
                false,
                None,
            )
            .unwrap();
        arena
            .push_simple_arena_value_id(
                dfdl_core::infoset::ArenaNameId(h_el.0),
                ArenaValue::HexBinary(blob_span),
                false,
                None,
            )
            .unwrap();
        arena
            .end_element_id(dfdl_core::infoset::ArenaNameId(root.0))
            .unwrap();

        let mut s_arena = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut s_arena,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        let doc = arena.to_document().unwrap();
        let mut s_doc = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut s_doc,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        assert_eq!(s_arena.as_slice(), b"HI    \xDE\xAD\xEE\xEE");
        assert_eq!(s_arena.as_slice(), s_doc.as_slice());
    }
}
