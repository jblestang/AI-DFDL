//! Type naming, expression result coercion, and IVC/OVC validation helpers.
//!
//! This module lives in `kernel::shared` so both the parsing and unparsing
//! engines share identical DFDL type-coercion, literal-token parsing, nil
//! representation, and logical-equality semantics without duplicating logic.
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
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};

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
pub(crate) fn dfdl_value_type_name(val: &DfdlValue) -> &'static str {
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
pub(crate) fn dfdl_simple_type_name(st: &DfdlSimpleType) -> &'static str {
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

/// Validates whether an expression result `raw` can be assigned to simple type `st`
/// without explicit casting when `allowExpressionResultCoercion` is `false`.
///
/// DFDL allows lossless subtype-to-supertype widening (for example, `xs:byte`
/// to `xs:short`/`xs:int`/`xs:long`/`xs:integer`/`xs:decimal`, or `xs:float`
/// to `xs:double`), but rejects narrowing, cross-family, or signed-to-unsigned
/// assignments with a Schema Definition Error.
///
/// # Arguments
///
/// - `raw`: Evaluated expression result `DfdlValue`.
/// - `st`: Target element `DfdlSimpleType`.
///
/// # Returns
///
/// `Ok(())` when `raw` matches `st` or widens losslessly into `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when an explicit XPath constructor
/// cast is required by strict expression result type-checking.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
pub(crate) fn validate_expression_result_coercion(raw: &DfdlValue, st: &DfdlSimpleType) -> DFDLResult<()> {
    let raw_name = dfdl_value_type_name(raw);
    let target_name = dfdl_simple_type_name(st);
    // Exact type match is always valid without promotion.
    if raw_name == target_name {
        return Ok(());
    }
    // Check lossless XSD type-hierarchy widening pairs in DFDL §5.3.
    let compatible = matches!(
        (st, raw),
        // Signed integers <= 32 bits widen into Long, Integer, or Decimal.
        (
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::Long,
            DfdlValue::Int(_) | DfdlValue::Short(_) | DfdlValue::Byte(_)
        ) | (
            // Signed 64-bit Long widens into Integer or Decimal.
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer,
            DfdlValue::Long(_)
        ) | (
            // Unsigned integers <= 32 bits widen into UnsignedLong, NonNegativeInteger, Integer, or Decimal.
            DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger
                | DfdlSimpleType::UnsignedLong,
            DfdlValue::UnsignedInt(_) | DfdlValue::UnsignedShort(_) | DfdlValue::UnsignedByte(_)
        ) | (
            // Unsigned 64-bit UnsignedLong widens into NonNegativeInteger, Integer, or Decimal.
            DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger,
            DfdlValue::UnsignedLong(_)
        ) | (
            // Narrower signed integers widen within the fixed signed hierarchy.
            DfdlSimpleType::Int,
            DfdlValue::Short(_) | DfdlValue::Byte(_)
        ) | (DfdlSimpleType::Short, DfdlValue::Byte(_))
            // Narrower unsigned integers widen within the fixed unsigned hierarchy.
            | (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedShort(_) | DfdlValue::UnsignedByte(_))
            | (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedByte(_))
            // IEEE-754 binary32 widens losslessly to binary64.
            | (DfdlSimpleType::Double, DfdlValue::Float(_))
    ) || match (st, raw) {
        // `DfdlValue::Decimal` is the backing variant for `xs:decimal`, `xs:integer`,
        // and `xs:nonNegativeInteger`; allow upward/matching integer assignments only.
        (DfdlSimpleType::Integer, DfdlValue::Decimal(s)) => !s.contains('.'),
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Decimal(s)) => {
            !s.contains('.') && !s.starts_with('-')
        }
        _ => false,
    };
    if compatible {
        return Ok(());
    }
    // Reject incompatible expression types with an explicit manual-cast diagnostic.
    let msg = alloc::format!(
        "Schema Definition Error: The expression result type '{}' must be manually cast to '{}' when allowExpressionResultCoercion is false",
        raw_name, target_name
    );
    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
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
fn out_of_range_parse(msg: &str) -> DFDLError {
    DFDLError::new(DFDLErrorKind::Parse, msg)
        .with_code(crate::error::DFDLErrorCode::ValueOutOfRange)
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
fn parse_hex_binary_str(raw_for_err: &dyn core::fmt::Display, clean: &str) -> DFDLResult<DfdlValue> {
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
        Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to xs:hexBinary", raw_for_err),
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
fn check_positive_integer_facet(
    raw_for_err: &dyn core::fmt::Display,
    is_positive_int: bool,
    is_non_pos: bool,
) -> DFDLResult<()> {
    if is_positive_int && is_non_pos {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to PositiveInteger", raw_for_err),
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
fn signedness_mismatch_err(raw_for_err: &dyn core::fmt::Display, st: &DfdlSimpleType) -> DFDLError {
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
fn range_parse_err(raw_for_err: &dyn core::fmt::Display, st: &DfdlSimpleType) -> DFDLError {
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
fn cannot_convert_err(raw_for_err: &dyn core::fmt::Display, st: &DfdlSimpleType) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Parse,
        &alloc::format!("Parse Error: Cannot convert '{}' to {}", raw_for_err, st.xsd_name()),
    )
}

/// Coerces a primitive fixed-width integer `DfdlValue` into target simple type `st`.
///
/// Handles all primitive integer sources (`Int`, `Long`, `Short`, `Byte`, and
/// their `Unsigned*` counterparts) uniformly through `val_num: i128` plus
/// `raw_val.is_negative()`, enforcing XSD range bounds, signedness checks,
/// `xs:boolean` (`0`/`1`) rules, and `xs:positiveInteger` constraints.
///
/// # Arguments
///
/// - `raw_val`: Original primitive integer `DfdlValue` (preserved for diagnostics and `String`/`HexBinary` formatting).
/// - `val_num`: Exact value of `raw_val` widened to `i128`.
/// - `st`: Target `DfdlSimpleType`.
/// - `is_positive_int`: `true` when the target type requires strictly positive integers (`> 0`).
///
/// # Returns
///
/// The coerced `DfdlValue` matching `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (with `ValueOutOfRange` for integer bounds or
/// signedness mismatches) if `val_num` cannot be represented as `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn coerce_ivc_from_primitive_int(
    raw_val: &DfdlValue,
    val_num: i128,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let is_neg = raw_val.is_negative();
    match st {
        // Only integer 1 and 0 convert to xs:boolean.
        DfdlSimpleType::Boolean => match val_num {
            1 => Ok(DfdlValue::Boolean(true)),
            0 => Ok(DfdlValue::Boolean(false)),
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Cannot convert '{}' to xs:boolean", raw_val),
            )),
        },
        // Checked signed fixed-width narrowing/widening conversions.
        DfdlSimpleType::Int => i32::try_from(val_num)
            .map(DfdlValue::Int)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Long => i64::try_from(val_num)
            .map(DfdlValue::Long)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Short => i16::try_from(val_num)
            .map(DfdlValue::Short)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Byte => i8::try_from(val_num)
            .map(DfdlValue::Byte)
            .map_err(|_| range_parse_err(raw_val, st)),
        // Unsigned targets reject negative values with a signedness diagnostic before range checks.
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            if is_neg {
                return Err(signedness_mismatch_err(raw_val, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => u64::try_from(val_num).map(DfdlValue::UnsignedLong),
                DfdlSimpleType::UnsignedInt => u32::try_from(val_num).map(DfdlValue::UnsignedInt),
                DfdlSimpleType::UnsignedShort => {
                    u16::try_from(val_num).map(DfdlValue::UnsignedShort)
                }
                DfdlSimpleType::UnsignedByte => u8::try_from(val_num).map(DfdlValue::UnsignedByte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(raw_val, st))
        }
        // IEEE-754 float/double widening (may round large integers per IEEE-754).
        DfdlSimpleType::Float => Ok(DfdlValue::Float(val_num as f32)),
        DfdlSimpleType::Double => Ok(DfdlValue::Double(val_num as f64)),
        // Arbitrary-precision decimal and integer representations preserve exact digits.
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(alloc::format!("{}", val_num))),
        DfdlSimpleType::Integer => {
            // Enforce `> 0` when the schema element derives from `xs:positiveInteger`.
            check_positive_integer_facet(&val_num, is_positive_int, val_num <= 0 || is_neg)?;
            Ok(DfdlValue::Decimal(alloc::format!("{}", val_num)))
        }
        DfdlSimpleType::NonNegativeInteger => {
            // Reject negative inputs before checking the optional positive-integer facet.
            if val_num < 0 || is_neg {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", val_num),
                ));
            }
            // Reject `0` when the target is `xs:positiveInteger`.
            check_positive_integer_facet(&val_num, is_positive_int, val_num <= 0)?;
            Ok(DfdlValue::Decimal(alloc::format!("{}", val_num)))
        }
        // Lexical string and hexBinary conversions via Display formatting.
        DfdlSimpleType::String => Ok(DfdlValue::String(alloc::format!("{}", raw_val))),
        DfdlSimpleType::HexBinary => {
            // Format decimal digits as text and require an even count of hex-valid digits.
            let s = alloc::format!("{}", raw_val);
            parse_hex_binary_str(&s, s.trim())
        }
        // Calendar and any other non-numeric targets cannot be coerced from an integer.
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

/// Coerces an arbitrary-precision lexical decimal string (`DfdlValue::Decimal`)
/// into target simple type `st`.
///
/// For `Float` and `Double`, validates non-scientific decimal lexical syntax and
/// rejects overflow to infinity (`!v.is_finite()`). For integer targets, truncates
/// any fractional part before canonicalization and range/signedness checking.
///
/// # Arguments
///
/// - `raw_val`: Original `DfdlValue::Decimal` value (used in fallback error messages).
/// - `s`: Borrowed decimal string payload inside `raw_val`.
/// - `st`: Target `DfdlSimpleType`.
/// - `is_positive_int`: `true` when the target type requires strictly positive values (`> 0`).
///
/// # Returns
///
/// The coerced `DfdlValue` corresponding to `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` when `s` is not a valid decimal lexical form,
/// overflows `f32`/`f64` or fixed-width integer bounds, or violates signedness /
/// `xs:positiveInteger` constraints.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `decimal`
fn coerce_ivc_from_decimal_str(
    raw_val: &DfdlValue,
    s: &str,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let clean = s.trim();
    match st {
        // Float/Double and String handle raw decimal text before integer-truncation canonicalization.
        DfdlSimpleType::Float => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(range_parse_err(&s, st));
            }
            // Reject magnitudes that overflow IEEE-754 binary32 into +/-INF.
            let v = clean
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| range_parse_err(&s, st))?;
            return Ok(DfdlValue::Float(v));
        }
        DfdlSimpleType::Double => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(range_parse_err(&s, st));
            }
            // Reject magnitudes that overflow IEEE-754 binary64 into +/-INF.
            let v = clean
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| range_parse_err(&s, st))?;
            return Ok(DfdlValue::Double(v));
        }
        // String target preserves the original un-trimmed lexical payload.
        DfdlSimpleType::String => return Ok(DfdlValue::String(alloc::string::String::from(s))),
        _ => {}
    }

    // Validate XSD decimal syntax (exponents disallowed) prior to canonicalization.
    if !is_valid_decimal_lexical(clean, false) {
        return Err(cannot_convert_err(&clean, st));
    }
    let canon_dec = canonicalize_decimal_lexical(clean);
    // Integer targets truncate the fractional component at '.' per XPath numeric-to-integer casting.
    let normalized_trunc =
        canonicalize_integer_lexical(clean.split_once('.').map_or(clean, |(int_p, _)| int_p));
    match st {
        // Decimal preserves fractional scale (trailing fractional zeros).
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(canon_dec)),
        // Integer uses the truncated integer part and checks optional `> 0` facet.
        DfdlSimpleType::Integer => {
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&normalized_trunc),
            )?;
            Ok(DfdlValue::Decimal(normalized_trunc))
        }
        // NonNegativeInteger allows `"-0.5"` (truncates to `"0"`), rejects `<= -1`, and checks `> 0` if positive.
        DfdlSimpleType::NonNegativeInteger => {
            if normalized_trunc.starts_with('-') {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", clean),
                ));
            }
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&normalized_trunc),
            )?;
            Ok(DfdlValue::Decimal(normalized_trunc))
        }
        // Parse truncated canonical integer into signed fixed-width integers.
        DfdlSimpleType::Int => normalized_trunc
            .parse::<i32>()
            .map(DfdlValue::Int)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Long => normalized_trunc
            .parse::<i64>()
            .map(DfdlValue::Long)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Short => normalized_trunc
            .parse::<i16>()
            .map(DfdlValue::Short)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Byte => normalized_trunc
            .parse::<i8>()
            .map(DfdlValue::Byte)
            .map_err(|_| range_parse_err(&clean, st)),
        // Unsigned targets reject negative truncated integers via signedness_mismatch_err.
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            // Note that `"-0.5"` truncates and canonicalizes to `"0"`, so it is non-negative here.
            if normalized_trunc.starts_with('-') {
                return Err(signedness_mismatch_err(&clean, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => {
                    normalized_trunc.parse::<u64>().map(DfdlValue::UnsignedLong)
                }
                DfdlSimpleType::UnsignedInt => {
                    normalized_trunc.parse::<u32>().map(DfdlValue::UnsignedInt)
                }
                DfdlSimpleType::UnsignedShort => {
                    normalized_trunc.parse::<u16>().map(DfdlValue::UnsignedShort)
                }
                DfdlSimpleType::UnsignedByte => {
                    normalized_trunc.parse::<u8>().map(DfdlValue::UnsignedByte)
                }
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        // Boolean, HexBinary, and calendar types cannot be coerced from Decimal strings.
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

/// Coerces a lexical string (`DfdlValue::String`) into target simple type `st`.
///
/// Trims surrounding whitespace for non-string targets while preserving the raw
/// string for `DfdlSimpleType::String`, and applies W3C XML Schema 1.0 lexical
/// rules for integers, XSD floats (`"INF"`, `"-INF"`, `"NaN"`), calendar types,
/// decimals, hexBinary, and booleans (`"true"`/`"1"`, `"false"`/`"0"`).
///
/// # Arguments
///
/// - `raw_val`: Original `DfdlValue::String` (used in error diagnostics).
/// - `s`: Borrowed string payload inside `raw_val`.
/// - `st`: Target `DfdlSimpleType`.
/// - `is_positive_int`: `true` when the target type requires strictly positive values (`> 0`).
///
/// # Returns
///
/// The parsed and coerced `DfdlValue` matching `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (with `ValueOutOfRange` for numeric bounds or
/// signedness violations) when `s` is not valid in the lexical space of `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn coerce_ivc_from_string(
    raw_val: &DfdlValue,
    s: &str,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let clean = s.trim();
    // Rust's primitive `str::parse` rejects leading '+' on some toolchains/contexts; strip once after lexical validation.
    let clean_int = clean.strip_prefix('+').unwrap_or(clean);
    match st {
        // Signed fixed-width integers: validate strict `[+-]?\d+` syntax first.
        DfdlSimpleType::Int
        | DfdlSimpleType::Long
        | DfdlSimpleType::Short
        | DfdlSimpleType::Byte => {
            if !is_valid_integer_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            match st {
                DfdlSimpleType::Int => clean_int.parse::<i32>().map(DfdlValue::Int),
                DfdlSimpleType::Long => clean_int.parse::<i64>().map(DfdlValue::Long),
                DfdlSimpleType::Short => clean_int.parse::<i16>().map(DfdlValue::Short),
                DfdlSimpleType::Byte => clean_int.parse::<i8>().map(DfdlValue::Byte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        // Unsigned fixed-width integers: canonicalize so "-0" becomes "0" and negative non-zeros fail signedness.
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            if !is_valid_integer_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            let canon = canonicalize_integer_lexical(clean);
            if canon.starts_with('-') {
                return Err(signedness_mismatch_err(&clean, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => canon.parse::<u64>().map(DfdlValue::UnsignedLong),
                DfdlSimpleType::UnsignedInt => canon.parse::<u32>().map(DfdlValue::UnsignedInt),
                DfdlSimpleType::UnsignedShort => canon.parse::<u16>().map(DfdlValue::UnsignedShort),
                DfdlSimpleType::UnsignedByte => canon.parse::<u8>().map(DfdlValue::UnsignedByte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        // XSD float: enforce exact-case "INF", "-INF", "NaN" or ASCII float syntax.
        DfdlSimpleType::Float => {
            // Pre-check rejects Rust-accepted non-XSD spellings such as "inf" or "nan".
            if !crate::infoset::value::is_valid_xsd_float_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            // Map XSD special float literals explicitly and parse finite/overflowing numbers.
            let v = match clean {
                "INF" => f32::INFINITY,
                "-INF" => f32::NEG_INFINITY,
                "NaN" => f32::NAN,
                _ => clean.parse::<f32>().map_err(|_| range_parse_err(&clean, st))?,
            };
            Ok(DfdlValue::Float(v))
        }
        // XSD double: enforce exact-case "INF", "-INF", "NaN" or ASCII float syntax.
        DfdlSimpleType::Double => {
            // Pre-check rejects Rust-accepted non-XSD spellings such as "inf" or "nan".
            if !crate::infoset::value::is_valid_xsd_float_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            // Map XSD special double literals explicitly and parse numeric mantissa/exponents.
            let v = match clean {
                "INF" => f64::INFINITY,
                "-INF" => f64::NEG_INFINITY,
                "NaN" => f64::NAN,
                _ => clean.parse::<f64>().map_err(|_| range_parse_err(&clean, st))?,
            };
            Ok(DfdlValue::Double(v))
        }
        // XSD calendar types: validate lexical format before constructing Calendar* wrappers.
        DfdlSimpleType::Date => {
            // Reject invalid calendar field ranges (e.g. month 13) before wrapping.
            if !crate::infoset::value::is_valid_xsd_date(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Failed to parse xs:date from text: '{}'", clean),
                ));
            }
            Ok(DfdlValue::Date(crate::infoset::CalendarDate::parse_or_raw(
                clean,
            )))
        }
        DfdlSimpleType::Time => {
            // Reject invalid time components (hours > 24, minutes > 59, etc.).
            if !crate::infoset::value::is_valid_xsd_time(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Failed to parse xs:time from text: '{}'", clean),
                ));
            }
            Ok(DfdlValue::Time(crate::infoset::CalendarTime::parse_or_raw(
                clean,
            )))
        }
        DfdlSimpleType::DateTime => {
            // Validate combined date + 'T' + time + optional timezone lexical grammar.
            if !crate::infoset::value::is_valid_xsd_datetime(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Failed to parse xs:dateTime from text: '{}'",
                        clean
                    ),
                ));
            }
            Ok(DfdlValue::DateTime(
                crate::infoset::CalendarDateTime::parse_or_raw(clean),
            ))
        }
        // Arbitrary-precision decimal: reject scientific exponents and canonicalize leading zeros.
        DfdlSimpleType::Decimal => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", clean),
                ));
            }
            Ok(DfdlValue::Decimal(canonicalize_decimal_lexical(clean)))
        }
        // Arbitrary-precision signed integer: requires strict `[+-]?\d+` lexical form
        // (fractional digits are rejected) plus optional `xs:positiveInteger` facet check.
        DfdlSimpleType::Integer => {
            if !is_valid_integer_lexical(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:integer", clean),
                ));
            }
            let canon = canonicalize_integer_lexical(clean);
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&canon),
            )?;
            Ok(DfdlValue::Decimal(canon))
        }
        // Arbitrary-precision non-negative integer: rejects '-' after canonicalizing `"-0"` to `"0"`,
        // and enforces the `xs:positiveInteger` (`> 0`) facet when `is_positive_int` is set.
        DfdlSimpleType::NonNegativeInteger => {
            if !is_valid_integer_lexical(clean) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", clean),
                ));
            }
            let canon = canonicalize_integer_lexical(clean);
            if canon.starts_with('-') {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", clean),
                ));
            }
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&canon),
            )?;
            Ok(DfdlValue::Decimal(canon))
        }
        // String preserves original whitespace; HexBinary uses trimmed hex pairs; Boolean accepts XSD literals.
        DfdlSimpleType::String => Ok(DfdlValue::String(alloc::string::String::from(s))),
        DfdlSimpleType::HexBinary => parse_hex_binary_str(&s, clean),
        DfdlSimpleType::Boolean => match clean {
            // W3C XSD xs:boolean lexical space admits only lowercase "true"/"false" and "1"/"0".
            "true" | "1" => Ok(DfdlValue::Boolean(true)),
            "false" | "0" => Ok(DfdlValue::Boolean(false)),
            _ => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Cannot convert '{}' to xs:boolean", raw_val),
            )),
        },
    }
}

/// Coerces and validates an evaluated IVC/OVC or literal `DfdlValue` against `st`.
///
/// Used for `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, and typed literal
/// coercion. Dispatches primitive fixed-width integers through
/// `coerce_ivc_from_primitive_int`, handles IEEE-754 float/double conversions
/// (including truncation to integers and finite-decimal formatting), delegates
/// `Decimal` and `String` payloads, and passes through matching scalar types.
///
/// # Arguments
///
/// - `raw_val`: Source `DfdlValue` produced by expression evaluation or literal parsing.
/// - `st`: Target schema `DfdlSimpleType`.
/// - `is_positive_int`: `true` when `st` carries an `xs:positiveInteger` (`> 0`) restriction.
///
/// # Returns
///
/// A coerced `DfdlValue` whose runtime variant and value satisfy `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (often tagged `ValueOutOfRange`) if `raw_val`
/// cannot be converted to `st`, overflows target bounds, or violates signedness
/// or `xs:positiveInteger` constraints.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Default Values (`inputValueCalc`)
/// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) — Output Values (`outputValueCalc`)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn coerce_and_validate_ivc_value_with_positive(
    raw_val: &DfdlValue,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    // Fast-path all 8 fixed-width integer variants through `as_i128()`.
    let is_primitive_int = matches!(
        raw_val,
        DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_)
    );
    if is_primitive_int {
        if let Some(val_num) = raw_val.as_i128() {
            return coerce_ivc_from_primitive_int(raw_val, val_num, st, is_positive_int);
        }
    }

    match (st, raw_val) {
        // Cross-width IEEE-754 floating-point conversions.
        (DfdlSimpleType::Float, DfdlValue::Double(v)) => Ok(DfdlValue::Float(*v as f32)),
        (DfdlSimpleType::Double, DfdlValue::Float(v)) => Ok(DfdlValue::Double(*v as f64)),
        // Float/Double to fixed-width integers (truncating toward zero and checking exact bounds).
        (
            st @ (DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte),
            DfdlValue::Double(d),
        ) => crate::infoset::value::coerce_float_to_int(*d, *st)
            .ok_or_else(|| range_parse_err(d, st)),
        (
            st @ (DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte),
            DfdlValue::Float(f),
        ) => crate::infoset::value::coerce_float_to_int(f64::from(*f), *st)
            .ok_or_else(|| range_parse_err(f, st)),
        // Finite Double/Float to xs:decimal, normalizing both +0.0 and -0.0 to "0".
        (DfdlSimpleType::Decimal, DfdlValue::Double(v)) => {
            // XSD xs:decimal has no NaN or infinity representations.
            if !v.is_finite() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", v),
                ));
            }
            // Collapse IEEE-754 negative zero (`-0.0`) to canonical `"0"`.
            if *v == 0.0 {
                Ok(DfdlValue::Decimal(alloc::string::String::from("0")))
            } else {
                Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
            }
        }
        (DfdlSimpleType::Decimal, DfdlValue::Float(f)) => {
            // XSD xs:decimal has no NaN or infinity representations.
            if !f.is_finite() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", f),
                ));
            }
            // Collapse IEEE-754 negative zero (`-0.0f32`) to canonical `"0"`.
            if *f == 0.0 {
                Ok(DfdlValue::Decimal(alloc::string::String::from("0")))
            } else {
                Ok(DfdlValue::Decimal(alloc::format!("{}", f)))
            }
        }
        // Float/Double to derived integer decimal representations (truncated toward zero).
        (
            st @ (DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger),
            DfdlValue::Double(v),
        ) => coerce_float_to_integer_decimal(*v, *st, is_positive_int),
        (
            st @ (DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger),
            DfdlValue::Float(f),
        ) => coerce_float_to_integer_decimal(f64::from(*f), *st, is_positive_int),
        // Explicit Long/Int -> Decimal/Integer/NonNegativeInteger arms (fallback if `as_i128` were ever bypassed).
        (DfdlSimpleType::Decimal | DfdlSimpleType::Integer, DfdlValue::Long(v)) => {
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Long(v)) => {
            if *v < 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::Decimal | DfdlSimpleType::Integer, DfdlValue::Int(v)) => {
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Int(v)) => {
            if *v < 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        // Delegate lexical Decimal and String sources to dedicated validators.
        (st, DfdlValue::Decimal(s)) => coerce_ivc_from_decimal_str(raw_val, s, st, is_positive_int),
        (st, DfdlValue::String(s)) => coerce_ivc_from_string(raw_val, s, st, is_positive_int),
        // Identity mappings for matching non-integer scalar types.
        (DfdlSimpleType::Boolean, DfdlValue::Boolean(_))
        | (DfdlSimpleType::HexBinary, DfdlValue::HexBinary(_))
        | (DfdlSimpleType::Date, DfdlValue::Date(_))
        | (DfdlSimpleType::Time, DfdlValue::Time(_))
        | (DfdlSimpleType::DateTime, DfdlValue::DateTime(_))
        | (DfdlSimpleType::Float, DfdlValue::Float(_))
        | (DfdlSimpleType::Double, DfdlValue::Double(_)) => Ok(raw_val.clone()),
        // Format HexBinary bytes as uppercase canonical hex string when targeting xs:string.
        (DfdlSimpleType::String, DfdlValue::HexBinary(bytes)) => {
            let mut hex = alloc::string::String::with_capacity(bytes.len().saturating_mul(2));
            // Emit two uppercase hex digits per byte in big-endian nibble order.
            for &b in bytes {
                use core::fmt::Write as _;
                let _ = write!(hex, "{:02X}", b);
            }
            Ok(DfdlValue::String(hex))
        }
        // Format remaining scalar variants using their XPath/XSD Display representation.
        (
            DfdlSimpleType::String,
            DfdlValue::Boolean(_)
            | DfdlValue::Float(_)
            | DfdlValue::Double(_)
            | DfdlValue::Date(_)
            | DfdlValue::Time(_)
            | DfdlValue::DateTime(_),
        ) => Ok(DfdlValue::String(alloc::format!("{}", raw_val))),
        // All remaining (target, source) pairs are incompatible under DFDL coercion rules.
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

/// Returns `true` when `s` is a valid XSD decimal lexical string (`[+-]?(\d+(\.\d*)?|\.\d+)`),
/// optionally allowing scientific notation exponents (`[eE][+-]?\d+`).
///
/// Requires at least one ASCII digit in the mantissa (rejecting bare `"."`,
/// `"+"`, or `"-"`), at most one `'.'` separator, and when `allow_exponent` is
/// `true`, at least one ASCII digit after `'e'`/`'E'` and optional sign.
///
/// # Arguments
///
/// - `s`: Candidate lexical string (caller is responsible for trimming whitespace).
/// - `allow_exponent`: Whether to permit an `[eE][+-]?\d+` scientific suffix.
///
/// # Returns
///
/// `true` if `s` conforms to the decimal (or scientific decimal) lexical grammar.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `decimal`
pub(crate) fn is_valid_decimal_lexical(s: &str, allow_exponent: bool) -> bool {
    // Strip optional leading sign; empty body (bare "+" or "-") is invalid.
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    if body.is_empty() {
        return false;
    }
    // Split optional scientific exponent suffix only when `allow_exponent` is enabled.
    let (mantissa, exp_opt) = if allow_exponent {
        match body.split_once(['e', 'E']) {
            Some((m, e)) => (m, Some(e)),
            None => (body, None),
        }
    } else {
        (body, None)
    };
    let mut seen_dot = false;
    let mut seen_digit = false;
    // Scan mantissa ensuring only ASCII digits and at most one decimal point.
    for &b in mantissa.as_bytes() {
        if b == b'.' && !seen_dot {
            seen_dot = true;
        } else if b.is_ascii_digit() {
            seen_digit = true;
        } else {
            // Reject second dot, whitespace, or any non-digit character.
            return false;
        }
    }
    // Reject sign/dot-only inputs such as "." or "+.".
    if !seen_digit {
        return false;
    }
    // Validate exponent part if an 'e'/'E' marker was present.
    if let Some(exp) = exp_opt {
        // Strip optional exponent sign; remaining digits must be non-empty ASCII digits.
        let exp_digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

/// Returns `true` when `s` is a valid XSD integer lexical string (`[+-]?\d+`).
///
/// # Arguments
///
/// - `s`: Candidate trimmed integer lexical string.
///
/// # Returns
///
/// `true` when `s` has an optional `'+'` or `'-'` followed by one or more ASCII digits.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `integer`
fn is_valid_integer_lexical(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
}

/// Returns `true` when a valid integer lexical string represents a value `<= 0`.
///
/// Assumes `s` is already validated or canonicalized (e.g. `"-00"` is treated as
/// non-positive because it starts with `'-'`, and `"0"`/`"+000"` consists solely
/// of `'0'` digits).
///
/// # Arguments
///
/// - `s`: Integer lexical string to test.
///
/// # Returns
///
/// `true` if `s` starts with `'-'` or contains only `'0'` digits after an optional `'+'`.
fn is_non_positive_integer_lexical(s: &str) -> bool {
    s.starts_with('-')
        || s.strip_prefix('+')
            .unwrap_or(s)
            .bytes()
            .all(|b| b == b'0')
}

/// Canonicalizes an integer lexical string (`"+007"` to `"7"`, `"-00"` to `"0"`).
///
/// Strips surrounding whitespace, leading `'+'` sign, and leading `'0'` digits,
/// collapsing all-zero values (including `"-00"`) to `"0"`.
///
/// # Arguments
///
/// - `raw`: Raw integer lexical string.
///
/// # Returns
///
/// A minimal canonical `alloc::string::String` without leading zeros or `'+'`.
fn canonicalize_integer_lexical(raw: &str) -> alloc::string::String {
    let trimmed = raw.trim();
    let is_neg = trimmed.starts_with('-');
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed).trim_start_matches('0');
    // Collapse empty unsigned digits (e.g. "0", "+00", "-00") to canonical "0".
    if unsigned.is_empty() {
        alloc::string::String::from("0")
    } else if is_neg {
        alloc::format!("-{}", unsigned)
    } else {
        alloc::string::String::from(unsigned)
    }
}

/// Canonicalizes a decimal lexical string (`"+00.50"` to `"0.50"`, `"-0.00"` to `"0.00"`)
/// while preserving trailing fractional zeros.
///
/// Preserves the fractional scale (trailing fractional zeros) for `xs:decimal`
/// infoset formatting while normalizing leading zeros and suppressing negative
/// sign on zero values (`"-0.00"` becomes `"0.00"`).
///
/// # Arguments
///
/// - `raw`: Validated decimal lexical string.
///
/// # Returns
///
/// Canonicalized decimal `alloc::string::String` retaining fractional digits if present.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `decimal`
fn canonicalize_decimal_lexical(raw: &str) -> alloc::string::String {
    let trimmed = raw.trim();
    let is_neg = trimmed.starts_with('-');
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    // Separate integer and optional fractional parts around '.'.
    let (int_raw, frac_opt) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    let int_trim = int_raw.trim_start_matches('0');
    let int_out = if int_trim.is_empty() { "0" } else { int_trim };
    // Suppress '-' when both integer and fractional parts are entirely zero.
    let all_zero = int_trim.is_empty() && frac_opt.is_none_or(|f| f.bytes().all(|b| b == b'0'));
    let mut out = alloc::string::String::new();
    if is_neg && !all_zero {
        out.push('-');
    }
    out.push_str(int_out);
    if let Some(frac) = frac_opt {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Converts a finite `f64` value (truncated toward zero) into an integer-valued
/// `DfdlValue::Decimal`, enforcing non-negativity for `xs:nonNegativeInteger` and positive constraints.
///
/// # Arguments
///
/// - `v`: Source IEEE-754 `f64` value.
/// - `st`: Target arbitrary-precision integer type (`Integer` or `NonNegativeInteger`).
/// - `is_positive_int`: `true` when the target type requires values strictly `> 0`.
///
/// # Returns
///
/// `Ok(DfdlValue::Decimal(...))` holding the exact truncated integer string.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (with `ValueOutOfRange` for `NaN`/infinite `v`)
/// when `v` is non-finite or violates `NonNegativeInteger` (`< 0`) /
/// `xs:positiveInteger` (`<= 0`) constraints after truncation.
///
/// # Normative References
///
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn coerce_float_to_integer_decimal(
    v: f64,
    st: DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    // Reject NaN and +/-INF before truncating.
    if !v.is_finite() {
        return Err(out_of_range_parse(&alloc::format!(
            "Parsed value {} out of range for {}",
            v,
            st.xsd_name()
        )));
    }
    // Truncate fractional bits toward zero in no_std environments.
    let t = crate::infoset::value::trunc_f64_no_std(v);
    if st == DfdlSimpleType::NonNegativeInteger && t < 0.0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
        ));
    }
    if is_positive_int && t <= 0.0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Cannot convert '{}' to PositiveInteger", v),
        ));
    }
    // Every finite IEEE-754 `f64` with `|v| >= 2^52` is already an exact integer.
    let s = if (-4_503_599_627_370_496.0..4_503_599_627_370_496.0).contains(&t) {
        alloc::format!("{}", t as i64)
    } else {
        alloc::format!("{:.0}", t)
    };
    Ok(DfdlValue::Decimal(s))
}

/// Canonicalizes a lexical decimal string (e.g. `"+00.50"`, `"-0.0"`) into minimal comparable
/// representation (`"0.5"`, `"0"`) for typed logical comparisons without float rounding.
///
/// Unlike `canonicalize_decimal_lexical`, this helper strips trailing fractional
/// zeros and drops the decimal point when no non-zero fractional digits remain,
/// ensuring `"1.50"`, `"+01.5"`, and `"1.5"` compare equal as `DfdlValue`.
///
/// # Arguments
///
/// - `raw`: Candidate decimal lexical string.
///
/// # Returns
///
/// `Some(canonical)` if `raw` consists of optional sign and ASCII digits around
/// at most one `'.'` (with at least one digit), or `None` if `raw` is empty or
/// syntactically invalid.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `decimal`
fn canonicalize_decimal_str(raw: &str) -> Option<alloc::string::String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Extract optional sign prefix.
    let (is_neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    // Split around the first '.', ensuring all remaining bytes are ASCII digits.
    let (int_raw, frac_raw) = match rest.find('.') {
        Some(dot) => (rest.get(..dot)?, rest.get(dot.saturating_add(1)..)?),
        None => (rest, ""),
    };
    if int_raw.is_empty() && frac_raw.is_empty() {
        return None;
    }
    if !int_raw.bytes().all(|b| b.is_ascii_digit()) || !frac_raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Trim leading integer zeros and trailing fractional zeros to normalize scale.
    let int_trimmed = int_raw.trim_start_matches('0');
    let frac_trimmed = frac_raw.trim_end_matches('0');
    let is_zero = int_trimmed.is_empty() && frac_trimmed.is_empty();
    let mut out = alloc::string::String::new();
    // Preserve minus sign only for strictly non-zero magnitudes ("-0.0" -> "0").
    if is_neg && !is_zero {
        out.push('-');
    }
    // Ensure a leading "0" when all integer digits were stripped (e.g. ".5" -> "0.5").
    if int_trimmed.is_empty() {
        out.push('0');
    } else {
        out.push_str(int_trimmed);
    }
    // Omit '.' completely when no non-zero fractional digits remain.
    if !frac_trimmed.is_empty() {
        out.push('.');
        out.push_str(frac_trimmed);
    }
    Some(out)
}

/// Parses a single literal `occursStopValue` or `nilValue` token into a typed `DfdlValue`
/// matching `st`, rejecting tokens that fail to parse cleanly for non-string types.
///
/// Preserves the raw (untrimmed) `decoded_token` when `st` is `DfdlSimpleType::String`,
/// whereas all non-string types trim surrounding whitespace before lexical parsing.
/// For `Integer` and `NonNegativeInteger`, decimal spellings with zero fractional
/// parts (e.g. `"5.00"`) are accepted and normalized to integer lexical form.
///
/// # Arguments
///
/// - `decoded_token`: Decoded literal token extracted from `dfdl:nilValue` or `dfdl:occursStopValue`.
/// - `st`: Target element `DfdlSimpleType`.
/// - `is_positive_int`: `true` when `st` represents `xs:positiveInteger` (`> 0`).
///
/// # Returns
///
/// `Some(DfdlValue)` if `decoded_token` parses as a valid literal for `st`,
/// or `None` if the token is lexically invalid or out of range for `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Occurs Stop Value
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_typed_literal_token_with_positive(
    decoded_token: &str,
    st: DfdlSimpleType,
    is_positive_int: bool,
) -> Option<DfdlValue> {
    let clean = decoded_token.trim();
    match st {
        // String stop/nil values must preserve exact whitespace from the decoded token.
        DfdlSimpleType::String => Some(DfdlValue::String(alloc::string::String::from(decoded_token))),
        // Float/Double accept case-insensitive INF/+INF/-INF/NaN literals in schema properties.
        DfdlSimpleType::Float => {
            if clean.eq_ignore_ascii_case("INF") || clean.eq_ignore_ascii_case("+INF") {
                Some(DfdlValue::Float(f32::INFINITY))
            } else if clean.eq_ignore_ascii_case("-INF") {
                Some(DfdlValue::Float(f32::NEG_INFINITY))
            } else if clean.eq_ignore_ascii_case("NaN") {
                Some(DfdlValue::Float(f32::NAN))
            } else {
                clean.parse::<f32>().ok().map(DfdlValue::Float)
            }
        }
        DfdlSimpleType::Double => {
            if clean.eq_ignore_ascii_case("INF") || clean.eq_ignore_ascii_case("+INF") {
                Some(DfdlValue::Double(f64::INFINITY))
            } else if clean.eq_ignore_ascii_case("-INF") {
                Some(DfdlValue::Double(f64::NEG_INFINITY))
            } else if clean.eq_ignore_ascii_case("NaN") {
                Some(DfdlValue::Double(f64::NAN))
            } else {
                clean.parse::<f64>().ok().map(DfdlValue::Double)
            }
        }
        // Decimal canonicalizes leading/trailing zeros; Integer/NonNegativeInteger require zero fraction.
        DfdlSimpleType::Decimal => canonicalize_decimal_str(clean).map(DfdlValue::Decimal),
        DfdlSimpleType::Integer => {
            let dec = canonicalize_decimal_str(clean)?;
            // Accept integral decimals such as "5.00" while rejecting non-zero fractions like "5.1".
            if let Some((int_part, frac)) = dec.split_once('.') {
                if !frac.chars().all(|c| c == '0') {
                    return None;
                }
                Some(DfdlValue::Decimal(alloc::string::String::from(int_part)))
            } else {
                Some(DfdlValue::Decimal(dec))
            }
        }
        DfdlSimpleType::NonNegativeInteger => {
            let dec = canonicalize_decimal_str(clean)?;
            // Reject negative values (note "-0.0" canonicalizes to "0" without '-').
            if dec.starts_with('-') {
                return None;
            }
            // Accept integral decimals such as "5.00" while stripping zero fractional digits.
            if let Some((int_part, frac)) = dec.split_once('.') {
                if !frac.chars().all(|c| c == '0') {
                    return None;
                }
                Some(DfdlValue::Decimal(alloc::string::String::from(int_part)))
            } else {
                Some(DfdlValue::Decimal(dec))
            }
        }
        // Boolean accepts canonical XSD literals ("true"/"1", "false"/"0").
        DfdlSimpleType::Boolean => match clean {
            "true" | "1" => Some(DfdlValue::Boolean(true)),
            "false" | "0" => Some(DfdlValue::Boolean(false)),
            _ => None,
        },
        // HexBinary requires even-length ASCII hex digits before delegating conversion.
        DfdlSimpleType::HexBinary => {
            if !clean.len().is_multiple_of(2) || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            // Delegate decoding and ensure the returned variant is actually HexBinary.
            coerce_and_validate_ivc_value_with_positive(
                &DfdlValue::String(alloc::string::String::from(clean)),
                &st,
                is_positive_int,
            )
            .ok()
            .filter(|v| matches!(v, DfdlValue::HexBinary(_)))
        }
        // Calendar types validate XSD lexical syntax before wrapping.
        DfdlSimpleType::Date => crate::infoset::value::is_valid_xsd_date(clean)
            .then(|| DfdlValue::Date(crate::infoset::CalendarDate::parse_or_raw(clean))),
        DfdlSimpleType::Time => crate::infoset::value::is_valid_xsd_time(clean)
            .then(|| DfdlValue::Time(crate::infoset::CalendarTime::parse_or_raw(clean))),
        DfdlSimpleType::DateTime => crate::infoset::value::is_valid_xsd_datetime(clean)
            .then(|| DfdlValue::DateTime(crate::infoset::CalendarDateTime::parse_or_raw(clean))),
        // Fixed-width signed/unsigned integer types delegate to IVC coercion.
        _ => coerce_and_validate_ivc_value_with_positive(
            &DfdlValue::String(alloc::string::String::from(clean)),
            &st,
            is_positive_int,
        )
        .ok()
        // Guard against unexpected passthrough as an untyped String variant.
        .filter(|v| !matches!(v, DfdlValue::String(_))),
    }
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
pub(crate) fn effective_nil_representation_term(
    simple_type: Option<DfdlSimpleType>,
    rep: crate::schema::types::Representation,
) -> crate::schema::types::Representation {
    match simple_type {
        Some(DfdlSimpleType::String) => crate::schema::types::Representation::Text,
        Some(DfdlSimpleType::HexBinary) => crate::schema::types::Representation::Binary,
        _ => rep,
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
    eff_encoding: &crate::encoding::EncodingKind,
    nil_val: &str,
) -> usize {
    // Only the first nil alternative determines the repeated fill character width.
    let first_alt = crate::kernel::shared::delimiters::first_delimiter_alternative(nil_val);
    if !first_alt.is_empty() {
        // Single `%#rXX;` raw-byte entity always represents exactly 1 byte.
        if let Ok(tokens) = crate::schema::semantic::parse_single_delim_tokens(first_alt) {
            if matches!(
                tokens.as_slice(),
                [crate::schema::semantic::DelimToken::RawByte(_)]
            ) {
                return 1;
            }
        }
        // Decode DFDL character entities (e.g. `%SP;`, `%NUL;`) and encode the first char.
        let decoded = crate::expr::properties::decode_dfdl_character_entities(first_alt);
        if let Some(ch) = decoded.chars().next() {
            let mut buf = [0u8; 4];
            let ch_str = ch.encode_utf8(&mut buf);
            return crate::encoding::encode_text_string(ch_str, eff_encoding)
                .len()
                .max(1);
        }
    }
    // Fallback for empty nil specification: round encoding unit bit width up to whole bytes.
    crate::encoding::encoding_unit_bits(eff_encoding)
        .div_ceil(8)
        .max(1)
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
#[allow(clippy::too_many_arguments)]
pub(crate) fn literal_character_repeat_count_term(
    explicit_len: Option<usize>,
    simple_type: Option<DfdlSimpleType>,
    term: &crate::schema::semantic::SemanticTerm,
    schema: &crate::schema::semantic::SemanticSchema,
    eff_encoding: &crate::encoding::EncodingKind,
    nil_val: &str,
    eff_len_kind: crate::schema::types::LengthKind,
) -> usize {
    let eff_rep = effective_nil_representation_term(simple_type, term.framing.representation);
    // Implicit text lengths derive from XSD maxLength or length facets.
    let imp_str_len = if eff_len_kind == crate::schema::types::LengthKind::Implicit {
        term.facets().and_then(|f| f.max_length.or(f.length))
    } else {
        None
    };
    literal_character_repeat_count_core(
        explicit_len,
        eff_rep,
        eff_len_kind,
        term.framing.length_units,
        imp_str_len,
        simple_type.and_then(|st| implicit_binary_nil_bytes_term(st, term, schema)),
        eff_encoding,
        nil_val,
    )
}

/// Computes the character repeat count for `nilKind="literalCharacter"` from
/// explicit or implicit length metadata and encoding character widths.
///
/// Converts `explicit_len` (or `implicit_str_len` for implicit text elements)
/// from `length_units` (`Characters`, `Bytes`, or `Bits`) into whole character
/// counts. When no length is known (`None`), binary elements repeat for
/// `implicit_bin_bytes / char_byte_width` (at least `1`) and text elements
/// default to `1`.
///
/// # Arguments
///
/// - `explicit_len`: Explicit element length in `length_units`, if `LengthKind::Explicit`.
/// - `eff_rep`: Effective `Representation` (`Text` or `Binary`).
/// - `length_kind`: Effective `LengthKind` of the element.
/// - `length_units`: Units (`Characters`, `Bytes`, or `Bits`) of `explicit_len` / `implicit_str_len`.
/// - `implicit_str_len`: Optional XSD `maxLength`/`length` facet count for implicit text strings.
/// - `implicit_bin_bytes`: Optional implicit binary representation size in bytes.
/// - `eff_encoding`: Active `EncodingKind`.
/// - `nil_val`: Raw `dfdl:nilValue` literal specification.
///
/// # Returns
///
/// Whole number of repeated nil characters (`usize`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `dfdl:lengthUnits`
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
#[allow(clippy::too_many_arguments)]
pub(crate) fn literal_character_repeat_count_core(
    explicit_len: Option<usize>,
    eff_rep: crate::schema::types::Representation,
    length_kind: crate::schema::types::LengthKind,
    length_units: crate::schema::types::LengthUnits,
    implicit_str_len: Option<usize>,
    implicit_bin_bytes: Option<usize>,
    eff_encoding: &crate::encoding::EncodingKind,
    nil_val: &str,
) -> usize {
    let char_byte_width = literal_nil_char_byte_width(eff_encoding, nil_val);
    let cb_opt = crate::encoding::encoding_char_bits(eff_encoding);
    // Use explicit length if present, otherwise fall back to implicit text facet length.
    let effective_len = explicit_len.or_else(|| {
        (eff_rep == crate::schema::types::Representation::Text
            && length_kind == crate::schema::types::LengthKind::Implicit)
            .then_some(implicit_str_len)
            .flatten()
    });
    match effective_len {
        Some(l) => match length_units {
            // Length already expressed in characters.
            crate::schema::types::LengthUnits::Characters => l,
            // Convert bytes to bits (fixed-width encodings) or divide by char_byte_width (variable-width).
            crate::schema::types::LengthUnits::Bytes => {
                if let Some(cb) = cb_opt {
                    l.saturating_mul(8).checked_div(cb).unwrap_or(0)
                } else {
                    l.checked_div(char_byte_width).unwrap_or(0)
                }
            }
            // Convert bits directly via fixed char bit-width, or via whole bytes for UTF-8/variable encodings.
            crate::schema::types::LengthUnits::Bits => {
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
            if eff_rep == crate::schema::types::Representation::Binary {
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
pub(crate) fn dfdl_values_logically_equal(
    lhs: &DfdlValue,
    rhs: &DfdlValue,
    st: DfdlSimpleType,
    ignore_case: bool,
) -> bool {
    match st {
        // String comparison borrows existing String variants or formats non-string values.
        DfdlSimpleType::String => {
            let ls = match lhs {
                DfdlValue::String(s) => alloc::borrow::Cow::Borrowed(s.as_str()),
                other => alloc::borrow::Cow::Owned(alloc::format!("{}", other)),
            };
            let rs = match rhs {
                DfdlValue::String(s) => alloc::borrow::Cow::Borrowed(s.as_str()),
                other => alloc::borrow::Cow::Owned(alloc::format!("{}", other)),
            };
            if ignore_case {
                crate::kernel::shared::delimiters::eq_unicode_ignore_case(ls.as_ref(), rs.as_ref())
            } else {
                ls.as_ref() == rs.as_ref()
            }
        }
        // Arbitrary-precision decimal/integer comparison via minimal canonical forms.
        DfdlSimpleType::Decimal
        | DfdlSimpleType::Integer
        | DfdlSimpleType::NonNegativeInteger => {
            let ls = alloc::format!("{}", lhs);
            let rs = alloc::format!("{}", rhs);
            // Fall back to raw lexical equality only if either operand is non-decimal.
            match (canonicalize_decimal_str(&ls), canonicalize_decimal_str(&rs)) {
                (Some(a), Some(b)) => a == b,
                _ => ls == rs,
            }
        }
        // IEEE-754 comparison treats NaN == NaN as logically equal for nil/stop matching.
        DfdlSimpleType::Float | DfdlSimpleType::Double => {
            // Widen floats and integers into `f64` so cross-type numeric literals compare uniformly.
            let lf = match lhs {
                DfdlValue::Float(v) => Some(f64::from(*v)),
                DfdlValue::Double(v) => Some(*v),
                other => other.as_i128().map(|n| n as f64),
            };
            let rf = match rhs {
                DfdlValue::Float(v) => Some(f64::from(*v)),
                DfdlValue::Double(v) => Some(*v),
                other => other.as_i128().map(|n| n as f64),
            };
            match (lf, rf) {
                // Note: `+0.0 == -0.0` in IEEE-754 and `NaN == NaN` holds for literal matching.
                (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()),
                _ => false,
            }
        }
        // Exact boolean equality (different variants never match).
        DfdlSimpleType::Boolean => match (lhs, rhs) {
            (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => a == b,
            _ => false,
        },
        // Byte-for-byte equality for hexBinary payloads.
        DfdlSimpleType::HexBinary => match (lhs, rhs) {
            (DfdlValue::HexBinary(a), DfdlValue::HexBinary(b)) => a == b,
            _ => false,
        },
        // Calendar values compare via trimmed formatted lexical representations.
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
            alloc::format!("{}", lhs).trim() == alloc::format!("{}", rhs).trim()
        }
        // Fixed-width integers compare across widths using exact i128 values.
        _ => match (lhs.as_i128(), rhs.as_i128()) {
            (Some(a), Some(b)) => a == b,
            _ => lhs == rhs,
        },
    }
}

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
pub(crate) fn implicit_binary_nil_bytes_term(
    st: DfdlSimpleType,
    term: &crate::schema::semantic::SemanticTerm,
    schema: &crate::schema::semantic::SemanticSchema,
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
pub(crate) fn implicit_binary_nil_bytes_core(
    st: DfdlSimpleType,
    bin_num_rep: crate::schema::types::BinaryNumberRep,
    hex_max_or_len: Option<usize>,
    bin_cal_rep: crate::schema::types::BinaryCalendarRep,
) -> Option<usize> {
    match st {
        // 1-byte integer types always occupy 1 byte implicitly.
        DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => Some(1),
        // Multi-byte integer types have implicit sizes only under two's-complement BinaryNumberRep::Binary;
        // packed/BCD representations have no fixed implicit byte width without an explicit length.
        DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
            (bin_num_rep == crate::schema::types::BinaryNumberRep::Binary).then_some(2)
        }
        DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
            (bin_num_rep == crate::schema::types::BinaryNumberRep::Binary).then_some(4)
        }
        // IEEE-754 float and binary boolean occupy 4 bytes implicitly.
        DfdlSimpleType::Float | DfdlSimpleType::Boolean => Some(4),
        DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => {
            (bin_num_rep == crate::schema::types::BinaryNumberRep::Binary).then_some(8)
        }
        // IEEE-754 double occupies 8 bytes implicitly.
        DfdlSimpleType::Double => Some(8),
        // HexBinary uses XSD length/maxLength facet when present.
        DfdlSimpleType::HexBinary => hex_max_or_len,
        // Binary calendar representations with fixed epoch integer widths.
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
            match bin_cal_rep {
                crate::schema::types::BinaryCalendarRep::BinarySeconds => Some(4),
                crate::schema::types::BinaryCalendarRep::BinaryMilliseconds => Some(8),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Validates and converts an evaluated `dfdl:length` expression value to a non-negative integer length.
///
/// Accepts signed/unsigned integer variants `>= 0` within `usize` bounds,
/// integral non-negative `DfdlValue::Decimal` strings (via
/// `parse_non_neg_integral_decimal`), and trimmed non-negative integer
/// `DfdlValue::String` payloads. Rejects negative values, floating-point
/// values (`Float`/`Double`), fractional decimals, and non-numeric types with
/// a Runtime Schema Definition Error.
///
/// # Arguments
///
/// - `val`: Evaluated `DfdlValue` returned by a `dfdl:length` expression.
///
/// # Returns
///
/// Non-negative `usize` length in the element's `dfdl:lengthUnits`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `val` is negative,
/// non-integral, overflows `usize`, or has an unsupported runtime type.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length of Elements
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
pub(crate) fn coerce_length_expr_value(val: &DfdlValue) -> DFDLResult<usize> {
    let make_err = |detail: &str| {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Runtime Schema Definition Error: {}", detail),
        )
    };
    match val {
        // Signed integer variants: must be >= 0 and fit in target `usize`.
        DfdlValue::Int(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::Long(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::Short(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::Byte(v) if *v >= 0 => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        // Negative signed integer values fail with a non-negative constraint diagnostic.
        DfdlValue::Int(_) | DfdlValue::Long(_) | DfdlValue::Short(_) | DfdlValue::Byte(_) => {
            Err(make_err(&alloc::format!(
                "dfdl:length expression result must be non-negative, evaluated to ({})",
                val
            )))
        }
        // Unsigned integer variants: 32/64-bit check `usize` width; 8/16-bit always fit.
        DfdlValue::UnsignedInt(v) => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::UnsignedLong(v) => {
            usize::try_from(*v).map_err(|_| make_err("dfdl:length expression result out of usize range"))
        }
        DfdlValue::UnsignedShort(v) => Ok(usize::from(*v)),
        DfdlValue::UnsignedByte(v) => Ok(usize::from(*v)),
        // Floating-point expression results are never accepted as lengths in DFDL;
        // distinguish negative values from non-negative float values in diagnostics.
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
        // Decimal strings must represent non-negative whole integers within `usize`
        // (e.g. `"5.00"` is accepted via `parse_non_neg_integral_decimal`, `"5.5"` is rejected).
        DfdlValue::Decimal(ref s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('-') {
                Err(make_err(&alloc::format!(
                    "dfdl:length expression result must be non-negative, evaluated to ({})",
                    trimmed
                )))
            } else {
                crate::util::parse_non_neg_integral_decimal(trimmed).ok_or_else(|| {
                    make_err(&alloc::format!(
                        "dfdl:length expression result must be a non-negative integer, evaluated to ({})",
                        trimmed
                    ))
                })
            }
        }
        // String expression results must parse as non-negative `usize` integers after trimming.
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
        // Boolean, HexBinary, and calendar types are invalid length expression results.
        _ => Err(make_err(&alloc::format!(
            "dfdl:length expression result must be a non-negative integer, evaluated to ({})",
            val
        ))),
    }
}

/// Unit tests for expression coercion helpers in `kernel::shared::coercion`.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::coerce_length_expr_value;
    use crate::infoset::DfdlValue;

    /// Verifies checked `dfdl:length` expression coercion across valid signed/unsigned
    /// widths, negative inputs, and overflowing `Decimal` integers.
    #[test]
    fn test_rt04_coerce_length_expr_checked_conversions() {
        // Arrange & Act & Assert: valid non-negative signed and unsigned integer widths fit `usize`.
        assert_eq!(coerce_length_expr_value(&DfdlValue::Byte(7)).unwrap(), 7);
        assert_eq!(coerce_length_expr_value(&DfdlValue::Short(512)).unwrap(), 512);
        assert_eq!(coerce_length_expr_value(&DfdlValue::Int(4096)).unwrap(), 4096);
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::UnsignedByte(255)).unwrap(),
            255
        );
        assert_eq!(
            coerce_length_expr_value(&DfdlValue::UnsignedShort(65535)).unwrap(),
            65535
        );
        // Assert: negative values and huge decimal integers are rejected as SchemaDefinition errors.
        assert!(coerce_length_expr_value(&DfdlValue::Byte(-1)).is_err());
        assert!(coerce_length_expr_value(&DfdlValue::Long(-42)).is_err());
        assert!(coerce_length_expr_value(&DfdlValue::Decimal(
            "999999999999999999999999999999999999999".into()
        ))
        .is_err());
    }
}
