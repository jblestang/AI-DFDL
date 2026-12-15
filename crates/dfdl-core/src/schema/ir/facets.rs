//! XSD Simple Type Facet Restrictions and validation helpers (§5.2, §15.2).
//!
//! Normative reference: [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;

/// XSD Simple Type Facet Restrictions (§5.2, §15.2).
#[derive(Debug, Clone, Default)]
pub struct SimpleTypeFacets {
    /// xs:minInclusive value string.
    pub min_inclusive: Option<String>,
    /// xs:maxInclusive value string.
    pub max_inclusive: Option<String>,
    /// xs:minExclusive value string.
    pub min_exclusive: Option<String>,
    /// xs:maxExclusive value string.
    pub max_exclusive: Option<String>,
    /// xs:pattern regular expression string (primary restriction pattern).
    pub pattern: Option<String>,
    /// Pre-compiled XSD `xs:pattern` facet regex for zero-recompile validation.
    pub compiled_pattern: Option<Arc<crate::pattern::DfdlRegex>>,
    /// Additional chained restriction `xs:pattern` entries `(regex_src, compiled_regex)` combined via logical AND.
    pub extra_patterns: alloc::boxed::Box<[(String, Option<Arc<crate::pattern::DfdlRegex>>)]>,
    /// xs:enumeration allowed value strings.
    pub enumeration: Vec<String>,
    /// xs:minLength constraint.
    pub min_length: Option<usize>,
    /// xs:maxLength constraint.
    pub max_length: Option<usize>,
    /// xs:length constraint.
    pub length: Option<usize>,
    /// xs:totalDigits constraint.
    pub total_digits: Option<usize>,
    /// xs:fractionDigits constraint.
    pub fraction_digits: Option<usize>,
    /// DFDL extension repValues mapping: (logical_value, canonical_rep_value).
    pub rep_values: Vec<(String, String)>,
    /// Pre-compiled numeric repValues mapping sorted by wire integer: (wire_integer, logical_value).
    pub rep_values_numeric: Vec<(i64, String)>,
    /// Member simple-type facets when this type is derived from `xs:union` (must satisfy >= 1).
    pub union_members: Vec<SimpleTypeFacets>,
}

impl PartialEq for SimpleTypeFacets {
    fn eq(&self, other: &Self) -> bool {
        self.min_inclusive == other.min_inclusive
            && self.max_inclusive == other.max_inclusive
            && self.min_exclusive == other.min_exclusive
            && self.max_exclusive == other.max_exclusive
            && self.pattern == other.pattern
            && self
                .extra_patterns
                .iter()
                .map(|(p, _)| p)
                .eq(other.extra_patterns.iter().map(|(p, _)| p))
            && self.enumeration == other.enumeration
            && self.min_length == other.min_length
            && self.max_length == other.max_length
            && self.length == other.length
            && self.total_digits == other.total_digits
            && self.fraction_digits == other.fraction_digits
            && self.rep_values == other.rep_values
            && self.rep_values_numeric == other.rep_values_numeric
            && self.union_members == other.union_members
    }
}

impl Eq for SimpleTypeFacets {}

impl SimpleTypeFacets {
    /// Checks whether `val` satisfies all defined facets.
    #[must_use]
    pub fn validate_value(&self, val: &DfdlValue) -> bool {
        self.validate_value_all(val).is_empty()
    }

    /// Checks whether `val` satisfies all defined facets and returns all failure descriptions.
    pub fn validate_value_all(&self, val: &DfdlValue) -> Vec<String> {
        let mut errors = Vec::new();
        let str_rep = match val {
            DfdlValue::String(s) => crate::util::remap_raw_chars_to_pua(s),
            _ => alloc::format!("{}", val),
        };

        self.validate_enum_and_pattern_facets(val, &str_rep, &mut errors);
        self.validate_length_facets(val, &str_rep, &mut errors);
        self.validate_digit_facets(&str_rep, &mut errors);
        self.validate_bounds_facets(val, &str_rep, &mut errors);

        if !self.union_members.is_empty()
            && !self.union_members.iter().any(|m| m.validate_value(val))
        {
            errors.push(alloc::format!(
                "Value '{}' is not one of the union members",
                str_rep
            ));
        }

        errors
    }

    fn validate_enum_and_pattern_facets(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<String>,
    ) {
        let check_pattern =
            |pat: &str, cached: Option<&Arc<crate::pattern::DfdlRegex>>, errors: &mut Vec<String>| {
                // W3C XML Schema 1.0 Part 2 §4.3.4 (Pattern Facet):
                // Matches the entire literal representation and disallows non-XSD extensions.
                let fallback_re;
                let compiled_re = if let Some(c) = cached {
                    Some(c.as_ref())
                } else if let Ok(re) = crate::pattern::DfdlRegex::new_xsd_pattern(pat) {
                    fallback_re = re;
                    Some(&fallback_re)
                } else {
                    None
                };
                if let Some(re) = compiled_re {
                    if !re.is_full_match(str_rep) {
                        errors.push(alloc::format!(
                            "failed facet checks due to: facet pattern match failed for '{}' - Value '{}' is not facet-valid with respect to pattern '{}'",
                            pat,
                            str_rep,
                            pat
                        ));
                    }
                } else {
                    errors.push(alloc::format!(
                        "failed facet checks due to invalid facet pattern: {}",
                        pat
                    ));
                }
            };

        if let Some(ref pattern) = self.pattern {
            check_pattern(pattern, self.compiled_pattern.as_ref(), errors);
        }
        for (pat, compiled) in self.extra_patterns.iter() {
            check_pattern(pat, compiled.as_ref(), errors);
        }

        if !self.enumeration.is_empty() {
            let is_string_ty = matches!(val, DfdlValue::String(_));
            let matched = self
                .enumeration
                .iter()
                .any(|e| enumeration_value_matches(val, str_rep, e));
            if !matched {
                let pipe_joined = self.enumeration.join("|");
                let comma_joined = self.enumeration.join(", ");
                let disp = if is_string_ty { str_rep } else { str_rep.trim() };
                errors.push(alloc::format!(
                    "failed facet checks due to: facet enumeration(s) ({}) - Value '{}' is not facet-valid with respect to enumeration '[{}]'. It must be a value from the enumeration.",
                    pipe_joined,
                    disp,
                    comma_joined
                ));
            }
        }
    }

    fn validate_length_facets(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<String>,
    ) {
        let actual_len = match val {
            DfdlValue::HexBinary(b) => b.len(),
            DfdlValue::String(s) => s.chars().count(),
            _ => str_rep.chars().count(),
        };

        if let Some(expected_len) = self.length {
            if actual_len != expected_len {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet length ({}) - Value '{}' with length = '{}' is not facet-valid with respect to length '{}'",
                    expected_len,
                    str_rep,
                    actual_len,
                    expected_len
                ));
            }
        }

        if let Some(min_len) = self.min_length {
            if actual_len < min_len {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet minLength ({}) - Value '{}' with length = '{}' is not facet-valid with respect to minLength '{}'",
                    min_len,
                    str_rep,
                    actual_len,
                    min_len
                ));
            }
        }

        if let Some(max_len) = self.max_length {
            if actual_len > max_len {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet maxLength ({}) - Value '{}' with length = '{}' is not facet-valid with respect to maxLength '{}'",
                    max_len,
                    str_rep,
                    actual_len,
                    max_len
                ));
            }
        }
    }

    fn validate_digit_facets(&self, str_rep: &str, errors: &mut Vec<String>) {
        if self.total_digits.is_none() && self.fraction_digits.is_none() {
            return;
        }
        let (total_count, frac_count) = count_decimal_digits(str_rep);
        if let Some(total_digits) = self.total_digits {
            if total_count > total_digits {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet totalDigits ({}) - Value '{}' has {} total digits, number of total digits has been limited to {}. Value '{}' is not valid",
                    total_digits,
                    str_rep,
                    total_count,
                    total_digits,
                    str_rep
                ));
            }
        }
        if let Some(fraction_digits) = self.fraction_digits {
            if frac_count > fraction_digits {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet fractionDigits ({}) - number of fraction digits has been limited to {}, exceeded by value '{}', is not valid",
                    fraction_digits,
                    fraction_digits,
                    str_rep
                ));
            }
        }
    }

    fn validate_bounds_facets(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<String>,
    ) {
        if let Some(num) = numeric_val_as_f64(val) {
            self.validate_numeric_bounds(val, num, errors);
        } else if matches!(
            val,
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_)
        ) {
            self.validate_calendar_bounds(val, str_rep, errors);
        }
    }

    fn validate_numeric_bounds(
        &self,
        val: &DfdlValue,
        num: f64,
        errors: &mut Vec<String>,
    ) {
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
        let fmt_num = format_numeric_facet_value(int_val_opt, dec_str_opt, float_val_opt, num, is_float);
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
        let cmp_bound = |raw: &str| -> Option<Option<core::cmp::Ordering>> {
            let clean = raw.trim().strip_prefix('+').unwrap_or(raw.trim());
            if let Some(iv) = int_val_opt {
                if let Ok(bi) = clean.parse::<i128>() {
                    return Some(Some(iv.cmp(&bi)));
                }
                let iv_str = alloc::format!("{}", iv);
                if let Some(ord) = crate::util::cmp_decimal_str_arbitrary(&iv_str, clean) {
                    return Some(Some(ord));
                }
            }
            if let Some(ds) = dec_str_opt {
                if let Some(ord) = crate::util::cmp_decimal_str_arbitrary(ds, clean) {
                    return Some(Some(ord));
                }
            }
            if let Some(fv) = float_val_opt {
                return parse_bound_f32(raw).map(|bf| fv.partial_cmp(&bf));
            }
            // Preserve NaN incomparability (`Some(None)`) so min/max facet checks reject NaN.
            parse_bound_f64(raw).map(|b| num.partial_cmp(&b))
        };

        let bounds = [
            ("minInclusive", &self.min_inclusive, true, core::cmp::Ordering::Less),
            ("maxInclusive", &self.max_inclusive, true, core::cmp::Ordering::Greater),
            ("minExclusive", &self.min_exclusive, false, core::cmp::Ordering::Less),
            ("maxExclusive", &self.max_exclusive, false, core::cmp::Ordering::Greater),
        ];
        for (facet_name, bound_opt, inclusive, rejected_ord) in bounds {
            let Some(ref bound_raw) = *bound_opt else {
                continue;
            };
            let ok_ord = |ord: core::cmp::Ordering| {
                ord != rejected_ord && (inclusive || ord != core::cmp::Ordering::Equal)
            };
            match cmp_bound(bound_raw) {
                Some(Some(ord)) if ok_ord(ord) => {}
                Some(_) => {
                    let b_disp = fmt_bound(bound_raw);
                    errors.push(alloc::format!(
                        "failed facet checks due to: facet {} ({}) - Value '{}' is not facet-valid with respect to {} '{}'",
                        facet_name, b_disp, fmt_num, facet_name, b_disp
                    ));
                }
                None => {
                    errors.push(alloc::format!(
                        "failed facet checks due to: invalid {} bound '{}'",
                        facet_name, bound_raw
                    ));
                }
            }
        }
    }

    fn validate_calendar_bounds(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<String>,
    ) {
        let val_str = str_rep.trim();
        let val_kind = val.simple_type();
        let fmt_cal_bound = |facet_name: &str, bound: &str| -> String {
            if let Some(ms) = crate::kernel::shared::iso_calendar::cal_to_utc_ms(val_kind, bound) {
                alloc::format!(
                    "failed facet checks due to: facet {} ({}) ({}) - Value '{}' is not facet-valid with respect to {} '{}'",
                    facet_name, ms, bound, val_str, facet_name, bound
                )
            } else {
                alloc::format!(
                    "failed facet checks due to: facet {} ({}) - Value '{}' is not facet-valid with respect to {} '{}'",
                    facet_name, bound, val_str, facet_name, bound
                )
            }
        };
        let val_ms = crate::kernel::shared::iso_calendar::cal_to_utc_ms(val_kind, val_str);
        let bounds = [
            ("minInclusive", &self.min_inclusive, true, core::cmp::Ordering::Less),
            ("maxInclusive", &self.max_inclusive, true, core::cmp::Ordering::Greater),
            ("minExclusive", &self.min_exclusive, false, core::cmp::Ordering::Less),
            ("maxExclusive", &self.max_exclusive, false, core::cmp::Ordering::Greater),
        ];
        for (facet_name, bound_opt, inclusive, rejected_ord) in bounds {
            let Some(ref bound_raw) = *bound_opt else {
                continue;
            };
            let b = bound_raw.trim();
            let ord_opt = val_ms.zip(crate::kernel::shared::iso_calendar::cal_to_utc_ms(val_kind, b))
                .map(|(v, bm)| v.cmp(&bm));
            let ok = ord_opt.is_some_and(|ord| {
                ord != rejected_ord && (inclusive || ord != core::cmp::Ordering::Equal)
            });
            if !ok {
                errors.push(fmt_cal_bound(facet_name, b));
            }
        }
    }

    /// Checks whether `val` satisfies all defined facets and returns a detailed `DFDLError` if invalid.
    pub fn validate_value_detailed(&self, val: &DfdlValue) -> DFDLResult<()> {
        let errs = self.validate_value_all(val);
        if errs.is_empty() {
            Ok(())
        } else {
            let msg = alloc::format!("Validation Error: {}", errs.join("; "));
            Err(DFDLError::new(DFDLErrorKind::Validation, &msg))
        }
    }

    /// Returns `true` if any facets are defined.
    #[must_use]
    pub fn has_facets(&self) -> bool {
        self.min_inclusive.is_some()
            || self.max_inclusive.is_some()
            || self.min_exclusive.is_some()
            || self.max_exclusive.is_some()
            || self.pattern.is_some()
            || !self.extra_patterns.is_empty()
            || !self.enumeration.is_empty()
            || self.min_length.is_some()
            || self.max_length.is_some()
            || self.length.is_some()
            || self.total_digits.is_some()
            || self.fraction_digits.is_some()
            || !self.union_members.is_empty()
    }
}

fn numeric_val_as_f64(val: &DfdlValue) -> Option<f64> {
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

fn parse_bound_f64(s: &str) -> Option<f64> {
    match s.trim() {
        "INF" | "+INF" => Some(f64::INFINITY),
        "-INF" => Some(f64::NEG_INFINITY),
        "NaN" => Some(f64::NAN),
        other => other.strip_prefix('+').unwrap_or(other).parse::<f64>().ok(),
    }
}

fn parse_bound_f32(s: &str) -> Option<f32> {
    match s.trim() {
        "INF" | "+INF" => Some(f32::INFINITY),
        "-INF" => Some(f32::NEG_INFINITY),
        "NaN" => Some(f32::NAN),
        other => other.strip_prefix('+').unwrap_or(other).parse::<f32>().ok(),
    }
}

fn format_float_bound(val_nan: bool, val_inf: bool, val_neg: bool, formatted: String) -> String {
    if val_nan {
        String::from("NaN")
    } else if val_inf {
        if val_neg {
            String::from("-INF")
        } else {
            String::from("INF")
        }
    } else if !formatted.contains('.') && !formatted.contains('e') && !formatted.contains('E') {
        alloc::format!("{}.0", formatted)
    } else {
        formatted
    }
}

fn format_numeric_facet_value(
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

/// Counts `(totalDigits, fractionDigits)` for numeric lexical strings, ignoring scientific exponent digits.
fn count_decimal_digits(raw: &str) -> (usize, usize) {
    let t = raw.trim();
    let trimmed = t.strip_prefix('-').or_else(|| t.strip_prefix('+')).unwrap_or(t);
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
    let (int_raw, frac_raw) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits = String::new();
    for ch in int_raw.chars().filter(|c| c.is_ascii_digit()) {
        digits.push(ch);
    }
    let int_digit_len = digits.len();
    for ch in frac_raw.chars().filter(|c| c.is_ascii_digit()) {
        digits.push(ch);
    }
    let dec_pos = (int_digit_len as isize).saturating_add(exp);
    if dec_pos <= 0 {
        let sig_frac = digits.trim_end_matches('0');
        let frac = if sig_frac.is_empty() {
            0
        } else {
            dec_pos.unsigned_abs().saturating_add(sig_frac.len())
        };
        (frac.max(1), frac)
    } else if dec_pos.unsigned_abs() >= digits.len() {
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
        let split = dec_pos.unsigned_abs();
        let int_p = digits.get(..split).unwrap_or("").trim_start_matches('0');
        let frac_p = digits.get(split..).unwrap_or("").trim_end_matches('0');
        let total = int_p.len().saturating_add(frac_p.len()).max(1);
        (total, frac_p.len())
    }
}

/// Checks XSD value-space equality for `xs:enumeration` and `@fixed` value validation.
pub(crate) fn value_space_matches_str(val: &DfdlValue, str_rep: &str, candidate: &str) -> bool {
    match val {
        DfdlValue::String(_) => str_rep == candidate,
        DfdlValue::Boolean(b) => match candidate.trim() {
            "true" | "1" => *b,
            "false" | "0" => !*b,
            _ => false,
        },
        DfdlValue::HexBinary(bytes) => {
            let clean = candidate.trim();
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
            crate::util::cmp_decimal_str_arbitrary(ds.trim(), candidate.trim())
                == Some(core::cmp::Ordering::Equal)
        }
        DfdlValue::Float(f) => parse_bound_f32(candidate)
            .is_some_and(|cf| (f.is_nan() && cf.is_nan()) || *f == cf),
        DfdlValue::Double(d) => parse_bound_f64(candidate)
            .is_some_and(|cd| (d.is_nan() && cd.is_nan()) || *d == cd),
        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => {
            let kind = val.simple_type();
            if let (Some(vm), Some(bm)) = (
                crate::kernel::shared::iso_calendar::cal_to_utc_ms(kind, str_rep.trim()),
                crate::kernel::shared::iso_calendar::cal_to_utc_ms(kind, candidate.trim()),
            ) {
                vm == bm
            } else {
                str_rep.trim() == candidate.trim()
            }
        }
        _ => {
            if let Some(iv) = val.as_i128() {
                candidate.trim().parse::<i128>().ok() == Some(iv)
            } else {
                str_rep.trim() == candidate.trim()
            }
        }
    }
}

fn enumeration_value_matches(val: &DfdlValue, str_rep: &str, enum_str: &str) -> bool {
    value_space_matches_str(val, str_rep, enum_str)
}
