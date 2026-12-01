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
        ResolvedProperties, TermKind, TextTrimKind,
    };
    pub(super) use crate::types::QName;
    pub(super) use alloc::string::ToString;
    pub(super) use alloc::vec;

    pub(super) fn dummy_schema() -> CompiledSchema {
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let _ = builder
            .add_term(crate::types::QName::local("root"), TermKind::Element(elem))
            .unwrap();
        builder.build().unwrap()
    }


mod basics_and_choices;
mod binary_comprehensive;
mod clusters_and_occurs;
mod delimiters_and_edges;
mod engine;
