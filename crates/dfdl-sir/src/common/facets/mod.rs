//! XSD Simple Type Facet Restrictions and runtime validation helpers.
//!
//! # Purpose
//! This module defines `SimpleTypeFacets`, the compiled representation of XML Schema
//! constraining facets (`xs:minInclusive`, `xs:maxInclusive`, `xs:minExclusive`,
//! `xs:maxExclusive`, `xs:pattern`, `xs:enumeration`, `xs:minLength`, `xs:maxLength`,
//! `xs:length`, `xs:totalDigits`, `xs:fractionDigits`) together with Daffodil
//! `dfdlx:repValues` value-mapping extensions and `xs:union` member facets.
//!
//! # Architecture Role
//! During schema lowering (`dfdl-schema`), simple-type restriction chains are flattened into a
//! single `SimpleTypeFacets` record attached to resolved element properties, regexes are
//! pre-compiled into `dfdl_core::pattern::DfdlRegex`, and numeric `repValues` mappings are
//! pre-sorted by wire integer. At runtime, parsers and validators evaluate those compiled
//! constraints against `DfdlValue` infoset items in a `no_std` + `alloc` environment.
//!
//! # Key Invariants
//! - **Pattern conjunction**: `pattern` and every entry in `extra_patterns` are evaluated with
//!   logical `AND` (derived restriction steps must all hold), whereas multiple `xs:pattern`
//!   declarations in a single restriction step are OR-combined prior to storage.
//! - **Value-space equality**: `xs:enumeration` and `@fixed` comparisons use
//!   `value_space_matches_str`, preserving numeric, IEEE-754 `NaN`, and UTC calendar equivalence.
//! - **XML 1.0 PUA normalization**: `DfdlValue::String` values are remapped via
//!   `dfdl_core::util::remap_raw_chars_to_pua` before pattern, enumeration, and digit checks so
//!   disallowed C0 controls match XML-escaped schema literals.
//! - **Precision preservation**: Integer (`i128`) and arbitrary-precision `DfdlValue::Decimal`
//!   bounds bypass lossy `f64` rounding during ordering checks.
//!
//! # Normative References
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

extern crate alloc;

mod numeric;
use self::numeric::{parse_bound_f32, parse_bound_f64};
mod string_pattern;

pub use self::string_pattern::{canonicalize_decimal_str, dfdl_values_logically_equal};

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};

/// Compiled XML Schema simple-type constraining facets and DFDL representation mappings.
/// Pre-parsed numeric bounds and coerced enumeration values for hot facet validation (`Lot S4`).
#[derive(Debug, Clone, Default)]
pub struct CompiledFacetCache {
    /// Pre-parsed `xs:minInclusive` as `i128`.
    pub min_inclusive_i128: Option<i128>,
    /// Pre-parsed `xs:maxInclusive` as `i128`.
    pub max_inclusive_i128: Option<i128>,
    /// Pre-parsed `xs:minExclusive` as `i128`.
    pub min_exclusive_i128: Option<i128>,
    /// Pre-parsed `xs:maxExclusive` as `i128`.
    pub max_exclusive_i128: Option<i128>,
    /// Pre-parsed `xs:minInclusive` as `f32`.
    pub min_inclusive_f32: Option<f32>,
    /// Pre-parsed `xs:maxInclusive` as `f32`.
    pub max_inclusive_f32: Option<f32>,
    /// Pre-parsed `xs:minExclusive` as `f32`.
    pub min_exclusive_f32: Option<f32>,
    /// Pre-parsed `xs:maxExclusive` as `f32`.
    pub max_exclusive_f32: Option<f32>,
    /// Pre-parsed `xs:minInclusive` as `f64`.
    pub min_inclusive_f64: Option<f64>,
    /// Pre-parsed `xs:maxInclusive` as `f64`.
    pub max_inclusive_f64: Option<f64>,
    /// Pre-parsed `xs:minExclusive` as `f64`.
    pub min_exclusive_f64: Option<f64>,
    /// Pre-parsed `xs:maxExclusive` as `f64`.
    pub max_exclusive_f64: Option<f64>,
    /// Pre-coerced typed enumeration values when lowered with a numeric/boolean simple type.
    pub typed_enumeration: Option<alloc::boxed::Box<[DfdlValue]>>,
}

/// Collection of XSD simple-type facets and `dfdlx:repValues` mappings lowered from a schema type.
///
/// Instances are constructed during schema compilation by merging base simple-type restrictions
/// with derived `xs:restriction` facets and optional `xs:union` member definitions. All runtime
/// validation routines treat unset (`None` / empty) fields as unconstrained.
///
/// # Normative References
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[derive(Debug, Clone, Default)]
pub struct SimpleTypeFacets {
    /// Lexical lower bound for `xs:minInclusive` (`value >= bound` in value space).
    ///
    /// Stored as the trimmed schema literal so integer, decimal, float, and ISO calendar
    /// comparators can interpret it without premature precision loss.
    pub min_inclusive: Option<String>,
    /// Lexical upper bound for `xs:maxInclusive` (`value <= bound` in value space).
    ///
    /// Stored as the raw schema string for type-specific numeric or calendar parsing.
    pub max_inclusive: Option<String>,
    /// Lexical strict lower bound for `xs:minExclusive` (`value > bound` in value space).
    ///
    /// Stored as the raw schema string; equality with the bound is rejected.
    pub min_exclusive: Option<String>,
    /// Lexical strict upper bound for `xs:maxExclusive` (`value < bound` in value space).
    ///
    /// Stored as the raw schema string; equality with the bound is rejected.
    pub max_exclusive: Option<String>,
    /// Primary `xs:pattern` XSD regular expression source string.
    ///
    /// Multiple `xs:pattern` siblings at the same restriction level are pre-joined as an
    /// alternation (`p1|p2`) by the schema compiler; additional derivation levels go into
    /// `extra_patterns`.
    pub pattern: Option<String>,
    /// Pre-compiled XSD `xs:pattern` regex corresponding to `pattern` for zero-recompile validation.
    ///
    /// When `None` while `pattern` is `Some`, runtime validation lazily compiles `pattern` via
    /// `DfdlRegex::new_xsd_pattern`.
    pub compiled_pattern: Option<Arc<dfdl_core::pattern::DfdlRegex>>,
    /// Chained ancestor/derived `xs:pattern` restrictions `(regex_src, compiled_regex)` combined via logical `AND`.
    ///
    /// Each tuple holds the XSD regex source and its optional pre-compiled `DfdlRegex` handle;
    /// every entry must fully match the candidate lexical string.
    pub extra_patterns: alloc::boxed::Box<[(String, Option<Arc<dfdl_core::pattern::DfdlRegex>>)]>,
    /// Allowed values for `xs:enumeration`, evaluated in XSD value space (logical `OR` across entries).
    ///
    /// Empty means no enumeration restriction is active.
    pub enumeration: Vec<String>,
    /// Minimum length constraint (`xs:minLength`), in octets for `hexBinary` or Unicode scalar chars otherwise.
    pub min_length: Option<usize>,
    /// Maximum length constraint (`xs:maxLength`), in octets for `hexBinary` or Unicode scalar chars otherwise.
    pub max_length: Option<usize>,
    /// Exact length constraint (`xs:length`), in octets for `hexBinary` or Unicode scalar chars otherwise.
    pub length: Option<usize>,
    /// Maximum significant decimal digits (`xs:totalDigits`, positive integer in XSD).
    ///
    /// Leading integer zeros and trailing fractional zeros are excluded before checking.
    pub total_digits: Option<usize>,
    /// Maximum digits after the decimal point (`xs:fractionDigits`, non-negative integer in XSD).
    ///
    /// Trailing fractional zeros are stripped prior to comparison.
    pub fraction_digits: Option<usize>,
    /// DFDL extension `dfdlx:repValues` mapping pairs `(logical_value, canonical_rep_value)`.
    ///
    /// Used by `dfdlx:repType` enumeration codecs to translate between wire representation values
    /// and logical infoset strings; ignored by `SimpleTypeFacets::has_facets`.
    pub rep_values: Vec<(String, String)>,
    /// Pre-compiled numeric `dfdlx:repValues` lookup table sorted by `(wire_integer, logical_value)`.
    ///
    /// Enables binary search during integer-backed `repType` parsing without string allocation.
    pub rep_values_numeric: Vec<(i64, String)>,
    /// Member simple-type facet sets when this type derives from an `xs:union`.
    ///
    /// Validation succeeds only if at least one member's `SimpleTypeFacets` accepts the value
    /// in addition to any facets defined directly on the union restriction itself.
    pub union_members: Vec<SimpleTypeFacets>,
    /// Boxed pre-parsed numeric bounds and coerced enumeration values (`Lot S4`).
    /// Excluded from `PartialEq`/`Eq` so uncompiled and precompiled facets compare equal.
    pub compiled_cache: Option<alloc::boxed::Box<CompiledFacetCache>>,
}

/// Compares two `SimpleTypeFacets` structurally by facet specifications, ignoring
/// compiled regex caches.
///
/// `compiled_pattern` and the cached `Option<Arc<DfdlRegex>>` slots in `extra_patterns` are
/// deliberately excluded so uncompiled and pre-compiled facet structs compare equal whenever
/// their source constraints match.
impl PartialEq for SimpleTypeFacets {
    /// Returns `true` when every constraining facet string, limit, mapping, and union member
    /// matches `other`.
    fn eq(&self, other: &Self) -> bool {
        // Compare scalar bounds and primary pattern source first, then compare only the regex
        // source strings in `extra_patterns` (skipping cached `Arc<DfdlRegex>` handles).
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

/// Marker confirming `SimpleTypeFacets` structural equality is reflexive, symmetric, and
/// transitive across all non-cache fields.
impl Eq for SimpleTypeFacets {}

impl SimpleTypeFacets {
    /// Pre-parses numeric ordering bounds and coerces numeric/boolean `xs:enumeration` values
    /// into [`Self::compiled_cache`] (recursing into `union_members`) (`Lot S4`).
    pub fn compile_cache_for_type(&mut self, simple_type: Option<dfdl_infoset::DfdlSimpleType>) {
        let parse_i128 = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .map(|t| t.strip_prefix('+').unwrap_or(t))
                .and_then(|t| t.parse::<i128>().ok())
        };
        let has_bounds = self.min_inclusive.is_some()
            || self.max_inclusive.is_some()
            || self.min_exclusive.is_some()
            || self.max_exclusive.is_some();
        let typed_enumeration = simple_type
            .filter(|st| {
                !self.enumeration.is_empty()
                    && (st.is_numeric() || *st == dfdl_infoset::DfdlSimpleType::Boolean)
            })
            .and_then(|st| {
                let mut out = Vec::with_capacity(self.enumeration.len());
                for raw in &self.enumeration {
                    let t = raw.trim();
                    let val = match st {
                        dfdl_infoset::DfdlSimpleType::Boolean => match t {
                            "true" | "1" => DfdlValue::Boolean(true),
                            "false" | "0" => DfdlValue::Boolean(false),
                            _ => return None,
                        },
                        dfdl_infoset::DfdlSimpleType::Float => {
                            DfdlValue::Float(parse_bound_f32(t)?)
                        }
                        dfdl_infoset::DfdlSimpleType::Double => {
                            DfdlValue::Double(parse_bound_f64(t)?)
                        }
                        dfdl_infoset::DfdlSimpleType::Decimal => {
                            DfdlValue::Decimal(String::from(t))
                        }
                        _ => {
                            let clean = t.strip_prefix('+').unwrap_or(t);
                            DfdlValue::Long(i64::try_from(clean.parse::<i128>().ok()?).ok()?)
                        }
                    };
                    out.push(val);
                }
                Some(out.into_boxed_slice())
            });
        if has_bounds || typed_enumeration.is_some() {
            self.compiled_cache = Some(alloc::boxed::Box::new(CompiledFacetCache {
                min_inclusive_i128: parse_i128(&self.min_inclusive),
                max_inclusive_i128: parse_i128(&self.max_inclusive),
                min_exclusive_i128: parse_i128(&self.min_exclusive),
                max_exclusive_i128: parse_i128(&self.max_exclusive),
                min_inclusive_f32: self.min_inclusive.as_deref().and_then(parse_bound_f32),
                max_inclusive_f32: self.max_inclusive.as_deref().and_then(parse_bound_f32),
                min_exclusive_f32: self.min_exclusive.as_deref().and_then(parse_bound_f32),
                max_exclusive_f32: self.max_exclusive.as_deref().and_then(parse_bound_f32),
                min_inclusive_f64: self.min_inclusive.as_deref().and_then(parse_bound_f64),
                max_inclusive_f64: self.max_inclusive.as_deref().and_then(parse_bound_f64),
                min_exclusive_f64: self.min_exclusive.as_deref().and_then(parse_bound_f64),
                max_exclusive_f64: self.max_exclusive.as_deref().and_then(parse_bound_f64),
                typed_enumeration,
            }));
        }
        for member in &mut self.union_members {
            member.compile_cache_for_type(simple_type);
        }
    }

    /// Checks whether `val` satisfies all defined facets.
    ///
    /// # Arguments
    /// - `val`: Typed infoset value to validate against this simple type's restrictions.
    ///
    /// # Returns
    /// `true` if `val` passes every active facet (pattern, enumeration, length, digits, bounds,
    /// and union membership); `false` if one or more checks fail.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[must_use]
    pub fn validate_value(&self, val: &DfdlValue) -> bool {
        self.validate_value_all(val).is_empty()
    }

    /// Fallibly checks whether `val` satisfies all defined facets.
    ///
    /// Unlike [`Self::validate_value`], propagates regex VM step/backtrack exhaustion
    /// as `DFDLErrorKind::ImplementationLimit` so ReDoS aborts are never masked as
    /// ordinary validation failures.
    pub fn try_validate_value(&self, val: &DfdlValue) -> dfdl_types::error::DFDLResult<bool> {
        Ok(self.try_validate_value_all(val)?.is_empty())
    }

    /// Evaluates every active facet against `val` and collects all failure descriptions.
    ///
    /// Delegates to [`Self::try_validate_value_all`] for legacy non-fallible callers; if
    /// regex execution hits an implementation limit, records the abort diagnostic inside
    /// the returned vector. Runtime parser/unparser/expression paths must call
    /// [`Self::try_validate_value_all`] directly so limits propagate fatally.
    pub fn validate_value_all(&self, val: &DfdlValue) -> Vec<String> {
        match self.try_validate_value_all(val) {
            Ok(errs) => errs,
            Err(e) => alloc::vec![alloc::format!("{}", e)],
        }
    }

    /// Fallibly evaluates every active facet against `val` and collects all failure descriptions.
    ///
    /// Unlike short-circuiting validators, this checks pattern/enumeration, length, decimal
    /// digits, numeric/calendar bounds, and `xs:union` membership so callers can report every
    /// violation in a single diagnostic pass while propagating regex VM resource limits as
    /// fatal `DFDLErrorKind::ImplementationLimit` errors.
    ///
    /// # Arguments
    /// - `val`: Typed infoset value to check. For `DfdlValue::String`, disallowed XML 1.0 C0
    ///   control characters are mapped to PUA codepoints before lexical checks.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if an `xs:pattern` regex evaluation
    /// aborts due to step, backtrack, or lookaround resource limits.
    pub fn try_validate_value_all(
        &self,
        val: &DfdlValue,
    ) -> dfdl_types::error::DFDLResult<Vec<String>> {
        Ok(self
            .try_validate_value_all_typed(val)?
            .into_iter()
            .map(|(_, msg)| msg)
            .collect())
    }

    /// Fallibly evaluates every active facet against `val`, preserving the structured
    /// [`dfdl_types::ValidationKind`] subtype alongside each failure description.
    ///
    /// Tags violations as:
    /// - `ValidationKind::FacetPattern` for `xs:pattern` mismatches and invalid regexes
    /// - `ValidationKind::FacetEnumeration` for `xs:enumeration` mismatches
    /// - `ValidationKind::FacetLength` for `xs:length`, `xs:minLength`, `xs:maxLength`,
    ///   `xs:totalDigits`, and `xs:fractionDigits` violations
    /// - `ValidationKind::FacetRange` for `xs:minInclusive`, `xs:maxInclusive`,
    ///   `xs:minExclusive`, and `xs:maxExclusive` violations (numeric and calendar)
    /// - `ValidationKind::General` when a value matches no `xs:union` member
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if an `xs:pattern` regex evaluation
    /// aborts due to step, backtrack, or lookaround resource limits.
    pub fn try_validate_value_all_typed(
        &self,
        val: &DfdlValue,
    ) -> dfdl_types::error::DFDLResult<Vec<(dfdl_types::ValidationKind, String)>> {
        let mut errors = Vec::new();
        // Remap raw C0 control chars in strings to XML-safe PUA codepoints fallibly so OOM
        // propagates as `ImplementationLimit` rather than silently truncating (`AUD-17`).
        let str_rep = match val {
            DfdlValue::String(s) => dfdl_core::util::try_remap_raw_chars_to_pua(s)?,
            _ => alloc::format!("{}", val),
        };

        // Run each facet group independently to accumulate all diagnostics.
        self.validate_enum_and_pattern_facets(val, &str_rep, &mut errors)?;
        self.validate_length_facets(val, &str_rep, &mut errors);
        self.validate_digit_facets(&str_rep, &mut errors);
        self.validate_bounds_facets(val, &str_rep, &mut errors);

        // For `xs:union`-derived types, the value must satisfy at least one member simple type.
        if !self.union_members.is_empty() {
            let mut matched_member = false;
            for m in &self.union_members {
                if m.try_validate_value(val)? {
                    matched_member = true;
                    break;
                }
            }
            if !matched_member {
                errors.push((
                    dfdl_types::ValidationKind::General,
                    alloc::format!("Value '{}' is not one of the union members", str_rep),
                ));
            }
        }

        Ok(errors)
    }

    /// Validates range facets (`minInclusive`, `maxInclusive`, `minExclusive`, `maxExclusive`)
    /// for ISO calendar values (`xs:dateTime`, `xs:date`, `xs:time`).
    ///
    /// Both the value and each configured bound are converted to signed UTC epoch milliseconds via
    /// `dfdl_infoset::iso_calendar::cal_to_utc_ms` so differing timezone offsets compare
    /// accurately in instant-in-time space. If either conversion yields `None`, the bound fails.
    ///
    /// # Arguments
    /// - `val`: Calendar `DfdlValue` (`DateTime`, `Date`, or `Time`) used to query `simple_type()`.
    /// - `str_rep`: Lexical ISO calendar representation of `val`.
    /// - `errors`: Accumulator receiving one diagnostic string per violated or unparseable bound.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    fn validate_calendar_bounds(
        &self,
        val: &DfdlValue,
        str_rep: &str,
        errors: &mut Vec<(dfdl_types::ValidationKind, String)>,
    ) {
        let val_str = str_rep.trim();
        let val_kind = val.simple_type();
        // Format failure diagnostics with epoch-ms context when the bound parses cleanly.
        let fmt_cal_bound = |facet_name: &str, bound: &str| -> String {
            if let Some(ms) = dfdl_infoset::iso_calendar::cal_to_utc_ms(val_kind, bound) {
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
        // Pre-normalize the infoset calendar value once with full nanosecond precision before iterating the 4 bounds.
        let val_inst = dfdl_infoset::iso_calendar::calendar_to_utc_instant(val_str, val_kind);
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
        for (facet_name, bound_opt, inclusive, rejected_ord) in bounds {
            let Some(ref bound_raw) = *bound_opt else {
                continue;
            };
            let b = bound_raw.trim();
            // Compare only when both value and bound normalize to UTC nanosecond instants.
            let ord_opt = val_inst
                .zip(dfdl_infoset::iso_calendar::calendar_to_utc_instant(
                    b, val_kind,
                ))
                .map(|(v, bm)| v.cmp(&bm));
            let ok = ord_opt.is_some_and(|ord| {
                ord != rejected_ord && (inclusive || ord != core::cmp::Ordering::Equal)
            });
            if !ok {
                errors.push((
                    dfdl_types::ValidationKind::FacetRange,
                    fmt_cal_bound(facet_name, b),
                ));
            }
        }
    }

    /// Validates `val` against all defined facets and returns a `DFDLErrorKind::Validation` error
    /// summarizing any failures.
    ///
    /// # Arguments
    /// - `val`: Typed infoset value to validate.
    ///
    /// # Returns
    /// `Ok(())` when every active facet is satisfied.
    ///
    /// # Errors
    /// Returns `Err(DFDLError)` with `DFDLErrorKind::Validation` whose message joins all failed
    /// facet diagnostics with `"; "`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
    pub fn validate_value_detailed(&self, val: &DfdlValue) -> DFDLResult<()> {
        let errs = self.try_validate_value_all_typed(val)?;
        if let Some((kind, _)) = errs.first() {
            let msgs: Vec<&str> = errs.iter().map(|(_, m)| m.as_str()).collect();
            let msg = alloc::format!("Validation Error: {}", msgs.join("; "));
            Err(DFDLError::validation(*kind, &msg))
        } else {
            Ok(())
        }
    }

    /// Returns `true` if any XSD constraining facet or `xs:union` member list is present.
    ///
    /// DFDL `dfdlx:repValues` tables (`rep_values`, `rep_values_numeric`) are representation
    /// translation metadata rather than validation constraints and are intentionally excluded.
    ///
    /// # Returns
    /// `true` when at least one constraining facet or union member is configured; `false` when
    /// validation is a no-op.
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies `AUD-016`: catastrophic backtracking in an `xs:pattern` facet must surface
    /// as a fatal `DFDLErrorKind::ImplementationLimit` via `try_validate_value_all` rather
    /// than silently returning `false` as a validation failure.
    #[test]
    fn test_aud016_try_validate_value_all_catastrophic_pattern_limit() {
        // Construct a facet with a classic nested-quantifier ReDoS pattern.
        let facets = SimpleTypeFacets {
            pattern: Some(alloc::string::String::from("(a+)+b")),
            compiled_pattern: Some(Arc::new(
                dfdl_core::pattern::DfdlRegex::new_xsd_pattern("(a+)+b").unwrap(),
            )),
            ..Default::default()
        };
        // Input forces exponential backtracking before failing on trailing `'X'`.
        let val = DfdlValue::String(alloc::string::String::from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaX"));
        let err = facets.try_validate_value_all(&val).unwrap_err();
        assert_eq!(
            err.kind,
            dfdl_types::error::DFDLErrorKind::ImplementationLimit
        );
    }

    /// Verifies `AUD-019` / `expressions3.tdml::test_array_self_expr2`:
    /// `InfosetPath::is_self_only()` must reject indexed or predicated self steps
    /// (such as `.[1]`) so `BoundExprOp::SelfEqLiteral` never bypasses SDE checks.
    #[test]
    fn test_aud019_is_self_only_rejects_predicates() {
        // Bare `.` and empty root paths qualify as self-only.
        assert!(dfdl_core::expr::path::InfosetPath::parse(".").is_self_only());
        assert!(dfdl_core::expr::path::InfosetPath::parse("self::node()").is_self_only());
        // Indexed or filtered self steps MUST NOT qualify as self-only.
        assert!(!dfdl_core::expr::path::InfosetPath::parse(".[1]").is_self_only());
        assert!(!dfdl_core::expr::path::InfosetPath::parse(".[. eq 'x']").is_self_only());
        assert!(!dfdl_core::expr::path::InfosetPath::parse("self::foo").is_self_only());
    }
}
