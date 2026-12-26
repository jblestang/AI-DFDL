//! AST-level query-style path and `occursCount` expression checks.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ir::properties::DfdlProp;
use crate::ir::schema::{CompiledSchema, CompiledType, TermKind};
use dfdl_infoset::value::DfdlValue;
use dfdl_sir::common::{NodeId, TestKind};
use dfdl_sir::semantic::expr_plan::{unwrap_trace_ast, ExprOrigin};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::PathTargetResolution;

impl CompiledSchema {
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
    pub(super) fn validate_occurs_count_ast(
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
                        return Err(DFDLError::sde(
                            dfdl_types::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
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
                        return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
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
    pub(super) fn collect_ambiguous_count_targets(
        &self,
        semantic: &dfdl_sir::semantic::SemanticSchema,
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
                    let ivc_ns =
                        semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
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
                                self.collect_count_targets_in_ast(
                                    ast, ctx_stack, ivc_ns, &mut seen,
                                );
                            }
                        }
                        // Plain literal values contain no expressions.
                        DfdlProp::Constant(_) => {}
                    }
                }
                // Scan `dfdl:outputValueCalc` for `fn:count(...)` calls.
                if let Some(ref prop) = term.properties.output_value_calc_prop {
                    let ovc_ns =
                        semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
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
                                self.collect_count_targets_in_ast(
                                    ast, ctx_stack, ovc_ns, &mut seen,
                                );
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
                let is_xpath =
                    dfdl_core::expr::fn_signatures::resolve_fn_uri(name, in_scope_namespaces)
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
                self.collect_count_targets_in_ast(
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                    seen,
                );
                self.collect_count_targets_in_ast(
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                    seen,
                );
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
    pub(super) fn check_ast_query_paths(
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
                                match (infer_static_expr_type(left), infer_static_expr_type(right))
                                {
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
                                match (infer_static_expr_type(left), infer_static_expr_type(right))
                                {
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
                        dfdl_core::expr::ExprAst::FnCall { name, .. } => {
                            match name.local_name.as_str() {
                                // String-producing XPath functions.
                                "concat" | "string" | "substring" | "substring-before"
                                | "substring-after" => Some("String"),
                                // Floating-point constructor functions.
                                "double" | "float" => Some("Double"),
                                // Other functions may return polymorphic or unknown types.
                                _ => None,
                            }
                        }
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
                        return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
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
                    return Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::InvalidCalendarConfig,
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
                            dfdl_core::expr::fn_signatures::format_fn_display_name(name, ns);
                        // Build arity mismatch Schema Definition Error message.
                        let msg = dfdl_core::expr::fn_signatures::format_arity_error(
                            &display, min_args, max_args,
                        );
                        return Err(DFDLError::sde(dfdl_types::SdeKind::General, &msg));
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
                    if let Some(dfdl_core::expr::ExprAst::Literal(
                        dfdl_infoset::DfdlValue::String(units),
                    )) = args.get(1)
                    {
                        // `"characters"` is recognized by DFDL but not yet supported in `dfdl-core`.
                        if units.eq_ignore_ascii_case("characters") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:{} lengthUnits 'characters' is not yet supported",
                                local
                            );
                            return Err(DFDLError::sde(dfdl_types::SdeKind::General, &msg));
                        }
                        // Reject any unrecognized `lengthUnits` value (case-insensitive check).
                        if !units.eq_ignore_ascii_case("bits")
                            && !units.eq_ignore_ascii_case("bytes")
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Unknown value for lengthUnits property: '{}'",
                                units
                            );
                            return Err(DFDLError::sde(
                                dfdl_types::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                }

                // Numeric rounding/abs functions require numeric arguments; reject paths that
                // statically resolve to an `xs:hexBinary` element.
                if is_xpath
                    && matches!(
                        local,
                        "ceiling" | "floor" | "round" | "abs" | "round-half-to-even"
                    )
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
                                    return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidPropertyValue,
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
                                        return Err(DFDLError::sde(
                                            dfdl_types::SdeKind::InvalidPropertyValue,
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
                                                        alloc::format!(
                                                            "{{{}}}{}",
                                                            ns.as_str(),
                                                            clean
                                                        )
                                                    }
                                                } else {
                                                    // No-namespace element uses raw step target.
                                                    alloc::string::ToString::to_string(
                                                        st.raw_target(),
                                                    )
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
                                        return Err(DFDLError::sde(
                                            dfdl_types::SdeKind::ExpressionSyntax,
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
}
