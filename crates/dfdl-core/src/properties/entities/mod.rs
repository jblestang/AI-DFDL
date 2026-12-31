//! DFDL Character and Byte Entities (DFDL 1.0 §6.3.1, Appendix C & §13.2.1).
//!
//! # Architecture Role
//! Provides schema-compile-time and runtime validation, encoding, and decoding for DFDL
//! string literal properties (`DFDL String Literal` and `List of DFDL String Literal`),
//! XPath `dfdl:decodeDFDLEntities` / `dfdl:encodeDFDLEntities` built-in functions, and
//! TDML test-case character-entity expansion.
//!
//! # Key Invariants
//! - All entity tokenization delegates to `super::entity_parser::parse_entity_tokens`, ensuring
//!   consistent recognition of `%%`, `%,`, named entities (`%SP;`, `%NL;`, `%WSP*;`, `%ES;`),
//!   hex/decimal character entities (`%#x...;`, `%#...;`, `%#d...;`), and raw byte entities (`%#rXX;`).
//! - Raw byte entities (`%#rXX;`) may only appear in properties that accept byte-level framing
//!   or fill semantics, and cannot be combined with ordinary characters or character entities
//!   within the same whitespace-separated token (DFDL 1.0 §6.3.1.4).
//! - Properties typed as `"DFDL Expression or DFDL String Literal"` bypass entity validation at
//!   schema compile time when `{...}` expression syntax is present and are re-validated after
//!   runtime evaluation via `validate_dfdl_property_entities_evaluated`.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expression Syntax)
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (DFDL Regular Expressions)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and Separator Rules)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Scheme Properties)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Properties)
//! - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Text Boolean Properties)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:decodeDFDLEntities` / `dfdl:encodeDFDLEntities`)
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (Regular Expressions)
//! - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) (DFDL Character and Byte Entities)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)

extern crate alloc;

pub mod codec;
pub mod runtime_props;
pub mod validate;

/// Re-exports DFDL 1.0 Section 19 regular-expression validation directly from `dfdl_regex`.
#[doc(hidden)]
pub use dfdl_regex::is_valid_dfdl_regex;

pub use codec::{
    decode_dfdl_character_entities, decode_pad_character, decode_tdml_dfdl_entities,
    encode_dfdl_character_entities, eq_ignore_case, has_dfdl_entities, parse_raw_byte_entity,
    validate_decode_dfdl_entities,
};
pub use runtime_props::{
    decode_and_validate_runtime_number_prop, validate_and_decode_text_boolean_reps,
};
pub use validate::{
    property_allows_expressions, validate_dfdl_property_entities,
    validate_dfdl_property_entities_evaluated,
};
