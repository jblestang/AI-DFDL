//! Lowering XSD AST terms to `CompiledSchema` IR.
//!
//! This module orchestrates the schema compilation phase that validates parsed
//! XSD/DFDL AST structures (`XsdSchema`), resolves top-level formats, variables,
//! and root element declarations, and lowers the reachable component graph into
//! flat, indexed `CompiledSchema` IR terms via `SchemaBuilder`.
//!
//! # Architecture & Submodules
//!
//! Lowering is subdivided into modular passes:
//! - `validation`: Post-parse semantic and polymorphic model group validations.
//! - `element`: Lowering XSD element declarations, simple types, and complex types.
//! - `groups`: Lowering sequence, choice, and named model group references.
//! - `helpers`: Property evaluation, type coercion, and runtime layer registries.
//!
//! ```text
//! XsdSchema
//!   ├── Phase 1: AST semantic checks (enumerations, polymorphic groups, choice cos)
//!   ├── Phase 2: Format validation (global_format, defined_formats, doc_formats)
//!   ├── Phase 3: Variable registration + fixed-point defaultValue evaluation
//!   ├── Phase 4: Root element selection ({}local / {ns}local / pfx:local / local)
//!   ├── Phase 5: Reachable var-ref checks, duplicate-def prioritization, root checks
//!   ├── Phase 6: Recursive term lowering via LowerRecursionState -> SchemaBuilder
//!   ├── Phase 7: unqualifiedPathStepPolicy resolution & Daffodil compatibility
//!   └── Phase 8: Resource limits, unused-component warnings, SchemaBuilder::build()
//!         └── CompiledSchema
//! ```
//!
//! # Key Invariants
//!
//! - **Format & variable validation precedes term lowering**: Illegal
//!   `dfdl:inputValueCalc`/`dfdl:outputValueCalc` placements inside `dfdl:format`,
//!   circular `dfdl:defineFormat` chains, and unresolvable or cyclic
//!   `dfdl:defineVariable` default expressions fail early with `SchemaDefinition`
//!   errors before any IR terms are constructed.
//! - **Variable read-state reset**: Evaluating a `defineVariable` default that
//!   reads an earlier variable marks the target variable as `VariableState::Read`
//!   during compilation; Phase 3c resets those compile-time reads back to
//!   `VariableState::ReadDefault` so runtime `dfdl:setVariable` validation is not
//!   falsely rejected.
//! - **Bounded recursion**: `LowerRecursionState` maintains active stacks of
//!   groups, complex types, and element references so cyclic declarations fail
//!   deterministically with Schema Definition Errors instead of overflowing the stack.
//! - **Root-scoped diagnostics**: When an explicit `target_root` is provided,
//!   errors in unused `defineFormat` blocks or unreachable duplicate definitions
//!   are deferred unless they represent structural cycles or reach the active root,
//!   while unused component expression warnings are collected post-lowering.
//! - **Warning preservation across failure**: `lower_schema_to_ir_with_root_and_warnings`
//!   snapshots and merges non-suppressed AST and builder warnings even if
//!   `SchemaBuilder::build` fails, stripping warnings already embedded in the error.
//!
//! # Root Element Resolution & Path Step Policy
//!
//! When `target_root` is provided, root lookup resolves in strict precedence:
//! 1. `{}local`: Matches only global elements with `namespace == None`.
//! 2. `{ns}local`: Matches exact `(namespace, local_name)` in Clark notation.
//! 3. `pfx:local`: Resolves `pfx` via the innermost binding in
//!    `schema.global_format.in_scope_namespaces()` (`rfind`), falling back to
//!    `QName::matches` if unbound.
//! 4. Unprefixed `local`: Prefers `QName::matches` in `targetNamespace`, then
//!    `QName::matches` in any namespace, then `local_name` in `targetNamespace`,
//!    and finally `local_name` in any namespace.
//!
//! When `target_root` is `None`, lowering picks the first global element in
//! `targetNamespace`, or `top_level_elements.first()` otherwise.
//!
//! For `unqualifiedPathStepPolicy`, an explicit `dfdl:unqualifiedPathStepPolicy`
//! property on the resolved global format takes precedence; otherwise, if the
//! compiler policy was not explicitly overridden from `NoNamespace` and the schema
//! declares a `targetNamespace` or default namespace binding, it promotes to
//! `PreferDefaultNamespace` for Apache Daffodil compatibility.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL Syntax Basics)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Annotations)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Component Model)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (DFDL Schema Validation)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Unordered Sequences)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Path Expressions & Step Evaluation)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::CompiledSchema;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdSchema;

/// Element declaration, simple-type, and complex-type IR lowering.
pub mod element;
/// Sequence, choice, and named model group IR lowering.
pub mod groups;
/// Shared property resolution, default-value parsing, and layer lookup helpers.
pub mod helpers;
/// Pre-lowering AST validations for enumerations, choices, and expressions.
pub mod validation;

/// Re-exports layer-name validation used by external schema diagnostics and runtime dispatch.
pub use helpers::is_known_layer;
/// Crate-internal helper to parse a DFDL `defaultValue` / `fixed` literal or constant expression.
#[cfg(test)]
pub(crate) use helpers::parse_default_value;

/// Tracks active declarations during IR lowering so recursive `group`,
/// `complexType`, and `<xs:element ref>` chains fail with SDE instead of diverging.
///
/// Each stack stores `(namespace, local_name)` pairs pushed upon entering a
/// named declaration and popped upon exit, enabling O(depth) cycle detection
/// while still permitting repeated non-cyclic references in sibling branches.
///
/// # Invariants
///
/// - Every `push` performed by `element` or `groups` lowering MUST be paired with
///   a matching `pop` on all return paths (including early `?` error exits where
///   applicable, or via stack unwinding on error).
/// - Sibling branches (e.g., two elements in a sequence sharing the same named
///   `complexType` or `group`) are allowed because the first branch pops its key
///   before the second branch enters.
#[derive(Default)]
pub(in crate::compiler::lower) struct LowerRecursionState {
    /// Stack of `(target_namespace, local_name)` pairs for `<xs:group>` definitions
    /// currently being expanded.
    pub active_groups: Vec<(Option<String>, String)>,
    /// Stack of `(target_namespace, local_name)` pairs for `<xs:complexType>`
    /// definitions currently being lowered.
    pub active_complex_types: Vec<(Option<String>, String)>,
    /// Stack of `(target_namespace, local_name)` pairs for `<xs:element ref="...">`
    /// declarations currently being resolved.
    pub active_element_refs: Vec<(Option<String>, String)>,
}

impl SchemaCompiler<'_> {
    /// Lowers a parsed `XsdSchema` into a `CompiledSchema` IR, propagating compiler
    /// and schema-level warnings even when compilation fails.
    ///
    /// Creates a fresh `SchemaBuilder` and delegates to
    /// `lower_schema_to_ir_with_builder`. On error, any non-suppressed warnings
    /// accumulated on `schema` or `builder` are appended to `out_warnings` without
    /// duplicates, excluding messages already embedded in the returned error text.
    ///
    /// # Arguments
    ///
    /// - `schema`: Parsed XSD/DFDL AST to compile.
    /// - `target_root`: Optional explicit root element name (supports `local`,
    ///   `pfx:local`, `{ns}local`, and `{}local` no-namespace Clark syntax).
    /// - `out_warnings`: Output buffer populated with non-suppressed warnings if
    ///   lowering fails.
    ///
    /// # Returns
    ///
    /// The finalized `CompiledSchema` on success.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (typically `DFDLErrorKind::SchemaDefinition`) if
    /// AST validation, format resolution, variable default evaluation, root lookup,
    /// or `SchemaBuilder::build` fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    pub(crate) fn lower_schema_to_ir_with_root_and_warnings(
        &self,
        schema: &XsdSchema,
        target_root: Option<&str>,
        out_warnings: &mut Vec<String>,
    ) -> DFDLResult<CompiledSchema> {
        // Initialize an empty IR builder for this compilation pass.
        let mut builder = SchemaBuilder::new();
        let res = self.lower_schema_to_ir_with_builder(schema, target_root, &mut builder);
        // On failure, surface any non-suppressed warnings captured prior to the abort.
        if let Err(err) = res {
            // Merge AST-phase warnings first, filtering suppressed and duplicate entries.
            for w in &schema.warnings {
                if !self.is_warning_suppressed(w) && !out_warnings.contains(w) {
                    out_warnings.push(w.clone());
                }
            }
            // Merge IR-builder warnings accumulated before the failing step.
            for w in &builder.warnings {
                if !self.is_warning_suppressed(w) && !out_warnings.contains(w) {
                    out_warnings.push(w.clone());
                }
            }
            // Avoid echoing a warning separately when the error itself already contains it
            // (for example, an escalated warning).
            let err_str = alloc::format!("{}", err);
            out_warnings.retain(|w| w.as_str() != err_str && !err_str.contains(w.as_str()));
            return Err(err);
        }
        res
    }

    /// Executes the full multi-phase lowering pipeline from `XsdSchema` into
    /// `CompiledSchema` using the supplied `SchemaBuilder`.
    ///
    /// Performs pre-lowering AST checks, validates `dfdl:format` / `dfdl:defineFormat`
    /// annotations, registers and resolves `dfdl:defineVariable` defaults via
    /// fixed-point iteration, resolves the root global element declaration, lowers
    /// the reachable term tree, applies path-step policies and resource limits, and
    /// finalizes the IR via `SchemaBuilder::build`.
    ///
    /// # Arguments
    ///
    /// - `schema`: Parsed XSD/DFDL AST containing declarations, formats, and variables.
    /// - `target_root`: Optional explicit root element selector overriding default
    ///   first-element selection.
    /// - `builder`: Mutable `SchemaBuilder` accumulating variables, terms, limits,
    ///   and diagnostics.
    ///
    /// # Returns
    ///
    /// A validated `CompiledSchema` ready for static expression compilation and parsing.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on:
    /// - Invalid simple-type enumeration subsets or polymorphic group expressions.
    /// - `inputValueCalc`/`outputValueCalc` placed in `global_format`, `defined_formats`,
    ///   or `doc_formats`.
    /// - Circular `dfdl:defineFormat` chains or invalid property entity escapes.
    /// - Unset, circular, undefined, or unconvertible `dfdl:defineVariable` defaults.
    /// - Missing or invalid `target_root`, reachable duplicate definitions, or
    ///   `choiceBranchKey`/`choiceBranchKeyRanges` on the global root element.
    /// - Any recursive lowering or `SchemaBuilder::build` validation failure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Annotation Placement)
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:format` & `dfdl:defineFormat`)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:defineVariable`)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` / `dfdl:outputValueCalc`)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (XPath Expression Evaluation)
    fn lower_schema_to_ir_with_builder(
        &self,
        schema: &XsdSchema,
        target_root: Option<&str>,
        builder: &mut SchemaBuilder,
    ) -> DFDLResult<CompiledSchema> {
        // Phase 1: Run cross-component XSD/DFDL AST validations before lowering terms.
        // Verify simple-type restriction enumerations remain subsets of base restrictions.
        Self::validate_simple_type_enumeration_subsets(schema)?;
        // Verify polymorphic model-group expressions (e.g. choiceDispatchKey / occursCount).
        self.validate_polymorphic_group_expressions(schema)?;
        // Verify choice branch particle consistency (COS-equivalent structural rules).
        Self::validate_all_choices_cos_consistent(schema)?;

        // Phase 2: Reject calculated-value properties on schema-level default formats;
        // DFDL §7.2 / §17 restrict inputValueCalc and outputValueCalc to elements.
        if schema
            .global_format
            .get_property("inputValueCalc")
            .is_some()
            || schema
                .global_format
                .get_property("outputValueCalc")
                .is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::NonScopingProperty,
                "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
            ));
        }
        // Under `StrictDfdl10`, reject non-scoping properties on `<dfdl:format>` / `<dfdl:defineFormat>` (`AUD-H10`).
        let is_strict = matches!(
            self.missing_property_policy,
            crate::MissingPropertyPolicy::StrictDfdl10
        );
        let check_non_scoping =
            |store: &dfdl_hir::properties::PropertyStore, where_lbl: &str| -> DFDLResult<()> {
                if !is_strict {
                    return Ok(());
                }
                for prop in [
                    "length",
                    "lengthPattern",
                    "prefixLengthType",
                    "occursCount",
                    "occursStopValue",
                    "choiceLength",
                    "choiceDispatchKey",
                    "choiceBranchKey",
                    "hiddenGroupRef",
                ] {
                    if store.get_property(prop).is_some() {
                        let msg = alloc::format!(
                        "Schema Definition Error: Non-scoping property '{}' is not allowed in {}",
                        prop, where_lbl
                    );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::NonScopingProperty, &msg));
                    }
                }
                Ok(())
            };
        check_non_scoping(&schema.global_format, "dfdl:format")?;
        // Under `StrictDfdl10`, reject non-scoping properties on `<dfdl:format>` (schema defaults).
        // `<dfdl:defineFormat>` may carry element-scoped properties when applied via `dfdl:ref` (`AUD-H10`).
        for (idx, (_, fmt)) in schema.defined_formats.iter().enumerate() {
            // Disallow inputValueCalc/outputValueCalc inside named format definitions too.
            if fmt.get_property("inputValueCalc").is_some()
                || fmt.get_property("outputValueCalc").is_some()
            {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::NonScopingProperty,
                    "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
                ));
            }
            // Probe `ref` resolution on a scratch copy so cyclic chains are caught early
            // without mutating `schema.defined_formats`.
            let mut probe = fmt.clone();
            let mut visited = alloc::vec![idx];
            if let Err(err) =
                self.resolve_ref_formats_bounded(&mut probe, &schema.defined_formats, &mut visited)
            {
                // When an explicit root is requested, only fail immediately on circular
                // defineFormat chains or when compiling the whole schema (no target_root),
                // deferring missing-ref errors in unused format definitions.
                if target_root.is_none()
                    || err.code == Some(dfdl_core::DFDLErrorCode::CircularDefineFormat)
                {
                    return Err(err);
                }
            }
        }
        // Validate DFDL character-entity syntax in the schema-level format and per-doc formats.
        schema.global_format.validate_property_entities()?;
        // Each imported/included schema document may carry its own `doc_formats` scope;
        // enforce the same `inputValueCalc`/`outputValueCalc` prohibition, entity checks,
        // and post-merge `dfdl:ref` resolution now that all `defined_formats` are merged.
        for (_, doc_fmt) in &schema.doc_formats {
            check_non_scoping(doc_fmt, "dfdl:format")?;
            if doc_fmt.get_property("inputValueCalc").is_some()
                || doc_fmt.get_property("outputValueCalc").is_some()
            {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::NonScopingProperty,
                    "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
                ));
            }
            doc_fmt.validate_property_entities()?;
            if doc_fmt.get_property("ref").is_some() {
                let mut probe = doc_fmt.clone();
                if let Err(err) = self.resolve_ref_formats(&mut probe, &schema.defined_formats) {
                    if target_root.is_none()
                        || err.code == Some(dfdl_core::DFDLErrorCode::CircularDefineFormat)
                    {
                        return Err(err);
                    }
                }
            }
        }

        // Phase 3a: Pre-register all `dfdl:defineVariable` declarations with `None`
        // defaults so expressions referencing later variables can locate their definitions.
        for var_def in &schema.defined_variables {
            builder.define_variable_full(
                var_def.name.clone(),
                var_def.var_type,
                None,
                var_def.direction,
                var_def.external,
            );
        }

        // Phase 3b: Resolve variable `defaultValue` literals and expressions using bounded
        // fixed-point passes (at most `N + 1` iterations for `N` variables).
        // Each slot tracks whether `defined_variables[i]` has already been evaluated.
        let mut resolved_defaults: Vec<Option<DfdlValue>> =
            alloc::vec![None; schema.defined_variables.len()];
        // An acyclic chain of `N` variables converges in at most `N` passes; `+ 1` ensures
        // we always execute at least once and terminate cleanly even when `N == 0`.
        let max_passes = schema.defined_variables.len().saturating_add(1);
        for _ in 0..max_passes {
            let mut progress = false;
            for (i, var_def) in schema.defined_variables.iter().enumerate() {
                // Skip variables whose default value was already resolved in an earlier pass.
                if resolved_defaults
                    .get(i)
                    .and_then(|opt| opt.as_ref())
                    .is_some()
                {
                    continue;
                }
                if let Some(ref def_str) = var_def.default_value {
                    // Attempt evaluation against the current `variable_map`; returns `None`
                    // if a referenced dependency has not been resolved yet or fails coercion.
                    if let Some(val) = helpers::parse_default_value_with_namespaces(
                        def_str,
                        var_def.var_type,
                        Some(&builder.variable_map),
                        &var_def.namespaces,
                    ) {
                        // Overwrite the pre-registered variable entry with its concrete default.
                        builder.define_variable_full(
                            var_def.name.clone(),
                            var_def.var_type,
                            Some(val.clone()),
                            var_def.direction,
                            var_def.external,
                        );
                        if let Some(slot) = resolved_defaults.get_mut(i) {
                            *slot = Some(val);
                        }
                        progress = true;
                    }
                }
            }
            // Stop once a pass makes no further progress (either all resolved or stuck).
            if !progress {
                break;
            }
        }

        // Phase 3c: Evaluating a variable default that reads another variable transitions
        // that target variable to `VariableState::Read`. Reset those compile-time reads to
        // `ReadDefault` so runtime `setVariable` / read-state checks behave per DFDL §7.4.
        for v in &mut builder.variable_map.variables {
            if v.state.get() == dfdl_core::expr::variables::VariableState::Read {
                v.state
                    .set(dfdl_core::expr::variables::VariableState::ReadDefault);
                // Keep the top frame of `instance_stack` synchronized with `v.state`.
                if let Some((_, top_state)) = v.instance_stack.last_mut() {
                    top_state.set(dfdl_core::expr::variables::VariableState::ReadDefault);
                }
            }
        }

        /// Recursively collects all `$var` references appearing anywhere in `ast`.
        ///
        /// Used during post-fixed-point variable diagnostics to build the dependency
        /// graph for unresolved `defaultValue` expressions.
        ///
        /// # Arguments
        ///
        /// - `ast`: Parsed DFDL/XPath expression AST node to traverse.
        /// - `out`: Accumulator receiving every `QName` from `ExprAst::Variable` nodes
        ///   in left-to-right traversal order (duplicates preserved).
        ///
        /// # Edge Cases
        ///
        /// - Path steps (`ExprAst::Path`) and literal expressions cannot reference
        ///   variables directly and therefore contribute no entries to `out`.
        fn collect_expr_vars(ast: &dfdl_core::expr::ExprAst, out: &mut Vec<QName>) {
            match ast {
                // Leaf variable reference `$pfx:name` or `$name`.
                dfdl_core::expr::ExprAst::Variable(q) => out.push(q.clone()),
                // Conditional `if (cond) then then_expr else else_expr`.
                dfdl_core::expr::ExprAst::IfThenElse {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    collect_expr_vars(cond, out);
                    collect_expr_vars(then_expr, out);
                    collect_expr_vars(else_expr, out);
                }
                // Unary prefix operators (`+`, `-`, etc.).
                dfdl_core::expr::ExprAst::Unary { expr, .. } => collect_expr_vars(expr, out),
                // Binary arithmetic, comparison, and boolean operators.
                dfdl_core::expr::ExprAst::Binary { left, right, .. } => {
                    collect_expr_vars(left, out);
                    collect_expr_vars(right, out);
                }
                // Function calls may reference variables in any argument position.
                dfdl_core::expr::ExprAst::FnCall { args, .. } => {
                    for a in args {
                        collect_expr_vars(a, out);
                    }
                }
                // Recurse into path step predicate expressions (e.g. `../arr[$undef]`, `AUD-08`).
                dfdl_core::expr::ExprAst::Path(path) => {
                    for step in path.steps() {
                        if let Some(ref pred_src) = step.predicate_expr {
                            if let Ok(pred_ast) = dfdl_core::expr::parse_expr(pred_src) {
                                collect_expr_vars(&pred_ast, out);
                            }
                        }
                    }
                }
                // Literals do not introduce variable dependencies.
                _ => {}
            }
        }
        /// Resolves a variable `QName` reference to its 0-based index in
        /// `schema.defined_variables`, or `None` if no matching variable exists.
        ///
        /// Uses the innermost matching prefix (or default namespace when unprefixed)
        /// from `schema.global_format.in_scope_namespaces()` before falling back to
        /// `q.namespace`.
        ///
        /// # Arguments
        ///
        /// - `q`: Variable `QName` extracted from an `ExprAst::Variable` node.
        /// - `schema`: Parsed schema containing `global_format` namespace bindings and
        ///   `defined_variables`.
        ///
        /// # Returns
        ///
        /// `Some(index)` (0-based into `schema.defined_variables`) on match, or `None`.
        ///
        /// # Edge Cases
        ///
        /// - Uses `.rfind(...)` on `in_scope_namespaces()` so inner shadowed prefix
        ///   declarations win over outer schema bindings.
        /// - Variables declared with `namespace: None` only match unprefixed references
        ///   when no default namespace binding is active.
        fn resolve_var_index(
            q: &QName,
            local_ns: &[(String, String)],
            schema: &XsdSchema,
        ) -> Option<usize> {
            // Prefer the defining variable's own in-scope namespaces (imported schemas),
            // then fall back to root schema namespaces (`AUD-08`).
            let resolved_ns = if let Some(ref pfx) = q.prefix {
                local_ns
                    .iter()
                    .rfind(|(p, _)| p == pfx)
                    .or_else(|| {
                        schema
                            .global_format
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(p, _)| p == pfx)
                    })
                    .map(|(_, uri)| uri.as_str())
                    .or(q.namespace.as_deref())
            } else {
                // Unprefixed variable names inherit any explicit `q.namespace`, or else the
                // innermost default (`""` prefix) namespace binding if declared.
                q.namespace
                    .as_deref()
                    .or_else(|| {
                        local_ns
                            .iter()
                            .rfind(|(p, _)| p.is_empty())
                            .map(|(_, uri)| uri.as_str())
                    })
                    .or_else(|| {
                        schema
                            .global_format
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(p, _)| p.is_empty())
                            .map(|(_, uri)| uri.as_str())
                    })
            };
            // Match both namespace URI (or lack thereof) and local name.
            if let Some(ns) = resolved_ns {
                schema.defined_variables.iter().position(|v| {
                    v.name.local_name == q.local_name && v.name.namespace.as_deref() == Some(ns)
                })
            } else {
                schema
                    .defined_variables
                    .iter()
                    .position(|v| v.name.local_name == q.local_name && v.name.namespace.is_none())
                    .or_else(|| {
                        // Match `dfdl-expression::lookup_variable` fallback: when no default xmlns
                        // is declared, unprefixed variable references fall back to schema tns (`AUD-C02`).
                        let tns = schema.target_namespace.as_deref()?;
                        schema.defined_variables.iter().position(|v| {
                            v.name.local_name == q.local_name
                                && v.name.namespace.as_deref() == Some(tns)
                        })
                    })
            }
        }
        /// Failure mode discovered while walking `dfdl:defineVariable` default dependencies.
        #[derive(Clone, Copy)]
        enum DepFailure<'a> {
            /// A referenced upstream variable has no `defaultValue` at all; carries the
            /// borrowed local name of that unset variable.
            Unset(&'a str),
            /// A cycle exists in the `defaultValue` reference graph.
            Circular,
        }
        /// Performs DFS cycle and unset-dependency detection on `schema.defined_variables[var_idx]`.
        ///
        /// Returns `Ok(Some(DepFailure))` for unset or circular dependencies, `Ok(None)` if
        /// the subgraph is acyclic and all dependencies specify a `defaultValue`, or `Err` on
        /// malformed expression syntax or undefined variable references.
        ///
        /// # Arguments
        ///
        /// - `var_idx`: 0-based index into `schema.defined_variables` to inspect.
        /// - `schema`: Parsed schema owning variable definitions and namespace bindings.
        /// - `visiting`: Active DFS ancestor stack of variable indices (grey nodes).
        /// - `done`: Memoized set of already-verified acyclic variable indices (black nodes).
        ///
        /// # Returns
        ///
        /// - `Ok(Some(DepFailure::Unset(name)))` when a dependency lacks `defaultValue`.
        /// - `Ok(Some(DepFailure::Circular))` when a cycle is detected via `visiting`.
        /// - `Ok(None)` when `var_idx` and all transitive dependencies have valid,
        ///   acyclic `defaultValue` declarations.
        ///
        /// # Errors
        ///
        /// Returns `DFDLErrorKind::SchemaDefinition` if `defaultValue` has unterminated
        /// `{` delimiters, invalid XPath expression syntax, or references an undefined `$var`.
        fn inspect_var_dep<'a>(
            var_idx: usize,
            schema: &'a XsdSchema,
            visiting: &mut Vec<usize>,
            done: &mut Vec<usize>,
        ) -> DFDLResult<Option<DepFailure<'a>>> {
            // Active ancestor in the current DFS stack indicates a circular definition.
            if visiting.contains(&var_idx) {
                return Ok(Some(DepFailure::Circular));
            }
            // Already-verified acyclic subgraph can be skipped immediately.
            if done.contains(&var_idx) {
                return Ok(None);
            }
            // Bounds guard: ignore out-of-range indices defensively.
            let Some(var_def) = schema.defined_variables.get(var_idx) else {
                return Ok(None);
            };
            // A dependency without `defaultValue` cannot be read during compile-time default evaluation.
            let Some(ref def_str) = var_def.default_value else {
                return Ok(Some(DepFailure::Unset(var_def.name.local_name.as_str())));
            };
            // Only braced `{ ... }` expressions can reference other variables; literals are leaves.
            let inner = match dfdl_core::expr::PropertySyntax::parse(def_str) {
                dfdl_core::expr::PropertySyntax::Expression(body) => body,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(_) => return Ok(None),
            };
            // Parse the XPath/DFDL expression AST so we can inspect its variable references.
            let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid DFDL expression '{}' in defaultValue of variable '{}': {}",
                    def_str, var_def.name.local_name, e
                );
                DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg)
            })?;
            // Mark `var_idx` as active on the DFS stack before descending into dependencies.
            visiting.push(var_idx);
            let mut deps = Vec::new();
            collect_expr_vars(&ast, &mut deps);
            // Recursively inspect every referenced variable in declaration order.
            for dep in deps {
                let Some(dep_idx) = resolve_var_index(&dep, &var_def.namespaces, schema) else {
                    let msg = alloc::format!(
                        "Schema Definition Error: Undefined variable '{}' referenced in defaultValue of variable '{}'",
                        dep.local_name, var_def.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::UndefinedVariable, &msg));
                };
                if let Some(fail) = inspect_var_dep(dep_idx, schema, visiting, done)? {
                    return Ok(Some(fail));
                }
            }
            // Pop from active DFS path and record as acyclic once all dependencies succeed.
            visiting.pop();
            done.push(var_idx);
            Ok(None)
        }

        // Phase 3d: Diagnose any variable whose `default_value` remained unresolved after
        // the fixed-point loop (missing dependency, cycle, syntax error, or bad coercion).
        // Also retain compiled `default_expr` ASTs for variables whose defaults reference an
        // `external="true"` variable so runtime external overrides propagate lazily (`AUD-H07`).
        type VarDefaultAst = (dfdl_core::expr::ExprAst, Vec<(String, String)>);
        let mut ext_dep_flags: Vec<bool> = alloc::vec![false; schema.defined_variables.len()];
        let mut var_default_asts: Vec<Option<VarDefaultAst>> =
            alloc::vec![None; schema.defined_variables.len()];
        for (i, var_def) in schema.defined_variables.iter().enumerate() {
            if let Some(ref def_str) = var_def.default_value {
                if let dfdl_core::expr::PropertySyntax::Expression(inner) =
                    dfdl_core::expr::PropertySyntax::parse(def_str)
                {
                    if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                        let mut deps = Vec::new();
                        collect_expr_vars(&ast, &mut deps);
                        let touches_ext = deps.iter().any(|dep| {
                            resolve_var_index(dep, &var_def.namespaces, schema)
                                .and_then(|di| schema.defined_variables.get(di))
                                .is_some_and(|dv| dv.external)
                        });
                        if touches_ext {
                            if let Some(f) = ext_dep_flags.get_mut(i) {
                                *f = true;
                            }
                            if let Some(slot) = var_default_asts.get_mut(i) {
                                *slot = Some((ast, var_def.namespaces.clone()));
                            }
                        }
                    }
                }
            }
        }
        // Propagate `ext_dep_flags` transitively across variable default dependencies.
        for _ in 0..schema.defined_variables.len() {
            let mut changed = false;
            for (i, var_def) in schema.defined_variables.iter().enumerate() {
                if ext_dep_flags.get(i).copied().unwrap_or(false) {
                    continue;
                }
                if let Some(ref def_str) = var_def.default_value {
                    if let dfdl_core::expr::PropertySyntax::Expression(inner) =
                        dfdl_core::expr::PropertySyntax::parse(def_str)
                    {
                        if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                            let mut deps = Vec::new();
                            collect_expr_vars(&ast, &mut deps);
                            let touches_ext = deps.iter().any(|dep| {
                                resolve_var_index(dep, &var_def.namespaces, schema)
                                    .and_then(|di| ext_dep_flags.get(di).copied())
                                    .unwrap_or(false)
                            });
                            if touches_ext {
                                if let Some(f) = ext_dep_flags.get_mut(i) {
                                    *f = true;
                                }
                                if let Some(slot) = var_default_asts.get_mut(i) {
                                    *slot = Some((ast, var_def.namespaces.clone()));
                                }
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for (i, var_def) in schema.defined_variables.iter().enumerate() {
            if ext_dep_flags.get(i).copied().unwrap_or(false) {
                if let Some(ast_ns) = var_default_asts.get(i).and_then(|o| o.clone()) {
                    if let Some(idx) = builder.variable_map.find_var_index_by_qname(&var_def.name) {
                        if let Some(v) = builder.variable_map.variables.get_mut(idx) {
                            v.default_expr = Some(ast_ns);
                            v.default_depends_on_external = true;
                        }
                    }
                }
            }
        }
        for (i, var_def) in schema.defined_variables.iter().enumerate() {
            if let Some(ref def_str) = var_def.default_value {
                // Only inspect variables whose default failed to resolve in Phase 3b.
                if resolved_defaults.get(i).is_none_or(|opt| opt.is_none()) {
                    match dfdl_core::expr::PropertySyntax::parse(def_str) {
                        // Braced `{ ... }` expression: run DFS dependency analysis to pinpoint root cause.
                        dfdl_core::expr::PropertySyntax::Expression(_) => {
                            let mut visiting = Vec::new();
                            let mut done = Vec::new();
                            // Classify expression failure as unset upstream var vs circular reference.
                            if let Some(fail) =
                                inspect_var_dep(i, schema, &mut visiting, &mut done)?
                            {
                                match fail {
                                    // An upstream dependency exists but declared no `defaultValue`.
                                    DepFailure::Unset(unset_name) => {
                                        // Allow deferring to runtime when the unset upstream var is
                                        // `external="true"` (`AUD-H07`).
                                        let unset_is_external =
                                            schema.defined_variables.iter().any(|dv| {
                                                dv.external && dv.name.local_name == unset_name
                                            });
                                        if unset_is_external
                                            && ext_dep_flags.get(i).copied().unwrap_or(false)
                                        {
                                            continue;
                                        }
                                        let msg = alloc::format!(
                                            "Runtime Schema Definition Error: Variable '{}' has no value. It was not set, and has no default value.",
                                            unset_name
                                        );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::RuntimeSde,
                                            &msg,
                                        ));
                                    }
                                    // Cyclic dependency chain among `defineVariable` defaults.
                                    DepFailure::Circular => {
                                        let msg = alloc::format!(
                                            "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                                            var_def.name.local_name
                                        );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::CircularReference,
                                            &msg,
                                        ));
                                    }
                                }
                            }
                            // Dependencies existed and were acyclic, so the evaluated result failed type coercion.
                            let msg = alloc::format!(
                                "Schema Definition Error: Unable to convert logical value '{}' to type {:?}",
                                def_str,
                                var_def.var_type
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                        // Unclosed `{` expression delimiter in `defaultValue`.
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        // Static literal value that failed conversion to `var_def.var_type`.
                        dfdl_core::expr::PropertySyntax::Literal(_) => {
                            // Literal string could not be parsed as the declared `var_type`.
                            let msg = alloc::format!(
                                "Schema Definition Error: Unable to convert logical value '{}' to type {:?}",
                                def_str,
                                var_def.var_type
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                    }
                }
            }
        }

        // Phase 4: Resolve the root global `<xs:element>` declaration.
        let main_ns = schema.target_namespace.as_deref();
        let root_elem = if let Some(r_name) = target_root {
            // Match an explicit root strictly against declared global elements; handle explicit
            // `{}local` no-namespace syntax and resolve `pfx:local` against schema bindings.
            if let Some(clean_local) = r_name.strip_prefix("{}") {
                // Explicit empty-braces Clark syntax `{}` selects only no-namespace elements.
                schema
                    .top_level_elements
                    .iter()
                    .find(|e| e.name.local_name == clean_local && e.name.namespace.is_none())
            } else {
                let parsed_r = QName::parse(r_name);
                let clean_r = parsed_r.local_name.as_str();
                // Explicit `{ns}local` Clark notation: require exact namespace URI match.
                if parsed_r.namespace.is_some() {
                    schema.top_level_elements.iter().find(|e| {
                        e.name.local_name == clean_r && e.name.namespace == parsed_r.namespace
                    })
                // Prefixed `pfx:local`: resolve prefix via innermost binding in `global_format`.
                } else if let Some(ref pfx) = parsed_r.prefix {
                    // Use `rfind` so the innermost `xmlns:pfx` declaration shadows outer bindings.
                    let resolved_pfx_ns = schema
                        .global_format
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(p, _)| p == pfx)
                        .map(|(_, u)| u.as_str());
                    if let Some(ns_uri) = resolved_pfx_ns {
                        schema.top_level_elements.iter().find(|e| {
                            e.name.local_name == clean_r
                                && e.name.namespace.as_deref() == Some(ns_uri)
                        })
                    } else {
                        // Prefix was not bound in `global_format`; fall back to `QName::matches`.
                        schema
                            .top_level_elements
                            .iter()
                            .find(|e| e.name.matches(&parsed_r))
                    }
                // Unprefixed `local`: prefer `targetNamespace` match, then any namespace fallback.
                } else {
                    // 1. Exact QName match within `targetNamespace`.
                    schema
                        .top_level_elements
                        .iter()
                        .find(|e| {
                            e.name.matches(&parsed_r) && e.name.namespace.as_deref() == main_ns
                        })
                        // 2. Exact QName match across imported/no-namespace elements.
                        .or_else(|| {
                            schema
                                .top_level_elements
                                .iter()
                                .find(|e| e.name.matches(&parsed_r))
                        })
                        // 3. Local-name match within `targetNamespace` (for bindings where prefix differs).
                        .or_else(|| {
                            schema.top_level_elements.iter().find(|e| {
                                e.name.local_name == clean_r
                                    && e.name.namespace.as_deref() == main_ns
                            })
                        })
                        // 4. Unqualified local-name fallback across all declared global elements.
                        .or_else(|| {
                            schema
                                .top_level_elements
                                .iter()
                                .find(|e| e.name.local_name == clean_r)
                        })
                }
            }
        } else {
            // Without an explicit root, select the first global element in `targetNamespace`
            // (or the first global element overall if none match `targetNamespace`).
            schema
                .top_level_elements
                .iter()
                .find(|e| e.name.namespace.as_deref() == main_ns)
                .or_else(|| schema.top_level_elements.first())
        };
        // Helper closure scanning a complex type's inline model group for disallowed
        // `minOccurs`/`maxOccurs` attributes recorded on `xs:choice` during parsing.
        let find_bad_choice_occurs = |ct_ty: &crate::xsd_ast::XsdType| -> Option<String> {
            /// Recursively inspects an `XsdChoice` and its options for `choice_bad_occurs`.
            ///
            /// # Arguments
            ///
            /// - `c`: Parsed `<xs:choice>` node to check for disallowed occurrence attributes.
            ///
            /// # Returns
            ///
            /// `Some(attr_name)` for the first invalid occurrence attribute found, or `None`.
            fn walk_choice(c: &crate::xsd_ast::XsdChoice) -> Option<String> {
                if let Some(ref bad) = c.properties.meta().choice_bad_occurs {
                    return Some(bad.clone());
                }
                c.options.iter().find_map(walk)
            }
            /// Dispatches model-group traversal over nested `Choice` and `Sequence` terms.
            ///
            /// # Arguments
            ///
            /// - `t`: Nested term inside a complex type's content model.
            ///
            /// # Returns
            ///
            /// `Some(attr_name)` if any nested `<xs:choice>` carries a disallowed occurrence attribute.
            fn walk(t: &crate::xsd_ast::XsdTerm) -> Option<String> {
                match t {
                    crate::xsd_ast::XsdTerm::Choice(c) => walk_choice(c),
                    crate::xsd_ast::XsdTerm::Sequence(s) => s.members.iter().find_map(walk),
                    // Elements and group references are not inline `xs:choice` particles here.
                    _ => None,
                }
            }
            // Inspect top-level inline sequence or choice of the named complex type.
            match ct_ty {
                crate::xsd_ast::XsdType::InlineSequence(s) => s.members.iter().find_map(walk),
                crate::xsd_ast::XsdType::InlineChoice(c) => walk_choice(c),
                _ => None,
            }
        };
        let root_elem = match root_elem {
            Some(e) => e,
            None => {
                // If an explicit root matched a named complexType instead of a global element,
                // still surface any invalid `xs:choice` occurrence attribute inside it first.
                if let Some(r_name) = target_root {
                    let parsed_r = QName::parse(r_name);
                    let clean_r = parsed_r.local_name.as_str();
                    if let Some((_, ct_ty)) = schema
                        .named_complex_types
                        .iter()
                        .find(|(q, _)| q.local_name == clean_r)
                    {
                        if let Some(bad_attr) = find_bad_choice_occurs(ct_ty) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'xs:choice'",
                                bad_attr
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                    // When global elements exist but none match the requested explicit root,
                    // surface an explicit SchemaDefinition error rather than misleadingly
                    // reporting that the XSD contains no top-level elements at all.
                    if !schema.top_level_elements.is_empty() {
                        let msg = alloc::format!(
                            "Schema Definition Error: No global element found matching root '{}'",
                            r_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::UnresolvedComponent,
                            &msg,
                        ));
                    }
                    // Distinguish no-namespace schemas with zero global elements when an
                    // explicit root name was supplied.
                    if main_ns.is_none() {
                        let msg = alloc::format!(
                            "Schema Definition Error: Root element '{}' not found in no namespace (No top-level element found in XSD schema)",
                            clean_r
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::UnresolvedComponent,
                            &msg,
                        ));
                    }
                }
                // Fallback diagnostic when no global elements exist in a namespaced schema
                // or no `target_root` was provided.
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::UnresolvedComponent,
                    "Schema Definition Error: No top-level element found in XSD schema",
                ));
            }
        };

        // Phase 5: Validate variable references reachable from `root_elem` and check
        // duplicate definitions prioritized by reachability.
        Self::validate_schema_var_refs(schema, root_elem, self.disallow_extensions)?;

        if !schema.duplicate_defs.is_empty() {
            let reachable = Self::collect_reachable_def_names(schema, root_elem);
            // Prioritize duplicate definitions whose names are reachable from `root_elem`.
            if let Some((_, msg, _)) = schema
                .duplicate_defs
                .iter()
                .find(|(name, _, _)| reachable.iter().any(|r| r == name))
            {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    msg,
                ));
            }
            // Otherwise report non-format duplicates unconditionally, or format duplicates
            // when compiling the entire schema without a specific `target_root`.
            if let Some((_, msg, _)) = schema
                .duplicate_defs
                .iter()
                .find(|(_, _, is_fmt)| !is_fmt || target_root.is_none())
            {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    msg,
                ));
            }
        }

        // DFDL §15.1.2: Choice dispatch properties are only meaningful on branches inside
        // an `<xs:choice>`, never on a top-level global element declaration.
        if root_elem
            .properties
            .get_property("choiceBranchKey")
            .is_some()
            || root_elem
                .properties
                .get_property("choiceBranchKeyRanges")
                .is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on a global element declaration",
            ));
        }

        // Phase 6: Resolve `dfdl:format` `ref` chains on `global_format` and recursively
        // lower the root element tree into IR terms at nesting depth 0.
        let mut resolved_schema_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_schema_global_format, &schema.defined_formats)?;
        // Root element has no enclosing parent properties; start with an empty store and depth 0.
        let empty_parent_props = dfdl_hir::properties::PropertyStore::new();
        let mut rec_state = LowerRecursionState::default();
        let root_id = self.lower_element_to_ir_with_state(
            builder,
            schema,
            root_elem,
            &empty_parent_props,
            0,
            &mut rec_state,
        )?;
        // Register the lowered root `TermId` as the entry point for `SchemaBuilder::build`.
        builder.set_root(root_id);

        // Phase 7: Determine `unqualifiedPathStepPolicy` for XPath step resolution.
        let policy_str = resolved_schema_global_format.get_property("unqualifiedPathStepPolicy");
        let policy = if let Some(p) = policy_str {
            // Explicit `dfdl:unqualifiedPathStepPolicy` property overrides compiler defaults.
            match p {
                // Unqualified steps match only elements in no namespace.
                "noNamespace" => dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace,
                // Unqualified steps resolve exclusively in the schema's default namespace.
                "defaultNamespace" => dfdl_core::types::UnqualifiedPathStepPolicy::DefaultNamespace,
                // Unqualified steps try the default namespace first, then no-namespace elements.
                "preferDefaultNamespace" => {
                    dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
                }
                // Unknown string values fall back to the compiler's configured policy.
                _ => self.unqualified_path_step_policy,
            }
        } else if !self.unqualified_path_step_policy_explicit
            && self.unqualified_path_step_policy
                == dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace
            && (schema.target_namespace.is_some()
                || schema
                    .global_format
                    .in_scope_namespaces()
                    .iter()
                    .any(|(p, _)| p.is_empty()))
        {
            // Per Daffodil compatibility: when compiling schemas with a default/target namespace,
            // default unqualified path step resolution to preferDefaultNamespace so unqualified
            // XPath expressions (e.g. `{ ../Word_J12.7I/... }`) resolve correctly.
            dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
        } else {
            // Preserve the caller-specified or default `SchemaCompiler` policy.
            self.unqualified_path_step_policy
        };

        // Phase 8: Propagate compiler policies, resource bounds, coercion flags, and warnings
        // onto `SchemaBuilder` prior to final IR verification.
        builder.unqualified_path_step_policy = policy;
        // Enforce byte-length caps for `xs:hexBinary` and skip operations (e.g., `leadingSkip`).
        builder.max_hex_binary_length_in_bytes = self.max_hex_binary_length_in_bytes;
        builder.max_skip_length_in_bytes = self.max_skip_length_in_bytes;
        // Disallow implicit expression result coercion if either the compiler flag is set
        // or the resolved schema format disables `allowExpressionResultCoercion`.
        let disallow_coercion = self.disallow_expression_result_coercion
            || resolved_schema_global_format
                .get_property("allowExpressionResultCoercion")
                .is_some_and(|v| v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no"));
        builder.set_disallow_expression_result_coercion(disallow_coercion);
        // Propagate opt-in `xs:dateTime` millisecond truncation tunable (`truncateDateTimeToMillis`).
        builder.set_truncate_datetime_to_millis(self.truncate_datetime_to_millis);
        builder.set_disallow_extensions(self.disallow_extensions);
        builder.set_compat_ivc_infoset_rsde(matches!(
            self.missing_property_policy,
            crate::MissingPropertyPolicy::Compat
        ));
        // Propagate strict 1-bit signed integer restriction and maximum `occursCount` guard.
        builder.set_disallow_signed_integer_length_1bit(self.disallow_signed_integer_length_1bit);
        builder.set_max_occurs_bounds(self.max_occurs_bounds);
        // Attach the schema source file/URI name for runtime and validation diagnostics.
        builder.set_source_name(self.source_name.clone());
        // Forward parser/AST-level warnings onto the IR builder.
        for w in &schema.warnings {
            builder.add_warning(w.clone());
        }
        // When compiling a specific root, emit skipped-expression and facet-contradiction
        // warnings for unused definitions not reachable from `root_elem`.
        if target_root.is_some() {
            let reachable = Self::collect_reachable_def_names(schema, root_elem);
            Self::collect_unused_component_expr_warnings(schema, root_elem, &reachable, builder);
        }

        // Snapshot accumulated warnings before `core::mem::take(builder).build()` consumes
        // the builder so error callers still receive pre-build warnings.
        let pre_warnings = builder.warnings.clone();
        match core::mem::take(builder).build() {
            Ok(c) => Ok(c),
            Err(err) => {
                // Restore warnings onto the caller's builder before propagating `err`.
                builder.warnings = pre_warnings;
                Err(err)
            }
        }
    }

    /// Rejects `dfdl:inputValueCalc` on direct element members of unordered sequences.
    ///
    /// Invoked after static XPath path validation during full compilation so invalid-path
    /// diagnostics retain precedence over unordered-sequence calculation errors.
    ///
    /// # Arguments
    ///
    /// - `compiled`: Lowered `CompiledSchema` IR containing resolved sequence terms and
    ///   member `inputValueCalc` expressions.
    ///
    /// # Returns
    ///
    /// `Ok(())` when no unordered sequence contains a direct member with `inputValueCalc`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` naming the offending element and, if the
    /// expression contains a relative `../<step>` path, the sibling step name that cannot
    /// be resolved deterministically inside an unordered sequence branch.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Unordered Sequences)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    pub(crate) fn validate_unordered_sequence_ivc(compiled: &CompiledSchema) -> DFDLResult<()> {
        /// Walks an expression AST to find the first relative `../<step>` path and
        /// return `<step>`'s local name for Daffodil-compatible diagnostic formatting.
        ///
        /// # Arguments
        ///
        /// - `ast`: Parsed DFDL/XPath expression AST extracted from `dfdl:inputValueCalc`.
        ///
        /// # Returns
        ///
        /// `Some(local_name)` for the first child step immediately following a leading
        /// parent (`..`) step in a relative path, or `None` if no such path exists.
        fn find_unordered_parent_step(ast: &dfdl_core::expr::ExprAst) -> Option<String> {
            use dfdl_core::expr::ExprAst;
            match ast {
                ExprAst::Path(p) => {
                    let steps = p.steps();
                    // Look specifically for relative paths whose first step ascends to parent (`..`).
                    if !p.is_absolute() && p.steps().first().is_some_and(|s| s.is_parent()) {
                        // Step index 1 (0-based) names the sibling element within the unordered sequence.
                        if let Some(step) = steps.get(1) {
                            let name = step.local_name();
                            if !name.is_empty() {
                                return Some(String::from(name));
                            }
                        }
                    }
                    None
                }
                // Recurse into compound expression nodes in left-to-right evaluation order.
                ExprAst::Unary { expr, .. } => find_unordered_parent_step(expr),
                ExprAst::Binary { left, right, .. } => {
                    find_unordered_parent_step(left).or_else(|| find_unordered_parent_step(right))
                }
                ExprAst::IfThenElse {
                    cond,
                    then_expr,
                    else_expr,
                } => find_unordered_parent_step(cond)
                    .or_else(|| find_unordered_parent_step(then_expr))
                    .or_else(|| find_unordered_parent_step(else_expr)),
                ExprAst::FnCall { args, .. } => args.iter().find_map(find_unordered_parent_step),
                // Literals and variable references contain no path steps.
                _ => None,
            }
        }
        // Scan all lowered terms for sequences marked `SequenceKind::Unordered`.
        for term in compiled.terms().iter() {
            if term.properties.sequence_kind == dfdl_sir::types::SequenceKind::Unordered {
                if let dfdl_hir::ir::TermKind::Sequence(ref seq) = term.kind {
                    // Check each direct member term in the unordered sequence.
                    for &mid in &seq.members {
                        // Look up the member term by its 0-based `TermId` index.
                        if let Some(mterm) = compiled.terms().get(mid.0 as usize) {
                            // Any `dfdl:inputValueCalc` on a direct member is invalid in DFDL §14.2.1.
                            if let Some(ivc_raw) = mterm.properties.input_value_calc_str() {
                                // Strip optional `{ ... }` delimiters before parsing the XPath AST.
                                let trimmed = ivc_raw.trim();
                                let inner = trimmed
                                    .strip_prefix('{')
                                    .and_then(|s| s.strip_suffix('}'))
                                    .unwrap_or(trimmed)
                                    .trim();
                                // Ignore parse failures here; static expression compilation reports syntax errors separately.
                                let sibling_step = dfdl_core::expr::parse_expr(inner)
                                    .ok()
                                    .and_then(|ast| find_unordered_parent_step(&ast));
                                // Include the referenced sibling step if present to mirror Daffodil's error text.
                                let msg = if let Some(step) = sibling_step {
                                    alloc::format!(
                                        "Schema Definition Error: Element '{}' in an unordered sequence cannot specify dfdl:inputValueCalc (No element corresponding to step '{}' in unordered sequence branch)",
                                        mterm.name.local_name, step
                                    )
                                } else {
                                    alloc::format!(
                                        "Schema Definition Error: Element '{}' in an unordered sequence cannot specify dfdl:inputValueCalc",
                                        mterm.name.local_name
                                    )
                                };
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidPropertyValue,
                                    &msg,
                                ));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Collects `<xs:appinfo>` source/missing-source warnings from a property store,
    /// honoring local `daf:suppressSchemaDefinitionWarnings` and `escalate_warnings`.
    ///
    /// DFDL requires `<xs:appinfo>` elements carrying DFDL annotations to specify
    /// `source="http://www.ogf.org/dfdl/"`. When the parser recorded a wrong or missing
    /// `source` attribute in `props.meta()`, this helper either ignores it (when
    /// suppressed locally or globally via `appinfoDFDLSourceWrong`), appends a warning,
    /// or escalates it to a `SchemaDefinition` error if `self.escalate_warnings` is set.
    ///
    /// # Arguments
    ///
    /// - `props`: Property store on the component whose `PropertyMeta` may carry
    ///   appinfo warnings.
    /// - `scope`: Effective scoped properties used to check local
    ///   `daf:suppressSchemaDefinitionWarnings`.
    /// - `warnings`: Output vector receiving emitted warning strings.
    ///
    /// # Returns
    ///
    /// `Ok(())` when warnings are suppressed or recorded without escalation.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when `self.escalate_warnings` is `true`
    /// and an unsuppressed `<xs:appinfo>` source warning is present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Schema Annotations & Conformance)
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (DFDL Annotation Syntax)
    pub(crate) fn collect_appinfo_warnings(
        &self,
        props: &dfdl_hir::properties::PropertyStore,
        scope: &dfdl_hir::properties::PropertyScope<'_>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        // Respect both component-scoped suppression and compiler-wide warning suppression.
        let suppressed_local = scope
            .get_property(dfdl_core::expr::PropertyKey::SuppressSchemaDefinitionWarnings)
            .is_some_and(|s| s.contains("appinfoDFDLSourceWrong"));
        let suppressed_global = self.is_warning_suppressed("appinfoDFDLSourceWrong");
        // Short-circuit before emitting either wrong-source or missing-source warnings.
        if suppressed_local || suppressed_global {
            return Ok(());
        }
        // Handle `<xs:appinfo source="...">` with a non-canonical DFDL source URI.
        if let Some(src) = props.meta().appinfo_source_warning.as_deref() {
            // Escalated warnings immediately abort compilation as Schema Definition Errors.
            if self.escalate_warnings {
                let msg = alloc::format!(
                    "Schema Definition Warning Escalated Error: appinfoDFDLSourceWrong: The xs:appinfo source attribute is '{}', but should be 'http://www.ogf.org/dfdl/'",
                    src
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            // Otherwise record the non-fatal warning for caller inspection.
            warnings.push(alloc::format!(
                "Schema Definition Warning: appinfoDFDLSourceWrong: The xs:appinfo source attribute value '{}' should be 'http://www.ogf.org/dfdl/'.",
                src
            ));
        }
        // Handle `<xs:appinfo>` with no `source` attribute at all.
        if props.meta().appinfo_missing_source_warning {
            // Escalate missing-source warning when strict warning escalation is enabled.
            if self.escalate_warnings {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Warning Escalated Error: Schema Definition Warning: xs:appinfo without source attribute",
                ));
            }
            // Otherwise append the standard missing-source diagnostic string.
            warnings.push(String::from(
                "Schema Definition Warning: xs:appinfo without source attribute",
            ));
        }
        Ok(())
    }

    /// Collects local names of elements, groups, types, and `defineFormat` references
    /// reachable from `root_elem` so cross-file duplicate definition errors prioritize
    /// conflicts referenced by the active entry point.
    ///
    /// Performs a cycle-safe depth-first traversal starting from `schema.global_format`
    /// and `root_elem`, following `<xs:element ref>`, simple/complex type references,
    /// inline model groups, `<xs:group ref>`, and `dfdl:ref` format properties.
    ///
    /// # Arguments
    ///
    /// - `schema`: Parsed XSD/DFDL schema AST containing top-level definitions.
    /// - `root_elem`: Active root element declaration from which reachability begins.
    ///
    /// # Returns
    ///
    /// A deduplicated list of local names reachable from `root_elem`.
    fn collect_reachable_def_names(
        schema: &XsdSchema,
        root_elem: &crate::xsd_ast::XsdElement,
    ) -> Vec<String> {
        use crate::xsd_ast::{XsdElement, XsdTerm, XsdType};
        use dfdl_hir::properties::PropertyStore;

        // Accumulator of unique reachable local definition names.
        let mut names: Vec<String> = Vec::new();
        // Cycle-prevention set tracking already-visited element refs, `ct:<name>`, and `grp:<name>`.
        let mut visited_refs: Vec<String> = Vec::new();
        // Records a raw QName's local name into `names` if non-empty and not yet seen.
        let push_name = |raw: &str, names: &mut Vec<String>| {
            let local = QName::parse(raw).local_name.clone();
            if !local.is_empty() && !names.iter().any(|n| n == &local) {
                names.push(local);
            }
        };
        // Extracts `dfdl:ref` format reference local names from a component's property store.
        let collect_props = |props: &PropertyStore, names: &mut Vec<String>| {
            if let Some(r) = props.get_property("ref") {
                let local = QName::parse(r).local_name.clone();
                if !local.is_empty() && !names.iter().any(|n| n == &local) {
                    names.push(local);
                }
            }
        };
        // Seed reachable format names from the schema-level default format.
        collect_props(&schema.global_format, &mut names);

        /// Recursively traverses an `XsdElement`, recording its name, format `ref`,
        /// element `ref` target, simple/complex type name, and child model group terms.
        ///
        /// # Arguments
        ///
        /// - `schema`: Parsed schema AST providing top-level element, simple-type, and
        ///   complex-type lookup tables.
        /// - `elem`: Current element declaration or reference to inspect.
        /// - `names`: Deduplicated output list of reachable local names.
        /// - `visited_refs`: Cycle guard set across element refs and `ct:` keys.
        /// - `collect_props`: Closure extracting `dfdl:ref` format names from `PropertyStore`.
        ///
        /// # Edge Cases
        ///
        /// - Element references only follow top-level declarations whose `element_ref`
        ///   metadata is `None` so nested ref stubs do not re-trigger traversal.
        /// - Named complex types are guarded via `ct:<local_name>` keys in `visited_refs`.
        fn walk_elem(
            schema: &XsdSchema,
            elem: &XsdElement,
            names: &mut Vec<String>,
            visited_refs: &mut Vec<String>,
            collect_props: &dyn Fn(&PropertyStore, &mut Vec<String>),
        ) {
            // Record the element's own local name and any `dfdl:ref` format on it.
            if !elem.name.local_name.is_empty() && !names.iter().any(|n| n == &elem.name.local_name)
            {
                names.push(elem.name.local_name.clone());
            }
            collect_props(&elem.properties, names);
            // Follow `<xs:element ref="...">` (stored in `meta().element_ref` or `ref`) to
            // matching global element declarations, guarding against cyclic refs.
            if let Some(ref_attr) = elem
                .properties
                .meta()
                .element_ref
                .as_deref()
                .or_else(|| elem.properties.get_property("ref"))
            {
                let ref_local = QName::parse(ref_attr).local_name.clone();
                if !names.iter().any(|n| n == &ref_local) {
                    names.push(ref_local.clone());
                }
                if !visited_refs.iter().any(|v| v == &ref_local) {
                    visited_refs.push(ref_local.clone());
                    // Only follow true global declarations (not chained ref stubs).
                    for top in &schema.top_level_elements {
                        if top.name.local_name == ref_local
                            && top.properties.meta().element_ref.is_none()
                        {
                            walk_elem(schema, top, names, visited_refs, collect_props);
                        }
                    }
                }
            }
            // Record referenced type name and inspect named simple type properties if present.
            if let Some(ref tname) = elem.type_name {
                let tlocal = QName::parse(tname).local_name.clone();
                if !names.iter().any(|n| n == &tlocal) {
                    names.push(tlocal.clone());
                }
                if let Some(st) = schema
                    .named_simple_types
                    .iter()
                    .find(|s| s.name.local_name == tlocal)
                {
                    collect_props(&st.local_props, names);
                }
            }
            // Descend into inline or named complex-type content models.
            match &elem.elem_type {
                // Inline `<xs:sequence>` inside an anonymous complexType.
                XsdType::InlineSequence(seq) => {
                    collect_props(&seq.properties, names);
                    for m in &seq.members {
                        walk_term(schema, m, names, visited_refs, collect_props);
                    }
                }
                // Inline `<xs:choice>` inside an anonymous complexType.
                XsdType::InlineChoice(choice) => {
                    collect_props(&choice.properties, names);
                    for o in &choice.options {
                        walk_term(schema, o, names, visited_refs, collect_props);
                    }
                }
                // Named `<xs:complexType>` reference resolved via `schema.named_complex_types`.
                XsdType::Complex(ct_qn) => {
                    let ct_local = ct_qn.local_name.clone();
                    if !names.iter().any(|n| n == &ct_local) {
                        names.push(ct_local.clone());
                    }
                    // Prefix key with `ct:` so complexType names do not collide with element/group keys.
                    let visit_key = alloc::format!("ct:{}", ct_local);
                    if !visited_refs.iter().any(|v| v == &visit_key) {
                        visited_refs.push(visit_key);
                        if let Some((_, ct_ty)) = schema
                            .named_complex_types
                            .iter()
                            .find(|(q, _)| q.local_name == ct_local)
                        {
                            match ct_ty {
                                XsdType::InlineSequence(seq) => {
                                    collect_props(&seq.properties, names);
                                    for m in &seq.members {
                                        walk_term(schema, m, names, visited_refs, collect_props);
                                    }
                                }
                                XsdType::InlineChoice(choice) => {
                                    collect_props(&choice.properties, names);
                                    for o in &choice.options {
                                        walk_term(schema, o, names, visited_refs, collect_props);
                                    }
                                }
                                // Empty or simple-content complex types have no child model-group terms.
                                _ => {}
                            }
                        }
                    }
                }
                // Built-in simple types and empty complex types contain no nested components.
                XsdType::Simple(_) | XsdType::EmptyComplex => {}
            }
        }

        /// Recursively traverses an `XsdTerm` (element, sequence, choice, or `<xs:group ref>`).
        ///
        /// # Arguments
        ///
        /// - `schema`: Parsed schema AST used to resolve `<xs:group ref>` targets.
        /// - `term`: Model-group particle to traverse.
        /// - `names`: Deduplicated output list of reachable local names.
        /// - `visited_refs`: Cycle guard set across `grp:` keys and nested element/type refs.
        /// - `collect_props`: Closure extracting `dfdl:ref` format names from `PropertyStore`.
        ///
        /// # Edge Cases
        ///
        /// - Named group expansions are guarded via `grp:<local_name>` keys in
        ///   `visited_refs` so mutual or self-referential groups terminate cleanly.
        fn walk_term(
            schema: &XsdSchema,
            term: &XsdTerm,
            names: &mut Vec<String>,
            visited_refs: &mut Vec<String>,
            collect_props: &dyn Fn(&PropertyStore, &mut Vec<String>),
        ) {
            match term {
                // Element particle: delegate to `walk_elem`.
                XsdTerm::Element(e) => walk_elem(schema, e, names, visited_refs, collect_props),
                // Nested sequence: collect sequence-level `ref` and recurse into members.
                XsdTerm::Sequence(seq) => {
                    collect_props(&seq.properties, names);
                    for m in &seq.members {
                        walk_term(schema, m, names, visited_refs, collect_props);
                    }
                }
                // Nested choice: collect choice-level `ref` and recurse into branch options.
                XsdTerm::Choice(choice) => {
                    collect_props(&choice.properties, names);
                    for o in &choice.options {
                        walk_term(schema, o, names, visited_refs, collect_props);
                    }
                }
                // Group reference: collect call-site properties, record group name, and expand once.
                XsdTerm::GroupRef(gqn, props) => {
                    collect_props(props, names);
                    let g_local = gqn.local_name.clone();
                    if !names.iter().any(|n| n == &g_local) {
                        names.push(g_local.clone());
                    }
                    // Prefix key with `grp:` so group names stay distinct from element/complexType keys.
                    let visit_key = alloc::format!("grp:{}", g_local);
                    if !visited_refs.iter().any(|v| v == &visit_key) {
                        visited_refs.push(visit_key);
                        if let Some((_, seq)) = schema
                            .named_groups
                            .iter()
                            .find(|(q, _)| q.local_name == g_local)
                        {
                            collect_props(&seq.properties, names);
                            for m in &seq.members {
                                walk_term(schema, m, names, visited_refs, collect_props);
                            }
                        }
                    }
                }
            }
        }

        // Seed with the root element's local name, then traverse the full reachable subgraph.
        push_name(&root_elem.name.local_name, &mut names);
        walk_elem(
            schema,
            root_elem,
            &mut names,
            &mut visited_refs,
            &collect_props,
        );
        names
    }

    /// Emits compile-time warnings for expressions and contradictory string facets on
    /// top-level schema components not reachable from `root_elem`.
    ///
    /// When compiling with an explicit `target_root`, Daffodil skips full expression
    /// compilation on unreachable `xs:group`, `xs:complexType`, and unused global
    /// `xs:element` declarations, emitting `"Expression compilation skipped because
    /// component is unused"` warnings for path-bearing DFDL expressions as well as
    /// facet-contradiction warnings on unused `xs:string` elements.
    ///
    /// # Arguments
    ///
    /// - `schema`: Parsed XSD/DFDL schema AST.
    /// - `root_elem`: Active root element declaration.
    /// - `reachable`: Local definition names reachable from `root_elem`.
    /// - `builder`: IR builder receiving the generated warnings.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Validation)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Compilation)
    fn collect_unused_component_expr_warnings(
        schema: &XsdSchema,
        root_elem: &crate::xsd_ast::XsdElement,
        reachable: &[String],
        builder: &mut SchemaBuilder,
    ) {
        use crate::xsd_ast::{XsdElement, XsdSequence, XsdTerm, XsdType};
        use dfdl_hir::properties::PropertyStore;

        /// Inspects expression-valued properties on an unused component and emits a
        /// skipped-expression warning for path-bearing `{ ... }` expressions.
        ///
        /// # Arguments
        ///
        /// - `props`: Component `PropertyStore` to scan across `ALL_EXPR_KEYS`.
        /// - `top_level_elem_ctx`: `true` when scanning an unused global `<xs:element>`
        ///   (whose relative non-delimiter expressions are exempt), `false` for unused
        ///   `named_groups` and `named_complex_types`.
        /// - `builder`: Output `SchemaBuilder` receiving warning strings.
        ///
        /// # Edge Cases
        ///
        /// - Non-expression literals and expressions without `/` (such as constants or
        ///   pure variable arithmetic) never emit a skipped-expression warning.
        /// - For unused global elements (`top_level_elem_ctx == true`), relative paths on
        ///   `length`, `occursCount`, `inputValueCalc`, and `outputValueCalc` are skipped
        ///   because those properties are not evaluated independently at global scope.
        fn scan_props(
            props: &PropertyStore,
            top_level_elem_ctx: bool,
            builder: &mut SchemaBuilder,
        ) {
            // DFDL properties whose runtime values may be `{ ... }` XPath expressions.
            const ALL_EXPR_KEYS: &[&str] = &[
                "terminator",
                "initiator",
                "separator",
                "length",
                "occursCount",
                "inputValueCalc",
                "outputValueCalc",
                "discriminator",
            ];
            for key in ALL_EXPR_KEYS {
                if let Some(val) = props.get_property(key) {
                    let trimmed = val.trim();
                    // Only inspect `{ ... }` expressions; static literal values require no path compilation.
                    if let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
                    {
                        let inner_t = inner.trim();
                        // Only path-containing expressions trigger the unused-component warning.
                        if !inner_t.contains('/') {
                            continue;
                        }
                        // On unused top-level elements, relative paths in non-delimiter/discriminator
                        // properties are exempt because they are not evaluated at global scope.
                        if top_level_elem_ctx
                            && !inner_t.starts_with('/')
                            && !matches!(
                                *key,
                                "terminator" | "initiator" | "separator" | "discriminator"
                            )
                        {
                            continue;
                        }
                        // Record the exact `{ ... }` expression text in the Daffodil-compatible warning.
                        builder.add_warning(alloc::format!(
                            "Schema Definition Warning: Expression compilation skipped because component is unused: {}",
                            trimmed
                        ));
                    }
                }
            }
        }

        /// Checks unused `xs:string` elements for contradictory facet/length properties
        /// and forwards any resulting warnings to `builder`.
        ///
        /// # Arguments
        ///
        /// - `el`: Unused element declaration to inspect.
        /// - `schema`: Parsed schema providing per-document `doc_format_for` defaults.
        /// - `builder`: Output `SchemaBuilder` receiving any emitted facet warnings.
        ///
        /// # Edge Cases
        ///
        /// - Non-string simple types and complex elements are ignored.
        /// - If property resolution on the unused element returns `Err`, the element is
        ///   silently skipped so unused components cannot cause spurious compilation errors.
        fn scan_elem_facet_contradictions(
            el: &XsdElement,
            schema: &XsdSchema,
            builder: &mut SchemaBuilder,
        ) {
            let is_str = matches!(
                el.elem_type,
                XsdType::Simple(dfdl_core::infoset::value::DfdlSimpleType::String)
            );
            // Only `xs:string` simple elements undergo string facet contradiction checks here.
            if is_str {
                let empty_parent = PropertyStore::new();
                // Resolve effective properties against the document format; ignore resolution errors
                // on unused components so unrelated missing properties do not abort compilation.
                if let Ok(rp) = el.properties.to_resolved_properties_with_limits(
                    schema.doc_format_for(&el.properties, &empty_parent),
                    &dfdl_core::limits::ResourceLimits::default(),
                ) {
                    let mut w = Vec::new();
                    element::validation::rep_type_and_facets::check_facets_contradict_warnings(
                        &rp, &mut w,
                    );
                    for msg in w {
                        builder.add_warning(msg);
                    }
                }
            }
        }

        /// Scans an unused `XsdSequence` and recursively visits all member terms.
        ///
        /// # Arguments
        ///
        /// - `seq`: Unused sequence node whose properties and members are scanned.
        /// - `top_level_elem_ctx`: Context flag forwarded to `scan_props`.
        /// - `schema`: Parsed schema passed through for string facet resolution.
        /// - `builder`: Output `SchemaBuilder` collecting warnings.
        fn visit_seq(
            seq: &XsdSequence,
            top_level_elem_ctx: bool,
            schema: &XsdSchema,
            builder: &mut SchemaBuilder,
        ) {
            scan_props(&seq.properties, top_level_elem_ctx, builder);
            for m in &seq.members {
                visit_term(m, top_level_elem_ctx, schema, builder);
            }
        }

        /// Dispatches unused-component scanning across `XsdTerm` variants.
        ///
        /// # Arguments
        ///
        /// - `term`: Child particle within an unused sequence, choice, or group.
        /// - `top_level_elem_ctx`: Context flag forwarded to `scan_props`.
        /// - `schema`: Parsed schema passed through for string facet resolution.
        /// - `builder`: Output `SchemaBuilder` collecting warnings.
        fn visit_term(
            term: &XsdTerm,
            top_level_elem_ctx: bool,
            schema: &XsdSchema,
            builder: &mut SchemaBuilder,
        ) {
            match term {
                // Nested element declaration or reference inside an unused model group.
                XsdTerm::Element(el) => visit_elem(el, top_level_elem_ctx, schema, builder),
                // Nested inline `<xs:sequence>` inside an unused model group.
                XsdTerm::Sequence(s) => visit_seq(s, top_level_elem_ctx, schema, builder),
                // Nested inline `<xs:choice>`: scan choice properties and every branch option.
                XsdTerm::Choice(c) => {
                    scan_props(&c.properties, top_level_elem_ctx, builder);
                    for opt in &c.options {
                        visit_term(opt, top_level_elem_ctx, schema, builder);
                    }
                }
                // Group references only carry call-site properties; referenced groups are
                // scanned directly via `schema.named_groups` below.
                XsdTerm::GroupRef(_, props) => scan_props(props, top_level_elem_ctx, builder),
            }
        }

        /// Scans an unused `XsdElement` for skipped expressions, string facet
        /// contradictions, and inline sequence/choice subtrees.
        ///
        /// # Arguments
        ///
        /// - `el`: Unused element declaration to scan.
        /// - `top_level_elem_ctx`: Context flag forwarded to `scan_props`.
        /// - `schema`: Parsed schema passed through for string facet resolution.
        /// - `builder`: Output `SchemaBuilder` collecting warnings.
        fn visit_elem(
            el: &XsdElement,
            top_level_elem_ctx: bool,
            schema: &XsdSchema,
            builder: &mut SchemaBuilder,
        ) {
            scan_props(&el.properties, top_level_elem_ctx, builder);
            scan_elem_facet_contradictions(el, schema, builder);
            match &el.elem_type {
                // Anonymous complexType wrapping an inline `<xs:sequence>`.
                XsdType::InlineSequence(s) => visit_seq(s, top_level_elem_ctx, schema, builder),
                // Anonymous complexType wrapping an inline `<xs:choice>`.
                XsdType::InlineChoice(c) => {
                    scan_props(&c.properties, top_level_elem_ctx, builder);
                    for opt in &c.options {
                        visit_term(opt, top_level_elem_ctx, schema, builder);
                    }
                }
                // Named complex types are scanned independently in the `named_complex_types` loop.
                _ => {}
            }
        }

        // Scan unreachable `<xs:group>` definitions (not inside top-level element context).
        for (qname, seq) in &schema.named_groups {
            if !reachable.iter().any(|r| r == &qname.local_name) {
                visit_seq(seq, false, schema, builder);
            }
        }
        // Scan unreachable `<xs:complexType>` definitions (not inside top-level element context).
        for (qname, xsd_ty) in &schema.named_complex_types {
            if !reachable.iter().any(|r| r == &qname.local_name) {
                match xsd_ty {
                    XsdType::InlineSequence(s) => visit_seq(s, false, schema, builder),
                    XsdType::InlineChoice(c) => {
                        scan_props(&c.properties, false, builder);
                        for opt in &c.options {
                            visit_term(opt, false, schema, builder);
                        }
                    }
                    // Simple or empty complex types have no child terms to scan.
                    _ => {}
                }
            }
        }
        // Scan unreachable global `<xs:element>` declarations other than `root_elem`
        // (with `top_level_elem_ctx = true` to exempt relative non-delimiter paths).
        for el in &schema.top_level_elements {
            if el.name.local_name != root_elem.name.local_name
                && !reachable.iter().any(|r| r == &el.name.local_name)
            {
                visit_elem(el, true, schema, builder);
            }
        }
    }
}
