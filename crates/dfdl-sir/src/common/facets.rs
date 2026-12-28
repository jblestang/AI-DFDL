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
    fn validate_enum_and_pattern_facets(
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
    fn validate_length_facets(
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
    fn validate_digit_facets(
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
    fn validate_bounds_facets(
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
    fn validate_numeric_bounds(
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
fn parse_bound_f64(s: &str) -> Option<f64> {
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
fn parse_bound_f32(s: &str) -> Option<f32> {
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
fn count_decimal_digits(raw: &str) -> (usize, usize) {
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
fn enumeration_value_matches(val: &DfdlValue, str_rep: &str, enum_str: &str) -> bool {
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
                super::delimiter::eq_unicode_ignore_case(ls.as_ref(), rs.as_ref())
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
