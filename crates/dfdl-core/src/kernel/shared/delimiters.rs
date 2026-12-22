//! Direction-agnostic delimiter matching, case folding, whitespace, and unparse-piece
//! helpers re-exported from `crate::schema::common` so parser, unparser, and shared
//! kernel modules share one namespace without creating upward `schema -> kernel` edges.

pub use crate::schema::common::{
    decode_unparse_delimiter_pieces, delim_starts_with_char, delim_token_matches_empty,
    eq_unicode_ignore_case, first_delimiter_alternative, is_dfdl_whitespace,
    match_delim_prefix_str_with_encoding, match_delim_tokens_against_str,
    match_dfdl_string_literal, match_dfdl_string_literal_list, strip_prefix_ignore_case,
    UnparseDelimPiece,
};
pub use crate::schema::semantic::{
    parse_single_delim_tokens, split_delimiter_alternatives, DelimToken,
};
