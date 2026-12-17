use super::*;

mod core;
mod wave_text_numbers;

pub(super) fn fmt(
    v: &str,
    pat: &str,
    mode: crate::schema::ir::TextNumberRoundingMode,
    inc: Option<&str>,
) -> alloc::string::String {
    let val = crate::infoset::DfdlValue::Decimal(alloc::string::String::from(v));
    let r = crate::kernel::parser::rounding::NumberRounding {
        explicit: inc.is_some(),
        mode,
        increment: inc,
    };
    format_text_number(&val, Some(pat), ".", ",", None, r)
}

#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn props_from(pairs: &[(&str, &str)]) -> crate::schema::ir::ResolvedProperties {
    let mut s = crate::expr::properties::PropertyStore::new();
    for &(k, v) in pairs {
        s.set_property(k, v).unwrap();
    }
    s.to_resolved_properties(None).unwrap()
}

#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn parse_with_props(
    st: crate::infoset::DfdlSimpleType,
    props: crate::schema::ir::ResolvedProperties,
    input: &[u8],
) -> crate::error::DFDLResult<crate::infoset::InfosetDocument> {
    use crate::io::bitstream::BitReader;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::schema::ir::{CompiledElement, CompiledType, TermKind};
    use crate::schema::SchemaBuilder;
    use crate::types::QName;

    let mut sb = SchemaBuilder::new();
    let el = sb
        .add_term_with_props(
            QName::local("n"),
            TermKind::Element(CompiledElement {
                name: QName::local("n"),
                type_ir: CompiledType::Simple(st),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    sb.set_root(el);
    let sch = sb.build_semantic().unwrap();
    let mut reader = BitReader::new(
        SliceByteSource::new(input),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    ParserEngine::new(&sch, &mut reader).parse_document()
}

#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn root_val(doc: crate::infoset::InfosetDocument) -> crate::infoset::DfdlValue {
    match doc.root.unwrap().state {
        crate::infoset::ElementState::Value(v) => v,
        other => panic!("expected Value, got {:?}", other),
    }
}

#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn unparse_with_props(
    st: crate::infoset::DfdlSimpleType,
    props: crate::schema::ir::ResolvedProperties,
    val: crate::infoset::DfdlValue,
) -> crate::error::DFDLResult<alloc::vec::Vec<u8>> {
    use crate::infoset::{ElementState, InfosetDocument, InfosetElement};
    use crate::io::bitstream::BitWriter;
    use crate::io::sink::VecByteSink;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::ir::{CompiledElement, CompiledType, TermKind};
    use crate::schema::SchemaBuilder;
    use crate::types::QName;

    let mut sb = SchemaBuilder::new();
    let el = sb
        .add_term_with_props(
            QName::local("n"),
            TermKind::Element(CompiledElement {
                name: QName::local("n"),
                type_ir: CompiledType::Simple(st),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    sb.set_root(el);
    let sch = sb.build_semantic().unwrap();
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch, &mut writer)
        .unparse_document(&InfosetDocument::with_root(InfosetElement::simple(
            QName::local("n"),
            ElementState::Value(val),
        )))
        .map(|()| writer.into_sink().into_vec())
}
