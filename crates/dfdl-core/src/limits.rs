//! Resource limits for DFDL parsing, unparsing, and schema compilation.
//!
//! To enforce panic-freedom and prevent infinite recursion or unbounded memory growth,
//! all engine operations evaluate operations against configured [`ResourceLimits`].
//!
//! Normative reference: [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234), [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048).

/// Execution and memory limits for the DFDL engine.
///
/// Prevents denial-of-service, stack overflow, or memory exhaustion from untrusted inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Maximum nesting depth for schema components and Infoset nodes.
    pub max_nesting_depth: usize,
    /// Maximum number of array occurrences during parsing or unparsing.
    pub max_array_occurrences: usize,
    /// Maximum lookahead or backtracking window size in bytes.
    pub max_backtrack_bytes: usize,
    /// Maximum work cycles allowed during expression/regex evaluation.
    pub max_expression_work: usize,
    /// Maximum number of total Infoset nodes allowed.
    pub max_infoset_nodes: usize,
    /// Maximum schema byte size accepted by the schema compiler.
    pub max_schema_bytes: usize,
    /// Maximum skip length in bytes for leadingSkip and trailingSkip (Daffodil tunable: maxSkipLengthInBytes).
    pub max_skip_length_in_bytes: usize,
}

/// Default limit for skip length in bytes (leadingSkip and trailingSkip) per DFDL tunable standards.
pub const DEFAULT_MAX_SKIP_LENGTH_IN_BYTES: usize = 1024;

/// Maximum number of compiled terms permitted in a single schema arena during lowering.
pub const MAX_COMPILE_SCHEMA_TERMS: usize = 100_000;

/// Maximum recursive traversal depth permitted across schema graphs during validation and lowering.
pub const MAX_COMPILE_GRAPH_DEPTH: usize = 256;

/// Maximum fixed-point iterations permitted during static suspension and dataflow propagation.
pub const MAX_COMPILE_FIXED_POINT_ITERS: usize = 1_024;

/// Maximum distinct parent/group-ref contexts tracked per `NodeId` before degrading to `Unknown`.
pub const MAX_COMPILE_NODE_CONTEXTS: usize = 16;

/// Default maximum property bindings permitted in a single [`PropertyStore`](crate::expr::PropertyStore).
pub const MAX_COMPILE_PROPERTY_BINDINGS: usize = 16_384;

/// Maximum flattened scalar steps allowed inside a single [`FixedBinarySequencePlan`](crate::schema::semantic::FixedBinarySequencePlan) (`W05`).
pub const MAX_FIXED_BINARY_STEPS_PER_PLAN: usize = 512;

/// Aggregate cap on expanded [`FixedBinaryFieldStep`](crate::schema::semantic::FixedBinaryFieldStep) entries across one compiled schema (`W05`).
pub const MAX_FIXED_BINARY_TOTAL_STEPS: usize = 8_192;

impl Default for ResourceLimits {
    /// Returns safe default resource limits suitable for constrained environments.
    #[inline]
    fn default() -> Self {
        Self {
            max_nesting_depth: 256,
            max_array_occurrences: 65_536,
            max_backtrack_bytes: 1_048_576, // 1 MiB
            max_expression_work: 100_000,
            max_infoset_nodes: 500_000,
            max_schema_bytes: 10_485_760, // 10 MiB
            max_skip_length_in_bytes: DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
        }
    }
}

impl ResourceLimits {
    /// Checks if a proposed nesting depth exceeds configured limits.
    #[inline]
    #[must_use]
    pub const fn check_nesting(&self, depth: usize) -> bool {
        depth <= self.max_nesting_depth
    }

    /// Checks if a count of array occurrences exceeds configured limits.
    #[inline]
    #[must_use]
    pub const fn check_array_occurrences(&self, count: usize) -> bool {
        count <= self.max_array_occurrences
    }

    /// Checks if a skip length in bytes exceeds the configured tunable limit.
    #[inline]
    #[must_use]
    pub const fn check_skip_length(&self, skip_bytes: usize) -> bool {
        skip_bytes <= self.max_skip_length_in_bytes
    }

    /// Checks if a proposed Infoset node count exceeds configured limits.
    #[inline]
    #[must_use]
    pub const fn check_infoset_nodes(&self, count: usize) -> bool {
        count <= self.max_infoset_nodes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resource_limits_defaults() {
        let limits = ResourceLimits::default();
        assert_eq!(limits.max_nesting_depth, 256);
        assert_eq!(limits.max_array_occurrences, 65_536);
        assert!(limits.check_nesting(256));
        assert!(!limits.check_nesting(257));
        assert!(limits.check_array_occurrences(65_536));
        assert!(!limits.check_array_occurrences(65_537));
        assert!(limits.check_infoset_nodes(500_000));
        assert!(!limits.check_infoset_nodes(500_001));
    }
}
