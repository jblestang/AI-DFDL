//! Numeric facet validation (`totalDigits`, `fractionDigits`, min/max bounds) and decimal helpers.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_infoset::value::DfdlValue;

use super::SimpleTypeFacets;

impl SimpleTypeFacets {
    /// Validates `xs:totalDigits` and `xs:fractionDigits` against the canonicalized decimal
    /// representation of `str_rep`.
    ///
    /// Both limits are inclusive upper bounds on digit counts returned by `count_decimal_digits`.
    /// Exits immediately without scanning characters when neither digit facet is set.
    ///
    /// # Arguments
    /// - `str_rep`: Lexical numeric string (trimmed and parsed for mantissa/exponent by
    ///   `count_decimal_digits`).
    /// - `errors`: Accumulator receiving one error string per exceeded digit limit.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(super) fn validate_digit_facets(
        &self,
        str_rep: &str,
        errors: &mut Vec<(dfdl_types::ValidationKind, String)>,
    ) {
        // Fast path: skip digit parsing when no digit facets are configured.
        if self.total_digits.is_none() && self.fraction_digits.is_none() {
            return;
        }
        let (total_count, frac_count) = count_decimal_digits(str_rep);
        // Enforce `xs:totalDigits`: significant integer + fractional digits <= `total_digits`.
        if let Some(total_digits) = self.total_digits {
            if total_count > total_digits {
                errors.push((
                    dfdl_types::ValidationKind::FacetLength,
                    alloc::format!(
                        "failed facet checks due to: facet totalDigits ({}) - Value '{}' has {} total digits, number of total digits has been limited to {}. Value '{}' is not valid",
                        total_digits,
                        str_rep,
                        total_count,
                        total_digits,
                        str_rep
                    ),
                ));
            }
        }
        // Enforce `xs:fractionDigits`: significant fractional digits <= `fraction_digits`.
        if let Some(fraction_digits) = self.fraction_digits {
            if frac_count > fraction_digits {
                errors.push((
                    dfdl_types::ValidationKind::FacetLength,
                    alloc::format!(
                        "failed facet checks due to: facet fractionDigits ({}) - number of fraction digits has been limited to {}, exceeded by value '{}', is not valid",
                        fraction_digits,
                        fraction_digits,
                        str_rep
                    ),
                ));
            }
        }
    }

    /// Dispatches ordering bound facets (`minInclusive`, `maxInclusive`, `minExclusive`,
    /// `maxExclusive`) to the numeric or ISO calendar comparator based on the runtime type of `val`.
    ///
    /// Non-ordered simple types (such as `String`, `Boolean`, and `HexBinary`) are skipped because
    /// XSD does not permit ordering bounds on them.
    ///
    /// # Arguments
    /// - `val`: Typed infoset value to compare against configured bounds.
    /// - `str_rep`: Pre-formatted lexical representation used for calendar parsing/diagnostics.
    /// - `errors`: Accumulator receiving one error string per violated or unparseable bound.
    pub(super) fn validate_bounds_facets(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<(dfdl_types::ValidationKind, String)>,
    ) {
        // Dispatch numeric primitives/decimals to exact/IEEE-754 bound validation, and
        // date/time/dateTime values to UTC-epoch calendar bound validation.
        if let Some(num) = numeric_val_as_f64(val) {
            self.validate_numeric_bounds(val, num, errors);
        } else if matches!(
            val,
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_)
        ) {
            self.validate_calendar_bounds(val, str_rep, errors);
        }
    }

    /// Evaluates numeric range facets (`minInclusive`, `maxInclusive`, `minExclusive`,
    /// `maxExclusive`) against `val` while preserving type-appropriate precision.
    ///
    /// Integer variants compare via `i128` (falling back to arbitrary-precision decimal string
    /// comparison if the bound is fractional or outside `i128` range), `DfdlValue::Decimal`
    /// compares lexically via `cmp_decimal_str_arbitrary`, `DfdlValue::Float` compares in `f32`,
    /// and `DfdlValue::Double` compares in `f64`. `NaN` yields `Some(None)` and fails every bound.
    ///
    /// # Arguments
    /// - `val`: Typed numeric `DfdlValue`.
    /// - `num`: Pre-converted `f64` fallback from `numeric_val_as_f64`.
    /// - `errors`: Accumulator receiving one diagnostic string per violated or malformed bound.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(super) fn validate_numeric_bounds(
        &self,
        val: &DfdlValue,
        num: f64,
        errors: &mut Vec<(dfdl_types::ValidationKind, String)>,
    ) {
        // Extract exact `i128` for integer types (`Decimal` is excluded because it has no integer
        // value and must be compared as a decimal string).
        let int_val_opt = match val {
            DfdlValue::Decimal(_) => None,
            _ => val.as_i128(),
        };
        let dec_str_opt = match val {
            DfdlValue::Decimal(s) => Some(s.trim()),
            _ => None,
        };
        let float_val_opt = match val {
            DfdlValue::Float(f) => Some(*f),
            _ => None,
        };
        let is_float = matches!(val, DfdlValue::Float(_) | DfdlValue::Double(_));
        let fmt_num =
            format_numeric_facet_value(int_val_opt, dec_str_opt, float_val_opt, num, is_float);
        // Normalize integer-like float bounds (e.g., `"10"` -> `"10.0"`) in Daffodil-style diagnostics.
        let fmt_bound = |raw: &str| -> String {
            let t = raw.trim();
            if is_float
                && !t.contains('.')
                && !t.contains('e')
                && !t.contains('E')
                && t.parse::<f64>().is_ok_and(f64::is_finite)
            {
                alloc::format!("{}.0", t)
            } else {
                String::from(t)
            }
        };
        let cache = self.compiled_cache.as_deref();
        // Returns `None` if `raw` cannot be parsed as a bound, `Some(None)` if incomparable (`NaN`),
        // or `Some(Some(ord))` for the ordering of `val` relative to the parsed bound.
        let cmp_bound = |idx: usize, raw: &str| -> Option<Option<core::cmp::Ordering>> {
            let clean = raw.trim().strip_prefix('+').unwrap_or(raw.trim());
            if let Some(iv) = int_val_opt {
                if let Some(bi) = cache.and_then(|c| match idx {
                    0 => c.min_inclusive_i128,
                    1 => c.max_inclusive_i128,
                    2 => c.min_exclusive_i128,
                    _ => c.max_exclusive_i128,
                }) {
                    return Some(Some(iv.cmp(&bi)));
                }
                if let Ok(bi) = clean.parse::<i128>() {
                    return Some(Some(iv.cmp(&bi)));
                }
                // Handle fractional or >128-bit bounds against integer values without float loss.
                let iv_str = alloc::format!("{}", iv);
                if let Some(ord) = dfdl_core::util::cmp_decimal_str_arbitrary(&iv_str, clean) {
                    return Some(Some(ord));
                }
            }
            if let Some(ds) = dec_str_opt {
                if let Some(ord) = dfdl_core::util::cmp_decimal_str_arbitrary(ds, clean) {
                    return Some(Some(ord));
                }
            }
            if let Some(fv) = float_val_opt {
                let bf_opt = cache
                    .and_then(|c| match idx {
                        0 => c.min_inclusive_f32,
                        1 => c.max_inclusive_f32,
                        2 => c.min_exclusive_f32,
                        _ => c.max_exclusive_f32,
                    })
                    .or_else(|| parse_bound_f32(raw));
                return bf_opt.map(|bf| fv.partial_cmp(&bf));
            }
            let b_opt = cache
                .and_then(|c| match idx {
                    0 => c.min_inclusive_f64,
                    1 => c.max_inclusive_f64,
                    2 => c.min_exclusive_f64,
                    _ => c.max_exclusive_f64,
                })
                .or_else(|| parse_bound_f64(raw));
            // Preserve NaN incomparability (`Some(None)`) so min/max facet checks reject NaN.
            b_opt.map(|b| num.partial_cmp(&b))
        };

        // Table of `(facet_name, bound_opt, inclusive, rejected_ordering)` evaluated uniformly.
        let bounds = [
            (
                "minInclusive",
                &self.min_inclusive,
                true,
                core::cmp::Ordering::Less,
            ),
            (
                "maxInclusive",
                &self.max_inclusive,
                true,
                core::cmp::Ordering::Greater,
            ),
            (
                "minExclusive",
                &self.min_exclusive,
                false,
                core::cmp::Ordering::Less,
            ),
            (
                "maxExclusive",
                &self.max_exclusive,
                false,
                core::cmp::Ordering::Greater,
            ),
        ];
        for (idx, (facet_name, bound_opt, inclusive, rejected_ord)) in
            bounds.into_iter().enumerate()
        {
            let Some(ref bound_raw) = *bound_opt else {
                continue;
            };
            // Valid iff ordering is neither on the forbidden side nor Equal for exclusive bounds.
            let ok_ord = |ord: core::cmp::Ordering| {
                ord != rejected_ord && (inclusive || ord != core::cmp::Ordering::Equal)
            };
            match cmp_bound(idx, bound_raw) {
                Some(Some(ord)) if ok_ord(ord) => {}
                Some(_) => {
                    // Covers both out-of-range ordering and `Some(None)` (`NaN` comparison).
                    let b_disp = fmt_bound(bound_raw);
                    errors.push((
                        dfdl_types::ValidationKind::FacetRange,
                        alloc::format!(
                            "failed facet checks due to: facet {} ({}) - Value '{}' is not facet-valid with respect to {} '{}'",
                            facet_name, b_disp, fmt_num, facet_name, b_disp
                        ),
                    ));
                }
                None => {
                    // Bound literal itself could not be parsed for this numeric type.
                    errors.push((
                        dfdl_types::ValidationKind::FacetRange,
                        alloc::format!(
                            "failed facet checks due to: invalid {} bound '{}'",
                            facet_name,
                            bound_raw
                        ),
                    ));
                }
            }
        }
    }
}

/// Extracts an `f64` representation for numeric `DfdlValue` variants, returning `None` for
/// non-numeric types or unparseable `Decimal` strings.
///
/// Serves both as a type classifier in `validate_bounds_facets` and as the comparison operand for
/// `DfdlValue::Double`. Note that `i64`/`u64` casts to `f64` can lose low bits, so
/// `validate_numeric_bounds` re-extracts `as_i128()` and `Decimal` strings for exact ordering.
///
/// # Arguments
/// - `val`: Candidate `DfdlValue`.
///
/// # Returns
/// `Some(f64)` for integer, floating-point, and parseable decimal variants; `None` otherwise.
pub(super) fn numeric_val_as_f64(val: &DfdlValue) -> Option<f64> {
    match val {
        DfdlValue::Int(n) => Some(*n as f64),
        DfdlValue::Long(n) => Some(*n as f64),
        DfdlValue::Short(n) => Some(*n as f64),
        DfdlValue::Byte(n) => Some(*n as f64),
        DfdlValue::UnsignedLong(n) => Some(*n as f64),
        DfdlValue::UnsignedInt(n) => Some(*n as f64),
        DfdlValue::UnsignedShort(n) => Some(*n as f64),
        DfdlValue::UnsignedByte(n) => Some(*n as f64),
        DfdlValue::Float(f) => Some(*f as f64),
        DfdlValue::Double(d) => Some(*d),
        DfdlValue::Decimal(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Parses an XSD `xs:double` lexical literal into `f64`.
///
/// Recognizes XSD special tokens `"INF"`, `"+INF"`, `"-INF"`, and `"NaN"`, trims surrounding
/// whitespace, and strips an optional leading `'+'` before delegating to `str::parse::<f64>`.
///
/// # Arguments
/// - `s`: Raw bound or enumeration string from the schema.
///
/// # Returns
/// `Some(f64)` on valid XSD double syntax (including infinities and `NaN`); `None` if malformed.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn parse_bound_f64(s: &str) -> Option<f64> {
    match s.trim() {
        "INF" | "+INF" => Some(f64::INFINITY),
        "-INF" => Some(f64::NEG_INFINITY),
        "NaN" => Some(f64::NAN),
        other => other.strip_prefix('+').unwrap_or(other).parse::<f64>().ok(),
    }
}

/// Parses an XSD `xs:float` lexical literal into `f32`.
///
/// Recognizes XSD special tokens `"INF"`, `"+INF"`, `"-INF"`, and `"NaN"`, trims surrounding
/// whitespace, and strips an optional leading `'+'` before delegating to `str::parse::<f32>`.
///
/// # Arguments
/// - `s`: Raw bound or enumeration string from the schema.
///
/// # Returns
/// `Some(f32)` on valid XSD float syntax (including infinities and `NaN`); `None` if malformed.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn parse_bound_f32(s: &str) -> Option<f32> {
    match s.trim() {
        "INF" | "+INF" => Some(f32::INFINITY),
        "-INF" => Some(f32::NEG_INFINITY),
        "NaN" => Some(f32::NAN),
        other => other.strip_prefix('+').unwrap_or(other).parse::<f32>().ok(),
    }
}

/// Formats an IEEE-754 floating-point value using XSD/Daffodil diagnostic conventions.
///
/// Maps `NaN` to `"NaN"`, infinities to `"INF"` / `"-INF"`, and finite values lacking a decimal
/// point or exponent marker (e.g., `"42"`) to `"42.0"` so diagnostics match Daffodil outputs.
///
/// # Arguments
/// - `val_nan`: Whether the float value is `NaN`.
/// - `val_inf`: Whether the float value is infinite (`+INF` or `-INF`).
/// - `val_neg`: Whether the sign bit is negative (used when `val_inf` is `true`).
/// - `formatted`: Default `Display`-formatted string for finite fallback.
///
/// # Returns
/// Canonical XSD floating-point display string.
pub(super) fn format_float_bound(
    val_nan: bool,
    val_inf: bool,
    val_neg: bool,
    formatted: String,
) -> String {
    if val_nan {
        String::from("NaN")
    } else if val_inf {
        if val_neg {
            String::from("-INF")
        } else {
            String::from("INF")
        }
    } else if !formatted.contains('.') && !formatted.contains('e') && !formatted.contains('E') {
        // Append `.0` to integral finite floats so error text distinguishes floats from integers.
        alloc::format!("{}.0", formatted)
    } else {
        formatted
    }
}

/// Formats the tested numeric value for range-facet error diagnostics in precision order.
///
/// Prefers exact `i128` integers, then raw `Decimal` strings, then `f32` via
/// `format_float_bound`, then `f64` (using `format_float_bound` when `is_float` is `true`).
///
/// # Arguments
/// - `int_val_opt`: Exact `i128` value when `val` is an integer type.
/// - `dec_str_opt`: Trimmed lexical string when `val` is `DfdlValue::Decimal`.
/// - `float_val_opt`: `f32` value when `val` is `DfdlValue::Float`.
/// - `num`: `f64` fallback representation.
/// - `is_float`: `true` for `DfdlValue::Float` or `DfdlValue::Double` so `".0"`/`"INF"` rules apply.
///
/// # Returns
/// Human-readable numeric string matching Daffodil facet diagnostic formatting.
pub(super) fn format_numeric_facet_value(
    int_val_opt: Option<i128>,
    dec_str_opt: Option<&str>,
    float_val_opt: Option<f32>,
    num: f64,
    is_float: bool,
) -> String {
    if let Some(iv) = int_val_opt {
        alloc::format!("{}", iv)
    } else if let Some(ds) = dec_str_opt {
        String::from(ds)
    } else if let Some(fv) = float_val_opt {
        format_float_bound(
            fv.is_nan(),
            fv.is_infinite(),
            fv.is_sign_negative(),
            alloc::format!("{}", fv),
        )
    } else if is_float {
        format_float_bound(
            num.is_nan(),
            num.is_infinite(),
            num.is_sign_negative(),
            alloc::format!("{}", num),
        )
    } else {
        alloc::format!("{}", num)
    }
}

/// Counts `(totalDigits, fractionDigits)` for numeric lexical strings per XSD Part 2,
/// ignoring scientific-notation exponent digits and stripping insignificant leading/trailing zeros.
///
/// Shifts the decimal point by any `e`/`E` exponent to handle normalized scientific strings
/// (e.g., `"1.23E-2"` -> `"0.0123"` has `total = 4`, `fraction = 4`; `"0.00"` has `total = 1`,
/// `fraction = 0`).
///
/// # Arguments
/// - `raw`: Numeric lexical string (may include surrounding whitespace, sign, `.`, and `e`/`E`).
///
/// # Returns
/// Tuple `(total_digits, fraction_digits)` where `total_digits >= 1` for any numeric input.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn count_decimal_digits(raw: &str) -> (usize, usize) {
    let t = raw.trim();
    let trimmed = t
        .strip_prefix('-')
        .or_else(|| t.strip_prefix('+'))
        .unwrap_or(t);
    // Split optional scientific exponent without treating exponent digits as mantissa digits.
    let (mantissa, exp) = match trimmed.find(['e', 'E']) {
        Some(idx) => {
            let m = trimmed.get(..idx).unwrap_or(trimmed);
            let e = trimmed
                .get(idx.saturating_add(1)..)
                .and_then(|es| es.parse::<isize>().ok())
                .unwrap_or(0);
            (m, e)
        }
        None => (trimmed, 0isize),
    };
    // Concatenate integer and fractional ASCII digits into a single stream, tracking the
    // unshifted decimal-point index `int_digit_len`.
    let (int_raw, frac_raw) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits = String::new();
    for ch in int_raw.chars().filter(|c| c.is_ascii_digit()) {
        digits.push(ch);
    }
    let int_digit_len = digits.len();
    for ch in frac_raw.chars().filter(|c| c.is_ascii_digit()) {
        digits.push(ch);
    }
    // Shift decimal position by exponent to determine integer vs. fractional span.
    let dec_pos = (int_digit_len as isize).saturating_add(exp);
    if dec_pos <= 0 {
        // Case 1: Purely fractional value (`|x| < 1`); `|dec_pos|` leading zeros sit after `.`.
        let sig_frac = digits.trim_end_matches('0');
        let frac = if sig_frac.is_empty() {
            0
        } else {
            dec_pos.unsigned_abs().saturating_add(sig_frac.len())
        };
        (frac.max(1), frac)
    } else if dec_pos.unsigned_abs() >= digits.len() {
        // Case 2: Purely integral value; exponent may append trailing zeros before `.`.
        let pos = dec_pos.unsigned_abs();
        let trail_zeros = pos.saturating_sub(digits.len());
        let trimmed_int = digits.trim_start_matches('0');
        let total = if trimmed_int.is_empty() {
            1
        } else {
            trimmed_int.len().saturating_add(trail_zeros)
        };
        (total, 0)
    } else {
        // Case 3: Mixed integer and fractional parts; strip leading integer zeros and trailing
        // fractional zeros, clamping total to at least 1 for zero-valued inputs like `"0.0"`.
        let split = dec_pos.unsigned_abs();
        let int_p = digits.get(..split).unwrap_or("").trim_start_matches('0');
        let frac_p = digits.get(split..).unwrap_or("").trim_end_matches('0');
        let total = int_p.len().saturating_add(frac_p.len()).max(1);
        (total, frac_p.len())
    }
}

/// Checks XSD value-space equality between a typed infoset value and a candidate literal for
/// `xs:enumeration` and `@fixed` validation.
///
/// Value-space rules by type:
/// - `String`: exact equality against `str_rep` (already PUA-remapped).
/// - `Boolean`: accepts `"true"`/`"1"` and `"false"`/`"0"`.
/// - `HexBinary`: case-insensitive even-length hex decoding compared byte-for-byte.
/// - `Decimal`: arbitrary-precision decimal string equality (`"1.0"` equals `"1.00"`).
/// - `Float` / `Double`: IEEE-754 equality with `NaN == NaN` per XML Schema value-space rules.
/// - `DateTime` / `Date` / `Time`: UTC epoch millisecond equality, falling back to trimmed text.
/// - Integers / others: exact `i128` comparison when available, else trimmed lexical equality.
///
/// # Arguments
/// - `val`: Parsed/typed infoset value.
/// - `str_rep`: PUA-remapped string (for `String`) or formatted lexical string of `val`.
/// - `candidate`: Schema literal from `xs:enumeration` or `@fixed`.
///
/// # Returns
/// `true` if `val` and `candidate` denote the same value in the XSD value space.
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn value_space_matches_str(val: &DfdlValue, str_rep: &str, candidate: &str) -> bool {
    match val {
        DfdlValue::String(_) => str_rep == candidate,
        DfdlValue::Boolean(b) => match candidate.trim() {
            "true" | "1" => *b,
            "false" | "0" => !*b,
            _ => false,
        },
        DfdlValue::HexBinary(bytes) => {
            let clean = candidate.trim();
            // Reject odd-length or mismatched-byte-count hex strings before decoding pairs.
            if !clean.len().is_multiple_of(2) || clean.len() / 2 != bytes.len() {
                return false;
            }
            for (idx, chunk) in clean.as_bytes().as_chunks::<2>().0.iter().enumerate() {
                let Ok(s) = core::str::from_utf8(chunk) else {
                    return false;
                };
                let Ok(b) = u8::from_str_radix(s, 16) else {
                    return false;
                };
                if bytes.get(idx).copied() != Some(b) {
                    return false;
                }
            }
            true
        }
        DfdlValue::Decimal(ds) => {
            dfdl_core::util::cmp_decimal_str_arbitrary(ds.trim(), candidate.trim())
                == Some(core::cmp::Ordering::Equal)
        }
        DfdlValue::Float(f) => parse_bound_f32(candidate)
            // XSD treats `NaN` as equal to `NaN` in value space for `enumeration` and `fixed`.
            .is_some_and(|cf| (f.is_nan() && cf.is_nan()) || *f == cf),
        DfdlValue::Double(d) => parse_bound_f64(candidate)
            // Same XSD `NaN == NaN` value-space rule for `xs:double`.
            .is_some_and(|cd| (d.is_nan() && cd.is_nan()) || *d == cd),
        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => {
            let kind = val.simple_type();
            // Compare normalized UTC nanosecond instants so equivalent timezones match (`Z` vs `+00:00`)
            // without truncating sub-millisecond fractional digits.
            if let (Some(vm), Some(bm)) = (
                dfdl_infoset::iso_calendar::calendar_to_utc_instant(str_rep.trim(), kind),
                dfdl_infoset::iso_calendar::calendar_to_utc_instant(candidate.trim(), kind),
            ) {
                vm == bm
            } else {
                str_rep.trim() == candidate.trim()
            }
        }
        _ => {
            // Integer variants compare numerically via `i128` so `"007"` matches `"7"`.
            if let Some(iv) = val.as_i128() {
                candidate.trim().parse::<i128>().ok() == Some(iv)
            } else {
                str_rep.trim() == candidate.trim()
            }
        }
    }
}
