//! DFDL 1.0 primitive simple types, typed infoset scalar values, and lexical coercion/formatting rules.
//!
//! # Architecture Role
//!
//! This module defines the core scalar value layer of the `dfdl-infoset` crate:
//! - `DfdlSimpleType`: enumerates the 19 DFDL 1.0 §5.1 primitive simple types (`xs:string`,
//!   fixed-width signed/unsigned integers, IEEE-754 floats, `xs:hexBinary`, ISO calendar types,
//!   and arbitrary-precision `xs:decimal`/`xs:integer`/`xs:nonNegativeInteger`).
//! - `DfdlValue`: stores typed runtime scalar values for infoset leaves, supporting XSD lexical
//!   coercion, XPath 2.0 Effective Boolean Value (EBV) evaluation, and canonical serialization.
//! - Binary numeric property helpers (`effective_binary_signed`, `effective_virtual_point`,
//!   `is_binary_number_type`) implementing DFDL 1.0 §13.7 signedness and virtual-decimal rules.
//!
//! # Key Invariants
//!
//! - `#![no_std]` + `alloc` compatibility: float truncation (`trunc_f64_no_std`) avoids `std`
//!   libm calls by leveraging the IEEE-754 `2^52` exact-integer significand threshold.
//! - `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` all share `DfdlValue::Decimal(String)`
//!   at runtime; callers requiring the derived integer constraint retain `DfdlSimpleType`.
//! - Float and double display follows XPath 2.0 F&O §17.1.2 canonical formatting (`INF`, `-INF`,
//!   `NaN`, `-0`, decimal in `[1e-6, 1e6)`, and `M.0E...` scientific notation outside that range).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (DFDL Infoset Information Items)
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Simple Types Representation)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number Properties)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Effective Boolean Value and Casting)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in Datatypes)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

pub use crate::calendar::{
    BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime, CalendarTime,
    CalendarTz, IsoStackBuf,
};

pub use crate::simple_type::DfdlSimpleType;

impl DfdlSimpleType {
    /// Returns the default zero/empty primitive value for this simple type.
    ///
    /// Provides a well-typed fallback scalar when an element or variable requires a neutral
    /// primitive value (empty text/bytes, `0`/`0.0`/`"0"`, `false`, or Unix epoch calendar
    /// defaults `"1970-01-01T00:00:00"`, `"1970-01-01"`, `"00:00:00"`).
    ///
    /// Note that `Integer` and `NonNegativeInteger` both map to `DfdlValue::Decimal("0")`
    /// because arbitrary-precision numeric variants share `DfdlValue::Decimal`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
    #[must_use]
    pub fn default_primitive_value(&self) -> DfdlValue {
        match self {
            Self::String => DfdlValue::String(alloc::string::String::new()),
            Self::Int => DfdlValue::Int(0),
            Self::Long => DfdlValue::Long(0),
            Self::Short => DfdlValue::Short(0),
            Self::Byte => DfdlValue::Byte(0),
            Self::UnsignedLong => DfdlValue::UnsignedLong(0),
            Self::UnsignedInt => DfdlValue::UnsignedInt(0),
            Self::UnsignedShort => DfdlValue::UnsignedShort(0),
            Self::UnsignedByte => DfdlValue::UnsignedByte(0),
            Self::Boolean => DfdlValue::Boolean(false),
            Self::Float => DfdlValue::Float(0.0),
            Self::Double => DfdlValue::Double(0.0),
            Self::HexBinary => DfdlValue::HexBinary(alloc::vec::Vec::new()),
            Self::Decimal | Self::Integer | Self::NonNegativeInteger => {
                DfdlValue::Decimal(alloc::string::String::from("0"))
            }
            Self::DateTime => {
                DfdlValue::DateTime(CalendarDateTime::from_ymdhms(1970, 1, 1, 0, 0, 0))
            }
            Self::Date => DfdlValue::Date(CalendarDate::from_ymd(1970, 1, 1)),
            Self::Time => DfdlValue::Time(CalendarTime::from_hms(0, 0, 0)),
        }
    }

    /// Coerces a `Float` or `Double` scalar directly into a numeric `DfdlSimpleType`.
    ///
    /// Truncates toward zero for integer targets (`Int`, `Long`, `Short`, `Byte`, unsigned
    /// fixed-width integers, `Integer`, `NonNegativeInteger`), narrows via `as f32` for `Float`,
    /// and rejects scientific-notation outputs via `is_valid_decimal_lexical(_, false)` when
    /// targeting `xs:decimal`.
    ///
    /// # Arguments
    ///
    /// - `v`: IEEE-754 `f64` value (or `f32` widened losslessly via `f64::from`).
    ///
    /// # Returns
    ///
    /// `Some(DfdlValue)` if `v` fits in the target numeric value space, or `None` if `v` is
    /// non-finite for decimal/integer targets, negative for `NonNegativeInteger`, out of bounds
    /// for fixed-width integer types, or formats with an exponent for `Decimal`.
    ///
    /// # Normative References
    ///
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    fn coerce_float_value(&self, v: f64) -> Option<DfdlValue> {
        match self {
            // Narrowing to `f32` preserves `NaN`, `+/-INF`, and overflows large finite values to `INF`.
            Self::Float => Some(DfdlValue::Float(v as f32)),
            Self::Double => Some(DfdlValue::Double(v)),
            Self::Decimal => {
                // `xs:decimal` does not support `NaN` or `+/-INF`.
                if !v.is_finite() {
                    return None;
                }
                // Collapse both `+0.0` and `-0.0` to canonical `"0"`.
                if v == 0.0 {
                    return Some(DfdlValue::Decimal(alloc::string::String::from("0")));
                }
                let s = try_format_args(format_args!("{}", v))?;
                // Disallow exponent notation (`allow_exponent = false`) per XSD `xs:decimal`.
                is_valid_decimal_lexical(&s, false).then_some(DfdlValue::Decimal(s))
            }
            Self::Integer | Self::NonNegativeInteger => {
                // Arbitrary-precision integer targets cannot represent `NaN` or `+/-INF`.
                if !v.is_finite() {
                    return None;
                }
                // XPath/DFDL float-to-integer casting truncates fractional digits toward zero.
                let t = trunc_f64_no_std(v);
                if *self == Self::NonNegativeInteger && t < 0.0 {
                    return None;
                }
                // Values inside `(-2^52, 2^52)` fit losslessly in `i64`; larger `f64` integers
                // have no fractional part and are formatted directly without decimal places.
                let s = if (-4_503_599_627_370_496.0..4_503_599_627_370_496.0).contains(&t) {
                    try_format_args(format_args!("{}", t as i64))?
                } else {
                    try_format_args(format_args!("{:.0}", t))?
                };
                Some(DfdlValue::Decimal(s))
            }
            // Delegate fixed-width signed/unsigned integer bounds checking to `coerce_float_to_int`.
            _ => coerce_float_to_int(v, *self),
        }
    }

    /// Normalizes a valid XSD `xs:decimal` lexical string by stripping any leading `'+'`,
    /// canonicalizing negative zero (`"-0"`, `"-0.0"`) to `"0"`, and trimming superfluous
    /// leading zeros while preserving trailing fractional scale (e.g. `"+12.0"` -> `"12.0"`,
    /// `"0012.50"` -> `"12.50"`, `"+00.5"` -> `"0.5"`, `"+00"` -> `"0"`).
    fn canonicalize_decimal_lexical(trimmed: &str) -> Option<alloc::string::String> {
        let no_plus = trimmed.strip_prefix('+').unwrap_or(trimmed);
        let (is_neg, body) = match no_plus.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, no_plus),
        };
        let is_zero = body.bytes().all(|b| b == b'0' || b == b'.');
        if is_neg && is_zero {
            return try_clone_str("0");
        }
        let mut out = alloc::string::String::new();
        out.try_reserve(no_plus.len()).ok()?;
        if is_neg {
            out.push('-');
        }
        if let Some((int_part, frac_part)) = body.split_once('.') {
            // Always emit a leading `"0"` when `int_part` is empty so `".5"` -> `"0.5"`
            // and `"-.5"` -> `"-0.5"` (`AUD-L03`).
            let trimmed_int = int_part.trim_start_matches('0');
            out.push_str(if trimmed_int.is_empty() {
                "0"
            } else {
                trimmed_int
            });
            out.push('.');
            out.push_str(frac_part);
        } else {
            let trimmed_int = body.trim_start_matches('0');
            out.push_str(if trimmed_int.is_empty() {
                "0"
            } else {
                trimmed_int
            });
        }
        Some(out)
    }

    /// Normalizes a valid XSD `xs:integer` lexical string per XSD 1.0 Part 2 §3.3.13.2:
    /// strips leading `'+'`, trims superfluous leading zeros, and collapses `"-0"`/`"+00"`/`"00"`
    /// to `"0"`.
    fn canonicalize_integer_lexical(trimmed: &str) -> Option<alloc::string::String> {
        let is_neg = trimmed.starts_with('-');
        let body = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
        let stripped = body.trim_start_matches('0');
        if stripped.is_empty() {
            return try_clone_str("0");
        }
        let extra = usize::from(is_neg);
        let mut out = alloc::string::String::new();
        out.try_reserve(stripped.len().saturating_add(extra)).ok()?;
        if is_neg {
            out.push('-');
        }
        out.push_str(stripped);
        Some(out)
    }

    /// Converts a `DfdlValue::Decimal` string to an integral lexical string if it has no
    /// non-zero fractional digits (e.g., `"12.0"` -> `Some("12")`, `"-0.0"` -> `Some("0")`,
    /// `"12.5"` -> `None`) for `Decimal` -> `Integer`/`NonNegativeInteger`/fixed-int coercion (`AUD-020`).
    fn decimal_to_integral_lexical(trimmed: &str) -> Option<alloc::string::String> {
        if !is_valid_decimal_lexical(trimmed, false) {
            return None;
        }
        let canon = Self::canonicalize_decimal_lexical(trimmed)?;
        if let Some((int_part, frac_part)) = canon.split_once('.') {
            if !frac_part.bytes().all(|b| b == b'0') {
                return None;
            }
            let cleaned = if int_part.is_empty() || int_part == "-" {
                "0"
            } else {
                int_part
            };
            Self::canonicalize_integer_lexical(cleaned)
        } else {
            Self::canonicalize_integer_lexical(&canon)
        }
    }

    /// Coerces a logical `DfdlValue` into this target `DfdlSimpleType` per XML Schema and XPath rules.
    ///
    /// Performs fast-path cloning when the source and target types already match, numeric float
    /// conversion via `coerce_float_value` when targeting numeric types, and otherwise converts
    /// `val` to its canonical `Display` string, trims whitespace (except when targeting `String`),
    /// and validates/parses against the target XSD lexical space.
    ///
    /// # Arguments
    ///
    /// - `val`: Source scalar value to cast or coerce.
    ///
    /// # Returns
    ///
    /// `Some(DfdlValue)` matching `self` (note `Integer` and `NonNegativeInteger` return
    /// `DfdlValue::Decimal`), or `None` if `val` violates the target lexical syntax or bounds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[must_use]
    pub fn coerce_value(&self, val: &DfdlValue) -> Option<DfdlValue> {
        match (self, val) {
            // Identity fast-paths when the runtime variant already matches the target type.
            (Self::String, DfdlValue::String(_)) => Some(val.clone()),
            (Self::Int, DfdlValue::Int(_)) => Some(val.clone()),
            (Self::Long, DfdlValue::Long(_)) => Some(val.clone()),
            (Self::Short, DfdlValue::Short(_)) => Some(val.clone()),
            (Self::Byte, DfdlValue::Byte(_)) => Some(val.clone()),
            (Self::UnsignedLong, DfdlValue::UnsignedLong(_)) => Some(val.clone()),
            (Self::UnsignedInt, DfdlValue::UnsignedInt(_)) => Some(val.clone()),
            (Self::UnsignedShort, DfdlValue::UnsignedShort(_)) => Some(val.clone()),
            (Self::UnsignedByte, DfdlValue::UnsignedByte(_)) => Some(val.clone()),
            (Self::Boolean, DfdlValue::Boolean(_)) => Some(val.clone()),
            (Self::Float, DfdlValue::Float(_)) => Some(val.clone()),
            (Self::Double, DfdlValue::Double(_)) => Some(val.clone()),
            (Self::HexBinary, DfdlValue::HexBinary(_)) => Some(val.clone()),
            // Validate `Raw` calendar payloads on identity fast-paths so malformed raw values are rejected.
            (Self::DateTime, DfdlValue::DateTime(dt)) => match dt {
                CalendarDateTime::Binary(_) => Some(val.clone()),
                CalendarDateTime::Raw(r) => is_valid_xsd_datetime(r.trim()).then(|| val.clone()),
            },
            (Self::Date, DfdlValue::Date(d)) => match d {
                CalendarDate::Binary(_) => Some(val.clone()),
                CalendarDate::Raw(r) => is_valid_xsd_date(r.trim()).then(|| val.clone()),
            },
            (Self::Time, DfdlValue::Time(t)) => match t {
                CalendarTime::Binary(_) => Some(val.clone()),
                CalendarTime::Raw(r) => is_valid_xsd_time(r.trim()).then(|| val.clone()),
            },
            (Self::Decimal, DfdlValue::Decimal(s)) => {
                let t = s.trim();
                if is_valid_decimal_lexical(t, false) {
                    Self::canonicalize_decimal_lexical(t).map(DfdlValue::Decimal)
                } else {
                    None
                }
            }
            // `DfdlValue::Decimal` -> `Integer` accepts integral decimals (`"12.0"` -> `"12"`)
            // while rejecting non-zero fractional parts (`"12.5"` -> `None`) (`AUD-020`).
            (Self::Integer, DfdlValue::Decimal(s)) => {
                Self::decimal_to_integral_lexical(s.trim()).map(DfdlValue::Decimal)
            }
            // `DfdlValue::Decimal` -> `NonNegativeInteger` accepts non-negative integral decimals
            // and normalizes `"+12.0"` -> `"12"` and `"-0.0"` -> `"0"` (`AUD-020`).
            (Self::NonNegativeInteger, DfdlValue::Decimal(s)) => {
                Self::decimal_to_integral_lexical(s.trim())
                    .filter(|i| !i.starts_with('-'))
                    .map(DfdlValue::Decimal)
            }
            // `DfdlValue::Decimal` -> fixed-width integers accept integral decimals (`"12.0"` -> `12`,
            // `"-0.0"` -> `0`) while rejecting non-zero fractional parts (`"12.5"`) or out-of-range values.
            (
                Self::Int
                | Self::Long
                | Self::Short
                | Self::Byte
                | Self::UnsignedLong
                | Self::UnsignedInt
                | Self::UnsignedShort
                | Self::UnsignedByte,
                DfdlValue::Decimal(s),
            ) => {
                let integral = Self::decimal_to_integral_lexical(s.trim())?;
                match self {
                    Self::Int => integral.parse::<i32>().ok().map(DfdlValue::Int),
                    Self::Long => integral.parse::<i64>().ok().map(DfdlValue::Long),
                    Self::Short => integral.parse::<i16>().ok().map(DfdlValue::Short),
                    Self::Byte => integral.parse::<i8>().ok().map(DfdlValue::Byte),
                    Self::UnsignedLong => integral.parse::<u64>().ok().map(DfdlValue::UnsignedLong),
                    Self::UnsignedInt => integral.parse::<u32>().ok().map(DfdlValue::UnsignedInt),
                    Self::UnsignedShort => {
                        integral.parse::<u16>().ok().map(DfdlValue::UnsignedShort)
                    }
                    Self::UnsignedByte => integral.parse::<u8>().ok().map(DfdlValue::UnsignedByte),
                    _ => None,
                }
            }
            // Direct numeric float/double conversion avoids string round-trip precision loss.
            (target, DfdlValue::Float(f)) if target.is_numeric() => {
                target.coerce_float_value(f64::from(*f))
            }
            (target, DfdlValue::Double(d)) if target.is_numeric() => target.coerce_float_value(*d),
            // General lexical fallback via canonical `Display` formatting and XSD validation.
            _ => {
                let s = try_format_args(format_args!("{}", val))?;
                let trimmed = s.trim();
                match self {
                    Self::Int => trimmed.parse::<i32>().ok().map(DfdlValue::Int),
                    Self::Long => trimmed.parse::<i64>().ok().map(DfdlValue::Long),
                    Self::Short => trimmed.parse::<i16>().ok().map(DfdlValue::Short),
                    Self::Byte => trimmed.parse::<i8>().ok().map(DfdlValue::Byte),
                    Self::UnsignedLong => {
                        if is_valid_non_neg_integer_lexical(trimmed) && trimmed.starts_with('-') {
                            Some(DfdlValue::UnsignedLong(0))
                        } else {
                            trimmed.parse::<u64>().ok().map(DfdlValue::UnsignedLong)
                        }
                    }
                    Self::UnsignedInt => {
                        if is_valid_non_neg_integer_lexical(trimmed) && trimmed.starts_with('-') {
                            Some(DfdlValue::UnsignedInt(0))
                        } else {
                            trimmed.parse::<u32>().ok().map(DfdlValue::UnsignedInt)
                        }
                    }
                    Self::UnsignedShort => {
                        if is_valid_non_neg_integer_lexical(trimmed) && trimmed.starts_with('-') {
                            Some(DfdlValue::UnsignedShort(0))
                        } else {
                            trimmed.parse::<u16>().ok().map(DfdlValue::UnsignedShort)
                        }
                    }
                    Self::UnsignedByte => {
                        if is_valid_non_neg_integer_lexical(trimmed) && trimmed.starts_with('-') {
                            Some(DfdlValue::UnsignedByte(0))
                        } else {
                            trimmed.parse::<u8>().ok().map(DfdlValue::UnsignedByte)
                        }
                    }
                    // XSD `xs:boolean` lexical space permits only `"true"`, `"false"`, `"1"`, `"0"`.
                    Self::Boolean => match trimmed {
                        "true" | "1" => Some(DfdlValue::Boolean(true)),
                        "false" | "0" => Some(DfdlValue::Boolean(false)),
                        _ => None,
                    },
                    // Gate Rust float parsing with `is_valid_xsd_float_lexical` to reject `"inf"`/`"nan"`.
                    Self::Float => is_valid_xsd_float_lexical(trimmed)
                        .then(|| trimmed.parse::<f32>().ok())
                        .flatten()
                        .map(DfdlValue::Float),
                    Self::Double => is_valid_xsd_float_lexical(trimmed)
                        .then(|| trimmed.parse::<f64>().ok())
                        .flatten()
                        .map(DfdlValue::Double),
                    // Preserve untrimmed lexical text when coercing any scalar to `xs:string`.
                    Self::String => Some(DfdlValue::String(s)),
                    // Per XPath 2.0 F&O §17.1, only `xs:string` (or `xs:hexBinary` fast-path) casts to `xs:hexBinary`.
                    Self::HexBinary => {
                        if matches!(val, DfdlValue::String(_)) {
                            decode_hex_str(trimmed).map(DfdlValue::HexBinary)
                        } else {
                            None
                        }
                    }
                    // Validate ISO-8601 / XSD calendar lexical forms before wrapping.
                    Self::DateTime => {
                        if is_valid_xsd_datetime(trimmed) {
                            CalendarDateTime::try_parse_or_raw(trimmed)
                                .ok()
                                .map(DfdlValue::DateTime)
                        } else {
                            None
                        }
                    }
                    Self::Date => {
                        if is_valid_xsd_date(trimmed) {
                            CalendarDate::try_parse_or_raw(trimmed)
                                .ok()
                                .map(DfdlValue::Date)
                        } else {
                            None
                        }
                    }
                    Self::Time => {
                        if is_valid_xsd_time(trimmed) {
                            CalendarTime::try_parse_or_raw(trimmed)
                                .ok()
                                .map(DfdlValue::Time)
                        } else {
                            None
                        }
                    }
                    // `xs:decimal` forbids scientific notation (`allow_exponent = false`).
                    // Normalize leading `'+'`, negative zero, and superfluous leading zeros.
                    Self::Decimal => {
                        if is_valid_decimal_lexical(trimmed, false) {
                            Self::canonicalize_decimal_lexical(trimmed).map(DfdlValue::Decimal)
                        } else {
                            None
                        }
                    }
                    // Canonicalize `xs:integer` per XSD 1.0 Part 2 §3.3.13.2.
                    Self::Integer => {
                        if is_valid_integer_lexical(trimmed) {
                            Self::canonicalize_integer_lexical(trimmed).map(DfdlValue::Decimal)
                        } else {
                            None
                        }
                    }
                    // Canonicalize `xs:nonNegativeInteger` (stripping `'+'`, leading zeros, `"-00"` -> `"0"`).
                    Self::NonNegativeInteger => {
                        if is_valid_non_neg_integer_lexical(trimmed) {
                            Self::canonicalize_integer_lexical(trimmed).map(DfdlValue::Decimal)
                        } else {
                            None
                        }
                    }
                }
            }
        }
    }

    /// Returns the unprefixed DFDL / XML Schema local type name (e.g. `"string"`, `"int"`).
    ///
    /// Unlike `xsd_name`, this omits the `"xs:"` namespace prefix and is used for schema-type
    /// comparisons and `DfdlValue::type_name` diagnostics.
    ///
    /// # Returns
    ///
    /// A static lowercase/camelCase XML Schema local type name.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Int => "int",
            Self::Long => "long",
            Self::Short => "short",
            Self::Byte => "byte",
            Self::UnsignedLong => "unsignedLong",
            Self::UnsignedInt => "unsignedInt",
            Self::UnsignedShort => "unsignedShort",
            Self::UnsignedByte => "unsignedByte",
            Self::Boolean => "boolean",
            Self::Float => "float",
            Self::Double => "double",
            Self::HexBinary => "hexBinary",
            Self::DateTime => "dateTime",
            Self::Date => "date",
            Self::Time => "time",
            Self::Decimal => "decimal",
            Self::Integer => "integer",
            Self::NonNegativeInteger => "nonNegativeInteger",
        }
    }
}

/// Checks whether `s` is a valid W3C XML Schema `xs:integer` lexical form (`[+-]?[0-9]+`).
///
/// Expects `s` to already be whitespace-trimmed by the caller; decimal points, exponents,
/// and internal whitespace are rejected.
///
/// # Arguments
///
/// - `s`: Trimmed candidate lexical string.
///
/// # Returns
///
/// `true` if `s` consists of an optional `'+'` or `'-'` followed by one or more ASCII digits.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn is_valid_integer_lexical(s: &str) -> bool {
    // Strip at most one leading sign character before checking for non-empty ASCII digits.
    let body = s
        .strip_prefix('+')
        .or_else(|| s.strip_prefix('-'))
        .unwrap_or(s);
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}

/// Checks whether `s` is a valid W3C XML Schema `xs:nonNegativeInteger` lexical form.
///
/// Permits an optional `'+'` followed by one or more ASCII digits, or `"-0"` (including
/// multiple zeros such as `"-00"`) per XML Schema 1.0 Part 2 §3.3.20, while rejecting any
/// negative non-zero integer. Expects `s` to already be whitespace-trimmed.
///
/// # Arguments
///
/// - `s`: Trimmed candidate lexical string.
///
/// # Returns
///
/// `true` if `s` is a valid non-negative integer lexical representation.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn is_valid_non_neg_integer_lexical(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix('-') {
        // Negative sign is valid in `xs:nonNegativeInteger` only when all remaining digits are `'0'`.
        !rest.is_empty() && rest.chars().all(|c| c == '0')
    } else {
        // Otherwise accept optional `'+'` followed by one or more ASCII digits.
        let body = s.strip_prefix('+').unwrap_or(s);
        !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
    }
}

/// Decodes an even-length ASCII hexadecimal string into raw bytes.
///
/// Accepts both uppercase (`A-F`) and lowercase (`a-f`) hex digits. Rejects odd-length
/// inputs, non-ASCII characters, and any character outside `[0-9a-fA-F]`. Empty strings
/// decode to an empty `Vec<u8>`.
///
/// # Arguments
///
/// - `s`: Trimmed hexadecimal string (length in ASCII characters, 2 chars per output byte).
///
/// # Returns
///
/// `Some(Vec<u8>)` with `s.len() / 2` decoded bytes, or `None` if `s` is malformed.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn decode_hex_str(s: &str) -> Option<Vec<u8>> {
    // Each octet requires exactly two ASCII hex nibbles.
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let mut out = Vec::new();
    out.try_reserve(s.len() / 2).ok()?;
    // Chunk into exact 2-byte pairs and pack high/low nibbles into each output byte.
    for &[hi_b, lo_b] in s.as_bytes().as_chunks::<2>().0 {
        let hi = char::from(hi_b).to_digit(16)? as u8;
        let lo = char::from(lo_b).to_digit(16)? as u8;
        dfdl_types::util::try_push(&mut out, (hi << 4) | lo).ok()?;
    }
    Some(out)
}

// Reuse shared XSD decimal validator (`allow_exponent` parameterizable).
// `is_valid_decimal_lexical` lives in this module to avoid `infoset <-> kernel::shared` cycle.

// Re-export shared ISO-8601 / XSD 1.0 calendar lexical validators and timezone suffix splitter
// for infoset consumers and tests within the crate.
pub use crate::iso_calendar::{
    is_valid_xsd_date, is_valid_xsd_datetime, is_valid_xsd_time, split_xsd_tz_suffix,
};

/// Truncates a finite IEEE-754 `f64` toward zero without requiring `std::f64::trunc`.
///
/// Any finite binary64 with `|v| >= 2^52` (`4_503_599_627_370_496.0`) has a binary exponent
/// `>= 52`, meaning its 52-bit significand already represents an exact integer with no
/// fractional bits. Within `(-2^52, 2^52)`, casting `v as i64` and back truncates toward zero.
///
/// # Arguments
///
/// - `v`: Finite IEEE-754 double-precision float (non-finite inputs are returned unchanged).
///
/// # Returns
///
/// The integer-valued `f64` obtained by truncating `v` toward zero.
#[inline]
#[doc(hidden)]
pub fn trunc_f64_no_std(v: f64) -> f64 {
    // Only values strictly inside (-2^52, 2^52) can have fractional bits in IEEE-754 binary64.
    if (-4_503_599_627_370_496.0..4_503_599_627_370_496.0).contains(&v) {
        (v as i64) as f64
    } else {
        v
    }
}

/// Converts a finite `f64` value (truncated toward zero) into a fixed-width integer `DfdlValue`.
///
/// # Arguments
///
/// - `v`: Source IEEE-754 `f64` value.
/// - `st`: Target fixed-width integer `DfdlSimpleType` (`Int`, `Long`, `Short`, `Byte`,
///   `UnsignedLong`, `UnsignedInt`, `UnsignedShort`, or `UnsignedByte`).
///
/// # Returns
///
/// `Some(DfdlValue)` if `v` is finite and its truncated value lies within the exact integer
/// range of `st`, or `None` when `v` is `NaN`/infinite, out of range, or `st` is not a
/// fixed-width integer type.
///
/// # Normative References
///
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[doc(hidden)]
pub fn coerce_float_to_int(v: f64, st: DfdlSimpleType) -> Option<DfdlValue> {
    // Reject `NaN`, `+INF`, and `-INF` before range checks.
    if !v.is_finite() {
        return None;
    }
    let t = trunc_f64_no_std(v);
    match st {
        DfdlSimpleType::Int => (-2_147_483_648.0..=2_147_483_647.0)
            .contains(&t)
            .then_some(DfdlValue::Int(t as i32)),
        // `2^63` (`9_223_372_036_854_775_808.0`) is the exact exclusive upper bound because
        // `i64::MAX` (`2^63 - 1`) rounds up to `2^63` in binary64.
        DfdlSimpleType::Long => (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0)
            .contains(&t)
            .then_some(DfdlValue::Long(t as i64)),
        DfdlSimpleType::Short => (-32_768.0..=32_767.0)
            .contains(&t)
            .then_some(DfdlValue::Short(t as i16)),
        DfdlSimpleType::Byte => (-128.0..=127.0)
            .contains(&t)
            .then_some(DfdlValue::Byte(t as i8)),
        // `2^64` (`18_446_744_073_709_551_616.0`) is the exact exclusive upper bound for `u64`.
        DfdlSimpleType::UnsignedLong => (0.0..18_446_744_073_709_551_616.0)
            .contains(&t)
            .then_some(DfdlValue::UnsignedLong(t as u64)),
        DfdlSimpleType::UnsignedInt => (0.0..=4_294_967_295.0)
            .contains(&t)
            .then_some(DfdlValue::UnsignedInt(t as u32)),
        DfdlSimpleType::UnsignedShort => (0.0..=65_535.0)
            .contains(&t)
            .then_some(DfdlValue::UnsignedShort(t as u16)),
        DfdlSimpleType::UnsignedByte => (0.0..=255.0)
            .contains(&t)
            .then_some(DfdlValue::UnsignedByte(t as u8)),
        _ => None,
    }
}

/// Fallibly clones a string slice without aborting on OOM.
#[inline]
fn try_clone_str(s: &str) -> Option<String> {
    let mut out = String::new();
    out.try_reserve(s.len()).ok()?;
    out.push_str(s);
    Some(out)
}

/// `fmt::Write` wrapper around `String` using fallible `try_reserve` on every append.
struct FallibleString(String);

impl fmt::Write for FallibleString {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.try_reserve(s.len()).map_err(|_| fmt::Error)?;
        self.0.push_str(s);
        Ok(())
    }
}

/// Fallibly formats `core::fmt::Arguments` into a `String`, returning `None` on OOM.
#[inline]
fn try_format_args(args: fmt::Arguments<'_>) -> Option<String> {
    let mut buf = FallibleString(String::new());
    fmt::Write::write_fmt(&mut buf, args).ok()?;
    Some(buf.0)
}

/// Fixed 40-byte stack formatting buffer for zero-allocation scientific float/double `Display`.
struct StackFmtBuf {
    buf: [u8; 40],
    len: usize,
}

impl StackFmtBuf {
    #[inline]
    const fn new() -> Self {
        Self {
            buf: [0u8; 40],
            len: 0,
        }
    }

    #[inline]
    fn as_str(&self) -> &str {
        let slice = self.buf.get(..self.len).unwrap_or(&[]);
        core::str::from_utf8(slice).unwrap_or("")
    }
}

impl fmt::Write for StackFmtBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let src = s.as_bytes();
        let end = self.len.checked_add(src.len()).ok_or(fmt::Error)?;
        let dst = self.buf.get_mut(self.len..end).ok_or(fmt::Error)?;
        dst.copy_from_slice(src);
        self.len = end;
        Ok(())
    }
}

/// Validates W3C XSD 1.0 `xs:float`/`xs:double` lexical syntax per XML Schema 1.0 Part 2 §3.2.4/§3.2.5.
///
/// Accepts the three exact-case special literals `"INF"`, `"-INF"`, and `"NaN"`, or any finite
/// lexical decimal with optional scientific exponent validated by [`is_valid_decimal_lexical`].
/// Rejects case-variant spellings (`"inf"`, `"nan"`, `"infinity"`) and malformed syntax such as
/// `"."`, `"+"`, `"1e"`, `"1.2.3"`, or `"--1"`.
///
/// # Arguments
///
/// - `s`: Trimmed candidate lexical float or double string.
///
/// # Returns
///
/// `true` if `s` conforms to the XSD 1.0 `xs:float`/`xs:double` lexical grammar.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn is_valid_xsd_float_lexical(s: &str) -> bool {
    matches!(s, "INF" | "-INF" | "NaN") || is_valid_decimal_lexical(s, true)
}

/// Formats finite XSD `float`/`double` values according to XPath 2.0 `F&O §17.1.2` canonical rules.
///
/// - Zero is formatted as `"0"` or `"-0"` depending on the sign bit.
/// - Magnitudes in `[1e-6, 1e6)` use standard decimal notation without exponent.
/// - Magnitudes outside `[1e-6, 1e6)` use uppercase `E` scientific notation with at least one
///   fractional digit in the mantissa (appending `".0"` when the mantissa has no `'.'`).
///
/// # Arguments
///
/// - `f`: Target formatter sink.
/// - `val`: Finite floating-point value (`f32` values are passed widened to `f64`).
/// - `is_f32`: When `true`, formats using `f32` shortest-round-trip precision (`val as f32`).
///
/// # Errors
///
/// Propagates any `fmt::Error` returned by the underlying `fmt::Formatter`.
///
/// # Normative References
///
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn write_xpath_canonical_float(f: &mut fmt::Formatter<'_>, val: f64, is_f32: bool) -> fmt::Result {
    // Preserve negative zero as `"-0"` per XPath 2.0 casting to `xs:string`.
    if val == 0.0 {
        return if val.is_sign_negative() {
            f.write_str("-0")
        } else {
            f.write_str("0")
        };
    }
    let abs = val.abs();
    // XPath 2.0 F&O §17.1.2 uses decimal notation for `1e-6 <= |val| < 1e6` in the value's own width.
    let in_decimal_range = if is_f32 {
        (1e-6_f32..1e6_f32).contains(&(abs as f32))
    } else {
        (1e-6_f64..1e6_f64).contains(&abs)
    };
    if in_decimal_range {
        if is_f32 {
            return write!(f, "{}", val as f32);
        }
        return write!(f, "{}", val);
    }
    // Format into a stack buffer with Rust's uppercase scientific notation (zero heap alloc).
    let mut stack = StackFmtBuf::new();
    if is_f32 {
        fmt::Write::write_fmt(&mut stack, format_args!("{:E}", val as f32))?;
    } else {
        fmt::Write::write_fmt(&mut stack, format_args!("{:E}", val))?;
    }
    let raw = stack.as_str();
    // Ensure canonical XPath mantissa form contains a decimal point (e.g. `"1.0E6"`, not `"1E6"`).
    if let Some((mant, exp)) = raw.split_once('E') {
        if !mant.contains('.') {
            write!(f, "{}.0E{}", mant, exp)
        } else {
            f.write_str(raw)
        }
    } else {
        f.write_str(raw)
    }
}

/// Typed runtime representation of a DFDL scalar infoset value.
///
/// Every simple element in the DFDL infoset, schema variable, and XPath 2.0 expression result
/// holds a `DfdlValue`. Note that `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` are
/// all represented by `Decimal(String)` at runtime (erasing the derived `[dataType]` distinction
/// unless retained by an enclosing schema component per GFD-R-P.240 §4.2).
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
#[derive(Debug, Clone, PartialEq)]
pub enum DfdlValue {
    /// UTF-8 character string (`xs:string`).
    String(String),
    /// 32-bit signed integer (`xs:int`).
    Int(i32),
    /// 64-bit signed integer (`xs:long`).
    Long(i64),
    /// 16-bit signed integer (`xs:short`).
    Short(i16),
    /// 8-bit signed integer (`xs:byte`).
    Byte(i8),
    /// 64-bit unsigned integer (`xs:unsignedLong`).
    UnsignedLong(u64),
    /// 32-bit unsigned integer (`xs:unsignedInt`).
    UnsignedInt(u32),
    /// 16-bit unsigned integer (`xs:unsignedShort`).
    UnsignedShort(u16),
    /// 8-bit unsigned integer (`xs:unsignedByte`).
    UnsignedByte(u8),
    /// Logical boolean (`xs:boolean`).
    Boolean(bool),
    /// 32-bit IEEE-754 single-precision float (`xs:float`).
    Float(f32),
    /// 64-bit IEEE-754 double-precision float (`xs:double`).
    Double(f64),
    /// Raw binary octet buffer (`xs:hexBinary`), displayed as uppercase hex pairs.
    HexBinary(Vec<u8>),
    /// Calendar date-time (`xs:dateTime`), stored compactly in binary form when canonical.
    DateTime(CalendarDateTime),
    /// Calendar date (`xs:date`), stored compactly in binary form when canonical.
    Date(CalendarDate),
    /// Calendar time (`xs:time`), stored compactly in binary form when canonical.
    Time(CalendarTime),
    /// Arbitrary-precision decimal/integer lexical string (`xs:decimal`, `xs:integer`, `xs:nonNegativeInteger`).
    Decimal(String),
}

const _: () = assert!(core::mem::size_of::<DfdlValue>() <= 32);

impl DfdlValue {
    /// Compares two `DfdlValue` instances for bit-exact equality, equating IEEE 754 `NaN`
    /// values with the same payload/sign bit pattern and distinguishing `-0.0` from `+0.0`.
    ///
    /// Used by unparser suspension fixed-point convergence checks so live `NaN` variables or
    /// `outputValueCalc` values terminate cleanly instead of replaying forever (`AUD-F14`).
    #[must_use]
    pub fn bitwise_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Double(a), Self::Double(b)) => a.to_bits() == b.to_bits(),
            _ => self == other,
        }
    }
    /// Returns the corresponding `DfdlSimpleType` for this scalar value.
    ///
    /// Note that `DfdlValue::Decimal(_)` always maps to `DfdlSimpleType::Decimal`, even when
    /// it was originally produced by coercing to `Integer` or `NonNegativeInteger`.
    ///
    /// # Returns
    ///
    /// The primitive `DfdlSimpleType` variant matching this value's storage variant.
    #[must_use]
    pub const fn simple_type(&self) -> DfdlSimpleType {
        match self {
            Self::String(_) => DfdlSimpleType::String,
            Self::Int(_) => DfdlSimpleType::Int,
            Self::Long(_) => DfdlSimpleType::Long,
            Self::Short(_) => DfdlSimpleType::Short,
            Self::Byte(_) => DfdlSimpleType::Byte,
            Self::UnsignedLong(_) => DfdlSimpleType::UnsignedLong,
            Self::UnsignedInt(_) => DfdlSimpleType::UnsignedInt,
            Self::UnsignedShort(_) => DfdlSimpleType::UnsignedShort,
            Self::UnsignedByte(_) => DfdlSimpleType::UnsignedByte,
            Self::Boolean(_) => DfdlSimpleType::Boolean,
            Self::Float(_) => DfdlSimpleType::Float,
            Self::Double(_) => DfdlSimpleType::Double,
            Self::HexBinary(_) => DfdlSimpleType::HexBinary,
            Self::DateTime(_) => DfdlSimpleType::DateTime,
            Self::Date(_) => DfdlSimpleType::Date,
            Self::Time(_) => DfdlSimpleType::Time,
            Self::Decimal(_) => DfdlSimpleType::Decimal,
        }
    }

    /// Returns the unprefixed DFDL / XML Schema primitive type name of this scalar value.
    ///
    /// Equivalent to `self.simple_type().name()`.
    ///
    /// # Returns
    ///
    /// A static string such as `"string"`, `"int"`, or `"decimal"`.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        self.simple_type().name()
    }

    /// Converts an integer, decimal string, or numeric string scalar to `i128` if possible.
    ///
    /// Fixed-width signed and unsigned integers widen losslessly; `Decimal` and `String`
    /// variants are trimmed and parsed as base-10 `i128`. Floats, booleans, `HexBinary`, and
    /// calendar types return `None`.
    ///
    /// # Returns
    ///
    /// `Some(i128)` on exact integer conversion, or `None` if non-integral or out of `i128` range.
    #[inline]
    #[must_use]
    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Self::Int(v) => Some(i128::from(*v)),
            Self::Long(v) => Some(i128::from(*v)),
            Self::Short(v) => Some(i128::from(*v)),
            Self::Byte(v) => Some(i128::from(*v)),
            Self::UnsignedLong(v) => Some(i128::from(*v)),
            Self::UnsignedInt(v) => Some(i128::from(*v)),
            Self::UnsignedShort(v) => Some(i128::from(*v)),
            Self::UnsignedByte(v) => Some(i128::from(*v)),
            Self::Decimal(s) => {
                let t = s.trim();
                t.parse::<i128>().ok().or_else(|| {
                    DfdlSimpleType::decimal_to_integral_lexical(t)?
                        .parse::<i128>()
                        .ok()
                })
            }
            Self::String(s) => s.trim().parse::<i128>().ok(),
            _ => None,
        }
    }

    /// Returns the Effective Boolean Value (EBV) of this scalar per XPath 2.0 §2.4.3.
    ///
    /// - `Boolean(b)` -> `b`
    /// - Fixed-width integers -> `n != 0`
    /// - `Float`/`Double` -> `v != 0.0 && !v.is_nan()`
    /// - `Decimal` -> `true` if any ASCII digit is non-zero (`'1'..='9'`)
    /// - `String` -> `!s.is_empty()`
    /// - `HexBinary` and calendar types -> `false`
    ///
    /// # Returns
    ///
    /// The boolean truth value used by XPath conditional expressions, predicates, and `fn:boolean`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[inline]
    #[must_use]
    pub fn effective_boolean_value(&self) -> bool {
        self.try_effective_boolean_value().unwrap_or(false)
    }

    /// Computes the XPath 2.0 Effective Boolean Value (EBV), returning a type error
    /// (`FORG0006`) for types without a defined EBV (`xs:hexBinary`, `xs:date`, `xs:time`, `xs:dateTime`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ExpressionError` when `self` has no defined XPath 2.0 EBV.
    #[inline]
    pub fn try_effective_boolean_value(&self) -> dfdl_types::error::DFDLResult<bool> {
        match self {
            Self::Boolean(b) => Ok(*b),
            Self::Int(n) => Ok(*n != 0),
            Self::Long(n) => Ok(*n != 0),
            Self::Short(n) => Ok(*n != 0),
            Self::Byte(n) => Ok(*n != 0),
            Self::UnsignedLong(n) => Ok(*n != 0),
            Self::UnsignedInt(n) => Ok(*n != 0),
            Self::UnsignedShort(n) => Ok(*n != 0),
            Self::UnsignedByte(n) => Ok(*n != 0),
            Self::Float(f) => Ok(*f != 0.0 && !f.is_nan()),
            Self::Double(d) => Ok(*d != 0.0 && !d.is_nan()),
            Self::Decimal(s) => Ok(s.trim().chars().any(|c| c != '0' && c.is_ascii_digit())),
            Self::String(s) => Ok(!s.is_empty()),
            Self::HexBinary(_) | Self::Date(_) | Self::Time(_) | Self::DateTime(_) => {
                Err(dfdl_types::error::DFDLError::new_static(
                    dfdl_types::error::DFDLErrorKind::ExpressionError,
                    "FORG0006: Effective boolean value is not defined for this type",
                ))
            }
        }
    }

    /// Returns `true` if the scalar value represents a strictly negative number (`< 0`).
    ///
    /// Zero values (including `-0.0` and `"-0.0"`) and `NaN` return `false`. For `Decimal` and
    /// `String`, trims whitespace and checks for a leading `'-'` accompanied by at least one
    /// non-zero ASCII digit (`'1'..='9'`). Unsigned, boolean, hex, and calendar types return `false`.
    ///
    /// # Returns
    ///
    /// `true` iff the value is strictly less than zero.
    #[must_use]
    pub fn is_negative(&self) -> bool {
        match self {
            Self::Int(v) => *v < 0,
            Self::Long(v) => *v < 0,
            Self::Short(v) => *v < 0,
            Self::Byte(v) => *v < 0,
            Self::Float(v) => *v < 0.0,
            Self::Double(v) => *v < 0.0,
            Self::Decimal(s) | Self::String(s) => {
                let t = s.trim();
                if !is_valid_decimal_lexical(t, true) {
                    return false;
                }
                let mantissa = t.split_once(['e', 'E']).map_or(t, |(m, _)| m);
                mantissa.starts_with('-') && mantissa.bytes().any(|b| matches!(b, b'1'..=b'9'))
            }
            _ => false,
        }
    }
}

/// Formats a `DfdlValue` into its canonical DFDL infoset / XPath 2.0 lexical representation.
///
/// - `Float`/`Double`: emits `"NaN"`, `"INF"`, `"-INF"`, or delegates finite values to
///   `write_xpath_canonical_float` per XPath 2.0 F&O §17.1.2.
/// - `HexBinary`: emits contiguous uppercase two-digit hexadecimal octets (`{:02X}`).
/// - All other types: emit their standard decimal, boolean (`"true"`/`"false"`), or stored string form.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
impl fmt::Display for DfdlValue {
    /// Writes the canonical lexical representation of this scalar value to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(s) => write!(f, "{}", s),
            Self::Int(v) => write!(f, "{}", v),
            Self::Long(v) => write!(f, "{}", v),
            Self::Short(v) => write!(f, "{}", v),
            Self::Byte(v) => write!(f, "{}", v),
            Self::UnsignedLong(v) => write!(f, "{}", v),
            Self::UnsignedInt(v) => write!(f, "{}", v),
            Self::UnsignedShort(v) => write!(f, "{}", v),
            Self::UnsignedByte(v) => write!(f, "{}", v),
            Self::Boolean(b) => write!(f, "{}", b),
            // XSD/XPath special IEEE-754 non-finite spellings (`NaN`, `INF`, `-INF`).
            Self::Float(v) => {
                if v.is_nan() {
                    write!(f, "NaN")
                } else if *v == f32::INFINITY {
                    write!(f, "INF")
                } else if *v == f32::NEG_INFINITY {
                    write!(f, "-INF")
                } else {
                    write_xpath_canonical_float(f, f64::from(*v), true)
                }
            }
            Self::Double(v) => {
                if v.is_nan() {
                    write!(f, "NaN")
                } else if *v == f64::INFINITY {
                    write!(f, "INF")
                } else if *v == f64::NEG_INFINITY {
                    write!(f, "-INF")
                } else {
                    write_xpath_canonical_float(f, *v, false)
                }
            }
            // Encode each raw byte as uppercase 2-digit hex without separators.
            Self::HexBinary(b) => {
                for byte in b {
                    write!(f, "{:02X}", byte)?;
                }
                Ok(())
            }
            Self::DateTime(dt) => write!(f, "{}", dt),
            Self::Date(d) => write!(f, "{}", d),
            Self::Time(t) => write!(f, "{}", t),
            Self::Decimal(d) => write!(f, "{}", d),
        }
    }
}

/// Determines whether a binary integer or decimal element uses signed representation.
///
/// Per DFDL 1.0 §13.7, `dfdl:decimalSigned` governs `xs:decimal` elements, whereas explicit
/// XSD signed integer types (`Byte`, `Short`, `Int`, `Long`, `Integer`) are unconditionally
/// signed and unsigned types (`UnsignedByte`, `UnsignedShort`, `UnsignedInt`, `UnsignedLong`,
/// `NonNegativeInteger`) are unconditionally unsigned.
///
/// # Arguments
///
/// - `simple_type`: Schema primitive simple type of the binary element.
/// - `decimal_signed`: Value of `dfdl:decimalSigned` (`true` = signed, `false` = unsigned).
///
/// # Returns
///
/// `true` if two's-complement/sign-bit decoding and encoding should treat the value as signed.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
#[inline]
#[must_use]
pub const fn effective_binary_signed(
    simple_type: crate::DfdlSimpleType,
    decimal_signed: bool,
) -> bool {
    match simple_type {
        // Only `xs:decimal` consults `dfdl:decimalSigned`.
        crate::DfdlSimpleType::Decimal => decimal_signed,
        // Signed integer types ignore `dfdl:decimalSigned` and are always signed.
        crate::DfdlSimpleType::Byte
        | crate::DfdlSimpleType::Short
        | crate::DfdlSimpleType::Int
        | crate::DfdlSimpleType::Long
        | crate::DfdlSimpleType::Integer => true,
        // Unsigned integer types ignore `dfdl:decimalSigned` and are always unsigned.
        crate::DfdlSimpleType::UnsignedByte
        | crate::DfdlSimpleType::UnsignedShort
        | crate::DfdlSimpleType::UnsignedInt
        | crate::DfdlSimpleType::UnsignedLong
        | crate::DfdlSimpleType::NonNegativeInteger => false,
        // Fallback preserves caller flag for non-binary-number types.
        _ => decimal_signed,
    }
}

/// Returns the effective `dfdl:binaryDecimalVirtualPoint` scale exponent for a simple type.
///
/// Per DFDL 1.0 §13.7, `binaryDecimalVirtualPoint` applies exclusively to `xs:decimal`; all
/// integer and non-decimal types ignore the property and effectively have a virtual point of `0`.
///
/// # Arguments
///
/// - `simple_type`: Schema primitive simple type of the binary element.
/// - `binary_decimal_virtual_point`: Signed base-10 exponent from `dfdl:binaryDecimalVirtualPoint`
///   (positive shifts the decimal point left; negative scales up by `10^|n|`).
///
/// # Returns
///
/// `binary_decimal_virtual_point` when `simple_type` is `DfdlSimpleType::Decimal`, else `0`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
#[inline]
#[must_use]
pub const fn effective_virtual_point(
    simple_type: crate::DfdlSimpleType,
    binary_decimal_virtual_point: i32,
) -> i32 {
    if matches!(simple_type, crate::DfdlSimpleType::Decimal) {
        binary_decimal_virtual_point
    } else {
        0
    }
}

/// Returns `true` for integer and `xs:decimal` types governed by `dfdl:binaryNumberRep`.
///
/// Excludes IEEE floating-point types (`Float`, `Double`, governed by `dfdl:binaryFloatRep`)
/// and non-numeric types (`String`, `Boolean`, `HexBinary`, calendar types).
///
/// # Arguments
///
/// - `simple_type`: Schema primitive simple type to classify.
///
/// # Returns
///
/// `true` if `simple_type` is a binary integer (`Byte`..`Long`, `Integer`, `UnsignedByte`..`UnsignedLong`,
/// `NonNegativeInteger`) or `Decimal`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
#[inline]
#[must_use]
pub const fn is_binary_number_type(simple_type: crate::DfdlSimpleType) -> bool {
    matches!(
        simple_type,
        crate::DfdlSimpleType::Byte
            | crate::DfdlSimpleType::Short
            | crate::DfdlSimpleType::Int
            | crate::DfdlSimpleType::Long
            | crate::DfdlSimpleType::Integer
            | crate::DfdlSimpleType::UnsignedByte
            | crate::DfdlSimpleType::UnsignedShort
            | crate::DfdlSimpleType::UnsignedInt
            | crate::DfdlSimpleType::UnsignedLong
            | crate::DfdlSimpleType::NonNegativeInteger
            | crate::DfdlSimpleType::Decimal
    )
}

/// External unit test suite verifying `DfdlSimpleType`, `DfdlValue`, coercion, EBV, and Display.
#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;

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
pub fn is_valid_decimal_lexical(s: &str, allow_exponent: bool) -> bool {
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
