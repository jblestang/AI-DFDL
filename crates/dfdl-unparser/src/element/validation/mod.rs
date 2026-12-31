//! Unparse value, rounding, and explicit binary bounds validation helpers.
//!
//! # Purpose & Architecture Role
//!
//! This module implements pre-encoding scalar validation for the unparser element kernel.
//! Before any bits or characters are written to the output stream, scalar infoset values are
//! checked against three layers of DFDL and XML Schema constraints:
//!
//! 1. **Text number rounding validation** (`validate_text_number_rounding_sir` /
//!    `validate_text_number_rounding`): when `dfdl:textNumberRounding="explicit"` and
//!    `dfdl:textNumberRoundingMode="roundUnnecessary"`, rejects values whose exact decimal
//!    representation or scaled mantissa would lose precision under the active
//!    `dfdl:textNumberRoundingIncrement` or `dfdl:textNumberPattern` (including `@`
//!    significant digits, `V` virtual decimal point, `P` scaling, `E` scientific notation,
//!    and standard `.` fractional slots).
//! 2. **Representation & XSD simple-type validation** (`validate_unparse_value_sir` /
//!    `validate_unparse_value`): enforces representation-specific constraints (`BCD`
//!    non-negativity, `dfdl:decimalSigned="no"`, and `dfdl:textStandardBase != 10` integer-only
//!    rules) alongside XSD lexical and value-space checks for integers, floats, doubles,
//!    `xs:hexBinary` / blob URIs, booleans, proleptic ISO-8601 calendar types, and decimals.
//! 3. **Explicit binary integer bit-width bounds** (`check_explicit_binary_int_bit_bounds_core`):
//!    when unparsing `representation="binary"`, `binaryNumberRep="binary"`, and
//!    `lengthKind="explicit"` with a bit length in `[1..=63]` (in bits or `bytes * 8`),
//!    verifies that the integer or `binaryDecimalVirtualPoint`-scaled `xs:decimal` fits
//!    within the target signed or unsigned bit width.
//!
//! # Key Invariants
//!
//! - **Dual entrypoints (SIR vs. `ResolvedProperties`)**: Production unparsing passes lowered
//!   `SemanticSchema` + `SemanticTerm` plans (`*_sir` functions) to avoid resolving full
//!   property bags at runtime; unit tests call `#[cfg(test)]` `ResolvedProperties` wrappers
//!   that forward into the identical `*_core` validation logic.
//! - **Early failure before emission**: Validation is read-only and never mutates encoder
//!   state or output buffers; failures surface as `DFDLErrorKind::Unparse` (with specific
//!   `DFDLErrorCode` tags such as `BcdNegativeValue` where required) or
//!   `DFDLErrorKind::SchemaDefinition` for invalid `textStandardBase` combinations.
//! - **Delegation to shared kernel utilities**: Pattern compilation/scaling, rounding to
//!   increment, decimal lexical validation, and ISO-8601 calendar parsing live in
//!   `kernel::shared::{numbers, rounding, coercion, calendar}` and `dfdl_core::util` so parse
//!   and unparse share identical lexical and precision rules.
//! - **`no_std` + `alloc` compatibility**: Formatting and string normalization rely solely
//!   on `alloc` primitives without requiring `std`.
//!
//! # Validation Pipeline
//!
//! ```text
//!   DfdlValue + Schema/Term
//!      │
//!      ├─► validate_text_number_rounding_{sir}
//!      │      ├── rounding_explicit && RoundUnnecessary && (base==10 || Zoned)
//!      │      ├── optional rounding_increment_opt exact-multiple check
//!      │      └── pattern slot precision check (@, V, P, E, ., zoned "+0")
//!      │
//!      └─► validate_unparse_value_{sir}
//!             ├── Guard 1: BCD negative rejection (BcdNegativeValue)
//!             ├── Guard 2: decimalSigned="no" negative rejection
//!             ├── Guard 3: non-base-10 textStandardBase rules
//!             ├── Fast path: matching primitive DfdlValue variants
//!             ├── Slow path: lexical, range, blob/hexBinary, boolean, calendar, decimal
//!             └── check_explicit_binary_int_bit_bounds_core (1..=63-bit binary bounds)
//! ```
//!
//! # Edge Cases & TDML Parity
//!
//! - **Signed zero (`"-0"`, `"-00"`)**: Accepted for `xs:unsigned*` and
//!   `xs:nonNegativeInteger` by normalizing `"-0..."` to `"0"` prior to Rust integer parsing.
//! - **Proleptic ISO-8601 years**: Calendar validation passes `allow_year_zero = true` so
//!   year `0000` (1 BC) and negative years match the parser and formatter conventions.
//! - **OVC binary bit bounds**: Elements carrying `dfdl:outputValueCalc` allow unsigned bit
//!   patterns (`[0, 2^N - 1]`) even when the schema type is signed (e.g., `255` in an 8-bit
//!   `xs:int`), while standard signed elements enforce `[-2^(N-1), 2^(N-1) - 1]`.
//! - **Non-base-10 text integers**: When `dfdl:textStandardBase != 10` (and not `Zoned`),
//!   validation rejects negatives and non-integrals, then returns early without enforcing
//!   narrow XSD subtype bounds (`xs:byte`, etc.) to preserve Apache Daffodil TDML parity.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple types)
//! - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Unparsing and infoset validation)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind`, `length`, and `lengthUnits`)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number properties, patterns, base, and rounding)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary number properties, `binaryDecimalVirtualPoint`, and `decimalSigned`)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar types)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Opaque `xs:hexBinary` and blob properties)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc` interactions)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (XSD primitive and derived datatypes)

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
#[cfg(test)]
use dfdl_hir::ir::ResolvedProperties;
use dfdl_sir::semantic::{CompiledNumberPattern, SemanticSchema, SemanticTerm};
use dfdl_sir::types::{
    BinaryNumberRep, LengthKind, LengthUnits, Representation, TextNumberRep, TextNumberRoundingMode,
};

/// Configuration for [`validate_text_number_rounding_core`].
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct TextNumberRoundingSpec<'a> {
    /// Whether `dfdl:textNumberRounding="explicit"` is active on this term.
    pub rounding_explicit: bool,
    /// Configured `dfdl:textNumberRoundingMode`.
    pub rounding_mode: TextNumberRoundingMode,
    /// Numeric radix (`dfdl:textStandardBase`).
    pub text_standard_base: u32,
    /// Standard vs. zoned text number representation.
    pub text_number_rep: TextNumberRep,
    /// Optional raw `dfdl:textNumberPattern` string.
    pub pat_opt: Option<&'a str>,
    /// Optional pre-compiled pattern IR.
    pub compiled_pat_opt: Option<&'a CompiledNumberPattern>,
    /// Optional explicit rounding increment (`dfdl:textNumberRoundingIncrement`).
    pub rounding_increment_opt: Option<&'a str>,
}

/// Configuration for [`validate_unparse_value_core`] and binary integer bit-bound checks.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct UnparseValueValidationSpec {
    /// Optional XSD `maxLength` facet bound in bytes for `xs:hexBinary`.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// Physical representation (`Binary` vs `Text`).
    pub representation: Representation,
    /// Binary numeric format (`Binary`, `Bcd`, `Packed`, `Ibm4690Packed`).
    pub binary_number_rep: BinaryNumberRep,
    /// Text numeric format (`Standard` vs `Zoned`).
    pub text_number_rep: TextNumberRep,
    /// Sign flag governing `xs:decimal` in binary and zoned text formats.
    pub decimal_signed: bool,
    /// Base-10 virtual decimal exponent for binary `xs:decimal`.
    pub binary_decimal_virtual_point: i32,
    /// Radix (`2`, `8`, `10`, `16`) for standard text integers.
    pub text_standard_base: u32,
    /// Length determination mode (`Explicit`, `Implicit`, `Delimited`, etc.).
    pub length_kind: LengthKind,
    /// Statically resolved `dfdl:length` when `Some`.
    pub explicit_length: Option<usize>,
    /// Units (`Bits`, `Bytes`, `Characters`) of `explicit_length`.
    pub length_units: LengthUnits,
    /// Whether this `xs:hexBinary` element uses blob URI representation.
    pub is_blob: bool,
    /// Whether `dfdl:outputValueCalc` is present on this element.
    pub has_output_value_calc: bool,
}


mod blob_and_types;
mod text_number;

pub(crate) use blob_and_types::is_file_blob_uri;
#[cfg(feature = "std")]
pub(crate) use blob_and_types::{read_file_blob_bytes, BlobReadError, DEFAULT_MAX_BLOB_READ_BYTES};
use blob_and_types::{
    check_explicit_binary_int_bit_bounds_core, validate_unparse_boolean,
    validate_unparse_calendar, validate_unparse_decimal_or_integer, validate_unparse_hex_binary,
};
pub use text_number::validate_text_number_rounding_core;
pub(crate) use text_number::validate_text_number_rounding_sir;
#[cfg(test)]
pub use text_number::validate_text_number_rounding;

/// Validates an unparsed scalar value against its schema type, representation, and bit-length
/// constraints using lowered SIR plans.
///
/// Extracts binary formatting, text formatting, framing, blob, and `dfdl:outputValueCalc`
/// metadata from `term` and `schema`, supplying DFDL defaults when optional format plans are
/// absent, then delegates to `validate_unparse_value_core`.
///
/// # Arguments
///
/// - `val`: Scalar infoset value supplied for the element being unparsed.
/// - `st`: Expected XSD simple type (`DfdlSimpleType`) declared on the schema element.
/// - `schema`: Compiled semantic schema owning shared `BinaryFormatPlan` and `TextFormatPlan` entries.
/// - `term`: Lowered semantic element term being unparsed.
/// - `max_hex_binary_length_in_bytes`: Optional XSD `maxLength` facet bound (in bytes) for `xs:hexBinary`.
///
/// # Returns
///
/// `Ok(())` if `val` conforms to all representation, lexical, range, and explicit bit-width
/// rules; otherwise `Err(DFDLError)` (`DFDLErrorKind::Unparse` or `DFDLErrorKind::SchemaDefinition`).
///
/// # Errors
///
/// Propagates `DFDLErrorKind::Unparse` (e.g., invalid lexical/range value, BCD negative,
/// `decimalSigned="no"` negative, blob URI error, explicit bit-width overflow) or
/// `DFDLErrorKind::SchemaDefinition` (unsupported `textStandardBase != 10` on float/double/decimal).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
pub(crate) fn validate_unparse_value_sir(
    val: &DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    schema: &SemanticSchema,
    term: &SemanticTerm,
    max_hex_binary_length_in_bytes: Option<usize>,
) -> DFDLResult<()> {
    // Look up optional binary/text format sub-plans; non-applicable plans fall back to DFDL defaults.
    let bf = term.binary_format(schema);
    let tf = term.text_format(schema);
    // Default `binaryNumberRep` to `Binary` and `binaryDecimalVirtualPoint` to `0` when no binary plan exists.
    let binary_number_rep = bf.map_or(BinaryNumberRep::Binary, |b| b.binary_number_rep);
    let binary_decimal_virtual_point = bf.map_or(0, |b| b.binary_decimal_virtual_point);
    // Default `textNumberRep` to `Standard` and `textStandardBase` to radix `10` when no text plan exists.
    let text_number_rep = tf.map_or(TextNumberRep::Standard, |t| t.text_number_rep);
    let text_standard_base = tf.map_or(10, |t| t.text_standard_base);
    // `decimalSigned` may live on either the binary or text format plan depending on representation.
    let decimal_signed = bf
        .map(|b| b.decimal_signed)
        .or_else(|| tf.map(|t| t.decimal_signed))
        .unwrap_or(true);
    // Capture framing blob indicator and whether `dfdl:outputValueCalc` supplies the unparsed value.
    let is_blob = term.framing.is_blob;
    let has_ovc = term.has_ovc();
    // Delegate to the shared core validator with flattened framing and format properties.
    validate_unparse_value_core(
        val,
        st,
        &UnparseValueValidationSpec {
            max_hex_binary_length_in_bytes,
            representation: term.framing.representation,
            binary_number_rep,
            text_number_rep,
            decimal_signed,
            binary_decimal_virtual_point,
            text_standard_base,
            length_kind: term.framing.length_kind,
            explicit_length: term.framing.explicit_length,
            length_units: term.framing.length_units,
            is_blob,
            has_output_value_calc: has_ovc,
        },
    )
}

/// Test-only wrapper for `validate_unparse_value_core` reading directly from `ResolvedProperties`.
///
/// Mirrors `validate_unparse_value_sir` without requiring SIR compilation in unit tests.
///
/// # Arguments
///
/// - `val`: Scalar infoset value to validate.
/// - `st`: Expected XSD simple type (`DfdlSimpleType`) of the element.
/// - `props`: Resolved DFDL property set for the element.
/// - `max_hex_binary_length_in_bytes`: Optional XSD `maxLength` facet bound in bytes for `xs:hexBinary`.
///
/// # Returns
///
/// `Ok(())` on success, or `Err(DFDLError)` when validation fails.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::Unparse` or `DFDLErrorKind::SchemaDefinition` from
/// `validate_unparse_value_core`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
#[cfg(test)]
#[doc(hidden)]
pub fn validate_unparse_value(
    val: &DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    props: &ResolvedProperties,
    max_hex_binary_length_in_bytes: Option<usize>,
) -> DFDLResult<()> {
    // Forward resolved DFDL property fields into the shared core validator.
    validate_unparse_value_core(
        val,
        st,
        &UnparseValueValidationSpec {
            max_hex_binary_length_in_bytes,
            representation: props.representation,
            binary_number_rep: props.binary_number_rep,
            text_number_rep: props.text_number_rep,
            decimal_signed: props.decimal_signed,
            binary_decimal_virtual_point: props.binary_decimal_virtual_point,
            text_standard_base: props.text_standard_base,
            length_kind: props.length_kind,
            explicit_length: props.length,
            length_units: props.length_units,
            is_blob: props.is_blob(),
            has_output_value_calc: props.output_value_calc_prop.is_some(),
        },
    )
}

/// Core unparse validator enforcing representation, XSD simple-type, and binary bit-bounds rules.
///
/// Validation proceeds in four ordered stages:
///
/// 1. **Representation & sign guards**:
///    - Rejects negative numbers when `representation="binary"` and `binaryNumberRep="bcd"`
///      with `DFDLErrorCode::BcdNegativeValue`.
///    - Rejects negative `xs:decimal` values when `decimalSigned="no"` in binary or zoned text
///      representations.
///    - Enforces `dfdl:textStandardBase != 10` (for non-zoned text): errors with
///      `DFDLErrorKind::SchemaDefinition` on `Float`/`Double`/`Decimal`, rejects negative integer
///      values, checks integral lexical form, and returns early so non-base-10 literals bypass
///      narrow XSD integer subtype bounds per TDML parity.
/// 2. **Typed-variant fast path**: if `val` already matches `st` for native Rust primitives
///    (`Int`, `Long`, `Short`, `Byte`, `Unsigned*`, `Boolean`, `Float`, `Double`, `String`),
///    skips lexical parsing and checks only `check_explicit_binary_int_bit_bounds_core`.
/// 3. **Coercion / lexical validation**: validates cross-typed or stringified infoset values
///    against `st` (signed/unsigned integer range, XSD float/double syntax, `xs:hexBinary` /
///    blob URI and explicit-length byte capacity, boolean tokens, proleptic ISO-8601 calendar
///    syntax, and `xs:decimal`/`xs:integer`/`xs:nonNegativeInteger` lexical rules).
/// 4. **Explicit binary bit-width bounds**: delegates to `check_explicit_binary_int_bit_bounds_core`.
///
/// # Arguments
///
/// - `val`: Scalar infoset value to validate.
/// - `st`: Target XSD simple type (`DfdlSimpleType`).
/// - `max_hex_binary_length_in_bytes`: Optional XSD `maxLength` constraint in bytes for `xs:hexBinary`.
/// - `representation`: Physical representation (`Binary` or `Text`).
/// - `binary_number_rep`: Binary numeric encoding (`Binary`, `Bcd`, `Packed`, `Ibm4690Packed`).
/// - `text_number_rep`: Text numeric encoding (`Standard` or `Zoned`).
/// - `decimal_signed`: Whether `dfdl:decimalSigned="yes"` (governs `xs:decimal` signability).
/// - `binary_decimal_virtual_point`: Exponent scale (`dfdl:binaryDecimalVirtualPoint`) for binary `xs:decimal`.
/// - `text_standard_base`: Radix (`2`, `8`, `10`, `16`) for standard text integers.
/// - `length_kind`: Element `dfdl:lengthKind`.
/// - `explicit_length`: Resolved explicit `dfdl:length` value in `length_units`, if `Some`.
/// - `length_units`: Units (`Bits`, `Bytes`, `Characters`) of `explicit_length`.
/// - `is_blob`: `true` when the `xs:hexBinary` element uses Daffodil blob URI extension semantics.
/// - `has_output_value_calc`: `true` when `dfdl:outputValueCalc` computes the element during unparse.
///
/// # Returns
///
/// `Ok(())` when all checks succeed, or `Err(DFDLError)` describing the first violation.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: `textStandardBase != 10` (with non-zoned text) on
///   `xs:float`, `xs:double`, or `xs:decimal`.
/// - `DFDLErrorKind::Unparse` with `DFDLErrorCode::BcdNegativeValue`: negative binary numeric
///   value when `binaryNumberRep="bcd"`.
/// - `DFDLErrorKind::Unparse`: negative `xs:decimal` with `decimalSigned="no"`, negative or
///   non-integral non-base-10 text integer, out-of-range/malformed integer/float/decimal,
///   invalid or oversized `xs:hexBinary` / blob URI, invalid `xs:boolean` token, invalid
///   proleptic ISO-8601 calendar literal, or explicit binary bit-width overflow.
///
/// # Edge Cases
///
/// - **Numeric widening for `xs:float` / `xs:double`**: Integer `DfdlValue` variants (`Byte`
///   through `UnsignedLong`) are accepted directly without string conversion, while `String`
///   and `Decimal` inputs must pass `is_valid_xsd_float_lexical` (case-sensitive `"INF"`,
///   `"-INF"`, `"NaN"`).
/// - **Blob URIs (`is_blob == true`)**: Rejects whitespace/apostrophes, non-`file:` URI
///   schemes, missing schemes, and `file:` URIs (cannot be opened in pure core validation).
/// - **Explicit `xs:hexBinary` length**: Bit-based explicit lengths round up via `div_ceil(8)`
///   before comparing decoded byte counts.
/// - **Signed zero**: `"-0"` (and `"-00..."`) is accepted for unsigned integer types and
///   `xs:nonNegativeInteger`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[doc(hidden)]
pub fn validate_unparse_value_core(
    val: &DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    spec: &UnparseValueValidationSpec,
) -> DFDLResult<()> {
    // Stage 1: representation-level pre-guards (BCD, decimalSigned, non-base-10 text numbers).
    if validate_representation_preguards(val, st, spec)? {
        return Ok(());
    }

    // Fast-path: matching native scalar variants only need explicit binary integer bit-bounds.
    if is_native_scalar_match(*st, val) {
        check_explicit_binary_int_bit_bounds_core(val, st, spec)?;
        return Ok(());
    }

    // Stage 2: cross-type, lexical, and blob URI validation dispatched by XSD simple type.
    match st {
        dfdl_core::infoset::DfdlSimpleType::Int => validate_signed_fixed_int::<i32>(val, "xs:int")?,
        dfdl_core::infoset::DfdlSimpleType::Long => {
            validate_signed_fixed_int::<i64>(val, "xs:long")?
        }
        dfdl_core::infoset::DfdlSimpleType::Short => {
            validate_signed_fixed_int::<i16>(val, "xs:short")?
        }
        dfdl_core::infoset::DfdlSimpleType::Byte => {
            validate_signed_fixed_int::<i8>(val, "xs:byte")?
        }
        dfdl_core::infoset::DfdlSimpleType::UnsignedLong => {
            validate_unsigned_fixed_int::<u64>(val, "xs:unsignedLong")?
        }
        dfdl_core::infoset::DfdlSimpleType::UnsignedInt => {
            validate_unsigned_fixed_int::<u32>(val, "xs:unsignedInt")?
        }
        dfdl_core::infoset::DfdlSimpleType::UnsignedShort => {
            validate_unsigned_fixed_int::<u16>(val, "xs:unsignedShort")?
        }
        dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {
            validate_unsigned_fixed_int::<u8>(val, "xs:unsignedByte")?
        }
        dfdl_core::infoset::DfdlSimpleType::Double => validate_unparse_float_or_double(val, false)?,
        dfdl_core::infoset::DfdlSimpleType::Float => validate_unparse_float_or_double(val, true)?,
        dfdl_core::infoset::DfdlSimpleType::HexBinary => {
            if validate_unparse_hex_binary(val, spec)? {
                return Ok(());
            }
        }
        dfdl_core::infoset::DfdlSimpleType::Boolean => validate_unparse_boolean(val)?,
        dfdl_core::infoset::DfdlSimpleType::Date
        | dfdl_core::infoset::DfdlSimpleType::Time
        | dfdl_core::infoset::DfdlSimpleType::DateTime => validate_unparse_calendar(val, *st)?,
        dfdl_core::infoset::DfdlSimpleType::Decimal
        | dfdl_core::infoset::DfdlSimpleType::Integer
        | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger => {
            validate_unparse_decimal_or_integer(val, *st)?
        }
        _ => {}
    }

    // Stage 3: explicit binary integer/decimal bit-width limits.
    check_explicit_binary_int_bit_bounds_core(val, st, spec)?;
    Ok(())
}

/// Returns `true` when `val` already matches `st` with a Rust type that guarantees XSD validity.
///
/// Excludes `Decimal`, `Integer`, `NonNegativeInteger`, `HexBinary`, and calendar types because
/// those still require lexical, length, or temporal checks.
#[inline]
fn is_native_scalar_match(st: dfdl_core::infoset::DfdlSimpleType, val: &DfdlValue) -> bool {
    matches!(
        (st, val),
        (dfdl_core::infoset::DfdlSimpleType::Int, DfdlValue::Int(_))
            | (dfdl_core::infoset::DfdlSimpleType::Long, DfdlValue::Long(_))
            | (
                dfdl_core::infoset::DfdlSimpleType::Short,
                DfdlValue::Short(_)
            )
            | (dfdl_core::infoset::DfdlSimpleType::Byte, DfdlValue::Byte(_))
            | (
                dfdl_core::infoset::DfdlSimpleType::UnsignedLong,
                DfdlValue::UnsignedLong(_)
            )
            | (
                dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
                DfdlValue::UnsignedInt(_)
            )
            | (
                dfdl_core::infoset::DfdlSimpleType::UnsignedShort,
                DfdlValue::UnsignedShort(_)
            )
            | (
                dfdl_core::infoset::DfdlSimpleType::UnsignedByte,
                DfdlValue::UnsignedByte(_)
            )
            | (
                dfdl_core::infoset::DfdlSimpleType::Boolean,
                DfdlValue::Boolean(_)
            )
            | (
                dfdl_core::infoset::DfdlSimpleType::Float,
                DfdlValue::Float(_)
            )
            | (
                dfdl_core::infoset::DfdlSimpleType::Double,
                DfdlValue::Double(_)
            )
            | (
                dfdl_core::infoset::DfdlSimpleType::String,
                DfdlValue::String(_)
            )
    )
}

/// Validates BCD sign, `decimalSigned="no"`, and non-base-10 text number pre-guards.
///
/// Returns `Ok(true)` when a non-base-10 integer passes early validation (matching
/// `TextStandardBase.tdml::non_base_10_unparse_out_of_range` by skipping narrow XSD range checks).
fn validate_representation_preguards(
    val: &DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    spec: &UnparseValueValidationSpec,
) -> DFDLResult<bool> {
    let UnparseValueValidationSpec {
        representation,
        binary_number_rep,
        text_number_rep,
        decimal_signed,
        text_standard_base,
        ..
    } = *spec;

    // Guard 1: unsigned BCD cannot encode negative binary numbers.
    if representation == Representation::Binary
        && binary_number_rep == BinaryNumberRep::Bcd
        && dfdl_core::util::is_binary_number_type(*st)
        && val.is_negative()
    {
        return Err(DFDLError::unparse(
            dfdl_core::UnparseKind::BcdNegativeValue,
            &alloc::format!(
                "Unparse Error: bcd only positive, cannot be negative: {}",
                val
            ),
        )
        .with_code(dfdl_core::error::DFDLErrorCode::BcdNegativeValue));
    }

    // Guard 2: unsigned `xs:decimal` (`decimalSigned="no"`) rejects negative values.
    if *st == dfdl_core::infoset::DfdlSimpleType::Decimal
        && (representation == Representation::Binary || text_number_rep == TextNumberRep::Zoned)
        && !decimal_signed
        && val.is_negative()
    {
        let rep_msg = if representation == Representation::Text {
            "Text negative decimalSigned no"
        } else {
            match binary_number_rep {
                BinaryNumberRep::Packed | BinaryNumberRep::Ibm4690Packed => {
                    "Packed binary negative decimalSigned no"
                }
                _ => "Binary negative decimalSigned no",
            }
        };
        return Err(DFDLError::unparse(
            dfdl_core::UnparseKind::ConversionFailed,
            &alloc::format!(
                "Unparse Error: {}: cannot unparse negative value {} when decimalSigned is 'no'",
                rep_msg,
                val
            ),
        ));
    }

    // Guard 3: non-base-10 standard text numbers admit only non-negative integers.
    if representation == Representation::Text
        && text_standard_base != 10
        && text_number_rep != TextNumberRep::Zoned
    {
        if matches!(
            st,
            dfdl_core::infoset::DfdlSimpleType::Float
                | dfdl_core::infoset::DfdlSimpleType::Double
                | dfdl_core::infoset::DfdlSimpleType::Decimal
        ) {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidZonedConfig,
                &alloc::format!(
                    "Schema Definition Error: dfdl:textStandardBase=\"{}\" is only supported for integer types, not {}",
                    text_standard_base,
                    st.xsd_name()
                ),
            ));
        }
        if matches!(
            st,
            dfdl_core::infoset::DfdlSimpleType::Byte
                | dfdl_core::infoset::DfdlSimpleType::Short
                | dfdl_core::infoset::DfdlSimpleType::Int
                | dfdl_core::infoset::DfdlSimpleType::Long
                | dfdl_core::infoset::DfdlSimpleType::UnsignedByte
                | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                | dfdl_core::infoset::DfdlSimpleType::Integer
                | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
        ) {
            if val.is_negative() {
                let msg = if *st == dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger {
                    alloc::format!(
                        "Unparse Error: Value {} is out of range for type xs:nonNegativeInteger when textStandardBase=\"{}\"",
                        val, text_standard_base
                    )
                } else {
                    alloc::format!(
                        "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                        val, text_standard_base
                    )
                };
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &msg,
                ));
            }
            let is_valid_non_neg_int = if val.as_i128().is_some() {
                true
            } else if let DfdlValue::Decimal(s) | DfdlValue::String(s) = val {
                let trimmed = s.trim();
                let unsigned = trimmed
                    .strip_prefix('+')
                    .or_else(|| trimmed.strip_prefix('-'))
                    .unwrap_or(trimmed);
                let (int_p, frac_p) = unsigned.split_once('.').unwrap_or((unsigned, ""));
                !int_p.is_empty()
                    && int_p.bytes().all(|b| b.is_ascii_digit())
                    && frac_p.bytes().all(|b| b == b'0')
            } else {
                false
            };
            if !is_valid_non_neg_int {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid integer for textStandardBase=\"{}\"",
                        val, text_standard_base
                    ),
                ));
            }
            return Ok(true);
        }
    }

    Ok(false)
}

/// Validates a signed fixed-width XSD integer subtype (`xs:byte`, `xs:short`, `xs:int`, `xs:long`).
fn validate_signed_fixed_int<T>(val: &DfdlValue, xsd_name: &str) -> DFDLResult<()>
where
    T: TryFrom<i128> + core::str::FromStr,
{
    if let Some(val_num) = val.as_i128() {
        T::try_from(val_num).map_err(|_| {
            DFDLError::unparse(
                dfdl_core::UnparseKind::ConversionFailed,
                &alloc::format!("Unparse Error: Value {} is not a valid {}", val, xsd_name),
            )
        })?;
        return Ok(());
    }
    let str_rep;
    let trimmed = match val {
        DfdlValue::String(s) => s.trim(),
        _ => {
            str_rep = alloc::format!("{}", val);
            str_rep.trim()
        }
    };
    trimmed.parse::<T>().map_err(|_| {
        DFDLError::unparse(
            dfdl_core::UnparseKind::ConversionFailed,
            &alloc::format!(
                "Unparse Error: Value {} is not a valid {}",
                trimmed,
                xsd_name
            ),
        )
    })?;
    Ok(())
}

/// Validates an unsigned fixed-width XSD integer subtype (`xs:unsignedByte`..`xs:unsignedLong`).
///
/// Accepts lexical `"-0"` (all-zero digits after `'-'`) as valid `0` while rejecting strictly
/// negative magnitudes.
fn validate_unsigned_fixed_int<T>(val: &DfdlValue, xsd_name: &str) -> DFDLResult<()>
where
    T: TryFrom<i128> + core::str::FromStr,
{
    if val.is_negative() {
        return Err(DFDLError::unparse(
            dfdl_core::UnparseKind::ValueOutOfRange,
            &alloc::format!("Unparse Error: Value {} is not a valid {}", val, xsd_name),
        ));
    }
    if let Some(val_num) = val.as_i128() {
        T::try_from(val_num).map_err(|_| {
            DFDLError::unparse(
                dfdl_core::UnparseKind::ConversionFailed,
                &alloc::format!("Unparse Error: Value {} is not a valid {}", val, xsd_name),
            )
        })?;
        return Ok(());
    }
    let str_rep;
    let trimmed = match val {
        DfdlValue::String(s) => s.trim(),
        _ => {
            str_rep = alloc::format!("{}", val);
            str_rep.trim()
        }
    };
    let norm = if let Some(rest) = trimmed.strip_prefix('-') {
        if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
            "0"
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    norm.parse::<T>().map_err(|_| {
        DFDLError::unparse(
            dfdl_core::UnparseKind::ConversionFailed,
            &alloc::format!(
                "Unparse Error: Value {} is not a valid {}",
                trimmed,
                xsd_name
            ),
        )
    })?;
    Ok(())
}

/// Validates IEEE-754 `xs:float` (`is_float = true`) or `xs:double` (`is_float = false`) values,
/// rejecting finite `Double -> Float` narrowing overflow (`AUD-M09`).
fn validate_unparse_float_or_double(val: &DfdlValue, is_float: bool) -> DFDLResult<()> {
    let xsd_name = if is_float { "xs:float" } else { "xs:double" };
    match val {
        DfdlValue::Double(d) if is_float => {
            if d.is_finite() && (*d as f32).is_infinite() {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!("Unparse Error: Value {} is out of range for xs:float", d),
                ));
            }
            Ok(())
        }
        DfdlValue::Double(_)
        | DfdlValue::Float(_)
        | DfdlValue::Byte(_)
        | DfdlValue::Short(_)
        | DfdlValue::Int(_)
        | DfdlValue::Long(_)
        | DfdlValue::UnsignedByte(_)
        | DfdlValue::UnsignedShort(_)
        | DfdlValue::UnsignedInt(_)
        | DfdlValue::UnsignedLong(_) => Ok(()),
        DfdlValue::String(ref s) | DfdlValue::Decimal(ref s) => {
            let trimmed = s.trim();
            let parses_ok = if is_float {
                trimmed.parse::<f32>().is_ok()
            } else {
                trimmed.parse::<f64>().is_ok()
            };
            if !dfdl_core::infoset::value::is_valid_xsd_float_lexical(trimmed) || !parses_ok {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid {}",
                        trimmed,
                        xsd_name
                    ),
                ));
            }
            Ok(())
        }
        _ => Err(DFDLError::unparse_static(
            dfdl_core::UnparseKind::ConversionFailed,
            if is_float {
                "Unparse Error: Value is not a valid xs:float"
            } else {
                "Unparse Error: Value is not a valid xs:double"
            },
        )),
    }
}
