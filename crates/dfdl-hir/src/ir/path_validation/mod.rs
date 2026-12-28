//! Static XPath query-style path, namespace, and expression signature validation for `CompiledSchema`.
//!
//! # Architecture Role
//!
//! This module implements compile-time static analysis over compiled DFDL schemas prior to runtime
//! parsing and unparsing. After `SemanticSchema` lowering constructs `ExprPlan` element-context
//! stacks (`elem_contexts`) for each schema component, `CompiledSchema::validate_query_style_paths`
//! walks every expression-bearing property and statement across all terms in the compiled IR.
//!
//! ```text
//! SemanticSchema lowering ──▶ ExprPlan (elem_contexts + ExprOrigin namespaces)
//!                                    │
//!                                    ▼
//! CompiledSchema::validate_query_style_paths
//!   ├─ Stage 1: collect_ambiguous_count_targets (global fn:count multiplicity map)
//!   ├─ Stage 2: validate_expression_namespaces  (QName prefix checks per ExprOrigin)
//!   └─ Stage 3: validate_term_exprs             (per-context AST & path checks)
//!                 ├─ validate_occurs_count_ast
//!                 └─ check_ast_query_paths ──▶ check_path_for_query_style_from
//!                                          └── resolve_path_target_from
//! ```
//!
//! # Key Invariants
//!
//! - **No query-style paths**: Referencing an array element without an index predicate is rejected
//!   as a Schema Definition Error unless explicitly exempted (such as inside `fn:count`, `fn:exists`,
//!   `fn:empty`, `fn:not`, or `fn:exactly-one` where unambiguous).
//! - **No unsupported axes**: The XPath attribute axis (`@`) is rejected statically in both step
//!   targets and unquoted step predicates.
//! - **No past-root upward steps**: Relative paths whose `..` steps climb above the schema root
//!   element under an enclosing context stack fail with `DFDLErrorCode::PastRootNavigation`.
//! - **Context-sensitive resolution**: Relative paths are validated against every enclosing element
//!   context stack recorded in `ExprPlan`; if context enumeration overflowed, a Schema Definition
//!   Warning is emitted and collected deduplicated on `SemanticSchema`.
//! - **Zero mutation of IR**: Validation only inspects `CompiledSchema` terms and records warnings
//!   or returns `DFDLError` diagnostics.
//!
//! # Diagnostics Emitted
//!
//! - **Errors (`DFDLErrorKind::SchemaDefinition`)**:
//!   - `DFDLErrorCode::PastRootNavigation`: relative `..` path climbs above the schema root element.
//!   - Query-style / ambiguity / indexing errors: unindexed array step, ambiguous scalar-vs-array
//!     step, indexing applied to a non-array required scalar, or `fn:count` given a scalar/indexed
//!     argument.
//!   - Axis / function / type errors: `@` attribute axis, `fn:adjust-date-to-timezone`, built-in
//!     arity mismatches, `dfdl:valueLength` / `dfdl:contentLength` array targets or unsupported
//!     `lengthUnits`, numeric rounding on `xs:hexBinary`, complex-element `.` casts (`xs:*`),
//!     invalid `dfdl:occursCount` paths, and `if-then-else` `String` vs numeric branch mismatches.
//! - **Warnings (stored deduplicated on `SemanticSchema`)**:
//!   - Context-enumeration cap overflow (`elem_contexts` limit reached).
//!   - `deprecatedLastUpStepToResolveToArray` when a path or `fn:count` argument ends in `..`
//!     resolving to an array parent.
//!   - Multi-element unindexed step matching multiple distinct non-array elements.
//!
//! # Context Stack & Traversal Assumptions
//!
//! - When `ExprPlan::elem_contexts` is empty (e.g., root-level or unreferenced global terms),
//!   relative paths start from the schema root term with `context_stack = None`.
//! - Intermediate location steps in both `resolve_path_target_from` and
//!   `check_path_for_query_style_from` descend through `matches.first()`, assuming distinct
//!   candidate elements sharing a step name at intermediate positions share the queried child
//!   subtree or are already flagged by multi-match warnings/ambiguity errors.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) — Validation and Schema Definition Errors
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCount` Expression Constraints
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL Expression Language
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) — Expressions and Types
//! - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) — Relative and Absolute Path Expressions
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) — Query-Style Path Expressions
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) — XPath 2.0 Standard Functions
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) — DFDL Functions
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Location Paths, Steps, and Predicates

mod ast_checks;
mod target_resolution;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ir::properties::DfdlProp;
use crate::ir::schema::{CompiledSchema, CompiledTerm, CompiledType, TermKind};
use dfdl_sir::common::{NodeId, TestKind};
use dfdl_sir::semantic::expr_plan::{unwrap_trace_ast, ExprOrigin};
use dfdl_types::error::{DFDLError, DFDLResult};

/// Outcome of symbolically resolving an `InfosetPath` against the `CompiledSchema` term graph.
///
/// Used by static function-argument and multiplicity checks to distinguish an unresolvable path,
/// an absolute path whose root element step does not match the schema root, and a path whose
/// final step matches one or more concrete `CompiledTerm` targets.
///
/// # Lifetime
///
/// - `'a`: Borrows `CompiledTerm` references directly from the owning `CompiledSchema`.
///
/// # Variants
///
/// - `Resolved`: Traversal reached the final step and found at least one matching `CompiledTerm`.
/// - `MissingRootStep`: An absolute path's first element step did not match `root_term()`.
/// - `Unresolved`: Path was empty, schema had no root term, or a step matched zero children.
pub(super) enum PathTargetResolution<'a> {
    /// The path resolved to one or more candidate target terms at its final step.
    Resolved {
        /// All `CompiledTerm` nodes matching the final step across traversed sequence/choice groups.
        ///
        /// Multiple entries occur when a wildcard step (`*`) or multiple choice/sequence branches
        /// contain distinct elements sharing the matched name.
        matches: Vec<&'a CompiledTerm>,
        /// `true` when the terminal step carries an index or boolean predicate expression.
        ///
        /// Predicated steps select at most a single element occurrence and are therefore treated
        /// as non-query-style references in DFDL.
        has_predicate: bool,
    },
    /// An absolute path began with a step whose local name did not match the schema root element.
    ///
    /// Carries the raw target text of the mismatched first step for diagnostic formatting.
    MissingRootStep(String),
    /// Path resolution could not reach a matching target (e.g., empty steps, missing root, or
    /// an intermediate step matching zero child elements).
    Unresolved,
}

/// Static path, namespace, and expression-signature validation methods for `CompiledSchema`.
impl CompiledSchema {
    /// Returns the precomputed enclosing element context stacks and overflow flag for `term_id`.
    ///
    /// Each inner `Vec<NodeId>` represents an ancestor element chain from the schema root down to
    /// the enclosing element of `term_id`. When `semantic` has no `ExprPlan` for `term_id`,
    /// returns an empty slice and `false`.
    ///
    /// # Edge Cases
    ///
    /// - Terms that are never instantiated from the root element (e.g., unused global types or
    ///   detached helper components) may have no `ExprPlan` entry; returning `(&[], false)` causes
    ///   callers to validate them once from root without spurious overflow warnings.
    ///
    /// # Arguments
    ///
    /// - `semantic`: Lowered semantic schema holding per-term `ExprPlan` metadata.
    /// - `term_id`: `NodeId` of the compiled term whose enclosing contexts are queried.
    ///
    /// # Returns
    ///
    /// A pair `(contexts, overflowed)` where `contexts` is the slice of ancestor `NodeId` stacks
    /// and `overflowed` indicates whether context enumeration hit its static cap.
    #[inline]
    pub(super) fn term_elem_contexts(
        semantic: &dfdl_sir::semantic::SemanticSchema,
        term_id: NodeId,
    ) -> (&[Vec<NodeId>], bool) {
        // Look up the term's expression plan; fall back to no contexts and no overflow if absent.
        semantic.expr_plan(term_id).map_or((&[][..], false), |ep| {
            (ep.elem_contexts.as_slice(), ep.context_overflow)
        })
    }

    /// Validates all path expressions, namespace bindings, and function signatures in the compiled
    /// schema, recording deduplicated Schema Definition Warnings onto `semantic`.
    ///
    /// # Execution Phases
    ///
    /// ```text
    /// 1. collect_ambiguous_count_targets(semantic)
    ///      └─ builds BTreeMap<(path, last_step), (seen_req_scalar, seen_optional, seen_array)>
    /// 2. Per-term namespace prefix validation (when `in_scope_namespaces` is non-empty)
    ///      ├─ value/length/occurs/discriminator/byteOrder/choiceDispatchKey (ExprOrigin-scoped)
    ///      ├─ 12 dynamic formatting/delimiter properties (DynamicProperty-scoped)
    ///      └─ escapeScheme, asserts, setVariable, newVariableInstance (term-scoped)
    /// 3. Per-context AST & path validation via `validate_term_exprs`
    ///      ├─ overflowed == true ─▶ push context-limit Schema Definition Warning
    ///      ├─ elem_contexts.is_empty() ─▶ validate once with `ctx_stack = None`
    ///      └─ otherwise ─▶ validate independently for every `ctx_stack` in `elem_contexts`
    /// ```
    ///
    /// # Warning Deduplication
    ///
    /// Warnings (such as context-overflow notices, deprecated trailing `..` array steps in
    /// `fn:count`/paths, and unindexed multi-match steps) are buffered locally in `path_warnings`
    /// and appended to `semantic` after the validation closure completes, skipping duplicates
    /// already present in `semantic.warnings()`.
    ///
    /// # Arguments
    ///
    /// - `semantic`: Mutable lowered `SemanticSchema` supplying origin namespace scopes, fallback
    ///   expression ASTs, element contexts, and receiving any deduplicated warnings.
    ///
    /// # Returns
    ///
    /// `Ok(())` if all expressions and paths pass static validation.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLErrorKind::SchemaDefinition` error on undeclared namespace prefixes,
    /// disallowed query-style paths, unsupported axes, invalid `dfdl:occursCount` paths, past-root
    /// relative navigation, invalid function arities/types, or complex-element self-casts.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// Test-helper wrapper exposing `validate_query_style_paths` to cross-crate integration tests.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn validate_query_style_paths_for_test(
        &self,
        semantic: &mut dfdl_sir::semantic::SemanticSchema,
    ) -> DFDLResult<()> {
        self.validate_query_style_paths(semantic)
    }

    pub(crate) fn validate_query_style_paths(
        &self,
        semantic: &mut dfdl_sir::semantic::SemanticSchema,
    ) -> DFDLResult<()> {
        // Stage 1: Aggregate `fn:count` target multiplicities across all terms and contexts.
        let ambig_counts = self.collect_ambiguous_count_targets(semantic);
        // Buffer warnings locally so they can still be flushed onto `semantic` even if an error
        // short-circuits inside the validation closure below (preserving partial diagnostics for
        // callers that inspect `semantic.warnings()` after a validation failure).
        let mut path_warnings: Vec<String> = Vec::new();
        // Run all namespace and AST path checks inside an IIFE so `?` short-circuits only the
        // validation pass while guaranteeing `path_warnings` is always flushed afterward.
        let validation_res: DFDLResult<()> = (|| {
            for term in self.terms() {
                // Stage 2: Validate QName namespace prefixes inside raw expression strings whenever
                // the term has in-scope namespace bindings. Terms with empty `in_scope_namespaces`
                // (e.g., synthetic wrapper groups without XML namespace context) skip prefix checks
                // here and proceed directly to Stage 3 path validation.
                if !term.properties.in_scope_namespaces.is_empty() {
                    let ns = &term.properties.in_scope_namespaces;
                    // Enrich namespace validation errors with the owning element's local name if the
                    // underlying diagnostic does not already mention it. Calling `.with_element_context()`
                    // marks the error so downstream formatters do not redundantly append another
                    // element context wrapper.
                    let with_elem_ctx = |err: DFDLError| -> DFDLError {
                        let msg = alloc::format!("{}", err);
                        // Avoid duplicating the element name if `validate_expression_namespaces`
                        // already embedded it in the error message.
                        if msg.contains(&term.name.local_name) {
                            err
                        } else {
                            err.wrap_message(alloc::format!(
                                "{} on element '{}'",
                                msg,
                                term.name.local_name
                            ))
                            .with_element_context()
                        }
                    };
                    // Check value-calculation, length, occursCount, discriminator, byteOrder, and
                    // choiceDispatchKey expressions using each property's exact origin namespace env.
                    // Origin-specific lookup is essential because properties inherited from a named
                    // `dfdl:defineFormat` or referenced `xs:simpleType` use the defining declaration's
                    // XML namespace bindings rather than the referencing element's bindings.
                    //
                    // Check `dfdl:inputValueCalc` expression namespace bindings.
                    if let Some(expr_str) = term.properties.input_value_calc_str() {
                        // Origin may be the element itself or a referencing format.
                        let origin_ns =
                            semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                        dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(with_elem_ctx)?;
                    }
                    // Check `dfdl:outputValueCalc` expression namespace bindings.
                    if let Some(expr_str) = term.properties.output_value_calc_str() {
                        // Origin-scoped namespaces ensure prefixes in inherited outputValueCalc resolve properly.
                        let origin_ns =
                            semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                        dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(with_elem_ctx)?;
                    }
                    // Check `dfdl:length` expression namespace bindings (when `lengthKind="explicit"`).
                    if let Some(expr_str) = term.properties.length_expr_str() {
                        // Origin-scoped namespaces handle `dfdl:length` declared on a named simpleType.
                        let origin_ns =
                            semantic.term_origin_namespaces(term.id, ExprOrigin::Length);
                        dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(with_elem_ctx)?;
                    }
                    // Check `dfdl:occursCount` expression namespace bindings (when `occursCountKind="expression"`).
                    if let Some(expr_str) = term.properties.occurs_count_expr_str() {
                        // Array element `occursCount` expression namespace scope.
                        let origin_ns =
                            semantic.term_origin_namespaces(term.id, ExprOrigin::OccursCount);
                        dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(with_elem_ctx)?;
                    }
                    // Discriminator expressions are only checked when `testKind` is `Expression`
                    // (pattern discriminators hold regex text rather than XPath).
                    if term.properties.discriminator_test_kind == TestKind::Expression {
                        if let Some(ref expr_str) = term.properties.discriminator {
                            // Discriminators may originate on a type or group reference.
                            let origin_ns =
                                semantic.term_origin_namespaces(term.id, ExprOrigin::Discriminator);
                            dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                                .map_err(&with_elem_ctx)?;
                        }
                    }
                    // Dynamic `byteOrder` uses `DynamicPropertyKey::ByteOrder`.
                    if let Some(expr_str) = term.properties.byte_order_expr_str() {
                        // Lookup origin scope for dynamic `byteOrder="{...}"` (often on default format).
                        let origin_ns = semantic.term_origin_namespaces(
                            term.id,
                            ExprOrigin::DynamicProperty(
                                dfdl_sir::semantic::DynamicPropertyKey::ByteOrder,
                            ),
                        );
                        dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(&with_elem_ctx)?;
                    }
                    // `choiceDispatchKey` is evaluated on choice groups to select the active branch.
                    if let Some(ref expr_str) = term.properties.choice_dispatch_key {
                        // Lookup origin scope for `dfdl:choiceDispatchKey` on `<xs:choice>`.
                        let origin_ns =
                            semantic.term_origin_namespaces(term.id, ExprOrigin::ChoiceDispatchKey);
                        dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(&with_elem_ctx)?;
                    }
                    // Check all 12 dynamic formatting/delimiter properties that may contain `{expr}`
                    // bodies, resolving each property's origin namespace environment individually.
                    for (prop_key, prop_expr) in [
                        // Character encoding used for text representations and delimiters.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::Encoding,
                            term.properties.encoding_prop.raw_expr(),
                        ),
                        // Line ending sequence emitted during unparsing of `%NL;` entities.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::OutputNewLine,
                            term.properties
                                .output_new_line_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Leading delimiter expression before the term's content.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::Initiator,
                            term.properties
                                .initiator_prop
                                .as_ref()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Trailing delimiter expression after the term's content.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::Terminator,
                            term.properties
                                .terminator_prop
                                .as_ref()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Infix/prefix/postfix delimiter expression between sequence children.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::Separator,
                            term.properties
                                .separator_prop
                                .as_ref()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Decimal point character expression for standard text numbers.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::TextStandardDecimalSeparator,
                            term.properties
                                .text_standard_decimal_separator_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Thousands/grouping separator expression for standard text numbers.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::TextStandardGroupingSeparator,
                            term.properties
                                .text_standard_grouping_separator_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Exponent indicator string expression (e.g., `"E"` / `"e"`) for floats/decimals.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::TextStandardExponentRep,
                            term.properties
                                .text_standard_exponent_rep_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Text representation string expression for boolean `true`.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::TextBooleanTrueRep,
                            term.properties
                                .text_boolean_true_rep_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Text representation string expression for boolean `false`.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::TextBooleanFalseRep,
                            term.properties
                                .text_boolean_false_rep_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Locale/language tag expression for text calendar formatting/parsing.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::CalendarLanguage,
                            term.properties
                                .calendar_language_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                        // Binary floating-point encoding (`ieee` vs `ibm390Hex`) expression.
                        (
                            dfdl_sir::semantic::DynamicPropertyKey::BinaryFloatRep,
                            term.properties
                                .binary_float_rep_prop()
                                .and_then(DfdlProp::raw_expr),
                        ),
                    ] {
                        // Only invoke namespace validation when the property was authored as an
                        // expression (`raw_expr()` returns `Some`). Literal property values cannot
                        // reference XPath QName prefixes or functions.
                        if let Some(expr_str) = prop_expr {
                            // Look up the defining declaration's namespace bindings for this dynamic
                            // property (e.g., an inherited `dfdl:defineFormat` namespace scope).
                            let origin_ns = semantic.term_origin_namespaces(
                                term.id,
                                ExprOrigin::DynamicProperty(prop_key),
                            );
                            dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                                .map_err(&with_elem_ctx)?;
                        }
                    }
                    // Check escape-scheme dynamic character expressions if an escape scheme is active.
                    if let Some(ref scheme) = term.properties.escape_scheme {
                        // Both `dfdl:escapeCharacter` and `dfdl:escapeEscapeCharacter` support DFDL
                        // expressions in addition to single-character literals and DFDL entities.
                        for raw_esc in [
                            // Primary escape character (e.g. `\` or `{ ../esc }`).
                            scheme.escape_character.as_deref(),
                            // Secondary escape-escape character used to escape `escapeCharacter`.
                            scheme.escape_escape_character.as_deref(),
                        ]
                        .into_iter()
                        .flatten()
                        {
                            // Only validate namespace bindings when the escape property uses `{...}`
                            // expression syntax rather than a literal character/entity.
                            if let Some(body) =
                                dfdl_core::expr::PropertySyntax::parse_expression_body(raw_esc)
                                    .map_err(&with_elem_ctx)?
                            {
                                // Validate prefixes in the unwrapped expression body against `ns`.
                                dfdl_core::expr::validate_expression_namespaces(body, ns)
                                    .map_err(&with_elem_ctx)?;
                            }
                        }
                    }
                    // Validate expression-based assertions (`testKind="expression"`). Pattern assertions
                    // carry regex text and do not evaluate XPath expressions.
                    // Assertions and variable statements are authored directly on the component, so
                    // `term.properties.in_scope_namespaces` (`ns`) is their exact namespace scope.
                    for assert in &term.properties.asserts {
                        if assert.test_kind == TestKind::Expression {
                            // Validate QName prefixes inside the assert's test expression.
                            dfdl_core::expr::validate_expression_namespaces(&assert.test_expr, ns)
                                .map_err(&with_elem_ctx)?;
                        }
                    }
                    // Validate `dfdl:setVariable` value expressions against the term's namespace scope.
                    for (_, _, expr_str) in &term.properties.set_variables_compiled {
                        // Note: variable QName prefix itself was already resolved during lowering;
                        // this validates prefixes inside the RHS expression body.
                        dfdl_core::expr::validate_expression_namespaces(expr_str, ns)
                            .map_err(with_elem_ctx)?;
                    }
                    // Validate optional `dfdl:newVariableInstance` defaultValue expressions.
                    for (_, _, opt_expr) in &term.properties.new_variable_instances_compiled {
                        if let Some(ref expr_str) = opt_expr {
                            // Validate prefixes inside the `defaultValue` expression if present.
                            dfdl_core::expr::validate_expression_namespaces(expr_str, ns)
                                .map_err(with_elem_ctx)?;
                        }
                    }
                }
                // Stage 3: Retrieve all enclosing element context stacks for this term.
                let (elem_contexts, overflowed) = Self::term_elem_contexts(semantic, term.id);
                if overflowed {
                    // Emit a warning if context enumeration exceeded the static cap so users know
                    // some reuse sites could not be checked statically.
                    path_warnings.push(alloc::format!(
                    "Schema Definition Warning: Enclosing element context limit reached on '{}'; static path validation could not inspect all paths",
                    term.name.local_name
                ));
                }
                if elem_contexts.is_empty() {
                    // Unreferenced or root-level terms are validated once without an ancestor stack.
                    self.validate_term_exprs(
                        semantic,
                        term,
                        None,
                        &ambig_counts,
                        &mut path_warnings,
                    )?;
                } else {
                    // Validate every concrete reuse site independently because relative paths like
                    // `../sibling` can resolve to different element multiplicities per parent type.
                    for ctx_stack in elem_contexts {
                        // Convert empty context vectors into `None` so root-level path checks treat
                        // them identically to unstacked root evaluation.
                        let stack_opt = if ctx_stack.is_empty() {
                            None
                        } else {
                            Some(ctx_stack.as_slice())
                        };
                        self.validate_term_exprs(
                            semantic,
                            term,
                            stack_opt,
                            &ambig_counts,
                            &mut path_warnings,
                        )?;
                    }
                }
            }
            Ok(())
        })();
        // Flush collected warnings into `SemanticSchema` with deduplication regardless of whether
        // `validation_res` returned `Ok` or `Err`.
        for w in path_warnings {
            // Preserve first-seen warning ordering while avoiding duplicate messages across terms.
            if !semantic.warnings().contains(&w) {
                semantic.push_warning(w);
            }
        }
        validation_res
    }

    /// Validates all expression ASTs attached to `term` under a single enclosing element context.
    ///
    /// Inspects `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, `dfdl:length`, `dfdl:occursCount`,
    /// `dfdl:terminator`, `dfdl:initiator`, `dfdl:separator`, `dfdl:discriminator`, `dfdl:assert`,
    /// `dfdl:setVariable`, `dfdl:newVariableInstance`, `dfdl:choiceDispatchKey`, and representation-
    /// gated dynamic formatting properties (`byteOrder`, `binaryFloatRep`, text number separators,
    /// text boolean reps, `calendarLanguage`, `encoding`, and `outputNewLine`).
    ///
    /// # Error Enrichment & Past-Root Diagnostics
    ///
    /// - `elem_qname` resolves a display prefix from `term.properties.in_scope_namespaces` when
    ///   `term.name.prefix` is `None` (ignoring empty default-namespace prefix entries).
    /// - `wrap_past_root` catches `DFDLErrorCode::PastRootNavigation` errors returned by nested
    ///   `check_ast_query_paths` calls, strips surrounding `{ ... }` braces from the raw expression
    ///   text, and formats a Schema Definition Error naming both the relative path and `elem_qname`
    ///   while preserving `DFDLErrorCode::PastRootNavigation`.
    ///
    /// # Dynamic Property Applicability Matrix
    ///
    /// Because DFDL format properties inherit down to elements that may never evaluate them
    /// (for example, `dfdl:byteOrder="{ ../endian }"` on a root format applied to a text-only
    /// string element), dynamic property expressions are only validated when applicable:
    ///
    /// ```text
    /// byteOrder                  ──▶ binary simple element != xs:string, xs:hexBinary
    /// binaryFloatRep             ──▶ binary simple element in {xs:float, xs:double}
    /// textStandard* (3 props)    ──▶ text numeric element with textNumberRep="standard"
    /// textBooleanTrue/FalseRep   ──▶ text xs:boolean element
    /// calendarLanguage           ──▶ text xs:date | xs:time | xs:dateTime element
    /// encoding / outputNewLine   ──▶ xs:string, non-hexBinary text, lengthUnits="characters",
    ///                                any active delimiter, or any pattern assert/discriminator
    /// ```
    ///
    /// # Arguments
    ///
    /// - `semantic`: Lowered semantic schema used for origin-specific namespace lookup and AST
    ///   fallback when a `DfdlProp::Constant` wraps an uncompiled `{...}` expression string.
    /// - `term`: Compiled term whose expressions are being validated.
    /// - `ctx_stack`: Optional slice of ancestor `NodeId`s from schema root down to the enclosing
    ///   element context, or `None` when validating from schema root.
    /// - `count_mults`: Global cross-context `fn:count` multiplicity summary keyed by
    ///   `(path_string, last_step_raw)`.
    /// - `warnings`: Mutable sink collecting deduplicated Schema Definition Warning strings.
    ///
    /// # Returns
    ///
    /// `Ok(())` when every applicable expression on `term` is statically valid under `ctx_stack`.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLErrorKind::SchemaDefinition` error if any path navigates past root, uses
    /// query-style syntax, casts a complex element `.` via an `xs:*` constructor inside an assert,
    /// violates `dfdl:occursCount` path rules, or fails any AST signature check.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    fn validate_term_exprs(
        &self,
        semantic: &dfdl_sir::semantic::SemanticSchema,
        term: &CompiledTerm,
        ctx_stack: Option<&[NodeId]>,
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        // Format the term's display QName for diagnostics, resolving a prefix from
        // `in_scope_namespaces` when the QName carries a namespace URI without an explicit prefix.
        let elem_qname = term.name.prefix.as_ref().map_or_else(
            || {
                // Skip empty-prefix entries (`""`) because default-namespace bindings do not
                // produce a `prefix:local` display qualifier.
                if let Some(ref ns) = term.name.namespace {
                    // Find the first non-empty prefix bound to the element's target namespace URI.
                    if let Some((pfx, _)) = term
                        .properties
                        .in_scope_namespaces
                        .iter()
                        .find(|(p, uri)| !p.is_empty() && uri == ns.as_str())
                    {
                        return alloc::format!("{}:{}", pfx, term.name.local_name);
                    }
                }
                // Fall back to the bare local name when unprefixed or in no namespace.
                term.name.local_name.clone()
            },
            // Use the authored QName prefix directly when present on `term.name`.
            |pfx| alloc::format!("{}:{}", pfx, term.name.local_name),
        );
        // Re-wrap `PastRootNavigation` errors with the stripped expression text and element QName
        // so users get pinpoint diagnostics for relative `..` paths that escape the root element.
        let wrap_past_root = |raw_expr: &str, res: DFDLResult<()>| -> DFDLResult<()> {
            match res {
                // Validation succeeded with no past-root navigation.
                Ok(()) => Ok(()),
                Err(err) => {
                    // Only rewrite `PastRootNavigation` errors; other `SchemaDefinition` errors
                    // already carry specific step/function diagnostics.
                    if err.code == Some(dfdl_types::error::DFDLErrorCode::PastRootNavigation) {
                        // Strip outer `{ ... }` DFDL expression delimiters for cleaner reporting.
                        let inner = raw_expr.trim();
                        let inner = inner
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix('}'))
                            .unwrap_or(inner)
                            .trim();
                        // Preserve `DFDLErrorCode::PastRootNavigation` on the wrapped error.
                        Err(DFDLError::sde(dfdl_types::SdeKind::PastRootNavigation,
                            &alloc::format!(
                                "Schema Definition Error: Relative path '{}' navigates past root element on element '{}'",
                                inner,
                                elem_qname
                            ),
                        )
                        .with_code(dfdl_types::error::DFDLErrorCode::PastRootNavigation))
                    } else {
                        // Propagate all non-past-root errors verbatim.
                        Err(err)
                    }
                }
            }
        };
        let ns = &term.properties.in_scope_namespaces;
        // Validate `dfdl:inputValueCalc`, falling back to `SemanticSchema` AST storage when a
        // `{...}` expression was retained in `DfdlProp::Constant` (e.g., when deferred to lowering).
        if let Some(ref prop) = term.properties.input_value_calc_prop {
            // Raw expression text is used by `wrap_past_root` if an upward `..` escapes root.
            let raw = prop.raw_expr().unwrap_or("");
            let ast_opt = match prop {
                // Directly compiled expression AST on the property.
                DfdlProp::Expression(expr) => Some(&expr.ast),
                // Constant string starting with `{` indicates a deferred expression compiled into
                // `SemanticSchema` under `ExprOrigin::InputValueCalc`.
                DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                    semantic.term_expr_ast(term.id, ExprOrigin::InputValueCalc)
                }
                // Plain constant literals contain no path expressions.
                DfdlProp::Constant(_) => None,
            };
            if let Some(ast) = ast_opt {
                // Use the origin namespace scope of `inputValueCalc` for prefix resolution.
                let ivc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                // Check AST query-style paths and function signatures, enriching any
                // `PastRootNavigation` error with the expression text and owning element QName.
                wrap_past_root(
                    raw,
                    self.check_ast_query_paths(ast, ctx_stack, ivc_ns, count_mults, warnings),
                )?;
            }
        }
        // Validate `dfdl:outputValueCalc` using its origin-specific namespace bindings, with the
        // same `DfdlProp::Constant("{...")` fallback to `SemanticSchema`.
        if let Some(ref prop) = term.properties.output_value_calc_prop {
            // Raw expression text for `PastRootNavigation` diagnostics.
            let raw = prop.raw_expr().unwrap_or("");
            let ast_opt = match prop {
                // Directly compiled expression AST on the property.
                DfdlProp::Expression(expr) => Some(&expr.ast),
                // Deferred expression stored in `SemanticSchema` under `ExprOrigin::OutputValueCalc`.
                DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                    semantic.term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
                }
                // Plain literal outputValueCalc values need no path validation.
                DfdlProp::Constant(_) => None,
            };
            if let Some(ast) = ast_opt {
                // Use the origin namespace scope of `outputValueCalc` for prefix resolution.
                let ovc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                // Validate output calculation AST paths under `ctx_stack`.
                wrap_past_root(
                    raw,
                    self.check_ast_query_paths(ast, ctx_stack, ovc_ns, count_mults, warnings),
                )?;
            }
        }
        // Validate `dfdl:length` expression when `lengthKind="explicit"` uses a dynamic expression.
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.length_prop {
            // Extract raw expression string for `PastRootNavigation` wrapping.
            let raw = term
                .properties
                .length_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            // Resolve namespaces from the `length` property origin (which may differ from element
            // namespaces if inherited from a format definition).
            let len_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Length);
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, len_ns, count_mults, warnings),
            )?;
        }
        // Validate `dfdl:occursCount`: first enforce DFDL §16.1 upward/absolute path rules with
        // `allow_complex_parent = false` at the top level, then run general query-path checks.
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.occurs_count_prop {
            // Enforce DFDL §16.1 rule that `occursCount` paths cannot address self or descendants.
            Self::validate_occurs_count_ast(&expr.ast, &elem_qname, false)?;
            let raw = term
                .properties
                .occurs_count_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            // Resolve namespaces from the `occursCount` property origin.
            let oc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OccursCount);
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, oc_ns, count_mults, warnings),
            )?;
        }
        // Validate dynamic delimiter expressions: terminator, initiator, and separator.
        // Each delimiter property resolves its own `ExprOrigin::DynamicProperty` namespace scope.
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.terminator_prop {
            // Extract raw `terminator` expression string for error formatting.
            let raw = term
                .properties
                .terminator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            // Resolve namespaces from the `terminator` property origin.
            let term_ns = semantic.term_origin_namespaces(
                term.id,
                ExprOrigin::DynamicProperty(dfdl_sir::semantic::DynamicPropertyKey::Terminator),
            );
            // Validate terminator expression AST under `ctx_stack`.
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, term_ns, count_mults, warnings),
            )?;
        }
        // Validate dynamic `dfdl:initiator` expression if present.
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.initiator_prop {
            // Extract raw `initiator` expression string for error formatting.
            let raw = term
                .properties
                .initiator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            // Resolve namespaces from the `initiator` property origin.
            let init_ns = semantic.term_origin_namespaces(
                term.id,
                ExprOrigin::DynamicProperty(dfdl_sir::semantic::DynamicPropertyKey::Initiator),
            );
            // Validate initiator expression AST under `ctx_stack`.
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, init_ns, count_mults, warnings),
            )?;
        }
        // Validate dynamic `dfdl:separator` expression on sequence groups if present.
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.separator_prop {
            // Extract raw `separator` expression string for error formatting.
            let raw = term
                .properties
                .separator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            // Resolve namespaces from the `separator` property origin.
            let sep_ns = semantic.term_origin_namespaces(
                term.id,
                ExprOrigin::DynamicProperty(dfdl_sir::semantic::DynamicPropertyKey::Separator),
            );
            // Validate separator expression AST under `ctx_stack`.
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, sep_ns, count_mults, warnings),
            )?;
        }
        // Validate expression-based `dfdl:discriminator` statements (`testKind="expression"`),
        // preferring the precompiled AST on `term.properties` with `SemanticSchema` fallback.
        if term.properties.discriminator_test_kind == TestKind::Expression {
            if let Some(ref expr_str) = term.properties.discriminator {
                // Use inline `discriminator_ast` if compiled, else look up in `SemanticSchema`.
                if let Some(ast) = term
                    .properties
                    .discriminator_ast
                    .as_deref()
                    .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::Discriminator))
                {
                    // Resolve namespaces from `ExprOrigin::Discriminator`.
                    let disc_ns =
                        semantic.term_origin_namespaces(term.id, ExprOrigin::Discriminator);
                    wrap_past_root(
                        expr_str,
                        self.check_ast_query_paths(ast, ctx_stack, disc_ns, count_mults, warnings),
                    )?;
                }
            }
        }
        // Validate every expression-based `dfdl:assert` on this term.
        for (assert_idx, assert) in term.properties.asserts.iter().enumerate() {
            // Skip pattern-based assertions (`testKind="pattern"`), which hold regex patterns.
            if assert.test_kind != TestKind::Expression {
                continue;
            }
            // Prefer precompiled `test_ast` on the assert descriptor; fall back to `SemanticSchema`
            // indexed by `(term.id, ExprOrigin::Assert(assert_idx))`.
            let assert_ast = assert
                .test_ast
                .as_ref()
                .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::Assert(assert_idx)));
            // Complex elements have no simple value and therefore cannot be passed as `.` to an
            // XSD type constructor/cast function inside an assert expression.
            if let TermKind::Element(ref el) = term.kind {
                // Only complex-typed elements lack a scalar atomic value for `.`.
                if matches!(el.type_ir, CompiledType::Complex(_)) {
                    if let Some(ast) = assert_ast {
                        // Recursively scan `ast` for an `xs:*` function call whose first argument
                        // is the bare self step `.`, returning the target XSD type local name.
                        //
                        // Complex elements cannot be cast directly via `xs:string(.)`, `xs:int(.)`,
                        // etc., because DFDL forbids coercing complex elements with child structure
                        // into atomic XSD values.
                        fn find_complex_self_cast<'a>(
                            ast: &'a dfdl_core::expr::ExprAst,
                            in_scope_namespaces: &[(String, String)],
                        ) -> Option<&'a str> {
                            match ast {
                                dfdl_core::expr::ExprAst::FnCall { name, args } => {
                                    // Verify the call resolves to the XML Schema constructor namespace.
                                    let is_xsd = dfdl_core::expr::fn_signatures::resolve_fn_uri(
                                        name,
                                        in_scope_namespaces,
                                    )
                                    .map(dfdl_core::expr::FnNamespace::from_uri)
                                        == Some(dfdl_core::expr::FnNamespace::Xsd);
                                    // Strip any `dfdl:trace(...)` wrapper before checking whether
                                    // argument 0 is the bare relative self-path `.`.
                                    // Example: `dfdl:trace(., 'dbg')` inside `xs:int(...)` must
                                    // still be rejected on complex elements.
                                    if is_xsd
                                        && args.first().is_some_and(|a| {
                                            matches!(
                                                unwrap_trace_ast(a),
                                                dfdl_core::expr::ExprAst::Path(p)
                                                    // Must be relative, single-step, and `.` (`is_self`).
                                                    if !p.is_absolute()
                                                        && p.steps().len() == 1
                                                        && p.steps().first().is_some_and(|s| s.is_self())
                                            )
                                        })
                                    {
                                        // Return the target XSD constructor type name (e.g., `"int"`).
                                        return Some(name.local_name.as_str());
                                    }
                                    // Recurse into all call arguments (e.g. nested boolean expressions).
                                    for a in args {
                                        // Stop at the first offending cast expression found.
                                        if let Some(found) =
                                            find_complex_self_cast(a, in_scope_namespaces)
                                        {
                                            return Some(found);
                                        }
                                    }
                                    // No `xs:*` self-cast discovered in this call subtree.
                                    None
                                }
                                // Descend into unary, binary, and conditional sub-expressions.
                                dfdl_core::expr::ExprAst::Unary { expr, .. } => {
                                    // Inspect the inner operand of unary negation / logical `!`.
                                    find_complex_self_cast(expr, in_scope_namespaces)
                                }
                                dfdl_core::expr::ExprAst::Binary { left, right, .. } => {
                                    // Return the first illegal cast found on either operand.
                                    find_complex_self_cast(left, in_scope_namespaces).or_else(
                                        || find_complex_self_cast(right, in_scope_namespaces),
                                    )
                                }
                                dfdl_core::expr::ExprAst::IfThenElse {
                                    cond,
                                    then_expr,
                                    else_expr,
                                } => find_complex_self_cast(cond, in_scope_namespaces)
                                    // Check condition first, then `then` branch, then `else` branch.
                                    .or_else(|| {
                                        find_complex_self_cast(then_expr, in_scope_namespaces)
                                    })
                                    .or_else(|| {
                                        find_complex_self_cast(else_expr, in_scope_namespaces)
                                    }),
                                // Literals, variables, and non-cast paths cannot cast `.`.
                                _ => None,
                            }
                        }
                        if let Some(cast_ty) = find_complex_self_cast(ast, ns) {
                            // Strip surrounding `{ ... }` braces for readable error reporting.
                            let inner = assert.test_expr.trim();
                            let inner = inner
                                .strip_prefix('{')
                                .and_then(|s| s.strip_suffix('}'))
                                .unwrap_or(inner)
                                .trim();
                            let msg = alloc::format!(
                                "Schema Definition Error: Complex element '{}' in expression '{}' cannot be converted to xs:{}",
                                elem_qname, inner, cast_ty
                            );
                            return Err(DFDLError::sde(
                                dfdl_types::SdeKind::ExpressionSyntax,
                                &msg,
                            ));
                        }
                    }
                }
            }
            // Run query-style path and function checks on the assert expression AST.
            if let Some(ast) = assert_ast {
                wrap_past_root(
                    &assert.test_expr,
                    self.check_ast_query_paths(ast, ctx_stack, ns, count_mults, warnings),
                )?;
            }
        }
        // Validate `dfdl:setVariable` expressions on this term, checking AST paths and
        // catching any relative `..` navigation that escapes the schema root.
        // Each tuple carries `(var_qname, compiled_ast_opt, raw_expr_str)`.
        for (sv_idx, (_, ast_opt, expr_str)) in
            term.properties.set_variables_compiled.iter().enumerate()
        {
            // Prefer the inline compiled AST on `set_variables_compiled`; fall back to
            // `SemanticSchema` storage indexed by `(term.id, ExprOrigin::SetVariable(sv_idx))`.
            if let Some(ast) = ast_opt
                .as_ref()
                .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::SetVariable(sv_idx)))
            {
                wrap_past_root(
                    expr_str,
                    self.check_ast_query_paths(ast, ctx_stack, ns, count_mults, warnings),
                )?;
            }
        }
        // Validate `dfdl:newVariableInstance` defaultValue expressions on this term.
        // Only entries with a `defaultValue` expression produce an AST to inspect.
        // Each tuple carries `(var_qname, compiled_ast_opt, raw_default_expr_opt)`.
        for (nvi_idx, (_, ast_opt, expr_opt)) in term
            .properties
            .new_variable_instances_compiled
            .iter()
            .enumerate()
        {
            // Prefer the inline compiled AST; fall back to `SemanticSchema` storage indexed by
            // `(term.id, ExprOrigin::NewVariableInstance(nvi_idx))`.
            if let Some(ast) = ast_opt.as_ref().or_else(|| {
                semantic.term_expr_ast(term.id, ExprOrigin::NewVariableInstance(nvi_idx))
            }) {
                let raw = expr_opt.as_deref().unwrap_or("");
                wrap_past_root(
                    raw,
                    self.check_ast_query_paths(ast, ctx_stack, ns, count_mults, warnings),
                )?;
            }
        }
        // Validate `dfdl:choiceDispatchKey` only on Choice model groups (ignored elsewhere).
        // Non-choice terms never dispatch branches, so inherited properties are skipped.
        if matches!(term.kind, TermKind::Choice(_)) {
            // Prefer `choice_dispatch_key_ast` on `term.properties`; fall back to `SemanticSchema`.
            if let Some(ast) = term
                .properties
                .choice_dispatch_key_ast
                .as_deref()
                .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::ChoiceDispatchKey))
            {
                let raw = term.properties.choice_dispatch_key.as_deref().unwrap_or("");
                wrap_past_root(
                    raw,
                    self.check_ast_query_paths(ast, ctx_stack, ns, count_mults, warnings),
                )?;
            }
        }
        // Shared helper for representation-gated dynamic properties below: checks AST query paths
        // and wraps any `PastRootNavigation` error with the property's raw expression text.
        let mut check_dyn_prop =
            |prop_raw: &str, expr_ast: &dfdl_core::expr::ExprAst| -> DFDLResult<()> {
                wrap_past_root(
                    prop_raw,
                    self.check_ast_query_paths(expr_ast, ctx_stack, ns, count_mults, warnings),
                )
            };
        // `dfdl:byteOrder` applies to binary simple elements other than `xs:string` and
        // `xs:hexBinary`; inherited dynamic expressions on non-applicable terms are skipped so
        // unused default format expressions do not spuriously fail relative path resolution.
        let is_binary_byte_order_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                // Only binary representation inspects `byteOrder`.
                if term.properties.representation == crate::ir::Representation::Binary
                    && matches!(
                        el.type_ir,
                        CompiledType::Simple(st)
                            // Strings use UTF/encoding byte order (e.g. UTF-16BE) or byte streams,
                            // and hexBinary is an uninterpreted byte sequence.
                            if !matches!(
                                st,
                                dfdl_infoset::DfdlSimpleType::String
                                    | dfdl_infoset::DfdlSimpleType::HexBinary
                            )
                    )
        );
        if is_binary_byte_order_elem {
            // Validate dynamic `byteOrder` expression if present.
            if let crate::ir::DfdlProp::Expression(ref expr) = term.properties.byte_order_prop {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
        }
        // `dfdl:binaryFloatRep` applies only to binary `xs:float` and `xs:double` elements.
        let is_binary_float_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                // Only binary representation uses IEEE vs IBM-390 float encoding.
                if term.properties.representation == crate::ir::Representation::Binary
                    && matches!(
                        el.type_ir,
                        // Restricted strictly to single- and double-precision binary floats.
                        CompiledType::Simple(
                            dfdl_infoset::DfdlSimpleType::Float
                                | dfdl_infoset::DfdlSimpleType::Double
                        )
                    )
        );
        if is_binary_float_elem {
            // Validate dynamic `binaryFloatRep` expression if present.
            if let Some(crate::ir::DfdlProp::Expression(ref expr)) =
                term.properties.binary_float_rep_prop()
            {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
        }
        // `dfdl:textStandardDecimalSeparator`, `GroupingSeparator`, and `ExponentRep` apply only
        // to text numeric elements with `textNumberRep="standard"`. Zoned/packed numbers do not
        // evaluate these expressions.
        let is_text_standard_num_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                // Guard 1: element must use text representation.
                if term.properties.representation == crate::ir::Representation::Text
                    // Guard 2: numeric formatting must be `standard` (not `zoned` or `packed`).
                    && term.properties.text_number_rep == crate::ir::TextNumberRep::Standard
                    && matches!(
                        el.type_ir,
                        // All 13 signed, unsigned, decimal, and floating-point XSD numeric types:
                        CompiledType::Simple(
                            // Signed fixed-width and arbitrary-precision integers.
                            dfdl_infoset::DfdlSimpleType::Int
                                | dfdl_infoset::DfdlSimpleType::Long
                                | dfdl_infoset::DfdlSimpleType::Short
                                | dfdl_infoset::DfdlSimpleType::Byte
                                | dfdl_infoset::DfdlSimpleType::Integer
                                // Unsigned fixed-width and arbitrary-precision integers.
                                | dfdl_infoset::DfdlSimpleType::UnsignedInt
                                | dfdl_infoset::DfdlSimpleType::UnsignedLong
                                | dfdl_infoset::DfdlSimpleType::UnsignedShort
                                | dfdl_infoset::DfdlSimpleType::UnsignedByte
                                | dfdl_infoset::DfdlSimpleType::NonNegativeInteger
                                // Decimal and IEEE floating-point types.
                                | dfdl_infoset::DfdlSimpleType::Decimal
                                | dfdl_infoset::DfdlSimpleType::Float
                                | dfdl_infoset::DfdlSimpleType::Double
                        )
                    )
        );
        if is_text_standard_num_elem {
            // Check each present dynamic separator/exponent property in turn.
            for prop in [
                // Decimal separator expression (e.g. `.` vs `,`).
                term.properties.text_standard_decimal_separator_prop(),
                // Grouping/thousands separator expression.
                term.properties.text_standard_grouping_separator_prop(),
                // Exponent indicator expression (e.g. `E`).
                term.properties.text_standard_exponent_rep_prop(),
            ]
            .into_iter()
            .flatten()
            {
                if let crate::ir::DfdlProp::Expression(ref expr) = prop {
                    check_dyn_prop(&expr.raw, &expr.ast)?;
                }
            }
        }
        // `dfdl:textBooleanTrueRep` and `FalseRep` apply only to text `xs:boolean` elements.
        let is_text_boolean_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                if term.properties.representation == crate::ir::Representation::Text
                    && matches!(
                        el.type_ir,
                        CompiledType::Simple(dfdl_infoset::DfdlSimpleType::Boolean)
                    )
        );
        if is_text_boolean_elem {
            // Validate dynamic boolean representation expressions when configured.
            for prop in [
                // Textual token(s) representing boolean `true`.
                term.properties.text_boolean_true_rep_prop(),
                // Textual token(s) representing boolean `false`.
                term.properties.text_boolean_false_rep_prop(),
            ]
            .into_iter()
            .flatten()
            {
                if let crate::ir::DfdlProp::Expression(ref expr) = prop {
                    check_dyn_prop(&expr.raw, &expr.ast)?;
                }
            }
        }
        // `dfdl:calendarLanguage` applies only to text calendar (`Date`, `Time`, `DateTime`) elements.
        let is_text_calendar_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                // Only text-encoded calendar types consult `calendarLanguage` for month/day names.
                if term.properties.representation == crate::ir::Representation::Text
                    && matches!(
                        el.type_ir,
                        // Restricted to `xs:date`, `xs:time`, and `xs:dateTime`.
                        CompiledType::Simple(
                            dfdl_infoset::DfdlSimpleType::Date
                                | dfdl_infoset::DfdlSimpleType::Time
                                | dfdl_infoset::DfdlSimpleType::DateTime
                        )
                    )
        );
        if is_text_calendar_elem {
            // Validate dynamic `calendarLanguage` expression if present.
            if let Some(crate::ir::DfdlProp::Expression(ref expr)) =
                term.properties.calendar_language_prop()
            {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
        }
        // Determine whether `encoding` or `outputNewLine` actually participates in parsing or
        // unparsing this term (textual data, character length units, delimiters, or regex patterns).
        // A delimiter property is considered active if it is a dynamic expression or a non-empty
        // constant string.
        let has_delim = |p: Option<&crate::ir::DfdlProp<alloc::string::String>>| {
            p.is_some_and(|d| d.is_expression() || d.as_constant().is_some_and(|s| !s.is_empty()))
        };
        // Pattern discriminators and pattern assertions also require text decoding using `encoding`.
        let has_pattern_stmt = (term.properties.discriminator.is_some()
            && term.properties.discriminator_test_kind == TestKind::Pattern)
            || term
                .properties
                .asserts
                .iter()
                .any(|a| a.test_kind == TestKind::Pattern);
        // Combine element-content, length-unit, delimiter, and pattern criteria to decide whether
        // `encoding` and `outputNewLine` dynamic expressions are reachable for this term:
        // - `xs:string` always uses encoding (even when `representation="binary"`),
        // - non-`xs:hexBinary` simple types with `representation="text"` use encoding,
        // - `lengthUnits="characters"` requires encoding to measure character boundaries,
        // - any active initiator/terminator/separator or regex pattern requires encoding.
        let uses_text_or_delim = matches!(
            &term.kind,
            TermKind::Element(el)
                if matches!(
                    el.type_ir,
                    CompiledType::Simple(st)
                        if st == dfdl_infoset::DfdlSimpleType::String
                            || (st != dfdl_infoset::DfdlSimpleType::HexBinary
                                && term.properties.representation
                                    == crate::ir::Representation::Text)
                ) || term.properties.length_units == crate::ir::LengthUnits::Characters
        ) || has_delim(term.properties.initiator_prop.as_ref())
            || has_delim(term.properties.terminator_prop.as_ref())
            || has_delim(term.properties.separator_prop.as_ref())
            || has_pattern_stmt;
        if uses_text_or_delim {
            // Check dynamic `dfdl:encoding` expression if present (non-constant `{...}` encoding
            // resolved at parse/unparse time, e.g. from a header charset field).
            if let crate::ir::DfdlProp::Expression(ref expr) = term.properties.encoding_prop {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
            // Check dynamic `dfdl:outputNewLine` expression if present (used when unparsing `%NL;`
            // DFDL entities in delimiters or text content).
            if let Some(crate::ir::DfdlProp::Expression(ref expr)) =
                term.properties.output_new_line_prop()
            {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
        }
        Ok(())
    }
}
