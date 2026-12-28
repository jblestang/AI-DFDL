//! Reusable [`InfosetArena`] unparsing entrypoints delegating directly to [`UnparserEngine`]
//! via [`InfosetArenaSource`].
//!
//! # Architecture Role
//!
//! All DFDL 1.0 runtime unparsing semantics live in **one** general engine ([`UnparserEngine`]).
//! Events stream from `arena` through [`InfosetArenaSource`] into
//! [`UnparserEngine::unparse_from_source_with_diagnostics`].
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)

extern crate alloc;
use alloc::vec::Vec;

use super::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::{InfosetArena, InfosetArenaSource};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_core::UnparseKind;
use dfdl_sir::semantic::SemanticSchema;

/// Unparses from a populated [`InfosetArena`] into `writer` via [`UnparserEngine`].
pub fn unparse_arena<BS: ByteSink, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    writer: &mut BitWriter<BS>,
    arena: &InfosetArena,
) -> DFDLResult<()> {
    let mut engine = UnparserEngine::new(schema.as_ref(), writer);
    engine.unparse_arena(arena)
}

impl<'a> UnparserEngine<'a> {
    /// Unparses from a reusable [`InfosetArena`], returning validation diagnostics.
    ///
    /// Streams events directly through [`InfosetArenaSource`] into
    /// [`Self::unparse_from_source_with_diagnostics`].
    pub fn unparse_arena_with_diagnostics(
        &mut self,
        arena: &InfosetArena,
    ) -> DFDLResult<Vec<DFDLError>> {
        self.core.diagnostics.errors.clear();
        self.core.diagnostics.errors_dropped = 0;

        if arena.root().is_none() {
            return Err(DFDLError::unparse_static(
                UnparseKind::MissingInfosetElement,
                "Unparse Error: InfosetArena is empty (no root element)",
            ));
        }

        let mut src = InfosetArenaSource::from_arena(arena);
        let (_, val_errs) = self.unparse_from_source_with_diagnostics(&mut src)?;
        Ok(val_errs)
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
}
