//! Semantic validation passes performed during schema lowering.
//!
//! This module enforces DFDL static schema-definition constraints that cannot be
//! checked purely during XML parsing and instead require a resolved `XsdSchema`
//! symbol table, inherited in-scope namespace bindings, and parsed expression ASTs:
//!
//! 1. **Variable reference resolution** (`validate_schema_var_refs`): traverses
//!    global/document/named formats and the schema term graph reachable from the
//!    root element, verifying that every `dfdl:setVariable`,
//!    `dfdl:newVariableInstance`, and DFDL expression `$var` reference resolves to
//!    a declared variable or a predefined DFDL runtime variable namespace.
//! 2. **Simple-type enumeration subset validation**
//!    (`validate_simple_type_enumeration_subsets`): walks restriction chains of
//!    named simple types, rejecting cycles and ensuring derived `xs:enumeration`
//!    facets are subsets of the nearest ancestor restriction that defines
//!    enumerations.
//! 3. **Polymorphic reusable group expression validation**
//!    (`validate_polymorphic_group_expressions` and
//!    `validate_polymorphic_group_multiplicity`): inspects expressions inside
//!    reusable named `<xs:group>` definitions used at two or more call sites to
//!    reject path expressions whose target element resolves to inconsistent simple
//!    or complex types across sites, as well as unpredicated path steps that
//!    could target either a scalar (`maxOccurs == 1`) or array (`maxOccurs > 1` or
//!    `unbounded`) sibling depending on caller context.
//!
//! # Key Invariants
//!
//! - All recursive walks over named elements, complex types, simple-type
//!   restriction chains, and named model groups maintain either an explicit
//!   `visited` set keyed by `(namespace, local_name, kind_tag)` or a bounded
//!   `depth > 16` guard so cyclic schemas terminate without stack overflow.
//! - Namespace prefix lookups preserve innermost-wins lexical shadowing by
//!   scanning merged `(prefix, uri)` binding slices in reverse order (`rfind`).
//! - Expression syntax errors are not diagnosed here; unparseable expressions
//!   are skipped so expression-syntax diagnostics remain owned by their own pass.
//!
//! # Architecture & Pass Flow
//!
//! ```text
//! SchemaCompiler::lower
//!   ├── validate_schema_var_refs(schema, root_elem)
//!   │     ├── validate_store_vars (global_format, defined_formats, doc_formats)
//!   │     └── validate_term_vars  (root_elem -> refs, complex/simple types, groups)
//!   │           └── check_expr_vars (PropertySyntax -> parse_expr -> collect_ast_variables)
//!   ├── validate_simple_type_enumeration_subsets(schema)
//!   │     └── walks XsdType::Complex restriction chains with cycle detection
//!   └── validate_polymorphic_group_expressions(self, schema)
//!         ├── collect_sites_in_elem / collect_group_seq_expr_specs
//!         ├── resolve_path_at_site -> target_kind_of (type consistency)
//!         └── validate_polymorphic_group_multiplicity
//!               └── check_ast_for_ambiguous_steps (scalar vs array siblings)
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) — Simple-type derivation and facet restrictions
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — DFDL variables (`defineVariable`, `newVariableInstance`, `setVariable`)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) — Validation of DFDL schemas and property expressions
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) — DFDL expression syntax and variable references
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) — Expression evaluation context and polymorphic path constraints
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Simple type restriction and enumeration facets

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::{parse_expr, ExprAst};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::{InfosetPath, QName};
use dfdl_hir::properties::PropertyStore;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

/// Returns `true` iff `(ns, local_name)` identifies one of the 4 normative GFD.240 §7.7.1
/// predefined DFDL variables (`encoding`, `byteOrder`, `binaryFloatRep`, `outputNewLine`) (`AUD-08`).
///
/// Predefined DFDL variables are implicitly available without an explicit `dfdl:defineVariable`
/// declaration in the user schema.
///
/// # Arguments
///
/// * `ns` - Resolved namespace URI string of the variable reference or target.
/// * `local_name` - Local name of the referenced variable.
///
/// # Returns
///
/// `true` when `ns` matches the standard DFDL 1.0 namespace or the legacy DFDL 7793 namespace
/// and `local_name` is one of the four normative predefined variables; `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
fn is_dfdl_predefined_var(ns: &str, local_name: &str) -> bool {
    let is_dfdl_ns = matches!(
        ns,
        "http://www.ogf.org/dfdl/dfdl-1.0/" | "http://www.dfdl.org/7793"
    );
    is_dfdl_ns
        && matches!(
            local_name,
            "encoding" | "byteOrder" | "binaryFloatRep" | "outputNewLine"
        )
}

/// Checks whether a parsed expression AST calls any proprietary `dfdlx:*` or `daf:*`
/// extension function when `disallow_extensions` is enabled (`AUD-04`).
fn find_disallowed_ext_fn_call(
    ast: &ExprAst,
    ns_bindings: &[(String, String)],
    schema: &XsdSchema,
) -> DFDLResult<Option<String>> {
    match ast {
        ExprAst::FnCall { name, args } => {
            let pfx_ext = matches!(name.prefix.as_deref(), Some("dfdlx" | "daf"));
            let resolved_ns = name.prefix.as_deref().and_then(|pfx| {
                ns_bindings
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
            });
            let ns_ext = matches!(
                resolved_ns.or(name.namespace.as_deref()),
                Some(
                    "http://www.ogf.org/dfdl/dfdl-1.0/extensions"
                        | "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
                        | "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:int"
                )
            );
            if pfx_ext || ns_ext {
                return Ok(Some(match name.prefix.as_deref() {
                    Some(p) => alloc::format!("{}:{}", p, name.local_name),
                    None => name.local_name.clone(),
                }));
            }
            for a in args {
                if let Some(hit) = find_disallowed_ext_fn_call(a, ns_bindings, schema)? {
                    return Ok(Some(hit));
                }
            }
            Ok(None)
        }
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            if let Some(hit) = find_disallowed_ext_fn_call(cond, ns_bindings, schema)? {
                return Ok(Some(hit));
            }
            if let Some(hit) = find_disallowed_ext_fn_call(then_expr, ns_bindings, schema)? {
                return Ok(Some(hit));
            }
            find_disallowed_ext_fn_call(else_expr, ns_bindings, schema)
        }
        ExprAst::Unary { expr, .. } => find_disallowed_ext_fn_call(expr, ns_bindings, schema),
        ExprAst::Binary { left, right, .. } => {
            if let Some(hit) = find_disallowed_ext_fn_call(left, ns_bindings, schema)? {
                return Ok(Some(hit));
            }
            find_disallowed_ext_fn_call(right, ns_bindings, schema)
        }
        ExprAst::Path(path) => {
            for step in path.steps() {
                if let Some(ref pred_src) = step.predicate_expr {
                    let pred_ast = dfdl_core::expr::parse_expr_sde(pred_src)?;
                    if let Some(hit) = find_disallowed_ext_fn_call(&pred_ast, ns_bindings, schema)?
                    {
                        return Ok(Some(hit));
                    }
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Recursively collects every variable reference (`ExprAst::Variable`) inside an expression AST.
///
/// Walks conditional, unary, binary, and function-call subexpressions in
/// pre-order and appends each referenced variable `QName` (preserving duplicates
/// so each occurrence can be validated in order).
///
/// # Arguments
///
/// * `ast` - Parsed DFDL expression AST node to traverse.
/// * `out` - Accumulator vector receiving cloned `QName` variable references.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
fn collect_ast_variables(ast: &ExprAst, out: &mut Vec<QName>) -> DFDLResult<()> {
    match ast {
        ExprAst::Variable(q) => out.push(q.clone()),
        // Recurse into all three branches of an `if ... then ... else ...` expression.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_ast_variables(cond, out)?;
            collect_ast_variables(then_expr, out)?;
            collect_ast_variables(else_expr, out)?;
        }
        // Recurse into the single subexpression of unary operators (e.g., `-` or `not`).
        ExprAst::Unary { expr, .. } => collect_ast_variables(expr, out)?,
        // Traverse binary operands left-to-right to preserve source order in diagnostics.
        ExprAst::Binary { left, right, .. } => {
            collect_ast_variables(left, out)?;
            collect_ast_variables(right, out)?;
        }
        // Inspect every argument passed to XPath/DFDL function calls.
        ExprAst::FnCall { args, .. } => {
            for a in args {
                collect_ast_variables(a, out)?;
            }
        }
        // Recurse into path step predicate expressions (e.g. `../arr[$undef]`, `AUD-08`).
        ExprAst::Path(path) => {
            for step in path.steps() {
                if let Some(ref pred_src) = step.predicate_expr {
                    let pred_ast = dfdl_core::expr::parse_expr_sde(pred_src)?;
                    collect_ast_variables(&pred_ast, out)?;
                }
            }
        }
        // Literals and other leaf AST nodes cannot contain nested variable references.
        _ => {}
    }
    Ok(())
}

/// Recursively collects every infoset path (`ExprAst::Path`) referenced inside an expression AST.
///
/// Traverses conditional, unary, binary, and function-call nodes in pre-order
/// so callers can inspect all path steps referenced within a DFDL expression.
///
/// # Arguments
///
/// * `ast` - Parsed DFDL expression AST node to inspect.
/// * `out` - Accumulator vector receiving cloned `InfosetPath` values.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn collect_ast_paths(ast: &ExprAst, out: &mut Vec<InfosetPath>) {
    match ast {
        ExprAst::Path(p) => out.push(p.clone()),
        // Recurse into condition, then-branch, and else-branch expressions.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_ast_paths(cond, out);
            collect_ast_paths(then_expr, out);
            collect_ast_paths(else_expr, out);
        }
        // Descend into unary operand expressions (e.g., numeric negation).
        ExprAst::Unary { expr, .. } => collect_ast_paths(expr, out),
        // Descend into both sides of binary arithmetic, comparison, and boolean operators.
        ExprAst::Binary { left, right, .. } => {
            collect_ast_paths(left, out);
            collect_ast_paths(right, out);
        }
        // Descend into all function-call arguments (including `fn:count`, `fn:exists`, etc.).
        ExprAst::FnCall { args, .. } => {
            for a in args {
                collect_ast_paths(a, out);
            }
        }
        // Leaf nodes without path subexpressions (literals, variables) require no recursion.
        _ => {}
    }
}

/// Formats an `InfosetPath` into a canonical slash-separated string for diagnostics.
///
/// Normalizes relative paths that start with a redundant leading `.` step when
/// followed by additional steps (e.g., `./foo` renders as `foo`, while a bare `.`
/// remains `.`), and prepends `/` for absolute paths.
///
/// # Examples
///
/// ```text
/// is_absolute=false, steps=[".", "len"]      -> "len"
/// is_absolute=false, steps=["."]             -> "."
/// is_absolute=false, steps=["..", "hdr", "x"]-> "../hdr/x"
/// is_absolute=true,  steps=["root", "ns:a"]  -> "/root/ns:a"
/// ```
///
/// # Arguments
///
/// * `path` - Parsed `InfosetPath` whose steps will be formatted.
///
/// # Returns
///
/// A human-readable XPath-like path string (without predicates) suitable for
/// schema-definition error messages.
fn format_infoset_path(path: &InfosetPath) -> String {
    let mut out = String::new();
    let steps = path.steps();
    // Skip a redundant leading `.` step on multi-step relative paths (e.g. `./a/b` -> `a/b`).
    let start =
        if !path.is_absolute() && steps.len() > 1 && steps.first().is_some_and(|s| s.is_self()) {
            1
        } else {
            0
        };
    // Emit leading slash for root-anchored absolute infoset paths.
    if path.is_absolute() {
        out.push('/');
    }
    // Reconstruct step names without predicates so diagnostic messages stay concise.
    for (idx, step) in steps.get(start..).unwrap_or(&[]).iter().enumerate() {
        if idx > 0 {
            out.push('/');
        }
        if step.is_parent() {
            out.push_str("..");
        } else if step.is_self() {
            out.push('.');
        } else if let Some(pfx) = step.prefix() {
            // Preserve namespace prefix when present on the step.
            out.push_str(pfx);
            out.push(':');
            out.push_str(step.local_name());
        } else {
            out.push_str(step.local_name());
        }
    }
    out
}

/// Checks whether a DFDL variable with `(ns, local)` is declared in `schema.defined_variables`.
///
/// # Arguments
///
/// * `schema` - Lowered schema containing all `dfdl:defineVariable` declarations.
/// * `ns` - Optional target namespace URI of the variable (`None` for no-namespace variables).
/// * `local` - Unprefixed local name of the variable.
///
/// # Returns
///
/// `true` if a matching variable definition exists in `schema`, `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091)
fn var_defined(schema: &XsdSchema, ns: Option<&str>, local: &str) -> bool {
    schema
        .defined_variables
        .iter()
        .any(|v| v.name.local_name == local && v.name.namespace.as_deref() == ns)
}

/// Read-only context passed through variable and extension-function validation.
struct VarCheckCtx<'a> {
    schema: &'a XsdSchema,
    disallow_extensions: bool,
}

/// Validates that all `$var` references inside a raw property value resolve to declared variables.
///
/// If `raw` is not a DFDL `{ ... }` expression or fails to parse as an `ExprAst`,
/// this check returns `Ok(())` so syntax errors are handled by expression-syntax
/// validation rather than being masked as missing variables.
///
/// # Resolution Order
///
/// - **Prefixed (`$pfx:name`)**: searches `ns_bindings` innermost-first (`rfind`),
///   then `schema.global_format.in_scope_namespaces()`, then pre-resolved
///   `vq.namespace`. If `(uri, local_name)` satisfies `is_dfdl_predefined_var`, the
///   reference is accepted without requiring a `defineVariable` entry.
/// - **Unprefixed (`$name`)**: checks in order:
///   1. Default `xmlns` namespace resolved from `ns_bindings`
///   2. Component `store.meta().target_ns` (when non-empty)
///   3. Schema `schema.target_namespace` (when non-empty)
///   4. No-namespace variables (`ns = None`)
///
/// # Arguments
///
/// * `raw` - Raw DFDL property string (either literal or `{ expr }`).
/// * `store` - Property store owning the property (used for component `target_ns`).
/// * `ns_bindings` - In-scope `(prefix, uri)` namespace bindings in outer-to-inner order.
/// * `ctx` - Read-only schema and extension-policy context (`defined_variables`, `disallow_extensions`).
/// * `elem_name` - Optional enclosing element local name for error context.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a prefixed variable uses an
/// undeclared namespace prefix or if any referenced variable is not defined.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
fn check_expr_vars(
    raw: &str,
    store: &PropertyStore,
    ns_bindings: &[(String, String)],
    ctx: &VarCheckCtx<'_>,
    elem_name: Option<&str>,
) -> DFDLResult<()> {
    let schema = ctx.schema;
    // Only evaluate DFDL `{ ... }` expression properties; literal strings contain no `$var` refs.
    let Some(body) = dfdl_core::expr::PropertySyntax::parse(raw).as_expression() else {
        return Ok(());
    };
    // Defer malformed expression diagnostics to the dedicated expression-parsing pass.
    // Wrap expression syntax errors as compile-time SDEs (`SF-07`, DFDL §18).
    let ast = dfdl_core::expr::parse_expr_sde(body)?;
    // Format optional element context suffix once for both undeclared-prefix and undefined-var errors.
    let elem_ctx = elem_name
        .map(|n| alloc::format!(" on element '{}'", n))
        .unwrap_or_default();
    // Reject `dfdlx:*` / `daf:*` extension function calls when `disallow_extensions` is enabled (`AUD-04`).
    if ctx.disallow_extensions {
        if let Some(ext_fn) = find_disallowed_ext_fn_call(&ast, ns_bindings, schema)? {
            let msg = alloc::format!(
                "Schema Definition Error: Extension function '{}' in expression '{}' is disallowed when disallow_extensions is enabled{}",
                ext_fn, raw, elem_ctx
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::DisallowedExtension,
                &msg,
            ));
        }
    }
    let mut vars = Vec::new();
    collect_ast_variables(&ast, &mut vars)?;
    for vq in vars {
        let found = if let Some(ref pfx) = vq.prefix {
            // Search local/inherited bindings innermost-first (`rfind`), then global format bindings.
            let ns_opt = ns_bindings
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
                .or(vq.namespace.as_deref());
            // Reject any prefixed variable whose prefix cannot be mapped to a namespace URI.
            let Some(uri) = ns_opt else {
                let msg = alloc::format!(
                    "Schema Definition Error: Undeclared namespace prefix '{}' in variable reference '${}:{}'{}",
                    pfx, pfx, vq.local_name, elem_ctx
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::UndefinedVariable, &msg));
            };
            // Only the 4 normative GFD.240 §7.7.1 predefined DFDL variables bypass `defined_variables` (`AUD-08`).
            if is_dfdl_predefined_var(uri, &vq.local_name) {
                continue;
            }
            var_defined(schema, Some(uri), &vq.local_name)
        } else {
            // Unprefixed variables can bind via default `xmlns`, component targetNamespace, schema TNS, or no-namespace.
            let default_ns = dfdl_core::types::resolve_prefix_namespace(
                None,
                vq.namespace.as_deref(),
                ns_bindings,
            );
            // Ignore empty targetNamespace strings (chameleon/no-namespace includes).
            let comp_tns = store.meta().target_ns.as_deref().filter(|s| !s.is_empty());
            let schema_tns = schema.target_namespace.as_deref().filter(|s| !s.is_empty());
            var_defined(schema, default_ns, &vq.local_name)
                || comp_tns.is_some_and(|tns| var_defined(schema, Some(tns), &vq.local_name))
                || schema_tns.is_some_and(|tns| var_defined(schema, Some(tns), &vq.local_name))
                || var_defined(schema, None, &vq.local_name)
        };
        // Surface a schema-definition error naming both the missing variable and raw expression.
        if !found {
            let msg =
                alloc::format!(
                "Schema Definition Error: Undefined variable '{}' referenced in expression '{}'{}",
                vq.local_name, raw, elem_ctx
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::UndefinedVariable, &msg));
        }
    }
    Ok(())
}

/// Validates variable targets and expression references across a single `PropertyStore`.
///
/// Checks three categories attached to `store`:
/// 1. `dfdl:setVariable` target variable existence and value expressions.
/// 2. `dfdl:newVariableInstance` target variable existence and optional default expressions.
/// 3. `dfdl:assert` test/message expressions plus all expression-capable DFDL properties
///    (such as `discriminator`, `inputValueCalc`, `length`, delimiters, and text representation properties).
///
/// # Arguments
///
/// * `store` - `PropertyStore` on an element, sequence, choice, group ref, simple type, or format.
/// * `parent_ns` - Inherited `(prefix, uri)` namespace bindings from enclosing scopes.
/// * `schema` - Lowered schema providing declared variables and global namespaces.
/// * `elem_name` - Optional element local name when `store` belongs to an `<xs:element>`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any `setVariable`/`newVariableInstance`
/// targets an undefined non-predefined variable or if an expression references an undefined variable.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
/// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
fn validate_store_vars(
    store: &PropertyStore,
    parent_ns: &[(String, String)],
    ctx: &VarCheckCtx<'_>,
    elem_name: Option<&str>,
) -> DFDLResult<()> {
    let schema = ctx.schema;
    // Merge enclosing namespace bindings with store-local bindings so inner declarations shadow outer ones.
    let mut merged_ns = parent_ns.to_vec();
    merged_ns.extend_from_slice(store.in_scope_namespaces());

    // Validate `dfdl:setVariable` target names and value expressions.
    for (q, val_expr) in store.set_variables() {
        let is_predefined = q
            .namespace
            .as_deref()
            .is_some_and(|ns| is_dfdl_predefined_var(ns, &q.local_name));
        // User-defined target variables must exist in `schema.defined_variables`.
        if !is_predefined && !var_defined(schema, q.namespace.as_deref(), &q.local_name) {
            let msg = alloc::format!(
                "Schema Definition Error: Variable '{}' referenced by dfdl:setVariable is not defined",
                q.local_name
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::UndefinedVariable, &msg));
        }
        // Check any `$var` references inside the `value` expression.
        check_expr_vars(val_expr, store, &merged_ns, ctx, elem_name)?;
    }
    // Validate `dfdl:newVariableInstance` target names and optional `defaultValue` expressions.
    for (q, def_expr) in store.new_variable_instances() {
        let is_predefined = q
            .namespace
            .as_deref()
            .is_some_and(|ns| is_dfdl_predefined_var(ns, &q.local_name));
        if !is_predefined && !var_defined(schema, q.namespace.as_deref(), &q.local_name) {
            let msg = alloc::format!(
                "Schema Definition Error: Variable '{}' referenced by dfdl:newVariableInstance is not defined",
                q.local_name
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::UndefinedVariable, &msg));
        }
        // `defaultValue` is optional on `newVariableInstance`; validate only when present.
        if let Some(def) = def_expr {
            check_expr_vars(def, store, &merged_ns, ctx, elem_name)?;
        }
    }
    // Validate `dfdl:assert` test expressions and optional `{ ... }` failure message expressions.
    for a in store.asserts() {
        check_expr_vars(&a.test_expr, store, &merged_ns, ctx, elem_name)?;
        // Assert failure messages may themselves be dynamic `{ ... }` expressions.
        if let Some(ref m) = a.message {
            check_expr_vars(m, store, &merged_ns, ctx, elem_name)?;
        }
    }
    // Validate all expression-capable DFDL properties present on this component's store:
    // control flow, computed values, lengths/counts, choice dispatch, delimiters, and text/nil properties.
    for prop_key in [
        "discriminator",
        "inputValueCalc",
        "outputValueCalc",
        "occursCount",
        "length",
        "choiceDispatchKey",
        "initiator",
        "terminator",
        "separator",
        "encoding",
        "byteOrder",
        "textStandardDecimalSeparator",
        "textStandardGroupingSeparator",
        "textStandardExponentRep",
        "textBooleanTrueRep",
        "textBooleanFalseRep",
        "escapeCharacter",
        "escapeEscapeCharacter",
        "nilValue",
        "outputNewLine",
        "binaryFloatRep",
        "calendarLanguage",
        "calendarTimeZone",
        "calendarPattern",
        "discriminatorMessage",
    ] {
        // Only properties explicitly bound on this store are checked here.
        if let Some(val) = store.get_property(prop_key) {
            check_expr_vars(val, store, &merged_ns, ctx, elem_name)?;
        }
    }
    Ok(())
}

/// Recursively traverses an `XsdTerm` subtree, validating variable references in every reachable component.
///
/// Follows element references (`element_ref`), inline sequences/choices, named
/// complex types, simple-type restriction chains, and named `<xs:group>`
/// references. Each visited global declaration is tracked in `visited` using a
/// `(namespace, local_name, kind_tag)` tuple (`0` = global element, `1` = named
/// complex type, `2` = named simple type, `3` = named group) to prevent infinite
/// recursion on cyclic schemas.
///
/// # Arguments
///
/// * `term` - Current XSD term (element, sequence, choice, or group ref) to validate.
/// * `parent_ns` - In-scope `(prefix, uri)` namespace bindings inherited from the parent.
/// * `schema` - Lowered schema used to resolve global elements, types, groups, and variables.
/// * `visited` - Cycle-guard set keyed by `(namespace, local_name, kind_tag)`.
///
/// # Errors
///
/// Propagates any `DFDLErrorKind::SchemaDefinition` detected by `validate_store_vars`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
fn validate_term_vars(
    term: &XsdTerm,
    parent_ns: &[(String, String)],
    ctx: &VarCheckCtx<'_>,
    visited: &mut BTreeSet<(Option<String>, String, u8)>,
) -> DFDLResult<()> {
    let schema = ctx.schema;
    match term {
        XsdTerm::Element(el) => {
            // If this element is an `<xs:element ref="..."/>`, also validate the referenced global element once.
            if el.properties.meta().element_ref.is_some() {
                if let Some(target_g) = schema.top_level_elements.iter().find(|g| {
                    g.name.local_name == el.name.local_name && g.name.namespace == el.name.namespace
                }) {
                    let gkey = (
                        target_g.name.namespace.as_deref().map(String::from),
                        target_g.name.local_name.clone(),
                        0u8,
                    );
                    // Lookup the matching global element declaration by `(namespace, local_name)`.
                    if visited.insert(gkey) {
                        validate_term_vars(
                            &XsdTerm::Element(target_g.clone()),
                            parent_ns,
                            ctx,
                            visited,
                        )?;
                    }
                }
            }
            // Validate annotations and properties directly attached to this element.
            validate_store_vars(&el.properties, parent_ns, ctx, Some(&el.name.local_name))?;
            // Extend namespace scope with element-level declarations before descending into its type.
            let mut next_ns = parent_ns.to_vec();
            next_ns.extend_from_slice(el.properties.in_scope_namespaces());
            match &el.elem_type {
                XsdType::InlineSequence(seq) => {
                    validate_store_vars(&seq.properties, &next_ns, ctx, None)?;
                    // Sequence-local `xmlns` declarations shadow enclosing element bindings.
                    let mut seq_ns = next_ns;
                    seq_ns.extend_from_slice(seq.properties.in_scope_namespaces());
                    for m in &seq.members {
                        validate_term_vars(m, &seq_ns, ctx, visited)?;
                    }
                }
                XsdType::InlineChoice(ch) => {
                    validate_store_vars(&ch.properties, &next_ns, ctx, None)?;
                    // Choice-local `xmlns` declarations shadow enclosing element bindings.
                    let mut ch_ns = next_ns;
                    ch_ns.extend_from_slice(ch.properties.in_scope_namespaces());
                    for opt in &ch.options {
                        validate_term_vars(opt, &ch_ns, ctx, visited)?;
                    }
                }
                XsdType::Complex(q) => {
                    let ns_opt = dfdl_core::types::resolve_prefix_namespace(
                        q.prefix.as_deref(),
                        q.namespace.as_deref(),
                        &next_ns,
                    )
                    .map(String::from);
                    // Resolve as a named complex type (`kind_tag = 1`).
                    if let Some((_, ct_ty)) =
                        schema.find_named_complex_type(ns_opt.as_deref(), &q.local_name)
                    {
                        let key = (ns_opt.clone(), q.local_name.clone(), 1u8);
                        if visited.insert(key) {
                            match ct_ty {
                                XsdType::InlineSequence(seq) => {
                                    validate_term_vars(
                                        &XsdTerm::Sequence(seq.clone()),
                                        &next_ns,
                                        ctx,
                                        visited,
                                    )?;
                                }
                                XsdType::InlineChoice(ch) => {
                                    validate_term_vars(
                                        &XsdTerm::Choice(ch.clone()),
                                        &next_ns,
                                        ctx,
                                        visited,
                                    )?;
                                }
                                // Named complex types with simple/empty content have no child terms to walk.
                                _ => {}
                            }
                        }
                    }
                    // Named simple type references are also encoded as `XsdType::Complex`; walk any restriction chain (`kind_tag = 2`).
                    let mut cur_ns = ns_opt;
                    let mut cur_loc = q.local_name.clone();
                    while let Some(st) = schema.find_named_simple_type(cur_ns.as_deref(), &cur_loc)
                    {
                        let key = (
                            st.name.namespace.as_deref().map(String::from),
                            st.name.local_name.clone(),
                            2u8,
                        );
                        // Stop if this named simple type was already validated (prevents cycles).
                        if !visited.insert(key) {
                            break;
                        }
                        validate_store_vars(&st.local_props, &next_ns, ctx, None)?;
                        if let XsdType::Complex(nq) = &st.xsd_type {
                            // Resolve the base type QName against the simple type's own namespace bindings.
                            cur_ns = dfdl_core::types::resolve_prefix_namespace(
                                nq.prefix.as_deref(),
                                nq.namespace.as_deref(),
                                st.local_props.in_scope_namespaces(),
                            )
                            .map(String::from);
                            cur_loc = nq.local_name.clone();
                        } else {
                            // Reached a primitive XSD simple type; end of restriction chain.
                            break;
                        }
                    }
                }
                // Built-in `XsdType::Simple` has no nested type definitions to traverse.
                _ => {}
            }
        }
        XsdTerm::Sequence(seq) => {
            validate_store_vars(&seq.properties, parent_ns, ctx, None)?;
            // Push sequence-level namespace declarations before walking sequence members.
            let mut seq_ns = parent_ns.to_vec();
            seq_ns.extend_from_slice(seq.properties.in_scope_namespaces());
            for m in &seq.members {
                validate_term_vars(m, &seq_ns, ctx, visited)?;
            }
        }
        XsdTerm::Choice(ch) => {
            validate_store_vars(&ch.properties, parent_ns, ctx, None)?;
            // Push choice-level namespace declarations before walking branch options.
            let mut ch_ns = parent_ns.to_vec();
            ch_ns.extend_from_slice(ch.properties.in_scope_namespaces());
            for opt in &ch.options {
                validate_term_vars(opt, &ch_ns, ctx, visited)?;
            }
        }
        XsdTerm::GroupRef(q, props) => {
            // Validate properties attached directly to the `<xs:group ref="..."/>` site.
            validate_store_vars(props, parent_ns, ctx, None)?;
            // Expand the referenced named group sequence (`kind_tag = 3`) if not yet visited.
            if let Some((_, gseq)) = schema.named_groups.iter().find(|(gq, _)| {
                gq.local_name == q.local_name
                    && (q.namespace.is_none() || gq.namespace == q.namespace)
            }) {
                let gkey = (
                    q.namespace.as_deref().map(String::from),
                    q.local_name.clone(),
                    3u8,
                );
                if visited.insert(gkey) {
                    validate_term_vars(&XsdTerm::Sequence(gseq.clone()), parent_ns, ctx, visited)?;
                }
            }
        }
    }
    Ok(())
}

impl SchemaCompiler<'_> {
    /// Validates that all variable references in `setVariable`, `newVariableInstance`, and DFDL expressions reachable from `root_elem` resolve to declared variables.
    ///
    /// Inspects `schema.global_format`, named `defined_formats`, per-document
    /// `doc_formats`, and then recursively walks the XSD term graph rooted at
    /// `root_elem` (pre-seeding `visited` with `root_elem` as kind `0` to handle
    /// recursive root references cleanly).
    ///
    /// # Arguments
    ///
    /// * `schema` - Lowered schema containing variable definitions and format stores.
    /// * `root_elem` - Entry-point global element from which reachable components are walked.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if any reachable property
    /// store or expression references an undeclared namespace prefix or an
    /// undefined variable.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    pub(crate) fn validate_schema_var_refs(
        schema: &XsdSchema,
        root_elem: &XsdElement,
        disallow_extensions: bool,
    ) -> DFDLResult<()> {
        let ctx = VarCheckCtx {
            schema,
            disallow_extensions,
        };
        let root_ns = schema.global_format.in_scope_namespaces();
        // Validate expressions inside top-level default and named format definitions first.
        validate_store_vars(&schema.global_format, &[], &ctx, None)?;
        // Named `<dfdl:defineFormat>` stores inherit root global-format namespace bindings.
        for (_, fmt) in &schema.defined_formats {
            validate_store_vars(fmt, root_ns, &ctx, None)?;
        }
        // Per-document `<dfdl:format>` stores (for imported/included schema files) also inherit `root_ns`.
        for (_, doc_fmt) in &schema.doc_formats {
            validate_store_vars(doc_fmt, root_ns, &ctx, None)?;
        }
        // Validate expressions inside top-level `defineEscapeScheme` and `defineVariable/@defaultValue` (`AUD-H05`).
        for (_, esc_fmt) in &schema.defined_escape_schemes {
            validate_store_vars(esc_fmt, root_ns, &ctx, None)?;
        }
        for vdef in &schema.defined_variables {
            if let Some(ref def_val) = vdef.default_value {
                let mut v_ns = root_ns.to_vec();
                v_ns.extend(vdef.namespaces.iter().cloned());
                check_expr_vars(def_val, &schema.global_format, &v_ns, &ctx, None)?;
            }
        }
        // Seed `visited` with `root_elem` so self-recursive root element refs do not re-enter infinitely.
        let mut visited: BTreeSet<(Option<String>, String, u8)> = BTreeSet::new();
        visited.insert((
            root_elem.name.namespace.as_deref().map(String::from),
            root_elem.name.local_name.clone(),
            0u8,
        ));
        validate_term_vars(
            &XsdTerm::Element(root_elem.clone()),
            root_ns,
            &ctx,
            &mut visited,
        )?;
        Ok(())
    }

    /// Validates that local `xs:enumeration` facets on restricted named simple types are subsets of their base type's enumerations.
    ///
    /// For every named simple type in `schema.named_simple_types` that declares at
    /// least one `enumeration` binding, walks up its `XsdType::Complex` base-type
    /// restriction chain until it encounters the nearest ancestor simple type that
    /// also defines `enumeration` facets, verifying that every derived value
    /// appears in the base enumeration set.
    ///
    /// # Arguments
    ///
    /// * `schema` - Lowered schema containing `named_simple_types`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - A circular `simpleType` restriction chain is detected via `visited`.
    /// - Any local enumeration value on a derived type is absent from the nearest
    ///   ancestor simple type that constrains enumerations.
    ///
    /// # Examples
    ///
    /// ```text
    /// BaseType:    enumeration = {"A", "B", "C"}
    /// DerivedOk:   restriction(BaseType), enumeration = {"A", "C"}       -> Ok
    /// DerivedErr:  restriction(BaseType), enumeration = {"A", "Z"}       -> Error ("Z" missing)
    /// CyclicA/B:   CyclicA -> CyclicB -> CyclicA                         -> Error (circular)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(crate) fn validate_simple_type_enumeration_subsets(schema: &XsdSchema) -> DFDLResult<()> {
        for st in &schema.named_simple_types {
            let local_enums: Vec<&str> = st
                .local_props
                .bindings()
                .iter()
                .filter(|b| b.key == "enumeration")
                .map(|b| b.value.as_str())
                .collect();
            // Types without local enumeration facets inherit or leave enumerations unconstrained.
            if local_enums.is_empty() {
                continue;
            }
            let mut curr_type = &st.xsd_type;
            let mut curr_ns_bindings = st.local_props.in_scope_namespaces();
            // Track visited `(namespace, local_name)` pairs to reject cyclic `<xs:restriction>` chains.
            let mut visited: BTreeSet<(Option<String>, String)> = BTreeSet::new();
            visited.insert((
                st.name.namespace.as_deref().map(String::from),
                st.name.local_name.clone(),
            ));
            // Walk the base-type restriction chain as long as the base is a named QName (`XsdType::Complex`).
            while let XsdType::Complex(ref base_q) = curr_type {
                let base_ns = dfdl_core::types::resolve_prefix_namespace(
                    base_q.prefix.as_deref(),
                    base_q.namespace.as_deref(),
                    curr_ns_bindings,
                );
                let visit_key = (base_ns.map(String::from), base_q.local_name.clone());
                // Reject cyclic `<xs:simpleType>` restrictions before looping indefinitely.
                if !visited.insert(visit_key) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Circular simpleType restriction detected for '{}'",
                        st.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference, &msg));
                }
                if let Some(base_st) = schema.find_named_simple_type(base_ns, &base_q.local_name) {
                    let base_enums: Vec<&str> = base_st
                        .local_props
                        .bindings()
                        .iter()
                        .filter(|b| b.key == "enumeration")
                        .map(|b| b.value.as_str())
                        .collect();
                    // Stop at the nearest ancestor that declares enumerations; transitive ancestors were checked on their own pass.
                    if !base_enums.is_empty() {
                        for local_val in &local_enums {
                            // Exact string equality against the base `<xs:enumeration value="..."/>` list.
                            if !base_enums.contains(local_val) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Local enumerations must be a subset of base enumerations. Value '{}' on type '{}' is not present in base type '{}'",
                                    local_val, st.name.local_name, base_q.local_name
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidFacetRestriction,
                                    &msg,
                                ));
                            }
                        }
                        break;
                    }
                    // Continue climbing when an intermediate restricted simple type adds no enumeration facets.
                    curr_type = &base_st.xsd_type;
                    curr_ns_bindings = base_st.local_props.in_scope_namespaces();
                } else {
                    // Reached a built-in XSD primitive base type not stored in `named_simple_types`.
                    break;
                }
            }
        }
        Ok(())
    }

    /// Validates that model group expressions do not reference elements with polymorphic or inconsistent types across call sites.
    ///
    /// For every reusable `<xs:group>` in `schema.named_groups` referenced from
    /// two or more call sites (`sites.len() >= 2`), parses all DFDL expressions
    /// inside the group, extracts each `ExprAst::Path`, and resolves that path
    /// relative to every call site's ancestor stack. If the resolved target
    /// elements yield more than one distinct `ResolvedTargetKind` (for example,
    /// `xs:int` at one call site and `xs:string` or a complex type at another),
    /// compilation fails with a deterministic schema-definition diagnostic.
    /// Also invokes `validate_polymorphic_group_multiplicity` to catch
    /// scalar-vs-array step ambiguity.
    ///
    /// # Arguments
    ///
    /// * `schema` - Lowered schema containing `named_groups` and `top_level_elements`.
    ///
    /// # Examples
    ///
    /// ```text
    /// <xs:group name="G">
    ///   <xs:sequence dfdl:discriminator="{ ./flag eq 1 }"/>
    /// </xs:group>
    /// Site 1: <xs:element name="A"> <xs:element name="flag" type="xs:int"/>    <xs:group ref="G"/> </xs:element>
    /// Site 2: <xs:element name="B"> <xs:element name="flag" type="xs:string"/> <xs:group ref="G"/> </xs:element>
    /// -> Error: expression `flag` resolves to both `int` and `string` across call sites.
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when any expression path inside
    /// a multi-site named group resolves to incompatible element types or
    /// ambiguous scalar/array multiplicity across call sites.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    pub(crate) fn validate_polymorphic_group_expressions(
        &self,
        schema: &XsdSchema,
    ) -> DFDLResult<()> {
        // Fast-path skip when the schema declares no reusable `<xs:group>` definitions.
        if schema.named_groups.is_empty() {
            return Ok(());
        }

        for (group_qname, group_seq) in &schema.named_groups {
            // Collect every enclosing element ancestor chain where `group_qname` is referenced.
            let mut sites: Vec<GroupCallSite<'_>> = Vec::new();
            let mut ancestors = Vec::new();
            for el in &schema.top_level_elements {
                collect_sites_in_elem(schema, el, group_qname, &mut ancestors, &mut sites);
            }
            // Single-use groups cannot exhibit cross-site type polymorphism.
            if sites.len() < 2 {
                continue;
            }

            // Extract every expression inside the reusable group along with its evaluation context flag.
            let mut group_exprs = Vec::new();
            collect_group_seq_expr_specs(group_seq, false, &mut group_exprs);

            for (raw_expr, is_set_var, on_child_elem) in group_exprs {
                // Skip literal property values and defer syntax errors to expression parsing.
                let Some(body) = dfdl_core::expr::PropertySyntax::parse(&raw_expr).as_expression()
                else {
                    continue;
                };
                let Ok(ast) = parse_expr(body) else {
                    continue;
                };
                let mut paths = Vec::new();
                collect_ast_paths(&ast, &mut paths);
                for path in paths {
                    let expr_str = format_infoset_path(&path);
                    let mut resolved_targets: Vec<(&XsdElement, ResolvedTargetKind)> = Vec::new();
                    let mut distinct_kinds: Vec<ResolvedTargetKind> = Vec::new();
                    // Resolve the path at each call site and track all distinct target types observed.
                    for site in &sites {
                        if let Some(target_el) =
                            resolve_path_at_site(schema, site, &path, on_child_elem)
                        {
                            let kind = target_kind_of(schema, target_el);
                            if !distinct_kinds.contains(&kind) {
                                distinct_kinds.push(kind.clone());
                            }
                            resolved_targets.push((target_el, kind));
                        }
                    }
                    // Consistent type (or unresolvable at all sites) is permitted here.
                    if distinct_kinds.len() <= 1 {
                        continue;
                    }

                    // Order targets deterministically without hardcoding fixture filenames or line numbers.
                    let mut details = Vec::new();
                    let mut src_file: Option<String> = None;
                    // Reverse iteration reports the conflicting targets in schema-expected order and deduplicates descriptions.
                    for (el, kind) in resolved_targets.iter().rev() {
                        // Render simple types using their XSD primitive name (e.g. `int type`).
                        let type_desc = match kind {
                            ResolvedTargetKind::Complex => String::from("complex type"),
                            ResolvedTargetKind::Simple(st) => {
                                alloc::format!("{} type", st.xsd_name())
                            }
                        };
                        // Include source line number when available from lowered element metadata.
                        let loc_part = match el.properties.meta().source_line {
                            Some(line) => alloc::format!("at Location line {}", line),
                            None => String::from("at Location"),
                        };
                        // Recover the best available source filename from `doc_key` (ignoring synthetic `__doc:`/`anon` keys) or compiler `source_name`.
                        if src_file.is_none() {
                            if let Some(dk) = el.properties.meta().doc_key.as_deref() {
                                if !dk.starts_with("__doc:") {
                                    let clean = dk.strip_prefix("doc:").unwrap_or(dk);
                                    let base = clean.rsplit('/').next().unwrap_or(clean);
                                    if !base.is_empty() && !base.starts_with("anon") {
                                        src_file = Some(String::from(base));
                                    }
                                }
                            }
                            if src_file.is_none() {
                                if let Some(ref sname) = self.source_name {
                                    let base = sname.rsplit('/').next().unwrap_or(sname);
                                    if !base.is_empty() {
                                        src_file = Some(String::from(base));
                                    }
                                }
                            }
                        }
                        let detail = alloc::format!(
                            "element {} in expression {} with {} {}",
                            el.name.local_name,
                            expr_str,
                            type_desc,
                            loc_part
                        );
                        // Avoid repeating identical target descriptions when multiple sites resolve to the same declaration.
                        if !details.contains(&detail) {
                            details.push(detail);
                        }
                    }
                    // Tag diagnostics originating from `dfdl:setVariable` value expressions for clarity.
                    let set_var_suffix = if is_set_var {
                        " (dfdl:setVariable)"
                    } else {
                        ""
                    };
                    let file_suffix = src_file
                        .as_deref()
                        .map_or_else(String::new, |f| alloc::format!(" {}", f));
                    let err_msg = alloc::format!(
                        "Schema Definition Error: Feature not yet implemented: Expression {} is inconsistent: {}{}{}",
                        expr_str,
                        details.join(", "),
                        set_var_suffix,
                        file_suffix
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::ExpressionSyntax,
                        &err_msg,
                    ));
                }
            }
        }

        // After type consistency succeeds, verify sibling array-vs-scalar multiplicity consistency across call sites.
        Self::validate_polymorphic_group_multiplicity(schema)?;
        Ok(())
    }

    /// Detects unpredicated path steps inside reusable named groups that could refer to either
    /// an array or a non-array sibling element depending on which caller invokes the group.
    ///
    /// Scans all caller `<xs:sequence>` scopes in `top_level_elements` and
    /// `named_complex_types` that contain a `<xs:group ref="..."/>` to each named
    /// group. When a group has two or more caller sequences, records whether each
    /// sibling element name appears as a scalar (`maxOccurs == 1`) and/or as an
    /// array (`maxOccurs > 1` or `unbounded`), then checks every parsed group
    /// expression AST via `check_ast_for_ambiguous_steps`.
    ///
    /// # Arguments
    ///
    /// * `schema` - Lowered schema containing `named_groups`, `top_level_elements`, and `named_complex_types`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if an unpredicated path step
    /// outside `fn:count(...)` and `fn:exists(...)` targets a sibling name that
    /// is both scalar in one caller scope and an array in another.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    fn validate_polymorphic_group_multiplicity(schema: &XsdSchema) -> DFDLResult<()> {
        for (group_qname, group_seq) in &schema.named_groups {
            // Gather all `<xs:sequence>` scopes that directly reference `group_qname`,
            // scanning both top-level elements and named complex types.
            let mut scopes: Vec<&XsdSequence> = Vec::new();
            for el in &schema.top_level_elements {
                collect_caller_scopes_in_elem(el, group_qname, &mut scopes);
            }
            for (_, ty) in &schema.named_complex_types {
                match ty {
                    XsdType::InlineSequence(seq) => {
                        collect_caller_scopes_in_seq(seq, group_qname, &mut scopes);
                    }
                    XsdType::InlineChoice(ch) => {
                        collect_caller_scopes_in_choice(ch, group_qname, &mut scopes);
                    }
                    _ => {}
                }
            }
            // A group invoked in fewer than two caller scopes cannot exhibit cross-caller multiplicity ambiguity.
            if scopes.len() < 2 {
                continue;
            }

            // Map each sibling element local name to `(seen_as_scalar, seen_as_array)`.
            // Note: `max_occurs == Some(0)` sets neither flag (`is_scalar` nor `is_array`).
            let mut multiplicity: BTreeMap<String, (bool, bool)> = BTreeMap::new();
            for scope in &scopes {
                for m in &scope.members {
                    if let XsdTerm::Element(sibling) = m {
                        let is_array = sibling.max_occurs.is_none() || sibling.max_occurs > Some(1);
                        let is_scalar = sibling.max_occurs == Some(1);
                        let entry = multiplicity
                            .entry(sibling.name.local_name.clone())
                            .or_insert((false, false));
                        entry.0 |= is_scalar;
                        entry.1 |= is_array;
                    }
                }
            }

            // Check every parseable expression inside the group against the aggregated sibling multiplicity map.
            let mut exprs = Vec::new();
            collect_group_seq_expr_specs(group_seq, false, &mut exprs);
            for (raw_expr, _, _) in exprs {
                if let Some(inner) =
                    dfdl_core::expr::PropertySyntax::parse(&raw_expr).as_expression()
                {
                    let ast = dfdl_core::expr::parse_expr_sde(inner)?;
                    check_ast_for_ambiguous_steps(&ast, &multiplicity)?;
                }
            }
        }
        Ok(())
    }
}

/// Captures the enclosing element ancestor chain at a single `<xs:group ref="..."/>` call site.
///
/// The slice starts at the top-level element (`index 0`) and ends at the
/// innermost `<xs:element>` containing the `<xs:group ref="..."/>`, enabling
/// relative XPath `..` navigation during static polymorphic path checking.
#[derive(Clone)]
struct GroupCallSite<'a> {
    /// Stack of enclosing `XsdElement` nodes from the top-level root element (`index 0`)
    /// down to the immediate element containing the group reference (`last()`).
    ancestors: Vec<&'a XsdElement>,
}

/// Simplified target classification used to detect polymorphic expression targets across group call sites.
///
/// Two call sites are considered type-compatible only when every resolved target
/// maps to the exact same `ResolvedTargetKind` variant (including matching
/// primitive `DfdlSimpleType` variants).
#[derive(Clone, PartialEq, Eq)]
enum ResolvedTargetKind {
    /// Element resolves to a primitive or restricted `DfdlSimpleType`.
    Simple(DfdlSimpleType),
    /// Element resolves to a complex type (or an unresolved named type treated as complex).
    Complex,
}

/// Collects all direct child `XsdElement` declarations reachable inside `ty`, flattening inline model groups and group refs.
///
/// Traverses inline sequences, inline choices, and referenced named groups and
/// named complex types, stopping if group/type nesting exceeds `depth > 16` to
/// prevent non-termination on recursive type or group definitions.
///
/// # Arguments
///
/// * `schema` - Lowered schema used to resolve `XsdTerm::GroupRef` and `XsdType::Complex`.
/// * `ty` - Element type whose child element declarations are collected.
/// * `depth` - Current recursion depth across named groups/complex types (0-based; bounded at 16).
///
/// # Returns
///
/// Ordered vector of borrowed `&'a XsdElement` child candidates visible under `ty`.
fn elem_children_in_type<'a>(
    schema: &'a XsdSchema,
    ty: &'a XsdType,
    depth: usize,
) -> Vec<&'a XsdElement> {
    /// Recursively flattens model-group terms into `out`, incrementing `depth` when expanding a `GroupRef`.
    fn walk_term<'a>(
        schema: &'a XsdSchema,
        term: &'a XsdTerm,
        depth: usize,
        out: &mut Vec<&'a XsdElement>,
    ) {
        // Abort if nested group/complex-type expansion exceeds the cycle-safety bound.
        if depth > 16 {
            return;
        }
        match term {
            // Direct element members terminate flattening and become visible child candidates.
            XsdTerm::Element(el) => out.push(el),
            // Inline model-group sequences/choices expose their child elements transparently at the same depth.
            XsdTerm::Sequence(seq) => {
                for m in &seq.members {
                    walk_term(schema, m, depth, out);
                }
            }
            XsdTerm::Choice(ch) => {
                for opt in &ch.options {
                    walk_term(schema, opt, depth, out);
                }
            }
            XsdTerm::GroupRef(q, _) => {
                // Expand the referenced named group at `depth + 1`.
                if let Some((_, gseq)) = schema.named_groups.iter().find(|(gq, _)| {
                    gq.local_name == q.local_name
                        && (q.namespace.is_none() || gq.namespace == q.namespace)
                }) {
                    for m in &gseq.members {
                        walk_term(schema, m, depth.saturating_add(1), out);
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    // Guard against cyclic named complex-type definitions.
    if depth > 16 {
        return out;
    }
    match ty {
        XsdType::InlineSequence(seq) => {
            for m in &seq.members {
                walk_term(schema, m, depth, &mut out);
            }
        }
        XsdType::InlineChoice(ch) => {
            for opt in &ch.options {
                walk_term(schema, opt, depth, &mut out);
            }
        }
        XsdType::Complex(q) => {
            // Follow named complex-type reference at `depth + 1` to expose its child elements.
            if let Some((_, named_ty)) =
                schema.find_named_complex_type(q.namespace.as_deref(), &q.local_name)
            {
                return elem_children_in_type(schema, named_ty, depth.saturating_add(1));
            }
        }
        // Simple types have no element children.
        _ => {}
    }
    out
}

/// Walks an element's inline content model, pushing `el` onto `ancestors` while recording call sites of `group_qname`.
///
/// Maintains the `ancestors` stack using push/pop symmetry around recursion into
/// `InlineSequence` and `InlineChoice` bodies.
///
/// # Arguments
///
/// * `schema` - Lowered schema context passed through to term traversal.
/// * `el` - Current enclosing `XsdElement` being entered.
/// * `group_qname` - Target named group `QName` being searched for.
/// * `ancestors` - Mutable element stack representing the path from root to `el`.
/// * `sites` - Output list of discovered `GroupCallSite` entries.
fn collect_sites_in_elem<'a>(
    schema: &'a XsdSchema,
    el: &'a XsdElement,
    group_qname: &QName,
    ancestors: &mut Vec<&'a XsdElement>,
    sites: &mut Vec<GroupCallSite<'a>>,
) {
    // Push `el` before traversing its inline complex type so `ancestors` reflects the full path.
    ancestors.push(el);
    match &el.elem_type {
        XsdType::InlineSequence(seq) => {
            for m in &seq.members {
                collect_sites_in_term(schema, m, group_qname, ancestors, sites);
            }
        }
        XsdType::InlineChoice(ch) => {
            for opt in &ch.options {
                collect_sites_in_term(schema, opt, group_qname, ancestors, sites);
            }
        }
        // Simple or external named types do not contain inline group references.
        _ => {}
    }
    // Restore the caller's ancestor stack upon leaving `el`.
    ancestors.pop();
}

/// Recursively inspects a model-group term for `<xs:group ref="..."/>` matches against `group_qname`.
///
/// When a matching `XsdTerm::GroupRef` is encountered, snapshots the current
/// `ancestors` stack into `sites`. Namespace comparison allows an unprefixed
/// group reference (`q.namespace.is_none()`) to match `group_qname`.
///
/// # Arguments
///
/// * `schema` - Lowered schema context.
/// * `term` - Current `XsdTerm` under inspection.
/// * `group_qname` - Qualified name of the target reusable group.
/// * `ancestors` - Active element ancestor stack at this term position.
/// * `sites` - Output list of matched `GroupCallSite` records.
fn collect_sites_in_term<'a>(
    schema: &'a XsdSchema,
    term: &'a XsdTerm,
    group_qname: &QName,
    ancestors: &mut Vec<&'a XsdElement>,
    sites: &mut Vec<GroupCallSite<'a>>,
) {
    match term {
        // Recurse into child elements to push them onto `ancestors`.
        XsdTerm::Element(el) => collect_sites_in_elem(schema, el, group_qname, ancestors, sites),
        // Inline sequences and choices do not introduce an infoset element level in `ancestors`.
        XsdTerm::Sequence(seq) => {
            for m in &seq.members {
                collect_sites_in_term(schema, m, group_qname, ancestors, sites);
            }
        }
        XsdTerm::Choice(ch) => {
            for opt in &ch.options {
                collect_sites_in_term(schema, opt, group_qname, ancestors, sites);
            }
        }
        XsdTerm::GroupRef(q, _) => {
            // Allow unprefixed local refs (`q.namespace.is_none()`) to match the group definition.
            let ns_matches = match (&group_qname.namespace, &q.namespace) {
                (Some(gn), Some(qn)) => gn == qn,
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => q.namespace.is_none(),
            };
            // Snapshot the enclosing element ancestor stack at this matching call site.
            if q.local_name == group_qname.local_name && ns_matches {
                sites.push(GroupCallSite {
                    ancestors: ancestors.clone(),
                });
            }
        }
    }
}

/// Collects raw expression strings and evaluation-context flags from a sequence inside a named group.
///
/// Extracts `dfdl:setVariable`, `dfdl:discriminator`, and `dfdl:assert`
/// expressions from `seq.properties`, then recurses into `seq.members`. Each
/// tuple in `exprs` encodes `(raw_expr, is_set_variable, on_child_elem)`, where
/// `on_child_elem` is `true` when the expression is evaluated with an element
/// inside the group (rather than the group's caller element) as context.
///
/// # Arguments
///
/// * `seq` - Sequence node inside the named group definition.
/// * `on_child_elem` - Whether `seq` is nested inside an element declared by the group.
/// * `exprs` - Accumulator of `(raw_expr, is_set_var, on_child_elem)` tuples.
fn collect_group_seq_expr_specs(
    seq: &XsdSequence,
    on_child_elem: bool,
    exprs: &mut Vec<(String, bool, bool)>,
) {
    // Collect `setVariable`, `discriminator`, and `assert` expressions bound directly to the sequence.
    for (_, v) in seq.properties.set_variables() {
        exprs.push((v.clone(), true, on_child_elem));
    }
    if let Some(d) = seq.properties.get_property("discriminator") {
        exprs.push((String::from(d), false, on_child_elem));
    }
    for a in seq.properties.asserts() {
        exprs.push((a.test_expr.clone(), false, on_child_elem));
    }
    // Recurse into sequence members preserving `on_child_elem`.
    for m in &seq.members {
        collect_group_term_expr_specs(m, on_child_elem, exprs);
    }
}

/// Collects raw expression strings and evaluation-context flags from a choice inside a named group.
///
/// Captures `dfdl:choiceDispatchKey` from `ch.properties` and recurses into each
/// branch option via `collect_group_term_expr_specs`.
///
/// # Arguments
///
/// * `ch` - Choice node inside the named group definition.
/// * `on_child_elem` - Whether `ch` is nested inside a group-owned child element.
/// * `exprs` - Accumulator of `(raw_expr, is_set_var, on_child_elem)` tuples.
fn collect_group_choice_expr_specs(
    ch: &XsdChoice,
    on_child_elem: bool,
    exprs: &mut Vec<(String, bool, bool)>,
) {
    // Extract direct-dispatch key expressions on `<xs:choice>` before descending into branch options.
    if let Some(key) = ch.properties.get_property("choiceDispatchKey") {
        exprs.push((String::from(key), false, on_child_elem));
    }
    for opt in &ch.options {
        collect_group_term_expr_specs(opt, on_child_elem, exprs);
    }
}

/// Dispatches expression-spec collection across any `XsdTerm` inside a named group.
///
/// Expressions attached directly to a child `XsdElement` (or its inline complex
/// type) set `on_child_elem = true` because relative XPath steps on those
/// expressions start one level deeper than expressions on the group sequence
/// itself (e.g., `../sibling` from a child element vs `sibling` from the
/// group sequence).
///
/// # Arguments
///
/// * `term` - Current term inside the reusable group.
/// * `on_child_elem` - Current element-nesting context flag.
/// * `exprs` - Accumulator of `(raw_expr, is_set_var, on_child_elem)` tuples.
fn collect_group_term_expr_specs(
    term: &XsdTerm,
    on_child_elem: bool,
    exprs: &mut Vec<(String, bool, bool)>,
) {
    match term {
        XsdTerm::Sequence(seq) => collect_group_seq_expr_specs(seq, on_child_elem, exprs),
        XsdTerm::Choice(ch) => collect_group_choice_expr_specs(ch, on_child_elem, exprs),
        XsdTerm::Element(el) => {
            // Element-level `setVariable` and value/length/occurs properties evaluate in the child element's context (`true`).
            for (_, v) in el.properties.set_variables() {
                exprs.push((v.clone(), true, true));
            }
            for prop in ["inputValueCalc", "outputValueCalc", "length", "occursCount"] {
                if let Some(v) = el.properties.get_property(prop) {
                    exprs.push((String::from(v), false, true));
                }
            }
            // Inline complex types under a group element inherit `on_child_elem = true`.
            match &el.elem_type {
                XsdType::InlineSequence(seq) => collect_group_seq_expr_specs(seq, true, exprs),
                XsdType::InlineChoice(ch) => collect_group_choice_expr_specs(ch, true, exprs),
                _ => {}
            }
        }
        XsdTerm::GroupRef(_, props) => {
            // Nested group references only contribute `setVariable` bindings attached at the ref site.
            for (_, v) in props.set_variables() {
                exprs.push((v.clone(), true, on_child_elem));
            }
        }
    }
}

/// Resolves an `InfosetPath` to a target `XsdElement` in the context of a specific `GroupCallSite`.
///
/// Supports both absolute paths (anchored at `schema.top_level_elements`) and
/// relative paths starting with `.` or `..` steps relative to `site.ancestors`.
/// When `on_child_elem` is `true`, the virtual evaluation cursor starts one level
/// below `site.ancestors.last()` (at the group-local child element), so a single
/// `..` step navigates back to `site.ancestors.last()`.
///
/// # Examples
///
/// ```text
/// ancestors = [root, rec]
///   on_child_elem = false, path = "hdr/len" -> root -> rec -> hdr -> len
///   on_child_elem = true,  path = "../len"  -> starts at idx=2, ".." -> idx=1 (rec) -> len
///   on_child_elem = false, path = "../../x" -> climbs past root (idx=-1) -> None
/// ```
///
/// # Arguments
///
/// * `schema` - Lowered schema used to look up top-level elements and child elements.
/// * `site` - Call site providing the enclosing element `ancestors` stack.
/// * `path` - Parsed `InfosetPath` from an expression inside the named group.
/// * `on_child_elem` - Whether the expression is evaluated on a child element inside the group.
///
/// # Returns
///
/// `Some(&XsdElement)` if every step resolves cleanly, or `None` if the path
/// climbs past the root, contains mid-path `.`/`..` steps, or references an
/// element not found at this site.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn resolve_path_at_site<'a>(
    schema: &'a XsdSchema,
    site: &GroupCallSite<'a>,
    path: &InfosetPath,
    on_child_elem: bool,
) -> Option<&'a XsdElement> {
    // Anchor relative index at the immediate enclosing element (`len - 1`), or `+ 1` for child elements.
    let mut idx: isize = isize::try_from(site.ancestors.len()).ok()?.checked_sub(1)?;
    if on_child_elem {
        idx = idx.checked_add(1)?;
    }
    let steps = path.steps();
    let mut step_pos = 0usize;
    if path.is_absolute() {
        // Match the first step of `/root/...` against schema top-level element declarations.
        let first = steps.first()?;
        let mut curr: &'a XsdElement = schema
            .top_level_elements
            .iter()
            .find(|el| el.name.local_name == first.local_name())?;
        // Walk each subsequent child element step down from the matched root element.
        for st in steps.get(1..).unwrap_or(&[]) {
            // Self/parent axes mid-path after absolute root descent are not supported here.
            if st.is_self() || st.is_parent() {
                return None;
            }
            let children = elem_children_in_type(schema, &curr.elem_type, 0);
            curr = children
                .into_iter()
                .find(|c| c.name.local_name == st.local_name())?;
        }
        return Some(curr);
    }
    // Consume leading `.` and `..` navigation steps to adjust the ancestor index.
    while let Some(st) = steps.get(step_pos) {
        if st.is_self() {
            // Self axis `.` keeps the current cursor unchanged.
            step_pos = step_pos.saturating_add(1);
        } else if st.is_parent() {
            // Parent axis `..` climbs one enclosing element level (guarding against isize underflow).
            idx = idx.checked_sub(1)?;
            step_pos = step_pos.saturating_add(1);
        } else {
            // First named element step ends the leading axis prefix.
            break;
        }
    }
    // Climbing above the root ancestor (or failing to step back from `on_child_elem`) yields no target.
    if idx < 0 {
        return None;
    }
    // Index into `site.ancestors` (returns `None` if `on_child_elem` left `idx == ancestors.len()` without a `..`).
    let mut curr: &'a XsdElement = *site.ancestors.get(usize::try_from(idx).ok()?)?;
    // Descend through remaining named child-element steps.
    for st in steps.get(step_pos..).unwrap_or(&[]) {
        // Mid-path `.`/`..` axes are not resolved here; return `None` conservatively.
        if st.is_parent() || st.is_self() {
            return None;
        }
        let children = elem_children_in_type(schema, &curr.elem_type, 0);
        curr = children
            .into_iter()
            .find(|c| c.name.local_name == st.local_name())?;
    }
    Some(curr)
}

/// Classifies an `XsdElement`'s resolved type as `ResolvedTargetKind::Simple` or `ResolvedTargetKind::Complex`.
///
/// Follows named simple-type restriction chains up to 17 hops (`0..=16`) to
/// uncover the underlying primitive `DfdlSimpleType`, treating unresolved or
/// non-simple types as `ResolvedTargetKind::Complex`.
///
/// # Arguments
///
/// * `schema` - Lowered schema used to resolve named simple-type bases.
/// * `el` - Target `XsdElement` whose effective type kind is queried.
///
/// # Returns
///
/// `ResolvedTargetKind::Simple(prim)` for built-in or derived simple types, or
/// `ResolvedTargetKind::Complex` otherwise.
fn target_kind_of(schema: &XsdSchema, el: &XsdElement) -> ResolvedTargetKind {
    match &el.elem_type {
        XsdType::Simple(st) => ResolvedTargetKind::Simple(*st),
        XsdType::Complex(q) => {
            // Named simple types are represented as `XsdType::Complex(q)` until resolved in `named_simple_types`.
            if let Some(st) = schema.find_named_simple_type(q.namespace.as_deref(), &q.local_name) {
                let mut curr = &st.xsd_type;
                // Bound restriction-chain traversal to avoid infinite loops on malformed cyclic simple types.
                for _ in 0..=16 {
                    let XsdType::Complex(ref next_q) = curr else {
                        break;
                    };
                    if let Some(next_st) = schema
                        .find_named_simple_type(next_q.namespace.as_deref(), &next_q.local_name)
                    {
                        curr = &next_st.xsd_type;
                    } else {
                        // Unresolved base type falls back to conservative `Complex` classification.
                        return ResolvedTargetKind::Complex;
                    }
                }
                if let XsdType::Simple(prim) = curr {
                    ResolvedTargetKind::Simple(*prim)
                } else {
                    ResolvedTargetKind::Complex
                }
            } else {
                // Not a named simple type; treat as complex type.
                ResolvedTargetKind::Complex
            }
        }
        // Inline sequences/choices resolve as complex types.
        _ => ResolvedTargetKind::Complex,
    }
}

/// Collects every enclosing `XsdSequence` inside `elem`'s inline complex type that references `group_qname`.
///
/// # Arguments
///
/// * `elem` - Element whose inline sequence or choice body is searched.
/// * `group_qname` - Qualified name of the reusable group being analyzed.
/// * `out` - Output list receiving references to caller `XsdSequence` scopes.
fn collect_caller_scopes_in_elem<'a>(
    elem: &'a XsdElement,
    group_qname: &QName,
    out: &mut Vec<&'a XsdSequence>,
) {
    match &elem.elem_type {
        XsdType::InlineSequence(seq) => collect_caller_scopes_in_seq(seq, group_qname, out),
        XsdType::InlineChoice(ch) => collect_caller_scopes_in_choice(ch, group_qname, out),
        // Named complex types are scanned at top level in `validate_polymorphic_group_multiplicity`.
        _ => {}
    }
}

/// Appends `seq` to `out` if any direct member is a `GroupRef` matching `group_qname`, then recurses into nested terms.
///
/// # Arguments
///
/// * `seq` - Candidate caller `XsdSequence`.
/// * `group_qname` - Qualified name of the reusable group being analyzed.
/// * `out` - Output list receiving matching `XsdSequence` references.
fn collect_caller_scopes_in_seq<'a>(
    seq: &'a XsdSequence,
    group_qname: &QName,
    out: &mut Vec<&'a XsdSequence>,
) {
    // Check direct members for a matching `<xs:group ref="..."/>` so sibling elements of `seq` are captured.
    let references_group = seq.members.iter().any(|m| match m {
        XsdTerm::GroupRef(q, _) => {
            q.local_name == group_qname.local_name
                && (q.namespace.is_none() || q.namespace == group_qname.namespace)
        }
        _ => false,
    });
    if references_group {
        out.push(seq);
    }
    // Continue searching nested elements, sequences, and choices for additional call sites.
    for m in &seq.members {
        match m {
            XsdTerm::Element(el) => collect_caller_scopes_in_elem(el, group_qname, out),
            XsdTerm::Sequence(s) => collect_caller_scopes_in_seq(s, group_qname, out),
            XsdTerm::Choice(c) => collect_caller_scopes_in_choice(c, group_qname, out),
            // GroupRefs are leaves here; named group definitions are not re-expanded as caller scopes.
            XsdTerm::GroupRef(_, _) => {}
        }
    }
}

/// Recursively searches every option of an `XsdChoice` for caller sequences referencing `group_qname`.
///
/// # Arguments
///
/// * `ch` - Choice node to descend through.
/// * `group_qname` - Qualified name of the reusable group being analyzed.
/// * `out` - Output list receiving matching `XsdSequence` references.
fn collect_caller_scopes_in_choice<'a>(
    ch: &'a XsdChoice,
    group_qname: &QName,
    out: &mut Vec<&'a XsdSequence>,
) {
    // Inspect each branch option; only sequences directly enclosing a `GroupRef` are recorded.
    for opt in &ch.options {
        match opt {
            XsdTerm::Element(el) => collect_caller_scopes_in_elem(el, group_qname, out),
            XsdTerm::Sequence(s) => collect_caller_scopes_in_seq(s, group_qname, out),
            XsdTerm::Choice(c) => collect_caller_scopes_in_choice(c, group_qname, out),
            XsdTerm::GroupRef(_, _) => {}
        }
    }
}

/// Checks an expression AST for unpredicated path steps whose target name is both scalar and array across group call sites.
///
/// Walks `ExprAst` nodes recursively. Arguments to `fn:count(...)` and
/// `fn:exists(...)` are intentionally exempt because DFDL allows those functions
/// to operate uniformly on both scalar and array node sets without an index
/// predicate. Any other unpredicated step (`index_predicate.is_none()` and
/// `predicate_expr.is_none()`) whose `local_name` has `(has_scalar, has_array) == (true, true)`
/// in `multiplicity` triggers a `SchemaDefinition` error.
///
/// # Examples
///
/// ```text
/// Caller A: <xs:sequence> <xs:element name="item" maxOccurs="1"/>         <xs:group ref="g"/> </xs:sequence>
/// Caller B: <xs:sequence> <xs:element name="item" maxOccurs="unbounded"/> <xs:group ref="g"/> </xs:sequence>
///
/// Inside group `g`:
///   { ../item + 1 }        -> Error (unpredicated `item` is ambiguous: scalar vs array)
///   { ../item[1] + 1 }     -> Ok    (index predicate disambiguates)
///   { fn:count(../item) }  -> Ok    (`count` accepts both scalar and array node sets)
/// ```
///
/// # Arguments
///
/// * `ast` - Parsed expression AST inside a multi-site reusable group.
/// * `multiplicity` - Map from sibling element local name to `(seen_as_scalar, seen_as_array)`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when an ambiguous unpredicated path
/// step is encountered outside `count`/`exists`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
fn check_ast_for_ambiguous_steps(
    ast: &ExprAst,
    multiplicity: &BTreeMap<String, (bool, bool)>,
) -> DFDLResult<()> {
    match ast {
        ExprAst::Path(ref path) => {
            for step in path.steps() {
                // Axis steps (`.` and `..`) never refer to sibling element multiplicity directly.
                if step.is_self() || step.is_parent() {
                    continue;
                }
                let has_pred = step.index_predicate.is_some() || step.predicate_expr.is_some();
                if !has_pred {
                    let target = step.local_name();
                    // Fail if `target` appears as both scalar (`maxOccurs=1`) and array (`maxOccurs>1`/`unbounded`).
                    if let Some(&(has_scalar, has_array)) = multiplicity.get(target) {
                        if has_scalar && has_array {
                            let msg = alloc::format!(
                                "Schema Definition Error: Path step is ambiguous: '{}' can be to an array or a non-array element depending on context",
                                target
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                    }
                }
            }
        }
        // Recurse into all conditional subexpressions.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            check_ast_for_ambiguous_steps(cond, multiplicity)?;
            check_ast_for_ambiguous_steps(then_expr, multiplicity)?;
            check_ast_for_ambiguous_steps(else_expr, multiplicity)?;
        }
        // Recurse into unary and binary operator operands.
        ExprAst::Unary { expr, .. } => check_ast_for_ambiguous_steps(expr, multiplicity)?,
        ExprAst::Binary { left, right, .. } => {
            check_ast_for_ambiguous_steps(left, multiplicity)?;
            check_ast_for_ambiguous_steps(right, multiplicity)?;
        }
        ExprAst::FnCall { ref name, ref args } => {
            let local = name.local_name.as_str();
            // `fn:count()` and `fn:exists()` accept either scalar or array sequences unambiguously.
            if local != "count" && local != "exists" {
                for arg in args {
                    check_ast_for_ambiguous_steps(arg, multiplicity)?;
                }
            }
        }
        // Literals and variables contain no infoset path steps.
        _ => {}
    }
    Ok(())
}
