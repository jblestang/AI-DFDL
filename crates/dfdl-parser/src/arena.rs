//! Reusable [`InfosetArena`] entrypoints delegating directly to [`ParserEngine`].
//!
//! # Architecture Role
//!
//! All DFDL 1.0 runtime parsing semantics live in **one** general engine ([`ParserEngine`]).
//! Every schema streams directly into `arena` through `ParseInfosetSink` (`ArenaSink`, zero
//! `InfosetDocument` allocation), resolving XPath expressions, assertions, `occursStopValue`,
//! and length queries directly against `InfosetArena` via `InfosetNodeRef`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing Overview)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (`calendarCenturyStart`)

extern crate alloc;
use alloc::vec::Vec;

use super::ParserEngine;
use crate::ValidationMode;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::InfosetArena;
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::traits::ByteSource;
use dfdl_sir::semantic::SemanticSchema;

/// Parses an entire input bitstream into a reusable [`InfosetArena`] via [`ParserEngine`].
///
/// Resets `arena` in-place (retaining allocated node and byte-slab capacity) so repeated parses
/// reuse existing allocations.
pub fn parse_into_arena<B: ByteSource, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
) -> DFDLResult<()> {
    parse_into_arena_with_reference_year(schema, reader, arena, None)
}

/// Like [`parse_into_arena`], propagating an explicit deterministic `reference_year` for
/// DFDL 1.0 §13.11 `dfdl:calendarCenturyStart` two-digit year resolution (`AUD-10`).
pub fn parse_into_arena_with_reference_year<B: ByteSource, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
    reference_year: Option<i32>,
) -> DFDLResult<()> {
    let mut engine = ParserEngine::new(schema.as_ref(), reader);
    if let Some(y) = reference_year {
        engine.set_reference_year(Some(y));
    }
    engine.parse_into_arena_checked(arena)
}

impl<'a> ParserEngine<'a> {
    /// Parses the entire input stream directly into a reusable [`InfosetArena`], returning
    /// validation diagnostics.
    ///
    /// Streams **every** schema directly through [`dfdl_core::infoset::ParseInfosetSink`] (`ArenaSink`, zero
    /// `InfosetDocument` allocation), binding dense schema `QName` slots once per schema.
    pub fn parse_into_arena(&mut self, arena: &mut InfosetArena) -> DFDLResult<Vec<DFDLError>> {
        arena.reset();
        self.core.diagnostics.errors.clear();
        self.core.diagnostics.errors_dropped = 0;

        if self.core.schema.schema_uid() != 0 {
            arena.bind_schema_names(
                self.core.schema.schema_uid(),
                self.core.schema.term_slot_count(),
                |i| self.core.schema.term_qname(i),
            )?;
        }

        let saved_arena_limits = arena.limits();
        if self.core.limits.max_infoset_nodes < saved_arena_limits.max_infoset_nodes {
            let mut eff_limits = saved_arena_limits;
            eff_limits.max_infoset_nodes = self.core.limits.max_infoset_nodes;
            arena.set_limits(eff_limits);
        }
        let res = self.parse_into_sink(arena);
        arena.set_limits(saved_arena_limits);
        res
    }

    /// Parses into a reusable [`InfosetArena`] and promotes the first validation diagnostic
    /// to `Err` when `validation_mode != ValidationMode::Off`.
    pub fn parse_into_arena_checked(&mut self, arena: &mut InfosetArena) -> DFDLResult<()> {
        let errs = self.parse_into_arena(arena)?;
        if self.core.validation_mode != ValidationMode::Off {
            if let Some(first) = errs.into_iter().next() {
                return Err(first);
            }
        }
        Ok(())
    }
}

/// Unit tests verifying [`InfosetArena`] parsing parity, capacity reuse,
/// `dfdlx:lookAhead` choice dispatch, `occursCount="{ ../count }"`, delimited text,
/// and strict EOF/leftover error handling.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::{DfdlSimpleType, InfosetArena};
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::io::{BitReader, SliceByteSource};
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties,
        TermKind,
    };
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::{DfdlProp, LengthKind, LengthUnits, OccursCountKind, Representation};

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
    fn test_direct_arena_parse_fixed_binary_parity_and_reuse() {
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 4,
                    max_occurs: Some(4),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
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
                props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let data: [u8; 16] = [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        let mut arena = InfosetArena::with_capacity(16, 64);
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let cap_nodes = arena.nodes_capacity();
        let cap_bytes = arena.bytes_capacity();
        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r3)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.nodes_capacity(), cap_nodes);
        assert_eq!(arena.bytes_capacity(), cap_bytes);

        let mut r_bad = BitReader::new(
            SliceByteSource::new(&data[..12]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    #[test]
    fn test_direct_arena_parse_choice_lookahead_initiator_and_expr_occurs() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let count_el = sb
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
        item_props.occurs_count_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            dfdl_sir::types::DfdlPropExpr {
                raw: alloc::string::String::from("{ ../count }"),
                ast: dfdl_core::expr::parse_expr("../count").unwrap(),
            },
        )));
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let ack_seq = sb
            .add_term_with_props(
                QName::local("ack_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![count_el, item_el],
                }),
                base.clone(),
            )
            .unwrap();
        let mut branch_a_props = base.clone();
        branch_a_props.initiator_prop = Some(DfdlProp::Constant(alloc::string::String::from("A")));
        branch_a_props.choice_branch_key = Some(alloc::string::String::from("65"));
        let branch_a = sb
            .add_term_with_props(
                QName::local("ack"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ack"),
                    type_ir: CompiledType::Complex(ack_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                branch_a_props,
            )
            .unwrap();

        let mut choice_props = base.clone();
        choice_props.in_scope_namespaces = alloc::vec![(
            alloc::string::String::from("dfdlx"),
            alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
        )];
        choice_props.choice_dispatch_key =
            Some(alloc::string::String::from("{ dfdlx:lookAhead(0, 8) }"));
        choice_props.choice_dispatch_key_ast = dfdl_core::expr::parse_expr("dfdlx:lookAhead(0, 8)")
            .ok()
            .map(alloc::boxed::Box::new);
        let ch = sb
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![branch_a],
                }),
                choice_props,
            )
            .unwrap();

        let mut frame_props = base;
        frame_props.length_kind = LengthKind::Explicit;
        frame_props.length_prop = Some(DfdlProp::Constant(8));
        let root = sb
            .add_term_with_props(
                QName::local("frame"),
                TermKind::Element(CompiledElement {
                    name: QName::local("frame"),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                frame_props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let data: [u8; 8] = [b'A', 2, 0x01, 0x02, 0x03, 0x04, b'X', b'X'];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r3, &mut arena).unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let bad = [b'Z', 1, 0, 1, 0, 0, 0, 0];
        let mut r_bad = BitReader::new(
            SliceByteSource::new(&bad),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    #[test]
    fn test_direct_arena_delegates_delimited_text_cleanly() {
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        let el_a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p.clone(),
            )
            .unwrap();
        let mut seq_p = p.clone();
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![el_a],
                }),
                seq_p,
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
                p,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let data = b"hello";
        let mut r1 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();
        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);
    }

    #[test]
    fn test_stateless_parse_into_arena_layout_parity_and_leftover() {
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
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
                props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let data: [u8; 4] = [0x01, 0x02, 0x03, 0x04];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r2, &mut arena).unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let extra: [u8; 5] = [0x01, 0x02, 0x03, 0x04, 0xFF];
        let mut r_extra = BitReader::new(
            SliceByteSource::new(&extra),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(crate::parse_into_arena(&schema, &mut r_extra, &mut arena).is_err());
    }

    #[test]
    fn test_aud10_parse_into_arena_with_reference_year() {
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        let root = sb
            .add_term_with_props(
                QName::local("num"),
                TermKind::Element(CompiledElement {
                    name: QName::local("num"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        let mut reader = BitReader::new(
            SliceByteSource::new(&[0x2A]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut arena = InfosetArena::new();
        crate::parse_into_arena_with_reference_year(&schema, &mut reader, &mut arena, Some(2006))
            .unwrap();
        let doc = arena.to_document().unwrap();
        assert_eq!(doc.total_nodes, 1);
    }

    #[test]
    fn test_direct_arena_parse_xpath_assert_stop_value_and_length_parity() {
        use dfdl_sir::common::CompiledAssert;
        use dfdl_sir::types::{DfdlPropExpr, FailureType, TestKind};

        // Schema:
        // <root>
        //   <count u8/>
        //   <item u8 occursCountKind="expression" occursCount="{ ../count }">
        //     <assert test="{ . gt 0 }" message="{ fn:concat('bad:', ., '/n=', ../count) }"/>
        //   </item>
        //   <tail u8 occursCountKind="stopValue" occursStopValue="255"/>
        //   <itemLen u8 inputValueCalc="{ dfdl:valueLength(../item[1], 'bytes') }"/>
        //   <payloadLen u8 inputValueCalc="{ dfdl:contentLength(../count, 'bytes') }"/>
        // </root>
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let count_el = sb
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
        item_props.asserts.push(CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: alloc::string::String::from("{ . gt 0 }"),
            test_ast: Some(dfdl_core::expr::parse_expr(". gt 0").unwrap()),
            compiled_regex: None,
            message: Some(alloc::string::String::from(
                "{ fn:concat('bad:', ., '/n=', ../count) }",
            )),
            failure_type: FailureType::ProcessingError,
        });
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: Some(8),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();

        let mut tail_props = base.clone();
        tail_props.occurs_count_kind = OccursCountKind::StopValue;
        tail_props.ext_mut().occurs_stop_value = Some(alloc::string::String::from("255"));
        let tail_el = sb
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: Some(8),
                    is_nillable: false,
                    default_value: None,
                }),
                tail_props,
            )
            .unwrap();

        let mut item_len_props = base.clone();
        item_len_props.input_value_calc_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ dfdl:valueLength(../item[1], 'bytes') }"),
                ast: dfdl_core::expr::parse_expr("dfdl:valueLength(../item[1], 'bytes')").unwrap(),
            })));
        let item_len_el = sb
            .add_term_with_props(
                QName::local("itemLen"),
                TermKind::Element(CompiledElement {
                    name: QName::local("itemLen"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                item_len_props,
            )
            .unwrap();

        let mut payload_len_props = base.clone();
        payload_len_props.input_value_calc_prop =
            Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
                raw: alloc::string::String::from("{ dfdl:contentLength(../count, 'bytes') }"),
                ast: dfdl_core::expr::parse_expr("dfdl:contentLength(../count, 'bytes')").unwrap(),
            })));
        let payload_len_el = sb
            .add_term_with_props(
                QName::local("payloadLen"),
                TermKind::Element(CompiledElement {
                    name: QName::local("payloadLen"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                payload_len_props,
            )
            .unwrap();

        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![count_el, item_el, tail_el, item_len_el, payload_len_el],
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

        let ok_bytes: [u8; 6] = [2, 10, 20, 7, 8, 255];
        let mut r_tree = BitReader::new(
            SliceByteSource::new(&ok_bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_tree = crate::parse_document(&schema, &mut r_tree).unwrap();

        let mut arena = InfosetArena::new();
        let mut r_arena = BitReader::new(
            SliceByteSource::new(&ok_bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r_arena, &mut arena).unwrap();
        assert_ne!(schema.schema_uid(), 0);
        assert_eq!(
            arena.schema_uid(),
            schema.schema_uid(),
            "P0: parse_into_arena must preserve schema_uid binding across complex/array elements"
        );
        assert_eq!(arena.to_document().unwrap(), doc_tree);

        // Verify assert failure message resolves `.` and `../count` directly against `InfosetArena`.
        let bad_bytes: [u8; 4] = [2, 10, 0, 255];
        let mut r_bad = BitReader::new(
            SliceByteSource::new(&bad_bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = crate::parse_into_arena(&schema, &mut r_bad, &mut arena).unwrap_err();
        assert!(
            err.message.as_str().contains("bad:0/n=2"),
            "unexpected assert error: {}",
            err.message
        );
    }
}
