//! Value coercion, literal-token parsing, implicit binary nil sizing, and nil-character repeat helpers.

#[path = "coercion_core.rs"]
mod core;

use dfdl_infoset::DfdlSimpleType;
pub use self::core::{
    coerce_and_validate_ivc_value_with_positive, coerce_length_expr_value, dfdl_simple_type_name,
    dfdl_value_type_name, effective_nil_representation_term, implicit_binary_nil_bytes_core,
    is_valid_decimal_lexical, parse_typed_literal_token_with_positive,
    validate_expression_result_coercion,
};

/// Compiles a raw `dfdl:occursStopValue` list into a [`dfdl_sir::semantic::CompiledStopValues`].
#[must_use]
pub fn compile_stop_values(
    raw: &str,
    simple_type: Option<DfdlSimpleType>,
    positive_int: bool,
) -> dfdl_sir::semantic::CompiledStopValues {
    use dfdl_sir::common::{decode_unparse_delimiter_pieces, UnparseDelimPiece};
    use dfdl_sir::semantic::{CompiledStopToken, CompiledStopValues, StopTypedValue};

    let mut allows_es = false;
    let mut tokens = alloc::vec::Vec::new();
    for tok in raw.split_whitespace() {
        let is_es = tok == "%ES;";
        let decoded_str = if is_es {
            alloc::string::String::new()
        } else {
            dfdl_core::properties::decode_dfdl_character_entities(tok)
        };
        if is_es || decoded_str.is_empty() {
            allows_es = true;
        }
        let typed_val = simple_type.and_then(|st| {
            parse_typed_literal_token_with_positive(&decoded_str, st, positive_int)
                .and_then(|v| StopTypedValue::from_dfdl_value(&v))
        });
        tokens.push(CompiledStopToken {
            is_es,
            decoded: decoded_str.into_boxed_str(),
            typed_val,
        });
    }
    let first_alt = raw.split_whitespace().next().unwrap_or(raw);
    let unparse_has_nl = first_alt.contains("%NL;");
    let unparse_has_raw_byte = first_alt.contains("%#r");
    let unparse_decoded_text = if !unparse_has_nl && !unparse_has_raw_byte {
        let mut s = alloc::string::String::new();
        for piece in decode_unparse_delimiter_pieces(first_alt, "\n") {
            if let UnparseDelimPiece::Text(t) = piece {
                s.push_str(&t);
            }
        }
        Some(s.into_boxed_str())
    } else {
        None
    };
    CompiledStopValues {
        allows_es,
        tokens: tokens.into_boxed_slice(),
        simple_type,
        positive_int,
        unparse_first_alt: alloc::boxed::Box::from(first_alt),
        unparse_has_nl,
        unparse_has_raw_byte,
        unparse_decoded_text,
    }
}

/// Computes the byte width of one `nilKind="literalCharacter"` nil character under `eff_encoding`.
///
/// Inspects the first alternative of `nil_val`: raw-byte entities (`%#rXX;`)
/// occupy 1 byte directly; otherwise decodes the first character entity and
/// measures its encoded byte length under `eff_encoding`, falling back to
/// `ceil(encoding_unit_bits / 8)`.
///
/// # Arguments
///
/// - `eff_encoding`: Active character encoding (`EncodingKind`) of the term.
/// - `nil_val`: Raw `dfdl:nilValue` specification string (possibly whitespace-separated alternatives).
///
/// # Returns
///
/// Byte width (`>= 1`) of a single fill/nil character in `eff_encoding`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL String Literals
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
#[inline]
fn literal_nil_char_byte_width(
    eff_encoding: &dfdl_core::encoding::EncodingKind,
    nil_val: &str,
) -> usize {
    // Only the first nil alternative determines the repeated fill character width.
    let first_alt = crate::shared::delimiters::first_delimiter_alternative(nil_val);
    if !first_alt.is_empty() {
        // Single `%#rXX;` raw-byte entity always represents exactly 1 byte.
        if let Ok(tokens) = dfdl_sir::semantic::parse_single_delim_tokens(first_alt) {
            if matches!(
                tokens.as_slice(),
                [dfdl_sir::semantic::DelimToken::RawByte(_)]
            ) {
                return 1;
            }
        }
        // Decode DFDL character entities (e.g. `%SP;`, `%NUL;`) and encode the first char.
        let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(first_alt);
        if let Some(ch) = decoded.chars().next() {
            let mut buf = [0u8; 4];
            let ch_str = ch.encode_utf8(&mut buf);
            return dfdl_core::encoding::encode_text_string(ch_str, eff_encoding)
                .len()
                .max(1);
        }
    }
    // Fallback for empty nil specification: round encoding unit bit width up to whole bytes.
    dfdl_core::encoding::encoding_unit_bits(eff_encoding)
        .div_ceil(8)
        .max(1)
}

/// Geometry and length metadata for [`literal_character_repeat_count_core`].
#[derive(Debug, Clone, Copy)]
pub struct LiteralCharRepeatSpec<'a> {
    /// Explicit element length in `length_units`, if `LengthKind::Explicit`.
    pub explicit_len: Option<usize>,
    /// Effective `Representation` (`Text` or `Binary`).
    pub eff_rep: dfdl_sir::types::Representation,
    /// Effective `LengthKind` of the element.
    pub length_kind: dfdl_sir::types::LengthKind,
    /// Units (`Characters`, `Bytes`, or `Bits`) of `explicit_len` / `implicit_str_len`.
    pub length_units: dfdl_sir::types::LengthUnits,
    /// Optional XSD `maxLength`/`length` facet count for implicit text strings.
    pub implicit_str_len: Option<usize>,
    /// Optional implicit binary representation size in bytes.
    pub implicit_bin_bytes: Option<usize>,
    /// Active `EncodingKind`.
    pub eff_encoding: &'a dfdl_core::encoding::EncodingKind,
    /// Raw `dfdl:nilValue` literal specification.
    pub nil_val: &'a str,
}

/// Computes the number of `nilKind="literalCharacter"` characters expected or emitted per DFDL §13.15
/// using lowered SIR metadata.
///
/// Resolves effective nil representation, optional implicit `xs:string` facet
/// length (`maxLength` or `length`), and optional implicit binary byte length
/// from `term` and `schema`, then delegates to `literal_character_repeat_count_core`.
///
/// # Arguments
///
/// - `explicit_len`: Evaluated explicit `dfdl:length` when `LengthKind::Explicit`, in `term.framing.length_units`.
/// - `simple_type`: Optional `DfdlSimpleType` of `term`.
/// - `term`: Lowered `SemanticTerm` carrying framing and XSD facets.
/// - `schema`: Parent `SemanticSchema` for binary format/calendar lookups.
/// - `eff_encoding`: Active `EncodingKind` for character width calculation.
/// - `nil_val`: Raw `dfdl:nilValue` property string.
/// - `eff_len_kind`: Effective `LengthKind` of the element.
///
/// # Returns
///
/// Number of literal nil characters to match on parse or emit on unparse (`0` when explicit length is `0`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind`
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `dfdl:lengthUnits`
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
pub fn literal_character_repeat_count_term(
    explicit_len: Option<usize>,
    simple_type: Option<DfdlSimpleType>,
    term: &dfdl_sir::semantic::SemanticTerm,
    schema: &dfdl_sir::semantic::SemanticSchema,
    eff_encoding: &dfdl_core::encoding::EncodingKind,
    nil_val: &str,
    eff_len_kind: dfdl_sir::types::LengthKind,
) -> usize {
    let eff_rep = effective_nil_representation_term(simple_type, term.framing.representation);
    // Implicit text lengths derive from XSD maxLength or length facets.
    let imp_str_len = if eff_len_kind == dfdl_sir::types::LengthKind::Implicit {
        term.facets().and_then(|f| f.max_length.or(f.length))
    } else {
        None
    };
    literal_character_repeat_count_core(&LiteralCharRepeatSpec {
        explicit_len,
        eff_rep,
        length_kind: eff_len_kind,
        length_units: term.framing.length_units,
        implicit_str_len: imp_str_len,
        implicit_bin_bytes: simple_type
            .and_then(|st| implicit_binary_nil_bytes_term(st, term, schema)),
        eff_encoding,
        nil_val,
    })
}

/// Computes the character repeat count for `nilKind="literalCharacter"` from
/// explicit or implicit length metadata and encoding character widths.
pub fn literal_character_repeat_count_core(spec: &LiteralCharRepeatSpec<'_>) -> usize {
    let LiteralCharRepeatSpec {
        explicit_len,
        eff_rep,
        length_kind,
        length_units,
        implicit_str_len,
        implicit_bin_bytes,
        eff_encoding,
        nil_val,
    } = *spec;
    let char_byte_width = literal_nil_char_byte_width(eff_encoding, nil_val);
    let cb_opt = dfdl_core::encoding::encoding_char_bits(eff_encoding);
    // Use explicit length if present, otherwise fall back to implicit text facet length.
    let effective_len = explicit_len.or_else(|| {
        (eff_rep == dfdl_sir::types::Representation::Text
            && length_kind == dfdl_sir::types::LengthKind::Implicit)
            .then_some(implicit_str_len)
            .flatten()
    });
    match effective_len {
        Some(l) => match length_units {
            // Length already expressed in characters.
            dfdl_sir::types::LengthUnits::Characters => l,
            // Convert bytes to bits (fixed-width encodings) or divide by char_byte_width (variable-width).
            dfdl_sir::types::LengthUnits::Bytes => {
                if let Some(cb) = cb_opt {
                    l.saturating_mul(8).checked_div(cb).unwrap_or(0)
                } else {
                    l.checked_div(char_byte_width).unwrap_or(0)
                }
            }
            // Convert bits directly via fixed char bit-width, or via whole bytes for UTF-8/variable encodings.
            dfdl_sir::types::LengthUnits::Bits => {
                // Zero-length explicit fields always require 0 fill/nil characters.
                if l == 0 {
                    0
                } else if let Some(cb) = cb_opt {
                    l.checked_div(cb).unwrap_or(0)
                } else {
                    // Variable-width encodings must accumulate whole bytes before dividing by char width.
                    l.checked_div(8)
                        .and_then(|b| b.checked_div(char_byte_width))
                        .unwrap_or(0)
                }
            }
        },
        None => {
            // Implicit binary elements repeat at least once across their implicit byte footprint.
            if eff_rep == dfdl_sir::types::Representation::Binary {
                let bytes = implicit_bin_bytes.unwrap_or(1);
                bytes.checked_div(char_byte_width).unwrap_or(1).max(1)
            } else {
                // Unbounded/delimited text elements with no explicit length expect a single literal character.
                1
            }
        }
    }
}

/// Compares two `DfdlValue` instances by DFDL logical value under simple type `st`.
///
/// Used when matching parsed infoset values against `dfdl:occursStopValue` or
/// `dfdl:nilValue` (`nilKind="literalValue"`). Applies type-appropriate equality:
/// - `String`: exact or Unicode case-folded equality (`ignore_case`).
/// - `Decimal` / `Integer` / `NonNegativeInteger`: normalized decimal string
///   comparison (e.g. `"+1.50"` equals `"1.5"`).
/// - `Float` / `Double`: numeric comparison in `f64` treating `NaN == NaN` as
///   equal so `NaN` nil/stop literals match `NaN` values.
/// - `Date` / `Time` / `DateTime`: trimmed lexical equality.
/// - Fixed-width integers: exact comparison widened to `i128`.
///
/// # Arguments
///
/// - `lhs`: Left-hand `DfdlValue`.
/// - `rhs`: Right-hand `DfdlValue`.
/// - `st`: Governing `DfdlSimpleType` determining logical comparison semantics.
/// - `ignore_case`: When `true` and `st == DfdlSimpleType::String`, compares using Unicode case folding.
///
/// # Returns
///
/// `true` if `lhs` and `rhs` are logically equivalent under `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Occurs Stop Value
pub use dfdl_sir::common::dfdl_values_logically_equal;

/// Returns the implicit binary byte length used when `dfdl:nilKind="literalCharacter"` or
/// `"literalValue"` is evaluated or serialized on a binary simple element without an explicit length (DFDL §13.15).
///
/// Extracts `binary_number_rep`, XSD `maxLength`/`length` facets, and
/// `binary_rep` calendar settings from `term` and `schema`, delegating to
/// `implicit_binary_nil_bytes_core`.
///
/// # Arguments
///
/// - `st`: Element `DfdlSimpleType`.
/// - `term`: Lowered `SemanticTerm` providing XSD facets.
/// - `schema`: Parent `SemanticSchema` providing binary number and calendar properties.
///
/// # Returns
///
/// `Some(byte_len)` for fixed-size binary types, or `None` when the type has no
/// implicit binary byte size (e.g. packed/BCD multi-byte numbers or unlengthed `hexBinary`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind` (`implicit`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
pub fn implicit_binary_nil_bytes_term(
    st: DfdlSimpleType,
    term: &dfdl_sir::semantic::SemanticTerm,
    schema: &dfdl_sir::semantic::SemanticSchema,
) -> Option<usize> {
    let bin_num_rep = schema
        .term_binary_format(term.id)
        .map_or_else(Default::default, |b| b.binary_number_rep);
    let max_or_len = term.facets().and_then(|f| f.max_length.or(f.length));
    let bin_cal_rep = schema
        .term_calendar(term.id)
        .map_or_else(Default::default, |c| c.binary_rep);
    implicit_binary_nil_bytes_core(st, bin_num_rep, max_or_len, bin_cal_rep)
}

/// Validates direction-agnostic `dfdl:nilKind` / `dfdl:nilValue` configuration invariants.
///
/// Enforces:
/// - Complex nillable elements only allow `nilKind="literalValue"` and `nilValue="%ES;"`.
/// - `nilKind="literalCharacter"` validates each whitespace-separated token as a single
///   character or raw-byte entity.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when any constraint is violated.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
pub fn validate_nil_config(
    term: &dfdl_sir::semantic::SemanticTerm,
    nil_plan: &dfdl_sir::semantic::NilPlan,
) -> dfdl_types::error::DFDLResult<()> {
    validate_nil_config_fields(
        term.complex_child_id().is_some(),
        &term.name.local_name,
        nil_plan.nil_kind,
        nil_plan.nil_value.as_deref(),
    )
}

/// Pure field-level implementation of [`validate_nil_config`] so callers without a full
/// `SemanticTerm`/`NilPlan` (including unit tests) can validate nil invariants directly.
pub fn validate_nil_config_fields(
    is_complex: bool,
    elem_name: &str,
    nil_kind: dfdl_sir::types::NilKind,
    nil_value: Option<&str>,
) -> dfdl_types::error::DFDLResult<()> {
    use dfdl_sir::types::NilKind;
    use dfdl_types::error::{DFDLError, DFDLErrorKind};

    if is_complex {
        if nil_kind != NilKind::LiteralValue {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                    elem_name
                ),
            ));
        }
        if let Some(nv) = nil_value {
            if nv.trim() != "%ES;" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                        elem_name, nv
                    ),
                ));
            }
        }
    }
    if nil_kind == NilKind::LiteralCharacter {
        if let Some(nil_raw) = nil_value {
            dfdl_core::properties::validate_literal_character_nil_value(nil_raw)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod nil_config_tests {
    use super::validate_nil_config_fields;
    use dfdl_sir::types::NilKind;

    #[test]
    fn validates_complex_and_literal_character_nil_config() {
        assert!(validate_nil_config_fields(true, "c", NilKind::LiteralValue, Some("%ES;")).is_ok());
        assert!(validate_nil_config_fields(true, "c", NilKind::LogicalValue, Some("0")).is_err());
        assert!(validate_nil_config_fields(true, "c", NilKind::LiteralValue, Some("NIL")).is_err());
        assert!(validate_nil_config_fields(false, "s", NilKind::LiteralCharacter, Some("0")).is_ok());
        assert!(validate_nil_config_fields(false, "s", NilKind::LiteralCharacter, Some("ab")).is_err());
    }
}
