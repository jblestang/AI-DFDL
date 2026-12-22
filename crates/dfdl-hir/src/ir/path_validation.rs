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

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::schema::common::{NodeId, TestKind};
use super::properties::DfdlProp;
use super::schema::{CompiledSchema, CompiledTerm, CompiledType, TermKind};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_infoset::value::DfdlValue;
use dfdl_core::schema::semantic::expr_plan::{unwrap_trace_ast, ExprOrigin};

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
enum PathTargetResolution<'a> {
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
    fn term_elem_contexts(
        semantic: &dfdl_core::schema::semantic::SemanticSchema,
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
        semantic: &mut dfdl_core::schema::semantic::SemanticSchema,
    ) -> DFDLResult<()> {
        self.validate_query_style_paths(semantic)
    }

    pub(crate) fn validate_query_style_paths(
        &self,
        semantic: &mut dfdl_core::schema::semantic::SemanticSchema,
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
                            msg, term.name.local_name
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
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                    dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                // Check `dfdl:outputValueCalc` expression namespace bindings.
                if let Some(expr_str) = term.properties.output_value_calc_str() {
                    // Origin-scoped namespaces ensure prefixes in inherited outputValueCalc resolve properly.
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                    dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                // Check `dfdl:length` expression namespace bindings (when `lengthKind="explicit"`).
                if let Some(expr_str) = term.properties.length_expr_str() {
                    // Origin-scoped namespaces handle `dfdl:length` declared on a named simpleType.
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Length);
                    dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                // Check `dfdl:occursCount` expression namespace bindings (when `occursCountKind="expression"`).
                if let Some(expr_str) = term.properties.occurs_count_expr_str() {
                    // Array element `occursCount` expression namespace scope.
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OccursCount);
                    dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                // Discriminator expressions are only checked when `testKind` is `Expression`
                // (pattern discriminators hold regex text rather than XPath).
                if term.properties.discriminator_test_kind == TestKind::Expression {
                    if let Some(ref expr_str) = term.properties.discriminator {
                        // Discriminators may originate on a type or group reference.
                        let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Discriminator);
                        dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(&with_elem_ctx)?;
                    }
                }
                // Dynamic `byteOrder` uses `"byteOrder"` as its `DynamicProperty` key in `ExprPlan`.
                if let Some(expr_str) = term.properties.byte_order_expr_str() {
                    // Lookup origin scope for dynamic `byteOrder="{...}"` (often on default format).
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("byteOrder"));
                    dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                        .map_err(&with_elem_ctx)?;
                }
                // `choiceDispatchKey` is evaluated on choice groups to select the active branch.
                if let Some(ref expr_str) = term.properties.choice_dispatch_key {
                    // Lookup origin scope for `dfdl:choiceDispatchKey` on `<xs:choice>`.
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::ChoiceDispatchKey);
                    dfdl_core::expr::validate_expression_namespaces(expr_str, origin_ns)
                        .map_err(&with_elem_ctx)?;
                }
                // Check all 12 dynamic formatting/delimiter properties that may contain `{expr}`
                // bodies, resolving each property's origin namespace environment individually.
                for (prop_name, prop_expr) in [
                    // Character encoding used for text representations and delimiters.
                    ("encoding", term.properties.encoding_prop.raw_expr()),
                    // Line ending sequence emitted during unparsing of `%NL;` entities.
                    ("outputNewLine", term.properties.output_new_line_prop().and_then(DfdlProp::raw_expr)),
                    // Leading delimiter expression before the term's content.
                    ("initiator", term.properties.initiator_prop.as_ref().and_then(DfdlProp::raw_expr)),
                    // Trailing delimiter expression after the term's content.
                    ("terminator", term.properties.terminator_prop.as_ref().and_then(DfdlProp::raw_expr)),
                    // Infix/prefix/postfix delimiter expression between sequence children.
                    ("separator", term.properties.separator_prop.as_ref().and_then(DfdlProp::raw_expr)),
                    // Decimal point character expression for standard text numbers.
                    (
                        "textStandardDecimalSeparator",
                        term.properties
                            .text_standard_decimal_separator_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    // Thousands/grouping separator expression for standard text numbers.
                    (
                        "textStandardGroupingSeparator",
                        term.properties
                            .text_standard_grouping_separator_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    // Exponent indicator string expression (e.g., `"E"` / `"e"`) for floats/decimals.
                    (
                        "textStandardExponentRep",
                        term.properties
                            .text_standard_exponent_rep_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    // Text representation string expression for boolean `true`.
                    (
                        "textBooleanTrueRep",
                        term.properties
                            .text_boolean_true_rep_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    // Text representation string expression for boolean `false`.
                    (
                        "textBooleanFalseRep",
                        term.properties
                            .text_boolean_false_rep_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    // Locale/language tag expression for text calendar formatting/parsing.
                    (
                        "calendarLanguage",
                        term.properties
                            .calendar_language_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    // Binary floating-point encoding (`ieee` vs `ibm390Hex`) expression.
                    (
                        "binaryFloatRep",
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
                        let origin_ns = semantic
                            .term_origin_namespaces(term.id, ExprOrigin::DynamicProperty(prop_name));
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
                    dfdl_core::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                // Validate optional `dfdl:newVariableInstance` defaultValue expressions.
                for (_, _, opt_expr) in &term.properties.new_variable_instances_compiled {
                    if let Some(ref expr_str) = opt_expr {
                        // Validate prefixes inside the `defaultValue` expression if present.
                        dfdl_core::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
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
                self.validate_term_exprs(semantic, term, None, &ambig_counts, &mut path_warnings)?;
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
                    self.validate_term_exprs(semantic, term, stack_opt, &ambig_counts, &mut path_warnings)?;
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
                semantic.warnings.push(w);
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
        semantic: &dfdl_core::schema::semantic::SemanticSchema,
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
                        Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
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
            let term_ns =
                semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("terminator"));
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
            let init_ns =
                semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("initiator"));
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
            let sep_ns =
                semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("separator"));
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
                    let disc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Discriminator);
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
                                    find_complex_self_cast(left, in_scope_namespaces).or_else(|| {
                                        find_complex_self_cast(right, in_scope_namespaces)
                                    })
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
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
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
            if let Some(ast) = ast_opt
                .as_ref()
                .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::NewVariableInstance(nvi_idx)))
            {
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
        let mut check_dyn_prop = |prop_raw: &str, expr_ast: &dfdl_core::expr::ExprAst| -> DFDLResult<()> {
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
            if let crate::ir::DfdlProp::Expression(ref expr) = term.properties.byte_order_prop
            {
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
            || term.properties.asserts.iter().any(|a| a.test_kind == TestKind::Pattern);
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
            if let crate::ir::DfdlProp::Expression(ref expr) = term.properties.encoding_prop
            {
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

    /// Validates that every path inside a `dfdl:occursCount` expression AST is either
    /// absolute or begins with an upward step (`..`) rather than descending locally or
    /// targeting a complex ancestor directly.
    ///
    /// Because an array element's `dfdl:occursCount` is evaluated *before* any occurrences of that
    /// array exist in the infoset, relative paths cannot descend into the element itself (`.` or
    /// child steps) and cannot evaluate to a complex parent (`..`) directly as an integer count
    /// unless `allow_complex_parent` is set (which happens for argument 0 of node-accepting
    /// functions such as `dfdl:valueLength`, `dfdl:contentLength`, `fn:exists`, `fn:empty`,
    /// `fn:count`, `fn:local-name`, and `fn:namespace-uri`).
    ///
    /// ```text
    /// dfdl:occursCount="{ ../count }"          ──▶ OK (starts with `..` and selects child)
    /// dfdl:occursCount="{ /root/count }"       ──▶ OK (absolute path)
    /// dfdl:occursCount="{ fn:count(../sib) }"  ──▶ OK (`fn:count` arg 0 allows `..` node arg)
    /// dfdl:occursCount="{ .. }"                ──▶ ERR (complex parent cannot cast to unsignedLong)
    /// dfdl:occursCount="{ ./count }"           ──▶ ERR (relative path does not start with `..`)
    /// ```
    ///
    /// # Examples
    ///
    /// ```text
    /// dfdl:occursCount="{ ../count }"          ──▶ OK (starts with `..` and selects child)
    /// dfdl:occursCount="{ /root/count }"       ──▶ OK (absolute path)
    /// dfdl:occursCount="{ fn:count(../sib) }"  ──▶ OK (`fn:count` arg 0 allows `..` node arg)
    /// dfdl:occursCount="{ .. }"                ──▶ ERR (complex parent cannot cast to unsignedLong)
    /// dfdl:occursCount="{ ./count }"           ──▶ ERR (relative path does not start with `..`)
    /// dfdl:occursCount="{ ../arr[..]/len }"    ──▶ ERR (bare `..` inside predicate disallowed)
    /// ```
    ///
    /// # Permitted Node Functions (`allow_complex_parent`)
    ///
    /// When a bare `..` appears as argument index `0` of one of the following seven node-inspecting
    /// functions, `allow_complex_parent` is set to `true` because the function extracts metadata or
    /// sequence statistics from the parent node rather than casting its text content to
    /// `xs:unsignedLong`:
    /// - `dfdl:valueLength`, `dfdl:contentLength`
    /// - `fn:exists`, `fn:empty`, `fn:count`
    /// - `fn:local-name`, `fn:namespace-uri`
    ///
    /// # Arguments
    ///
    /// - `ast`: Expression AST node within a `dfdl:occursCount` expression.
    /// - `elem_name`: Display QName of the array element for diagnostic messages.
    /// - `allow_complex_parent`: Whether a bare single-step `..` path is permitted at this AST
    ///   position (only `true` for the first argument of node-accepting functions).
    ///
    /// # Returns
    ///
    /// `Ok(())` when all embedded paths conform to DFDL `occursCount` scoping constraints.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if a relative path does not start with `..`, or
    /// if a bare `..` path is used where a numeric `xs:unsignedLong` value is expected.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
    fn validate_occurs_count_ast(
        ast: &dfdl_core::expr::ExprAst,
        elem_name: &str,
        allow_complex_parent: bool,
    ) -> DFDLResult<()> {
        match ast {
            // Literals and variable references cannot contain illegal relative element paths.
            dfdl_core::expr::ExprAst::Literal(_) | dfdl_core::expr::ExprAst::Variable(_) => Ok(()),
            dfdl_core::expr::ExprAst::Path(path) => {
                let steps = path.steps();
                // Relative paths in `dfdl:occursCount` are restricted because the array element
                // itself does not exist yet when `occursCount` is evaluated.
                if !path.is_absolute() {
                    // A bare `..` refers to the enclosing complex parent, which has no simple
                    // scalar value convertible to `xs:unsignedLong` unless wrapped in a node fn.
                    if !allow_complex_parent
                        && steps.len() == 1
                        && steps.first().is_some_and(|s| s.is_parent())
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: Complex element '{}' cannot be converted to xs:unsignedLong",
                            elem_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    // Any relative path in `dfdl:occursCount` must step up out of the current
                    // uninstantiated array element via `..` first (e.g. `../count` or `../../n`).
                    // Paths like `./n` or `n` attempt to inspect the uninstantiated array itself.
                    if !steps.first().is_some_and(|s| s.is_parent()) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Path expression in dfdl:occursCount on element '{}' must be absolute or begin with an upward step (..), but was '{}'",
                            elem_name,
                            path
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                // Recursively validate any predicate expressions embedded on path steps;
                // predicate contexts require scalar/boolean evaluation so `allow_complex_parent`
                // resets to `false`.
                for step in steps {
                    if let Some(pred_ast) = step.predicate_ast.as_deref() {
                        // Validate precompiled step predicate AST.
                        Self::validate_occurs_count_ast(pred_ast, elem_name, false)?;
                    } else if let Some(ref pred) = step.predicate_expr {
                        // Fall back to parsing raw predicate text if precompiled AST is absent;
                        // unparseable predicate syntax is diagnosed by expression parsing passes.
                        if let Ok(pred_ast) = dfdl_core::expr::parse_expr(pred) {
                            Self::validate_occurs_count_ast(&pred_ast, elem_name, false)?;
                        }
                    }
                }
                Ok(())
            }
            // Unary, binary, and conditional operators require scalar-convertible operands, so
            // `allow_complex_parent` is always `false` inside their sub-expressions.
            dfdl_core::expr::ExprAst::Unary { expr, .. } => {
                // Validate operand of unary negation / logical operator.
                Self::validate_occurs_count_ast(expr, elem_name, false)
            }
            dfdl_core::expr::ExprAst::Binary { left, right, .. } => {
                // Validate both left and right binary operands.
                Self::validate_occurs_count_ast(left, elem_name, false)?;
                Self::validate_occurs_count_ast(right, elem_name, false)
            }
            dfdl_core::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                // Validate condition and both branches of conditional `occursCount` expression.
                Self::validate_occurs_count_ast(cond, elem_name, false)?;
                Self::validate_occurs_count_ast(then_expr, elem_name, false)?;
                Self::validate_occurs_count_ast(else_expr, elem_name, false)
            }
            dfdl_core::expr::ExprAst::FnCall { name, args } => {
                // Only these built-in functions accept a complex parent node as argument 0
                // (length queries, sequence presence/count checks, and QName inspection);
                // subsequent arguments (e.g., `valueLength` units) reset `allow_complex_parent` to
                // `false`.
                let accepts_node_arg0 = matches!(
                    name.local_name.as_str(),
                    // Measure value or content length of a complex parent node.
                    "valueLength"
                        | "contentLength"
                        // Inspect existence, emptiness, or occurrence count of a node/sequence.
                        | "exists"
                        | "empty"
                        | "count"
                        // Inspect XML local name or namespace URI of the parent element.
                        | "local-name"
                        | "namespace-uri"
                );
                // Pass `allow_complex_parent = true` solely to argument index 0 of whitelisted
                // functions.
                for (i, arg) in args.iter().enumerate() {
                    Self::validate_occurs_count_ast(arg, elem_name, i == 0 && accepts_node_arg0)?;
                }
                Ok(())
            }
        }
    }

    /// Collects `(seen_req_scalar, seen_optional, seen_array)` per `(path_str, last_step_raw)` across all `fn:count` sites.
    ///
    /// # Why a Global Pre-Pass Is Necessary
    ///
    /// A single shared global element or complex type can be instantiated under multiple parent
    /// containers with different occurrence cardinalities for the same relative sibling name:
    ///
    /// ```text
    /// parentA / items (maxOccurs="unbounded") ─▶ fn:count(../items) sees array     (entry.2 = true)
    /// parentB / items (maxOccurs="1")         ─▶ fn:count(../items) sees scalar    (entry.0 = true)
    /// ```
    ///
    /// Validating each context in isolation would allow `parentA` and reject `parentB` only if
    /// `parentB` is visited, or fail to report the cross-context ambiguity explicitly. This
    /// pre-pass scans `inputValueCalc`, `outputValueCalc`, `occursCount`, `discriminator`, and
    /// `assert` expressions across all terms and all enclosing element context stacks so
    /// `validate_count_arg` can detect both cross-context ambiguity and globally optional targets.
    ///
    /// # Scanned Expression Origins
    ///
    /// Inspects the five expression contexts where `fn:count(...)` commonly targets sibling or
    /// relative infoset elements (`inputValueCalc`, `outputValueCalc`, `occursCount`,
    /// `discriminator`, and `assert`), resolving each expression against its origin-specific
    /// namespace environment under every concrete ancestor context stack.
    ///
    /// # Arguments
    ///
    /// - `semantic`: Lowered semantic schema supplying element context stacks, origin namespace
    ///   environments, and fallback ASTs.
    ///
    /// # Returns
    ///
    /// A deterministic `BTreeMap` mapping `(formatted_path, last_step_raw)` to
    /// `(seen_req_scalar, seen_optional, seen_array)` booleans.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    fn collect_ambiguous_count_targets(
        &self,
        semantic: &dfdl_core::schema::semantic::SemanticSchema,
    ) -> alloc::collections::BTreeMap<(String, String), (bool, bool, bool)> {
        let mut seen: alloc::collections::BTreeMap<(String, String), (bool, bool, bool)> =
            alloc::collections::BTreeMap::new();
        for term in self.terms() {
            let (elem_contexts, _) = Self::term_elem_contexts(semantic, term.id);
            let single_none = [None];
            let multi_ctxs: Vec<Option<&[NodeId]>>;
            // Iterate either `[None]` (root context) or every non-empty ancestor context stack so
            // shared global elements/types are evaluated under each concrete parent chain.
            let ctx_iter_slice: &[Option<&[NodeId]>] = if elem_contexts.is_empty() {
                // No enclosing context stacks recorded -> run once at root (`None`).
                &single_none
            } else {
                // Map empty inner vectors to `None` and non-empty slices to `Some(&[NodeId])`.
                multi_ctxs = elem_contexts
                    .iter()
                    .map(|c| (!c.is_empty()).then_some(c.as_slice()))
                    .collect();
                &multi_ctxs
            };
            for &ctx_stack in ctx_iter_slice {
                let ns = &term.properties.in_scope_namespaces;
                // Scan `dfdl:inputValueCalc` for `fn:count(...)` calls, checking both compiled
                // expressions and `{...}` constants backed by `SemanticSchema` ASTs.
                if let Some(ref prop) = term.properties.input_value_calc_prop {
                    let ivc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                    match prop {
                        // Use inline compiled AST directly.
                        DfdlProp::Expression(e) => {
                            self.collect_count_targets_in_ast(&e.ast, ctx_stack, ivc_ns, &mut seen)
                        }
                        // Look up deferred `{...}` expression AST in `SemanticSchema`.
                        DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                            if let Some(ast) =
                                semantic.term_expr_ast(term.id, ExprOrigin::InputValueCalc)
                            {
                                self.collect_count_targets_in_ast(ast, ctx_stack, ivc_ns, &mut seen);
                            }
                        }
                        // Plain literal values contain no expressions.
                        DfdlProp::Constant(_) => {}
                    }
                }
                // Scan `dfdl:outputValueCalc` for `fn:count(...)` calls.
                if let Some(ref prop) = term.properties.output_value_calc_prop {
                    let ovc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                    match prop {
                        // Use inline compiled AST directly.
                        DfdlProp::Expression(e) => {
                            self.collect_count_targets_in_ast(&e.ast, ctx_stack, ovc_ns, &mut seen)
                        }
                        // Look up deferred `{...}` expression AST in `SemanticSchema`.
                        DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                            if let Some(ast) =
                                semantic.term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
                            {
                                self.collect_count_targets_in_ast(ast, ctx_stack, ovc_ns, &mut seen);
                            }
                        }
                        // Plain literal values contain no expressions.
                        DfdlProp::Constant(_) => {}
                    }
                }
                // Scan `dfdl:occursCount` expressions for nested `fn:count(...)` targets.
                if let Some(DfdlProp::Expression(ref e)) = term.properties.occurs_count_prop {
                    // Use `ExprOrigin::OccursCount` namespace environment for QName resolution.
                    let oc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OccursCount);
                    self.collect_count_targets_in_ast(&e.ast, ctx_stack, oc_ns, &mut seen);
                }
                // Scan expression-based `dfdl:discriminator` ASTs.
                if term.properties.discriminator_test_kind == TestKind::Expression {
                    // Prefer inline `discriminator_ast` with `SemanticSchema` lookup fallback.
                    if let Some(ast) = term
                        .properties
                        .discriminator_ast
                        .as_deref()
                        .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::Discriminator))
                    {
                        let disc_ns =
                            semantic.term_origin_namespaces(term.id, ExprOrigin::Discriminator);
                        self.collect_count_targets_in_ast(ast, ctx_stack, disc_ns, &mut seen);
                    }
                }
                // Scan all expression-based `dfdl:assert` ASTs on this term.
                for (idx, assert) in term.properties.asserts.iter().enumerate() {
                    if assert.test_kind == TestKind::Expression {
                        // Prefer inline `test_ast` with `SemanticSchema` lookup fallback.
                        if let Some(ast) = assert
                            .test_ast
                            .as_ref()
                            .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::Assert(idx)))
                        {
                            self.collect_count_targets_in_ast(ast, ctx_stack, ns, &mut seen);
                        }
                    }
                }
            }
        }
        seen
    }

    /// Recursively walks `ast` to record argument multiplicities for every single-argument `fn:count`
    /// invocation found.
    ///
    /// # Invariants
    ///
    /// - Only function calls resolving to `FnNamespace::Fn` with local name `"count"` and
    ///   `args.len() == 1` are recorded (zero- or multi-arg malformed calls are caught later by
    ///   `static_builtin_fn_arity` in `check_ast_query_paths`).
    /// - Nested `fn:count` calls inside arguments, conditions, and binary/unary subtrees are
    ///   visited recursively.
    ///
    /// # Arguments
    ///
    /// - `ast`: Expression AST subtree to inspect.
    /// - `context_stack`: Current ancestor element `NodeId` stack (or `None` for root).
    /// - `in_scope_namespaces`: Active `(prefix, uri)` bindings for function namespace resolution.
    /// - `seen`: Accumulator mapping `(path_str, last_step_raw)` to `(req_scalar, optional, array)`.
    fn collect_count_targets_in_ast(
        &self,
        ast: &dfdl_core::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        seen: &mut alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
    ) {
        match ast {
            dfdl_core::expr::ExprAst::FnCall { name, args } => {
                // Only inspect standard XPath `fn:count` calls with exactly one argument.
                let is_xpath = dfdl_core::expr::fn_signatures::resolve_fn_uri(
                    name,
                    in_scope_namespaces,
                )
                .map(dfdl_core::expr::FnNamespace::from_uri)
                    == Some(dfdl_core::expr::FnNamespace::Fn);
                // Record target multiplicity for the single argument of `fn:count(...)`.
                if is_xpath && name.local_name == "count" && args.len() == 1 {
                    if let Some(arg) = args.first() {
                        // Inspect path or conditional-path argument under `context_stack`.
                        self.record_count_arg_multiplicity(
                            arg,
                            context_stack,
                            in_scope_namespaces,
                            seen,
                        );
                    }
                }
                // Continue walking nested call arguments for inner `fn:count` expressions.
                for a in args {
                    self.collect_count_targets_in_ast(a, context_stack, in_scope_namespaces, seen);
                }
            }
            // Descend into conditional, unary, and binary AST nodes; leaves (`Literal`, `Variable`,
            // `Path`) cannot contain nested `fn:count` calls outside predicates.
            dfdl_core::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                // Collect `fn:count` calls inside the condition and both branches.
                self.collect_count_targets_in_ast(cond, context_stack, in_scope_namespaces, seen);
                self.collect_count_targets_in_ast(then_expr, context_stack, in_scope_namespaces, seen);
                self.collect_count_targets_in_ast(else_expr, context_stack, in_scope_namespaces, seen);
            }
            dfdl_core::expr::ExprAst::Unary { expr, .. } => {
                // Collect `fn:count` calls inside unary operand.
                self.collect_count_targets_in_ast(expr, context_stack, in_scope_namespaces, seen);
            }
            dfdl_core::expr::ExprAst::Binary { left, right, .. } => {
                // Collect `fn:count` calls on both sides of binary expressions.
                self.collect_count_targets_in_ast(left, context_stack, in_scope_namespaces, seen);
                self.collect_count_targets_in_ast(right, context_stack, in_scope_namespaces, seen);
            }
            // Leaf nodes (`Literal`, `Variable`, `Path`) need no further AST traversal here.
            _ => {}
        }
    }

    /// Resolves the target multiplicity of an argument passed to `fn:count` and updates `seen`.
    ///
    /// # Multiplicity Tuple Semantics
    ///
    /// Each entry in `seen` stores `(seen_req_scalar, seen_optional, seen_array)`:
    /// - `entry.0` (`seen_req_scalar`): `min_occurs >= 1 && max_occurs == Some(1)`
    /// - `entry.1` (`seen_optional`): `min_occurs == 0 && max_occurs == Some(1)`
    /// - `entry.2` (`seen_array`): `max_occurs.is_none() || max_occurs > Some(1)`
    ///
    /// For unindexed `Path` arguments (`has_predicate == false`), every matched element term updates
    /// the corresponding boolean slot. Indexed paths (`has_predicate == true`) are excluded here
    /// and rejected directly by `validate_count_arg`. Conditional `IfThenElse` arguments recurse
    /// into both `then_expr` and `else_expr`.
    ///
    /// # Arguments
    ///
    /// - `arg`: Argument AST node passed to `fn:count`.
    /// - `context_stack`: Enclosing element context stack for relative path resolution.
    /// - `in_scope_namespaces`: Active `(prefix, uri)` bindings for QName matching.
    /// - `seen`: Accumulator updated with observed `(req_scalar, optional, array)` flags.
    fn record_count_arg_multiplicity(
        &self,
        arg: &dfdl_core::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        seen: &mut alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
    ) {
        match arg {
            dfdl_core::expr::ExprAst::Path(path) => {
                // Only record predicate-free paths because indexed steps select a single item.
                if let PathTargetResolution::Resolved {
                    matches,
                    has_predicate: false,
                    ..
                } = self.resolve_path_target_from(path, context_stack, in_scope_namespaces)
                {
                    // Extract the raw terminal step text (e.g., `ns:item` or `..`) for the key.
                    let step_raw = path
                        .last_step()
                        .map(|s| alloc::string::ToString::to_string(s.raw_target()))
                        .unwrap_or_default();
                    // Key by `(full_path_str, last_step_raw)` to match `validate_count_arg`.
                    let key = (alloc::format!("{}", path), step_raw);
                    let entry = seen.entry(key).or_insert((false, false, false));
                    // Merge multiplicity flags across every term matching the final path step.
                    for t in matches {
                        if let TermKind::Element(ref el) = t.kind {
                            if el.max_occurs.is_none() || el.max_occurs > Some(1) {
                                // Unbounded or `maxOccurs > 1` element -> array.
                                entry.2 = true;
                            } else if el.min_occurs == 0 {
                                // `minOccurs == 0` and `maxOccurs == 1` -> optional scalar.
                                entry.1 = true;
                            } else {
                                // `minOccurs >= 1` and `maxOccurs == 1` -> required scalar.
                                entry.0 = true;
                            }
                        }
                    }
                }
            }
            dfdl_core::expr::ExprAst::IfThenElse {
                then_expr,
                else_expr,
                ..
            } => {
                // Both conditional branches contribute potential `fn:count` targets.
                // Record multiplicities from the `then` branch.
                self.record_count_arg_multiplicity(
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                    seen,
                );
                // Record multiplicities from the `else` branch.
                self.record_count_arg_multiplicity(
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                    seen,
                );
            }
            // Ignore non-path arguments (invalid `fn:count` args are rejected by `validate_count_arg`).
            _ => {}
        }
    }

    /// Recursively validates an expression AST for query-style paths, branch type consistency,
    /// built-in function support/arities, and argument signature constraints.
    ///
    /// # AST Validation Rules
    ///
    /// ```text
    /// ExprAst::Path        ──▶ check_path_for_query_style_from + predicate AST/expr recursion
    /// ExprAst::IfThenElse  ──▶ String vs numeric branch-type check + cond/then/else recursion
    /// ExprAst::Unary       ──▶ operand recursion
    /// ExprAst::Binary      ──▶ left/right operand recursion
    /// ExprAst::FnCall      ──▶ arity check + specialized DFDL/XPath function rules:
    ///                          ├─ fn:adjust-date-to-timezone   (rejected unsupported)
    ///                          ├─ dfdl:valueLength/contentLength (node arg + lengthUnits check)
    ///                          ├─ ceiling/floor/round/abs/round-half-to-even (no HexBinary path)
    ///                          ├─ fn:count                     (validate_count_arg)
    ///                          ├─ fn:exists/empty/not          (missing root + ambiguous multi-match)
    ///                          └─ fn:exactly-one               (skip direct Path arg, check non-path)
    /// ```
    ///
    /// # Type Inference & Sequence Function Semantics
    ///
    /// - **Branch type compatibility (`IfThenElse`)**: `infer_static_expr_type` assigns coarse
    ///   types (`"String"`, `"Decimal"`, `"Double"`, `"Float"`, `"Long"`) to literals, arithmetic
    ///   operators, and known string/float functions. When both branches have statically known
    ///   types and exactly one is `"String"`, compilation fails with a Schema Definition Error.
    /// - **Sequence functions (`count`, `exists`, `empty`, `not`, `exactly-one`)**: Unlike scalar
    ///   operators, these functions intentionally accept unindexed array/optional paths. Each
    ///   enforces its own static invariants (e.g., `fn:count` forbids required scalars and
    ///   indexed paths; `fn:exists`/`fn:empty`/`fn:not` reject missing root steps and ambiguous
    ///   multi-element matches without predicates).
    ///
    /// # Arguments
    ///
    /// - `ast`: Expression AST node to validate.
    /// - `context_stack`: Optional enclosing element `NodeId` stack for relative path resolution.
    /// - `in_scope_namespaces`: Active `(prefix, uri)` bindings for QName and function resolution.
    /// - `count_mults`: Global cross-context `fn:count` multiplicity map.
    /// - `warnings`: Mutable sink collecting deduplicated warning messages.
    ///
    /// # Returns
    ///
    /// `Ok(())` if the AST and all nested paths/calls pass static validation.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on any disallowed query-style path, unsupported
    /// function or `lengthUnits`, arity mismatch, incompatible `if-then-else` branch types, or
    /// invalid function argument target.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    fn check_ast_query_paths(
        &self,
        ast: &dfdl_core::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        match ast {
            dfdl_core::expr::ExprAst::Path(ref path) => {
                // Validate the location path itself against query-style, axis, and root rules.
                self.check_path_for_query_style_from(
                    path,
                    context_stack,
                    in_scope_namespaces,
                    warnings,
                )?;
                // Also validate any expressions inside `[...]` step predicates.
                for step in path.steps() {
                    if let Some(pred_ast) = step.predicate_ast.as_deref() {
                        // Validate precompiled predicate AST.
                        self.check_ast_query_paths(
                            pred_ast,
                            context_stack,
                            in_scope_namespaces,
                            count_mults,
                            warnings,
                        )?;
                    } else if let Some(ref pred) = step.predicate_expr {
                        // Parse raw predicate expression on demand if AST was not cached.
                        if let Ok(pred_ast) = dfdl_core::expr::parse_expr(pred) {
                            self.check_ast_query_paths(
                                &pred_ast,
                                context_stack,
                                in_scope_namespaces,
                                count_mults,
                                warnings,
                            )?;
                        }
                    }
                }
            }
            dfdl_core::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                // Infer a coarse static XSD result type for literals, arithmetic ops, and known
                // string/float functions to detect incompatible `if (...) then ... else ...` arms.
                // Returns `None` when the static type cannot be determined safely (e.g., paths).
                fn infer_static_expr_type(node: &dfdl_core::expr::ExprAst) -> Option<&'static str> {
                    match unwrap_trace_ast(node) {
                        // Map literal `DfdlValue` variants to coarse XPath numeric/string classes.
                        dfdl_core::expr::ExprAst::Literal(val) => match val {
                            // String literals belong to the `"String"` partition.
                            DfdlValue::String(_) => Some("String"),
                            // Exact decimal literals.
                            DfdlValue::Decimal(_) => Some("Decimal"),
                            // Binary IEEE floating-point literals.
                            DfdlValue::Double(_) | DfdlValue::Float(_) => Some("Double"),
                            // Signed and unsigned fixed-width integer literals map to `"Long"`.
                            DfdlValue::Int(_)
                            | DfdlValue::Long(_)
                            | DfdlValue::Short(_)
                            | DfdlValue::Byte(_)
                            | DfdlValue::UnsignedInt(_)
                            | DfdlValue::UnsignedLong(_)
                            | DfdlValue::UnsignedShort(_)
                            | DfdlValue::UnsignedByte(_) => Some("Long"),
                            // Booleans, dates, hexBinary, etc. are left unconstrained (`None`).
                            _ => None,
                        },
                        dfdl_core::expr::ExprAst::Binary { op, left, right } => match op {
                            // XPath `div` promotes integer division to `xs:decimal` unless a
                            // `Double` or `Float` operand widens the result.
                            dfdl_core::expr::ast::BinaryOp::Div => {
                                match (infer_static_expr_type(left), infer_static_expr_type(right)) {
                                    // `xs:double` dominates `div` over `xs:float` and `xs:decimal`.
                                    (Some("Double"), _) | (_, Some("Double")) => Some("Double"),
                                    // `xs:float` dominates `xs:decimal` / `xs:integer`.
                                    (Some("Float"), _) | (_, Some("Float")) => Some("Float"),
                                    // Integer / decimal division produces `xs:decimal` in XPath 2.0.
                                    _ => Some("Decimal"),
                                }
                            }
                            // Addition, subtraction, and multiplication stay `Long` when both
                            // operands are `Long`, or widen to `Double` if either is `Double`.
                            dfdl_core::expr::ast::BinaryOp::Add
                            | dfdl_core::expr::ast::BinaryOp::Sub
                            | dfdl_core::expr::ast::BinaryOp::Mul => {
                                match (infer_static_expr_type(left), infer_static_expr_type(right)) {
                                    // Any `Double` operand widens the arithmetic result to `Double`.
                                    (Some("Double"), _) | (_, Some("Double")) => Some("Double"),
                                    // Two integer operands preserve integer (`Long`) classification.
                                    (Some("Long"), Some("Long")) => Some("Long"),
                                    // Mixed or unknown operands are left unconstrained (`None`).
                                    _ => None,
                                }
                            }
                            // Comparison, boolean, and modulo/idiv ops are left unconstrained.
                            _ => None,
                        },
                        // Standard XPath string and floating-point constructor functions have fixed
                        // static return categories.
                        dfdl_core::expr::ExprAst::FnCall { name, .. } => match name.local_name.as_str() {
                            // String-producing XPath functions.
                            "concat" | "string" | "substring" | "substring-before" | "substring-after" => {
                                Some("String")
                            }
                            // Floating-point constructor functions.
                            "double" | "float" => Some("Double"),
                            // Other functions may return polymorphic or unknown types.
                            _ => None,
                        },
                        // Paths, variables, and unary/nested conditionals return `None`.
                        _ => None,
                    }
                }
                // Reject `if-then-else` expressions where one branch is statically `String` and
                // the other branch is statically numeric.
                if let (Some(t_ty), Some(e_ty)) = (
                    infer_static_expr_type(then_expr),
                    infer_static_expr_type(else_expr),
                ) {
                    // Only flag a mismatch when exactly one of the two branches is `"String"`.
                    if (t_ty == "String") != (e_ty == "String") {
                        let msg = alloc::format!(
                            "Schema Definition Error: If-expression branches must have similar types: {} vs {}",
                            t_ty,
                            e_ty
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                // Recursively validate condition, then-branch, and else-branch expressions.
                // Validate the boolean condition expression.
                self.check_ast_query_paths(
                    cond,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                // Validate the `then` branch expression.
                self.check_ast_query_paths(
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                // Validate the `else` branch expression.
                self.check_ast_query_paths(
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
            }
            // Recurse into unary operator sub-expressions (e.g., unary `-`).
            dfdl_core::expr::ExprAst::Unary { expr, .. } => {
                self.check_ast_query_paths(
                    expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
            }
            // Recurse into both operands of binary arithmetic, comparison, or logical expressions.
            dfdl_core::expr::ExprAst::Binary { left, right, .. } => {
                // Validate left operand AST.
                self.check_ast_query_paths(
                    left,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                // Validate right operand AST.
                self.check_ast_query_paths(
                    right,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
            }
            dfdl_core::expr::ExprAst::FnCall { ref name, ref args } => {
                let local = name.local_name.as_str();
                // Resolve the function namespace using in-scope bindings and the global registry
                // (so unprefixed calls resolve according to default function namespace rules).
                let global_reg = dfdl_expression::get_global_function_registry();
                let (ns, _) = dfdl_expression::functions::namespace::resolve_fn_target(
                    name,
                    in_scope_namespaces,
                    global_reg.as_deref(),
                );
                // Classify standard XPath 2.0 (`fn:*`) vs DFDL extension (`dfdl:*`) functions.
                let is_xpath = ns == dfdl_core::expr::FnNamespace::Fn;
                let is_dfdl = ns == dfdl_core::expr::FnNamespace::Dfdl;

                // Explicitly reject `fn:adjust-date-to-timezone` as unsupported in DFDL.
                if is_xpath && local == "adjust-date-to-timezone" {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Unsupported function: fn:adjust-date-to-timezone",
                    ));
                }
                // Enforce static minimum/maximum argument counts for built-in functions.
                if let Some((min_args, max_args)) =
                    dfdl_core::expr::fn_signatures::static_builtin_fn_arity(ns, local)
                {
                    // Compare actual argument count against the inclusive `(min_args..=max_args)`
                    // arity interval; format display name with resolved namespace prefix on error.
                    if !(min_args..=max_args).contains(&args.len()) {
                        // Format canonical display name (e.g., `fn:count` or `dfdl:valueLength`).
                        let display =
                            dfdl_core::expr::fn_signatures::format_fn_display_name(
                                name, ns,
                            );
                        // Build arity mismatch Schema Definition Error message.
                        let msg = dfdl_core::expr::fn_signatures::format_arity_error(
                            &display, min_args, max_args,
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }

                // Validate `dfdl:valueLength` and `dfdl:contentLength` node-path and `lengthUnits`
                // arguments per DFDL §18.5.2.
                if is_dfdl && (local == "valueLength" || local == "contentLength") {
                    // Argument 0 must resolve to a single node path (not an unindexed array).
                    if let Some(arg0) = args.first() {
                        self.validate_length_fn_target(
                            local,
                            arg0,
                            context_stack,
                            in_scope_namespaces,
                        )?;
                    }
                    // When argument 1 (`lengthUnits`) is a string literal, validate it statically
                    // against supported units (`"bits"`, `"bytes"`).
                    if let Some(dfdl_core::expr::ExprAst::Literal(dfdl_infoset::DfdlValue::String(
                        units,
                    ))) = args.get(1)
                    {
                        // `"characters"` is recognized by DFDL but not yet supported in `dfdl-core`.
                        if units.eq_ignore_ascii_case("characters") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:{} lengthUnits 'characters' is not yet supported",
                                local
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        // Reject any unrecognized `lengthUnits` value (case-insensitive check).
                        if !units.eq_ignore_ascii_case("bits")
                            && !units.eq_ignore_ascii_case("bytes")
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Unknown value for lengthUnits property: '{}'",
                                units
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }

                // Numeric rounding/abs functions require numeric arguments; reject paths that
                // statically resolve to an `xs:hexBinary` element.
                if is_xpath
                    && matches!(local, "ceiling" | "floor" | "round" | "abs" | "round-half-to-even")
                {
                    if let Some(arg0) = args.first() {
                        // Unwrap `dfdl:trace(...)` so traced hexBinary paths are still caught.
                        if let dfdl_core::expr::ExprAst::Path(ref p) = unwrap_trace_ast(arg0) {
                            if let PathTargetResolution::Resolved { matches, .. } =
                                self.resolve_path_target_from(p, context_stack, in_scope_namespaces)
                            {
                                // Reject if any candidate target term has simple type `HexBinary`.
                                if matches.iter().any(|t| {
                                    matches!(
                                        t.kind,
                                        TermKind::Element(ref el)
                                            if el.type_ir
                                                == CompiledType::Simple(
                                                    dfdl_infoset::value::DfdlSimpleType::HexBinary
                                                )
                                    )
                                }) {
                                    // `xs:hexBinary` has no numeric ordering or rounding semantics.
                                    return Err(DFDLError::new_static(
                                        DFDLErrorKind::SchemaDefinition,
                                        "Schema Definition Error: Argument must be of numeric type but was HexBinary",
                                    ));
                                }
                            }
                        }
                    }
                }

                // Sequence-inspecting XPath functions (`count`, `exists`, `empty`, `not`,
                // `exactly-one`) intentionally accept unindexed array/optional paths, so they
                // bypass the general query-style error while enforcing their own rules below.
                if is_xpath
                    && matches!(
                        local,
                        // Multiplicity/existence/cardinality functions exempt from query-style ban.
                        "count" | "exists" | "empty" | "not" | "exactly-one"
                    )
                {
                    if local == "count" {
                        // `fn:count` enforces array-or-optional target rules via `validate_count_arg`.
                        if let Some(arg0) = args.first() {
                            self.validate_count_arg(
                                arg0,
                                context_stack,
                                in_scope_namespaces,
                                count_mults,
                                warnings,
                            )?;
                        }
                    } else if matches!(local, "exists" | "empty" | "not") {
                        // `fn:exists`, `fn:empty`, and `fn:not` allow a single unindexed array or
                        // optional path, but still reject missing root steps and ambiguous paths
                        // matching multiple distinct elements without an index predicate.
                        if let Some(arg0) = args.first() {
                            // Strip `dfdl:trace(...)` before checking if argument 0 is a direct path.
                            let inner = unwrap_trace_ast(arg0);
                            if let dfdl_core::expr::ExprAst::Path(ref p) = inner {
                                // Resolve the path target to check for missing root steps and
                                // unindexed multi-element ambiguity.
                                match self.resolve_path_target_from(
                                    p,
                                    context_stack,
                                    in_scope_namespaces,
                                ) {
                                    // Absolute path started with an element name not matching root.
                                    PathTargetResolution::MissingRootStep(step_raw) => {
                                        let msg = alloc::format!(
                                            "Schema Definition Error: No element corresponding to step {} found",
                                            step_raw
                                        );
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &msg,
                                        ));
                                    }
                                    // Unindexed paths matching multiple distinct elements are
                                    // ambiguous even under `exists`/`empty`/`not`. Format `qdesc`
                                    // in Clark notation (`prefix:{uri}local` or `{uri}local`) when
                                    // namespace-qualified.
                                    PathTargetResolution::Resolved {
                                        matches,
                                        has_predicate: false,
                                    } if matches.len() > 1 => {
                                        // Inspect the terminal step and first matching term to
                                        // format an informative QName/Clark-notation step label.
                                        let last_step = p.last_step();
                                        let first_match = matches.first();
                                        let qdesc = match (first_match, last_step) {
                                            (Some(t), Some(st)) => {
                                                let clean = st.local_name();
                                                if let Some(ref ns) = t.name.namespace {
                                                    if let Some(pfx) = st.prefix() {
                                                        // Include both authored prefix and resolved
                                                        // namespace URI when step was prefixed.
                                                        alloc::format!(
                                                            "{}:{{{}}}{}",
                                                            pfx,
                                                            ns.as_str(),
                                                            clean
                                                        )
                                                    } else {
                                                        // Default-namespace match without prefix.
                                                        alloc::format!("{{{}}}{}", ns.as_str(), clean)
                                                    }
                                                } else {
                                                    // No-namespace element uses raw step target.
                                                    alloc::string::ToString::to_string(st.raw_target())
                                                }
                                            }
                                            // Defensive fallback if match/step is unexpectedly absent.
                                            _ => String::from("step"),
                                        };
                                        let msg = alloc::format!(
                                            "Schema Definition Error: query-style path expression: Path step '{}' ambiguous: matched {} distinct elements without index predicate",
                                            qdesc,
                                            matches.len()
                                        );
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &msg,
                                        ));
                                    }
                                    // Single-match or unresolved targets are valid for `exists`/`empty`/`not`.
                                    _ => {}
                                }
                                // Still validate any predicates nested inside the path steps.
                                for step in p.steps() {
                                    if let Some(pred_ast) = step.predicate_ast.as_deref() {
                                        // Validate precompiled predicate AST on the path step.
                                        self.check_ast_query_paths(
                                            pred_ast,
                                            context_stack,
                                            in_scope_namespaces,
                                            count_mults,
                                            warnings,
                                        )?;
                                    } else if let Some(ref pred) = step.predicate_expr {
                                        // Fallback parse when only raw predicate text is present.
                                        if let Ok(pred_ast) = dfdl_core::expr::parse_expr(pred) {
                                            self.check_ast_query_paths(
                                                &pred_ast,
                                                context_stack,
                                                in_scope_namespaces,
                                                count_mults,
                                                warnings,
                                            )?;
                                        }
                                    }
                                }
                            } else {
                                // Non-path argument to `exists`/`empty`/`not`: validate normally.
                                self.check_ast_query_paths(
                                    arg0,
                                    context_stack,
                                    in_scope_namespaces,
                                    count_mults,
                                    warnings,
                                )?;
                            }
                        }
                    } else {
                        // `fn:exactly-one`: skip direct `Path` arguments (which may legitimately
                        // target a multi-occurrence path) while validating non-path expressions.
                        for arg in args {
                            let inner = unwrap_trace_ast(arg);
                            // Only recurse when the argument is not a bare/traced `Path`.
                            if !matches!(inner, dfdl_core::expr::ExprAst::Path(_)) {
                                self.check_ast_query_paths(
                                    arg,
                                    context_stack,
                                    in_scope_namespaces,
                                    count_mults,
                                    warnings,
                                )?;
                            }
                        }
                    }
                } else {
                    // All other function calls validate every argument recursively.
                    for arg in args {
                        // Validate each argument sub-expression in sequence.
                        self.check_ast_query_paths(
                            arg,
                            context_stack,
                            in_scope_namespaces,
                            count_mults,
                            warnings,
                        )?;
                    }
                }
            }
            // Literal and variable leaf nodes carry no path steps or function signatures.
            _ => {}
        }
        Ok(())
    }

    /// Validates the first argument of `dfdl:valueLength` or `dfdl:contentLength`.
    ///
    /// DFDL requires the target node argument to be a path expression resolving to a single node
    /// (not an unindexed array, and not a literal or non-path expression). Conditional
    /// `IfThenElse` expressions are allowed when both `then_expr` and `else_expr` recursively
    /// satisfy the same constraint. Unwraps `dfdl:trace(...)` wrappers before checking.
    ///
    /// # Decision Matrix
    ///
    /// ```text
    /// Path ending in `.` or `..`           ──▶ OK (single context/parent node)
    /// Path with `[idx]` predicate          ──▶ OK (single indexed occurrence)
    /// Unindexed path to array element      ──▶ ERR ("cannot be a path to an array")
    /// Unindexed path to scalar / optional  ──▶ OK
    /// IfThenElse(cond, then_e, else_e)     ──▶ recurse on `then_e` and `else_e`
    /// Literal / other ExprAst              ──▶ ERR ("Expected a path expression")
    /// ```
    ///
    /// # Edge Cases
    ///
    /// - Trailing `.` or `..` steps always address a single context or enclosing parent node at
    ///   evaluation time, so the array-target rejection is bypassed for them.
    /// - Indexed array steps (e.g., `arr[1]`) have `has_predicate == true` and are permitted.
    /// - Non-path, non-conditional arguments (such as literals or arithmetic/string expressions)
    ///   fail with `"Expected a path expression, not ..."`.
    ///
    /// # Arguments
    ///
    /// - `fn_local`: Local name (`"valueLength"` or `"contentLength"`) for error formatting.
    /// - `arg`: First argument AST passed to the length function.
    /// - `context_stack`: Optional enclosing element `NodeId` stack for path resolution.
    /// - `in_scope_namespaces`: Active `(prefix, uri)` bindings for QName matching.
    ///
    /// # Returns
    ///
    /// `Ok(())` when `arg` is a valid non-array node path (or conditional over valid paths).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `arg` resolves to an unindexed array, is a
    /// literal value, or is any non-path expression.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    fn validate_length_fn_target(
        &self,
        fn_local: &str,
        arg: &dfdl_core::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
    ) -> DFDLResult<()> {
        // Strip any `dfdl:trace(...)` wrapper before inspecting the target argument expression.
        match unwrap_trace_ast(arg) {
            dfdl_core::expr::ExprAst::Path(path) => {
                // `.` and `..` always refer to a single context/parent instance here, so skip the
                // array check for trailing self/parent steps.
                let is_self_or_parent = path
                    .steps()
                    .last()
                    .is_some_and(|s| s.is_self() || s.is_parent());
                if !is_self_or_parent {
                    // Resolve the path symbolically; if it matches an unindexed element (`has_predicate: false`)
                    // whose occurrence bound permits more than one item, reject it.
                    if let PathTargetResolution::Resolved {
                        matches,
                        has_predicate: false,
                    } = self.resolve_path_target_from(path, context_stack, in_scope_namespaces)
                    {
                        // Any candidate with unbounded or `> 1` `max_occurs` indicates an array target.
                        let has_array = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                // An array has unbounded `maxOccurs` (`None`) or `maxOccurs > 1`.
                                el.max_occurs.is_none() || el.max_occurs > Some(1)
                            } else {
                                // Sequence/Choice model groups are not element arrays.
                                false
                            }
                        });
                        if has_array {
                            // Unindexed array paths are disallowed as `valueLength`/`contentLength` targets.
                            let msg = alloc::format!(
                                "Schema Definition Error: Argument to dfdl:{} cannot be a path to an array ({})",
                                fn_local,
                                path
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
                Ok(())
            }
            dfdl_core::expr::ExprAst::IfThenElse {
                then_expr,
                else_expr,
                ..
            } => {
                // Validate both branches of a conditional path argument (`cond` is a boolean
                // expression and does not need to be a node path).
                // Validate `then` branch node target.
                self.validate_length_fn_target(
                    fn_local,
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                )?;
                // Validate `else` branch node target.
                self.validate_length_fn_target(
                    fn_local,
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                )
            }
            dfdl_core::expr::ExprAst::Literal(val) => {
                // Report the literal's XSD type name (e.g., `xs:integer`, `xs:string`) in the
                // diagnostic message.
                let ty_name = val.simple_type().xsd_name();
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:{} Expected a path expression, not {}",
                    fn_local,
                    ty_name
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
            }
            _ => {
                // Reject non-path expressions (e.g., `FnCall`, `Binary`, `Unary`, `Variable`).
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:{} Expected a path expression, not xs:string",
                    fn_local
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
            }
        }
    }

    /// Validates the single argument passed to `fn:count(...)`.
    ///
    /// In DFDL, `fn:count` requires an unindexed path targeting an array (or an optional element
    /// where `minOccurs="0"`, depending on context), never a required scalar or an indexed
    /// element (`arr[1]`).
    ///
    /// # Multiplicity & Ambiguity Rules
    ///
    /// ```text
    /// Global count_mults: array AND (scalar | optional) ──▶ ERR (ambiguous across contexts)
    /// MissingRootStep                                   ──▶ ERR (No element corresponding to step)
    /// has_predicate == true (e.g. arr[1])               ──▶ ERR (must be an array)
    /// Local matches: array AND (optional | req_scalar)  ──▶ ERR (ambiguous within context)
    /// !has_array && !has_optional && !global_optional   ──▶ ERR (must be an array)
    /// has_array && last_step == `..`                    ──▶ WARN (deprecatedLastUpStepToResolveToArray)
    /// IfThenElse(cond, p_then, p_else)                  ──▶ both path branches must be strict arrays
    /// ```
    ///
    /// - **Cross-context ambiguity**: Uses `count_mults` (collected by
    ///   `collect_ambiguous_count_targets`) to reject paths that resolve to an array in one
    ///   context and a scalar or optional element in another.
    /// - **Within-context ambiguity**: Rejects paths whose final step matches both an array
    ///   element and a non-array (optional or required scalar) element simultaneously.
    /// - **Indexed paths**: Any path with `has_predicate == true` selects at most one node and is
    ///   rejected as non-array.
    /// - **Required scalars**: Paths resolving exclusively to `minOccurs >= 1, maxOccurs == 1`
    ///   (and never optional in `count_mults`) are rejected.
    /// - **Deprecated upward array target**: Emits a `deprecatedLastUpStepToResolveToArray` warning
    ///   when `fn:count` ends in `..` targeting an array ancestor.
    /// - **Conditional branches**: For `IfThenElse` arguments, validates `cond`, requires both
    ///   branches (when both are paths) to be strict unindexed arrays (`maxOccurs` unbounded or
    ///   `> 1`), and validates both branches recursively.
    ///
    /// # Arguments
    ///
    /// - `arg`: Argument AST node passed to `fn:count`.
    /// - `context_stack`: Optional enclosing element `NodeId` stack.
    /// - `in_scope_namespaces`: Active `(prefix, uri)` bindings for QName matching.
    /// - `count_mults`: Global cross-context multiplicity summary from
    ///   `collect_ambiguous_count_targets`.
    /// - `warnings`: Mutable sink collecting deduplicated warning messages.
    ///
    /// # Returns
    ///
    /// `Ok(())` if the `fn:count` argument is valid.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if the path has a missing root step, carries a
    /// predicate, is ambiguous across or within contexts, targets a required scalar, or is not a
    /// path/conditional-path expression.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    fn validate_count_arg(
        &self,
        arg: &dfdl_core::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        // Unwrap any `dfdl:trace(...)` wrapper around the `fn:count` argument.
        match unwrap_trace_ast(arg) {
            dfdl_core::expr::ExprAst::Path(path) => {
                // Build the lookup key `(formatted_path, last_step_raw)` matching
                // `record_count_arg_multiplicity` so we can query cross-context multiplicities.
                let step_raw = path
                    .last_step()
                    .map(|s| alloc::string::ToString::to_string(s.raw_target()))
                    .unwrap_or_default();
                let key = (alloc::format!("{}", path), step_raw.clone());
                // Default to `(false, false, false)` if the path was never recorded (e.g.,
                // dynamic property contexts outside the pre-pass expression set).
                let mult_summary = count_mults.get(&key).copied().unwrap_or((false, false, false));
                // Reject globally ambiguous `fn:count` paths that resolve to both array and
                // non-array targets across different schema contexts (`mult_summary.2` = array,
                // `mult_summary.0` = required scalar, `mult_summary.1` = optional).
                if mult_summary.2 && (mult_summary.0 || mult_summary.1) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Path step '{}' is ambiguous: can be an array or a non-array element",
                        step_raw
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                match self.resolve_path_target_from(path, context_stack, in_scope_namespaces) {
                    // Reject absolute paths whose leading step does not match the schema root.
                    PathTargetResolution::MissingRootStep(missing) => {
                        let msg = alloc::format!(
                            "Schema Definition Error: No element corresponding to step {} found",
                            missing
                        );
                        Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
                    }
                    PathTargetResolution::Resolved {
                        matches,
                        has_predicate,
                    } => {
                        // A step with `[idx]` selects at most one node, which is not an array.
                        if has_predicate {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                        // Classify local candidate targets by occurrence bounds:
                        // - array: `max_occurs` is unbounded (`None`) or `> 1`
                        let has_array = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                // Both unbounded (`None`) and bounded (`> Some(1)`) count as arrays.
                                el.max_occurs.is_none() || el.max_occurs > Some(1)
                            } else {
                                // Non-element model groups cannot be array targets.
                                false
                            }
                        });
                        // - optional: `min_occurs == 0` and `max_occurs == Some(1)`
                        let has_optional = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                // Optional scalar elements (`0..1`) are permitted in `fn:count`
                                // unless combined with an array match.
                                el.min_occurs == 0 && el.max_occurs == Some(1)
                            } else {
                                false
                            }
                        });
                        // - required scalar: `min_occurs >= 1` and `max_occurs == Some(1)`
                        let has_req_scalar = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                // Required scalars (`1..1`) are never valid arguments to `fn:count`.
                                el.min_occurs >= 1 && el.max_occurs == Some(1)
                            } else {
                                false
                            }
                        });
                        // Reject within-context ambiguity (e.g., wildcard or choice matching both
                        // an array element and a scalar/optional element).
                        if has_array && (has_optional || has_req_scalar) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Path step '{}' is ambiguous: can be an array or a non-array element",
                                step_raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        // Reject required scalar targets when neither locally nor globally optional.
                        // Checking `!mult_summary.1` allows shared paths that are optional (`0..1`)
                        // in another context when they are not mixed with arrays.
                        if !has_array && !has_optional && !mult_summary.1 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                        // Warn on deprecated trailing `..` step resolving to an array parent.
                        if has_array
                            && path.last_step().is_some_and(|s| s.is_parent())
                        {
                            let w = String::from(
                                "Schema Definition Warning: deprecatedLastUpStepToResolveToArray: Last upward path step '..' resolving to an array is deprecated.",
                            );
                            // Deduplicate within `warnings` before returning.
                            if !warnings.contains(&w) {
                                warnings.push(w);
                            }
                        }
                        Ok(())
                    }
                    // Unresolved paths are not statically rejected here (caught elsewhere or at runtime).
                    PathTargetResolution::Unresolved => Ok(()),
                }
            }
            dfdl_core::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                // Validate the condition expression normally before checking branch path targets.
                self.check_ast_query_paths(
                    cond,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                // When both branches are paths, require both to resolve to strict unindexed
                // arrays (`maxOccurs` > 1 or unbounded) rather than optional scalars.
                if let (
                    dfdl_core::expr::ExprAst::Path(p_then),
                    dfdl_core::expr::ExprAst::Path(p_else),
                ) = (unwrap_trace_ast(then_expr), unwrap_trace_ast(else_expr))
                {
                    // When both branches are paths, require both to resolve to strict unindexed
                    // arrays (`maxOccurs` > 1 or unbounded) rather than optional scalars.
                    // Helper returning `Some(true)` if `p` resolves to an unindexed array,
                    // `Some(false)` if it is indexed or non-array, or `None` if unresolved.
                    let is_strict_array = |p: &dfdl_core::types::InfosetPath| -> Option<bool> {
                        match self.resolve_path_target_from(p, context_stack, in_scope_namespaces) {
                            PathTargetResolution::Resolved {
                                matches,
                                has_predicate: false,
                            } => Some(matches.iter().any(|t| {
                                // Only true arrays (`max_occurs` unbounded or `> 1`) qualify.
                                if let TermKind::Element(ref el) = t.kind {
                                    el.max_occurs.is_none() || el.max_occurs > Some(1)
                                } else {
                                    // Non-element model groups cannot satisfy array cardinality.
                                    false
                                }
                            })),
                            // Any indexed path (`has_predicate == true`) is a scalar item, not an array.
                            PathTargetResolution::Resolved {
                                has_predicate: true,
                                ..
                            } => Some(false),
                            // Unresolved or missing-root paths return `None` so branch recursion handles them.
                            _ => None,
                        }
                    };
                    // If both branches resolved deterministically, fail if either is not a strict array.
                    if let (Some(a), Some(b)) = (is_strict_array(p_then), is_strict_array(p_else)) {
                        if !a || !b {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                    }
                }
                // Recursively validate both conditional branches as `fn:count` arguments.
                // Check `then` branch (which may itself be a nested `IfThenElse` or `Path`).
                self.validate_count_arg(
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                // Check `else` branch.
                self.validate_count_arg(
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )
            }
            // Any non-path, non-conditional expression (e.g., literal or function call) cannot be
            // an infoset array argument to `fn:count`.
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: The argument to fn:count must be an array",
            )),
        }
    }

    /// Symbolically resolves `path` against the `CompiledSchema` term tree starting from
    /// `context_stack` (for relative paths) or the schema root (for absolute paths or empty
    /// contexts).
    ///
    /// # Stack Evolution Walkthrough
    ///
    /// ```text
    /// Relative path `../hdr/len` with context_stack = [root, body, item]:
    ///   seed stack = [root, body, item], curr_term = item
    ///   step 0 (`..`)  ─▶ pop item  ─▶ stack = [root, body], curr_term = body
    ///   step 1 (`hdr`) ─▶ push hdr  ─▶ stack = [root, body, hdr], curr_term = hdr
    ///   step 2 (`len`) ─▶ final step ─▶ Resolved { matches: [len], has_predicate: false }
    ///
    /// Absolute path `/root/hdr`:
    ///   seed stack = [root], step 0 (`root`) matches clean_root ─▶ idx = 1
    ///   step 1 (`hdr`) ─▶ final step ─▶ Resolved { matches: [hdr], has_predicate: false }
    /// ```
    ///
    /// # Step Resolution Rules
    ///
    /// 1. Empty `steps` or missing `root_term` yields `PathTargetResolution::Unresolved`.
    /// 2. Relative paths seed `stack` with `context_stack` ancestor `CompiledTerm`s; absolute
    ///    paths (and relative paths without a `context_stack`) start from `[root]`.
    /// 3. Absolute paths compare step 0's local name against `clean_root` (the local name of
    ///    `root` stripped of any `prefix:`). A mismatch (for non-`.` / non-`..` first steps)
    ///    immediately returns `PathTargetResolution::MissingRootStep`.
    /// 4. Each step updates `curr_term` and `stack`:
    ///    - `.` (`is_self`): keeps `curr_term` unchanged.
    ///    - `..` (`is_parent`): pops `stack` (never popping the root element) and sets `curr_term`
    ///      to the new top of `stack`.
    ///    - Child step: calls `path_match::collect_direct_child_element_ids` with
    ///      `descend_into_element = true` to traverse transparently through `curr_term`'s complex
    ///      type, sequence, and choice groups. Intermediate steps descend into `matches.first()`,
    ///      while the terminal step returns all `matches` and `has_predicate`.
    ///
    /// # Arguments
    ///
    /// - `path`: Parsed `InfosetPath` to resolve.
    /// - `context_stack`: Optional slice of ancestor `NodeId`s from schema root down to the
    ///   evaluating term's enclosing element.
    /// - `in_scope_namespaces`: Active `(prefix, uri)` bindings used for namespace-aware step
    ///   matching and `unqualified_path_step_policy` evaluation.
    ///
    /// # Returns
    ///
    /// A `PathTargetResolution` variant indicating resolved terminal matches, a mismatched
    /// absolute root step, or unresolved traversal.
    fn resolve_path_target_from<'a>(
        &'a self,
        path: &dfdl_core::types::InfosetPath,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
    ) -> PathTargetResolution<'a> {
        let steps = path.steps();
        // Empty paths cannot identify any element target.
        if steps.is_empty() {
            return PathTargetResolution::Unresolved;
        }
        // Without a root element term in the compiled schema, no path can be resolved.
        let Some(root) = self.root_term() else {
            return PathTargetResolution::Unresolved;
        };
        let mut stack: Vec<&CompiledTerm> = Vec::new();
        let mut idx = 0usize;

        // Seed the traversal stack from `context_stack` only for relative paths; absolute paths
        // always anchor at `root`.
        if !path.is_absolute() {
            if let Some(ctx_ids) = context_stack {
                // Push each valid ancestor term in root-to-enclosing order.
                for &id in ctx_ids {
                    if let Some(t) = self.get_term(id) {
                        stack.push(t);
                    }
                }
            }
        }
        // Fall back to the schema root element when the stack is empty (absolute path or no
        // enclosing context). For absolute paths, consume step 0 if it matches the root element.
        if stack.is_empty() {
            stack.push(root);
            // Strip any `prefix:` embedded in `root.name.local_name` to compare bare local names.
            let clean_root = root
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&root.name.local_name);
            if path.is_absolute() {
                if let Some(first) = steps.first() {
                    if first.local_name() == clean_root {
                        // Root element step matched; advance step index past step 0.
                        idx = 1;
                    } else if !first.is_self() && !first.is_parent() {
                        // Absolute path starts with an element name different from the schema root;
                        // report `MissingRootStep` with the authored step text.
                        return PathTargetResolution::MissingRootStep(
                            alloc::string::ToString::to_string(first.raw_target()),
                        );
                    }
                }
            }
        }
        // Handle single-step absolute root paths (e.g., `/root` or `/root[1]`) where consuming the
        // root step already reached the end of `steps`.
        if idx == steps.len() {
            // Check whether the consumed root step itself carried an index or predicate.
            let pred = steps
                .last()
                .is_some_and(|s| s.index_predicate.is_some() || s.predicate_expr.is_some());
            return PathTargetResolution::Resolved {
                // Return the root term as the single match.
                matches: stack.last().copied().into_iter().collect(),
                has_predicate: pred,
            };
        }
        // Initialize cursor at the top of the seeded context stack.
        let mut curr_term = match stack.last() {
            // Normal path: start traversal from the innermost ancestor or root term.
            Some(&t) => t,
            // Defensive guard if `stack` is unexpectedly empty.
            None => return PathTargetResolution::Unresolved,
        };
        // Accumulated matches and predicate flag from the final step of `path`.
        let mut final_matches: Vec<&CompiledTerm> = Vec::new();
        let mut final_pred = false;

        // Walk remaining steps sequentially down/up the term graph.
        while idx < steps.len() {
            // Bounds-checked fetch of step `idx`.
            let Some(step) = steps.get(idx) else {
                break;
            };
            // Self step `.`: remain at `curr_term`; if final, return `[curr_term]` without predicate.
            if step.is_self() {
                // When `.` is the terminal step, record `curr_term` as the single resolved target.
                if idx.saturating_add(1) == steps.len() {
                    final_matches.clear();
                    final_matches.push(curr_term);
                    // Self-reference `.` never carries an array index predicate.
                    final_pred = false;
                }
                idx = idx.saturating_add(1);
                continue;
            }
            // Parent step `..`: pop one ancestor (clamped at root stack entry) and update
            // `curr_term`; if final, return the parent term without predicate.
            if step.is_parent() {
                // Keep at least the root element on `stack` so `curr_term` stays valid.
                if stack.len() > 1 {
                    let _ = stack.pop();
                }
                // Rebind `curr_term` to the new top of `stack`.
                if let Some(&parent) = stack.last() {
                    curr_term = parent;
                }
                // When `..` is the terminal step, record `curr_term` as the single resolved target.
                if idx.saturating_add(1) == steps.len() {
                    final_matches.clear();
                    final_matches.push(curr_term);
                    // Upward step `..` never carries an array index predicate.
                    final_pred = false;
                }
                idx = idx.saturating_add(1);
                continue;
            }

            // Collect direct child elements under `curr_term`, descending transparently through
            // model groups (sequences/choices) and complex type definitions (`descend_into_element = true`).
            // `visited` prevents infinite loops on recursive schema group references.
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            super::path_match::collect_direct_child_element_ids(
                // Full term slice of the compiled schema.
                self.terms(),
                // Starting element/group NodeId for child search.
                curr_term.id,
                // Current path step (local name, prefix/Clark URI, or wildcard).
                step,
                // Active `(prefix, uri)` bindings for QName step resolution.
                in_scope_namespaces,
                // Schema-level `unqualifiedPathStepPolicy` (`noNamespace` vs `defaultNamespace`).
                self.unqualified_path_step_policy(),
                // Descend into `curr_term`'s complex type definition to inspect its child sequence/choice.
                true,
                // Cycle-guard set tracking visited group/type `NodeId`s for this step.
                &mut visited,
                // Output buffer collecting matching direct child element `NodeId`s.
                &mut match_ids,
            );
            // Map matched NodeIds back to `&CompiledTerm` references.
            let matches: Vec<&CompiledTerm> = match_ids
                .iter()
                .filter_map(|&id| self.get_term(id))
                .collect();
            if matches.is_empty() {
                // No child elements matched this step under `curr_term`.
                return PathTargetResolution::Unresolved;
            }
            // At the final step, preserve all candidate matches and predicate presence.
            if idx.saturating_add(1) == steps.len() {
                final_matches = matches;
                final_pred = step.index_predicate.is_some() || step.predicate_expr.is_some();
                break;
            }
            // For intermediate steps, descend into the first matched child element and push it
            // onto `stack` so subsequent `..` steps can climb back up.
            if let Some(&found) = matches.first() {
                stack.push(found);
                curr_term = found;
            }
            idx = idx.saturating_add(1);
        }

        if final_matches.is_empty() {
            // Trailing self/parent or unmatched loop exit produced no targets.
            PathTargetResolution::Unresolved
        } else {
            // Return all candidate terminal `CompiledTerm`s and whether the final step had a
            // predicate.
            PathTargetResolution::Resolved {
                matches: final_matches,
                has_predicate: final_pred,
            }
        }
    }

    /// Test-only helper that checks `path` against query-style path rules starting from schema
    /// root with empty in-scope namespaces and discarding emitted warnings.
    ///
    /// # Test Guarantees
    ///
    /// Exercises `check_path_for_query_style_from` with `context_stack = None` and
    /// `in_scope_namespaces = &[]`, allowing unit tests in sibling schema IR test modules to
    /// assert directly on root-relative query-style, ambiguity, indexing, and `@`-axis errors.
    ///
    /// # Arguments
    ///
    /// - `path`: Parsed `InfosetPath` to validate from root.
    ///
    /// # Returns
    ///
    /// `Ok(())` when `path` passes query-style, axis, and indexing validation from root.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on disallowed query-style, ambiguous,
    /// over-indexed, or attribute-axis paths.
    #[cfg(test)]
    pub(super) fn check_path_for_query_style(&self, path: &dfdl_core::types::InfosetPath) -> DFDLResult<()> {
        // Collect warnings in a local scratch vector; tests assert on the `DFDLResult` outcome.
        let mut warnings = Vec::new();
        self.check_path_for_query_style_from(path, None, &[], &mut warnings)
    }

    /// Validates every step of `path` against DFDL query-style, axis, past-root, and array-indexing
    /// rules starting from `context_stack`.
    ///
    /// # Validation Rules per Step
    ///
    /// ```text
    /// Any step with unquoted `@`            ──▶ ERR ("'attribute' axis is an unsupported axis")
    /// `..` with stack.len() == 1 & Some(ctx)──▶ ERR (PastRootNavigation)
    /// Terminal `..` landing on array        ──▶ WARN (deprecatedLastUpStepToResolveToArray)
    /// Child step:
    ///   has_array && has_scalar && !pred    ──▶ ERR (ambiguous array vs non-array)
    ///   has_array && !pred                  ──▶ ERR (Query-style paths not supported)
    ///   !has_indexable && pred              ──▶ ERR (Indexing is only allowed on arrays)
    ///   matches.len() > 1 && !pred          ──▶ WARN (step matches multiple elements)
    /// ```
    ///
    /// 1. Rejects the XPath attribute axis (`@`) anywhere in `raw_target` or unquoted inside
    ///    `predicate_expr` (string literals `'@'` / `"@"` are ignored).
    /// 2. Rejects `..` navigation that attempts to climb past the schema root when
    ///    `context_stack` is `Some(...)`, returning `DFDLErrorCode::PastRootNavigation`.
    /// 3. Emits a deduplicated `deprecatedLastUpStepToResolveToArray` warning if a terminal `..`
    ///    step lands on an array element.
    /// 4. For named/wildcard child steps, checks multiplicity across all direct child matches:
    ///    - Rejects unindexed steps that match both array (`maxOccurs > 1` or unbounded) and
    ///      scalar (`maxOccurs == 1`) elements as ambiguous.
    ///    - Rejects unindexed steps that match any array element (`Query-style paths not
    ///      supported`).
    ///    - Rejects indexed steps (`[i]`) targeting non-indexable required scalars
    ///      (`minOccurs >= 1` and `maxOccurs == 1`).
    ///    - Emits a deduplicated warning if an unindexed step matches multiple non-array elements.
    ///
    /// # Edge Cases
    ///
    /// - When `context_stack` is `None`, climbing `..` at the root stack entry clamps silently at
    ///   root rather than raising `PastRootNavigation`, preserving compatibility with standalone
    ///   root-anchored path checks.
    /// - When a step resolves to zero direct children (`matches.is_empty()`), traversal stops
    ///   early without error because missing-element resolution is handled separately by caller
    ///   passes or runtime evaluation.
    ///
    /// # Arguments
    ///
    /// - `path`: Parsed `InfosetPath` to validate.
    /// - `context_stack`: Optional ancestor `NodeId` stack for relative path resolution.
    /// - `in_scope_namespaces`: Active `(prefix, uri)` bindings for step matching.
    /// - `warnings`: Mutable sink collecting deduplicated warning messages.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all reachable steps satisfy DFDL path rules.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on attribute-axis usage, past-root `..`
    /// navigation, ambiguous steps, unindexed array references, or indexing non-array elements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    fn check_path_for_query_style_from(
        &self,
        path: &dfdl_core::types::InfosetPath,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        let steps = path.steps();
        // Empty paths require no step validation.
        if steps.is_empty() {
            return Ok(());
        }
        // Scan predicate text for an unquoted `@` attribute axis token, skipping single- and
        // double-quoted string literals so `'a@b'` is not falsely rejected.
        let contains_unquoted_at = |s: &str| -> bool {
            // Tracks active string literal delimiter (`Some('\'')` or `Some('"')`), or `None`
            // when scanning unquoted XPath expression tokens.
            let mut quote: Option<char> = None;
            for ch in s.chars() {
                if let Some(q) = quote {
                    // Exit quoted literal only on matching quote delimiter.
                    if ch == q {
                        quote = None;
                    }
                } else if ch == '\'' || ch == '"' {
                    // Enter single- or double-quoted string literal.
                    quote = Some(ch);
                } else if ch == '@' {
                    // Unquoted `@` indicates an XPath attribute-axis step.
                    return true;
                }
            }
            false
        };
        // Reject XPath `@` attribute axis in any step target or unquoted predicate expression
        // because DFDL infosets represent elements only and have no XML attributes.
        for step in steps {
            if step.raw_target().contains('@')
                || step
                    .predicate_expr
                    .as_deref()
                    .is_some_and(contains_unquoted_at)
            {
                // Return a static SchemaDefinition error identifying the unsupported axis.
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The 'attribute' axis is an unsupported axis",
                ));
            }
        }
        // If the schema has no root term yet, skip structural step traversal.
        let root = match self.root_term() {
            Some(r) => r,
            None => return Ok(()),
        };
        let mut stack: Vec<&CompiledTerm> = Vec::new();
        let mut idx = 0;

        // Seed traversal stack from `context_stack` for relative paths.
        if !path.is_absolute() {
            if let Some(ctx_ids) = context_stack {
                // Push each ancestor term in schema-root-to-parent order.
                for &id in ctx_ids {
                    if let Some(t) = self.get_term(id) {
                        stack.push(t);
                    }
                }
            }
        }
        // When starting at root, strip a leading step matching the root element's local name
        // for absolute paths.
        if stack.is_empty() {
            stack.push(root);
            // Normalize `prefix:root` to bare local name for comparison with step 0.
            let clean_root = root
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&root.name.local_name);
            if path.is_absolute() {
                if let Some(first) = steps.first() {
                    // Consume root step 0 if it matches the schema root element local name;
                    // mismatched root names fall through so child traversal yields zero matches.
                    if first.local_name() == clean_root {
                        idx = 1;
                    }
                }
            }
        }
        // Start cursor at the innermost ancestor in `stack`.
        let mut curr_term = match stack.last() {
            // Unwrap the innermost enclosing term (or root) as initial cursor.
            Some(&t) => t,
            // Defensive guard if `stack` is somehow empty.
            None => return Ok(()),
        };

        // Walk each path step from `curr_term`, tracking ancestor stack depth and validating
        // multiplicity rules at every element transition.
        while idx < steps.len() {
            // Fetch step at `idx` safely without indexing panic.
            let step = match steps.get(idx) {
                Some(s) => s,
                None => break,
            };

            // Self step `.` leaves the current element unchanged and advances `idx`.
            if step.is_self() {
                // Move to the next path step without modifying `stack` or `curr_term`.
                idx = idx.saturating_add(1);
                continue;
            }

            // Upward step `..` pops one element from the stack or fails with `PastRootNavigation`
            // if already at the root of a known context stack.
            if step.is_parent() {
                if stack.len() > 1 {
                    // Pop the current element to move up to its enclosing parent element.
                    let _ = stack.pop();
                } else if context_stack.is_some() {
                    // Attempting `..` when already at the root of a known context stack escapes
                    // the infoset root and is a Schema Definition Error.
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Relative path step '..' navigates past root element",
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::PastRootNavigation));
                }
                if let Some(parent) = stack.last() {
                    // Update `curr_term` to the enclosing parent term.
                    curr_term = *parent;
                    // Emit deprecation warning when the final `..` step resolves to an array.
                    if idx.saturating_add(1) == steps.len() {
                        if let TermKind::Element(ref el) = curr_term.kind {
                            // Unbounded or `maxOccurs > 1` parent element triggers the warning.
                            if el.max_occurs.is_none() || el.max_occurs > Some(1) {
                                let w = String::from(
                                    "Schema Definition Warning: deprecatedLastUpStepToResolveToArray: Last upward path step '..' resolving to an array is deprecated.",
                                );
                                // Deduplicate against warnings already buffered for this pass.
                                if !warnings.contains(&w) {
                                    warnings.push(w);
                                }
                            }
                        }
                    }
                }
                // Advance past the `..` step.
                idx = idx.saturating_add(1);
                continue;
            }

            let target_name = step.local_name();
            // Collect all direct child element terms matching `step` under `curr_term`, descending
            // through model groups and complex types while guarding cycles via `visited`.
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            super::path_match::collect_direct_child_element_ids(
                // Full compiled term table.
                self.terms(),
                // Current enclosing element/group ID.
                curr_term.id,
                // Current location path step to match.
                step,
                // Active `(prefix, uri)` bindings for QName/prefix resolution.
                in_scope_namespaces,
                // Unqualified path step policy configured for the schema.
                self.unqualified_path_step_policy(),
                // Descend into `curr_term`'s complex type definition.
                true,
                &mut visited,
                &mut match_ids,
            );
            // Resolve matched `NodeId`s to `&CompiledTerm` references.
            let matches: Vec<&CompiledTerm> = match_ids
                .iter()
                .filter_map(|&id| self.get_term(id))
                .collect();
            if matches.is_empty() {
                // Stop quietly if no static child term matches (unresolved paths are handled at
                // runtime or by dedicated step checks).
                break;
            }

            // Compute occurrence capabilities across all matched candidate elements:
            // - `has_array`: unbounded or `maxOccurs > 1`
            let has_array = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    // True array cardinality: unbounded or maxOccurs > 1.
                    el.max_occurs.is_none() || el.max_occurs > Some(1)
                } else {
                    false
                }
            });
            // Optional elements (`minOccurs="0"`) are indexable with `[1]` in DFDL in addition to
            // true arrays.
            let has_indexable = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    // Indexable if array or optional (`min_occurs == 0`).
                    el.max_occurs.is_none() || el.max_occurs > Some(1) || el.min_occurs == 0
                } else {
                    false
                }
            });
            // - `has_scalar`: any element with `maxOccurs == 1` (required or optional)
            let has_scalar = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    // Single-occurrence cap (`maxOccurs="1"`).
                    el.max_occurs == Some(1)
                } else {
                    false
                }
            });
            // A step is considered indexed/predicated when either an integer index or a boolean
            // predicate expression was parsed onto the step.
            let has_predicate = step.index_predicate.is_some() || step.predicate_expr.is_some();
            // Check ambiguity *before* the general unindexed-array error so mixed scalar/array
            // wildcards or choice branches produce the more specific ambiguity diagnostic.
            if has_array && has_scalar && !has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Path step is ambiguous: '{}' can be to an array or a non-array element depending on context",
                    target_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            // Reject query-style unindexed references to array elements (`DFDL 1.0 §18.4`).
            if has_array && !has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Query-style paths not supported. Path step '{}' references array element without an index predicate",
                    target_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            // Reject index predicates applied to non-indexable required scalar elements (`1..1`).
            if !has_indexable && has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Indexing is only allowed on arrays. Path '{}' (step '{}' is not an array)",
                    path,
                    step.to_segment_string()
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            // Warn when an unindexed step matches multiple distinct non-array elements (e.g.,
            // a wildcard `*` or same-named elements across choice branches).
            if matches.len() > 1 && !has_predicate {
                let w = alloc::format!(
                    "Schema Definition Warning: query-style path expression: step '{}' matches multiple elements",
                    target_name
                );
                // Deduplicate warning before recording.
                if !warnings.contains(&w) {
                    warnings.push(w);
                }
            }

            // Descend into the first matching child element for subsequent steps.
            if let Some(&found) = matches.first() {
                // Push matched child so subsequent `..` steps can unwind back to `curr_term`.
                stack.push(found);
                curr_term = found;
            }
            // Advance to the next step in the location path.
            idx = idx.saturating_add(1);
        }
        Ok(())
    }
}
