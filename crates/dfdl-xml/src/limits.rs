//! Resource limits and namespace-strictness configuration for the `dfdl-xml` streaming XML parser.
//!
//! Enforces explicit upper bounds on XML element nesting depth, per-element
//! attribute counts, token byte lengths, and entity expansion budgets. These
//! guardrails protect schema compilation and document parsing from stack
//! exhaustion, memory exhaustion, and XML denial-of-service vectors (such as
//! Billion Laughs / quadratic entity expansion).
//!
//! # Invariants
//!
//! - All numeric limit checks (`check_depth`, `check_attribute_count`, and
//!   token-length checks in `XmlReader`) treat the configured limit as an
//!   inclusive maximum (`value <= limit`).
//! - Setting `strict_namespaces` to `false` relaxes undeclared-prefix handling
//!   only for non-normative compatibility; DFDL schemas normally require strict
//!   namespace conformance.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)

/// Resource limits and namespace-resolution policy for XML parsing.
///
/// Passed to `XmlReader::with_limits` (or used implicitly via
/// [`XmlReaderLimits::default`]) to bound memory and recursion depth during
/// pull parsing. Exceeding structural or token limits causes the reader to emit
/// [`crate::error::XmlErrorKind::LimitExceeded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmlReaderLimits {
    /// Maximum allowed element nesting depth (inclusive).
    ///
    /// Tracks open `<element>` frames on the parser stack; exceeding this depth
    /// prevents unbounded stack/heap growth on deeply nested inputs.
    pub max_depth: usize,
    /// Maximum number of attributes permitted on a single start element (inclusive).
    ///
    /// Guards against quadratic attribute-deduplication or oversized attribute
    /// vectors on malformed or adversarial `<tag a1="..." ...>` elements.
    pub max_attributes: usize,
    /// Maximum byte length for a single token, element name, or attribute value (inclusive).
    ///
    /// Measured in UTF-8 bytes by `XmlReader` when validating element names and
    /// attribute names/values.
    pub max_token_length: usize,
    /// Maximum allowed entity expansion buffer size in bytes.
    ///
    /// Bounds cumulative or temporary buffer growth when expanding character
    /// and predefined entities to mitigate Billion Laughs style amplification.
    pub max_entity_expansion_bytes: usize,
    /// Whether undeclared XML namespace prefixes raise an error (`true`) or
    /// fall back to treating the prefix as a literal namespace string (`false`).
    ///
    /// # Normative References
    ///
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
    pub strict_namespaces: bool,
}

impl Default for XmlReaderLimits {
    /// Returns conservative default resource limits for safe XML parsing.
    ///
    /// # Defaults
    ///
    /// - `max_depth`: `128` nested elements.
    /// - `max_attributes`: `128` attributes per element.
    /// - `max_token_length`: `5_000` bytes (W3C XML parser token ceiling).
    /// - `max_entity_expansion_bytes`: `1_048_576` bytes (`1 MiB`).
    /// - `strict_namespaces`: `true` (reject undeclared prefixes).
    #[inline]
    fn default() -> Self {
        Self {
            // Bounded element stack depth sufficient for real-world DFDL schemas.
            max_depth: 128,
            // Bounded attribute fan-out per element start tag.
            max_attributes: 128,
            max_token_length: 5_000,              // 5,000 chars standard W3C XML parser entity/name limit
            max_entity_expansion_bytes: 104_8576, // 1 MiB
            // Enforce Namespaces in XML 1.0 prefix binding rules by default.
            strict_namespaces: true,
        }
    }
}

impl XmlReaderLimits {
    /// Checks whether a proposed element nesting depth is within `max_depth`.
    ///
    /// # Arguments
    ///
    /// * `depth` - 1-based or current element nesting depth to validate.
    ///
    /// # Returns
    ///
    /// `true` when `depth <= self.max_depth`, otherwise `false`.
    #[inline]
    #[must_use]
    pub const fn check_depth(&self, depth: usize) -> bool {
        depth <= self.max_depth
    }

    /// Checks whether an element's attribute count is within `max_attributes`.
    ///
    /// # Arguments
    ///
    /// * `count` - Total attributes parsed on the current start element.
    ///
    /// # Returns
    ///
    /// `true` when `count <= self.max_attributes`, otherwise `false`.
    #[inline]
    #[must_use]
    pub const fn check_attribute_count(&self, count: usize) -> bool {
        count <= self.max_attributes
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies default limit constants and inclusive/exclusive depth boundary checks.
    #[test]
    fn test_xml_limits_defaults() {
        // Arrange: construct the default conservative limits profile.
        let limits = XmlReaderLimits::default();
        // Assert: verify default ceilings and depth predicate behavior.
        assert_eq!(limits.max_depth, 128);
        assert_eq!(limits.max_attributes, 128);
        assert!(limits.check_depth(100));
        assert!(!limits.check_depth(200));
    }
}
