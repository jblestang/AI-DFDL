//! Type naming, expression result coercion, and IVC/OVC validation helpers.
//!
//! This module lives in `dfdl_sir::common` so HIR validation/lowering, parser,
//! and unparser engines share identical DFDL type-coercion, literal-token parsing,
//! and nil-representation semantics without upward `hir -> kernel` dependencies.
//!
//! # Responsibilities
//!
//! - **Strict expression coercion checks**: `validate_expression_result_coercion`
//!   enforces `dfdl:allowExpressionResultCoercion="false"` rules before
//!   assigning an XPath expression result to a target simple type.
//! - **IVC/OVC value coercion**: `coerce_and_validate_ivc_value_with_positive`
//!   converts evaluated `dfdl:inputValueCalc` and `dfdl:outputValueCalc` values
//!   (primitives, floats, decimal strings, and lexical strings) into the
//!   target `DfdlSimpleType`, enforcing signedness, integer bounds, and
//!   `xs:positiveInteger` constraints.
//! - **Literal token & nil helpers**: parses `dfdl:nilValue` and
//!   `dfdl:occursStopValue` tokens, computes `nilKind="literalCharacter"`
//!   repeat counts and implicit binary nil byte widths, and compares logical
//!   `DfdlValue` instances.
//! - **Length expression coercion**: `coerce_length_expr_value` validates
//!   `dfdl:length` expression results as non-negative `usize` lengths.
//!
//! # Key Invariants
//!
//! - Arbitrary-precision XSD decimal/integer types (`xs:decimal`, `xs:integer`,
//!   `xs:nonNegativeInteger`, `xs:positiveInteger`) are represented as
//!   canonical lexical strings in `DfdlValue::Decimal` so coercion and logical
//!   comparison never lose precision through IEEE-754 rounding.
//! - The crate is `no_std` + `alloc`; all formatting and string construction
//!   uses `alloc` without `std` dependencies.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) — Simple Element Properties
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Datatypes

extern crate alloc;
mod ivc;
mod literal;

pub use self::ivc::{coerce_and_validate_ivc_value_with_positive, is_valid_decimal_lexical};
pub use self::literal::parse_typed_literal_token_with_positive;

use alloc::vec::Vec;

use dfdl_infoset::{DfdlSimpleType, DfdlValue};
use dfdl_types::error::{DFDLError, DFDLResult};

/// Returns the canonical diagnostic type name for a runtime `DfdlValue` variant.
///
/// Used primarily in Schema Definition Error diagnostics (for example, by
/// `validate_expression_result_coercion`) so runtime value types can be
/// compared directly by name against `dfdl_simple_type_name`.
///
/// # Arguments
///
/// - `val`: Runtime `DfdlValue` whose variant name is requested.
///
/// # Returns
///
/// A `'static` PascalCase type-name slice corresponding to the variant of `val`
/// (e.g. `"Int"`, `"UnsignedLong"`, `"Decimal"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
pub fn dfdl_value_type_name(val: &DfdlValue) -> &'static str {
    match val {
        // Textual scalar value.
        DfdlValue::String(_) => "String",
        // Signed fixed-width binary integer variants.
        DfdlValue::Int(_) => "Int",
        DfdlValue::Long(_) => "Long",
        DfdlValue::Short(_) => "Short",
        DfdlValue::Byte(_) => "Byte",
        // Unsigned fixed-width binary integer variants.
        DfdlValue::UnsignedLong(_) => "UnsignedLong",
        DfdlValue::UnsignedInt(_) => "UnsignedInt",
        DfdlValue::UnsignedShort(_) => "UnsignedShort",
        DfdlValue::UnsignedByte(_) => "UnsignedByte",
        // Boolean and IEEE-754 floating-point variants.
        DfdlValue::Boolean(_) => "Boolean",
        DfdlValue::Float(_) => "Float",
        DfdlValue::Double(_) => "Double",
        // Opaque byte array and calendar variants.
        DfdlValue::HexBinary(_) => "HexBinary",
        DfdlValue::DateTime(_) => "DateTime",
        DfdlValue::Date(_) => "Date",
        DfdlValue::Time(_) => "Time",
        // Arbitrary-precision lexical decimal/integer variant.
        DfdlValue::Decimal(_) => "Decimal",
    }
}

/// Returns the canonical diagnostic type name for a schema-level `DfdlSimpleType`.
///
/// The returned strings deliberately align with `dfdl_value_type_name` for
/// shared variants while also distinguishing `Integer` and
/// `NonNegativeInteger` (both of which use `DfdlValue::Decimal` at runtime).
///
/// # Arguments
///
/// - `st`: Schema `DfdlSimpleType` descriptor to name.
///
/// # Returns
///
/// A `'static` PascalCase type-name slice for `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
pub fn dfdl_simple_type_name(st: &DfdlSimpleType) -> &'static str {
    match st {
        // String and signed fixed-width integer types.
        DfdlSimpleType::String => "String",
        DfdlSimpleType::Int => "Int",
        DfdlSimpleType::Long => "Long",
        DfdlSimpleType::Short => "Short",
        DfdlSimpleType::Byte => "Byte",
        // Unsigned fixed-width integer types.
        DfdlSimpleType::UnsignedLong => "UnsignedLong",
        DfdlSimpleType::UnsignedInt => "UnsignedInt",
        DfdlSimpleType::UnsignedShort => "UnsignedShort",
        DfdlSimpleType::UnsignedByte => "UnsignedByte",
        // Boolean and IEEE-754 floating-point types.
        DfdlSimpleType::Boolean => "Boolean",
        DfdlSimpleType::Float => "Float",
        DfdlSimpleType::Double => "Double",
        // Binary hex and calendar types.
        DfdlSimpleType::HexBinary => "HexBinary",
        DfdlSimpleType::DateTime => "DateTime",
        DfdlSimpleType::Date => "Date",
        DfdlSimpleType::Time => "Time",
        // Arbitrary-precision decimal and derived integer types.
        DfdlSimpleType::Decimal => "Decimal",
        DfdlSimpleType::Integer => "Integer",
        DfdlSimpleType::NonNegativeInteger => "NonNegativeInteger",
    }
}

/// Constructs a `DFDLErrorKind::Parse` error tagged with `ValueOutOfRange`.
///
/// Attaching `DFDLErrorCode::ValueOutOfRange` allows callers (such as choice
/// discriminators or speculative backtracking) to distinguish numeric bounds
/// failures from structural or syntax errors.
///
/// # Arguments
///
/// - `msg`: Human-readable range-violation diagnostic message.
///
/// # Returns
///
/// A `DFDLError` carrying `DFDLErrorKind::Parse` and `DFDLErrorCode::ValueOutOfRange`.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) — Processing Errors
#[inline]
pub(super) fn out_of_range_parse(msg: &str) -> DFDLError {
    DFDLError::parse(dfdl_types::ParseKind::ValueOutOfRange, msg)
        .with_code(dfdl_types::error::DFDLErrorCode::ValueOutOfRange)
}

/// Decodes a whitespace-trimmed hexadecimal string into `DfdlValue::HexBinary`.
///
/// Enforces XSD `xs:hexBinary` lexical constraints: the cleaned string must have
/// an even number of ASCII hexadecimal digits (`[0-9a-fA-F]`), where every pair
/// of characters encodes one byte in big-endian nibble order.
///
/// # Arguments
///
/// - `raw_for_err`: Original uncleaned value formatted in parse error messages.
/// - `clean`: Whitespace-trimmed candidate hexadecimal string.
///
/// # Returns
///
/// `Ok(DfdlValue::HexBinary(bytes))` with `clean.len() / 2` decoded bytes.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` if `clean` has odd length or contains any
/// non-hexadecimal character.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `hexBinary`
pub(super) fn parse_hex_binary_str(
    raw_for_err: &dyn core::fmt::Display,
    clean: &str,
) -> DFDLResult<DfdlValue> {
    // Reject odd-length strings or non-hex digits per xs:hexBinary lexical space.
    if clean.len().is_multiple_of(2) && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut bytes = Vec::with_capacity(clean.len() / 2);
        // Pack each consecutive pair of ASCII hex nibbles into one output byte.
        for i in (0..clean.len()).step_by(2) {
            if let (Some(h1), Some(h2)) = (
                clean
                    .as_bytes()
                    .get(i)
                    .and_then(|&b| (b as char).to_digit(16)),
                clean
                    .as_bytes()
                    .get(i.saturating_add(1))
                    .and_then(|&b| (b as char).to_digit(16)),
            ) {
                bytes.push(((h1 << 4) | h2) as u8);
            }
        }
        Ok(DfdlValue::HexBinary(bytes))
    } else {
        Err(DFDLError::parse(
            dfdl_types::ParseKind::ConversionFailed,
            &alloc::format!(
                "Parse Error: Cannot convert '{}' to xs:hexBinary",
                raw_for_err
            ),
        ))
    }
}

/// Validates the `xs:positiveInteger` (`> 0`) facet when required by the schema type.
///
/// Because `DfdlSimpleType` maps `xs:positiveInteger` onto `Integer` or
/// `NonNegativeInteger` with an extra `is_positive_int` flag, callers pass
/// precomputed `is_non_pos` (`<= 0`) to reject zero and negative values uniformly.
///
/// # Arguments
///
/// - `raw_for_err`: Original value displayed in the error message.
/// - `is_positive_int`: `true` when the target XSD type requires values strictly `> 0`.
/// - `is_non_pos`: `true` when the candidate value is `<= 0`.
///
/// # Returns
///
/// `Ok(())` if `is_positive_int` is `false` or the value is strictly positive.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` when `is_positive_int` and `is_non_pos` are both `true`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `positiveInteger`
pub(super) fn check_positive_integer_facet(
    raw_for_err: &dyn core::fmt::Display,
    is_positive_int: bool,
    is_non_pos: bool,
) -> DFDLResult<()> {
    if is_positive_int && is_non_pos {
        return Err(DFDLError::parse(
            dfdl_types::ParseKind::ConversionFailed,
            &alloc::format!(
                "Parse Error: Cannot convert '{}' to PositiveInteger",
                raw_for_err
            ),
        ));
    }
    Ok(())
}

/// Builds a `ValueOutOfRange` parse error for signed-to-unsigned coercion mismatches.
///
/// DFDL requires coerced integer values targeting unsigned XSD types to be
/// non-negative; negative values emit this specific signedness diagnostic
/// rather than a generic bounds error.
///
/// # Arguments
///
/// - `raw_for_err`: Negative source value that violated unsigned constraints.
/// - `st`: Target unsigned `DfdlSimpleType`.
///
/// # Returns
///
/// A `DFDLError` with `DFDLErrorKind::Parse` and `DFDLErrorCode::ValueOutOfRange`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
pub(super) fn signedness_mismatch_err(
    raw_for_err: &dyn core::fmt::Display,
    st: &DfdlSimpleType,
) -> DFDLError {
    out_of_range_parse(&alloc::format!(
        "Parsed value {} out of range for {}: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
        raw_for_err,
        st.xsd_name()
    ))
}

/// Builds a `ValueOutOfRange` parse error when a value exceeds the bounds of `st`.
///
/// Used when numeric conversion overflows target integer/floating-point limits
/// or when lexical syntax fails validation for a bounded numeric type.
///
/// # Arguments
///
/// - `raw_for_err`: Source value that failed bounds or lexical range checks.
/// - `st`: Target `DfdlSimpleType`.
///
/// # Returns
///
/// A `DFDLError` with `DFDLErrorKind::Parse` and `DFDLErrorCode::ValueOutOfRange`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn range_parse_err(
    raw_for_err: &dyn core::fmt::Display,
    st: &DfdlSimpleType,
) -> DFDLError {
    out_of_range_parse(&alloc::format!(
        "Parsed value {} out of range for {}",
        raw_for_err,
        st.xsd_name()
    ))
}

/// Builds a generic `DFDLErrorKind::Parse` conversion failure diagnostic.
///
/// Used when the source and target type families are incompatible (for example,
/// coercing an integer into a calendar type) or when lexical syntax is malformed
/// without a numeric range violation.
///
/// # Arguments
///
/// - `raw_for_err`: Source value that could not be converted.
/// - `st`: Target `DfdlSimpleType`.
///
/// # Returns
///
/// A `DFDLError` with `DFDLErrorKind::Parse`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
pub(super) fn cannot_convert_err(
    raw_for_err: &dyn core::fmt::Display,
    st: &DfdlSimpleType,
) -> DFDLError {
    DFDLError::parse(
        dfdl_types::ParseKind::ConversionFailed,
        &alloc::format!(
            "Parse Error: Cannot convert '{}' to {}",
            raw_for_err,
            st.xsd_name()
        ),
    )
}

/// Resolves the effective DFDL representation used when parsing or unparsing nil
/// values on a simple element (`dfdl:representation`).
///
/// Per DFDL 1.0, `xs:string` is always parsed/serialized as text and
/// `xs:hexBinary` is always binary regardless of inherited schema properties;
/// all other simple types inherit `rep`.
///
/// # Arguments
///
/// - `simple_type`: Optional `DfdlSimpleType` of the term (`None` for complex terms).
/// - `rep`: Declared or inherited `Representation` from schema framing.
///
/// # Returns
///
/// Effective `Representation` (`Text` for `String`, `Binary` for `HexBinary`, or `rep`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) — Simple Element Properties
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Nil Value Processing
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
#[inline]
pub fn effective_nil_representation_term(
    simple_type: Option<DfdlSimpleType>,
    rep: crate::types::Representation,
) -> crate::types::Representation {
    match simple_type {
        Some(DfdlSimpleType::String) => crate::types::Representation::Text,
        Some(DfdlSimpleType::HexBinary) => crate::types::Representation::Binary,
        _ => rep,
    }
}

/// Computes the implicit binary byte length for `st` given its binary number,
/// hex length facet, and binary calendar representations.
///
/// # Arguments
///
/// - `st`: Element `DfdlSimpleType`.
/// - `bin_num_rep`: Active `BinaryNumberRep` (`Binary` yields fixed 2/4/8-byte sizes for multi-byte ints).
/// - `hex_max_or_len`: Optional XSD `maxLength`/`length` facet byte count for `HexBinary`.
/// - `bin_cal_rep`: Active `BinaryCalendarRep` (`BinarySeconds` = 4 bytes, `BinaryMilliseconds` = 8 bytes).
///
/// # Returns
///
/// `Some(bytes)` when `st` has a well-defined implicit binary byte width, or `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind` (`implicit`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
pub fn implicit_binary_nil_bytes_core(
    st: DfdlSimpleType,
    bin_num_rep: crate::types::BinaryNumberRep,
    hex_max_or_len: Option<usize>,
    bin_cal_rep: crate::types::BinaryCalendarRep,
) -> Option<usize> {
    match st {
        // 1-byte integer types always occupy 1 byte implicitly.
        DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => Some(1),
        // Multi-byte integer types have implicit sizes only under two's-complement BinaryNumberRep::Binary;
        // packed/BCD representations have no fixed implicit byte width without an explicit length.
        DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
            (bin_num_rep == crate::types::BinaryNumberRep::Binary).then_some(2)
        }
        DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
            (bin_num_rep == crate::types::BinaryNumberRep::Binary).then_some(4)
        }
        // IEEE-754 float and binary boolean occupy 4 bytes implicitly.
        DfdlSimpleType::Float | DfdlSimpleType::Boolean => Some(4),
        DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => {
            (bin_num_rep == crate::types::BinaryNumberRep::Binary).then_some(8)
        }
        // IEEE-754 double occupies 8 bytes implicitly.
        DfdlSimpleType::Double => Some(8),
        // HexBinary uses XSD length/maxLength facet when present.
        DfdlSimpleType::HexBinary => hex_max_or_len,
        // Binary calendar representations with fixed epoch integer widths.
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => match bin_cal_rep
        {
            crate::types::BinaryCalendarRep::BinarySeconds => Some(4),
            crate::types::BinaryCalendarRep::BinaryMilliseconds => Some(8),
            _ => None,
        },
        _ => None,
    }
}
