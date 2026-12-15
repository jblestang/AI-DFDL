//! Direction-agnostic number pattern, zoned encoding, and text formatting helpers.
//!
//! Normative reference: [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166).

pub(crate) mod format;
pub(crate) mod pattern;
pub(crate) mod zoned;

pub(crate) use format::{
    apply_pattern_affixes_and_pad_compiled, decimal_sep_contains, effective_decimal_sep,
    find_decimal_sep_in, first_decimal_sep, format_text_number, format_text_number_with_compiled,
    is_numeric_zero,
};
pub(crate) use pattern::{
    apply_virtual_decimal_and_scaling_kind, format_grouped_integer, has_outer_whitespace,
    normalize_text_number_with_compiled, normalize_text_number_with_opts,
    resolve_compiled_pattern, resolve_pattern_affixes_and_sign_compiled, scale_decimal_str_pow10,
    split_exponent_parts, trim_pad_directional, validate_and_clean_integer_grouping,
    validate_and_clean_v_grouping, PatternPadPos,
};
#[cfg(test)]
pub(crate) use pattern::{
    apply_virtual_decimal_and_scaling, extract_dual_grouping_sizes, extract_pattern_affixes,
    normalize_text_number, normalize_text_number_with_policy, pattern_has_unquoted_vp,
    strip_pattern_affixes_and_pad,
};
pub(crate) use zoned::{
    encode_zoned_number_with_compiled, parse_zoned_number_with_compiled, validate_zoned_encoding,
};
#[cfg(test)]
pub(crate) use zoned::{encode_zoned_number, parse_zoned_number};
