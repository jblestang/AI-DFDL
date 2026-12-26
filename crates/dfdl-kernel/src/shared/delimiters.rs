//! Direction-agnostic delimiter matching, case folding, whitespace, and unparse-piece helpers.

#[path = "delimiter_match_rt.rs"]
mod rt;

pub use dfdl_sir::common::{
    decode_unparse_delimiter_pieces, delim_token_matches_empty, first_delimiter_alternative,
    parse_single_delim_tokens, split_delimiter_alternatives, DelimToken, UnparseDelimPiece,
};
pub use dfdl_types::util::{eq_unicode_ignore_case, strip_prefix_ignore_case};
pub use rt::{
    delim_starts_with_char, is_dfdl_whitespace, match_delim_prefix_str_with_encoding,
    match_delim_tokens_against_str, match_dfdl_string_literal, match_dfdl_string_literal_list,
};
