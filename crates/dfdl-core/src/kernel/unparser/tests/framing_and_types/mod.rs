#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
use crate::schema::ir::CompiledSchema;


mod framing_basic;
mod types_and_waves;

pub(super) fn wrap_term_root(
    mut b: SchemaBuilder,
    term_id: crate::schema::ir::NodeId,
) -> CompiledSchema {
    let doc_id = b
        .add_term(
            crate::types::QName::local("doc"),
            TermKind::Element(crate::schema::ir::CompiledElement {
                name: crate::types::QName::local("doc"),
                type_ir: crate::schema::ir::CompiledType::Complex(term_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b.set_root(doc_id);
    b.build().unwrap()
}
