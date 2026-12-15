//! DFDL primitive simple types and scalar values.
//!
//! Aligned with DFDL 1.0 §5.1 simple types specification.
//!
//! Normative reference: [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050), [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057), [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Primitive simple types defined by DFDL 1.0 §5.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DfdlSimpleType {
    /// String scalar type (`xs:string`).
    String,
    /// 32-bit signed integer (`xs:int`).
    Int,
    /// 64-bit signed integer (`xs:long`).
    Long,
    /// 16-bit signed integer (`xs:short`).
    Short,
    /// 8-bit signed integer (`xs:byte`).
    Byte,
    /// 64-bit unsigned integer (`xs:unsignedLong`).
    UnsignedLong,
    /// 32-bit unsigned integer (`xs:unsignedInt`).
    UnsignedInt,
    /// 16-bit unsigned integer (`xs:unsignedShort`).
    UnsignedShort,
    /// 8-bit unsigned integer (`xs:unsignedByte`).
    UnsignedByte,
    /// Boolean type (`xs:boolean`).
    Boolean,
    /// Single-precision 32-bit IEEE float (`xs:float`).
    Float,
    /// Double-precision 64-bit IEEE float (`xs:double`).
    Double,
    /// Raw binary hex-encoded data (`xs:hexBinary`).
    HexBinary,
    /// Calendar date and time (`xs:dateTime`).
    DateTime,
    /// Calendar date (`xs:date`).
    Date,
    /// Calendar time (`xs:time`).
    Time,
    /// Arbitrary precision decimal (`xs:decimal`).
    Decimal,
    /// Arbitrary precision integer (`xs:integer`).
    Integer,
    /// Non-negative arbitrary precision integer (`xs:nonNegativeInteger`).
    NonNegativeInteger,
}

impl DfdlSimpleType {
    /// Returns the XSD lexical type name (e.g. `"xs:string"`, `"xs:int"`).
    #[must_use]
    pub const fn xsd_name(&self) -> &'static str {
        match self {
            Self::String => "xs:string",
            Self::Int => "xs:int",
            Self::Long => "xs:long",
            Self::Short => "xs:short",
            Self::Byte => "xs:byte",
            Self::UnsignedLong => "xs:unsignedLong",
            Self::UnsignedInt => "xs:unsignedInt",
            Self::UnsignedShort => "xs:unsignedShort",
            Self::UnsignedByte => "xs:unsignedByte",
            Self::Boolean => "xs:boolean",
            Self::Float => "xs:float",
            Self::Double => "xs:double",
            Self::HexBinary => "xs:hexBinary",
            Self::DateTime => "xs:dateTime",
            Self::Date => "xs:date",
            Self::Time => "xs:time",
            Self::Decimal => "xs:decimal",
            Self::Integer => "xs:integer",
            Self::NonNegativeInteger => "xs:nonNegativeInteger",
        }
    }

    /// Returns the capitalized Daffodil diagnostic type name (e.g. `"String"`, `"HexBinary"`).
    #[must_use]
    pub const fn display_name(&self) -> &'static str {
        match self {
            Self::String => "String",
            Self::Int => "Int",
            Self::Long => "Long",
            Self::Short => "Short",
            Self::Byte => "Byte",
            Self::UnsignedLong => "UnsignedLong",
            Self::UnsignedInt => "UnsignedInt",
            Self::UnsignedShort => "UnsignedShort",
            Self::UnsignedByte => "UnsignedByte",
            Self::Boolean => "Boolean",
            Self::Float => "Float",
            Self::Double => "Double",
            Self::HexBinary => "HexBinary",
            Self::DateTime => "DateTime",
            Self::Date => "Date",
            Self::Time => "Time",
            Self::Decimal => "Decimal",
            Self::Integer => "Integer",
            Self::NonNegativeInteger => "NonNegativeInteger",
        }
    }

    /// Returns `true` if this primitive type is numeric according to DFDL 1.0 §5.1.
    #[must_use]
    pub const fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::Int
                | Self::Long
                | Self::Short
                | Self::Byte
                | Self::UnsignedLong
                | Self::UnsignedInt
                | Self::UnsignedShort
                | Self::UnsignedByte
                | Self::Float
                | Self::Double
                | Self::Decimal
                | Self::Integer
                | Self::NonNegativeInteger
        )
    }

    /// Returns the default zero/empty primitive value for this simple type.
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
            Self::DateTime => DfdlValue::DateTime(alloc::string::String::from("1970-01-01T00:00:00")),
            Self::Date => DfdlValue::Date(alloc::string::String::from("1970-01-01")),
            Self::Time => DfdlValue::Time(alloc::string::String::from("00:00:00")),
        }
    }

    /// Coerces a `Float`/`Double` scalar directly into a numeric [`DfdlSimpleType`],
    /// truncating toward zero for integer targets and avoiding scientific notation for `xs:decimal`.
    fn coerce_float_value(&self, v: f64) -> Option<DfdlValue> {
        match self {
            Self::Float => Some(DfdlValue::Float(v as f32)),
            Self::Double => Some(DfdlValue::Double(v)),
            Self::Decimal => {
                if !v.is_finite() {
                    return None;
                }
                if v == 0.0 {
                    return Some(DfdlValue::Decimal(alloc::string::String::from("0")));
                }
                let s = alloc::format!("{}", v);
                is_valid_decimal_lexical(&s, false).then_some(DfdlValue::Decimal(s))
            }
            Self::Integer | Self::NonNegativeInteger => {
                if !v.is_finite() {
                    return None;
                }
                let t = trunc_f64_no_std(v);
                if *self == Self::NonNegativeInteger && t < 0.0 {
                    return None;
                }
                let s = if (-4_503_599_627_370_496.0..4_503_599_627_370_496.0).contains(&t) {
                    alloc::format!("{}", t as i64)
                } else {
                    alloc::format!("{:.0}", t)
                };
                Some(DfdlValue::Decimal(s))
            }
            _ => coerce_float_to_int(v, *self),
        }
    }

    /// Coerces a logical value representation into this target simple type per XML Schema rules.
    #[must_use]
    pub fn coerce_value(&self, val: &DfdlValue) -> Option<DfdlValue> {
        match (self, val) {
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
            (Self::DateTime, DfdlValue::DateTime(_)) => Some(val.clone()),
            (Self::Date, DfdlValue::Date(_)) => Some(val.clone()),
            (Self::Time, DfdlValue::Time(_)) => Some(val.clone()),
            (Self::Decimal, DfdlValue::Decimal(_)) => Some(val.clone()),
            (Self::Integer, DfdlValue::Decimal(s)) => {
                let t = s.trim();
                is_valid_integer_lexical(t).then(|| DfdlValue::Decimal(alloc::string::String::from(t)))
            }
            (Self::NonNegativeInteger, DfdlValue::Decimal(s)) => {
                let t = s.trim();
                is_valid_non_neg_integer_lexical(t)
                    .then(|| DfdlValue::Decimal(alloc::string::String::from(t.strip_prefix('+').unwrap_or(t))))
            }
            (target, DfdlValue::Float(f)) if target.is_numeric() => {
                target.coerce_float_value(f64::from(*f))
            }
            (target, DfdlValue::Double(d)) if target.is_numeric() => target.coerce_float_value(*d),
            _ => {
                let s = alloc::string::ToString::to_string(val);
                let trimmed = s.trim();
                match self {
                    Self::Int => trimmed.parse::<i32>().ok().map(DfdlValue::Int),
                    Self::Long => trimmed.parse::<i64>().ok().map(DfdlValue::Long),
                    Self::Short => trimmed.parse::<i16>().ok().map(DfdlValue::Short),
                    Self::Byte => trimmed.parse::<i8>().ok().map(DfdlValue::Byte),
                    Self::UnsignedLong => trimmed.parse::<u64>().ok().map(DfdlValue::UnsignedLong),
                    Self::UnsignedInt => trimmed.parse::<u32>().ok().map(DfdlValue::UnsignedInt),
                    Self::UnsignedShort => trimmed.parse::<u16>().ok().map(DfdlValue::UnsignedShort),
                    Self::UnsignedByte => trimmed.parse::<u8>().ok().map(DfdlValue::UnsignedByte),
                    Self::Boolean => match trimmed {
                        "true" | "1" => Some(DfdlValue::Boolean(true)),
                        "false" | "0" => Some(DfdlValue::Boolean(false)),
                        _ => None,
                    },
                    Self::Float => is_valid_xsd_float_lexical(trimmed)
                        .then(|| trimmed.parse::<f32>().ok())
                        .flatten()
                        .map(DfdlValue::Float),
                    Self::Double => is_valid_xsd_float_lexical(trimmed)
                        .then(|| trimmed.parse::<f64>().ok())
                        .flatten()
                        .map(DfdlValue::Double),
                    Self::String => Some(DfdlValue::String(s)),
                    Self::HexBinary => decode_hex_str(trimmed).map(DfdlValue::HexBinary),
                    Self::DateTime => is_valid_xsd_datetime(trimmed)
                        .then(|| DfdlValue::DateTime(alloc::string::String::from(trimmed))),
                    Self::Date => is_valid_xsd_date(trimmed)
                        .then(|| DfdlValue::Date(alloc::string::String::from(trimmed))),
                    Self::Time => is_valid_xsd_time(trimmed)
                        .then(|| DfdlValue::Time(alloc::string::String::from(trimmed))),
                    Self::Decimal => is_valid_decimal_lexical(trimmed, false)
                        .then(|| DfdlValue::Decimal(alloc::string::String::from(trimmed))),
                    Self::Integer => is_valid_integer_lexical(trimmed)
                        .then(|| DfdlValue::Decimal(alloc::string::String::from(trimmed))),
                    Self::NonNegativeInteger => is_valid_non_neg_integer_lexical(trimmed)
                        .then(|| DfdlValue::Decimal(alloc::string::String::from(if trimmed.starts_with('-') { "0" } else { trimmed.strip_prefix('+').unwrap_or(trimmed) }))),
                }
            }
        }
    }

    /// Returns the standard DFDL / XML Schema type name for this primitive simple type.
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

/// Checks whether `s` is a valid W3C XML Schema integer lexical form (`[+-]?[0-9]+`).
fn is_valid_integer_lexical(s: &str) -> bool {
    let body = s.strip_prefix('+').or_else(|| s.strip_prefix('-')).unwrap_or(s);
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}

/// Checks whether `s` is a valid W3C XML Schema nonNegativeInteger lexical form.
fn is_valid_non_neg_integer_lexical(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix('-') {
        !rest.is_empty() && rest.chars().all(|c| c == '0')
    } else {
        let body = s.strip_prefix('+').unwrap_or(s);
        !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
    }
}

/// Decodes an even-length ASCII hexadecimal string into raw bytes, rejecting odd or non-hex inputs.
fn decode_hex_str(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for &[hi_b, lo_b] in s.as_bytes().as_chunks::<2>().0 {
        let hi = char::from(hi_b).to_digit(16)? as u8;
        let lo = char::from(lo_b).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

use crate::kernel::shared::coercion::is_valid_decimal_lexical;

pub(crate) use crate::kernel::shared::iso_calendar::{
    is_valid_xsd_date, is_valid_xsd_datetime, is_valid_xsd_time, split_xsd_tz_suffix,
};

/// Truncates a finite IEEE-754 `f64` toward zero in `#![no_std]`.
#[inline]
pub(crate) fn trunc_f64_no_std(v: f64) -> f64 {
    if (-4_503_599_627_370_496.0..4_503_599_627_370_496.0).contains(&v) {
        (v as i64) as f64
    } else {
        v
    }
}

/// Converts a finite `f64` value (truncated toward zero) into a fixed-width integer [`DfdlValue`],
/// returning `None` when non-finite or outside the target XSD integer range.
pub(crate) fn coerce_float_to_int(v: f64, st: DfdlSimpleType) -> Option<DfdlValue> {
    if !v.is_finite() {
        return None;
    }
    let t = trunc_f64_no_std(v);
    match st {
        DfdlSimpleType::Int => (-2_147_483_648.0..=2_147_483_647.0)
            .contains(&t)
            .then_some(DfdlValue::Int(t as i32)),
        DfdlSimpleType::Long => (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0)
            .contains(&t)
            .then_some(DfdlValue::Long(t as i64)),
        DfdlSimpleType::Short => (-32_768.0..=32_767.0)
            .contains(&t)
            .then_some(DfdlValue::Short(t as i16)),
        DfdlSimpleType::Byte => (-128.0..=127.0)
            .contains(&t)
            .then_some(DfdlValue::Byte(t as i8)),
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

/// Validates W3C XSD 1.0 `xs:float`/`xs:double` lexical special/numeric syntax:
/// only `"INF"`, `"-INF"`, `"NaN"` are permitted as non-numeric literals (not `"inf"`, `"nan"`, or `"+INF"`).
pub(crate) fn is_valid_xsd_float_lexical(s: &str) -> bool {
    if matches!(s, "INF" | "-INF" | "NaN") {
        return true;
    }
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
}

/// Formats finite XSD `float`/`double` values in decimal for `[1e-6, 1e6)` (or zero)
/// and canonical XPath 2.0 `F&O §17.1.2` scientific notation outside that range.
fn write_xpath_canonical_float(f: &mut fmt::Formatter<'_>, val: f64, is_f32: bool) -> fmt::Result {
    if val == 0.0 {
        return if val.is_sign_negative() {
            f.write_str("-0")
        } else {
            f.write_str("0")
        };
    }
    let abs = val.abs();
    let in_decimal_range = (1e-6_f64..1e6_f64).contains(&abs);
    if in_decimal_range {
        if is_f32 {
            return write!(f, "{}", val as f32);
        }
        return write!(f, "{}", val);
    }
    let raw = if is_f32 {
        alloc::format!("{:E}", val as f32)
    } else {
        alloc::format!("{:E}", val)
    };
    if let Some((mant, exp)) = raw.split_once('E') {
        if !mant.contains('.') {
            write!(f, "{}.0E{}", mant, exp)
        } else {
            f.write_str(&raw)
        }
    } else {
        f.write_str(&raw)
    }
}

/// Typed DFDL scalar value representation.
#[derive(Debug, Clone, PartialEq)]
pub enum DfdlValue {
    /// Text string value.
    String(String),
    /// 32-bit signed integer.
    Int(i32),
    /// 64-bit signed integer.
    Long(i64),
    /// 16-bit signed integer.
    Short(i16),
    /// 8-bit signed integer.
    Byte(i8),
    /// 64-bit unsigned integer.
    UnsignedLong(u64),
    /// 32-bit unsigned integer.
    UnsignedInt(u32),
    /// 16-bit unsigned integer.
    UnsignedShort(u16),
    /// 8-bit unsigned integer.
    UnsignedByte(u8),
    /// Boolean value.
    Boolean(bool),
    /// 32-bit IEEE float.
    Float(f32),
    /// 64-bit IEEE double.
    Double(f64),
    /// Raw hex/binary bytes.
    HexBinary(Vec<u8>),
    /// Calendar date and time ISO string.
    DateTime(String),
    /// Calendar date ISO string.
    Date(String),
    /// Calendar time ISO string.
    Time(String),
    /// Decimal representation string.
    Decimal(String),
}

impl DfdlValue {
    /// Returns the corresponding primitive type for this scalar value.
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

    /// Returns the standard DFDL / XML Schema primitive type name of this scalar value.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        self.simple_type().name()
    }

    /// Converts numeric or string scalar value to `i128` if possible.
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
            Self::Decimal(s) | Self::String(s) => s.trim().parse::<i128>().ok(),
            _ => None,
        }
    }

    /// Returns the Effective Boolean Value (EBV) per XPath 2.0 §2.4.3.
    #[inline]
    #[must_use]
    pub fn effective_boolean_value(&self) -> bool {
        match self {
            Self::Boolean(b) => *b,
            Self::Int(n) => *n != 0,
            Self::Long(n) => *n != 0,
            Self::Short(n) => *n != 0,
            Self::Byte(n) => *n != 0,
            Self::UnsignedLong(n) => *n != 0,
            Self::UnsignedInt(n) => *n != 0,
            Self::UnsignedShort(n) => *n != 0,
            Self::UnsignedByte(n) => *n != 0,
            Self::Float(f) => *f != 0.0 && !f.is_nan(),
            Self::Double(d) => *d != 0.0 && !d.is_nan(),
            Self::Decimal(s) => s.trim().chars().any(|c| c != '0' && c.is_ascii_digit()),
            Self::String(s) => !s.is_empty(),
            _ => false,
        }
    }

    /// Returns true if the scalar value is negative.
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
                t.starts_with('-') && t.bytes().any(|b| matches!(b, b'1'..=b'9'))
            }
            _ => false,
        }
    }
}

impl fmt::Display for DfdlValue {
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


/// Returns whether a binary integer/decimal type is effectively signed (DFDL §13.7:
/// `dfdl:decimalSigned` applies only to `xs:decimal`; explicit signed/unsigned integer types
/// follow their XSD schema signedness).
#[inline]
#[must_use]
pub(crate) const fn effective_binary_signed(
    simple_type: crate::infoset::DfdlSimpleType,
    decimal_signed: bool,
) -> bool {
    match simple_type {
        crate::infoset::DfdlSimpleType::Decimal => decimal_signed,
        crate::infoset::DfdlSimpleType::Byte
        | crate::infoset::DfdlSimpleType::Short
        | crate::infoset::DfdlSimpleType::Int
        | crate::infoset::DfdlSimpleType::Long
        | crate::infoset::DfdlSimpleType::Integer => true,
        crate::infoset::DfdlSimpleType::UnsignedByte
        | crate::infoset::DfdlSimpleType::UnsignedShort
        | crate::infoset::DfdlSimpleType::UnsignedInt
        | crate::infoset::DfdlSimpleType::UnsignedLong
        | crate::infoset::DfdlSimpleType::NonNegativeInteger => false,
        _ => decimal_signed,
    }
}

/// Returns the effective `binaryDecimalVirtualPoint` (DFDL §13.7: applies only to `xs:decimal`).
#[inline]
#[must_use]
pub(crate) const fn effective_virtual_point(
    simple_type: crate::infoset::DfdlSimpleType,
    binary_decimal_virtual_point: i32,
) -> i32 {
    if matches!(simple_type, crate::infoset::DfdlSimpleType::Decimal) {
        binary_decimal_virtual_point
    } else {
        0
    }
}

/// Returns `true` for integer and `xs:decimal` types governed by `dfdl:binaryNumberRep` (§13.7).
#[inline]
#[must_use]
pub(crate) const fn is_binary_number_type(simple_type: crate::infoset::DfdlSimpleType) -> bool {
    matches!(
        simple_type,
        crate::infoset::DfdlSimpleType::Byte
            | crate::infoset::DfdlSimpleType::Short
            | crate::infoset::DfdlSimpleType::Int
            | crate::infoset::DfdlSimpleType::Long
            | crate::infoset::DfdlSimpleType::Integer
            | crate::infoset::DfdlSimpleType::UnsignedByte
            | crate::infoset::DfdlSimpleType::UnsignedShort
            | crate::infoset::DfdlSimpleType::UnsignedInt
            | crate::infoset::DfdlSimpleType::UnsignedLong
            | crate::infoset::DfdlSimpleType::NonNegativeInteger
            | crate::infoset::DfdlSimpleType::Decimal
    )
}


#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;
