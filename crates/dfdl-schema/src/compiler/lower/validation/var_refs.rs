//! Variable reference, extension-function, and path-expression validation on AST nodes.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::ExprAst;
use dfdl_core::types::{InfosetPath, QName};
use dfdl_hir::properties::PropertyStore;

use crate::xsd_ast::{XsdElement, XsdSchema, XsdTerm, XsdType};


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
pub(super) fn collect_ast_paths(ast: &ExprAst, out: &mut Vec<InfosetPath>) {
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
pub(super) fn format_infoset_path(path: &InfosetPath) -> String {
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

