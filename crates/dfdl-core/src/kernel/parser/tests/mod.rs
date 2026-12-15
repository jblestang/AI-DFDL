#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

    pub(super) use super::*;
    pub(super) use super::binary::*;
    pub(super) use super::delimiters::*;
    pub(super) use super::element::*;
    pub(super) use super::calendar::*;
    pub(super) use super::numbers::*;
    pub(super) use crate::infoset::{DfdlSimpleType, DfdlValue};
    pub(super) use crate::infoset::tree::InfosetNode;
    pub(super) use crate::io::source::SliceByteSource;
    pub(super) use crate::io::traits::{BitOrder, ByteOrder};
    pub(super) use crate::schema::builder::SchemaBuilder;
    pub(super) use crate::schema::ir::{
        CalendarCheckPolicy, CalendarFirstDayOfWeek, CompiledChoice, CompiledElement,
        CompiledSequence, CompiledType, LengthKind, OccursCountKind, Representation,
        ResolvedProperties, SeparatorPosition, TermKind, TextTrimKind,
    };
    pub(super) use crate::types::QName;
    pub(super) use alloc::string::ToString;
    pub(super) use alloc::vec;

    pub(super) fn dummy_schema() -> CompiledSchema {
        dummy_schema_with_max_hex(None)
    }

    pub(super) fn dummy_schema_with_max_hex(max_hex: Option<usize>) -> CompiledSchema {
        let mut builder = SchemaBuilder::new();
        builder.max_hex_binary_length_in_bytes = max_hex;
        let elem = CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root = builder
            .add_term(crate::types::QName::local("root"), TermKind::Element(elem))
            .unwrap();
        builder.set_root(root);
        builder.build().unwrap()
    }


mod basics_and_choices;
mod binary_comprehensive;
mod clusters_and_occurs;
mod engine;
mod internal_delimiters;
mod internal_engine_and_pous;
mod internal_scalars_and_framing;

    #[test]
    fn test_unordered_separator_longer_enclosing_terminator_reports_enclosing_delim() {
        let mut builder = SchemaBuilder::new();
        let a_id = builder
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(5),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_id = builder
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![a_id],
                }),
                ResolvedProperties {
                    sequence_kind: crate::schema::ir::SequenceKind::Unordered,
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Postfix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root_id = builder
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
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(",,".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();
        let a_term = schema.get_term(a_id).unwrap();
        let TermKind::Element(ref a_elem) = a_term.kind else {
            panic!("expected element term");
        };
        let src = SliceByteSource::new(b"foo,,");
        let mut reader = crate::io::bitstream::BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut engine = ParserEngine::new(&schema, &mut reader);
        engine
            .in_scope_terminators
            .push(crate::schema::ir::InScopeDelimiter::new(
                ",,".into(),
                false,
                crate::encoding::EncodingKind::Utf8,
            ));
        let mut ib = crate::infoset::InfosetBuilder::new();
        let mut treat_as_absent = false;
        let err = engine
            .parse_single_unordered_element_occurrence(
                a_term,
                a_elem,
                &mut ib,
                Some(","),
                SeparatorPosition::Postfix,
                crate::schema::ir::AlignmentKind::Automatic,
                BitOrder::MostSignificantBitFirst,
                0,
                0,
                false,
                &mut treat_as_absent,
            )
            .unwrap_err();
        let msg = alloc::format!("{}", err);
        assert!(
            msg.contains("Found enclosing delimiter")
                && msg.contains("in-scope terminator matches longer than separator"),
            "unexpected error: {}",
            msg
        );
        let _ = root_id;
    }
