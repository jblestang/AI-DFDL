//! Direction-agnostic number pattern, zoned encoding, and text formatting helpers.
//!
//! # Architecture Role
//! This module serves as the shared numeric kernel boundary used by both the DFDL
//! parser and unparser pipelines (`dfdl-core` kernel layer). Keeping numeric lexical
//! analysis, pattern application, scaling, and zoned-overpunch codecs in one place
//! guarantees round-trip symmetry between parsing raw input text into canonical
//! decimal/numeric strings and formatting canonical values back into wire text.
//!
//! # Submodules
//! - `format`: Decimal separator resolution, zero checks, and text number formatting
//!   for unparsing, including affix and pad placement from compiled patterns.
//! - `pattern`: ICU-style `dfdl:textNumberPattern` resolution, affix/sign extraction,
//!   grouping separator validation, outer-whitespace checks, virtual decimal (`V`)
//!   and power-of-10 (`P`) scaling, and text number normalization for parsing.
//! - `zoned`: EBCDIC and ASCII zoned decimal overpunch digit encoding/decoding and
//!   encoding-compatibility validation.
//!
//! # Key Invariants
//! - All helpers operate on direction-agnostic string/character slices and compiled
//!   pattern metadata (`CompiledNumberPattern`) without performing I/O or mutating
//!   cursor state.
//! - Virtual decimal point (`V`) and scaling (`P`) transformations follow inverse
//!   semantics between parse (`normalize_*`) and unparse (`format_*`) paths.
//! - Production callers use pre-compiled pattern variants (`*_with_compiled`) where
//!   available; convenience wrappers without pre-compiled patterns are gated behind
//!   `#[cfg(test)]` to prevent accidental runtime pattern reparsing in hot paths.
//!
//! # Normative References
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
//!   (Properties for Specific Types: Number)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
//!   (Properties Specific to Number with Text Representation)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
//!   (Properties Specific to Zoned Decimal)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//!   (Canonical lexical representations for numeric datatypes)

/// Text number separator resolution, zero detection, and unparse formatting helpers.
pub mod format;
/// ICU DecimalFormat pattern compilation helpers, affix/padding logic, grouping validation,
/// virtual decimal/scaling (`V`/`P`), and parse-time text number normalization.
pub mod pattern;
/// Pest-based ICU `textNumberPattern` compiler, validator, and diagnostics.
pub mod pattern_compile;
/// EBCDIC and ASCII zoned decimal overpunch encoding, decoding, and validation.
pub mod zoned;

// Re-export text separator lookup and unparse formatting entry points used by number kernels.
pub use format::{
    apply_pattern_affixes_and_pad_compiled, decimal_sep_contains, effective_decimal_sep,
    find_decimal_sep_in, first_decimal_sep, format_text_number, format_text_number_with_compiled,
    is_numeric_zero,
};
// Re-export pattern resolution, grouping/whitespace validation, V/P scaling, and
// parse-time normalization entry points shared across parser and unparser kernels.
pub use pattern::{
    apply_virtual_decimal_and_scaling_kind, format_grouped_integer, has_outer_whitespace,
    normalize_text_number_with_compiled, normalize_text_number_with_opts, resolve_compiled_pattern,
    resolve_pattern_affixes_and_sign_compiled, scale_decimal_str_pow10, split_exponent_parts,
    trim_pad_directional, validate_and_clean_integer_grouping, validate_and_clean_v_grouping,
    NormalizeTextNumberOpts, PatternPadPos,
};
// Re-export Pest-based number pattern compiler and validators.
pub use pattern_compile::{
    compile_and_validate_number_pattern, compile_zoned_pattern_optional,
    compute_dual_grouping_sizes, parse_number_pattern_lenient, validate_zoned_pattern,
};
// Test-only uncompiled pattern helpers that parse `textNumberPattern` on demand.
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub use pattern::{
    apply_virtual_decimal_and_scaling, extract_dual_grouping_sizes, extract_pattern_affixes,
    normalize_text_number, normalize_text_number_with_policy, pattern_has_unquoted_vp,
    strip_pattern_affixes_and_pad,
};
// Re-export production zoned decimal overpunch encode/decode and encoding validation helpers.
pub use zoned::{
    encode_zoned_number_with_compiled, parse_zoned_number_with_compiled, validate_zoned_encoding,
};
// Test-only zoned overpunch entry points without a pre-compiled pattern.
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub use zoned::{encode_zoned_number, parse_zoned_number};
