//! Lowering XSD AST terms to CompiledSchema IR.
//!
//! Subdivided into modular passes:
//! - [`validation`]: Post-parse semantic and polymorphic model group validations.
//! - [`element`]: Lowering XSD element declarations and complex types.
//! - [`groups`]: Lowering sequence, choice, and group references.
//! - [`helpers`]: Property evaluation, type coercion, and runtime layer registries.
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::CompiledSchema;
use dfdl_core::types::QName;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdSchema;

pub mod element;
pub mod groups;
pub mod helpers;
pub mod validation;

pub use helpers::is_known_layer;
pub(crate) use helpers::parse_default_value;

/// Tracks active declarations during IR lowering so recursive `group`,
/// `complexType`, and `<xs:element ref>` chains fail with SDE instead of diverging.
#[derive(Default)]
pub(in crate::compiler::lower) struct LowerRecursionState {
    pub active_groups: Vec<(Option<String>, String)>,
    pub active_complex_types: Vec<(Option<String>, String)>,
    pub active_element_refs: Vec<(Option<String>, String)>,
}

impl SchemaCompiler<'_> {
    pub(crate) fn lower_schema_to_ir_with_root_and_warnings(
        &self,
        schema: &XsdSchema,
        target_root: Option<&str>,
        out_warnings: &mut Vec<String>,
    ) -> DFDLResult<CompiledSchema> {
        let mut builder = SchemaBuilder::new();
        let res = self.lower_schema_to_ir_with_builder(schema, target_root, &mut builder);
        if let Err(err) = res {
            for w in &schema.warnings {
                if !self.is_warning_suppressed(w) && !out_warnings.contains(w) {
                    out_warnings.push(w.clone());
                }
            }
            for w in &builder.warnings {
                if !self.is_warning_suppressed(w) && !out_warnings.contains(w) {
                    out_warnings.push(w.clone());
                }
            }
            let err_str = alloc::format!("{}", err);
            out_warnings.retain(|w| w.as_str() != err_str && !err_str.contains(w.as_str()));
            return Err(err);
        }
        res
    }

    fn lower_schema_to_ir_with_builder(
        &self,
        schema: &XsdSchema,
        target_root: Option<&str>,
        builder: &mut SchemaBuilder,
    ) -> DFDLResult<CompiledSchema> {
        Self::validate_simple_type_enumeration_subsets(schema)?;
        self.validate_polymorphic_group_expressions(schema)?;
        Self::validate_all_choices_cos_consistent(schema)?;

        if schema
            .global_format
            .get_property("inputValueCalc")
            .is_some()
            || schema
                .global_format
                .get_property("outputValueCalc")
                .is_some()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
            ));
        }
        for (idx, (_, fmt)) in schema.defined_formats.iter().enumerate() {
            if fmt.get_property("inputValueCalc").is_some()
                || fmt.get_property("outputValueCalc").is_some()
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
                ));
            }
            let mut probe = fmt.clone();
            let mut visited = alloc::vec![idx];
            if let Err(err) =
                self.resolve_ref_formats_bounded(&mut probe, &schema.defined_formats, &mut visited)
            {
                if target_root.is_none() || err.code == Some(dfdl_core::DFDLErrorCode::CircularDefineFormat)
                {
                    return Err(err);
                }
            }
        }
        schema.global_format.validate_property_entities()?;
        for (_, doc_fmt) in &schema.doc_formats {
            if doc_fmt.get_property("inputValueCalc").is_some()
                || doc_fmt.get_property("outputValueCalc").is_some()
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
                ));
            }
            doc_fmt.validate_property_entities()?;
        }

        for var_def in &schema.defined_variables {
            builder.define_variable_full(
                var_def.name.clone(),
                var_def.var_type,
                None,
                var_def.direction,
                var_def.external,
            );
        }

        let mut resolved_defaults: Vec<Option<DfdlValue>> =
            alloc::vec![None; schema.defined_variables.len()];
        let max_passes = schema.defined_variables.len().saturating_add(1);
        for _ in 0..max_passes {
            let mut progress = false;
            for (i, var_def) in schema.defined_variables.iter().enumerate() {
                if resolved_defaults.get(i).and_then(|opt| opt.as_ref()).is_some() {
                    continue;
                }
                if let Some(ref def_str) = var_def.default_value {
                    if let Some(val) = parse_default_value(
                        def_str,
                        var_def.var_type,
                        Some(&builder.variable_map),
                    ) {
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
            if !progress {
                break;
            }
        }

        for v in &mut builder.variable_map.variables {
            if v.state.get() == dfdl_core::expr::variables::VariableState::Read {
                v.state.set(dfdl_core::expr::variables::VariableState::ReadDefault);
                if let Some((_, top_state)) = v.instance_stack.last_mut() {
                    top_state.set(dfdl_core::expr::variables::VariableState::ReadDefault);
                }
            }
        }

        fn collect_expr_vars(ast: &dfdl_core::expr::ExprAst, out: &mut Vec<QName>) {
            match ast {
                dfdl_core::expr::ExprAst::Variable(q) => out.push(q.clone()),
                dfdl_core::expr::ExprAst::IfThenElse { cond, then_expr, else_expr } => {
                    collect_expr_vars(cond, out);
                    collect_expr_vars(then_expr, out);
                    collect_expr_vars(else_expr, out);
                }
                dfdl_core::expr::ExprAst::Unary { expr, .. } => collect_expr_vars(expr, out),
                dfdl_core::expr::ExprAst::Binary { left, right, .. } => {
                    collect_expr_vars(left, out);
                    collect_expr_vars(right, out);
                }
                dfdl_core::expr::ExprAst::FnCall { args, .. } => {
                    for a in args {
                        collect_expr_vars(a, out);
                    }
                }
                _ => {}
            }
        }
        fn resolve_var_index(
            q: &QName,
            schema: &XsdSchema,
        ) -> Option<usize> {
            // If prefix is present, resolve against root schema namespaces; fall back to schema
            // variables matching that namespace and local name.
            let resolved_ns = if let Some(ref pfx) = q.prefix {
                schema
                    .global_format
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(p, _)| p == pfx)
                    .map(|(_, uri)| uri.as_str())
                    .or(q.namespace.as_deref())
            } else {
                q.namespace.as_deref().or_else(|| {
                    schema
                        .global_format
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(p, _)| p.is_empty())
                        .map(|(_, uri)| uri.as_str())
                })
            };
            if let Some(ns) = resolved_ns {
                schema
                    .defined_variables
                    .iter()
                    .position(|v| v.name.local_name == q.local_name && v.name.namespace.as_deref() == Some(ns))
            } else {
                schema
                    .defined_variables
                    .iter()
                    .position(|v| v.name.local_name == q.local_name && v.name.namespace.is_none())
            }
        }
        #[derive(Clone, Copy)]
        enum DepFailure<'a> {
            Unset(&'a str),
            Circular,
        }
        fn inspect_var_dep<'a>(
            var_idx: usize,
            schema: &'a XsdSchema,
            visiting: &mut Vec<usize>,
            done: &mut Vec<usize>,
        ) -> DFDLResult<Option<DepFailure<'a>>> {
            if visiting.contains(&var_idx) {
                return Ok(Some(DepFailure::Circular));
            }
            if done.contains(&var_idx) {
                return Ok(None);
            }
            let Some(var_def) = schema.defined_variables.get(var_idx) else {
                return Ok(None);
            };
            let Some(ref def_str) = var_def.default_value else {
                return Ok(Some(DepFailure::Unset(var_def.name.local_name.as_str())));
            };
            let inner = match dfdl_core::expr::PropertySyntax::parse(def_str) {
                dfdl_core::expr::PropertySyntax::Expression(body) => body,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(_) => return Ok(None),
            };
            let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid DFDL expression '{}' in defaultValue of variable '{}': {}",
                    def_str, var_def.name.local_name, e
                );
                DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
            })?;
            visiting.push(var_idx);
            let mut deps = Vec::new();
            collect_expr_vars(&ast, &mut deps);
            for dep in deps {
                let Some(dep_idx) = resolve_var_index(&dep, schema) else {
                    let msg = alloc::format!(
                        "Schema Definition Error: Undefined variable '{}' referenced in defaultValue of variable '{}'",
                        dep.local_name, var_def.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                };
                if let Some(fail) = inspect_var_dep(dep_idx, schema, visiting, done)? {
                    return Ok(Some(fail));
                }
            }
            visiting.pop();
            done.push(var_idx);
            Ok(None)
        }

        for (i, var_def) in schema.defined_variables.iter().enumerate() {
            if let Some(ref def_str) = var_def.default_value {
                if resolved_defaults.get(i).is_none_or(|opt| opt.is_none()) {
                    match dfdl_core::expr::PropertySyntax::parse(def_str) {
                        dfdl_core::expr::PropertySyntax::Expression(_) => {
                            let mut visiting = Vec::new();
                            let mut done = Vec::new();
                            if let Some(fail) = inspect_var_dep(i, schema, &mut visiting, &mut done)? {
                                match fail {
                                    DepFailure::Unset(unset_name) => {
                                        let msg = alloc::format!(
                                            "Runtime Schema Definition Error: Variable '{}' has no value. It was not set, and has no default value.",
                                            unset_name
                                        );
                                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                    }
                                    DepFailure::Circular => {
                                        let msg = alloc::format!(
                                            "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                                            var_def.name.local_name
                                        );
                                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                    }
                                }
                            }
                            let msg = alloc::format!(
                                "Schema Definition Error: Unable to convert logical value '{}' to type {:?}",
                                def_str,
                                var_def.var_type
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        dfdl_core::expr::PropertySyntax::Literal(_) => {
                            let msg = alloc::format!(
                                "Schema Definition Error: Unable to convert logical value '{}' to type {:?}",
                                def_str,
                                var_def.var_type
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }

        let main_ns = schema.target_namespace.as_deref();
        let root_elem = if let Some(r_name) = target_root {
            // Match an explicit root strictly against declared global elements; handle explicit
            // `{}local` no-namespace syntax and resolve `pfx:local` against schema bindings.
            if let Some(clean_local) = r_name.strip_prefix("{}") {
                schema
                    .top_level_elements
                    .iter()
                    .find(|e| e.name.local_name == clean_local && e.name.namespace.is_none())
            } else {
                let parsed_r = QName::parse(r_name);
                let clean_r = parsed_r.local_name.as_str();
                if parsed_r.namespace.is_some() {
                    schema
                        .top_level_elements
                        .iter()
                        .find(|e| e.name.local_name == clean_r && e.name.namespace == parsed_r.namespace)
                } else if let Some(ref pfx) = parsed_r.prefix {
                    let resolved_pfx_ns = schema
                        .global_format
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(p, _)| p == pfx)
                        .map(|(_, u)| u.as_str());
                    if let Some(ns_uri) = resolved_pfx_ns {
                        schema
                            .top_level_elements
                            .iter()
                            .find(|e| e.name.local_name == clean_r && e.name.namespace.as_deref() == Some(ns_uri))
                    } else {
                        schema
                            .top_level_elements
                            .iter()
                            .find(|e| e.name.matches(&parsed_r))
                    }
                } else {
                    schema
                        .top_level_elements
                        .iter()
                        .find(|e| e.name.matches(&parsed_r) && e.name.namespace.as_deref() == main_ns)
                        .or_else(|| {
                            schema
                                .top_level_elements
                                .iter()
                                .find(|e| e.name.matches(&parsed_r))
                        })
                        .or_else(|| {
                            schema
                                .top_level_elements
                                .iter()
                                .find(|e| {
                                    e.name.local_name == clean_r && e.name.namespace.as_deref() == main_ns
                                })
                        })
                        .or_else(|| {
                            schema
                                .top_level_elements
                                .iter()
                                .find(|e| e.name.local_name == clean_r)
                        })
                }
            }
        } else {
            schema
                .top_level_elements
                .iter()
                .find(|e| e.name.namespace.as_deref() == main_ns)
                .or_else(|| schema.top_level_elements.first())
        };
        let find_bad_choice_occurs = |ct_ty: &crate::xsd_ast::XsdType| -> Option<String> {
            fn walk_choice(c: &crate::xsd_ast::XsdChoice) -> Option<String> {
                if let Some(ref bad) = c.properties.meta().choice_bad_occurs {
                    return Some(bad.clone());
                }
                c.options.iter().find_map(walk)
            }
            fn walk(t: &crate::xsd_ast::XsdTerm) -> Option<String> {
                match t {
                    crate::xsd_ast::XsdTerm::Choice(c) => walk_choice(c),
                    crate::xsd_ast::XsdTerm::Sequence(s) => s.members.iter().find_map(walk),
                    _ => None,
                }
            }
            match ct_ty {
                crate::xsd_ast::XsdType::InlineSequence(s) => s.members.iter().find_map(walk),
                crate::xsd_ast::XsdType::InlineChoice(c) => walk_choice(c),
                _ => None,
            }
        };
        let root_elem = match root_elem {
            Some(e) => e,
            None => {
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
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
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
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if main_ns.is_none() {
                        let msg = alloc::format!(
                            "Schema Definition Error: Root element '{}' not found in no namespace (No top-level element found in XSD schema)",
                            clean_r
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "No top-level element found in XSD schema",
                ));
            }
        };

        Self::validate_schema_var_refs(schema, root_elem)?;

        if !schema.duplicate_defs.is_empty() {
            let reachable = Self::collect_reachable_def_names(schema, root_elem);
            if let Some((_, msg, _)) = schema
                .duplicate_defs
                .iter()
                .find(|(name, _, _)| reachable.iter().any(|r| r == name))
            {
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, msg));
            }
            if let Some((_, msg, _)) = schema
                .duplicate_defs
                .iter()
                .find(|(_, _, is_fmt)| !is_fmt || target_root.is_none())
            {
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, msg));
            }
        }

        if root_elem
            .properties
            .get_property("choiceBranchKey")
            .is_some()
            || root_elem
                .properties
                .get_property("choiceBranchKeyRanges")
                .is_some()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on a global element declaration",
            ));
        }

        let mut resolved_schema_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_schema_global_format, &schema.defined_formats)?;
        let empty_parent_props = dfdl_core::expr::PropertyStore::new();
        let mut rec_state = LowerRecursionState::default();
        let root_id = self.lower_element_to_ir_with_state(
            builder,
            schema,
            root_elem,
            &empty_parent_props,
            0,
            &mut rec_state,
        )?;
        builder.set_root(root_id);

        let policy_str = resolved_schema_global_format
            .get_property("unqualifiedPathStepPolicy");
        let policy = if let Some(p) = policy_str {
            match p {
                "noNamespace" => dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace,
                "defaultNamespace" => dfdl_core::types::UnqualifiedPathStepPolicy::DefaultNamespace,
                "preferDefaultNamespace" => dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace,
                _ => self.unqualified_path_step_policy,
            }
        } else if !self.unqualified_path_step_policy_explicit
            && self.unqualified_path_step_policy == dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace
            && (schema.target_namespace.is_some() || schema.global_format.in_scope_namespaces().iter().any(|(p, _)| p.is_empty()))
        {
            // Per Daffodil compatibility: when compiling schemas with a default/target namespace,
            // default unqualified path step resolution to preferDefaultNamespace so unqualified
            // XPath expressions (e.g. `{ ../Word_J12.7I/... }`) resolve correctly.
            dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
        } else {
            self.unqualified_path_step_policy
        };

        builder.unqualified_path_step_policy = policy;
        builder.max_hex_binary_length_in_bytes = self.max_hex_binary_length_in_bytes;
        builder.max_skip_length_in_bytes = self.max_skip_length_in_bytes;
        for w in &schema.warnings {
            builder.add_warning(w.clone());
        }
        if target_root.is_some() {
            let reachable = Self::collect_reachable_def_names(schema, root_elem);
            Self::collect_unused_component_expr_warnings(
                schema,
                root_elem,
                &reachable,
                builder,
            );
        }

        let mut compiled = core::mem::take(builder).build()?;
        let disallow_coercion = self.disallow_expression_result_coercion
            || resolved_schema_global_format
                .get_property("allowExpressionResultCoercion")
                .is_some_and(|v| v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no"));
        compiled.disallow_expression_result_coercion = disallow_coercion;
        compiled.disallow_signed_integer_length_1bit = self.disallow_signed_integer_length_1bit;
        compiled.max_occurs_bounds = self.max_occurs_bounds;
        compiled.unqualified_path_step_policy = policy;
        compiled.max_hex_binary_length_in_bytes = self.max_hex_binary_length_in_bytes;
        compiled.max_skip_length_in_bytes = self.max_skip_length_in_bytes;
        if let Err(err) = compiled.validate_query_style_paths() {
            for w in compiled.warnings {
                builder.add_warning(w);
            }
            return Err(err);
        }
        // DFDL §14.2: Reject dfdl:inputValueCalc on direct element members of unordered sequences
        // after expression path validation so invalid-path diagnostics take precedence.
        fn find_unordered_parent_step(ast: &dfdl_core::expr::ExprAst) -> Option<String> {
            use dfdl_core::expr::ExprAst;
            match ast {
                ExprAst::Path(p) => {
                    let steps = p.steps();
                    if !p.is_absolute()
                        && p.steps().first().is_some_and(|s| s.is_parent())
                    {
                        if let Some(step) = steps.get(1) {
                            let name = step.local_name();
                            if !name.is_empty() {
                                return Some(String::from(name));
                            }
                        }
                    }
                    None
                }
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
                _ => None,
            }
        }
        for term in compiled.terms.iter() {
            if term.properties.sequence_kind == dfdl_core::schema::ir::SequenceKind::Unordered {
                if let dfdl_core::schema::ir::TermKind::Sequence(ref seq) = term.kind {
                    for &mid in &seq.members {
                        if let Some(mterm) = compiled.terms.get(mid.0 as usize) {
                            if let Some(ivc_raw) = mterm.properties.input_value_calc_str() {
                                let trimmed = ivc_raw.trim();
                                let inner = trimmed
                                    .strip_prefix('{')
                                    .and_then(|s| s.strip_suffix('}'))
                                    .unwrap_or(trimmed)
                                    .trim();
                                let sibling_step = dfdl_core::expr::parse_expr(inner)
                                    .ok()
                                    .and_then(|ast| find_unordered_parent_step(&ast));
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
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }
            }
        }
        Ok(compiled)
    }

    /// Collects `xs:appinfo` source/missing-source warnings from a property store,
    /// honoring local `daf:suppressSchemaDefinitionWarnings` and `escalate_warnings`.
    pub(crate) fn collect_appinfo_warnings(
        &self,
        props: &dfdl_core::expr::PropertyStore,
        scope: &dfdl_core::expr::PropertyScope<'_>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        let suppressed_local = scope
            .get_property(dfdl_core::expr::PropertyKey::SuppressSchemaDefinitionWarnings)
            .is_some_and(|s| s.contains("appinfoDFDLSourceWrong"));
        let suppressed_global = self.is_warning_suppressed("appinfoDFDLSourceWrong");
        if suppressed_local || suppressed_global {
            return Ok(());
        }
        if let Some(src) = props.meta().appinfo_source_warning.as_deref() {
            if self.escalate_warnings {
                let msg = alloc::format!(
                    "Schema Definition Warning Escalated Error: appinfoDFDLSourceWrong: The xs:appinfo source attribute is '{}', but should be 'http://www.ogf.org/dfdl/'",
                    src
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            warnings.push(alloc::format!(
                "Schema Definition Warning: appinfoDFDLSourceWrong: The xs:appinfo source attribute value '{}' should be 'http://www.ogf.org/dfdl/'.",
                src
            ));
        }
        if props.meta().appinfo_missing_source_warning {
            if self.escalate_warnings {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Warning Escalated Error: Schema Definition Warning: xs:appinfo without source attribute",
                ));
            }
            warnings.push(String::from(
                "Schema Definition Warning: xs:appinfo without source attribute",
            ));
        }
        Ok(())
    }

    /// Collects local names of elements, groups, types, and `defineFormat` references
    /// reachable from `root_elem` so cross-file duplicate definition errors prioritize
    /// conflicts referenced by the active entry point.
    fn collect_reachable_def_names(
        schema: &XsdSchema,
        root_elem: &crate::xsd_ast::XsdElement,
    ) -> Vec<String> {
        use crate::xsd_ast::{XsdElement, XsdTerm, XsdType};
        use dfdl_core::expr::PropertyStore;

        let mut names: Vec<String> = Vec::new();
        let mut visited_refs: Vec<String> = Vec::new();
        let push_name = |raw: &str, names: &mut Vec<String>| {
            let local = QName::parse(raw).local_name.clone();
            if !local.is_empty() && !names.iter().any(|n| n == &local) {
                names.push(local);
            }
        };
        let collect_props = |props: &PropertyStore, names: &mut Vec<String>| {
            if let Some(r) = props.get_property("ref") {
                let local = QName::parse(r).local_name.clone();
                if !local.is_empty() && !names.iter().any(|n| n == &local) {
                    names.push(local);
                }
            }
        };
        collect_props(&schema.global_format, &mut names);

        fn walk_elem(
            schema: &XsdSchema,
            elem: &XsdElement,
            names: &mut Vec<String>,
            visited_refs: &mut Vec<String>,
            collect_props: &dyn Fn(&PropertyStore, &mut Vec<String>),
        ) {
            if !elem.name.local_name.is_empty() && !names.iter().any(|n| n == &elem.name.local_name)
            {
                names.push(elem.name.local_name.clone());
            }
            collect_props(&elem.properties, names);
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
                    for top in &schema.top_level_elements {
                        if top.name.local_name == ref_local
                            && top.properties.meta().element_ref.is_none()
                        {
                            walk_elem(schema, top, names, visited_refs, collect_props);
                        }
                    }
                }
            }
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
            match &elem.elem_type {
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
                XsdType::Complex(ct_qn) => {
                    let ct_local = ct_qn.local_name.clone();
                    if !names.iter().any(|n| n == &ct_local) {
                        names.push(ct_local.clone());
                    }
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
                                _ => {}
                            }
                        }
                    }
                }
                XsdType::Simple(_) | XsdType::EmptyComplex => {}
            }
        }

        fn walk_term(
            schema: &XsdSchema,
            term: &XsdTerm,
            names: &mut Vec<String>,
            visited_refs: &mut Vec<String>,
            collect_props: &dyn Fn(&PropertyStore, &mut Vec<String>),
        ) {
            match term {
                XsdTerm::Element(e) => walk_elem(schema, e, names, visited_refs, collect_props),
                XsdTerm::Sequence(seq) => {
                    collect_props(&seq.properties, names);
                    for m in &seq.members {
                        walk_term(schema, m, names, visited_refs, collect_props);
                    }
                }
                XsdTerm::Choice(choice) => {
                    collect_props(&choice.properties, names);
                    for o in &choice.options {
                        walk_term(schema, o, names, visited_refs, collect_props);
                    }
                }
                XsdTerm::GroupRef(gqn, props) => {
                    collect_props(props, names);
                    let g_local = gqn.local_name.clone();
                    if !names.iter().any(|n| n == &g_local) {
                        names.push(g_local.clone());
                    }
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

        push_name(&root_elem.name.local_name, &mut names);
        walk_elem(schema, root_elem, &mut names, &mut visited_refs, &collect_props);
        names
    }

    fn collect_unused_component_expr_warnings(
        schema: &XsdSchema,
        root_elem: &crate::xsd_ast::XsdElement,
        reachable: &[String],
        builder: &mut SchemaBuilder,
    ) {
        use crate::xsd_ast::{XsdElement, XsdSequence, XsdTerm, XsdType};
        use dfdl_core::expr::PropertyStore;

        fn scan_props(props: &PropertyStore, top_level_elem_ctx: bool, builder: &mut SchemaBuilder) {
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
                    if let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                        let inner_t = inner.trim();
                        if !inner_t.contains('/') {
                            continue;
                        }
                        if top_level_elem_ctx
                            && !inner_t.starts_with('/')
                            && !matches!(
                                *key,
                                "terminator" | "initiator" | "separator" | "discriminator"
                            )
                        {
                            continue;
                        }
                        builder.add_warning(alloc::format!(
                            "Schema Definition Warning: Expression compilation skipped because component is unused: {}",
                            trimmed
                        ));
                    }
                }
            }
        }

        fn scan_elem_facet_contradictions(
            el: &XsdElement,
            schema: &XsdSchema,
            builder: &mut SchemaBuilder,
        ) {
            let is_str = matches!(
                el.elem_type,
                XsdType::Simple(dfdl_core::infoset::value::DfdlSimpleType::String)
            );
            if is_str {
                let empty_parent = PropertyStore::new();
                if let Ok(rp) = el.properties.to_resolved_properties_with_limits(
                    schema.doc_format_for(&el.properties, &empty_parent),
                    &dfdl_core::limits::ResourceLimits::default(),
                ) {
                    let mut w = Vec::new();
                    element::validation::rep_type_and_facets::check_facets_contradict_warnings(
                        &rp,
                        &mut w,
                    );
                    for msg in w {
                        builder.add_warning(msg);
                    }
                }
            }
        }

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

        fn visit_term(
            term: &XsdTerm,
            top_level_elem_ctx: bool,
            schema: &XsdSchema,
            builder: &mut SchemaBuilder,
        ) {
            match term {
                XsdTerm::Element(el) => visit_elem(el, top_level_elem_ctx, schema, builder),
                XsdTerm::Sequence(s) => visit_seq(s, top_level_elem_ctx, schema, builder),
                XsdTerm::Choice(c) => {
                    scan_props(&c.properties, top_level_elem_ctx, builder);
                    for opt in &c.options {
                        visit_term(opt, top_level_elem_ctx, schema, builder);
                    }
                }
                XsdTerm::GroupRef(_, props) => scan_props(props, top_level_elem_ctx, builder),
            }
        }

        fn visit_elem(
            el: &XsdElement,
            top_level_elem_ctx: bool,
            schema: &XsdSchema,
            builder: &mut SchemaBuilder,
        ) {
            scan_props(&el.properties, top_level_elem_ctx, builder);
            scan_elem_facet_contradictions(el, schema, builder);
            match &el.elem_type {
                XsdType::InlineSequence(s) => visit_seq(s, top_level_elem_ctx, schema, builder),
                XsdType::InlineChoice(c) => {
                    scan_props(&c.properties, top_level_elem_ctx, builder);
                    for opt in &c.options {
                        visit_term(opt, top_level_elem_ctx, schema, builder);
                    }
                }
                _ => {}
            }
        }

        for (qname, seq) in &schema.named_groups {
            if !reachable.iter().any(|r| r == &qname.local_name) {
                visit_seq(seq, false, schema, builder);
            }
        }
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
                    _ => {}
                }
            }
        }
        for el in &schema.top_level_elements {
            if el.name.local_name != root_elem.name.local_name
                && !reachable.iter().any(|r| r == &el.name.local_name)
            {
                visit_elem(el, true, schema, builder);
            }
        }
    }
}
