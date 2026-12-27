//! DFDL Specification baseline definitions and feature profile metadata.
//!
//! This module pins the normative DFDL specification baseline (OGF GFD-R-P.240)
//! along with incorporated errata, conformance levels, and feature profiles.
//!
//! # Architecture Role
//!
//! `dfdl-core` exposes `SpecBaseline`, `ConformanceLevel`, and `FeatureProfile`
//! as compile-time constants and lightweight value types so downstream crates
//! (schema parser, expression evaluator, runtime engine, and CLI diagnostics)
//! can query the targeted specification version and enabled capability flags
//! without runtime allocation.
//!
//! # Key Invariants
//!
//! - `DFDL_1_0_BASELINE` is a `const` pinned to OGF GFD-R-P.240 version `1.0`
//!   with errata incorporated.
//! - `FeatureProfile::extended()` is `const`-constructible and represents the
//!   engine's standard initial profile (`ConformanceLevel::Extended` with core
//!   optional capabilities enabled).
//! - Boolean flags on `FeatureProfile` reflect explicit engine capabilities
//!   independently of the nominal `ConformanceLevel` label.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039) (Introduction and specification scope)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance levels and processor requirements)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Optional features and property support)

/// Normative specification reference metadata.
///
/// Holds immutable identification metadata for the target DFDL specification
/// document, semantic version numbers, and whether published errata are
/// incorporated into the engine's conformance baseline.
///
/// # Normative References
///
/// - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpecBaseline {
    /// Normative OGF document identifier string (e.g., `"OGF GFD-R-P.240"`).
    pub doc_id: &'static str,
    /// Major specification version number (`1` for DFDL 1.0).
    pub version_major: u8,
    /// Minor specification version number (`0` for DFDL 1.0).
    pub version_minor: u8,
    /// Whether incorporated specification errata are treated as normative.
    pub errata_included: bool,
}

/// Baseline specification constant representing OGF GFD-R-P.240 DFDL 1.0.
///
/// Pins the engine to DFDL version `1.0` (`version_major = 1`, `version_minor = 0`)
/// with published errata enabled (`errata_included = true`).
///
/// # Normative References
///
/// - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
pub const DFDL_1_0_BASELINE: SpecBaseline = SpecBaseline {
    doc_id: "OGF GFD-R-P.240",
    version_major: 1,
    version_minor: 0,
    errata_included: true,
};

/// Engine conformance profile level.
///
/// Defines the nominal DFDL 1.0 conformance tier supported by a specific
/// engine build or runtime configuration. Each higher tier encompasses the
/// capabilities of lower tiers and unlocks additional schema constructs.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConformanceLevel {
    /// Minimal profile: basic binary and text scalars, fixed or implicit lengths,
    /// and ordered sequence groups without speculative branching.
    ///
    /// Covers core representation framing ([DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143))
    /// and sequence groups ([DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)).
    Minimal,
    /// Extended profile: adds variable-occurrence arrays, discriminators,
    /// assertions, and text escape schemes on top of `Minimal`.
    ///
    /// Covers assertions/discriminators ([DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083),
    /// [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)), escape schemes
    /// ([DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)), and arrays
    /// ([DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)).
    Extended,
    /// Full profile: complete DFDL 1.0 standard including calendar formats,
    /// packed decimals, and all optional DFDL features.
    ///
    /// Covers packed/zoned decimals ([DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)),
    /// calendar types ([DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)),
    /// and optional conformance features ([DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)).
    Full,
}

/// Feature profile metadata describing a DFDL conformance tier.
///
/// This is an immutable, compile-time capability-descriptor struct (it is **not**
/// consulted as an active runtime feature gate by `SchemaCompiler`, `ParserEngine`,
/// or `UnparserEngine`; individual runtime policies are configured on those types).
/// Keeping boolean capability fields alongside `level` lets downstream tooling and
/// diagnostics inspect the targeted DFDL 1.0 profile without runtime allocation.
///
/// # Normative References
///
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureProfile {
    /// Active nominal conformance level (`Minimal`, `Extended`, or `Full`).
    pub level: ConformanceLevel,
    /// Enables IEEE-754 / IBM binary floating-point number primitives.
    ///
    /// See [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168).
    pub enable_binary_floats: bool,
    /// Enables regular-expression pattern matching (e.g., `lengthKind="pattern"` and `testKind="pattern"`).
    ///
    /// See [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) and
    /// [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083).
    pub enable_regex: bool,
    /// Enables dynamic DFDL XPath expression evaluation (`{ ... }`).
    ///
    /// See [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) and
    /// [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233).
    pub enable_expressions: bool,
    /// Enables element default values (`default`) and nil value representation (`nilValue` / `nilKind`).
    ///
    /// See [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) and
    /// [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179).
    pub enable_defaults_and_nils: bool,
}

impl FeatureProfile {
    /// Constructs the standard initial feature profile (`Extended` conformance level).
    ///
    /// Enables binary floats, regular expressions, DFDL expressions, and
    /// defaults/nils alongside `ConformanceLevel::Extended`.
    ///
    /// # Returns
    ///
    /// A `const` `FeatureProfile` value configured for `ConformanceLevel::Extended`
    /// with all four optional capability flags set to `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    ///
    /// # Examples
    /// ```rust
    /// use dfdl_core::spec::{FeatureProfile, ConformanceLevel};
    /// let profile = FeatureProfile::extended();
    /// assert_eq!(profile.level, ConformanceLevel::Extended);
    /// assert!(profile.enable_regex);
    /// ```
    #[inline]
    #[must_use]
    pub const fn extended() -> Self {
        // Construct the Extended tier profile with core optional flags enabled.
        Self {
            level: ConformanceLevel::Extended,
            enable_binary_floats: true,
            enable_regex: true,
            enable_expressions: true,
            enable_defaults_and_nils: true,
        }
    }

    /// Constructs the full DFDL 1.0 conformance feature profile (`Full` conformance level).
    ///
    /// Enables all DFDL 1.0 optional features supported by the engine (excluding `dfdl:textBidi="yes"`,
    /// which was removed/reserved in GFD.240, and proprietary `dfdlx:*` extensions).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    ///
    /// # Examples
    /// ```rust
    /// use dfdl_core::spec::{FeatureProfile, ConformanceLevel};
    /// let profile = FeatureProfile::full();
    /// assert_eq!(profile.level, ConformanceLevel::Full);
    /// assert!(profile.enable_binary_floats);
    /// ```
    #[inline]
    #[must_use]
    pub const fn full() -> Self {
        Self {
            level: ConformanceLevel::Full,
            enable_binary_floats: true,
            enable_regex: true,
            enable_expressions: true,
            enable_defaults_and_nils: true,
        }
    }
}

/// Unit tests verifying pinned DFDL specification baseline constants and default feature profiles.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `DFDL_1_0_BASELINE` pins the exact OGF GFD-R-P.240 DFDL 1.0 metadata.
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn test_spec_baseline_values() {
        // Assert: document ID, major/minor version, and errata flag match DFDL 1.0 baseline.
        assert_eq!(DFDL_1_0_BASELINE.doc_id, "OGF GFD-R-P.240");
        assert_eq!(DFDL_1_0_BASELINE.version_major, 1);
        assert_eq!(DFDL_1_0_BASELINE.version_minor, 0);
        assert!(DFDL_1_0_BASELINE.errata_included);
    }

    /// Verifies that `FeatureProfile::extended()` returns `ConformanceLevel::Extended`
    /// with all optional capability toggles enabled.
    #[test]
    fn test_feature_profile_extended() {
        // Act: construct the standard Extended feature profile.
        let profile = FeatureProfile::extended();
        // Assert: conformance level and all capability flags match Extended defaults.
        assert_eq!(profile.level, ConformanceLevel::Extended);
        assert!(profile.enable_binary_floats);
        assert!(profile.enable_regex);
        assert!(profile.enable_expressions);
        assert!(profile.enable_defaults_and_nils);
    }

    /// Verifies that `FeatureProfile::full()` returns `ConformanceLevel::Full`
    /// with all optional capability toggles enabled.
    #[test]
    fn test_feature_profile_full() {
        let profile = FeatureProfile::full();
        assert_eq!(profile.level, ConformanceLevel::Full);
        assert!(profile.enable_binary_floats);
        assert!(profile.enable_regex);
        assert!(profile.enable_expressions);
        assert!(profile.enable_defaults_and_nils);
    }
}
