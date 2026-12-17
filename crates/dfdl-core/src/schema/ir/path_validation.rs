//! Static XPath query-style path and expression signature validation for [`CompiledSchema`].
//!
//! Normative reference: [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221), [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::schema::common::{NodeId, TestKind};
use super::properties::DfdlProp;
use super::schema::{CompiledSchema, CompiledTerm, CompiledType, TermKind};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::schema::semantic::expr_plan::{unwrap_trace_ast, ExprOrigin};

enum PathTargetResolution<'a> {
    Resolved {
        matches: Vec<&'a CompiledTerm>,
        has_predicate: bool,
    },
    MissingRootStep(String),
    Unresolved,
}

impl CompiledSchema {
    #[inline]
    fn term_elem_contexts(
        semantic: &crate::schema::semantic::SemanticSchema,
        term_id: NodeId,
    ) -> (&[Vec<NodeId>], bool) {
        semantic.expr_plan(term_id).map_or((&[][..], false), |ep| {
            (ep.elem_contexts.as_slice(), ep.context_overflow)
        })
    }

    /// Validates all path expressions in the compiled schema to ensure query-style paths
    /// (paths referencing array elements without index predicates) and static function signatures
    /// conform to DFDL §18, recording path-related warnings onto `semantic`.
    pub(crate) fn validate_query_style_paths(
        &self,
        semantic: &mut crate::schema::semantic::SemanticSchema,
    ) -> DFDLResult<()> {
        let ambig_counts = self.collect_ambiguous_count_targets(semantic);
        let mut path_warnings: Vec<String> = Vec::new();
        let validation_res: DFDLResult<()> = (|| {
            for term in self.terms() {
            if !term.properties.in_scope_namespaces.is_empty() {
                let ns = &term.properties.in_scope_namespaces;
                let with_elem_ctx = |err: DFDLError| -> DFDLError {
                    let msg = alloc::format!("{}", err);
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
                if let Some(expr_str) = term.properties.input_value_calc_str() {
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                    crate::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                if let Some(expr_str) = term.properties.output_value_calc_str() {
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                    crate::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                if let Some(expr_str) = term.properties.length_expr_str() {
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Length);
                    crate::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                if let Some(expr_str) = term.properties.occurs_count_expr_str() {
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OccursCount);
                    crate::expr::validate_expression_namespaces(expr_str, origin_ns).map_err(with_elem_ctx)?;
                }
                if term.properties.discriminator_test_kind == TestKind::Expression {
                    if let Some(ref expr_str) = term.properties.discriminator {
                        let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Discriminator);
                        crate::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(&with_elem_ctx)?;
                    }
                }
                if let Some(expr_str) = term.properties.byte_order_expr_str() {
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("byteOrder"));
                    crate::expr::validate_expression_namespaces(expr_str, origin_ns)
                        .map_err(&with_elem_ctx)?;
                }
                if let Some(ref expr_str) = term.properties.choice_dispatch_key {
                    let origin_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::ChoiceDispatchKey);
                    crate::expr::validate_expression_namespaces(expr_str, origin_ns)
                        .map_err(&with_elem_ctx)?;
                }
                for (prop_name, prop_expr) in [
                    ("encoding", term.properties.encoding_prop.raw_expr()),
                    ("outputNewLine", term.properties.output_new_line_prop().and_then(DfdlProp::raw_expr)),
                    ("initiator", term.properties.initiator_prop.as_ref().and_then(DfdlProp::raw_expr)),
                    ("terminator", term.properties.terminator_prop.as_ref().and_then(DfdlProp::raw_expr)),
                    ("separator", term.properties.separator_prop.as_ref().and_then(DfdlProp::raw_expr)),
                    (
                        "textStandardDecimalSeparator",
                        term.properties
                            .text_standard_decimal_separator_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    (
                        "textStandardGroupingSeparator",
                        term.properties
                            .text_standard_grouping_separator_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    (
                        "textStandardExponentRep",
                        term.properties
                            .text_standard_exponent_rep_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    (
                        "textBooleanTrueRep",
                        term.properties
                            .text_boolean_true_rep_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    (
                        "textBooleanFalseRep",
                        term.properties
                            .text_boolean_false_rep_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    (
                        "calendarLanguage",
                        term.properties
                            .calendar_language_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                    (
                        "binaryFloatRep",
                        term.properties
                            .binary_float_rep_prop()
                            .and_then(DfdlProp::raw_expr),
                    ),
                ] {
                    if let Some(expr_str) = prop_expr {
                        let origin_ns = semantic
                            .term_origin_namespaces(term.id, ExprOrigin::DynamicProperty(prop_name));
                        crate::expr::validate_expression_namespaces(expr_str, origin_ns)
                            .map_err(&with_elem_ctx)?;
                    }
                }
                if let Some(ref scheme) = term.properties.escape_scheme {
                    for raw_esc in [
                        scheme.escape_character.as_deref(),
                        scheme.escape_escape_character.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if let Some(body) =
                            crate::expr::PropertySyntax::parse_expression_body(raw_esc)
                                .map_err(&with_elem_ctx)?
                        {
                            crate::expr::validate_expression_namespaces(body, ns)
                                .map_err(&with_elem_ctx)?;
                        }
                    }
                }
                for assert in &term.properties.asserts {
                    if assert.test_kind == TestKind::Expression {
                        crate::expr::validate_expression_namespaces(&assert.test_expr, ns)
                            .map_err(&with_elem_ctx)?;
                    }
                }
                for (_, _, expr_str) in &term.properties.set_variables_compiled {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                for (_, _, opt_expr) in &term.properties.new_variable_instances_compiled {
                    if let Some(ref expr_str) = opt_expr {
                        crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                    }
                }
            }
            let (elem_contexts, overflowed) = Self::term_elem_contexts(semantic, term.id);
            if overflowed {
                path_warnings.push(alloc::format!(
                    "Schema Definition Warning: Enclosing element context limit reached on '{}'; static path validation could not inspect all paths",
                    term.name.local_name
                ));
            }
            if elem_contexts.is_empty() {
                self.validate_term_exprs(semantic, term, None, &ambig_counts, &mut path_warnings)?;
            } else {
                for ctx_stack in elem_contexts {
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
        for w in path_warnings {
            if !semantic.warnings().contains(&w) {
                semantic.push_warning(w);
            }
        }
        validation_res
    }

    fn validate_term_exprs(
        &self,
        semantic: &crate::schema::semantic::SemanticSchema,
        term: &CompiledTerm,
        ctx_stack: Option<&[NodeId]>,
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        let elem_qname = term.name.prefix.as_ref().map_or_else(
            || {
                if let Some(ref ns) = term.name.namespace {
                    if let Some((pfx, _)) = term
                        .properties
                        .in_scope_namespaces
                        .iter()
                        .find(|(p, uri)| !p.is_empty() && uri == ns.as_str())
                    {
                        return alloc::format!("{}:{}", pfx, term.name.local_name);
                    }
                }
                term.name.local_name.clone()
            },
            |pfx| alloc::format!("{}:{}", pfx, term.name.local_name),
        );
        let wrap_past_root = |raw_expr: &str, res: DFDLResult<()>| -> DFDLResult<()> {
            match res {
                Ok(()) => Ok(()),
                Err(err) => {
                    if err.code == Some(crate::error::DFDLErrorCode::PastRootNavigation) {
                        let inner = raw_expr.trim();
                        let inner = inner
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix('}'))
                            .unwrap_or(inner)
                            .trim();
                        Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Relative path '{}' navigates past root element on element '{}'",
                                inner,
                                elem_qname
                            ),
                        )
                        .with_code(crate::error::DFDLErrorCode::PastRootNavigation))
                    } else {
                        Err(err)
                    }
                }
            }
        };
        let ns = &term.properties.in_scope_namespaces;
        if let Some(ref prop) = term.properties.input_value_calc_prop {
            let raw = prop.raw_expr().unwrap_or("");
            let ast_opt = match prop {
                DfdlProp::Expression(expr) => Some(&expr.ast),
                DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                    semantic.term_expr_ast(term.id, ExprOrigin::InputValueCalc)
                }
                DfdlProp::Constant(_) => None,
            };
            if let Some(ast) = ast_opt {
                let ivc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                wrap_past_root(
                    raw,
                    self.check_ast_query_paths(ast, ctx_stack, ivc_ns, count_mults, warnings),
                )?;
            }
        }
        if let Some(ref prop) = term.properties.output_value_calc_prop {
            let raw = prop.raw_expr().unwrap_or("");
            let ast_opt = match prop {
                DfdlProp::Expression(expr) => Some(&expr.ast),
                DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                    semantic.term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
                }
                DfdlProp::Constant(_) => None,
            };
            if let Some(ast) = ast_opt {
                let ovc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                wrap_past_root(
                    raw,
                    self.check_ast_query_paths(ast, ctx_stack, ovc_ns, count_mults, warnings),
                )?;
            }
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.length_prop {
            let raw = term
                .properties
                .length_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            let len_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Length);
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, len_ns, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.occurs_count_prop {
            Self::validate_occurs_count_ast(&expr.ast, &elem_qname, false)?;
            let raw = term
                .properties
                .occurs_count_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            let oc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OccursCount);
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, oc_ns, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.terminator_prop {
            let raw = term
                .properties
                .terminator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            let term_ns =
                semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("terminator"));
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, term_ns, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.initiator_prop {
            let raw = term
                .properties
                .initiator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            let init_ns =
                semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("initiator"));
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, init_ns, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.separator_prop {
            let raw = term
                .properties
                .separator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            let sep_ns =
                semantic.term_origin_namespaces(term.id, ExprOrigin::DynamicProperty("separator"));
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, sep_ns, count_mults, warnings),
            )?;
        }
        if term.properties.discriminator_test_kind == TestKind::Expression {
            if let Some(ref expr_str) = term.properties.discriminator {
                if let Some(ast) = term
                    .properties
                    .discriminator_ast
                    .as_deref()
                    .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::Discriminator))
                {
                    let disc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::Discriminator);
                    wrap_past_root(
                        expr_str,
                        self.check_ast_query_paths(ast, ctx_stack, disc_ns, count_mults, warnings),
                    )?;
                }
            }
        }
        for (assert_idx, assert) in term.properties.asserts.iter().enumerate() {
            if assert.test_kind != TestKind::Expression {
                continue;
            }
            let assert_ast = assert
                .test_ast
                .as_ref()
                .or_else(|| semantic.term_expr_ast(term.id, ExprOrigin::Assert(assert_idx)));
            if let TermKind::Element(ref el) = term.kind {
                if matches!(el.type_ir, CompiledType::Complex(_)) {
                    if let Some(ast) = assert_ast {
                        fn find_complex_self_cast<'a>(
                            ast: &'a crate::expr::ExprAst,
                            in_scope_namespaces: &[(String, String)],
                        ) -> Option<&'a str> {
                            match ast {
                                crate::expr::ExprAst::FnCall { name, args } => {
                                    let is_xsd = crate::expr::eval::functions::resolve_fn_uri(
                                        name,
                                        in_scope_namespaces,
                                    )
                                    .map(crate::expr::FnNamespace::from_uri)
                                        == Some(crate::expr::FnNamespace::Xsd);
                                    if is_xsd
                                        && args.first().is_some_and(|a| {
                                            matches!(
                                                unwrap_trace_ast(a),
                                                crate::expr::ExprAst::Path(p)
                                                    if !p.is_absolute()
                                                        && p.steps().len() == 1
                                                        && p.steps().first().is_some_and(|s| s.is_self())
                                            )
                                        })
                                    {
                                        return Some(name.local_name.as_str());
                                    }
                                    for a in args {
                                        if let Some(found) =
                                            find_complex_self_cast(a, in_scope_namespaces)
                                        {
                                            return Some(found);
                                        }
                                    }
                                    None
                                }
                                crate::expr::ExprAst::Unary { expr, .. } => {
                                    find_complex_self_cast(expr, in_scope_namespaces)
                                }
                                crate::expr::ExprAst::Binary { left, right, .. } => {
                                    find_complex_self_cast(left, in_scope_namespaces).or_else(|| {
                                        find_complex_self_cast(right, in_scope_namespaces)
                                    })
                                }
                                crate::expr::ExprAst::IfThenElse {
                                    cond,
                                    then_expr,
                                    else_expr,
                                } => find_complex_self_cast(cond, in_scope_namespaces)
                                    .or_else(|| {
                                        find_complex_self_cast(then_expr, in_scope_namespaces)
                                    })
                                    .or_else(|| {
                                        find_complex_self_cast(else_expr, in_scope_namespaces)
                                    }),
                                _ => None,
                            }
                        }
                        if let Some(cast_ty) = find_complex_self_cast(ast, ns) {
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
            if let Some(ast) = assert_ast {
                wrap_past_root(
                    &assert.test_expr,
                    self.check_ast_query_paths(ast, ctx_stack, ns, count_mults, warnings),
                )?;
            }
        }
        for (sv_idx, (_, ast_opt, expr_str)) in
            term.properties.set_variables_compiled.iter().enumerate()
        {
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
        for (nvi_idx, (_, ast_opt, expr_opt)) in term
            .properties
            .new_variable_instances_compiled
            .iter()
            .enumerate()
        {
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
        if matches!(term.kind, TermKind::Choice(_)) {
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
        let mut check_dyn_prop = |prop_raw: &str, expr_ast: &crate::expr::ExprAst| -> DFDLResult<()> {
            wrap_past_root(
                prop_raw,
                self.check_ast_query_paths(expr_ast, ctx_stack, ns, count_mults, warnings),
            )
        };
        let is_binary_byte_order_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                if term.properties.representation == crate::schema::ir::Representation::Binary
                    && matches!(
                        el.type_ir,
                        CompiledType::Simple(st)
                            if !matches!(
                                st,
                                crate::infoset::DfdlSimpleType::String
                                    | crate::infoset::DfdlSimpleType::HexBinary
                            )
                    )
        );
        if is_binary_byte_order_elem {
            if let crate::schema::ir::DfdlProp::Expression(ref expr) = term.properties.byte_order_prop
            {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
        }
        let is_binary_float_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                if term.properties.representation == crate::schema::ir::Representation::Binary
                    && matches!(
                        el.type_ir,
                        CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::Float
                                | crate::infoset::DfdlSimpleType::Double
                        )
                    )
        );
        if is_binary_float_elem {
            if let Some(crate::schema::ir::DfdlProp::Expression(ref expr)) =
                term.properties.binary_float_rep_prop()
            {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
        }
        let is_text_standard_num_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                if term.properties.representation == crate::schema::ir::Representation::Text
                    && term.properties.text_number_rep == crate::schema::ir::TextNumberRep::Standard
                    && matches!(
                        el.type_ir,
                        CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::Int
                                | crate::infoset::DfdlSimpleType::Long
                                | crate::infoset::DfdlSimpleType::Short
                                | crate::infoset::DfdlSimpleType::Byte
                                | crate::infoset::DfdlSimpleType::Integer
                                | crate::infoset::DfdlSimpleType::UnsignedInt
                                | crate::infoset::DfdlSimpleType::UnsignedLong
                                | crate::infoset::DfdlSimpleType::UnsignedShort
                                | crate::infoset::DfdlSimpleType::UnsignedByte
                                | crate::infoset::DfdlSimpleType::NonNegativeInteger
                                | crate::infoset::DfdlSimpleType::Decimal
                                | crate::infoset::DfdlSimpleType::Float
                                | crate::infoset::DfdlSimpleType::Double
                        )
                    )
        );
        if is_text_standard_num_elem {
            for prop in [
                term.properties.text_standard_decimal_separator_prop(),
                term.properties.text_standard_grouping_separator_prop(),
                term.properties.text_standard_exponent_rep_prop(),
            ]
            .into_iter()
            .flatten()
            {
                if let crate::schema::ir::DfdlProp::Expression(ref expr) = prop {
                    check_dyn_prop(&expr.raw, &expr.ast)?;
                }
            }
        }
        let is_text_boolean_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                if term.properties.representation == crate::schema::ir::Representation::Text
                    && matches!(
                        el.type_ir,
                        CompiledType::Simple(crate::infoset::DfdlSimpleType::Boolean)
                    )
        );
        if is_text_boolean_elem {
            for prop in [
                term.properties.text_boolean_true_rep_prop(),
                term.properties.text_boolean_false_rep_prop(),
            ]
            .into_iter()
            .flatten()
            {
                if let crate::schema::ir::DfdlProp::Expression(ref expr) = prop {
                    check_dyn_prop(&expr.raw, &expr.ast)?;
                }
            }
        }
        let is_text_calendar_elem = matches!(
            &term.kind,
            TermKind::Element(el)
                if term.properties.representation == crate::schema::ir::Representation::Text
                    && matches!(
                        el.type_ir,
                        CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::Date
                                | crate::infoset::DfdlSimpleType::Time
                                | crate::infoset::DfdlSimpleType::DateTime
                        )
                    )
        );
        if is_text_calendar_elem {
            if let Some(crate::schema::ir::DfdlProp::Expression(ref expr)) =
                term.properties.calendar_language_prop()
            {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
        }
        let has_delim = |p: Option<&crate::schema::ir::DfdlProp<alloc::string::String>>| {
            p.is_some_and(|d| d.is_expression() || d.as_constant().is_some_and(|s| !s.is_empty()))
        };
        let has_pattern_stmt = (term.properties.discriminator.is_some()
            && term.properties.discriminator_test_kind == TestKind::Pattern)
            || term.properties.asserts.iter().any(|a| a.test_kind == TestKind::Pattern);
        let uses_text_or_delim = matches!(
            &term.kind,
            TermKind::Element(el)
                if matches!(
                    el.type_ir,
                    CompiledType::Simple(st)
                        if st == crate::infoset::DfdlSimpleType::String
                            || (st != crate::infoset::DfdlSimpleType::HexBinary
                                && term.properties.representation
                                    == crate::schema::ir::Representation::Text)
                ) || term.properties.length_units == crate::schema::ir::LengthUnits::Characters
        ) || has_delim(term.properties.initiator_prop.as_ref())
            || has_delim(term.properties.terminator_prop.as_ref())
            || has_delim(term.properties.separator_prop.as_ref())
            || has_pattern_stmt;
        if uses_text_or_delim {
            if let crate::schema::ir::DfdlProp::Expression(ref expr) = term.properties.encoding_prop
            {
                check_dyn_prop(&expr.raw, &expr.ast)?;
            }
            if let Some(crate::schema::ir::DfdlProp::Expression(ref expr)) =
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
    fn validate_occurs_count_ast(
        ast: &crate::expr::ExprAst,
        elem_name: &str,
        allow_complex_parent: bool,
    ) -> DFDLResult<()> {
        match ast {
            crate::expr::ExprAst::Literal(_) | crate::expr::ExprAst::Variable(_) => Ok(()),
            crate::expr::ExprAst::Path(path) => {
                let steps = path.steps();
                if !path.is_absolute() {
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
                    if !steps.first().is_some_and(|s| s.is_parent()) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Path expression in dfdl:occursCount on element '{}' must be absolute or begin with an upward step (..), but was '{}'",
                            elem_name,
                            path
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                for step in steps {
                    if let Some(pred_ast) = step.predicate_ast.as_deref() {
                        Self::validate_occurs_count_ast(pred_ast, elem_name, false)?;
                    } else if let Some(ref pred) = step.predicate_expr {
                        if let Ok(pred_ast) = crate::expr::parse_expr(pred) {
                            Self::validate_occurs_count_ast(&pred_ast, elem_name, false)?;
                        }
                    }
                }
                Ok(())
            }
            crate::expr::ExprAst::Unary { expr, .. } => {
                Self::validate_occurs_count_ast(expr, elem_name, false)
            }
            crate::expr::ExprAst::Binary { left, right, .. } => {
                Self::validate_occurs_count_ast(left, elem_name, false)?;
                Self::validate_occurs_count_ast(right, elem_name, false)
            }
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                Self::validate_occurs_count_ast(cond, elem_name, false)?;
                Self::validate_occurs_count_ast(then_expr, elem_name, false)?;
                Self::validate_occurs_count_ast(else_expr, elem_name, false)
            }
            crate::expr::ExprAst::FnCall { name, args } => {
                let accepts_node_arg0 = matches!(
                    name.local_name.as_str(),
                    "valueLength"
                        | "contentLength"
                        | "exists"
                        | "empty"
                        | "count"
                        | "local-name"
                        | "namespace-uri"
                );
                for (i, arg) in args.iter().enumerate() {
                    Self::validate_occurs_count_ast(arg, elem_name, i == 0 && accepts_node_arg0)?;
                }
                Ok(())
            }
        }
    }

    /// Collects `(seen_req_scalar, seen_optional, seen_array)` per `(path_str, last_step_raw)` across all `fn:count` sites.
    fn collect_ambiguous_count_targets(
        &self,
        semantic: &crate::schema::semantic::SemanticSchema,
    ) -> alloc::collections::BTreeMap<(String, String), (bool, bool, bool)> {
        let mut seen: alloc::collections::BTreeMap<(String, String), (bool, bool, bool)> =
            alloc::collections::BTreeMap::new();
        for term in self.terms() {
            let (elem_contexts, _) = Self::term_elem_contexts(semantic, term.id);
            let single_none = [None];
            let multi_ctxs: Vec<Option<&[NodeId]>>;
            let ctx_iter_slice: &[Option<&[NodeId]>] = if elem_contexts.is_empty() {
                &single_none
            } else {
                multi_ctxs = elem_contexts
                    .iter()
                    .map(|c| (!c.is_empty()).then_some(c.as_slice()))
                    .collect();
                &multi_ctxs
            };
            for &ctx_stack in ctx_iter_slice {
                let ns = &term.properties.in_scope_namespaces;
                if let Some(ref prop) = term.properties.input_value_calc_prop {
                    let ivc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                    match prop {
                        DfdlProp::Expression(e) => {
                            self.collect_count_targets_in_ast(&e.ast, ctx_stack, ivc_ns, &mut seen)
                        }
                        DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                            if let Some(ast) =
                                semantic.term_expr_ast(term.id, ExprOrigin::InputValueCalc)
                            {
                                self.collect_count_targets_in_ast(ast, ctx_stack, ivc_ns, &mut seen);
                            }
                        }
                        DfdlProp::Constant(_) => {}
                    }
                }
                if let Some(ref prop) = term.properties.output_value_calc_prop {
                    let ovc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                    match prop {
                        DfdlProp::Expression(e) => {
                            self.collect_count_targets_in_ast(&e.ast, ctx_stack, ovc_ns, &mut seen)
                        }
                        DfdlProp::Constant(s) if s.trim_start().starts_with('{') => {
                            if let Some(ast) =
                                semantic.term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
                            {
                                self.collect_count_targets_in_ast(ast, ctx_stack, ovc_ns, &mut seen);
                            }
                        }
                        DfdlProp::Constant(_) => {}
                    }
                }
                if let Some(DfdlProp::Expression(ref e)) = term.properties.occurs_count_prop {
                    let oc_ns = semantic.term_origin_namespaces(term.id, ExprOrigin::OccursCount);
                    self.collect_count_targets_in_ast(&e.ast, ctx_stack, oc_ns, &mut seen);
                }
                if term.properties.discriminator_test_kind == TestKind::Expression {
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
                for (idx, assert) in term.properties.asserts.iter().enumerate() {
                    if assert.test_kind == TestKind::Expression {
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

    fn collect_count_targets_in_ast(
        &self,
        ast: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        seen: &mut alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
    ) {
        match ast {
            crate::expr::ExprAst::FnCall { name, args } => {
                let is_xpath = crate::expr::eval::functions::resolve_fn_uri(
                    name,
                    in_scope_namespaces,
                )
                .map(crate::expr::FnNamespace::from_uri)
                    == Some(crate::expr::FnNamespace::Fn);
                if is_xpath && name.local_name == "count" && args.len() == 1 {
                    if let Some(arg) = args.first() {
                        self.record_count_arg_multiplicity(
                            arg,
                            context_stack,
                            in_scope_namespaces,
                            seen,
                        );
                    }
                }
                for a in args {
                    self.collect_count_targets_in_ast(a, context_stack, in_scope_namespaces, seen);
                }
            }
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                self.collect_count_targets_in_ast(cond, context_stack, in_scope_namespaces, seen);
                self.collect_count_targets_in_ast(then_expr, context_stack, in_scope_namespaces, seen);
                self.collect_count_targets_in_ast(else_expr, context_stack, in_scope_namespaces, seen);
            }
            crate::expr::ExprAst::Unary { expr, .. } => {
                self.collect_count_targets_in_ast(expr, context_stack, in_scope_namespaces, seen);
            }
            crate::expr::ExprAst::Binary { left, right, .. } => {
                self.collect_count_targets_in_ast(left, context_stack, in_scope_namespaces, seen);
                self.collect_count_targets_in_ast(right, context_stack, in_scope_namespaces, seen);
            }
            _ => {}
        }
    }

    fn record_count_arg_multiplicity(
        &self,
        arg: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        seen: &mut alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
    ) {
        match arg {
            crate::expr::ExprAst::Path(path) => {
                if let PathTargetResolution::Resolved {
                    matches,
                    has_predicate: false,
                    ..
                } = self.resolve_path_target_from(path, context_stack, in_scope_namespaces)
                {
                    let step_raw = path
                        .last_step()
                        .map(|s| alloc::string::ToString::to_string(s.raw_target()))
                        .unwrap_or_default();
                    let key = (alloc::format!("{}", path), step_raw);
                    let entry = seen.entry(key).or_insert((false, false, false));
                    for t in matches {
                        if let TermKind::Element(ref el) = t.kind {
                            if el.max_occurs.is_none() || el.max_occurs > Some(1) {
                                entry.2 = true;
                            } else if el.min_occurs == 0 {
                                entry.1 = true;
                            } else {
                                entry.0 = true;
                            }
                        }
                    }
                }
            }
            crate::expr::ExprAst::IfThenElse {
                then_expr,
                else_expr,
                ..
            } => {
                self.record_count_arg_multiplicity(
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                    seen,
                );
                self.record_count_arg_multiplicity(
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                    seen,
                );
            }
            _ => {}
        }
    }

    fn check_ast_query_paths(
        &self,
        ast: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        match ast {
            crate::expr::ExprAst::Path(ref path) => {
                self.check_path_for_query_style_from(
                    path,
                    context_stack,
                    in_scope_namespaces,
                    warnings,
                )?;
                for step in path.steps() {
                    if let Some(pred_ast) = step.predicate_ast.as_deref() {
                        self.check_ast_query_paths(
                            pred_ast,
                            context_stack,
                            in_scope_namespaces,
                            count_mults,
                            warnings,
                        )?;
                    } else if let Some(ref pred) = step.predicate_expr {
                        if let Ok(pred_ast) = crate::expr::parse_expr(pred) {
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
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                fn infer_static_expr_type(node: &crate::expr::ExprAst) -> Option<&'static str> {
                    match unwrap_trace_ast(node) {
                        crate::expr::ExprAst::Literal(val) => match val {
                            DfdlValue::String(_) => Some("String"),
                            DfdlValue::Decimal(_) => Some("Decimal"),
                            DfdlValue::Double(_) | DfdlValue::Float(_) => Some("Double"),
                            DfdlValue::Int(_)
                            | DfdlValue::Long(_)
                            | DfdlValue::Short(_)
                            | DfdlValue::Byte(_)
                            | DfdlValue::UnsignedInt(_)
                            | DfdlValue::UnsignedLong(_)
                            | DfdlValue::UnsignedShort(_)
                            | DfdlValue::UnsignedByte(_) => Some("Long"),
                            _ => None,
                        },
                        crate::expr::ExprAst::Binary { op, left, right } => match op {
                            crate::expr::ast::BinaryOp::Div => {
                                match (infer_static_expr_type(left), infer_static_expr_type(right)) {
                                    (Some("Double"), _) | (_, Some("Double")) => Some("Double"),
                                    (Some("Float"), _) | (_, Some("Float")) => Some("Float"),
                                    _ => Some("Decimal"),
                                }
                            }
                            crate::expr::ast::BinaryOp::Add
                            | crate::expr::ast::BinaryOp::Sub
                            | crate::expr::ast::BinaryOp::Mul => {
                                match (infer_static_expr_type(left), infer_static_expr_type(right)) {
                                    (Some("Double"), _) | (_, Some("Double")) => Some("Double"),
                                    (Some("Long"), Some("Long")) => Some("Long"),
                                    _ => None,
                                }
                            }
                            _ => None,
                        },
                        crate::expr::ExprAst::FnCall { name, .. } => match name.local_name.as_str() {
                            "concat" | "string" | "substring" | "substring-before" | "substring-after" => {
                                Some("String")
                            }
                            "double" | "float" => Some("Double"),
                            _ => None,
                        },
                        _ => None,
                    }
                }
                if let (Some(t_ty), Some(e_ty)) = (
                    infer_static_expr_type(then_expr),
                    infer_static_expr_type(else_expr),
                ) {
                    if (t_ty == "String") != (e_ty == "String") {
                        let msg = alloc::format!(
                            "Schema Definition Error: If-expression branches must have similar types: {} vs {}",
                            t_ty,
                            e_ty
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                self.check_ast_query_paths(
                    cond,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                self.check_ast_query_paths(
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                self.check_ast_query_paths(
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
            }
            crate::expr::ExprAst::Unary { expr, .. } => {
                self.check_ast_query_paths(
                    expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
            }
            crate::expr::ExprAst::Binary { left, right, .. } => {
                self.check_ast_query_paths(
                    left,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                self.check_ast_query_paths(
                    right,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
            }
            crate::expr::ExprAst::FnCall { ref name, ref args } => {
                let local = name.local_name.as_str();
                let global_reg = crate::expr::get_global_function_registry();
                let (ns, _) = crate::expr::eval::functions::namespace::resolve_fn_target(
                    name,
                    in_scope_namespaces,
                    global_reg.as_deref(),
                );
                let is_xpath = ns == crate::expr::FnNamespace::Fn;
                let is_dfdl = ns == crate::expr::FnNamespace::Dfdl;

                if is_xpath && local == "adjust-date-to-timezone" {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Unsupported function: fn:adjust-date-to-timezone",
                    ));
                }
                if let Some((min_args, max_args)) =
                    crate::expr::eval::functions::namespace::static_builtin_fn_arity(ns, local)
                {
                    if !(min_args..=max_args).contains(&args.len()) {
                        let display =
                            crate::expr::eval::functions::namespace::format_fn_display_name(
                                name, ns,
                            );
                        let msg = crate::expr::eval::functions::namespace::format_arity_error(
                            &display, min_args, max_args,
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }

                if is_dfdl && (local == "valueLength" || local == "contentLength") {
                    if let Some(arg0) = args.first() {
                        self.validate_length_fn_target(
                            local,
                            arg0,
                            context_stack,
                            in_scope_namespaces,
                        )?;
                    }
                    if let Some(crate::expr::ExprAst::Literal(crate::infoset::DfdlValue::String(
                        units,
                    ))) = args.get(1)
                    {
                        if units.eq_ignore_ascii_case("characters") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:{} lengthUnits 'characters' is not yet supported",
                                local
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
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

                if is_xpath
                    && matches!(local, "ceiling" | "floor" | "round" | "abs" | "round-half-to-even")
                {
                    if let Some(arg0) = args.first() {
                        if let crate::expr::ExprAst::Path(ref p) = unwrap_trace_ast(arg0) {
                            if let PathTargetResolution::Resolved { matches, .. } =
                                self.resolve_path_target_from(p, context_stack, in_scope_namespaces)
                            {
                                if matches.iter().any(|t| {
                                    matches!(
                                        t.kind,
                                        TermKind::Element(ref el)
                                            if el.type_ir
                                                == CompiledType::Simple(
                                                    crate::infoset::value::DfdlSimpleType::HexBinary
                                                )
                                    )
                                }) {
                                    return Err(DFDLError::new_static(
                                        DFDLErrorKind::SchemaDefinition,
                                        "Schema Definition Error: Argument must be of numeric type but was HexBinary",
                                    ));
                                }
                            }
                        }
                    }
                }

                if is_xpath
                    && matches!(
                        local,
                        "count" | "exists" | "empty" | "not" | "exactly-one"
                    )
                {
                    if local == "count" {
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
                        if let Some(arg0) = args.first() {
                            let inner = unwrap_trace_ast(arg0);
                            if let crate::expr::ExprAst::Path(ref p) = inner {
                                match self.resolve_path_target_from(
                                    p,
                                    context_stack,
                                    in_scope_namespaces,
                                ) {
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
                                    PathTargetResolution::Resolved {
                                        matches,
                                        has_predicate: false,
                                    } if matches.len() > 1 => {
                                        let last_step = p.last_step();
                                        let first_match = matches.first();
                                        let qdesc = match (first_match, last_step) {
                                            (Some(t), Some(st)) => {
                                                let clean = st.local_name();
                                                if let Some(ref ns) = t.name.namespace {
                                                    if let Some(pfx) = st.prefix() {
                                                        alloc::format!(
                                                            "{}:{{{}}}{}",
                                                            pfx,
                                                            ns.as_str(),
                                                            clean
                                                        )
                                                    } else {
                                                        alloc::format!("{{{}}}{}", ns.as_str(), clean)
                                                    }
                                                } else {
                                                    alloc::string::ToString::to_string(st.raw_target())
                                                }
                                            }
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
                                    _ => {}
                                }
                                for step in p.steps() {
                                    if let Some(pred_ast) = step.predicate_ast.as_deref() {
                                        self.check_ast_query_paths(
                                            pred_ast,
                                            context_stack,
                                            in_scope_namespaces,
                                            count_mults,
                                            warnings,
                                        )?;
                                    } else if let Some(ref pred) = step.predicate_expr {
                                        if let Ok(pred_ast) = crate::expr::parse_expr(pred) {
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
                        for arg in args {
                            let inner = unwrap_trace_ast(arg);
                            if !matches!(inner, crate::expr::ExprAst::Path(_)) {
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
                    for arg in args {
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
            _ => {}
        }
        Ok(())
    }

    fn validate_length_fn_target(
        &self,
        fn_local: &str,
        arg: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
    ) -> DFDLResult<()> {
        match unwrap_trace_ast(arg) {
            crate::expr::ExprAst::Path(path) => {
                let is_self_or_parent = path
                    .steps()
                    .last()
                    .is_some_and(|s| s.is_self() || s.is_parent());
                if !is_self_or_parent {
                    if let PathTargetResolution::Resolved {
                        matches,
                        has_predicate: false,
                    } = self.resolve_path_target_from(path, context_stack, in_scope_namespaces)
                    {
                        let has_array = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.max_occurs.is_none() || el.max_occurs > Some(1)
                            } else {
                                false
                            }
                        });
                        if has_array {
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
            crate::expr::ExprAst::IfThenElse {
                then_expr,
                else_expr,
                ..
            } => {
                self.validate_length_fn_target(
                    fn_local,
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                )?;
                self.validate_length_fn_target(
                    fn_local,
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                )
            }
            crate::expr::ExprAst::Literal(val) => {
                let ty_name = val.simple_type().xsd_name();
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:{} Expected a path expression, not {}",
                    fn_local,
                    ty_name
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
            }
            _ => {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:{} Expected a path expression, not xs:string",
                    fn_local
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
            }
        }
    }

    fn validate_count_arg(
        &self,
        arg: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        match unwrap_trace_ast(arg) {
            crate::expr::ExprAst::Path(path) => {
                let step_raw = path
                    .last_step()
                    .map(|s| alloc::string::ToString::to_string(s.raw_target()))
                    .unwrap_or_default();
                let key = (alloc::format!("{}", path), step_raw.clone());
                let mult_summary = count_mults.get(&key).copied().unwrap_or((false, false, false));
                if mult_summary.2 && (mult_summary.0 || mult_summary.1) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Path step '{}' is ambiguous: can be an array or a non-array element",
                        step_raw
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                match self.resolve_path_target_from(path, context_stack, in_scope_namespaces) {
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
                        if has_predicate {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                        let has_array = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.max_occurs.is_none() || el.max_occurs > Some(1)
                            } else {
                                false
                            }
                        });
                        let has_optional = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.min_occurs == 0 && el.max_occurs == Some(1)
                            } else {
                                false
                            }
                        });
                        let has_req_scalar = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.min_occurs >= 1 && el.max_occurs == Some(1)
                            } else {
                                false
                            }
                        });
                        if has_array && (has_optional || has_req_scalar) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Path step '{}' is ambiguous: can be an array or a non-array element",
                                step_raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if !has_array && !has_optional && !mult_summary.1 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                        if has_array
                            && path.last_step().is_some_and(|s| s.is_parent())
                        {
                            let w = String::from(
                                "Schema Definition Warning: deprecatedLastUpStepToResolveToArray: Last upward path step '..' resolving to an array is deprecated.",
                            );
                            if !warnings.contains(&w) {
                                warnings.push(w);
                            }
                        }
                        Ok(())
                    }
                    PathTargetResolution::Unresolved => Ok(()),
                }
            }
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                self.check_ast_query_paths(
                    cond,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                if let (
                    crate::expr::ExprAst::Path(p_then),
                    crate::expr::ExprAst::Path(p_else),
                ) = (unwrap_trace_ast(then_expr), unwrap_trace_ast(else_expr))
                {
                    let is_strict_array = |p: &crate::types::InfosetPath| -> Option<bool> {
                        match self.resolve_path_target_from(p, context_stack, in_scope_namespaces) {
                            PathTargetResolution::Resolved {
                                matches,
                                has_predicate: false,
                            } => Some(matches.iter().any(|t| {
                                if let TermKind::Element(ref el) = t.kind {
                                    el.max_occurs.is_none() || el.max_occurs > Some(1)
                                } else {
                                    false
                                }
                            })),
                            PathTargetResolution::Resolved {
                                has_predicate: true,
                                ..
                            } => Some(false),
                            _ => None,
                        }
                    };
                    if let (Some(a), Some(b)) = (is_strict_array(p_then), is_strict_array(p_else)) {
                        if !a || !b {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                    }
                }
                self.validate_count_arg(
                    then_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )?;
                self.validate_count_arg(
                    else_expr,
                    context_stack,
                    in_scope_namespaces,
                    count_mults,
                    warnings,
                )
            }
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: The argument to fn:count must be an array",
            )),
        }
    }

    fn resolve_path_target_from<'a>(
        &'a self,
        path: &crate::types::InfosetPath,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
    ) -> PathTargetResolution<'a> {
        let steps = path.steps();
        if steps.is_empty() {
            return PathTargetResolution::Unresolved;
        }
        let Some(root) = self.root_term() else {
            return PathTargetResolution::Unresolved;
        };
        let mut stack: Vec<&CompiledTerm> = Vec::new();
        let mut idx = 0usize;

        if !path.is_absolute() {
            if let Some(ctx_ids) = context_stack {
                for &id in ctx_ids {
                    if let Some(t) = self.get_term(id) {
                        stack.push(t);
                    }
                }
            }
        }
        if stack.is_empty() {
            stack.push(root);
            let clean_root = root
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&root.name.local_name);
            if path.is_absolute() {
                if let Some(first) = steps.first() {
                    if first.local_name() == clean_root {
                        idx = 1;
                    } else if !first.is_self() && !first.is_parent() {
                        return PathTargetResolution::MissingRootStep(
                            alloc::string::ToString::to_string(first.raw_target()),
                        );
                    }
                }
            }
        }
        if idx == steps.len() {
            let pred = steps
                .last()
                .is_some_and(|s| s.index_predicate.is_some() || s.predicate_expr.is_some());
            return PathTargetResolution::Resolved {
                matches: stack.last().copied().into_iter().collect(),
                has_predicate: pred,
            };
        }
        let mut curr_term = match stack.last() {
            Some(&t) => t,
            None => return PathTargetResolution::Unresolved,
        };
        let mut final_matches: Vec<&CompiledTerm> = Vec::new();
        let mut final_pred = false;

        while idx < steps.len() {
            let Some(step) = steps.get(idx) else {
                break;
            };
            if step.is_self() {
                if idx.saturating_add(1) == steps.len() {
                    final_matches.clear();
                    final_matches.push(curr_term);
                    final_pred = false;
                }
                idx = idx.saturating_add(1);
                continue;
            }
            if step.is_parent() {
                if stack.len() > 1 {
                    let _ = stack.pop();
                }
                if let Some(&parent) = stack.last() {
                    curr_term = parent;
                }
                if idx.saturating_add(1) == steps.len() {
                    final_matches.clear();
                    final_matches.push(curr_term);
                    final_pred = false;
                }
                idx = idx.saturating_add(1);
                continue;
            }

            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            super::path_match::collect_direct_child_element_ids(
                self.terms(),
                curr_term.id,
                step,
                in_scope_namespaces,
                self.unqualified_path_step_policy(),
                true,
                &mut visited,
                &mut match_ids,
            );
            let matches: Vec<&CompiledTerm> = match_ids
                .iter()
                .filter_map(|&id| self.get_term(id))
                .collect();
            if matches.is_empty() {
                return PathTargetResolution::Unresolved;
            }
            if idx.saturating_add(1) == steps.len() {
                final_matches = matches;
                final_pred = step.index_predicate.is_some() || step.predicate_expr.is_some();
                break;
            }
            if let Some(&found) = matches.first() {
                stack.push(found);
                curr_term = found;
            }
            idx = idx.saturating_add(1);
        }

        if final_matches.is_empty() {
            PathTargetResolution::Unresolved
        } else {
            PathTargetResolution::Resolved {
                matches: final_matches,
                has_predicate: final_pred,
            }
        }
    }

    #[cfg(test)]
    pub(super) fn check_path_for_query_style(&self, path: &crate::types::InfosetPath) -> DFDLResult<()> {
        let mut warnings = Vec::new();
        self.check_path_for_query_style_from(path, None, &[], &mut warnings)
    }

    fn check_path_for_query_style_from(
        &self,
        path: &crate::types::InfosetPath,
        context_stack: Option<&[NodeId]>,
        in_scope_namespaces: &[(String, String)],
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        let steps = path.steps();
        if steps.is_empty() {
            return Ok(());
        }
        let contains_unquoted_at = |s: &str| -> bool {
            let mut quote: Option<char> = None;
            for ch in s.chars() {
                if let Some(q) = quote {
                    if ch == q {
                        quote = None;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                } else if ch == '@' {
                    return true;
                }
            }
            false
        };
        for step in steps {
            if step.raw_target().contains('@')
                || step
                    .predicate_expr
                    .as_deref()
                    .is_some_and(contains_unquoted_at)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The 'attribute' axis is an unsupported axis",
                ));
            }
        }
        let root = match self.root_term() {
            Some(r) => r,
            None => return Ok(()),
        };
        let mut stack: Vec<&CompiledTerm> = Vec::new();
        let mut idx = 0;

        if !path.is_absolute() {
            if let Some(ctx_ids) = context_stack {
                for &id in ctx_ids {
                    if let Some(t) = self.get_term(id) {
                        stack.push(t);
                    }
                }
            }
        }
        if stack.is_empty() {
            stack.push(root);
            let clean_root = root
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&root.name.local_name);
            if path.is_absolute() {
                if let Some(first) = steps.first() {
                    if first.local_name() == clean_root {
                        idx = 1;
                    }
                }
            }
        }
        let mut curr_term = match stack.last() {
            Some(&t) => t,
            None => return Ok(()),
        };

        while idx < steps.len() {
            let step = match steps.get(idx) {
                Some(s) => s,
                None => break,
            };

            if step.is_self() {
                idx = idx.saturating_add(1);
                continue;
            }

            if step.is_parent() {
                if stack.len() > 1 {
                    let _ = stack.pop();
                } else if context_stack.is_some() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Relative path step '..' navigates past root element",
                    )
                    .with_code(crate::error::DFDLErrorCode::PastRootNavigation));
                }
                if let Some(parent) = stack.last() {
                    curr_term = *parent;
                    if idx.saturating_add(1) == steps.len() {
                        if let TermKind::Element(ref el) = curr_term.kind {
                            if el.max_occurs.is_none() || el.max_occurs > Some(1) {
                                let w = String::from(
                                    "Schema Definition Warning: deprecatedLastUpStepToResolveToArray: Last upward path step '..' resolving to an array is deprecated.",
                                );
                                if !warnings.contains(&w) {
                                    warnings.push(w);
                                }
                            }
                        }
                    }
                }
                idx = idx.saturating_add(1);
                continue;
            }

            let target_name = step.local_name();
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            super::path_match::collect_direct_child_element_ids(
                self.terms(),
                curr_term.id,
                step,
                in_scope_namespaces,
                self.unqualified_path_step_policy(),
                true,
                &mut visited,
                &mut match_ids,
            );
            let matches: Vec<&CompiledTerm> = match_ids
                .iter()
                .filter_map(|&id| self.get_term(id))
                .collect();
            if matches.is_empty() {
                break;
            }

            let has_array = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    el.max_occurs.is_none() || el.max_occurs > Some(1)
                } else {
                    false
                }
            });
            let has_indexable = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    el.max_occurs.is_none() || el.max_occurs > Some(1) || el.min_occurs == 0
                } else {
                    false
                }
            });
            let has_scalar = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    el.max_occurs == Some(1)
                } else {
                    false
                }
            });
            let has_predicate = step.index_predicate.is_some() || step.predicate_expr.is_some();
            if has_array && has_scalar && !has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Path step is ambiguous: '{}' can be to an array or a non-array element depending on context",
                    target_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if has_array && !has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Query-style paths not supported. Path step '{}' references array element without an index predicate",
                    target_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if !has_indexable && has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Indexing is only allowed on arrays. Path '{}' (step '{}' is not an array)",
                    path,
                    step.to_segment_string()
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if matches.len() > 1 && !has_predicate {
                let w = alloc::format!(
                    "Schema Definition Warning: query-style path expression: step '{}' matches multiple elements",
                    target_name
                );
                if !warnings.contains(&w) {
                    warnings.push(w);
                }
            }

            if let Some(&found) = matches.first() {
                stack.push(found);
                curr_term = found;
            }
            idx = idx.saturating_add(1);
        }
        Ok(())
    }
}
