//! Zoned decimal text-number parsing.
//!
//! Translates character-decoded zoned decimal payloads (`dfdl:textNumberRep="zoned"`)
//! into strongly typed `DfdlValue` infoset values for numeric simple types.
//!
//! # Architecture Role
//!
//! Invoked by `decode_text_scalar_value_with_plan` in `parse_scalar` when a
//! `PhysicalCodecPlan::TextNumber` element specifies `TextNumberRep::Zoned` and
//! text framing/padding removal has already produced the trimmed text slice
//! `val_str`. Low-level overpunch byte decoding, sign extraction, and `V`/`P`
//! virtual-decimal scaling are delegated to
//! `crate::numbers::parse_zoned_number_with_compiled`; this module
//! enforces type-level schema constraints, normalizes leading zeros and negative
//! zero, and narrows or validates values against the target XSD integer or
//! decimal type.
//!
//! # Key Invariants
//!
//! - Floating-point types (`xs:float`, `xs:double`) and non-numeric types are
//!   rejected with `DFDLErrorKind::SchemaDefinition`.
//! - Character encoding compatibility (`eff_enc` paired with `textZonedSignStyle`)
//!   is validated upfront via `validate_zoned_encoding`.
//! - Integer types require any fractional digits produced by virtual decimal
//!   scaling to be all `'0'`; non-zero fractional tails fail with a parse error.
//! - Negative zero (`"-0"`, `"-0.00"`) is canonicalized by stripping the `'-'`
//!   sign when all integer and fractional digits are zero.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties for Number Representations)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Zoned Text Numbers)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`decimalSigned` effective signedness)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in numeric datatypes)

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_sir::semantic::TextFormatPlan;
use dfdl_sir::types::TextNumberCheckPolicy;

/// Parses a trimmed zoned-decimal text payload into a typed `DfdlValue`.
///
/// Validates schema-level restrictions for `dfdl:textNumberRep="zoned"`, delegates
/// overpunch and virtual-decimal decoding to `parse_zoned_number_with_compiled`,
/// canonicalizes decimal representations, and converts integer targets into their
/// bounded Rust integer variants or arbitrary-precision decimal strings.
///
/// # Arguments
///
/// - `simple_type`: Target XSD `DfdlSimpleType` of the element, governing
///   effective signedness, whether fractional digits are permitted, and the
///   numeric range check applied to integer types.
/// - `val_str`: Decoded and trimmed UTF-8 string slice containing the zoned
///   numeric characters (each character corresponds to one 8-bit zoned digit/sign
///   position).
/// - `pattern_opt`: Optional raw `dfdl:textNumberPattern` string from the
///   schema. When `None`, the zoned decoder uses the default `"+0"` pattern
///   (leading overpunch sign, no virtual decimal point).
/// - `text_fmt`: Optional precomputed `TextFormatPlan` supplying
///   `text_zoned_sign_style`, `decimal_signed`, `text_number_check_policy`, and
///   any schema-compiled `compiled_number_pattern`.
/// - `eff_enc`: Effective `EncodingKind` for the element; must be an 8-bit
///   encoding compatible with the selected `TextZonedSignStyle`.
///
/// # Returns
///
/// A `DFDLResult<DfdlValue>` containing `DfdlValue::Decimal` (for `xs:decimal`,
/// `xs:integer`, and `xs:nonNegativeInteger`) or the exact sized integer variant
/// (`Byte`, `Short`, `Int`, `Long`, `UnsignedByte`, `UnsignedShort`,
/// `UnsignedInt`, `UnsignedLong`).
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: Returned when `simple_type` is
///   `Float`, `Double`, or an unsupported non-numeric type; when `eff_enc` is
///   incompatible with zoned format or `text_zoned_sign_style`; when an unsigned
///   number under `TextNumberCheckPolicy::Lax` specifies a `textNumberPattern`
///   without a leading or trailing `'+'`; or when the zoned pattern syntax is
///   invalid.
/// - `DFDLErrorKind::Parse`: Returned when `val_str` contains invalid zoned
///   characters or overpunch bytes, when an integer target receives a non-zero
///   fractional part, when `xs:nonNegativeInteger` receives a negative value, or
///   when a parsed integer overflows the target primitive range.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn parse_zoned_text_scalar(
    simple_type: DfdlSimpleType,
    val_str: &str,
    pattern_opt: Option<&str>,
    text_fmt: Option<&TextFormatPlan>,
    eff_enc: &dfdl_core::encoding::EncodingKind,
) -> DFDLResult<DfdlValue> {
    // DFDL §13.6 restricts `textNumberRep="zoned"` to decimal and integer types;
    // binary IEEE floating-point types have no zoned representation.
    if matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double) {
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidZonedConfig,
            &alloc::format!(
                "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                simple_type
            ),
        ));
    }
    // Resolve the zoned sign overpunch convention and verify that the element's
    // character encoding is 8-bit compatible with that style (DFDL §13.6.2).
    let sign_style = text_fmt.map_or_else(Default::default, |tf| tf.text_zoned_sign_style);
    crate::numbers::validate_zoned_encoding(eff_enc, sign_style)?;
    // Determine effective signedness: `xs:decimal` honors `dfdl:decimalSigned`,
    // whereas XSD integer types derive signedness strictly from their type.
    let decimal_signed = text_fmt.is_none_or(|tf| tf.decimal_signed);
    let effective_signed = dfdl_core::util::effective_binary_signed(simple_type, decimal_signed);
    let check_policy = text_fmt.map_or_else(Default::default, |tf| tf.text_number_check_policy);
    // Per DFDL §13.6.2, when `textNumberCheckPolicy="lax"`, even unsigned zoned
    // numbers with an explicit `textNumberPattern` must mark the sign position
    // with a leading or trailing `'+'`.
    if !effective_signed && check_policy == TextNumberCheckPolicy::Lax {
        if let Some(pat) = pattern_opt {
            if !pat.starts_with('+') && !pat.ends_with('+') {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidNumberPattern,
                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned' when textNumberCheckPolicy='lax'",
                ));
            }
        }
    }
    // Select EBCDIC vs. ASCII/ISO-8859-1 overpunch tables and reuse any compiled
    // number pattern cached on the `TextFormatPlan`.
    let is_ebcdic = *eff_enc == dfdl_core::encoding::EncodingKind::Ebcdic;
    let compiled_pat = text_fmt.and_then(|tf| tf.compiled_number_pattern.as_deref());
    let zoned_str = crate::numbers::parse_zoned_number_with_compiled(
        val_str,
        compiled_pat,
        pattern_opt,
        sign_style,
        is_ebcdic,
        effective_signed,
        check_policy,
    )
    .map_err(|e| {
        // Preserve `SchemaDefinition` errors (e.g. malformed pattern tokens or
        // missing `'+'` for signed types) while wrapping low-level decoding
        // failures as `Parse` errors with the raw input slice for diagnostics.
        if e.kind == DFDLErrorKind::SchemaDefinition {
            e
        } else {
            DFDLError::parse(
                dfdl_core::ParseKind::InvalidZonedData,
                &alloc::format!(
                    "Parse Error: Unable to parse zoned xs:decimal from text '{}': {}",
                    val_str,
                    e
                ),
            )
        }
    })?;
    /// Extracts the integer portion of a decoded zoned decimal string for
    /// integer target types.
    ///
    /// When `parse_zoned_number_with_compiled` emits a decimal point (from a
    /// `'V'` virtual decimal specifier), integer types are only valid if all
    /// fractional digits are `'0'`.
    ///
    /// # Arguments
    ///
    /// - `raw`: Decoded zoned decimal string (with optional `'-'` and `'.'`).
    /// - `simple_type`: Target integer `DfdlSimpleType` used in error messages.
    ///
    /// # Returns
    ///
    /// Borrowed slice containing the signed or unsigned integer digits before
    /// any `'.'`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if a non-zero fractional digit is present.
    fn parse_zoned_int_slice(raw: &str, simple_type: DfdlSimpleType) -> Result<&str, DFDLError> {
        if let Some((int_part, frac_part)) = raw.split_once('.') {
            // Reject values with non-zero fractional digits because integer
            // types cannot silently truncate fractional precision.
            if !frac_part.bytes().all(|b| b == b'0') {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!(
                        "Parse Error: Unable to parse {} from zoned value '{}'",
                        simple_type.xsd_name(),
                        raw
                    ),
                ));
            }
            Ok(int_part)
        } else {
            Ok(raw)
        }
    }
    // Dispatch on the element's XSD simple type to apply leading-zero
    // canonicalization, sign constraints, and native integer bounds checks.
    match simple_type {
        // `xs:decimal` preserves fractional precision and normalizes leading zeros.
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(canonicalize_decimal_leading_zeros(
            &zoned_str,
        ))),
        // Arbitrary-precision integer types (`xs:integer`, `xs:nonNegativeInteger`)
        // are represented as canonical integer strings inside `DfdlValue::Decimal`.
        DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger => {
            // Canonicalize before slicing so leading zeros and `"-0"` are removed.
            let dec = canonicalize_decimal_leading_zeros(&zoned_str);
            let int_str = parse_zoned_int_slice(&dec, simple_type)?;
            // `xs:nonNegativeInteger` forbids negative values (`< 0`); `"-0"`
            // has already been normalized to `"0"` above.
            if simple_type == DfdlSimpleType::NonNegativeInteger && int_str.starts_with('-') {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!(
                        "Parsed value {} is negative, out of range for type xs:nonNegativeInteger",
                        int_str
                    ),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(
                int_str,
            )))
        }
        // Signed 32-bit integer (`xs:int`, range `[-2^31, 2^31 - 1]`).
        DfdlSimpleType::Int => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i32>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!("Parsed value {} out of range for xs:int", zoned_str),
                )
            })?;
            Ok(DfdlValue::Int(v))
        }
        // Signed 64-bit integer (`xs:long`, range `[-2^63, 2^63 - 1]`).
        DfdlSimpleType::Long => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i64>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!("Parsed value {} out of range for xs:long", zoned_str),
                )
            })?;
            Ok(DfdlValue::Long(v))
        }
        // Signed 16-bit integer (`xs:short`, range `[-32768, 32767]`).
        DfdlSimpleType::Short => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i16>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!("Parsed value {} out of range for xs:short", zoned_str),
                )
            })?;
            Ok(DfdlValue::Short(v))
        }
        // Signed 8-bit integer (`xs:byte`, range `[-128, 127]`).
        DfdlSimpleType::Byte => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<i8>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!("Parsed value {} out of range for xs:byte", zoned_str),
                )
            })?;
            Ok(DfdlValue::Byte(v))
        }
        // Unsigned 32-bit integer (`xs:unsignedInt`, range `[0, 2^32 - 1]`).
        DfdlSimpleType::UnsignedInt => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u32>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!("Parsed value {} out of range for xs:unsignedInt", zoned_str),
                )
            })?;
            Ok(DfdlValue::UnsignedInt(v))
        }
        // Unsigned 64-bit integer (`xs:unsignedLong`, range `[0, 2^64 - 1]`).
        DfdlSimpleType::UnsignedLong => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u64>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!(
                        "Parsed value {} out of range for xs:unsignedLong",
                        zoned_str
                    ),
                )
            })?;
            Ok(DfdlValue::UnsignedLong(v))
        }
        // Unsigned 16-bit integer (`xs:unsignedShort`, range `[0, 65535]`).
        DfdlSimpleType::UnsignedShort => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u16>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!(
                        "Parsed value {} out of range for xs:unsignedShort",
                        zoned_str
                    ),
                )
            })?;
            Ok(DfdlValue::UnsignedShort(v))
        }
        // Unsigned 8-bit integer (`xs:unsignedByte`, range `[0, 255]`).
        DfdlSimpleType::UnsignedByte => {
            let int_s = parse_zoned_int_slice(&zoned_str, simple_type)?;
            let v = int_s.parse::<u8>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::InvalidZonedData,
                    &alloc::format!(
                        "Parsed value {} out of range for xs:unsignedByte",
                        zoned_str
                    ),
                )
            })?;
            Ok(DfdlValue::UnsignedByte(v))
        }
        // Reject any other simple type (e.g., string, boolean, calendar, hexBinary)
        // since `textNumberRep="zoned"` applies only to numeric decimal/integer types.
        _ => Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidZonedConfig,
            &alloc::format!(
                "Schema Definition Error: textNumberRep=\"zoned\" is not supported for {:?}",
                simple_type
            ),
        )),
    }
}

/// Canonicalizes leading zeros and negative zero in a decoded zoned decimal string.
///
/// Strips redundant leading `'0'` digits from the integer part while keeping at
/// least one `'0'` digit, preserves any fractional digits verbatim, and drops the
/// `'-'` sign when both the integer and fractional parts evaluate to zero.
///
/// # Arguments
///
/// - `raw`: Decoded zoned decimal string emitted by
///   `parse_zoned_number_with_compiled` (ASCII digits, optional leading `'-'`,
///   and optional `'.'` separator).
///
/// # Returns
///
/// Newly allocated canonical decimal string suitable for `DfdlValue::Decimal`
/// and XML infoset output.
///
/// # Examples
///
/// ```text
/// "-0000009.99" => "-9.99"
/// "0000.50"     => "0.50"
/// "-000.00"     => "0.00"
/// ```
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:decimal` canonical representation)
fn canonicalize_decimal_leading_zeros(raw: &str) -> alloc::string::String {
    // Separate optional negative sign before inspecting integer digits.
    let (neg, unsigned) = if let Some(rest) = raw.strip_prefix('-') {
        (true, rest)
    } else {
        (false, raw)
    };
    // Split into integer digits and optional fractional digits (without the dot).
    let (int_part, frac_suffix) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    // Trim redundant leading `'0'` characters, retaining `"0"` if the entire
    // integer portion consisted of zeros.
    let trimmed_int = int_part.trim_start_matches('0');
    let canon_int = if trimmed_int.is_empty() {
        "0"
    } else {
        trimmed_int
    };
    // Suppress negative zero (`"-0"`, `"-0.00"`) so infoset values match XSD
    // canonical decimal semantics.
    let is_zero = canon_int == "0" && frac_suffix.is_none_or(|f| f.chars().all(|c| c == '0'));
    // Pre-allocate at most `raw.len()` bytes (canonicalization never grows).
    let mut out = alloc::string::String::with_capacity(raw.len());
    if neg && !is_zero {
        out.push('-');
    }
    out.push_str(canon_int);
    // Re-attach the decimal point and fractional digits verbatim if present.
    if let Some(frac) = frac_suffix {
        out.push('.');
        out.push_str(frac);
    }
    out
}
