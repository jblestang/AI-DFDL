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

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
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

/// Validates `dfdl:textNumberRoundingMode="roundUnnecessary"` using lowered SIR `TextFormatPlan` fields.
///
/// Extracts text-number formatting and rounding properties from `term.text_format(schema)` and
/// delegates to `validate_text_number_rounding_core`. Elements without an attached
/// `TextFormatPlan` (for example, binary-only or non-numeric terms) pass unconditionally.
///
/// # Arguments
///
/// - `schema`: Compiled semantic schema containing shared `TextFormatPlan` definitions.
/// - `term`: Semantic term currently being unparsed.
/// - `val`: Scalar infoset value about to be formatted into text.
///
/// # Returns
///
/// `Ok(())` when `roundUnnecessary` is satisfied or inactive; `Err(DFDLError)` with
/// `DFDLErrorKind::Unparse` if formatting `val` under the active pattern or rounding increment
/// would require rounding non-zero digits.
///
/// # Errors
///
/// Returns `Err(DFDLError)` with `DFDLErrorKind::Unparse` if `rounding_explicit` is `true`,
/// `rounding_mode` is `RoundUnnecessary`, and formatting `val` would require rounding against
/// either `text_number_rounding_increment` or `text_number_pattern` (or implicit `"+0"` for
/// `Zoned` numbers).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberRounding`, `textNumberRoundingMode`, `textNumberRoundingIncrement`)
pub(crate) fn validate_text_number_rounding_sir(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    val: &DfdlValue,
) -> DFDLResult<()> {
    // Binary or non-text terms carry no `TextFormatPlan`, so text rounding cannot apply.
    let Some(tf) = term.text_format(schema) else {
        return Ok(());
    };
    // Forward all lowered rounding and pattern fields into the shared core validator.
    validate_text_number_rounding_core(
        val,
        &TextNumberRoundingSpec {
            rounding_explicit: tf.text_number_rounding_explicit,
            rounding_mode: tf.text_number_rounding_mode,
            text_standard_base: tf.text_standard_base,
            text_number_rep: tf.text_number_rep,
            pat_opt: tf.text_number_pattern.as_deref(),
            compiled_pat_opt: tf.compiled_number_pattern.as_deref(),
            rounding_increment_opt: tf.text_number_rounding_increment.as_deref(),
        },
    )
}

/// Test-only wrapper for `validate_text_number_rounding_core` reading from `ResolvedProperties`.
///
/// Keeps unit tests decoupled from full SIR lowering while exercising the exact same
/// `roundUnnecessary` validation logic used during production unparsing.
///
/// # Arguments
///
/// - `val`: Scalar infoset value to validate.
/// - `props`: Resolved schema property bag for the element under test.
///
/// # Returns
///
/// `Ok(())` if rounding is unnecessary or not in `roundUnnecessary` mode; otherwise
/// `Err(DFDLError)` with `DFDLErrorKind::Unparse`.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::Unparse` from `validate_text_number_rounding_core` when `val`
/// cannot be formatted without rounding under `roundUnnecessary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
#[cfg(test)]
#[doc(hidden)]
pub fn validate_text_number_rounding(
    val: &DfdlValue,
    props: &ResolvedProperties,
) -> DFDLResult<()> {
    // Extract rounding and pattern settings from `ResolvedProperties` and validate.
    validate_text_number_rounding_core(
        val,
        &TextNumberRoundingSpec {
            rounding_explicit: props.text_number_rounding_explicit(),
            rounding_mode: props.text_number_rounding_mode(),
            text_standard_base: props.text_standard_base,
            text_number_rep: props.text_number_rep,
            pat_opt: props.text_number_pattern(),
            compiled_pat_opt: props.compiled_number_pattern(),
            rounding_increment_opt: props.text_number_rounding_increment(),
        },
    )
}

/// Validates that unparsing `val` requires no rounding when `roundUnnecessary` is active.
///
/// Performs two independent checks whenever `rounding_explicit` is `true`, `rounding_mode` is
/// `TextNumberRoundingMode::RoundUnnecessary`, and either `text_standard_base == 10` or
/// `text_number_rep == TextNumberRep::Zoned`:
///
/// 1. **Explicit increment check**: if `rounding_increment_opt` is set, scales/regroups the
///    value according to scientific (`E` without `@`) or percentage/per-mille (`scale_pow10`)
///    pattern rules, rounds using `RoundHalfEven` to `inc`, and rejects if the rounded digit
///    sequence differs from the original.
/// 2. **Pattern precision check**: verifies that the active `textNumberPattern` (supporting `@`
///    significant digits, `V` virtual decimal point, leading/trailing `P` scaling, `E`
///    scientific mantissa slots, or standard `.` fractional digits) retains every non-zero
///    digit of `val`. For `Zoned` numbers without an explicit pattern, any fractional digit
///    triggers an error against the implicit `"+0"` pattern.
///
/// # Arguments
///
/// - `val`: Infoset value to check (`Decimal`, integer variants, and finite `Float`/`Double`;
///   non-numeric and non-finite `NaN`/`INF` values pass immediately).
/// - `rounding_explicit`: `true` when `dfdl:textNumberRounding="explicit"`.
/// - `rounding_mode`: Active `dfdl:textNumberRoundingMode`.
/// - `text_standard_base`: Numeric radix (`2`, `8`, `10`, `16`) from `dfdl:textStandardBase`.
/// - `text_number_rep`: `Standard` vs. `Zoned` from `dfdl:textNumberRep`.
/// - `pat_opt`: Raw `dfdl:textNumberPattern` string, if configured.
/// - `compiled_pat_opt`: Pre-compiled pattern IR, if available.
/// - `rounding_increment_opt`: Raw `dfdl:textNumberRoundingIncrement` string, if configured.
///
/// # Returns
///
/// `Ok(())` if the value can be represented exactly without rounding, or `Err(DFDLError)` with
/// `DFDLErrorKind::Unparse` if rounding would alter any non-zero digit.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` in any of three situations:
/// - `rounding_increment_opt` is set and `round_to_increment` produces a digit sequence distinct
///   from the normalized mantissa/decimal of `val`.
/// - No pattern is provided on a `TextNumberRep::Zoned` element and `val` has non-zero
///   fractional digits (violating the implicit `"+0"` zoned pattern).
/// - The active pattern (`@`, `V`, `P`, `E`, or `.`) provides fewer significant or fractional
///   digit slots than `val` requires.
///
/// # Edge Cases
///
/// - Non-numeric variants (`String`, `Boolean`, `HexBinary`, calendar types) and non-finite
///   floats (`NaN`, `INF`, `-INF`) return `Ok(())` immediately.
/// - Patterns with `%` or `‰` shift the decimal point right by 2 or 3 places (`scale_pow10`)
///   before evaluating both increment multiples and fractional precision.
/// - Scientific patterns without `@` group mantissa digits via `raw_exp.rem_euclid(max_int)`
///   when `max_int > min_int` (engineering notation, e.g., `###E0`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textNumberPattern` ICU syntax, `V`, `P`, `@`, `%`, `‰`)
#[doc(hidden)]
pub fn validate_text_number_rounding_core(
    val: &DfdlValue,
    spec: &TextNumberRoundingSpec<'_>,
) -> DFDLResult<()> {
    let TextNumberRoundingSpec {
        rounding_explicit,
        rounding_mode,
        text_standard_base,
        text_number_rep,
        pat_opt,
        compiled_pat_opt,
        rounding_increment_opt,
    } = *spec;
    // DFDL §13.6.3 / T2-P1-4: textNumberRoundingMode applies only when textNumberRounding="explicit".
    // Also skip non-base-10 standard text numbers (which format integers in radix 2/8/16 without
    // ICU decimal rounding), while still checking zoned numbers regardless of `textStandardBase`
    // because zoned decimals always encode base-10 zoned digits.
    if !rounding_explicit
        || rounding_mode != TextNumberRoundingMode::RoundUnnecessary
        || (text_standard_base != 10 && text_number_rep != TextNumberRep::Zoned)
    {
        return Ok(());
    }
    // Convert finite numeric infoset variants into their canonical ASCII decimal/scientific string.
    // Non-numeric types and non-finite floats (NaN, INF, -INF) have no decimal digits to round.
    let val_str = match val {
        // `Decimal` already carries its exact arbitrary-precision lexical decimal string.
        DfdlValue::Decimal(s) => s.clone(),
        // Finite IEEE floats/doubles format into canonical decimal or scientific notation.
        DfdlValue::Float(f) if f.is_finite() => alloc::format!("{}", f),
        DfdlValue::Double(d) if d.is_finite() => alloc::format!("{}", d),
        // Signed and unsigned fixed-width integers format directly as base-10 digit strings.
        DfdlValue::Int(v) => alloc::format!("{}", v),
        DfdlValue::Long(v) => alloc::format!("{}", v),
        DfdlValue::Short(v) => alloc::format!("{}", v),
        DfdlValue::Byte(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedInt(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedLong(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedShort(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedByte(v) => alloc::format!("{}", v),
        // Non-numeric variants (`String`, `Boolean`, `HexBinary`, calendar) and `NaN`/`INF` skip rounding.
        _ => return Ok(()),
    };
    // Expand scientific notation (e.g. "1.25E-3" -> "0.00125", including Rust's `e` formatting
    // for very large/small `f32`/`f64`) so digit positions align directly with decimal-point
    // pattern slots, and split sign from unsigned magnitude.
    let expanded = dfdl_kernel::shared::rounding::expand_exponent(&val_str);
    // Preserve sign flag for directed rounding checks inside `round_to_increment`.
    let is_neg = expanded.trim().starts_with('-');
    // Strip at most one leading `'+'` or `'-'` after trimming surrounding whitespace.
    let raw_unsigned = expanded
        .trim()
        .strip_prefix('-')
        .or_else(|| expanded.trim().strip_prefix('+'))
        .unwrap_or(expanded.trim());

    // Resolve pre-compiled pattern metadata (falling back to lenient parsing of `pat_opt`).
    // Apply `%` (+2) or `‰` (+3) affix scaling by shifting the decimal point right before
    // counting integer/fractional precision.
    let compiled_pat_cow =
        dfdl_kernel::shared::numbers::resolve_compiled_pattern(pat_opt, compiled_pat_opt);
    let compiled_pat_opt = compiled_pat_cow.as_deref();
    // Pattern affixes `%` (`scale_pow10 == 2`) and `‰` (`scale_pow10 == 3`) multiply the logical
    // value by 100 or 1000 during unparse before pattern slot fitting.
    let scale_pow10 = compiled_pat_opt.map_or(0, |c| c.scale_pow10);
    // Shift decimal digits right by `scale_pow10` when `%`/`‰` scaling applies; otherwise borrow-clone.
    let scaled_unsigned = if scale_pow10 > 0 {
        dfdl_kernel::shared::numbers::scale_decimal_str_pow10(raw_unsigned, scale_pow10)
    } else {
        alloc::string::String::from(raw_unsigned)
    };
    // Split at the decimal point and trim trailing fractional zeros because trailing zeros
    // never require rounding regardless of pattern precision.
    let (int_part, frac_part) = scaled_unsigned
        .split_once('.')
        .unwrap_or((&scaled_unsigned, ""));
    // Canonicalize fractional tail by removing insignificant trailing `'0'` digits.
    let trimmed_frac = frac_part.trim_end_matches('0');

    // Positive sub-pattern body dictates `@`, `V`, `P`, `E`, or fixed `.` digit slots.
    let body_opt = compiled_pat_opt.map(|c| c.positive.body.as_str());
    // Step 1: When `textNumberRoundingIncrement` is configured, test whether rounding to `inc`
    // alters the value's normalized integer or fractional digits.
    if let Some(inc) = rounding_increment_opt {
        // Choose the mantissa `(int, frac)` pair to compare against `inc`:
        // - Scientific pattern (with `E` and without `@` significant-digit mode): normalize the
        //   mantissa according to the pattern's integer digit grouping (`min_int..=max_int`).
        // - Scaled pattern (`%` / `‰`): use the already-scaled `(int_part, frac_part)`.
        // - Otherwise: compare against the unscaled decimal `(orig_i, orig_f)`.
        let (check_i, check_f) = if let Some(e_idx) =
            // Only apply mantissa grouping when `E` is present and `@` significant-digit mode is absent.
            body_opt
                .filter(|b| !b.contains('@'))
                .and_then(|b| b.find('E'))
        {
            // Extract mantissa sub-pattern before 'E' and count `0` (required) vs `#` (optional) slots.
            let sci_body = body_opt.unwrap_or("");
            let mant_pat = sci_body.get(..e_idx).unwrap_or("");
            // Separate mantissa integer placeholders from fractional placeholders around `'.'`.
            let (mi_pat, mf_pat) = mant_pat.split_once('.').unwrap_or((mant_pat, ""));
            // Minimum integer digits required by `'0'`-style digit placeholders in the mantissa.
            let int_digits_min = mi_pat.chars().filter(char::is_ascii_digit).count();
            // Maximum integer digits allowed by `'0'` or `'#'` placeholders (controls engineering grouping).
            let raw_max_int = mi_pat
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '#')
                .count();
            // Minimum and maximum fractional mantissa slots after `'.'`.
            let min_frac = mf_pat.chars().filter(char::is_ascii_digit).count();
            let max_frac = mf_pat
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '#')
                .count();
            // Patterns like `.###E0` allow 0 integer digits when fractional slots are present.
            let allow_zero_int_sci =
                int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
            // Standard scientific notation defaults to at least 1 integer digit unless `.###E0` applies.
            let min_int = if allow_zero_int_sci {
                0
            } else {
                int_digits_min.max(1)
            };
            // Clamp `max_int` to at least `min_int` so `max_int > min_int` uniquely identifies engineering mode.
            let max_int = if allow_zero_int_sci {
                0
            } else {
                raw_max_int.max(min_int)
            };
            // Exact zero keeps a trivial `"0"` mantissa; non-zero values shift significant digits
            // so the exponent obeys ICU engineering grouping (`exp % max_int == 0` when
            // `max_int > min_int`, e.g., `1200` under `###E0` yields mantissa `1.2` -> `1200`
            // scaled to `1.2E3` vs. `0.12` -> `120E-3` depending on `max_int`).
            if int_part.bytes().all(|b| b == b'0') && frac_part.bytes().all(|b| b == b'0') {
                (
                    alloc::string::String::from("0"),
                    alloc::string::String::new(),
                )
            } else {
                // Concatenate integer and fractional digits to locate the first non-zero significant digit.
                let all_digs = alloc::format!("{}{}", int_part, frac_part);
                let lead = all_digs.bytes().take_while(|b| *b == b'0').count();
                // Slice starting at the most significant non-zero digit.
                let sig = all_digs.get(lead..).unwrap_or("");
                // Base-10 exponent of the first non-zero digit relative to the decimal point.
                let raw_exp = (int_part.len() as i64)
                    .saturating_sub(lead as i64)
                    .saturating_sub(1);
                // Select how many leading significant digits appear before the decimal point:
                // - 0 for `.###E0` patterns
                // - `1 + (raw_exp mod max_int)` for engineering patterns (`###E0`)
                // - fixed `min_int` for standard scientific patterns (`0.00E0`).
                let num_int_digits = if allow_zero_int_sci {
                    0
                } else if max_int > min_int {
                    let rem = raw_exp.rem_euclid(max_int as i64);
                    (1i64.saturating_add(rem)) as usize
                } else {
                    min_int
                };
                // Build mantissa integer part, right-padding with `'0'` if `sig` is shorter than `num_int_digits`.
                let mut m_int: alloc::string::String = sig.chars().take(num_int_digits).collect();
                // Pad trailing zeros when significant digits run out before `num_int_digits`.
                while m_int.len() < num_int_digits {
                    m_int.push('0');
                }
                // Ensure a leading `'0'` when `num_int_digits == 0` (`.###E0`) for `round_to_increment`.
                if m_int.is_empty() {
                    m_int.push('0');
                }
                // Remaining significant digits form the mantissa fractional part.
                let m_frac: alloc::string::String = sig.chars().skip(num_int_digits).collect();
                // Return grouped scientific mantissa `(m_int, m_frac)` for increment rounding.
                (m_int, m_frac)
            }
        } else if scale_pow10 > 0 {
            // Percentage/per-mille non-scientific patterns compare the affix-scaled decimal against `inc`.
            (
                alloc::string::String::from(int_part),
                alloc::string::String::from(frac_part),
            )
        } else {
            // Unscaled non-scientific patterns compare the raw unsigned decimal directly against `inc`.
            let (orig_i, orig_f) = raw_unsigned.split_once('.').unwrap_or((raw_unsigned, ""));
            (
                alloc::string::String::from(orig_i),
                alloc::string::String::from(orig_f),
            )
        };
        // Round to `inc` using an arbitrary exact-preserving mode (`RoundHalfEven`) and compare
        // canonicalized integer/fractional parts: any mismatch proves `val` is not an exact
        // multiple of `inc`, so rounding would be required.
        let check_tf = check_f.trim_end_matches('0');
        if let Some((ri, rf)) = dfdl_kernel::shared::rounding::round_to_increment(
            // Integer digits of the normalized value or mantissa.
            &check_i,
            // Un-trimmed fractional digits of the normalized value or mantissa.
            &check_f,
            // Explicit increment string (e.g. `"0.05"` or `"1E-2"`).
            inc,
            // Any mode preserves exact multiples of `inc`; `RoundHalfEven` is canonical.
            dfdl_sir::types::TextNumberRoundingMode::RoundHalfEven,
            // Original sign flag for directed-mode consistency.
            is_neg,
        ) {
            // Strip leading integer zeros and trailing fractional zeros so `"00.50"` matches `"0.5"`.
            // If `round_to_increment` returns `None` (e.g. zero or non-numeric increment), no
            // increment rounding is performed and the check passes.
            let ri_norm = ri.trim_start_matches('0');
            let orig_i_norm = check_i.trim_start_matches('0');
            let rf_norm = rf.trim_end_matches('0');
            // Reject when increment rounding changed either the integer or fractional digits.
            if ri_norm != orig_i_norm || rf_norm != check_tf {
                // Report both the original value and the explicit increment in the Unparse Error.
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: rounding is required for value '{}' with increment '{}' but textNumberRoundingMode is 'roundUnnecessary'",
                        val_str, inc
                    ),
                ));
            }
        }
    }

    // Step 2: Check whether the pattern itself truncates/rounds non-zero digits.
    // Without a pattern, standard text numbers pass; zoned numbers default to pattern `"+0"`,
    // which permits zero fractional digits.
    let (pat, body) = match (pat_opt, body_opt) {
        // Both raw pattern string (for error diagnostics) and compiled positive body are present.
        (Some(pat), Some(body)) => (pat, body),
        // No compiled pattern available: only `Zoned` enforces its implicit integer-only `"+0"` pattern.
        _ => {
            // Implicit zoned default pattern `"+0"` cannot represent any non-zero fractional digit.
            if text_number_rep == TextNumberRep::Zoned && !trimmed_frac.is_empty() {
                let msg = alloc::format!(
                    "Unparse Error: rounding is required for value '{}' with zoned pattern '+0' but textNumberRoundingMode is 'roundUnnecessary'",
                    val_str
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
            // Standard text numbers without a pattern impose no digit truncation.
            return Ok(());
        }
    };
    // Dispatch on the positive sub-pattern kind: `@` counts the inclusive span from first to last
    // non-zero digit, whereas `V`, `P`, `E`, and `.` patterns bound fractional or scaled slots.
    let requires_rounding = if body.contains('@') {
        // `@` significant-digits pattern: span from first to last non-zero digit must fit in
        // the total count of `@` and `#` placeholders before any `E`.
        let mant_pat = body.split('E').next().unwrap_or(body);
        // Require at least 1 significant digit slot even for degenerate patterns.
        let max_sig = mant_pat
            .chars()
            .filter(|&c| c == '@' || c == '#')
            .count()
            .max(1);
        // Concatenate integer and non-zero-trimmed fractional digits to measure significant span.
        let all_digs = alloc::format!("{}{}", int_part, trimmed_frac);
        match (
            all_digs.bytes().position(|b| b != b'0'),
            all_digs.bytes().rposition(|b| b != b'0'),
        ) {
            // Significant span `(e - s + 1)` exceeding `max_sig` drops trailing non-zero digits.
            (Some(s), Some(e)) => e.saturating_sub(s).saturating_add(1) > max_sig,
            // Zero value (`all_digs` has no non-zero byte) never requires rounding.
            _ => false,
        }
    } else if let Some(v_idx) = body.find('V') {
        // `V` virtual decimal point pattern (DFDL §13.6.1): digits after `V` define the fixed
        // fractional scale (for example, `00V00` gives `v_scale = 2`); more non-zero fractional
        // digits than `v_scale` cannot be encoded without rounding.
        let after_v = body.get(v_idx.saturating_add(1)..).unwrap_or("");
        // Count contiguous digit/`#` placeholders immediately following `'V'`.
        let v_scale = after_v
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '#')
            .count();
        // Exceeding `v_scale` significant fractional digits would lose precision.
        trimmed_frac.len() > v_scale
    } else if body.starts_with('P') || body.ends_with('P') {
        // `P` scaling pattern (DFDL §13.6.1):
        // - Leading `P` (e.g. `PP00`, `p_left = 2`, `digit_slots = 2`) shifts the virtual decimal
        //   point left of the stored digits, requiring precision up to `p_left + digit_slots`
        //   fractional places.
        // - Trailing `P` (e.g. `00PP`, `p_right = 2`) multiplies by 10^p_right, so any fractional
        //   digits or non-zero digits in the last `p_right` integer positions are lost.
        let p_left = body.chars().take_while(|c| *c == 'P').count();
        let p_right = body.chars().rev().take_while(|c| *c == 'P').count();
        // Count total representable digit slots (`0`..`9` or `#`) in the pattern body.
        let digit_slots = body
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        if p_left > 0 {
            // Total encoded fractional scale is `p_left` implicit zeros + `digit_slots` stored digits.
            trimmed_frac.len() > p_left.saturating_add(digit_slots)
        } else {
            // Right-`P` pattern truncates fractional digits and the lowest `p_right` integer digits.
            let tail_start = int_part.len().saturating_sub(p_right);
            // Precision is lost if any fractional digit or any truncated trailing integer digit is non-zero.
            !trimmed_frac.is_empty()
                || int_part
                    .get(tail_start..)
                    .unwrap_or(int_part)
                    .bytes()
                    .any(|b| b != b'0')
        }
    } else if let Some(e_idx) = body.find('E') {
        // Scientific notation pattern (`E` without `@`): compute how many mantissa digits
        // (`int_slots + max_frac`) are retained for the value's normalized exponent, and check
        // whether the significant-digit span exceeds `kept`.
        let mant_pat = body.get(..e_idx).unwrap_or("");
        let (mi, mf) = mant_pat.split_once('.').unwrap_or((mant_pat, ""));
        // Count integer and fractional placeholder slots in the mantissa pattern.
        let int_digits_min = mi.chars().filter(char::is_ascii_digit).count();
        let raw_max_int = mi
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let min_frac = mf.chars().filter(char::is_ascii_digit).count();
        let max_frac = mf
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        // `.###E0` allows 0 integer digits; otherwise at least 1 integer digit is emitted.
        let allow_zero_int_sci =
            int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
        // Normalize integer digit bounds for scientific vs. engineering mantissa grouping.
        let min_int = if allow_zero_int_sci {
            0
        } else {
            int_digits_min.max(1)
        };
        let max_int = if allow_zero_int_sci {
            0
        } else {
            raw_max_int.max(min_int)
        };
        // Find the inclusive span `[first_nz..=last_nz]` of significant non-zero digits.
        let all_digs = alloc::format!("{}{}", int_part, trimmed_frac);
        let first_nz = all_digs.bytes().position(|b| b != b'0');
        let last_nz = all_digs.bytes().rposition(|b| b != b'0');
        match (first_nz, last_nz) {
            (Some(s), Some(e)) => {
                // Compute normalized base-10 exponent and resulting integer digit count in mantissa.
                let raw_exp = (int_part.len() as i64)
                    .saturating_sub(s as i64)
                    .saturating_sub(1);
                // Match engineering grouping (`1 + (raw_exp mod max_int)`) or fixed `min_int`.
                let int_slots = if allow_zero_int_sci {
                    0
                } else if max_int > min_int {
                    1usize.saturating_add(raw_exp.rem_euclid(max_int as i64) as usize)
                } else {
                    min_int
                };
                // Total significant digits representable without rounding = integer slots + max fractional slots.
                let kept = int_slots.saturating_add(max_frac);
                e.saturating_sub(s).saturating_add(1) > kept
            }
            // Zero magnitude never loses precision under scientific notation.
            _ => false,
        }
    } else {
        // Standard fixed/floating decimal pattern: count digit/`#` slots after `.` (0 if integer
        // pattern) and fail if `trimmed_frac` has more significant fractional digits.
        let max_frac_digits = if let Some(dot_pos) = body.find('.') {
            let start = dot_pos.saturating_add(1);
            // Only contiguous `#` and digit placeholders immediately after `.` count as
            // fractional slots; trailing literal characters or affixes terminate the count.
            body.get(start..)
                .unwrap_or("")
                .chars()
                .take_while(|c| *c == '#' || c.is_ascii_digit())
                .count()
        } else {
            // Integer-only patterns (no `'.'`) allow zero non-zero fractional digits.
            0
        };
        // Reject when non-zero fractional precision exceeds available fractional slots.
        trimmed_frac.len() > max_frac_digits
    };

    // Emit Unparse Error naming both the input value and pattern when precision would be lost.
    if requires_rounding {
        let msg = alloc::format!(
            "Unparse Error: rounding is required for value '{}' with pattern '{}' but textNumberRoundingMode is 'roundUnnecessary'",
            val_str, pat
        );
        return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
    }
    Ok(())
}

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
    let UnparseValueValidationSpec {
        max_hex_binary_length_in_bytes,
        representation,
        binary_number_rep,
        text_number_rep,
        decimal_signed,
        text_standard_base,
        length_kind,
        explicit_length,
        length_units,
        is_blob,
        ..
    } = *spec;
    // Guard 1: Binary-Coded Decimal (BCD) has no sign nibble and only encodes non-negative numbers.
    // Applies exclusively to binary integer and decimal types (`is_binary_number_type`), leaving
    // non-numeric types unaffected even if `binaryNumberRep="bcd"` is inherited in scope.
    if representation == Representation::Binary
        && binary_number_rep == BinaryNumberRep::Bcd
        && dfdl_core::util::is_binary_number_type(*st)
        && val.is_negative()
    {
        // Attach `BcdNegativeValue` error code for TDML diagnostic matching.
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: bcd only positive, cannot be negative: {}",
                val
            ),
        )
        .with_code(dfdl_core::error::DFDLErrorCode::BcdNegativeValue));
    }

    // Guard 2: Unsigned `xs:decimal` (`decimalSigned="no"`) in binary or zoned text cannot
    // represent negative values; distinguish text, packed/IBM4690 packed, and binary messages.
    if *st == dfdl_core::infoset::DfdlSimpleType::Decimal
        && (representation == Representation::Binary || text_number_rep == TextNumberRep::Zoned)
        && !decimal_signed
        && val.is_negative()
    {
        // Select a representation-specific diagnostic prefix for text vs packed vs binary decimals.
        let rep_msg = if representation == Representation::Text {
            // Zoned text decimal with `decimalSigned="no"`.
            "Text negative decimalSigned no"
        } else {
            // Binary representation: distinguish packed/IBM4690 packed from two's-complement binary.
            match binary_number_rep {
                BinaryNumberRep::Packed | BinaryNumberRep::Ibm4690Packed => {
                    "Packed binary negative decimalSigned no"
                }
                _ => "Binary negative decimalSigned no",
            }
        };
        // Report the unparse failure naming the representation mode and rejected negative value.
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: {}: cannot unparse negative value {} when decimalSigned is 'no'{}",
                rep_msg,
                val,
                // Preserve diagnostic suffix if type context ever aligns with `NonNegativeInteger`.
                if *st == dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger {
                    " (out of range for type xs:nonNegativeInteger)"
                } else {
                    ""
                }
            ),
        ));
    }

    // Guard 3: Non-base-10 standard text numbers (DFDL §13.6) are restricted to non-negative
    // integers; floats, doubles, and decimals raise a Schema Definition Error.
    if representation == Representation::Text
        && text_standard_base != 10
        && text_number_rep != TextNumberRep::Zoned
    {
        // Floating-point and decimal types do not support `textStandardBase` != 10.
        if matches!(
            st,
            dfdl_core::infoset::DfdlSimpleType::Float
                | dfdl_core::infoset::DfdlSimpleType::Double
                | dfdl_core::infoset::DfdlSimpleType::Decimal
        ) {
            // Non-integer numeric types with radix != 10 are a static schema definition error.
            let msg = alloc::format!(
                "Schema Definition Error: dfdl:textStandardBase=\"{}\" is only supported for integer types, not {}",
                text_standard_base,
                st.xsd_name()
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        // Integer types in non-base-10 text must be non-negative and lexically integral.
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
            // Non-base-10 text integers cannot encode negative magnitudes; `xs:nonNegativeInteger`
            // uses a type-specific out-of-range message.
            if val.is_negative() {
                // `xs:nonNegativeInteger` emits an explicit XSD subtype range error.
                if *st == dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is out of range for type xs:nonNegativeInteger when textStandardBase=\"{}\"",
                            val, text_standard_base
                        ),
                    ));
                }
                // All other signed/unsigned integer types fail with the base-specific negative error.
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                        val,
                        text_standard_base
                    ),
                ));
            }
            // Accept native integer variants directly (or `i128`-range strings/decimals), and for
            // larger `Decimal`/`String` magnitudes verify an integer part of pure ASCII digits
            // with an optional fractional part containing solely `'0'` (e.g. `"255.00"`).
            let is_valid_non_neg_int = if val.as_i128().is_some() {
                // Already a native integer or `i128`-parseable decimal/string literal.
                true
            } else if let DfdlValue::Decimal(s) | DfdlValue::String(s) = val {
                // Trim whitespace before inspecting optional sign and decimal fractional zeros.
                let trimmed = s.trim();
                // Allow signed zero (`"-0"`) or `'+'`-prefixed integers; negative non-zero was already rejected above.
                let unsigned = trimmed
                    .strip_prefix('+')
                    .or_else(|| trimmed.strip_prefix('-'))
                    .unwrap_or(trimmed);
                // Split at `'.'`; fractional part (if present) must contain only `'0'`s.
                let (int_p, frac_p) = unsigned.split_once('.').unwrap_or((unsigned, ""));
                !int_p.is_empty()
                    && int_p.bytes().all(|b| b.is_ascii_digit())
                    && frac_p.bytes().all(|b| b == b'0')
            } else {
                // Booleans, floats, hexBinary, and calendar values are not valid base-N integers.
                false
            };
            // Reject non-integral or non-numeric values before formatting into radix 2/8/16.
            if !is_valid_non_neg_int {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid integer for textStandardBase=\"{}\"",
                        val, text_standard_base
                    ),
                ));
            }
            // TDML parity (TextStandardBase.tdml::non_base_10_unparse_out_of_range): skip narrow
            // XSD subtype range checks (e.g. xs:byte) when unparsing non-base-10 integer literals.
            return Ok(());
        }
    }

    // Fast-path: When the infoset value matches the expected simple type, it is already valid by definition,
    // except explicit binary integer bit-width bounds must still be verified.
    // Note: `Decimal`, `Integer`, `NonNegativeInteger`, `HexBinary`, and calendar types are
    // intentionally excluded here because they still require lexical, length, or date validation.
    match (st, val) {
        // Signed fixed-width integer variants matching their exact XSD simple type.
        (dfdl_core::infoset::DfdlSimpleType::Int, DfdlValue::Int(_))
        | (dfdl_core::infoset::DfdlSimpleType::Long, DfdlValue::Long(_))
        | (dfdl_core::infoset::DfdlSimpleType::Short, DfdlValue::Short(_))
        | (dfdl_core::infoset::DfdlSimpleType::Byte, DfdlValue::Byte(_))
        // Unsigned fixed-width integer variants matching their exact XSD simple type.
        | (dfdl_core::infoset::DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(_))
        | (dfdl_core::infoset::DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(_))
        | (dfdl_core::infoset::DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(_))
        | (dfdl_core::infoset::DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(_))
        // Non-integer scalar variants whose Rust representation guarantees XSD type validity.
        | (dfdl_core::infoset::DfdlSimpleType::Boolean, DfdlValue::Boolean(_))
        | (dfdl_core::infoset::DfdlSimpleType::Float, DfdlValue::Float(_))
        | (dfdl_core::infoset::DfdlSimpleType::Double, DfdlValue::Double(_))
        | (dfdl_core::infoset::DfdlSimpleType::String, DfdlValue::String(_)) => {
            // Even native-typed integers must fit into narrow explicit binary bit widths (e.g., 5-bit `xs:int`).
            check_explicit_binary_int_bit_bounds_core(val, st, spec)?;
            // Fast-path validation succeeded; skip the per-type slow-path match below.
            return Ok(());
        }
        // Any mismatched `(st, val)` pair or lexical/opaque/calendar type falls through to full validation.
        _ => {}
    }

    // Cross-type and lexical validation for each XSD simple type when the infoset `DfdlValue`
    // variant does not already match `st` on the fast path.
    match st {
        // Signed 32-bit integer (`xs:int`): range `[-2^31, 2^31 - 1]`.
        dfdl_core::infoset::DfdlSimpleType::Int => {
            // Prefer exact `i128` conversion when `val` is numeric or an integer-formatted string;
            // fall back to trimmed string parsing for overflow/malformed lexical rejection.
            if let Some(val_num) = val.as_i128() {
                // Reject values outside `i32::MIN..=i32::MAX`.
                i32::try_from(val_num).map_err(|_| {
                    // Format diagnostic with the unparsed infoset value.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:int", val),
                    )
                })?;
            } else {
                // Extract raw string or render non-string variant (e.g. `Boolean`, `Float`) to test lexical `i32`.
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` slice directly to avoid extra allocation.
                    DfdlValue::String(s) => s.trim(),
                    // Render non-string variants (`Decimal`, `Float`, etc.) into `str_rep`.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // Reject non-integral or overflowing text representations.
                trimmed.parse::<i32>().map_err(|_| {
                    // Report trimmed invalid token in the Unparse Error.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:int", trimmed),
                    )
                })?;
            }
        }
        // Signed 64-bit integer (`xs:long`): range `[-2^63, 2^63 - 1]`.
        dfdl_core::infoset::DfdlSimpleType::Long => {
            // Validate via `i64::try_from` on `i128`-convertible values, else parse trimmed text.
            if let Some(val_num) = val.as_i128() {
                // Reject values outside `i64::MIN..=i64::MAX` (e.g. large `UnsignedLong`).
                i64::try_from(val_num).map_err(|_| {
                    // Format diagnostic with the out-of-range value.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:long", val),
                    )
                })?;
            } else {
                // Format non-`i128` variants and require valid `xs:long` lexical syntax.
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` directly without reformatting.
                    DfdlValue::String(s) => s.trim(),
                    // Format non-string variants into temporary buffer.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // Parse trimmed text as signed 64-bit integer.
                trimmed.parse::<i64>().map_err(|_| {
                    // Report invalid lexical token for `xs:long`.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:long", trimmed),
                    )
                })?;
            }
        }
        // Signed 16-bit integer (`xs:short`): range `[-32768, 32767]`.
        dfdl_core::infoset::DfdlSimpleType::Short => {
            // Validate via `i16::try_from` on `i128`-convertible values, else parse trimmed text.
            if let Some(val_num) = val.as_i128() {
                // Reject values outside `i16::MIN..=i16::MAX`.
                i16::try_from(val_num).map_err(|_| {
                    // Format diagnostic with the out-of-range value.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:short", val),
                    )
                })?;
            } else {
                // Format non-`i128` variants and require valid `xs:short` lexical syntax.
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` directly without reformatting.
                    DfdlValue::String(s) => s.trim(),
                    // Format non-string variants into temporary buffer.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // Parse trimmed text as signed 16-bit integer.
                trimmed.parse::<i16>().map_err(|_| {
                    // Report invalid lexical token for `xs:short`.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:short", trimmed),
                    )
                })?;
            }
        }
        // Signed 8-bit integer (`xs:byte`): range `[-128, 127]`.
        dfdl_core::infoset::DfdlSimpleType::Byte => {
            // Validate via `i8::try_from` on `i128`-convertible values, else parse trimmed text.
            if let Some(val_num) = val.as_i128() {
                // Reject values outside `i8::MIN..=i8::MAX`.
                i8::try_from(val_num).map_err(|_| {
                    // Format diagnostic with the out-of-range value.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:byte", val),
                    )
                })?;
            } else {
                // Format non-`i128` variants and require valid `xs:byte` lexical syntax.
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` directly without reformatting.
                    DfdlValue::String(s) => s.trim(),
                    // Format non-string variants into temporary buffer.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // Parse trimmed text as signed 8-bit integer.
                trimmed.parse::<i8>().map_err(|_| {
                    // Report invalid lexical token for `xs:byte`.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:byte", trimmed),
                    )
                })?;
            }
        }
        // Unsigned 64-bit integer (`xs:unsignedLong`): range `[0, 2^64 - 1]`.
        dfdl_core::infoset::DfdlSimpleType::UnsignedLong => {
            // Reject strictly negative values upfront; `"-0"` is permitted and normalized below.
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedLong",
                        val
                    ),
                ));
            }
            // Check exact `u64` capacity when `val` converts to `i128`.
            if let Some(val_num) = val.as_i128() {
                // Reject negative or > `u64::MAX` magnitudes.
                u64::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedLong",
                            val
                        ),
                    )
                })?;
            } else {
                // Extract trimmed lexical text for non-`i128` values (including huge `> i128::MAX` strings).
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` slice directly.
                    DfdlValue::String(s) => s.trim(),
                    // Render non-string variants into `str_rep`.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // XSD unsigned integers accept `"-0"` (all zeros with leading `'-'`), whereas
                // Rust's `u64::from_str` rejects any `'-'` prefix; non-zero negatives were already
                // rejected by `val.is_negative()` above.
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    // Only collapse `'-'` followed exclusively by `'0'`s; keep negative non-zeros failing.
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                // Parse normalized text into `u64` to enforce `0..=u64::MAX`.
                norm.parse::<u64>().map_err(|_| {
                    // Preserve original `trimmed` token in the diagnostic message.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedLong",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        // Unsigned 32-bit integer (`xs:unsignedInt`): range `[0, 2^32 - 1]`.
        dfdl_core::infoset::DfdlSimpleType::UnsignedInt => {
            // Reject strictly negative values upfront before checking 32-bit unsigned capacity.
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!("Unparse Error: Value {} is not a valid xs:unsignedInt", val),
                ));
            }
            // Check exact `u32` capacity when `val` converts to `i128`.
            if let Some(val_num) = val.as_i128() {
                // Reject negative or > `u32::MAX` magnitudes.
                u32::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedInt",
                            val
                        ),
                    )
                })?;
            } else {
                // Extract trimmed lexical text for non-`i128` variants.
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` slice directly.
                    DfdlValue::String(s) => s.trim(),
                    // Render non-string variants into `str_rep`.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // Normalize signed zero (`"-0"`, `"-00"`) to `"0"` for Rust unsigned parsing.
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    // Collapse `'-'` + all `'0'` digits to `"0"`.
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                // Parse normalized text into `u32` to enforce `0..=u32::MAX`.
                norm.parse::<u32>().map_err(|_| {
                    // Preserve original `trimmed` token in the diagnostic message.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedInt",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        // Unsigned 16-bit integer (`xs:unsignedShort`): range `[0, 65535]`.
        dfdl_core::infoset::DfdlSimpleType::UnsignedShort => {
            // Reject strictly negative values upfront before checking 16-bit unsigned capacity.
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedShort",
                        val
                    ),
                ));
            }
            // Check exact `u16` capacity when `val` converts to `i128`.
            if let Some(val_num) = val.as_i128() {
                // Reject negative or > `u16::MAX` magnitudes.
                u16::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedShort",
                            val
                        ),
                    )
                })?;
            } else {
                // Extract trimmed lexical text for non-`i128` variants.
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` slice directly.
                    DfdlValue::String(s) => s.trim(),
                    // Render non-string variants into `str_rep`.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // Normalize signed zero (`"-0"`, `"-00"`) to `"0"` for Rust unsigned parsing.
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    // Collapse `'-'` + all `'0'` digits to `"0"`.
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                // Parse normalized text into `u16` to enforce `0..=u16::MAX`.
                norm.parse::<u16>().map_err(|_| {
                    // Preserve original `trimmed` token in the diagnostic message.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedShort",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        // Unsigned 8-bit integer (`xs:unsignedByte`): range `[0, 255]`.
        dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {
            // Reject strictly negative values upfront before checking 8-bit unsigned capacity.
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedByte",
                        val
                    ),
                ));
            }
            // Check exact `u8` capacity when `val` converts to `i128`.
            if let Some(val_num) = val.as_i128() {
                // Reject negative or > `u8::MAX` magnitudes.
                u8::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedByte",
                            val
                        ),
                    )
                })?;
            } else {
                // Extract trimmed lexical text for non-`i128` variants.
                let str_rep;
                let trimmed = match val {
                    // Borrow `String` slice directly.
                    DfdlValue::String(s) => s.trim(),
                    // Render non-string variants into `str_rep`.
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                // Normalize signed zero (`"-0"`, `"-00"`) to `"0"` for Rust unsigned parsing.
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    // Collapse `'-'` + all `'0'` digits to `"0"`.
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                // Parse normalized text into `u8` to enforce `0..=u8::MAX`.
                norm.parse::<u8>().map_err(|_| {
                    // Preserve original `trimmed` token in the diagnostic message.
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedByte",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        // IEEE 754 64-bit float (`xs:double`): numeric variants (including cross-width `Float` and
        // all fixed-width integers) are unconditionally valid; string/decimal variants must satisfy
        // exact XSD lexical grammar (`INF`, `-INF`, `NaN` case-sensitively) and parse as `f64`.
        dfdl_core::infoset::DfdlSimpleType::Double => match val {
            // Finite/non-finite float variants and all integer types widen cleanly to `f64`.
            DfdlValue::Double(_)
            | DfdlValue::Float(_)
            | DfdlValue::Byte(_)
            | DfdlValue::Short(_)
            | DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::UnsignedByte(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_) => {}
            DfdlValue::String(ref s) | DfdlValue::Decimal(ref s) => {
                // Trim surrounding XML whitespace before checking XSD float lexical syntax.
                let trimmed = s.trim();
                // Reject non-XSD float spellings (e.g., lowercase `"nan"` or `"inf"`) as well
                // as strings that fail Rust's `f64` parser.
                if !dfdl_core::infoset::value::is_valid_xsd_float_lexical(trimmed)
                    || trimmed.parse::<f64>().is_err()
                {
                    // Emit Unparse Error containing the invalid trimmed `xs:double` literal.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:double",
                            trimmed
                        ),
                    ));
                }
            }
            // Reject incompatible infoset variants (e.g. `Boolean`, `HexBinary`, calendar types).
            _ => {
                // Return static diagnostic when the variant has no numeric/lexical double form.
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:double",
                ));
            }
        },
        // IEEE 754 32-bit float (`xs:float`): check finite `Double -> Float` narrowing overflow (`AUD-M09`).
        dfdl_core::infoset::DfdlSimpleType::Float => match val {
            DfdlValue::Double(d) => {
                if d.is_finite() && (*d as f32).is_infinite() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is out of range for xs:float", d),
                    ));
                }
            }
            // Single-precision float and fixed-width integer variants are accepted without lexical re-parsing.
            DfdlValue::Float(_)
            | DfdlValue::Byte(_)
            | DfdlValue::Short(_)
            | DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::UnsignedByte(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_) => {}
            DfdlValue::String(ref s) | DfdlValue::Decimal(ref s) => {
                // Trim surrounding XML whitespace before checking XSD float lexical syntax.
                let trimmed = s.trim();
                // Reject non-canonical special literals and malformed mantissa/exponent strings.
                if !dfdl_core::infoset::value::is_valid_xsd_float_lexical(trimmed)
                    || trimmed.parse::<f32>().is_err()
                {
                    // Emit Unparse Error containing the invalid trimmed `xs:float` literal.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:float", trimmed),
                    ));
                }
            }
            // Reject non-numeric infoset variants (`Boolean`, `HexBinary`, calendar types).
            _ => {
                // Return static diagnostic when the variant has no numeric/lexical float form.
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:float",
                ));
            }
        },
        // Opaque byte sequence (`xs:hexBinary`) and Daffodil blob URIs:
        // verifies hex syntax, blob URI validity, XSD `maxLength`, and explicit length bounds.
        dfdl_core::infoset::DfdlSimpleType::HexBinary => {
            if let DfdlValue::String(ref s) = val {
                // Strip leading/trailing XML whitespace around the hex string or blob URI.
                let clean = s.trim();
                // Blob-annotated `xs:hexBinary` elements carry a URI in the infoset string:
                // reject whitespace/quotes, non-`file:` URI schemes, and unreadable blob targets.
                if is_blob {
                    // Internal whitespace or single quotes make a blob URI invalid.
                    if clean.chars().any(|c| c.is_whitespace() || c == '\'') {
                        // Surface illegal-character error before parsing the URI scheme.
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Illegal character in blob URI: {}",
                                clean
                            ),
                        ));
                    }
                    // Inspect URI scheme before `':'`: only `file:` is permitted for blob streams.
                    if let Some((scheme, _)) = clean.split_once(':') {
                        // File URIs: verify readability under `std`; fail on unreadable targets or `#![no_std]` (`AUD-M09`).
                        if scheme.eq_ignore_ascii_case("file") {
                            #[cfg(feature = "std")]
                            {
                                let path = clean
                                    .strip_prefix("file://")
                                    .or_else(|| clean.strip_prefix("FILE://"))
                                    .or_else(|| clean.split_once(':').map(|(_, rest)| rest))
                                    .unwrap_or("");
                                if !path.is_empty() && std::fs::File::open(path).is_ok() {
                                    return Ok(());
                                }
                            }
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Unable to open blob for reading: {}",
                                    clean
                                ),
                            ));
                        // Any RFC 3986 scheme other than `file:` (e.g. `http:`, `https:`) is disallowed.
                        } else if scheme
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
                        {
                            // Report non-file URI scheme violation.
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Blob URI must be a file: {}",
                                    clean
                                ),
                            ));
                        }
                    } else {
                        // Bare relative paths without a `scheme:` prefix fail to open as blob URIs
                        // because Daffodil requires an explicit `file:` scheme in the infoset URI.
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Unable to open blob for reading: {}",
                                clean
                            ),
                        ));
                    }
                }
                // Each octet requires exactly two ASCII hex digits (`[0-9a-fA-F]`).
                if clean.len() % 2 != 0 {
                    // Odd character count cannot decode into whole bytes.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:hexBinary: even number of characters required",
                            clean
                        ),
                    ));
                }
                // Reject any character outside `'0'..='9'`, `'a'..='f'`, `'A'..='F'`.
                if !clean.chars().all(|c| c.is_ascii_hexdigit()) {
                    // Report presence of non-hexadecimal characters.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:hexBinary: invalid hex digits",
                            clean
                        ),
                    ));
                }
                // Enforce optional schema `xs:maxLength` facet (in decoded bytes).
                if let Some(max_len) = max_hex_binary_length_in_bytes {
                    // Two hex characters encode one byte.
                    let hex_len = clean.len() / 2;
                    if hex_len > max_len {
                        // Reject payloads exceeding the XSD `maxLength` facet.
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                                hex_len, max_len
                            ),
                        ));
                    }
                }
                // When `lengthKind="explicit"`, ensure decoded octets do not exceed `ceil(exp_bits / 8)`.
                if length_kind == LengthKind::Explicit {
                    if let Some(exp_len) = explicit_length {
                        // Convert explicit length from bits or bytes/characters into total bits.
                        let exp_bits = match length_units {
                            // `Bits` length already expresses bit count directly.
                            LengthUnits::Bits => exp_len,
                            // `Bytes` and `Characters` scale by 8 bits per byte/octet.
                            LengthUnits::Bytes | LengthUnits::Characters => {
                                exp_len.saturating_mul(8)
                            }
                        };
                        let data_bytes = clean.len() / 2;
                        // Partial trailing bits round up to the nearest byte capacity for byte-aligned hex.
                        let max_bytes = exp_bits.div_ceil(8);
                        if data_bytes > max_bytes {
                            // Match Daffodil's error subject label between blob and standard hexBinary elements.
                            let label = if is_blob {
                                "Blob length"
                            } else {
                                "xs:hexBinary calculated length"
                            };
                            // Report bit-length overflow relative to the explicit field width.
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: {} ({} bits) exceeds explicit length ({} bits) (is greater than explicit length)",
                                    label, data_bytes.saturating_mul(8), exp_bits
                                ),
                            ));
                        }
                    }
                }
            } else if let DfdlValue::HexBinary(ref b) = val {
                // Pre-decoded byte buffer: skip hex-character and odd-length checks, and enforce
                // optional `xs:maxLength` facet directly against the raw byte count.
                if let Some(max_len) = max_hex_binary_length_in_bytes {
                    // Reject byte buffers longer than `max_len`.
                    if b.len() > max_len {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                                b.len(), max_len
                            ),
                        ));
                    }
                }
                // When `lengthKind="explicit"`, ensure raw byte length fits within `ceil(exp_bits / 8)`.
                if length_kind == LengthKind::Explicit {
                    if let Some(exp_len) = explicit_length {
                        // Normalize `explicit_length` into bits using `length_units`.
                        let exp_bits = match length_units {
                            // `Bits` length is already measured in bits.
                            LengthUnits::Bits => exp_len,
                            // `Bytes` and `Characters` convert to bits by multiplying by 8.
                            LengthUnits::Bytes | LengthUnits::Characters => {
                                exp_len.saturating_mul(8)
                            }
                        };
                        let max_bytes = exp_bits.div_ceil(8);
                        // Fail if the byte vector's bit length exceeds the explicit field width.
                        if b.len() > max_bytes {
                            // Choose blob vs. hexBinary diagnostic prefix.
                            let label = if is_blob {
                                "Blob length"
                            } else {
                                "xs:hexBinary calculated length"
                            };
                            // Emit explicit-length overflow error in bits.
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: {} ({} bits) exceeds explicit length ({} bits) (is greater than explicit length)",
                                    label, b.len().saturating_mul(8), exp_bits
                                ),
                            ));
                        }
                    }
                }
            } else {
                // Non-string, non-byte variants cannot represent `xs:hexBinary`.
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:hexBinary",
                ));
            }
        }
        // XSD boolean (`xs:boolean`): accepts native booleans or lexical `"true"`, `"false"`, `"1"`, `"0"`.
        dfdl_core::infoset::DfdlSimpleType::Boolean => match val {
            // Native boolean values are valid by construction.
            DfdlValue::Boolean(_) => {}
            DfdlValue::String(ref s) => {
                // Only the four canonical XSD `xs:boolean` lexical tokens are valid (case-sensitive).
                let trimmed = s.trim();
                if !matches!(trimmed, "true" | "false" | "1" | "0") {
                    // Reject non-canonical boolean spellings such as `"TRUE"` or `"yes"`.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value '{}' is not a valid xs:boolean",
                            trimmed
                        ),
                    ));
                }
            }
            _ => {
                // Format numeric/other variants (e.g., `Int(0)` / `Int(1)`) and apply the same XSD token check.
                let str_rep = alloc::format!("{}", val);
                let trimmed = str_rep.trim();
                if !matches!(trimmed, "true" | "false" | "1" | "0") {
                    // Reject numbers other than `0`/`1` or incompatible variants.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value '{}' is not a valid xs:boolean",
                            trimmed
                        ),
                    ));
                }
            }
        },
        // XSD calendar types (`xs:date`, `xs:time`, `xs:dateTime`): validate canonical ISO-8601
        // syntax using stack-allocated formatting for typed calendar variants.
        dfdl_core::infoset::DfdlSimpleType::Date
        | dfdl_core::infoset::DfdlSimpleType::Time
        | dfdl_core::infoset::DfdlSimpleType::DateTime => {
            let str_rep;
            // Reuse a stack buffer to serialize typed `Time`/`Date`/`DateTime` values without heap allocation.
            let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
            let clean = match val {
                // String calendar literals are trimmed directly.
                DfdlValue::String(s) => s.as_str().trim(),
                // Typed calendar variants serialize into the stack buffer for unified validation.
                DfdlValue::Time(t) => t.as_str_in(&mut cal_buf).trim(),
                DfdlValue::Date(d) => d.as_str_in(&mut cal_buf).trim(),
                DfdlValue::DateTime(dt) => dt.as_str_in(&mut cal_buf).trim(),
                // Format any remaining variant (will fail temporal parsing below).
                _ => {
                    str_rep = alloc::format!("{}", val);
                    str_rep.trim()
                }
            };
            // Infoset calendar dates use proleptic ISO-8601 / XSD 1.1 numbering (0000 = 1 BC,
            // -0004 = 5 BC leap year) matching `parse.rs` / `format.rs`.
            let allow_year_zero = true;
            // Validate calendar syntax against the specific XSD temporal subtype.
            match st {
                dfdl_core::infoset::DfdlSimpleType::Time => {
                    // Reject strings not conforming to `hh:mm:ss[.fff][Z|±hh:mm]`.
                    if !is_valid_xs_time(clean) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value '{}' is not a valid xs:time",
                                clean
                            ),
                        ));
                    }
                }
                dfdl_core::infoset::DfdlSimpleType::Date => {
                    // Reject invalid calendar dates, leap-day mismatches, or bad timezone offsets.
                    if !is_valid_xs_date(clean, allow_year_zero) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value '{}' is not a valid xs:date",
                                clean
                            ),
                        ));
                    }
                }
                dfdl_core::infoset::DfdlSimpleType::DateTime
                    if !is_valid_xs_date_time(clean, allow_year_zero) =>
                {
                    // Reject invalid combined `dateTtime` strings.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value '{}' is not a valid xs:dateTime",
                            clean
                        ),
                    ));
                }
                // Valid `DateTime` falls through with no error.
                _ => {}
            }
        }
        // Arbitrary-precision decimal and integer types (`xs:decimal`, `xs:integer`, `xs:nonNegativeInteger`).
        dfdl_core::infoset::DfdlSimpleType::Decimal
        | dfdl_core::infoset::DfdlSimpleType::Integer
        | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger => {
            // Obtain trimmed lexical text from `Decimal`/`String` directly or format other variants.
            let str_rep;
            let trimmed = match val {
                // Borrow `Decimal` or `String` payload directly.
                DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim(),
                // Render numeric/other variants into `str_rep` for unified lexical checking.
                _ => {
                    str_rep = alloc::format!("{}", val);
                    str_rep.trim()
                }
            };
            // `xs:nonNegativeInteger`: reject fractional points and non-digit tokens; treat signed
            // zero (`"-0"`, `"-000"`) as valid `0` while rejecting all strictly negative inputs.
            if *st == dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger {
                // Treat `"-0"` / `"-000"` as `0`, which belongs to `xs:nonNegativeInteger`.
                let is_neg_zero = trimmed
                    .strip_prefix('-')
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b == b'0'));
                // Strip optional leading `'+'` before verifying pure ASCII integer digits.
                let unsigned_body = trimmed.strip_prefix('+').unwrap_or(trimmed);
                let is_non_neg_int = is_neg_zero
                    || (!trimmed.starts_with('-')
                        && !trimmed.contains('.')
                        && !unsigned_body.is_empty()
                        && unsigned_body.chars().all(|c| c.is_ascii_digit()));
                if !is_non_neg_int {
                    // Reject negative magnitudes, fractional points, or non-digit characters.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:nonNegativeInteger (out of range for type xs:nonNegativeInteger)",
                            trimmed
                        ),
                    ));
                }
            } else if *st == dfdl_core::infoset::DfdlSimpleType::Integer {
                // `xs:integer`: optional `'+'`/`'-'` sign followed by one or more ASCII digits, no `'.'`.
                let int_body = trimmed
                    .strip_prefix('+')
                    .or_else(|| trimmed.strip_prefix('-'))
                    .unwrap_or(trimmed);
                // Reject empty bodies, fractional points, exponents, or non-ASCII digits.
                let is_int = !trimmed.contains('.')
                    && !int_body.is_empty()
                    && int_body.chars().all(|c| c.is_ascii_digit());
                if !is_int {
                    // Emit Unparse Error for invalid `xs:integer` lexical form.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:integer",
                            trimmed
                        ),
                    ));
                }
            } else {
                // `xs:decimal`: pass `allow_exponent = true` because infoset strings or formatted
                // scientific decimals may include `e`/`E` before unparsing.
                if !dfdl_kernel::shared::coercion::is_valid_decimal_lexical(trimmed, true) {
                    // Reject malformed decimal strings (e.g., multiple dots, bare signs, alphabetic text).
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:decimal",
                            trimmed
                        ),
                    ));
                }
            }
        }
        // Remaining simple types (such as `xs:string` with non-String variants) require no extra lexical check.
        _ => {}
    }

    // Final stage: enforce explicit binary integer/decimal bit-width limits when applicable.
    check_explicit_binary_int_bit_bounds_core(val, st, spec)?;
    // All representation, type, lexical, and binary bit-bounds checks passed.
    Ok(())
}

/// Verifies explicit binary integer and scaled-decimal bit-width bounds.
///
/// Active only when `representation="binary"`, `binaryNumberRep="binary"`,
/// `lengthKind="explicit"`, and `explicit_length` resolves to a bit width in `[1..=63]`
/// (lengths `0` or `>= 64` bits are skipped because all standard Rust integer types fit in 64+ bits).
///
/// For `xs:decimal` values stored as `DfdlValue::Decimal`, applies `binary_decimal_virtual_point`
/// via `scale_decimal_string_exact` before checking whether the resulting integer magnitude fits:
/// - **Unsigned** (`!effective_binary_signed`): `[0, 2^bits - 1]`.
/// - **Signed, 1 bit**: `[-1, 1]` (permissive 1-bit edge case).
/// - **Signed, 2..=63 bits**: `[-2^(bits-1), 2^(bits-1) - 1]`, or `[-2^(bits-1), 2^bits - 1]`
///   when `has_output_value_calc` is `true` so OVC expressions may supply unsigned bit patterns
///   (for example, `255` into an 8-bit `xs:int`).
///
/// # Arguments
///
/// - `val`: Scalar infoset value to bounds-check.
/// - `st`: Element's schema simple type (`DfdlSimpleType`).
/// - `representation`: Physical representation (`Binary` required to run).
/// - `binary_number_rep`: Binary encoding (`Binary` required to run).
/// - `length_kind`: Element `dfdl:lengthKind` (`Explicit` required to run).
/// - `explicit_length`: Explicit `dfdl:length` magnitude in `length_units`, if known.
/// - `length_units`: Units (`Bits`, `Bytes`, `Characters`) of `explicit_length`.
/// - `decimal_signed`: Whether `dfdl:decimalSigned="yes"` for `xs:decimal`.
/// - `binary_decimal_virtual_point`: Base-10 virtual decimal scaling exponent for `xs:decimal`.
/// - `has_output_value_calc`: `true` if `dfdl:outputValueCalc` computes this element.
///
/// # Returns
///
/// `Ok(())` if the check is inapplicable or `val` fits in `bits`; `Err(DFDLError)` with
/// `DFDLErrorKind::Unparse` on overflow or out-of-range sign.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if:
/// - `val` is a `Decimal` whose `scale_decimal_string_exact` call fails or overflows `u128`/`i128`.
/// - Unsigned `val` falls outside `[0, 2^bits - 1]`.
/// - 1-bit signed `val` falls outside `[-1, 1]`.
/// - `2..=63`-bit signed `val` falls outside `[min_val, max_val]`.
///
/// # Edge Cases
///
/// - **Bit lengths `0` or `>= 64`**: Skipped immediately; 64-bit+ binary fields are already
///   bounded by XSD type limits checked earlier in `validate_unparse_value_core`.
/// - **OVC unsigned bit patterns**: When `has_output_value_calc` is `true`, signed types allow
///   values up to `2^bits - 1` (not just `2^(bits-1) - 1`) so computed bit masks pass.
/// - **`LengthUnits::Characters`**: Treated identically to `LengthUnits::Bytes` (`* 8` bits)
///   for explicit binary integer sizing.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
fn check_explicit_binary_int_bit_bounds_core(
    val: &DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    spec: &UnparseValueValidationSpec,
) -> DFDLResult<()> {
    let UnparseValueValidationSpec {
        representation,
        binary_number_rep,
        length_kind,
        explicit_length,
        length_units,
        decimal_signed,
        binary_decimal_virtual_point,
        has_output_value_calc,
        ..
    } = *spec;
    // Only two's-complement / unsigned binary integers with explicit length have variable bit bounds.
    // Text, BCD, Packed, and variable-length elements do not enforce fixed N-bit integer capacity here.
    if representation != Representation::Binary
        || binary_number_rep != BinaryNumberRep::Binary
        || length_kind != LengthKind::Explicit
    {
        return Ok(());
    }
    // Dynamic or unresolved explicit lengths cannot be bounds-checked statically at this stage.
    let Some(explicit_len) = explicit_length else {
        return Ok(());
    };
    // Convert explicit length to bit width; skip 0-bit or >= 64-bit fields (covered by XSD type bounds).
    let bits = match length_units {
        // Length is already specified in bits.
        LengthUnits::Bits => explicit_len,
        // Bytes and characters convert to bits via saturating multiplication by 8.
        LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
    };
    // 0-bit fields hold no value bits, and 64+ bit fields fit all native 64-bit XSD integers.
    if bits == 0 || bits >= 64 {
        return Ok(());
    }
    // Determine effective signedness: `decimalSigned` only affects `xs:decimal`.
    let eff_signed = dfdl_core::util::effective_binary_signed(*st, decimal_signed);
    // For `xs:decimal` stored as text, shift by `binaryDecimalVirtualPoint` to obtain the exact
    // underlying integer value that will be encoded into `bits` (positive shifts multiply by
    // 10^vp; negative shifts require trailing zeros so no fractional precision is lost).
    let scaled_i128_opt = if *st == dfdl_core::infoset::DfdlSimpleType::Decimal {
        if let DfdlValue::Decimal(s) = val {
            // Shift decimal digits by `binary_decimal_virtual_point`; fails if non-integer remainder remains.
            let (is_neg, scaled_digits) =
                dfdl_core::util::scale_decimal_string_exact(s, binary_decimal_virtual_point)?;
            // Parse the unsigned scaled integer magnitude; overflow beyond `u128` cannot fit in < 64 bits.
            let abs_u128 = scaled_digits.parse::<u128>().map_err(|_| {
                // Report scaled decimal overflow against the target bit count.
                DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} cannot fit in binary number {} bit(s)",
                        val,
                        bits
                    ),
                )
            })?;
            // Convert unsigned magnitude to signed `i128` without overflow; `abs_u128 == 2^127` with
            // `is_neg == true` cannot occur from a `< 64`-bit field and safely maps to an error.
            let signed = i128::try_from(abs_u128)
                .ok()
                .and_then(|v| if is_neg { v.checked_neg() } else { Some(v) })
                .ok_or_else(|| {
                    // Reject values exceeding `i128` range (well past any `< 64`-bit field).
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} cannot fit in binary number {} bit(s)",
                            val,
                            bits
                        ),
                    )
                })?;
            Some(signed)
        } else {
            // Non-`Decimal` variant on a `Decimal` element (e.g. integer literal) checks directly.
            val.as_i128()
        }
    } else {
        // Standard integer elements extract their `i128` magnitude directly without virtual-point scaling.
        val.as_i128()
    };
    // Non-integral values (e.g., floats) do not apply to integer bit-bounds checking.
    let Some(v_i128) = scaled_i128_opt else {
        return Ok(());
    };
    // Invert `eff_signed` for readability in the signed/unsigned range check below.
    let is_unsigned = !eff_signed;

    if is_unsigned {
        // Unsigned N-bit range: `[0, 2^N - 1]`. Safe shift since `1 <= bits <= 63`.
        let max_val = (1_i128 << bits).saturating_sub(1);
        if v_i128 < 0 || v_i128 > max_val {
            // Report unsigned binary bit-width violation.
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in unsigned binary number {} bit(s)",
                    val,
                    bits
                ),
            ));
        }
    } else if bits == 1 {
        // 1-bit signed edge case: permits `-1`, `0`, or `1` (both signed `-1` and OVC unsigned `1`)
        // without requiring a separate `has_output_value_calc` branch.
        if !(-1..=1).contains(&v_i128) {
            // Reject magnitudes outside `[-1, 1]` for a 1-bit signed field.
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
                    val,
                    bits
                ),
            ));
        }
    } else {
        // Compute half-range `2^(bits - 1)` safely for `2 <= bits < 64` (shift amount `1..=62`
        // cannot overflow `i128`, and `checked_shl` + `unwrap_or(0)` avoids panics).
        let half = 1_i128
            .checked_shl((bits.saturating_sub(1)) as u32)
            .unwrap_or(0);
        // Two's-complement minimum is `-2^(bits - 1)`.
        let min_val = 0_i128.saturating_sub(half);
        // Signed two's-complement N-bit range is [-2^(N-1), 2^(N-1) - 1], except for OVC
        // elements where DFDL allows unsigned bit-pattern values (e.g., 255 in 8-bit xs:int).
        let max_val = if has_output_value_calc {
            // OVC upper bound permits full unsigned `2^bits - 1`.
            1_i128
                .checked_shl(bits as u32)
                .unwrap_or(i128::MAX)
                .saturating_sub(1)
        } else {
            // Standard signed two's-complement upper bound `2^(bits - 1) - 1`.
            half.saturating_sub(1)
        };
        // Reject values below `min_val` or above `max_val`.
        if v_i128 < min_val || v_i128 > max_val {
            // Report signed binary bit-width violation.
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
                    val,
                    bits
                ),
            ));
        }
    }
    Ok(())
}

/// Validates whether `clean` conforms to the XSD `xs:time` lexical representation.
///
/// Delegates to `kernel::shared::calendar::parse_xsd_time_str`, accepting `hh:mm:ss[.fff][Z|±hh:mm]`.
///
/// # Arguments
///
/// - `clean`: Whitespace-trimmed candidate `xs:time` string.
///
/// # Returns
///
/// `true` if `clean` parses as a valid `xs:time`, else `false`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`time`)
#[inline]
fn is_valid_xs_time(clean: &str) -> bool {
    // Delegate to the shared ISO-8601 / XSD time parser in `kernel::shared::calendar`,
    // discarding parsed components since unparse validation only checks lexical validity.
    dfdl_kernel::shared::calendar::parse_xsd_time_str(clean).is_some()
}

/// Validates whether `clean` conforms to the XSD `xs:date` lexical representation.
///
/// Delegates to `kernel::shared::calendar::parse_xsd_date_str` with configurable proleptic year `0000`
/// support (`allow_year_zero`).
///
/// # Arguments
///
/// - `clean`: Whitespace-trimmed candidate `xs:date` string.
/// - `allow_year_zero`: When `true`, accepts XSD 1.1 / proleptic ISO-8601 year `0000` (1 BC).
///
/// # Returns
///
/// `true` if `clean` parses as a valid `xs:date`, else `false`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`date`)
#[inline]
fn is_valid_xs_date(clean: &str, allow_year_zero: bool) -> bool {
    // Delegate to the shared ISO-8601 / XSD date parser in `kernel::shared::calendar`
    // with the caller's proleptic year-zero policy.
    dfdl_kernel::shared::calendar::parse_xsd_date_str(clean, allow_year_zero).is_some()
}

/// Validates whether `clean` conforms to the XSD `xs:dateTime` lexical representation.
///
/// Delegates to `kernel::shared::calendar::parse_xsd_datetime_str` with configurable proleptic year `0000`
/// support (`allow_year_zero`).
///
/// # Arguments
///
/// - `clean`: Whitespace-trimmed candidate `xs:dateTime` string.
/// - `allow_year_zero`: When `true`, accepts XSD 1.1 / proleptic ISO-8601 year `0000` (1 BC).
///
/// # Returns
///
/// `true` if `clean` parses as a valid `xs:dateTime`, else `false`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`dateTime`)
#[inline]
fn is_valid_xs_date_time(clean: &str, allow_year_zero: bool) -> bool {
    // Delegate to the shared ISO-8601 / XSD dateTime parser in `kernel::shared::calendar`
    // with the caller's proleptic year-zero policy.
    dfdl_kernel::shared::calendar::parse_xsd_datetime_str(clean, allow_year_zero).is_some()
}
