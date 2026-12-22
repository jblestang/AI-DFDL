//! Resource limits for DFDL parsing, unparsing, and schema compilation.
//!
//! # Architecture Role
//! Centralizes runtime and compile-time safety bounds consulted by `ParserEngine`,
//! `UnparserEngine`, the schema lowering pipeline, the expression evaluator, and
//! `PropertyStore` construction. Enforcing these limits prevents stack exhaustion,
//! infinite recursion across cyclic schema graphs, ReDoS backtracking blowup, and
//! unbounded memory allocation on untrusted schemas or malformed data streams.
//!
//! # Key Invariants
//! - All runtime limit checks (`check_nesting`, `check_array_occurrences`,
//!   `check_skip_length`, `check_infoset_nodes`) use inclusive upper bounds (`<=`),
//!   allowing values equal to the configured maximum and rejecting `limit + 1`.
//! - Compile-time `MAX_COMPILE_*` and `MAX_FIXED_BINARY_*` constants bound schema
//!   graph traversal, term lowering, fixed-point dataflow passes, and fast-path
//!   plan expansion without heap blowup.
//! - Every `ResourceLimits::default()` field is calibrated for constrained
//!   `#![no_std]` + `alloc` environments while accommodating realistic DFDL schemas.
//!
//! # Normative References
//! - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) (Processing Errors and Implementation Limits)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`dfdl:leadingSkip` and `dfdl:trailingSkip`)
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits and Tunables)

/// Execution and memory limits for the DFDL engine.
///
/// Prevents denial-of-service, stack overflow, or memory exhaustion from untrusted inputs.
/// Callers may construct a custom `ResourceLimits` instance to tighten caps for
/// adversarial inputs or relax them for unusually large schemas and documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Maximum nesting depth (0-based or 1-based level count checked via `check_nesting`)
    /// for schema components and Infoset nodes before raising an implementation limit error.
    pub max_nesting_depth: usize,
    /// Maximum number of array occurrences permitted per array element during parsing
    /// or unparsing (`xs:element` with `maxOccurs > 1` or `unbounded`).
    pub max_array_occurrences: usize,
    /// Maximum lookahead or speculative backtracking window size in bytes retained
    /// across points of uncertainty (PoUs).
    pub max_backtrack_bytes: usize,
    /// Maximum abstract work cycles allowed during DFDL/XPath expression evaluation.
    pub max_expression_work: usize,
    /// Maximum VM execution steps permitted for regular-expression matching in
    /// `dfdl:lengthPattern` and pattern assertions/discriminators.
    ///
    /// Defaults to `16_000_000` (calibrated for linear scans across the 1 MiB
    /// `MAX_PATTERN_LOOKAHEAD_BYTES` window, ~15 VM steps/byte) so realistic formats such
    /// as `DFDLSchemas/JPEG` succeed while adversarial ReDoS patterns are capped.
    pub max_regex_steps: usize,
    /// Maximum total Infoset nodes permitted in a single parsed or unparsed document tree.
    pub max_infoset_nodes: usize,
    /// Maximum schema source byte size accepted by the schema compiler.
    pub max_schema_bytes: usize,
    /// Maximum skip length in bytes for `dfdl:leadingSkip` and `dfdl:trailingSkip`
    /// (aligned with the Daffodil tunable `maxSkipLengthInBytes`).
    pub max_skip_length_in_bytes: usize,
    /// Maximum global suspension replay steps permitted while resolving forward-referencing
    /// `dfdl:outputValueCalc` and dynamic delimiter chains in `UnparserEngine`.
    pub max_suspension_replays: usize,
}

/// Default limit for skip length in bytes (`leadingSkip` and `trailingSkip`) per DFDL tunable standards.
///
/// Applied when constructing `ResourceLimits::default()`, capping alignment-skip
/// regions at 1 KiB unless overridden by the caller.
pub const DEFAULT_MAX_SKIP_LENGTH_IN_BYTES: usize = 1024;

/// Maximum number of compiled terms permitted in a single schema arena during lowering.
///
/// Checked in schema building and semantic lowering so pathological or deeply expanded
/// schemas fail cleanly with an implementation-limit error instead of exhausting memory.
pub const MAX_COMPILE_SCHEMA_TERMS: usize = 100_000;

/// Maximum recursive traversal depth permitted across schema graphs during validation and lowering.
///
/// Guards recursive capability checks, empty-footprint analysis, choice-match lowering,
/// expression DFS, and group-reference expansion against deep nesting or undetected cycles.
pub const MAX_COMPILE_GRAPH_DEPTH: usize = 256;

/// Maximum fixed-point iterations permitted during static suspension and dataflow propagation.
///
/// Bounds iterative convergence loops in expression planning so non-converging constraint
/// graphs terminate deterministically.
pub const MAX_COMPILE_FIXED_POINT_ITERS: usize = 1_024;

/// Maximum distinct parent/group-ref contexts tracked per `NodeId` before degrading to `Unknown`.
///
/// Prevents exponential path explosion when a shared `xs:group` or global definition is
/// referenced through many distinct enclosing element stacks.
pub const MAX_COMPILE_NODE_CONTEXTS: usize = 16;

/// Default maximum property bindings permitted in a single [`PropertyStore`](crate::expr::PropertyStore).
///
/// Bounds the number of resolved DFDL property entries stored per compiled schema
/// when no explicit override is configured.
pub const MAX_COMPILE_PROPERTY_BINDINGS: usize = 16_384;

/// Maximum flattened scalar steps allowed inside a single [`FixedBinarySequencePlan`](crate::schema::semantic::FixedBinarySequencePlan) (`W05`).
///
/// Caps per-sequence unrolled binary-field fast-path expansion so nested fixed-width
/// sequences with exponential group reuse fall back cleanly rather than blowing up plan size.
pub const MAX_FIXED_BINARY_STEPS_PER_PLAN: usize = 512;

/// Aggregate cap on expanded [`FixedBinaryFieldStep`](crate::schema::semantic::FixedBinaryFieldStep) entries across one compiled schema (`W05`).
///
/// Enforced as a schema-wide decrementing budget during sequence lowering so total
/// fast-path binary step allocations remain strictly bounded across all sequences.
pub const MAX_FIXED_BINARY_TOTAL_STEPS: usize = 8_192;

impl Default for ResourceLimits {
    /// Returns safe default resource limits suitable for constrained environments.
    ///
    /// Configures conservative caps (256 nesting levels, 65,536 array elements,
    /// 16 MiB backtrack window, 100,000 expression steps, 16,000,000 regex VM steps,
    /// 500,000 Infoset nodes, 10 MiB schema input, and `DEFAULT_MAX_SKIP_LENGTH_IN_BYTES`
    /// skip bytes).
    #[inline]
    fn default() -> Self {
        Self {
            // Bounded call/tree depth to prevent stack overflow on recursive or deep schemas.
            max_nesting_depth: 256,
            // Prevent unbounded array element accumulation on malformed/streaming inputs.
            max_array_occurrences: 65_536,
            // 16 MiB speculative backtracking buffer cap (accommodates multi-MB formats like BMP).
            max_backtrack_bytes: 16_777_216, // 16 MiB
            // Step budget for XPath/DFDL expression evaluation.
            max_expression_work: 100_000,
            // Step budget for regex VM matching (calibrated for 1 MiB `MAX_PATTERN_LOOKAHEAD_BYTES`).
            max_regex_steps: 16_000_000,
            // Total Infoset node ceiling for a single parse/unparse run.
            max_infoset_nodes: 500_000,
            // 10 MiB maximum raw schema input size.
            max_schema_bytes: 10_485_760, // 10 MiB
            // Default 1 KiB cap for `dfdl:leadingSkip` and `dfdl:trailingSkip`.
            max_skip_length_in_bytes: DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            // Bound global unparser suspension replay iterations to avoid exponential blowup.
            max_suspension_replays: 1_024,
        }
    }
}

impl ResourceLimits {
    /// Checks if a proposed nesting depth is within configured limits.
    ///
    /// # Arguments
    /// - `depth`: Current nesting depth being entered or evaluated.
    ///
    /// # Returns
    /// `true` when `depth <= self.max_nesting_depth`; `false` if the limit is exceeded.
    #[inline]
    #[must_use]
    pub const fn check_nesting(&self, depth: usize) -> bool {
        depth <= self.max_nesting_depth
    }

    /// Checks if a count of array occurrences is within configured limits.
    ///
    /// # Arguments
    /// - `count`: Number of array occurrences parsed or unparsed so far.
    ///
    /// # Returns
    /// `true` when `count <= self.max_array_occurrences`; `false` if the limit is exceeded.
    #[inline]
    #[must_use]
    pub const fn check_array_occurrences(&self, count: usize) -> bool {
        count <= self.max_array_occurrences
    }

    /// Checks if a skip length in bytes is within the configured tunable limit.
    ///
    /// # Arguments
    /// - `skip_bytes`: Byte length of a `dfdl:leadingSkip` or `dfdl:trailingSkip` region.
    ///
    /// # Returns
    /// `true` when `skip_bytes <= self.max_skip_length_in_bytes`; `false` if exceeded.
    #[inline]
    #[must_use]
    pub const fn check_skip_length(&self, skip_bytes: usize) -> bool {
        skip_bytes <= self.max_skip_length_in_bytes
    }

    /// Checks if a proposed Infoset node count is within configured limits.
    ///
    /// # Arguments
    /// - `count`: Total Infoset node count after adding a candidate node.
    ///
    /// # Returns
    /// `true` when `count <= self.max_infoset_nodes`; `false` if the limit is exceeded.
    #[inline]
    #[must_use]
    pub const fn check_infoset_nodes(&self, count: usize) -> bool {
        count <= self.max_infoset_nodes
    }

    /// Checks if a suspension replay step count is within configured limits.
    ///
    /// # Arguments
    /// - `steps`: Cumulative replay steps executed during the current resolution pass.
    ///
    /// # Returns
    /// `true` when `steps <= self.max_suspension_replays`; `false` if exceeded.
    #[inline]
    #[must_use]
    pub const fn check_suspension_replays(&self, steps: usize) -> bool {
        steps <= self.max_suspension_replays
    }
}

#[cfg(test)]
/// Unit tests verifying default resource limit values and inclusive boundary predicates.
mod tests {
    use super::*;

    /// Verifies `ResourceLimits::default()` values and inclusive (`<=`) vs overflow (`+ 1`) checks.
    #[test]
    fn test_resource_limits_defaults() {
        // Arrange: construct default limits profile.
        let limits = ResourceLimits::default();
        // Assert: verify baseline nesting and array occurrence defaults.
        assert_eq!(limits.max_nesting_depth, 256);
        assert_eq!(limits.max_array_occurrences, 65_536);
        // Assert: exact boundary passes and `limit + 1` fails for nesting, arrays, and Infoset nodes.
        assert!(limits.check_nesting(256));
        assert!(!limits.check_nesting(257));
        assert!(limits.check_array_occurrences(65_536));
        assert!(!limits.check_array_occurrences(65_537));
        assert!(limits.check_infoset_nodes(500_000));
        assert!(!limits.check_infoset_nodes(500_001));
        assert!(limits.check_suspension_replays(1_024));
        assert!(!limits.check_suspension_replays(1_025));
    }
}
