//! Direction-agnostic nil-character repeat and SIR-backed coercion helpers.
//!
//! Pure value coercion, literal-token parsing, and implicit binary nil sizing
//! live in [`dfdl_sir::common::coercion`] and are re-exported here so callers
//! retain a single `dfdl_kernel::shared::coercion` namespace without pulling
//! `dfdl-kernel` into compile-time `dfdl-hir`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind`
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values

use dfdl_infoset::{DfdlSimpleType, DfdlValue};
pub use dfdl_sir::common::coercion::{
    coerce_and_validate_ivc_value_with_positive, dfdl_simple_type_name, dfdl_value_type_name,
    effective_nil_representation_term, implicit_binary_nil_bytes_core, is_valid_decimal_lexical,
    parse_typed_literal_token_with_positive,
};
use dfdl_types::error::{DFDLError, DFDLResult};

/// Validates that `raw` is strictly assignable to `st` when `allowExpressionResultCoercion=false`.
///
/// Allows exact type matches and lossless XSD numeric widening pairs per DFDL 1.0 §5.3.
pub fn validate_expression_result_coercion(raw: &DfdlValue, st: &DfdlSimpleType) -> DFDLResult<()> {
    let raw_name = dfdl_value_type_name(raw);
    let target_name = dfdl_simple_type_name(st);
    if raw_name == target_name {
        return Ok(());
    }
    let compatible = matches!(
        (st, raw),
        (
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::Long,
            DfdlValue::Int(_) | DfdlValue::Short(_) | DfdlValue::Byte(_)
        ) | (
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer,
            DfdlValue::Long(_)
        ) | (
            DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger
                | DfdlSimpleType::UnsignedLong,
            DfdlValue::UnsignedInt(_) | DfdlValue::UnsignedShort(_) | DfdlValue::UnsignedByte(_)
        ) | (
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger,
            DfdlValue::UnsignedLong(_)
        ) | (
            DfdlSimpleType::Int,
            DfdlValue::Short(_) | DfdlValue::Byte(_)
        ) | (DfdlSimpleType::Short, DfdlValue::Byte(_))
            | (
                DfdlSimpleType::UnsignedInt,
                DfdlValue::UnsignedShort(_) | DfdlValue::UnsignedByte(_)
            )
            | (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedByte(_))
            | (DfdlSimpleType::Double, DfdlValue::Float(_))
    ) || match (st, raw) {
        (DfdlSimpleType::Integer, DfdlValue::Decimal(s)) => !s.contains('.'),
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Decimal(s)) => {
            !s.contains('.') && !s.starts_with('-')
        }
        _ => false,
    };
    if compatible {
        return Ok(());
    }
    let msg = alloc::format!(
        "Schema Definition Error: The expression result type '{}' must be manually cast to '{}' when allowExpressionResultCoercion is false",
        raw_name, target_name
    );
    Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg))
}

/// Coerces a `dfdl:length` expression result into a non-negative `usize` per DFDL 1.0 §12.3.
pub fn coerce_length_expr_value(val: &DfdlValue) -> DFDLResult<usize> {
    let make_err = |detail: &str| {
        DFDLError::sde(
            dfdl_types::SdeKind::ExpressionSyntax,
            &alloc::format!("Runtime Schema Definition Error: {}", detail),
        )
    };
    match val {
        DfdlValue::Int(v) if *v >= 0 => usize::try_from(*v)
            .map_err(|_| make_err("dfdl:length expression result out of usize range")),
        DfdlValue::Long(v) if *v >= 0 => usize::try_from(*v)
            .map_err(|_| make_err("dfdl:length expression result out of usize range")),
        DfdlValue::Short(v) if *v >= 0 => usize::try_from(*v)
            .map_err(|_| make_err("dfdl:length expression result out of usize range")),
        DfdlValue::Byte(v) if *v >= 0 => usize::try_from(*v)
            .map_err(|_| make_err("dfdl:length expression result out of usize range")),
        DfdlValue::Int(_) | DfdlValue::Long(_) | DfdlValue::Short(_) | DfdlValue::Byte(_) => {
            Err(make_err(&alloc::format!(
                "dfdl:length expression result must be non-negative, evaluated to ({})",
                val
            )))
        }
        DfdlValue::UnsignedInt(v) => usize::try_from(*v)
            .map_err(|_| make_err("dfdl:length expression result out of usize range")),
        DfdlValue::UnsignedLong(v) => usize::try_from(*v)
            .map_err(|_| make_err("dfdl:length expression result out of usize range")),
        DfdlValue::UnsignedShort(v) => Ok(usize::from(*v)),
        DfdlValue::UnsignedByte(v) => Ok(usize::from(*v)),
        DfdlValue::Float(v) => {
            if *v < 0.0 {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    v
                )))
            } else {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be a non-negative integer, evaluated to Float ({})",
                    v
                )))
            }
        }
        DfdlValue::Double(v) => {
            if *v < 0.0 {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    v
                )))
            } else {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be a non-negative integer, evaluated to Double ({})",
                    v
                )))
            }
        }
        DfdlValue::Decimal(ref s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('-') {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    trimmed
                )))
            } else {
                dfdl_core::util::parse_non_neg_integral_decimal(trimmed).ok_or_else(|| {
                    make_err(&alloc::format!(
                        "dfdl:length expression result must be a non-negative integer, evaluated to ({})",
                        trimmed
                    ))
                })
            }
        }
        DfdlValue::String(ref s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('-') {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    trimmed
                )))
            } else {
                trimmed.parse::<usize>().map_err(|_| {
                    make_err(&alloc::format!(
                        "dfdl:length expression result must be a non-negative integer, evaluated to '{}'",
                        trimmed
                    ))
                })
            }
        }
        _ => Err(make_err(&alloc::format!(
            "dfdl:length expression result must be a non-negative integer, evaluated to ({})",
            val
        ))),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod rt04_tests {
    use super::coerce_length_expr_value;
    use dfdl_infoset::DfdlValue;

    /// Verifies checked `dfdl:length` expression coercion across valid widths, negative inputs,
    /// and overflowing `Decimal` integers.
    #[test]
    fn test_rt04_coerce_length_expr_checked_conversions() {
        assert_eq!(coerce_length_expr_value(&DfdlValue::Byte(7)).unwrap(), 7);
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::Short(512)).unwrap(),
            512
        );
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::Int(4096)).unwrap(),
            4096
        );
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::UnsignedByte(255)).unwrap(),
            255
        );
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::UnsignedShort(65535)).unwrap(),
            65535
        );
        assert!(coerce_length_expr_value(&DfdlValue::Byte(-1)).is_err());
        assert!(coerce_length_expr_value(&DfdlValue::Long(-42)).is_err());
        assert!(coerce_length_expr_value(&DfdlValue::Decimal(
            "999999999999999999999999999999999999999".into()
        ))
        .is_err());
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
        let decoded = dfdl_core::properties::decode_dfdl_character_entities(first_alt);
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
