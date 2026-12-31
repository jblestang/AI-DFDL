//! String, length, enumeration, and regex-pattern facet validation.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use dfdl_infoset::value::DfdlValue;


use super::numeric::value_space_matches_str;
use super::SimpleTypeFacets;

impl SimpleTypeFacets {
    /// Validates `xs:pattern` (primary and chained restrictions) and `xs:enumeration` facets.
    ///
    /// Pattern checks match the entire `str_rep` using XSD regular-expression rules. Enumeration
    /// checks evaluate value-space equality so canonicalized representations (e.g., `"01"` vs
    /// `"1"` for integers, or `"true"` vs `"1"` for booleans) match their enumeration literals.
    ///
    /// # Arguments
    /// - `val`: Typed infoset value used for value-space `xs:enumeration` comparisons.
    /// - `str_rep`: PUA-normalized string or `Display` lexical representation of `val`.
    /// - `errors`: Accumulator receiving one error string per violated pattern or enumeration.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(super) fn validate_enum_and_pattern_facets(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<(dfdl_types::ValidationKind, String)>,
    ) -> dfdl_types::error::DFDLResult<()> {
        // Shared helper that uses the pre-compiled regex when present or compiles on demand,
        // recording distinct diagnostics for regex match failure vs. invalid regex syntax,
        // and propagating regex VM resource aborts as fatal `ImplementationLimit`.
        let check_pattern = |pat: &str,
                             cached: Option<&Arc<dfdl_core::pattern::DfdlRegex>>,
                             errors: &mut Vec<(dfdl_types::ValidationKind, String)>|
         -> dfdl_types::error::DFDLResult<()> {
            // W3C XML Schema 1.0 Part 2 §4.3.4 (Pattern Facet):
            // Matches the entire literal representation and disallows non-XSD extensions.
            let fallback_re;
            let compiled_re = if let Some(c) = cached {
                Some(c.as_ref())
            } else if let Some(re) = dfdl_core::pattern::compile_xsd_pattern_or_defer(pat)? {
                fallback_re = re;
                Some(&fallback_re)
            } else {
                None
            };
            // Anchor-check the entire string; surface VM resource aborts fatally rather than
            // converting ReDoS exhaustion into a false validation failure.
            if let Some(re) = compiled_re {
                let matched = re.try_is_full_match(str_rep).map_err(|err| {
                    dfdl_types::error::DFDLError::limit(
                        dfdl_types::LimitKind::RegexSteps,
                        &alloc::format!(
                            "Implementation Limit: xs:pattern facet evaluation aborted: {}",
                            err
                        ),
                    )
                })?;
                if !matched {
                    errors.push((
                        dfdl_types::ValidationKind::FacetPattern,
                        alloc::format!(
                            "failed facet checks due to: facet pattern match failed for '{}' - Value '{}' is not facet-valid with respect to pattern '{}'",
                            pat,
                            str_rep,
                            pat
                        ),
                    ));
                }
            } else {
                errors.push((
                    dfdl_types::ValidationKind::FacetPattern,
                    alloc::format!("failed facet checks due to invalid facet pattern: {}", pat),
                ));
            }
            Ok(())
        };

        // Evaluate primary `xs:pattern` first, followed by chained ancestor/derived patterns.
        if let Some(ref pattern) = self.pattern {
            check_pattern(pattern, self.compiled_pattern.as_ref(), errors)?;
        }
        for (pat, compiled) in self.extra_patterns.iter() {
            check_pattern(pat, compiled.as_ref(), errors)?;
        }

        // Evaluate `xs:enumeration` if any allowed values are configured.
        if !self.enumeration.is_empty() {
            let is_string_ty = matches!(val, DfdlValue::String(_));
            // At least one enumeration entry must match in XSD value space (using pre-coerced cache when present).
            let matched = if let Some(typed_enum) = self
                .compiled_cache
                .as_deref()
                .and_then(|c| c.typed_enumeration.as_deref())
            {
                typed_enum.iter().any(|ev| match (val, ev) {
                    (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => a == b,
                    (DfdlValue::Float(a), DfdlValue::Float(b)) => {
                        (a.is_nan() && b.is_nan()) || a == b
                    }
                    (DfdlValue::Double(a), DfdlValue::Double(b)) => {
                        (a.is_nan() && b.is_nan()) || a == b
                    }
                    (DfdlValue::Decimal(a), DfdlValue::Decimal(b)) => {
                        dfdl_core::util::cmp_decimal_str_arbitrary(a.trim(), b.trim())
                            == Some(core::cmp::Ordering::Equal)
                    }
                    _ => match (val.as_i128(), ev.as_i128()) {
                        (Some(a), Some(b)) => a == b,
                        _ => false,
                    },
                })
            } else {
                self.enumeration
                    .iter()
                    .any(|e| enumeration_value_matches(val, str_rep, e))
            };
            if !matched {
                // Preserve leading/trailing whitespace in diagnostics for strings, trim for scalars.
                let pipe_joined = self.enumeration.join("|");
                let comma_joined = self.enumeration.join(", ");
                let disp = if is_string_ty {
                    str_rep
                } else {
                    str_rep.trim()
                };
                errors.push((
                    dfdl_types::ValidationKind::FacetEnumeration,
                    alloc::format!(
                        "failed facet checks due to: facet enumeration(s) ({}) - Value '{}' is not facet-valid with respect to enumeration '[{}]'. It must be a value from the enumeration.",
                        pipe_joined,
                        disp,
                        comma_joined
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Validates `xs:length`, `xs:minLength`, and `xs:maxLength` facets.
    ///
    /// Length is measured in octets for `DfdlValue::HexBinary` (`b.len()`), and in Unicode scalar
    /// characters (`chars().count()`) for `DfdlValue::String` (using the un-remapped original
    /// string, though PUA remapping is 1-to-1 in characters) and all other types.
    ///
    /// # Arguments
    /// - `val`: Typed infoset value whose length unit depends on variant (`HexBinary` vs string).
    /// - `str_rep`: Formatted/PUA-normalized lexical string used in diagnostics and fallback counts.
    /// - `errors`: Accumulator receiving one error string for each violated length facet.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(super) fn validate_length_facets(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<(dfdl_types::ValidationKind, String)>,
    ) {
        // Compute length in bytes for `xs:hexBinary` and Unicode scalar count for strings/scalars.
        let actual_len = match val {
            DfdlValue::HexBinary(b) => b.len(),
            DfdlValue::String(s) => s.chars().count(),
            _ => str_rep.chars().count(),
        };

        // Check exact `xs:length` constraint.
        if let Some(expected_len) = self.length {
            if actual_len != expected_len {
                errors.push((
                    dfdl_types::ValidationKind::FacetLength,
                    alloc::format!(
                        "failed facet checks due to: facet length ({}) - Value '{}' with length = '{}' is not facet-valid with respect to length '{}'",
                        expected_len,
                        str_rep,
                        actual_len,
                        expected_len
                    ),
                ));
            }
        }

        // Check inclusive minimum `xs:minLength` constraint.
        if let Some(min_len) = self.min_length {
            if actual_len < min_len {
                errors.push((
                    dfdl_types::ValidationKind::FacetLength,
                    alloc::format!(
                        "failed facet checks due to: facet minLength ({}) - Value '{}' with length = '{}' is not facet-valid with respect to minLength '{}'",
                        min_len,
                        str_rep,
                        actual_len,
                        min_len
                    ),
                ));
            }
        }

        // Check inclusive maximum `xs:maxLength` constraint.
        if let Some(max_len) = self.max_length {
            if actual_len > max_len {
                errors.push((
                    dfdl_types::ValidationKind::FacetLength,
                    alloc::format!(
                        "failed facet checks due to: facet maxLength ({}) - Value '{}' with length = '{}' is not facet-valid with respect to maxLength '{}'",
                        max_len,
                        str_rep,
                        actual_len,
                        max_len
                    ),
                ));
            }
        }
    }


}

/// Checks whether a single `xs:enumeration` literal matches `val` in XSD value space.
///
/// Thin wrapper over `value_space_matches_str` kept for readability at enumeration call sites.
///
/// # Arguments
/// - `val`: Typed infoset value under validation.
/// - `str_rep`: PUA-normalized or `Display` string representation of `val`.
/// - `enum_str`: Candidate `xs:enumeration` literal from `SimpleTypeFacets::enumeration`.
///
/// # Returns
/// `true` if `val` equals `enum_str` in value space.
pub(super) fn enumeration_value_matches(val: &DfdlValue, str_rep: &str, enum_str: &str) -> bool {
    value_space_matches_str(val, str_rep, enum_str)
}

/// Canonicalizes a lexical XSD decimal string by trimming sign `+`, leading integer zeros,
/// trailing fractional zeros, and negative zero sign.
#[doc(hidden)]
pub fn canonicalize_decimal_str(raw: &str) -> Option<alloc::string::String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (is_neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    let (int_raw, frac_raw) = match rest.find('.') {
        Some(dot) => (rest.get(..dot)?, rest.get(dot.saturating_add(1)..)?),
        None => (rest, ""),
    };
    if int_raw.is_empty() && frac_raw.is_empty() {
        return None;
    }
    if !int_raw.bytes().all(|b| b.is_ascii_digit()) || !frac_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let int_trimmed = int_raw.trim_start_matches('0');
    let frac_trimmed = frac_raw.trim_end_matches('0');
    let is_zero = int_trimmed.is_empty() && frac_trimmed.is_empty();
    let mut out = alloc::string::String::new();
    if is_neg && !is_zero {
        out.push('-');
    }
    if int_trimmed.is_empty() {
        out.push('0');
    } else {
        out.push_str(int_trimmed);
    }
    if !frac_trimmed.is_empty() {
        out.push('.');
        out.push_str(frac_trimmed);
    }
    Some(out)
}

/// Compares two typed `DfdlValue` instances for logical equality under `st`
/// (DFDL 1.0 §13.15 nil matching, §16.1 stop values, XSD `@fixed` validation).
pub fn dfdl_values_logically_equal(
    lhs: &DfdlValue,
    rhs: &DfdlValue,
    st: dfdl_infoset::DfdlSimpleType,
    ignore_case: bool,
) -> bool {
    use dfdl_infoset::DfdlSimpleType;
    match st {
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
                super::super::delimiter::eq_unicode_ignore_case(ls.as_ref(), rs.as_ref())
            } else {
                ls.as_ref() == rs.as_ref()
            }
        }
        DfdlSimpleType::Decimal | DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger => {
            let ls = alloc::format!("{}", lhs);
            let rs = alloc::format!("{}", rhs);
            match (canonicalize_decimal_str(&ls), canonicalize_decimal_str(&rs)) {
                (Some(a), Some(b)) => a == b,
                _ => ls == rs,
            }
        }
        DfdlSimpleType::Float | DfdlSimpleType::Double => {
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
                (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()),
                _ => false,
            }
        }
        DfdlSimpleType::Boolean => match (lhs, rhs) {
            (DfdlValue::Boolean(a), DfdlValue::Boolean(b)) => a == b,
            _ => false,
        },
        DfdlSimpleType::HexBinary => match (lhs, rhs) {
            (DfdlValue::HexBinary(a), DfdlValue::HexBinary(b)) => a == b,
            _ => false,
        },
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
            let ls = alloc::format!("{}", lhs);
            let rs = alloc::format!("{}", rhs);
            let lt = ls.trim();
            let rt = rs.trim();
            // Compare normalized UTC instants when available (DFDL §13.15 / §16.1 logical equality).
            if let (Some(la), Some(rb)) = (
                dfdl_infoset::iso_calendar::calendar_to_utc_instant(lt, st),
                dfdl_infoset::iso_calendar::calendar_to_utc_instant(rt, st),
            ) {
                la == rb
            } else {
                lt == rt
            }
        }
        _ => match (lhs.as_i128(), rhs.as_i128()) {
            (Some(a), Some(b)) => a == b,
            _ => lhs == rhs,
        },
    }
}


