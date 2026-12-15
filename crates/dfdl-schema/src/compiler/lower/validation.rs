//! Semantic validation passes performed during lower.
//!
//! Includes simple type enumeration subset validation and polymorphic model group expression checks.
//!
//! Normative reference: [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217), [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{parse_expr, ExprAst, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::{InfosetPath, QName};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

fn is_dfdl_predefined_var_ns(ns: &str) -> bool {
    matches!(
        ns,
        "http://www.ogf.org/dfdl/dfdl-1.0/"
            | "http://www.ogf.org/dfdl/dfdl-1.0/extensions"
            | "http://www.dfdl.org/7793"
    )
}

fn collect_ast_variables(ast: &ExprAst, out: &mut Vec<QName>) {
    match ast {
        ExprAst::Variable(q) => out.push(q.clone()),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_ast_variables(cond, out);
            collect_ast_variables(then_expr, out);
            collect_ast_variables(else_expr, out);
        }
        ExprAst::Unary { expr, .. } => collect_ast_variables(expr, out),
        ExprAst::Binary { left, right, .. } => {
            collect_ast_variables(left, out);
            collect_ast_variables(right, out);
        }
        ExprAst::FnCall { args, .. } => {
            for a in args {
                collect_ast_variables(a, out);
            }
        }
        _ => {}
    }
}

fn collect_ast_paths(ast: &ExprAst, out: &mut Vec<InfosetPath>) {
    match ast {
        ExprAst::Path(p) => out.push(p.clone()),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_ast_paths(cond, out);
            collect_ast_paths(then_expr, out);
            collect_ast_paths(else_expr, out);
        }
        ExprAst::Unary { expr, .. } => collect_ast_paths(expr, out),
        ExprAst::Binary { left, right, .. } => {
            collect_ast_paths(left, out);
            collect_ast_paths(right, out);
        }
        ExprAst::FnCall { args, .. } => {
            for a in args {
                collect_ast_paths(a, out);
            }
        }
        _ => {}
    }
}

fn format_infoset_path(path: &InfosetPath) -> String {
    let mut out = String::new();
    let steps = path.steps();
    let start = if !path.is_absolute()
        && steps.len() > 1
        && steps.first().is_some_and(|s| s.is_self())
    {
        1
    } else {
        0
    };
    if path.is_absolute() {
        out.push('/');
    }
    for (idx, step) in steps.get(start..).unwrap_or(&[]).iter().enumerate() {
        if idx > 0 {
            out.push('/');
        }
        if step.is_parent() {
            out.push_str("..");
        } else if step.is_self() {
            out.push('.');
        } else if let Some(pfx) = step.prefix() {
            out.push_str(pfx);
            out.push(':');
            out.push_str(step.local_name());
        } else {
            out.push_str(step.local_name());
        }
    }
    out
}

fn var_defined(schema: &XsdSchema, ns: Option<&str>, local: &str) -> bool {
    schema
        .defined_variables
        .iter()
        .any(|v| v.name.local_name == local && v.name.namespace.as_deref() == ns)
}

fn check_expr_vars(
    raw: &str,
    store: &PropertyStore,
    ns_bindings: &[(String, String)],
    schema: &XsdSchema,
    elem_name: Option<&str>,
) -> DFDLResult<()> {
    let Some(body) = dfdl_core::expr::PropertySyntax::parse(raw).as_expression() else {
        return Ok(());
    };
    let Ok(ast) = parse_expr(body) else {
        return Ok(());
    };
    let elem_ctx = elem_name
        .map(|n| alloc::format!(" on element '{}'", n))
        .unwrap_or_default();
    let mut vars = Vec::new();
    collect_ast_variables(&ast, &mut vars);
    for vq in vars {
        let found = if let Some(ref pfx) = vq.prefix {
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
            let Some(uri) = ns_opt else {
                let msg = alloc::format!(
                    "Schema Definition Error: Undeclared namespace prefix '{}' in variable reference '${}:{}'{}",
                    pfx, pfx, vq.local_name, elem_ctx
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            };
            if is_dfdl_predefined_var_ns(uri) {
                continue;
            }
            var_defined(schema, Some(uri), &vq.local_name)
        } else {
            let default_ns = dfdl_core::types::resolve_prefix_namespace(
                None,
                vq.namespace.as_deref(),
                ns_bindings,
            );
            let comp_tns = store.meta().target_ns.as_deref().filter(|s| !s.is_empty());
            let schema_tns = schema.target_namespace.as_deref().filter(|s| !s.is_empty());
            var_defined(schema, default_ns, &vq.local_name)
                || comp_tns.is_some_and(|tns| var_defined(schema, Some(tns), &vq.local_name))
                || schema_tns.is_some_and(|tns| var_defined(schema, Some(tns), &vq.local_name))
                || var_defined(schema, None, &vq.local_name)
        };
        if !found {
            let msg = alloc::format!(
                "Schema Definition Error: Undefined variable '{}' referenced in expression '{}'{}",
                vq.local_name, raw, elem_ctx
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    Ok(())
}

fn validate_store_vars(
    store: &PropertyStore,
    parent_ns: &[(String, String)],
    schema: &XsdSchema,
    elem_name: Option<&str>,
) -> DFDLResult<()> {
    let mut merged_ns = parent_ns.to_vec();
    merged_ns.extend_from_slice(store.in_scope_namespaces());

    for (q, val_expr) in store.set_variables() {
        let is_predefined = q
            .namespace
            .as_deref()
            .is_some_and(is_dfdl_predefined_var_ns);
        if !is_predefined && !var_defined(schema, q.namespace.as_deref(), &q.local_name) {
            let msg = alloc::format!(
                "Schema Definition Error: Variable '{}' referenced by dfdl:setVariable is not defined",
                q.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        check_expr_vars(val_expr, store, &merged_ns, schema, elem_name)?;
    }
    for (q, def_expr) in store.new_variable_instances() {
        let is_predefined = q
            .namespace
            .as_deref()
            .is_some_and(is_dfdl_predefined_var_ns);
        if !is_predefined && !var_defined(schema, q.namespace.as_deref(), &q.local_name) {
            let msg = alloc::format!(
                "Schema Definition Error: Variable '{}' referenced by dfdl:newVariableInstance is not defined",
                q.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if let Some(def) = def_expr {
            check_expr_vars(def, store, &merged_ns, schema, elem_name)?;
        }
    }
    for a in store.asserts() {
        check_expr_vars(&a.test_expr, store, &merged_ns, schema, elem_name)?;
        if let Some(ref m) = a.message {
            check_expr_vars(m, store, &merged_ns, schema, elem_name)?;
        }
    }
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
    ] {
        if let Some(val) = store.get_property(prop_key) {
            check_expr_vars(val, store, &merged_ns, schema, elem_name)?;
        }
    }
    Ok(())
}

fn validate_term_vars(
    term: &XsdTerm,
    parent_ns: &[(String, String)],
    schema: &XsdSchema,
    visited: &mut BTreeSet<(Option<String>, String, u8)>,
) -> DFDLResult<()> {
    match term {
        XsdTerm::Element(el) => {
            if el.properties.meta().element_ref.is_some() {
                if let Some(target_g) = schema.top_level_elements.iter().find(|g| {
                    g.name.local_name == el.name.local_name && g.name.namespace == el.name.namespace
                }) {
                    let gkey = (
                        target_g.name.namespace.as_deref().map(String::from),
                        target_g.name.local_name.clone(),
                        0u8,
                    );
                    if visited.insert(gkey) {
                        validate_term_vars(
                            &XsdTerm::Element(target_g.clone()),
                            parent_ns,
                            schema,
                            visited,
                        )?;
                    }
                }
            }
            validate_store_vars(
                &el.properties,
                parent_ns,
                schema,
                Some(&el.name.local_name),
            )?;
            let mut next_ns = parent_ns.to_vec();
            next_ns.extend_from_slice(el.properties.in_scope_namespaces());
            match &el.elem_type {
                XsdType::InlineSequence(seq) => {
                    validate_store_vars(&seq.properties, &next_ns, schema, None)?;
                    let mut seq_ns = next_ns;
                    seq_ns.extend_from_slice(seq.properties.in_scope_namespaces());
                    for m in &seq.members {
                        validate_term_vars(m, &seq_ns, schema, visited)?;
                    }
                }
                XsdType::InlineChoice(ch) => {
                    validate_store_vars(&ch.properties, &next_ns, schema, None)?;
                    let mut ch_ns = next_ns;
                    ch_ns.extend_from_slice(ch.properties.in_scope_namespaces());
                    for opt in &ch.options {
                        validate_term_vars(opt, &ch_ns, schema, visited)?;
                    }
                }
                XsdType::Complex(q) => {
                    let ns_opt = dfdl_core::types::resolve_prefix_namespace(
                        q.prefix.as_deref(),
                        q.namespace.as_deref(),
                        &next_ns,
                    )
                    .map(String::from);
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
                                        schema,
                                        visited,
                                    )?;
                                }
                                XsdType::InlineChoice(ch) => {
                                    validate_term_vars(
                                        &XsdTerm::Choice(ch.clone()),
                                        &next_ns,
                                        schema,
                                        visited,
                                    )?;
                                }
                                _ => {}
                            }
                        }
                    }
                    let mut cur_ns = ns_opt;
                    let mut cur_loc = q.local_name.clone();
                    while let Some(st) =
                        schema.find_named_simple_type(cur_ns.as_deref(), &cur_loc)
                    {
                        let key = (
                            st.name.namespace.as_deref().map(String::from),
                            st.name.local_name.clone(),
                            2u8,
                        );
                        if !visited.insert(key) {
                            break;
                        }
                        validate_store_vars(&st.local_props, &next_ns, schema, None)?;
                        if let XsdType::Complex(nq) = &st.xsd_type {
                            cur_ns = dfdl_core::types::resolve_prefix_namespace(
                                nq.prefix.as_deref(),
                                nq.namespace.as_deref(),
                                st.local_props.in_scope_namespaces(),
                            )
                            .map(String::from);
                            cur_loc = nq.local_name.clone();
                        } else {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        XsdTerm::Sequence(seq) => {
            validate_store_vars(&seq.properties, parent_ns, schema, None)?;
            let mut seq_ns = parent_ns.to_vec();
            seq_ns.extend_from_slice(seq.properties.in_scope_namespaces());
            for m in &seq.members {
                validate_term_vars(m, &seq_ns, schema, visited)?;
            }
        }
        XsdTerm::Choice(ch) => {
            validate_store_vars(&ch.properties, parent_ns, schema, None)?;
            let mut ch_ns = parent_ns.to_vec();
            ch_ns.extend_from_slice(ch.properties.in_scope_namespaces());
            for opt in &ch.options {
                validate_term_vars(opt, &ch_ns, schema, visited)?;
            }
        }
        XsdTerm::GroupRef(q, props) => {
            validate_store_vars(props, parent_ns, schema, None)?;
            if let Some((_, gseq)) = schema.named_groups.iter().find(|(gq, _)| {
                gq.local_name == q.local_name && (q.namespace.is_none() || gq.namespace == q.namespace)
            }) {
                let gkey = (q.namespace.as_deref().map(String::from), q.local_name.clone(), 3u8);
                if visited.insert(gkey) {
                    validate_term_vars(
                        &XsdTerm::Sequence(gseq.clone()),
                        parent_ns,
                        schema,
                        visited,
                    )?;
                }
            }
        }
    }
    Ok(())
}

impl SchemaCompiler<'_> {
    /// Validates that all variable references in `setVariable`, `newVariableInstance`, and DFDL expressions reachable from `root_elem` resolve to declared variables (§7.7, §18.2).
    pub(crate) fn validate_schema_var_refs(
        schema: &XsdSchema,
        root_elem: &XsdElement,
    ) -> DFDLResult<()> {
        let root_ns = schema.global_format.in_scope_namespaces();
        validate_store_vars(&schema.global_format, &[], schema, None)?;
        for (_, fmt) in &schema.defined_formats {
            validate_store_vars(fmt, root_ns, schema, None)?;
        }
        for (_, doc_fmt) in &schema.doc_formats {
            validate_store_vars(doc_fmt, root_ns, schema, None)?;
        }
        let mut visited: BTreeSet<(Option<String>, String, u8)> = BTreeSet::new();
        visited.insert((
            root_elem.name.namespace.as_deref().map(String::from),
            root_elem.name.local_name.clone(),
            0u8,
        ));
        validate_term_vars(
            &XsdTerm::Element(root_elem.clone()),
            root_ns,
            schema,
            &mut visited,
        )?;
        Ok(())
    }

    pub(crate) fn validate_simple_type_enumeration_subsets(schema: &XsdSchema) -> DFDLResult<()> {
        for st in &schema.named_simple_types {
            let local_enums: Vec<&str> = st
                .local_props
                .bindings()
                .iter()
                .filter(|b| b.key == "enumeration")
                .map(|b| b.value.as_str())
                .collect();
            if local_enums.is_empty() {
                continue;
            }
            let mut curr_type = &st.xsd_type;
            let mut curr_ns_bindings = st.local_props.in_scope_namespaces();
            let mut visited: BTreeSet<(Option<String>, String)> = BTreeSet::new();
            visited.insert((
                st.name.namespace.as_deref().map(String::from),
                st.name.local_name.clone(),
            ));
            while let XsdType::Complex(ref base_q) = curr_type {
                let base_ns = dfdl_core::types::resolve_prefix_namespace(
                    base_q.prefix.as_deref(),
                    base_q.namespace.as_deref(),
                    curr_ns_bindings,
                );
                let visit_key = (base_ns.map(String::from), base_q.local_name.clone());
                if !visited.insert(visit_key) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Circular simpleType restriction detected for '{}'",
                        st.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(base_st) = schema.find_named_simple_type(base_ns, &base_q.local_name) {
                    let base_enums: Vec<&str> = base_st
                        .local_props
                        .bindings()
                        .iter()
                        .filter(|b| b.key == "enumeration")
                        .map(|b| b.value.as_str())
                        .collect();
                    if !base_enums.is_empty() {
                        for local_val in &local_enums {
                            if !base_enums.contains(local_val) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Local enumerations must be a subset of base enumerations. Value '{}' on type '{}' is not present in base type '{}'",
                                    local_val, st.name.local_name, base_q.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                        break;
                    }
                    curr_type = &base_st.xsd_type;
                    curr_ns_bindings = base_st.local_props.in_scope_namespaces();
                } else {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Validates that model group expressions do not reference elements with polymorphic/inconsistent types (§18.4).
    ///
    /// Resolves actual AST `ExprAst::Path` steps across each call site of a reusable named group
    /// rather than scanning expression strings by unprefixed name substring.
    pub(crate) fn validate_polymorphic_group_expressions(&self, schema: &XsdSchema) -> DFDLResult<()> {
        if schema.named_groups.is_empty() {
            return Ok(());
        }

        for (group_qname, group_seq) in &schema.named_groups {
            let mut sites: Vec<GroupCallSite<'_>> = Vec::new();
            let mut ancestors = Vec::new();
            for el in &schema.top_level_elements {
                collect_sites_in_elem(schema, el, group_qname, &mut ancestors, &mut sites);
            }
            if sites.len() < 2 {
                continue;
            }

            let mut group_exprs = Vec::new();
            collect_group_seq_expr_specs(group_seq, false, &mut group_exprs);

            for (raw_expr, is_set_var, on_child_elem) in group_exprs {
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
                    if distinct_kinds.len() <= 1 {
                        continue;
                    }

                    // Order targets deterministically without hardcoding fixture filenames or line numbers.
                    let mut details = Vec::new();
                    let mut src_file: Option<String> = None;
                    for (el, kind) in resolved_targets.iter().rev() {
                        let type_desc = match kind {
                            ResolvedTargetKind::Complex => String::from("complex type"),
                            ResolvedTargetKind::Simple(st) => alloc::format!("{} type", st.xsd_name()),
                        };
                        let loc_part = match el.properties.meta().source_line {
                            Some(line) => alloc::format!("at Location line {}", line),
                            None => String::from("at Location"),
                        };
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
                            el.name.local_name, expr_str, type_desc, loc_part
                        );
                        if !details.contains(&detail) {
                            details.push(detail);
                        }
                    }
                    let set_var_suffix = if is_set_var { " (dfdl:setVariable)" } else { "" };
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
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &err_msg));
                }
            }
        }

        Self::validate_polymorphic_group_multiplicity(schema)?;
        Ok(())
    }

    /// Detects unpredicated path steps inside reusable named groups that could refer to either
    /// an array or a non-array sibling element depending on which caller invokes the group.
    fn validate_polymorphic_group_multiplicity(schema: &XsdSchema) -> DFDLResult<()> {
        for (group_qname, group_seq) in &schema.named_groups {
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
            if scopes.len() < 2 {
                continue;
            }

            let mut multiplicity: BTreeMap<String, (bool, bool)> = BTreeMap::new();
            for scope in &scopes {
                for m in &scope.members {
                    if let XsdTerm::Element(sibling) = m {
                        let is_array =
                            sibling.max_occurs.is_none() || sibling.max_occurs > Some(1);
                        let is_scalar = sibling.max_occurs == Some(1);
                        let entry = multiplicity
                            .entry(sibling.name.local_name.clone())
                            .or_insert((false, false));
                        entry.0 |= is_scalar;
                        entry.1 |= is_array;
                    }
                }
            }

            let mut exprs = Vec::new();
            collect_group_seq_expr_specs(group_seq, false, &mut exprs);
            for (raw_expr, _, _) in exprs {
                if let Some(inner) =
                    dfdl_core::expr::PropertySyntax::parse(&raw_expr).as_expression()
                {
                    if let Ok(ast) = parse_expr(inner) {
                        check_ast_for_ambiguous_steps(&ast, &multiplicity)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct GroupCallSite<'a> {
    ancestors: Vec<&'a XsdElement>,
}

#[derive(Clone, PartialEq, Eq)]
enum ResolvedTargetKind {
    Simple(DfdlSimpleType),
    Complex,
}

fn elem_children_in_type<'a>(
    schema: &'a XsdSchema,
    ty: &'a XsdType,
    depth: usize,
) -> Vec<&'a XsdElement> {
    fn walk_term<'a>(
        schema: &'a XsdSchema,
        term: &'a XsdTerm,
        depth: usize,
        out: &mut Vec<&'a XsdElement>,
    ) {
        if depth > 16 {
            return;
        }
        match term {
            XsdTerm::Element(el) => out.push(el),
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
            if let Some((_, named_ty)) =
                schema.find_named_complex_type(q.namespace.as_deref(), &q.local_name)
            {
                return elem_children_in_type(schema, named_ty, depth.saturating_add(1));
            }
        }
        _ => {}
    }
    out
}

fn collect_sites_in_elem<'a>(
    schema: &'a XsdSchema,
    el: &'a XsdElement,
    group_qname: &QName,
    ancestors: &mut Vec<&'a XsdElement>,
    sites: &mut Vec<GroupCallSite<'a>>,
) {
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
        _ => {}
    }
    ancestors.pop();
}

fn collect_sites_in_term<'a>(
    schema: &'a XsdSchema,
    term: &'a XsdTerm,
    group_qname: &QName,
    ancestors: &mut Vec<&'a XsdElement>,
    sites: &mut Vec<GroupCallSite<'a>>,
) {
    match term {
        XsdTerm::Element(el) => collect_sites_in_elem(schema, el, group_qname, ancestors, sites),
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
            let ns_matches = match (&group_qname.namespace, &q.namespace) {
                (Some(gn), Some(qn)) => gn == qn,
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => q.namespace.is_none(),
            };
            if q.local_name == group_qname.local_name && ns_matches {
                sites.push(GroupCallSite {
                    ancestors: ancestors.clone(),
                });
            }
        }
    }
}

fn collect_group_seq_expr_specs(
    seq: &XsdSequence,
    on_child_elem: bool,
    exprs: &mut Vec<(String, bool, bool)>,
) {
    for (_, v) in seq.properties.set_variables() {
        exprs.push((v.clone(), true, on_child_elem));
    }
    if let Some(d) = seq.properties.get_property("discriminator") {
        exprs.push((String::from(d), false, on_child_elem));
    }
    for a in seq.properties.asserts() {
        exprs.push((a.test_expr.clone(), false, on_child_elem));
    }
    for m in &seq.members {
        collect_group_term_expr_specs(m, on_child_elem, exprs);
    }
}

fn collect_group_choice_expr_specs(
    ch: &XsdChoice,
    on_child_elem: bool,
    exprs: &mut Vec<(String, bool, bool)>,
) {
    if let Some(key) = ch.properties.get_property("choiceDispatchKey") {
        exprs.push((String::from(key), false, on_child_elem));
    }
    for opt in &ch.options {
        collect_group_term_expr_specs(opt, on_child_elem, exprs);
    }
}

fn collect_group_term_expr_specs(
    term: &XsdTerm,
    on_child_elem: bool,
    exprs: &mut Vec<(String, bool, bool)>,
) {
    match term {
        XsdTerm::Sequence(seq) => collect_group_seq_expr_specs(seq, on_child_elem, exprs),
        XsdTerm::Choice(ch) => collect_group_choice_expr_specs(ch, on_child_elem, exprs),
        XsdTerm::Element(el) => {
            for (_, v) in el.properties.set_variables() {
                exprs.push((v.clone(), true, true));
            }
            for prop in ["inputValueCalc", "outputValueCalc", "length", "occursCount"] {
                if let Some(v) = el.properties.get_property(prop) {
                    exprs.push((String::from(v), false, true));
                }
            }
            match &el.elem_type {
                XsdType::InlineSequence(seq) => collect_group_seq_expr_specs(seq, true, exprs),
                XsdType::InlineChoice(ch) => collect_group_choice_expr_specs(ch, true, exprs),
                _ => {}
            }
        }
        XsdTerm::GroupRef(_, props) => {
            for (_, v) in props.set_variables() {
                exprs.push((v.clone(), true, on_child_elem));
            }
        }
    }
}

fn resolve_path_at_site<'a>(
    schema: &'a XsdSchema,
    site: &GroupCallSite<'a>,
    path: &InfosetPath,
    on_child_elem: bool,
) -> Option<&'a XsdElement> {
    let mut idx: isize = isize::try_from(site.ancestors.len()).ok()?.checked_sub(1)?;
    if on_child_elem {
        idx = idx.checked_add(1)?;
    }
    let steps = path.steps();
    let mut step_pos = 0usize;
    if path.is_absolute() {
        let first = steps.first()?;
        let mut curr: &'a XsdElement = schema
            .top_level_elements
            .iter()
            .find(|el| el.name.local_name == first.local_name())?;
        for st in steps.get(1..).unwrap_or(&[]) {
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
    while let Some(st) = steps.get(step_pos) {
        if st.is_self() {
            step_pos = step_pos.saturating_add(1);
        } else if st.is_parent() {
            idx = idx.checked_sub(1)?;
            step_pos = step_pos.saturating_add(1);
        } else {
            break;
        }
    }
    if idx < 0 {
        return None;
    }
    let mut curr: &'a XsdElement = *site.ancestors.get(usize::try_from(idx).ok()?)?;
    for st in steps.get(step_pos..).unwrap_or(&[]) {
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

fn target_kind_of(schema: &XsdSchema, el: &XsdElement) -> ResolvedTargetKind {
    match &el.elem_type {
        XsdType::Simple(st) => ResolvedTargetKind::Simple(*st),
        XsdType::Complex(q) => {
            if let Some(st) = schema.find_named_simple_type(q.namespace.as_deref(), &q.local_name) {
                let mut curr = &st.xsd_type;
                for _ in 0..=16 {
                    let XsdType::Complex(ref next_q) = curr else {
                        break;
                    };
                    if let Some(next_st) =
                        schema.find_named_simple_type(next_q.namespace.as_deref(), &next_q.local_name)
                    {
                        curr = &next_st.xsd_type;
                    } else {
                        return ResolvedTargetKind::Complex;
                    }
                }
                if let XsdType::Simple(prim) = curr {
                    ResolvedTargetKind::Simple(*prim)
                } else {
                    ResolvedTargetKind::Complex
                }
            } else {
                ResolvedTargetKind::Complex
            }
        }
        _ => ResolvedTargetKind::Complex,
    }
}

fn collect_caller_scopes_in_elem<'a>(
    elem: &'a XsdElement,
    group_qname: &QName,
    out: &mut Vec<&'a XsdSequence>,
) {
    match &elem.elem_type {
        XsdType::InlineSequence(seq) => collect_caller_scopes_in_seq(seq, group_qname, out),
        XsdType::InlineChoice(ch) => collect_caller_scopes_in_choice(ch, group_qname, out),
        _ => {}
    }
}

fn collect_caller_scopes_in_seq<'a>(
    seq: &'a XsdSequence,
    group_qname: &QName,
    out: &mut Vec<&'a XsdSequence>,
) {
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
    for m in &seq.members {
        match m {
            XsdTerm::Element(el) => collect_caller_scopes_in_elem(el, group_qname, out),
            XsdTerm::Sequence(s) => collect_caller_scopes_in_seq(s, group_qname, out),
            XsdTerm::Choice(c) => collect_caller_scopes_in_choice(c, group_qname, out),
            XsdTerm::GroupRef(_, _) => {}
        }
    }
}

fn collect_caller_scopes_in_choice<'a>(
    ch: &'a XsdChoice,
    group_qname: &QName,
    out: &mut Vec<&'a XsdSequence>,
) {
    for opt in &ch.options {
        match opt {
            XsdTerm::Element(el) => collect_caller_scopes_in_elem(el, group_qname, out),
            XsdTerm::Sequence(s) => collect_caller_scopes_in_seq(s, group_qname, out),
            XsdTerm::Choice(c) => collect_caller_scopes_in_choice(c, group_qname, out),
            XsdTerm::GroupRef(_, _) => {}
        }
    }
}

fn check_ast_for_ambiguous_steps(
    ast: &ExprAst,
    multiplicity: &BTreeMap<String, (bool, bool)>,
) -> DFDLResult<()> {
    match ast {
        ExprAst::Path(ref path) => {
            for step in path.steps() {
                if step.is_self() || step.is_parent() {
                    continue;
                }
                let has_pred = step.index_predicate.is_some() || step.predicate_expr.is_some();
                if !has_pred {
                    let target = step.local_name();
                    if let Some(&(has_scalar, has_array)) = multiplicity.get(target) {
                        if has_scalar && has_array {
                            let msg = alloc::format!(
                                "Schema Definition Error: Path step is ambiguous: '{}' can be to an array or a non-array element depending on context",
                                target
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            check_ast_for_ambiguous_steps(cond, multiplicity)?;
            check_ast_for_ambiguous_steps(then_expr, multiplicity)?;
            check_ast_for_ambiguous_steps(else_expr, multiplicity)?;
        }
        ExprAst::Unary { expr, .. } => check_ast_for_ambiguous_steps(expr, multiplicity)?,
        ExprAst::Binary { left, right, .. } => {
            check_ast_for_ambiguous_steps(left, multiplicity)?;
            check_ast_for_ambiguous_steps(right, multiplicity)?;
        }
        ExprAst::FnCall { ref name, ref args } => {
            let local = name.local_name.as_str();
            if local != "count" && local != "exists" {
                for arg in args {
                    check_ast_for_ambiguous_steps(arg, multiplicity)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}
