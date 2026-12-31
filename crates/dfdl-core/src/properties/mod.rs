//! DFDL Property Vocabulary, Entity Codec, and Dynamic Property Parsers.
//!
//! Follows DFDL 1.0 Specification §6.3, §7, and §8.1.
//! Compile-time property storage (`PropertyStore`), scoping (`PropertyScope`), metadata
//! (`PropertyMeta`), and resolution into `ResolvedProperties` live in the `dfdl-hir` crate.
//!
//! # Architecture & Modularization
//!
//! - [`entities`]: DFDL character and byte entity encoding, decoding, syntax validation, and regex checks (§6.3.1, §6.3.3, Appendix C).
//! - [`keys`]: Strongly typed [`PropertyKey`] enum, dynamic [`PropertyKeyName`], and [`PropertyBinding`] (§6.3).
//! - [`parsers`]: Pure string parsers for dynamic properties (`byteOrder`, nil values, text-number distinctness).
//!
//! Normative reference: [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 Appendix G](https://daffodil.apache.org/docs/dfdl/#_Toc62570274).

pub mod entities;
#[doc(hidden)]
pub mod entity_parser;
pub mod keys;
pub mod parsers;
pub mod syntax;

pub use entities::{
    decode_dfdl_character_entities, decode_pad_character, decode_tdml_dfdl_entities,
    encode_dfdl_character_entities, has_dfdl_entities, parse_raw_byte_entity,
    validate_decode_dfdl_entities,
};
pub use keys::{
    DefinedProperties, NsEnvId, PropertyBinding, PropertyKey, PropertyKeyName, PropertyNamespace,
};
pub use parsers::{
    parse_byte_order, validate_literal_character_nil_value, validate_logical_value_nil_value,
    validate_text_standard_distinctness, TextStandardDistinctness,
};
pub use syntax::PropertySyntax;
