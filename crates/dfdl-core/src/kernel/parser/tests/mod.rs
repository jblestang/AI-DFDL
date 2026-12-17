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
        CompiledSchema, CompiledSequence, CompiledType, LengthKind, OccursCountKind,
        Representation, ResolvedProperties, SeparatorPosition, TermKind, TextTrimKind,
    };
    pub(super) use crate::types::QName;
    pub(super) use alloc::string::ToString;
    pub(super) use alloc::vec;

    pub(super) fn dummy_schema() -> crate::schema::semantic::SemanticSchema {
        dummy_schema_with_max_hex(None)
    }

    pub(super) fn dummy_schema_with_max_hex(
        max_hex: Option<usize>,
    ) -> crate::schema::semantic::SemanticSchema {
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
        builder.build_semantic().unwrap()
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
        let schema = builder.build_semantic().unwrap();
        let sem = &schema;
        let a_term = sem.semantic_term(a_id).unwrap();
        let src = SliceByteSource::new(b"foo,,");
        let mut reader = crate::io::bitstream::BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut engine = ParserEngine::new(sem, &mut reader);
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

    impl<'a> ParserEngine<'a> {
        pub(in crate::kernel::parser) fn parse_binary_value(
            &mut self,
            simple_type: DfdlSimpleType,
            props: &ResolvedProperties,
            dynamic_len: Option<usize>,
        ) -> crate::error::DFDLResult<DfdlValue> {
            let mut bin_props = props.clone();
            bin_props.representation = Representation::Binary;
            let term_ir = crate::schema::ir::CompiledTerm {
                id: crate::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(simple_type),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(bin_props),
            };
            let hir = CompiledSchema::new_for_test(
                crate::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = crate::schema::semantic::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(crate::schema::types::NodeId(0)).unwrap();
            let plan = self.schema.codec_plan(crate::schema::types::NodeId(0)).unwrap();
            let res = self.parse_binary_value_with_plan(plan, simple_type, sterm, dynamic_len);
            self.schema = prev_schema;
            res
        }

        pub(in crate::kernel::parser) fn parse_text_value(
            &mut self,
            simple_type: DfdlSimpleType,
            props: &ResolvedProperties,
            dynamic_len: Option<usize>,
            builder: &crate::infoset::InfosetBuilder,
            elem_name: Option<&str>,
        ) -> crate::error::DFDLResult<DfdlValue> {
            let term_ir = crate::schema::ir::CompiledTerm {
                id: crate::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(simple_type),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(props.clone()),
            };
            let hir = CompiledSchema::new_for_test(
                crate::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = crate::schema::semantic::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(crate::schema::types::NodeId(0)).unwrap();
            let plan = self.schema.codec_plan(crate::schema::types::NodeId(0)).unwrap();
            let res = self.parse_text_value_with_plan(
                plan,
                simple_type,
                sterm,
                dynamic_len,
                builder,
                elem_name,
            );
            self.schema = prev_schema;
            res
        }

        pub(in crate::kernel::parser) fn parse_calendar_from_digits(
            &self,
            digits: &str,
            props: &ResolvedProperties,
            simple_type: DfdlSimpleType,
        ) -> crate::error::DFDLResult<alloc::string::String> {
            let cal = crate::schema::semantic::CalendarPlan::from_term_props(simple_type, props);
            self.parse_calendar_from_digits_plan(digits, cal.as_ref(), simple_type)
        }

        pub(in crate::kernel::parser) fn parse_binary_seconds_or_millis(
            bytes: &[u8],
            props: &ResolvedProperties,
            simple_type: DfdlSimpleType,
            eff_byte_order: ByteOrder,
        ) -> crate::error::DFDLResult<alloc::string::String> {
            let cal = crate::schema::semantic::CalendarPlan::from_term_props(simple_type, props);
            Self::parse_binary_seconds_or_millis_plan(bytes, cal.as_ref(), simple_type, eff_byte_order)
        }

        pub(in crate::kernel::parser) fn evaluate_length_property(
            &mut self,
            props: &ResolvedProperties,
            elem_name: Option<&str>,
            builder: &crate::infoset::InfosetBuilder,
        ) -> crate::error::DFDLResult<Option<usize>> {
            let term_ir = crate::schema::ir::CompiledTerm {
                id: crate::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(props.clone()),
            };
            let hir = CompiledSchema::new_for_test(
                crate::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = crate::schema::semantic::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(crate::schema::types::NodeId(0)).unwrap();
            let res = self.evaluate_length_property_for_term_rep(
                sterm,
                elem_name,
                builder,
                props.representation,
            );
            self.schema = prev_schema;
            res
        }

        pub(in crate::kernel::parser) fn parse_simple_value_with_content_start(
            &mut self,
            simple_type: DfdlSimpleType,
            elem_name: Option<&str>,
            props: &ResolvedProperties,
            builder: &crate::infoset::InfosetBuilder,
        ) -> crate::error::DFDLResult<(DfdlValue, usize)> {
            let term_ir = crate::schema::ir::CompiledTerm {
                id: crate::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(simple_type),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(props.clone()),
            };
            let hir = CompiledSchema::new_for_test(
                crate::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = crate::schema::semantic::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(crate::schema::types::NodeId(0)).unwrap();
            let plan = self.schema.codec_plan(crate::schema::types::NodeId(0)).unwrap();
            let res = self.parse_simple_value_with_resolved_plan(
                plan,
                sterm,
                simple_type,
                elem_name,
                builder,
            );
            self.schema = prev_schema;
            res
        }
    }
