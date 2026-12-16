//! DFDL Property Resolution, Scoping, and Inheritance Engine.
//!
//! Follows DFDL 1.0 Specification §6.3, §7, and §8.1.
//! Implements local annotation overriding, schema format defaults, and inheritance rules.
//!
//! # Architecture & Modularization
//!
//! The properties subsystem is organized into distinct domain modules following separation of concerns:
//! - [`entities`]: DFDL character and byte entity encoding, decoding, syntax validation, and regex checks (§6.3.1, §6.3.3, Appendix C).
//! - [`keys`]: Strongly typed [`PropertyKey`] enum, dynamic [`PropertyKeyName`], and [`PropertyBinding`] (§6.3).
//! - [`meta`]: Compiler-internal element/type metadata ([`PropertyMeta`]).
//! - [`scope`]: Lexical hierarchy and property delegation without deep copying ([`PropertyScope`], §13).
//! - [`store`]: Scoped property storage, namespaces, assertions, variables, and parent merging ([`PropertyStore`]).
//! - [`resolution`]: Property compilation into typed [`crate::schema::ir::ResolvedProperties`]
//!   organized by DFDL 1.0 §11–§17 categories (framing, length, text, string, number_text,
//!   number_binary, boolean, calendar, nil, groups, calc, extensions).
//!
//! Normative reference: [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 Appendix G](https://daffodil.apache.org/docs/dfdl/#_Toc62570274).

pub mod entities;
pub(crate) mod entity_parser;
pub mod keys;
pub mod meta;
pub mod resolution;
pub mod scope;
pub mod store;

#[cfg(test)]
mod tests;

pub use entities::{
    decode_dfdl_character_entities, decode_pad_character, decode_tdml_dfdl_entities,
    encode_dfdl_character_entities, has_dfdl_entities, parse_raw_byte_entity,
    validate_decode_dfdl_entities,
};
pub use keys::{NsEnvId, PropertyBinding, PropertyKey, PropertyKeyName, PropertyNamespace};
pub use meta::PropertyMeta;
pub use resolution::calendar::validate_binary_calendar_pattern;
pub use resolution::number_binary::parse_binary_float_rep;
pub use resolution::parse_byte_order;
pub use scope::PropertyScope;
pub use store::{PropertyMergePolicy, PropertyStore};
