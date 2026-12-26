//! Schema-aware length/count target validation and query-style path resolution.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ir::schema::{CompiledSchema, CompiledTerm, TermKind};
use dfdl_sir::common::NodeId;
use dfdl_sir::semantic::expr_plan::unwrap_trace_ast;
use dfdl_types::error::{DFDLError, DFDLResult};

use super::PathTargetResolution;

impl CompiledSchema {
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
    pub(super) fn validate_length_fn_target(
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
                            return Err(DFDLError::sde(
                                dfdl_types::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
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
                Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg))
            }
            _ => {
                // Reject non-path expressions (e.g., `FnCall`, `Binary`, `Unary`, `Variable`).
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:{} Expected a path expression, not xs:string",
                    fn_local
                );
                Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg))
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
    pub(super) fn validate_count_arg(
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
                let mult_summary = count_mults
                    .get(&key)
                    .copied()
                    .unwrap_or((false, false, false));
                // Reject globally ambiguous `fn:count` paths that resolve to both array and
                // non-array targets across different schema contexts (`mult_summary.2` = array,
                // `mult_summary.0` = required scalar, `mult_summary.1` = optional).
                if mult_summary.2 && (mult_summary.0 || mult_summary.1) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Path step '{}' is ambiguous: can be an array or a non-array element",
                        step_raw
                    );
                    return Err(DFDLError::sde(dfdl_types::SdeKind::General, &msg));
                }
                match self.resolve_path_target_from(path, context_stack, in_scope_namespaces) {
                    // Reject absolute paths whose leading step does not match the schema root.
                    PathTargetResolution::MissingRootStep(missing) => {
                        let msg = alloc::format!(
                            "Schema Definition Error: No element corresponding to step {} found",
                            missing
                        );
                        Err(DFDLError::sde(
                            dfdl_types::SdeKind::InvalidPropertyValue,
                            &msg,
                        ))
                    }
                    PathTargetResolution::Resolved {
                        matches,
                        has_predicate,
                    } => {
                        // A step with `[idx]` selects at most one node, which is not an array.
                        if has_predicate {
                            return Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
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
                            return Err(DFDLError::sde(dfdl_types::SdeKind::General, &msg));
                        }
                        // Reject required scalar targets when neither locally nor globally optional.
                        // Checking `!mult_summary.1` allows shared paths that are optional (`0..1`)
                        // in another context when they are not mixed with arrays.
                        if !has_array && !has_optional && !mult_summary.1 {
                            return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidPropertyValue,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                        // Warn on deprecated trailing `..` step resolving to an array parent.
                        if has_array && path.last_step().is_some_and(|s| s.is_parent()) {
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
                    let is_strict_array = |p: &dfdl_core::expr::path::InfosetPath| -> Option<bool> {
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
                            return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidPropertyValue,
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
            _ => Err(DFDLError::sde_static(
                dfdl_types::SdeKind::ExpressionSyntax,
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
    pub(super) fn resolve_path_target_from<'a>(
        &'a self,
        path: &dfdl_core::expr::path::InfosetPath,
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
            crate::ir::path_match::collect_direct_child_element_ids(
                &crate::ir::path_match::ChildElementQuery {
                    terms: self.terms(),
                    step,
                    in_scope_namespaces,
                    policy: self.unqualified_path_step_policy(),
                },
                curr_term.id,
                true,
                &mut visited,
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
    pub(in crate::ir) fn check_path_for_query_style(
        &self,
        path: &dfdl_core::expr::path::InfosetPath,
    ) -> DFDLResult<()> {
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
    pub(super) fn check_path_for_query_style_from(
        &self,
        path: &dfdl_core::expr::path::InfosetPath,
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
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::ExpressionSyntax,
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
                    return Err(DFDLError::sde_static(dfdl_types::SdeKind::PastRootNavigation,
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
            crate::ir::path_match::collect_direct_child_element_ids(
                &crate::ir::path_match::ChildElementQuery {
                    terms: self.terms(),
                    step,
                    in_scope_namespaces,
                    policy: self.unqualified_path_step_policy(),
                },
                curr_term.id,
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
                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
            }
            // Reject query-style unindexed references to array elements (`DFDL 1.0 §18.4`).
            if has_array && !has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Query-style paths not supported. Path step '{}' references array element without an index predicate",
                    target_name
                );
                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
            }
            // Reject index predicates applied to non-indexable required scalar elements (`1..1`).
            if !has_indexable && has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Indexing is only allowed on arrays. Path '{}' (step '{}' is not an array)",
                    path,
                    step.to_segment_string()
                );
                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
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
