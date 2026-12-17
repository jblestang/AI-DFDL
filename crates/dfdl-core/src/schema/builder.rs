//! Schema IR Builder and Schema Graph Validation.
//!
//! Provides [`SchemaBuilder`] for programmatically building compiled schemas without XML,
//! separating pre-lowering structural HIR checks from post-lowering SIR semantic validation.
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221).

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    CompiledElement, CompiledSchema, CompiledTerm, LengthKind, NodeId, ResolvedProperties, TermKind,
};
use crate::types::QName;
use crate::util::try_push;

/// Programmatic builder for [`CompiledSchema`] intermediate representations.
#[derive(Debug, Default)]
pub struct SchemaBuilder {
    next_id: u32,
    terms: Vec<CompiledTerm>,
    interned_props: Vec<Arc<ResolvedProperties>>,
    root_id: Option<NodeId>,
    /// Schema variable map.
    pub variable_map: crate::expr::variables::VariableMap,
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    pub unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
    /// Tunable maxHexBinaryLengthInBytes limit.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// Tunable maxSkipLengthInBytes limit.
    pub max_skip_length_in_bytes: usize,
    /// Inverse of `allowSignedIntegerLength1Bit` tunable.
    disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable (`None` means unlimited).
    max_occurs_bounds: Option<usize>,
    /// Inverse of `allowExpressionResultCoercion` tunable.
    disallow_expression_result_coercion: bool,
    /// Optional source file or model identifier associated with the schema.
    source_name: Option<alloc::string::String>,
    /// Schema Definition Warnings collected during compilation.
    pub warnings: Vec<alloc::string::String>,
}

impl SchemaBuilder {
    /// Constructs a new [`SchemaBuilder`].
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: 0,
            terms: Vec::new(),
            interned_props: Vec::new(),
            root_id: None,
            variable_map: crate::expr::variables::VariableMap::new(),
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            disallow_expression_result_coercion: false,
            source_name: None,
            warnings: Vec::new(),
        }
    }

    /// Configures whether 1-bit signed binary integers are disallowed (`allowSignedIntegerLength1Bit=false`).
    #[inline]
    pub fn set_disallow_signed_integer_length_1bit(&mut self, disallow: bool) {
        self.disallow_signed_integer_length_1bit = disallow;
    }

    /// Configures the `maxOccursBounds` tunable (`None` means unlimited).
    #[inline]
    pub fn set_max_occurs_bounds(&mut self, bounds: Option<usize>) {
        self.max_occurs_bounds = bounds;
    }

    /// Configures whether automatic expression result coercion is disallowed.
    #[inline]
    pub fn set_disallow_expression_result_coercion(&mut self, disallow: bool) {
        self.disallow_expression_result_coercion = disallow;
    }

    /// Configures the optional source file or model identifier attached to the compiled schema.
    #[inline]
    pub fn set_source_name(&mut self, source_name: Option<alloc::string::String>) {
        self.source_name = source_name;
    }

    /// Records a non-fatal Schema Definition Warning message.
    #[inline]
    pub fn add_warning(&mut self, msg: alloc::string::String) {
        self.warnings.push(msg);
    }

    /// Defines a DFDL variable in the schema builder (§7).
    pub fn define_variable(
        &mut self,
        name: QName,
        var_type: crate::infoset::value::DfdlSimpleType,
        default_value: Option<crate::infoset::value::DfdlValue>,
    ) {
        self.variable_map
            .define_variable(name, var_type, default_value);
    }

    /// Defines a variable with direction in the variable map.
    pub fn define_variable_with_direction(
        &mut self,
        name: QName,
        var_type: crate::infoset::value::DfdlSimpleType,
        default_value: Option<crate::infoset::value::DfdlValue>,
        direction: crate::expr::variables::VariableDirection,
    ) {
        self.variable_map
            .define_variable_with_direction(name, var_type, default_value, direction);
    }

    /// Defines a variable with explicit direction and external flag in the variable map.
    pub fn define_variable_full(
        &mut self,
        name: QName,
        var_type: crate::infoset::value::DfdlSimpleType,
        default_value: Option<crate::infoset::value::DfdlValue>,
        direction: crate::expr::variables::VariableDirection,
        external: bool,
    ) {
        self.variable_map
            .define_variable_full(name, var_type, default_value, direction, external);
    }

    /// Allocates a new unique [`NodeId`], failing if the 32-bit ID space is exhausted.
    fn alloc_id(&mut self) -> DFDLResult<NodeId> {
        let id = NodeId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Schema term NodeId space exhausted (u32::MAX)",
            )
        })?;
        Ok(id)
    }

    /// Interns resolved properties so identical property configurations share one `Arc`.
    fn intern_props(&mut self, props: ResolvedProperties) -> DFDLResult<Arc<ResolvedProperties>> {
        if let Some(existing) = self.interned_props.iter().find(|p| ***p == props) {
            return Ok(Arc::clone(existing));
        }
        let arc = Arc::new(props);
        try_push(&mut self.interned_props, Arc::clone(&arc))?;
        Ok(arc)
    }

    /// Adds a compiled term to the schema graph builder.
    pub fn add_term(&mut self, name: QName, kind: TermKind) -> DFDLResult<NodeId> {
        let id = self.alloc_id()?;
        let properties = self.intern_props(ResolvedProperties::default())?;
        let term = CompiledTerm {
            id,
            name,
            kind,
            properties,
        };

        if self.root_id.is_none() {
            self.root_id = Some(id);
        }

        try_push(&mut self.terms, term)?;
        Ok(id)
    }

    /// Adds a compiled term with explicit resolved properties to the schema graph builder.
    pub fn add_term_with_props(
        &mut self,
        name: QName,
        kind: TermKind,
        mut properties: crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<NodeId> {
        if properties.encoding_prop.is_constant()
            && !crate::expr::PropertySyntax::parse(properties.encoding.as_str()).is_literal()
        {
            properties.encoding_prop = crate::schema::ir::DfdlProp::parse_with(
                properties.encoding.as_str(),
                |s| Ok(crate::encoding::EncodingKind::parse_name(s)),
            )?;
        }
        properties.encoding_char_bits = properties.encoding.char_bits();
        properties.encoding_unit_bits = properties.encoding.unit_bits();

        match (properties.length, properties.length_prop.as_ref()) {
            (Some(len), Some(crate::schema::ir::DfdlProp::Constant(prop_len)))
                if len != *prop_len =>
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal HIR invariant error: conflicting constant length and length_prop",
                ));
            }
            (None, Some(crate::schema::ir::DfdlProp::Constant(prop_len))) => {
                properties.length = Some(*prop_len);
            }
            (Some(len), None) => {
                properties.length_prop = Some(crate::schema::ir::DfdlProp::constant(len));
            }
            _ => {}
        }
        for calc_slot in [
            &mut properties.input_value_calc_prop,
            &mut properties.output_value_calc_prop,
        ] {
            if let Some(crate::schema::ir::DfdlProp::Constant(ref c)) = calc_slot {
                if let Some(inner) = crate::expr::PropertySyntax::parse_expression_body(c)? {
                    if let Ok(ast) = crate::expr::parse_expr(inner) {
                        *calc_slot = Some(crate::schema::ir::DfdlProp::expression(c.clone(), ast));
                    }
                }
            }
        }
        fn is_pure_constant_ast(node: &crate::expr::ast::ExprAst) -> bool {
            match node {
                crate::expr::ast::ExprAst::Literal(_) => true,
                crate::expr::ast::ExprAst::Variable(_)
                | crate::expr::ast::ExprAst::Path(_) => false,
                crate::expr::ast::ExprAst::Unary { expr, .. } => is_pure_constant_ast(expr),
                crate::expr::ast::ExprAst::Binary { left, right, .. } => {
                    is_pure_constant_ast(left) && is_pure_constant_ast(right)
                }
                crate::expr::ast::ExprAst::IfThenElse {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    is_pure_constant_ast(cond)
                        && is_pure_constant_ast(then_expr)
                        && is_pure_constant_ast(else_expr)
                }
                crate::expr::ast::ExprAst::FnCall { name, args } => {
                    let is_dfdl_cast = name.prefix.as_deref() == Some("dfdl")
                        && matches!(
                            name.local_name.as_str(),
                            "byte"
                                | "short"
                                | "int"
                                | "long"
                                | "unsignedByte"
                                | "unsignedShort"
                                | "unsignedInt"
                                | "unsignedLong"
                        );
                    if (matches!(name.prefix.as_deref(), Some("dfdl") | Some("dfdlx"))
                        && !is_dfdl_cast)
                        || matches!(
                            name.local_name.as_str(),
                            "error"
                                | "checkConstraints"
                                | "count"
                                | "exists"
                                | "empty"
                                | "valueLength"
                                | "contentLength"
                                | "namespace-uri"
                                | "local-name"
                                | "nilled"
                                | "occursIndex"
                                | "testBit"
                        )
                    {
                        return false;
                    }
                    args.iter().all(is_pure_constant_ast)
                }
            }
        }
        if let TermKind::Element(ref elem) = kind {
            if let crate::schema::ir::CompiledType::Simple(st) = elem.type_ir {
                if let Some(crate::schema::ir::DfdlProp::Expression(ref prop_expr)) =
                    properties.input_value_calc_prop
                {
                    let ast = &prop_expr.ast;

                    if st.is_numeric() && is_pure_constant_ast(ast) {
                        let root_path = crate::types::InfosetPath::root();
                        let mut ctx = crate::expr::ExprContext::new(None, &root_path, &[]);
                        match crate::expr::eval_expr(ast, &mut ctx) {
                            Ok(raw_val) => {
                                if let Err(err) = crate::kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                    &raw_val,
                                    &st,
                                    properties.facets.min_exclusive.as_deref() == Some("0"),
                                ) {
                                    if err.code == Some(crate::error::DFDLErrorCode::ValueOutOfRange) {
                                        let msg = alloc::format!(
                                            "Schema Definition Error: Cannot convert on element '{}': {}",
                                            name.local_name, err.message
                                        );
                                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                    }
                                }
                            }
                            Err(err) => {
                                if matches!(
                                    err.code,
                                    Some(
                                        crate::error::DFDLErrorCode::ConversionFailed
                                            | crate::error::DFDLErrorCode::ValueOutOfRange
                                            | crate::error::DFDLErrorCode::IntegerDivByZero
                                            | crate::error::DFDLErrorCode::MaxHexDigitsExceeded
                                    )
                                ) {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: on element '{}': {}",
                                        name.local_name, err.message
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                            }
                        }
                    }
                }
            }
        }
        for (_, ast_opt, raw) in &mut properties.set_variables_compiled {
            if ast_opt.is_none() {
                match crate::expr::PropertySyntax::parse(raw) {
                    crate::expr::PropertySyntax::Expression(body) => {
                        *ast_opt = Some(crate::expr::parse_expr(body)?);
                    }
                    crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                        return Err(crate::expr::PropertySyntax::unterminated_error(u));
                    }
                    crate::expr::PropertySyntax::Literal(_) => {}
                }
            }
            if let Some(ref ast) = *ast_opt {
                if is_pure_constant_ast(ast) {
                    let root_path = crate::types::InfosetPath::root();
                    let mut ctx = crate::expr::ExprContext::new(None, &root_path, &[]);
                    if let Err(err) = crate::expr::eval_expr(ast, &mut ctx) {
                        if err.code == Some(crate::error::DFDLErrorCode::ConversionFailed) {
                            let msg = alloc::format!(
                                "Schema Definition Error: {} (from string to long)",
                                err.message
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }
        for (_, ast_opt, raw_opt) in &mut properties.new_variable_instances_compiled {
            if ast_opt.is_none() {
                if let Some(ref raw) = raw_opt {
                    match crate::expr::PropertySyntax::parse(raw) {
                        crate::expr::PropertySyntax::Expression(body) => {
                            *ast_opt = Some(crate::expr::parse_expr(body)?);
                        }
                        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(crate::expr::PropertySyntax::unterminated_error(u));
                        }
                        crate::expr::PropertySyntax::Literal(_) => {}
                    }
                }
            }
        }
        if let Some(ref mut ext) = properties.ext {
            if ext.length_pattern_regex.is_none() {
                if let Some(ref lp) = ext.length_pattern {
                    if !lp.is_empty() {
                        let re = crate::pattern::DfdlRegex::new(lp).map_err(|e| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid dfdl:lengthPattern '{}': {}",
                                    lp,
                                    e
                                ),
                            )
                        })?;
                        ext.length_pattern_regex = Some(Arc::new(re));
                    }
                }
            }
        }
        if properties.facets.compiled_pattern.is_none() {
            if let Some(ref pat) = properties.facets.pattern {
                // Leave uncompilable XSD xs:pattern facets (e.g. lookarounds rejected by XSD Part 2)
                // uncompiled so dfdl:checkConstraints(.) fails at parse time per regexLookaheadFail2.
                properties.facets.compiled_pattern =
                    crate::pattern::DfdlRegex::new_xsd_pattern(pat)
                        .ok()
                        .map(Arc::new);
            }
        }
        for (pat, compiled) in properties.facets.extra_patterns.iter_mut() {
            if compiled.is_none() {
                *compiled = crate::pattern::DfdlRegex::new_xsd_pattern(pat)
                    .ok()
                    .map(Arc::new);
            }
        }
        for assert_item in &mut properties.asserts {
            match assert_item.test_kind {
                crate::schema::ir::TestKind::Pattern => {
                    if assert_item.compiled_regex.is_none() {
                        let re = crate::pattern::DfdlRegex::new(&assert_item.test_expr).map_err(
                            |e| {
                                DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Invalid regex pattern in dfdl:assert: '{}': {}",
                                        assert_item.test_expr, e
                                    ),
                                )
                            },
                        )?;
                        assert_item.compiled_regex = Some(re);
                    }
                }
                crate::schema::ir::TestKind::Expression => {
                    if assert_item.test_ast.is_none() {
                        if let Some(inner) =
                            crate::expr::PropertySyntax::parse_expression_body(&assert_item.test_expr)?
                        {
                            assert_item.test_ast = Some(crate::expr::parse_expr(inner)?);
                        }
                    }
                }
            }
        }
        if let Some(ref disc) = properties.discriminator {
            if !disc.is_empty() {
                match properties.discriminator_test_kind {
                    crate::schema::ir::TestKind::Pattern => {
                        if properties.discriminator_regex.is_none() {
                            let re = crate::pattern::DfdlRegex::new(disc).map_err(|e| {
                                DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Invalid regex pattern in dfdl:discriminator: '{}': {}",
                                        disc, e
                                    ),
                                )
                            })?;
                            properties.discriminator_regex = Some(alloc::boxed::Box::new(re));
                        }
                    }
                    crate::schema::ir::TestKind::Expression => {
                        if properties.discriminator_ast.is_none() && !disc.trim().is_empty() {
                            if let Some(inner) =
                                crate::expr::PropertySyntax::parse_expression_body(disc)?
                            {
                                properties.discriminator_ast =
                                    Some(alloc::boxed::Box::new(crate::expr::parse_expr(inner)?));
                            }
                        }
                    }
                }
            }
        }
        if properties.choice_dispatch_key_ast.is_none() {
            if let Some(ref key_expr) = properties.choice_dispatch_key {
                let trimmed = key_expr.trim();
                if !trimmed.is_empty() {
                    match crate::expr::PropertySyntax::parse(trimmed) {
                        crate::expr::PropertySyntax::Expression(inner) => {
                            properties.choice_dispatch_key_ast =
                                Some(alloc::boxed::Box::new(crate::expr::parse_expr(inner)?));
                        }
                        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(crate::expr::PropertySyntax::unterminated_error(u));
                        }
                        crate::expr::PropertySyntax::Literal(_) => {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{...}'",
                            ));
                        }
                    }
                }
            }
        }
        if properties.is_alignment_implicit()
            && !matches!(
                kind,
                TermKind::Element(ref e)
                    if matches!(e.type_ir, crate::schema::ir::CompiledType::Complex(_))
            )
        {
            let implicit_bits = compute_term_implicit_alignment_bits(&kind, &properties);
            apply_implicit_alignment_bits(&mut properties, implicit_bits);
        }
        let id = self.alloc_id()?;
        let interned = self.intern_props(properties)?;
        let term = CompiledTerm {
            id,
            name,
            kind,
            properties: interned,
        };

        if self.root_id.is_none() {
            self.root_id = Some(id);
        }

        try_push(&mut self.terms, term)?;
        Ok(id)
    }

    /// Returns a reference to the resolved properties of a term by ID.
    #[must_use]
    pub fn get_term_props(&self, id: NodeId) -> Option<&crate::schema::ir::ResolvedProperties> {
        self.terms
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.properties.as_ref())
    }

    /// Returns a reference to a compiled term by ID.
    #[must_use]
    pub fn get_term(&self, id: NodeId) -> Option<&CompiledTerm> {
        self.terms.iter().find(|t| t.id == id)
    }

    /// Sets the distinguished root element [`NodeId`].
    #[inline]
    pub fn set_root(&mut self, root_id: NodeId) {
        self.root_id = Some(root_id);
    }

    /// Builds and validates the immutable [`CompiledSchema`] without path/signature checks.
    ///
    /// Pass order:
    /// 1. Resolve DFDL §12.1.1 implicit alignments across non-complex and complex terms.
    /// 2. Validate HIR structural integrity (`validate_hir_structural_parts`).
    /// 3. Lower bounded [`SemanticSchema`](crate::schema::semantic::SemanticSchema) (SIR).
    /// 4. Verify SIR structural, type, `ExprId`, and optimization invariants (`SemanticSchema::verify_invariants`).
    /// 5. Validate SIR semantic constraints (`validate_sir_semantic_parts`).
    ///
    /// Production schema compilation should prefer [`Self::build_with_path_validation`], which
    /// additionally runs [`CompiledSchema::validate_query_style_paths`] after SIR lowering.
    pub fn build(mut self) -> DFDLResult<CompiledSchema> {
        let root_element_id = self.root_id.ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Cannot build schema IR without a root element",
            )
        })?;

        // Pass 1: resolve non-complex terms (simple elements, sequences, choices, group refs).
        for idx in 0..self.terms.len() {
            let pending_bits = self.terms.get(idx).and_then(|term| {
                if term.properties.is_alignment_implicit()
                    && !matches!(
                        term.kind,
                        TermKind::Element(ref e)
                            if matches!(e.type_ir, crate::schema::ir::CompiledType::Complex(_))
                    )
                {
                    let implicit_bits =
                        compute_term_implicit_alignment_bits(&term.kind, &term.properties);
                    let expected_align = match term.properties.alignment_units {
                        crate::schema::ir::AlignmentUnits::Bits => implicit_bits,
                        crate::schema::ir::AlignmentUnits::Bytes => {
                            implicit_bits.div_ceil(8).max(1)
                        }
                    };
                    let current_bits = term
                        .properties
                        .ext
                        .as_ref()
                        .map_or(0, |e| e.implicit_alignment_bits);
                    if current_bits != implicit_bits || term.properties.alignment != expected_align
                    {
                        return Some(implicit_bits);
                    }
                }
                None
            });
            if let Some(implicit_bits) = pending_bits {
                if let Some(mut updated) = self.terms.get(idx).map(|t| (*t.properties).clone()) {
                    apply_implicit_alignment_bits(&mut updated, implicit_bits);
                    let interned = self.intern_props(updated)?;
                    if let Some(term) = self.terms.get_mut(idx) {
                        term.properties = interned;
                    }
                }
            }
        }
        // Pass 2: DFDL §12.1.1 — complex element with `alignment="implicit"` inherits its model group's alignment.
        let find_term_ref = |id: NodeId| -> Option<&CompiledTerm> {
            let idx = id.0 as usize;
            if let Some(t) = self.terms.get(idx) {
                if t.id == id {
                    return Some(t);
                }
            }
            self.terms.iter().find(|t| t.id == id)
        };
        let complex_aligns: Vec<(usize, usize)> = self
            .terms
            .iter()
            .enumerate()
            .filter_map(|(idx, term)| {
                if !term.properties.is_alignment_implicit() {
                    return None;
                }
                let TermKind::Element(ref elem) = term.kind else {
                    return None;
                };
                let crate::schema::ir::CompiledType::Complex(mg_id) = elem.type_ir else {
                    return None;
                };
                let mut cur_id = mg_id;
                let mut steps = 0usize;
                let mg_align = loop {
                    if steps >= self.terms.len() {
                        break 1usize;
                    }
                    steps = steps.saturating_add(1);
                    let Some(mg_term) = find_term_ref(cur_id) else {
                        break 1usize;
                    };
                    if let TermKind::GroupRef(target_id) = mg_term.kind {
                        if mg_term.properties.is_alignment_implicit() {
                            cur_id = target_id;
                            continue;
                        }
                    }
                    break mg_term.properties.alignment_in_bits().max(1);
                };
                Some((idx, mg_align))
            })
            .collect();
        for (idx, mg_align) in complex_aligns {
            if let Some(mut updated) = self.terms.get(idx).map(|t| (*t.properties).clone()) {
                apply_implicit_alignment_bits(&mut updated, mg_align);
                let interned = self.intern_props(updated)?;
                if let Some(term) = self.terms.get_mut(idx) {
                    term.properties = interned;
                }
            }
        }

        CompiledSchema::try_from_builder_parts(crate::schema::ir::schema::CompiledSchemaParts {
            root_element_id,
            terms: self.terms,
            variable_map: self.variable_map,
            disallow_signed_integer_length_1bit: self.disallow_signed_integer_length_1bit,
            max_occurs_bounds: self.max_occurs_bounds,
            unqualified_path_step_policy: self.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: self.max_hex_binary_length_in_bytes,
            max_skip_length_in_bytes: self.max_skip_length_in_bytes,
            disallow_expression_result_coercion: self.disallow_expression_result_coercion,
            warnings: self.warnings,
            source_name: self.source_name,
        })
    }

    /// Builds the HIR [`CompiledSchema`] and explicitly lowers it into an executable
    /// [`SemanticSchema`](crate::schema::semantic::SemanticSchema).
    pub fn build_semantic(self) -> DFDLResult<crate::schema::semantic::SemanticSchema> {
        let hir = self.build()?;
        crate::schema::semantic::SemanticLowerer::lower(hir)
    }

    /// Builds the HIR [`CompiledSchema`], lowers it into [`SemanticSchema`](crate::schema::semantic::SemanticSchema),
    /// and executes full static XPath query-style path and expression-signature validation across
    /// all reachable enclosing contexts (`SIR-04`), returning `(error, warnings)` on failure so
    /// callers retain partial diagnostics.
    pub fn build_with_path_validation(
        self,
    ) -> Result<crate::schema::semantic::SemanticSchema, (DFDLError, Vec<alloc::string::String>)> {
        let pre_warnings = self.warnings.clone();
        let hir = self.build().map_err(|err| (err, pre_warnings))?;
        crate::schema::semantic::SemanticLowerer::lower_with_path_validation(hir)
    }
}

/// Computes DFDL Table 14 implicit alignment in bits for a [`crate::schema::ir::CompiledType`].
#[must_use]
pub fn compute_type_implicit_alignment_bits(
    compiled_type: &crate::schema::ir::CompiledType,
    props: &crate::schema::ir::ResolvedProperties,
) -> usize {
    use crate::infoset::DfdlSimpleType;
    use crate::schema::ir::{BinaryCalendarRep, BinaryNumberRep, CompiledType, Representation};

    let mta_bits = || crate::encoding::encoding_mandatory_alignment_bits(&props.encoding);
    match compiled_type {
        CompiledType::Complex(_) => 1,
        CompiledType::Simple(st) => {
            if *st == DfdlSimpleType::String {
                return mta_bits();
            }
            if *st != DfdlSimpleType::HexBinary && props.representation == Representation::Text {
                return mta_bits();
            }
            match st {
                DfdlSimpleType::String => mta_bits(),
                DfdlSimpleType::Boolean => 32,
                DfdlSimpleType::HexBinary
                | DfdlSimpleType::Byte
                | DfdlSimpleType::UnsignedByte
                | DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger => 8,
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        16
                    } else {
                        8
                    }
                }
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        32
                    } else {
                        8
                    }
                }
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => {
                    if props.binary_number_rep == BinaryNumberRep::Binary {
                        64
                    } else {
                        8
                    }
                }
                DfdlSimpleType::Float => 32,
                DfdlSimpleType::Double => 64,
                DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                    match props.binary_calendar_rep() {
                        BinaryCalendarRep::BinarySeconds => 32,
                        BinaryCalendarRep::BinaryMilliseconds => 64,
                        BinaryCalendarRep::Packed
                        | BinaryCalendarRep::Bcd
                        | BinaryCalendarRep::Ibm4690Packed => 8,
                    }
                }
            }
        }
    }
}

/// Computes DFDL Table 14 implicit alignment for `compiled_type` converted to `props.alignment_units`.
#[must_use]
pub fn compute_type_implicit_alignment(
    compiled_type: &crate::schema::ir::CompiledType,
    props: &crate::schema::ir::ResolvedProperties,
) -> usize {
    let bits = compute_type_implicit_alignment_bits(compiled_type, props);
    match props.alignment_units {
        crate::schema::ir::AlignmentUnits::Bits => bits,
        crate::schema::ir::AlignmentUnits::Bytes => bits.div_ceil(8).max(1),
    }
}

/// Applies resolved DFDL Table 14 implicit alignment bits to `props` before interning.
fn apply_implicit_alignment_bits(
    props: &mut crate::schema::ir::ResolvedProperties,
    implicit_bits: usize,
) {
    props.ext_mut().implicit_alignment_bits = implicit_bits;
    props.alignment = match props.alignment_units {
        crate::schema::ir::AlignmentUnits::Bits => implicit_bits,
        crate::schema::ir::AlignmentUnits::Bytes => implicit_bits.div_ceil(8).max(1),
    };
}

/// Computes DFDL Table 14 implicit alignment bits for a compiled term.
#[must_use]
pub fn compute_term_implicit_alignment_bits(
    kind: &TermKind,
    props: &crate::schema::ir::ResolvedProperties,
) -> usize {
    match kind {
        TermKind::Sequence(_) | TermKind::Choice(_) | TermKind::GroupRef(_) => 1,
        TermKind::Element(elem) => compute_type_implicit_alignment_bits(&elem.type_ir, props),
    }
}

fn is_empty_only_delim_token(tok: &str) -> bool {
    let mut rest = tok;
    if rest.is_empty() {
        return true;
    }
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("%ES;") {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("%WSP*;") {
            rest = r;
        } else {
            return false;
        }
    }
    true
}

fn validate_initiated_content_child(
    view: &HirValidationView<'_>,
    child_id: NodeId,
    parent_kind: &str,
) -> DFDLResult<()> {
    let direct_ivc = view
        .get_term(child_id)
        .is_some_and(|t| t.properties.input_value_calc_prop.is_some());
    let mut cur_id = child_id;
    let mut resolved_init: Option<&crate::schema::ir::DfdlProp<alloc::string::String>> = None;
    let mut child_name: &str = "member";
    let mut target_term_opt: Option<&CompiledTerm> = None;
    for _ in 0..crate::limits::MAX_COMPILE_GRAPH_DEPTH {
        let Some(t) = view.get_term(cur_id) else {
            break;
        };
        if child_name == "member" {
            child_name = t.name.local_name.as_str();
        }
        target_term_opt = Some(t);
        if let Some(ref ip) = t.properties.initiator_prop {
            let empty_const = ip.as_constant().is_some_and(|s| s.trim().is_empty());
            if !empty_const || resolved_init.is_none() {
                resolved_init = Some(ip);
            }
            if !empty_const {
                break;
            }
        }
        match &t.kind {
            TermKind::GroupRef(inner_id) => {
                cur_id = *inner_id;
            }
            _ => break,
        }
    }
    if direct_ivc || target_term_opt.is_some_and(|t| t.properties.input_value_calc_prop.is_some()) {
        return Ok(());
    }
    match resolved_init {
        None => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: {parent_kind} child '{child_name}' must define a non-empty dfdl:initiator when dfdl:initiatedContent=\"yes\""
                ),
            ));
        }
        Some(crate::schema::ir::DfdlProp::Constant(lit)) => {
            if lit.trim().is_empty() || lit.split_whitespace().any(is_empty_only_delim_token) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: {parent_kind} child '{child_name}' dfdl:initiator '{lit}' is not defined or cannot match empty string / zero-length data under dfdl:initiatedContent=\"yes\""
                    ),
                ));
            }
        }
        Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
            if expr.raw.contains("%ES;") || expr.raw.contains("%WSP*;") {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: initiatedContent is 'yes' but {parent_kind} child '{child_name}' dfdl:initiator '{}' can match zero-length data",
                        expr.raw
                    ),
                ));
            }
        }
    }
    if let Some(target_term) = target_term_opt {
        if let TermKind::Element(ref el) = target_term.kind {
            if el.is_nillable
                && matches!(
                    target_term.properties.nil_value_delimiter_policy,
                    crate::schema::ir::NilValueDelimiterPolicy::None
                        | crate::schema::ir::NilValueDelimiterPolicy::Terminator
                )
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: nilValueDelimiterPolicy cannot be 'none' or 'terminator' on nillable element '{}' when enclosing group has initiatedContent='yes'",
                        el.name.local_name
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Read-only HIR slice view used by structural HIR and post-lowering SIR validation.
struct HirValidationView<'a> {
    root_element_id: NodeId,
    terms: &'a [CompiledTerm],
}

impl<'a> HirValidationView<'a> {
    #[inline]
    fn get_term(&self, id: NodeId) -> Option<&'a CompiledTerm> {
        let idx = id.0 as usize;
        if let Some(term) = self.terms.get(idx) {
            if term.id == id {
                return Some(term);
            }
        }
        self.terms.iter().find(|t| t.id == id)
    }

    #[inline]
    const fn terms(&self) -> &'a [CompiledTerm] {
        self.terms
    }
}

/// Validates pure structural HIR invariants (term bounds, unique IDs, root, missing references,
/// cycles, depth limits, and non-SIR local property checks) BEFORE SIR lowering.
pub(crate) fn validate_hir_structural_parts(
    parts: &crate::schema::ir::schema::CompiledSchemaParts,
) -> DFDLResult<()> {
    let view = HirValidationView {
        root_element_id: parts.root_element_id,
        terms: &parts.terms,
    };
    validate_hir_view(&view)
}

/// Validates post-lowering Semantic IR constraints (skip bounds, text alignment multiples,
/// `textNumberRep="zoned"` float restrictions, and initiated-content representation) using the
/// already-lowered [`SemanticSchema`](crate::schema::semantic::SemanticSchema) without rebuilding SIR plans.
pub(crate) fn validate_sir_semantic_parts(
    hir: &CompiledSchema,
    semantic: &crate::schema::semantic::SemanticSchema,
) -> DFDLResult<()> {
    let view = HirValidationView {
        root_element_id: hir.root_element_id(),
        terms: hir.terms(),
    };
    for term in view.terms() {
        let framing = semantic.framing_plan(term.id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal SIR invariant error: missing FramingPlan slot",
            )
        })?;
        let lead_bytes = framing.leading_skip_bits.div_ceil(8);
        let trail_bytes = framing.trailing_skip_bits.div_ceil(8);
        if lead_bytes > hir.max_skip_length_in_bytes()
            || trail_bytes > hir.max_skip_length_in_bytes()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Tunable Limit Exceeded Error: leadingSkip or trailingSkip exceeds max_skip_length_in_bytes",
            ));
        }

        match &term.kind {
            TermKind::Element(elem) => {
                if matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_)) {
                    let codec_opt = semantic.codec_plan(term.id);
                    let is_eff_text = codec_opt.is_some_and(|c| {
                        c.effective_representation() == crate::schema::ir::Representation::Text
                    });
                    if is_eff_text
                        && !term.properties.is_alignment_implicit()
                        && term.properties.input_value_calc_prop.is_none()
                        && !matches!(
                            codec_opt,
                            Some(crate::schema::semantic::PhysicalCodecPlan::RepType { .. })
                        )
                        && term.properties.rep_type().is_none()
                        && framing.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
                        && term.properties.alignment_units == crate::schema::ir::AlignmentUnits::Bits
                    {
                        let mta = crate::encoding::encoding_mandatory_alignment_bits(
                            &term.properties.encoding,
                        );
                        if !framing.alignment_bits.is_multiple_of(mta) {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: The given alignment ({} bits) must be a multiple of the encoding specified alignment ({} bits)",
                                    framing.alignment_bits, mta
                                ),
                            ));
                        }
                    }
                    if term.properties.input_value_calc_prop.is_none() {
                        if let Some(crate::schema::semantic::PhysicalCodecPlan::TextNumber {
                            simple_type:
                                st @ (crate::infoset::DfdlSimpleType::Float
                                | crate::infoset::DfdlSimpleType::Double),
                            rep: crate::schema::ir::TextNumberRep::Zoned,
                            ..
                        }) = codec_opt
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                                    st
                                ),
                            ));
                        }
                    }
                }
            }
            TermKind::Sequence(seq) => {
                if term.properties.initiated_content {
                    for member_id in &seq.members {
                        if semantic
                            .term_analysis(*member_id)
                            .is_some_and(|a| a.has_representation)
                        {
                            validate_initiated_content_child(&view, *member_id, "Sequence")?;
                        }
                    }
                }
            }
            TermKind::Choice(_) | TermKind::GroupRef(_) => {}
        }
    }
    Ok(())
}

fn validate_hir_view(view: &HirValidationView<'_>) -> DFDLResult<()> {
    if view.terms().len() > crate::limits::MAX_COMPILE_SCHEMA_TERMS {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema term count exceeds MAX_COMPILE_SCHEMA_TERMS",
        ));
    }
    let mut seen_ids = alloc::collections::BTreeSet::new();
    for term in view.terms() {
        if !seen_ids.insert(term.id.0) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal HIR invariant error: duplicate NodeId in schema graph",
            ));
        }
    }
    let Some(root_term) = view.get_term(view.root_element_id) else {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema root_element_id refers to missing term in IR graph",
        ));
    };
    if !matches!(root_term.kind, TermKind::Element(_)) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Schema root term must be an Element",
        ));
    }

    // Validate reference existence and detect cycles/depth bounds BEFORE descending into
    // recursive property checks or SIR lowering.
    for term in view.terms() {
        match &term.kind {
            TermKind::Element(elem) => {
                if let crate::schema::ir::CompiledType::Complex(complex_id) = elem.type_ir {
                    if view.get_term(complex_id).is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "ComplexType target NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::Sequence(seq) => {
                for &member_id in &seq.members {
                    if view.get_term(member_id).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Sequence member NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::Choice(choice) => {
                for &branch_id in &choice.branches {
                    if view.get_term(branch_id).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Choice branch NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::GroupRef(target_id) => {
                if view.get_term(*target_id).is_none() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "GroupRef target NodeId reference does not exist in schema graph",
                    ));
                }
            }
        }
    }

    let mut visited = Vec::new();
    let mut completed = alloc::collections::BTreeSet::new();
    detect_reference_cycles(view, view.root_element_id, 0, &mut visited, &mut completed)?;

    for term in view.terms() {
        match term.kind {
            TermKind::Element(ref elem) => validate_element_term(view, term, elem)?,
            TermKind::Sequence(_) | TermKind::GroupRef(_) => {}
            TermKind::Choice(ref choice) => validate_choice_term(view, term, choice)?,
        }
    }

    Ok(())
}

fn validate_element_term(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    if elem.min_occurs > elem.max_occurs.unwrap_or(usize::MAX) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "minOccurs cannot be greater than maxOccurs",
        ));
    }
    if term.properties.input_value_calc_prop.is_some()
        && term.properties.output_value_calc_prop.is_some()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Cannot have both dfdl:inputValueCalc and dfdl:outputValueCalc on the same element",
        ));
    }
    if term.properties.input_value_calc_prop.is_some()
        && matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_))
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:inputValueCalc cannot be used on complex elements",
        ));
    }

    validate_element_occurs_count(term, elem)?;
    validate_element_pattern_and_type(view, term, elem)?;
    validate_element_delimiters_and_nil(term, elem)
}

fn validate_element_occurs_count(
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    let is_optional_or_array =
        elem.max_occurs.is_none() || elem.max_occurs > Some(1) || elem.min_occurs == 0;
    if !is_optional_or_array {
        return Ok(());
    }
    match term.properties.occurs_count_kind {
        crate::schema::ir::OccursCountKind::Fixed => {
            if elem.max_occurs != Some(elem.min_occurs) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursCountKind=\"fixed\" requires minOccurs == maxOccurs",
                ));
            }
        }
        crate::schema::ir::OccursCountKind::Expression => {
            if term.properties.occurs_count_prop.is_none() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursCountKind=\"expression\" requires dfdl:occursCount",
                ));
            }
        }
        crate::schema::ir::OccursCountKind::StopValue => {
            validate_occurs_stop_value(term, elem)?;
        }
        _ => {}
    }
    Ok(())
}

fn validate_occurs_stop_value(
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    if matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursCountKind=\"stopValue\" cannot be used on complex elements",
        ));
    }
    let Some(sv_raw) = term.properties.occurs_stop_value() else {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursCountKind=\"stopValue\" requires dfdl:occursStopValue",
        ));
    };
    if sv_raw.split_whitespace().next().is_none() {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursStopValue cannot be empty",
        ));
    }
    match crate::expr::PropertySyntax::parse(sv_raw.trim()) {
        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
            Err(crate::expr::PropertySyntax::unterminated_error(u))
        }
        crate::expr::PropertySyntax::Expression(_) => Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursStopValue cannot be a DFDL expression",
        )),
        crate::expr::PropertySyntax::Literal(lit) => {
            if let crate::schema::ir::CompiledType::Simple(st) = elem.type_ir {
                if st != crate::infoset::DfdlSimpleType::String {
                    for tok in lit.split_whitespace() {
                        if tok == "%ES;" {
                            if st == crate::infoset::DfdlSimpleType::HexBinary {
                                continue;
                            }
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:occursStopValue token '%ES;' is only permitted on xs:string or xs:hexBinary, not {:?}",
                                    st
                                ),
                            ));
                        }
                        let decoded = crate::expr::properties::decode_dfdl_character_entities(tok);
                        if crate::kernel::shared::coercion::parse_typed_literal_token_with_positive(
                            &decoded,
                            st,
                            term.properties.facets.min_exclusive.as_deref() == Some("0"),
                        )
                        .is_none()
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:occursStopValue '{}' is not valid for element type {:?}",
                                    tok,
                                    st
                                ),
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

fn validate_element_pattern_and_type(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    if term.properties.length_kind == LengthKind::Pattern
        && term.properties.input_value_calc_prop.is_none()
        && !term.properties.encoding_prop.is_expression()
    {
        match elem.type_ir {
            crate::schema::ir::CompiledType::Simple(st) => {
                let is_iso8859_hex = st == crate::infoset::value::DfdlSimpleType::HexBinary
                    && matches!(
                        term.properties.encoding,
                        crate::encoding::EncodingKind::Iso8859_1
                    );
                let bad_hex =
                    st == crate::infoset::value::DfdlSimpleType::HexBinary && !is_iso8859_hex;
                let bad_bin = st != crate::infoset::value::DfdlSimpleType::HexBinary
                    && st != crate::infoset::value::DfdlSimpleType::String
                    && term.properties.representation != crate::schema::ir::Representation::Text;
                if bad_hex || bad_bin {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:lengthKind='pattern' requires ISO-8859-1 encoding for xs:hexBinary or representation='text' (DFDL-12-088R), but element '{}' has invalid representation/encoding",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            crate::schema::ir::CompiledType::Complex(complex_id) => {
                if view.get_term(complex_id).is_none() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "ComplexType target NodeId reference does not exist in schema graph",
                    ));
                }
                let mut visited_descendants = Vec::new();
                check_pattern_complex_descendants(view, complex_id, &mut visited_descendants)?;
            }
        }
    } else if let crate::schema::ir::CompiledType::Complex(complex_id) = elem.type_ir {
        if view.get_term(complex_id).is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "ComplexType target NodeId reference does not exist in schema graph",
            ));
        }
        if term.properties.length_kind == LengthKind::Pattern {
            let mut visited_descendants = Vec::new();
            check_pattern_complex_descendants(view, complex_id, &mut visited_descendants)?;
        }
    }
    Ok(())
}

fn validate_element_delimiters_and_nil(
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    if term.properties.length_kind == LengthKind::Delimited
        && term.properties.input_value_calc_prop.is_none()
    {
        if let Some(crate::schema::ir::DfdlProp::Constant(t)) =
            term.properties.terminator_prop.as_ref()
        {
            if !t.is_empty()
                && t.split_whitespace()
                    .any(crate::kernel::shared::delimiters::delim_token_matches_empty)
            {
                if t.split_whitespace().any(|tok| tok == "%ES;") {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                    ));
                }
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:terminator cannot match empty string when dfdl:lengthKind=\"delimited\" (%WSP*; can match empty string)",
                ));
            }
        }
    }
    if term.properties.input_value_calc_prop.is_some() {
        return Ok(());
    }
    if elem.is_nillable && matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
        if term.properties.nil_kind != crate::schema::ir::NilKind::LiteralValue {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                    elem.name.local_name
                ),
            ));
        }
        if let Some(nv) = term.properties.nil_value_str() {
            if nv.trim() != "%ES;" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                        elem.name.local_name, nv
                    ),
                ));
            }
        }
    }
    let has_non_empty_delim = |p: Option<&crate::schema::ir::DfdlProp<alloc::string::String>>| {
        p.is_some_and(|d| d.is_expression() || d.as_constant().is_some_and(|s| !s.is_empty()))
    };
    if matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_)) {
        match term.properties.empty_value_delimiter_policy {
            crate::schema::ir::EmptyValueDelimiterPolicy::Initiator
                if !has_non_empty_delim(term.properties.initiator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Element '{}' has dfdl:emptyValueDelimiterPolicy='initiator' with empty or missing dfdl:initiator",
                        elem.name.local_name
                    ),
                ));
            }
            crate::schema::ir::EmptyValueDelimiterPolicy::Terminator
                if !has_non_empty_delim(term.properties.terminator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Element '{}' has dfdl:emptyValueDelimiterPolicy='terminator' with empty or missing dfdl:terminator",
                        elem.name.local_name
                    ),
                ));
            }
            _ => {}
        }
    }
    if elem.is_nillable {
        match term.properties.nil_value_delimiter_policy {
            crate::schema::ir::NilValueDelimiterPolicy::Initiator
                if !has_non_empty_delim(term.properties.initiator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Nillable element '{}' has dfdl:nilValueDelimiterPolicy='initiator' with empty or missing dfdl:initiator",
                        elem.name.local_name
                    ),
                ));
            }
            crate::schema::ir::NilValueDelimiterPolicy::Terminator
                if !has_non_empty_delim(term.properties.terminator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Nillable element '{}' has dfdl:nilValueDelimiterPolicy='terminator' with empty or missing dfdl:terminator",
                        elem.name.local_name
                    ),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}



fn validate_choice_term(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    choice: &crate::schema::ir::CompiledChoice,
) -> DFDLResult<()> {
    if term.properties.choice_length_kind == LengthKind::Explicit
        && term.properties.choice_length.is_none()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceLengthKind=\"explicit\" requires dfdl:choiceLength",
        ));
    }
    if let Some(ref raw_cdk) = term.properties.choice_dispatch_key {
        let trimmed = raw_cdk.trim();
        if !trimmed.is_empty() {
            match crate::expr::PropertySyntax::parse(trimmed) {
                crate::expr::PropertySyntax::Expression(_) => {}
                crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(crate::expr::PropertySyntax::unterminated_error(u));
                }
                crate::expr::PropertySyntax::Literal(_) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{...}'",
                    ));
                }
            }
        }
    }
    let has_dispatch_key = term
        .properties
        .choice_dispatch_key
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || term.properties.choice_dispatch_key_ast.is_some();
    if has_dispatch_key && term.properties.initiated_content {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceDispatchKey cannot be used with dfdl:initiatedContent=\"yes\"",
        ));
    }

    let mut seen_keys = alloc::collections::BTreeSet::new();
    let mut seen_ranges = Vec::new();
    for branch_id in &choice.branches {
        let Some(branch_term) = view.get_term(*branch_id) else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Choice branch NodeId reference does not exist in schema graph",
            ));
        };
        if term.properties.initiated_content
            && matches!(branch_term.kind, TermKind::Element(_))
            && branch_term.properties.input_value_calc_prop.is_some()
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:inputValueCalc element cannot be a direct branch of a choice with dfdl:initiatedContent=\"yes\"",
            ));
        }
        if term.properties.initiated_content {
            validate_initiated_content_child(view, *branch_id, "Choice")?;
        }
        let bk = branch_term.properties.choice_branch_key.as_deref();
        let br = branch_term.properties.choice_branch_key_ranges.as_deref();
        if has_dispatch_key && bk.is_none() && br.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Choice branch must specify dfdl:choiceBranchKey or dfdl:choiceBranchKeyRanges when dfdl:choiceDispatchKey is set",
            ));
        }
        if let Some(key_str) = bk {
            validate_choice_branch_keys(key_str, &mut seen_keys, &seen_ranges)?;
        }
        if let Some(range_str) = br {
            validate_choice_branch_ranges(range_str, &seen_keys, &mut seen_ranges)?;
        }
    }
    Ok(())
}

fn validate_choice_branch_keys(
    key_str: &str,
    seen_keys: &mut alloc::collections::BTreeSet<alloc::string::String>,
    seen_ranges: &[(i128, i128)],
) -> DFDLResult<()> {
    let mut any_tok = false;
    for tok in key_str.split_whitespace() {
        any_tok = true;
        let decoded = crate::expr::properties::decode_dfdl_character_entities(tok);
        if decoded.is_empty() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKey token cannot decode to empty string",
            ));
        }
        if let Ok(k_num) = decoded.parse::<i128>() {
            if seen_ranges
                .iter()
                .any(|&(r_min, r_max)| k_num >= r_min && k_num <= r_max)
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:choiceBranchKey conflicts with dfdl:choiceBranchKeyRanges",
                ));
            }
        }
        if !seen_keys.insert(decoded) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Duplicate dfdl:choiceBranchKey across choice branches",
            ));
        }
    }
    if !any_tok {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceBranchKey cannot be empty or whitespace-only",
        ));
    }
    Ok(())
}

fn validate_choice_branch_ranges(
    range_str: &str,
    seen_keys: &alloc::collections::BTreeSet<alloc::string::String>,
    seen_ranges: &mut Vec<(i128, i128)>,
) -> DFDLResult<()> {
    let toks: Vec<&str> = range_str.split_whitespace().collect();
    if toks.is_empty() || !toks.len().is_multiple_of(2) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceBranchKeyRanges must contain pairs of integers",
        ));
    }
    for &[r_min_s, r_max_s] in toks.as_chunks::<2>().0 {
        let r_min = r_min_s.parse::<i128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges bounds must be integers",
            )
        })?;
        let r_max = r_max_s.parse::<i128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges bounds must be integers",
            )
        })?;
        if r_min > r_max {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges lower bound exceeds upper bound",
            ));
        }
        if seen_keys
            .iter()
            .filter_map(|s| s.parse::<i128>().ok())
            .any(|k| k >= r_min && k <= r_max)
            || seen_ranges
                .iter()
                .any(|&(o_min, o_max)| r_min <= o_max && o_min <= r_max)
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Overlapping dfdl:choiceBranchKeyRanges across choice branches",
            ));
        }
        seen_ranges.push((r_min, r_max));
    }
    Ok(())
}

fn detect_reference_cycles(
    view: &HirValidationView<'_>,
    current_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    completed: &mut alloc::collections::BTreeSet<NodeId>,
) -> DFDLResult<()> {
    if completed.contains(&current_id) {
        return Ok(());
    }
    if visited.contains(&current_id) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Recursive cycle detected in schema graph references",
        ));
    }
    if depth > crate::limits::MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH",
        ));
    }
    if visited.len() > view.terms().len() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema graph traversal depth exceeded term count",
        ));
    }

    try_push(visited, current_id)?;
    let next_depth = depth.saturating_add(1);

    if let Some(term) = view.get_term(current_id) {
        match term.kind {
            TermKind::Sequence(ref seq) => {
                for &child_id in &seq.members {
                    detect_reference_cycles(view, child_id, next_depth, visited, completed)?;
                }
            }
            TermKind::Choice(ref choice) => {
                for &branch_id in &choice.branches {
                    detect_reference_cycles(view, branch_id, next_depth, visited, completed)?;
                }
            }
            TermKind::GroupRef(target_id) => {
                detect_reference_cycles(view, target_id, next_depth, visited, completed)?;
            }
            TermKind::Element(ref elem) => {
                if let crate::schema::ir::CompiledType::Complex(complex_id) = elem.type_ir {
                    detect_reference_cycles(view, complex_id, next_depth, visited, completed)?;
                }
            }
        }
    }

    visited.pop();
    completed.insert(current_id);
    Ok(())
}

fn check_pattern_complex_descendants(
    view: &HirValidationView<'_>,
    current_id: NodeId,
    visited: &mut Vec<NodeId>,
) -> DFDLResult<()> {
    if visited.contains(&current_id) {
        return Ok(());
    }
    try_push(visited, current_id)?;
    if let Some(term) = view.get_term(current_id) {
        match term.kind {
            TermKind::Element(ref elem) => {
                if term.properties.input_value_calc_prop.is_none() {
                    match elem.type_ir {
                        crate::schema::ir::CompiledType::Simple(st) => {
                            let is_iso8859_hex = st
                                == crate::infoset::value::DfdlSimpleType::HexBinary
                                && matches!(
                                    term.properties.encoding,
                                    crate::encoding::EncodingKind::Iso8859_1
                                );
                            let bad_hex = st == crate::infoset::value::DfdlSimpleType::HexBinary
                                && !term.properties.encoding_prop.is_expression()
                                && !is_iso8859_hex;
                            let bad_bin = st != crate::infoset::value::DfdlSimpleType::HexBinary
                                && st != crate::infoset::value::DfdlSimpleType::String
                                && term.properties.representation
                                    != crate::schema::ir::Representation::Text;
                            if bad_hex || bad_bin {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Elements of complex type with dfdl:lengthKind='pattern' must have child content with representation 'text' (or ISO-8859-1 xs:hexBinary) (DFDL-12-088R), but element '{}' has incompatible representation/encoding",
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                        crate::schema::ir::CompiledType::Complex(child_complex_id) => {
                            check_pattern_complex_descendants(view, child_complex_id, visited)?;
                        }
                    }
                }
            }
            TermKind::Sequence(ref seq) => {
                for &child_id in &seq.members {
                    check_pattern_complex_descendants(view, child_id, visited)?;
                }
            }
            TermKind::Choice(ref choice) => {
                for &branch_id in &choice.branches {
                    check_pattern_complex_descendants(view, branch_id, visited)?;
                }
            }
            TermKind::GroupRef(target_id) => {
                check_pattern_complex_descendants(view, target_id, visited)?;
            }
        }
    }
    visited.pop();
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::field_reassign_with_default,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::infoset::value::DfdlSimpleType;
    use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType};

    #[test]
    fn test_schema_builder_and_validation() {
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        let id = builder
            .add_term(QName::local("root"), TermKind::Element(elem))
            .unwrap();
        builder.set_root(id);

        let schema = builder.build().unwrap();
        assert_eq!(schema.root_element_id(), id);
    }

    #[test]
    fn test_invalid_reference_rejection() {
        let mut builder = SchemaBuilder::new();
        let seq = CompiledSequence {
            members: Vec::from([NodeId(999)]), // Non-existent ID
        };

        let id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .unwrap();
        builder.set_root(id);

        assert!(builder.build().is_err());
    }

    /// Verifies variable declarations, accessors, and graph validation constraints.
    #[test]
    fn test_schema_builder_and_validation_error_branches() {
        use crate::schema::ir::{CompiledChoice, Representation, ResolvedProperties};

        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("v1"),
            DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("val".into())),
        );
        b.define_variable_with_direction(
            QName::local("v2"),
            DfdlSimpleType::Int,
            None,
            crate::expr::variables::VariableDirection::ParseOnly,
        );

        let elem_valid = CompiledElement {
            name: QName::local("e1"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let e1_id = b.add_term_with_props(
            QName::local("e1"),
            TermKind::Element(elem_valid),
            ResolvedProperties::default(),
        ).unwrap();

        assert!(b.get_term(e1_id).is_some());
        assert!(b.get_term_props(e1_id).is_some());

        // Test minOccurs > maxOccurs rejection
        let mut b_min_max = SchemaBuilder::new();
        let elem_invalid = CompiledElement {
            name: QName::local("badOccurs"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 5,
            max_occurs: Some(2),
            is_nillable: false,
            default_value: None,
        };
        let bad_id = b_min_max.add_term(QName::local("badOccurs"), TermKind::Element(elem_invalid)).unwrap();
        b_min_max.set_root(bad_id);
        assert!(b_min_max.build().is_err());

        // Test non-existent choice branch
        let mut b_choice = SchemaBuilder::new();
        let choice = CompiledChoice {
            branches: alloc::vec![NodeId(888)],
        };
        let c_id = b_choice.add_term(QName::local("choice"), TermKind::Choice(choice)).unwrap();
        b_choice.set_root(c_id);
        assert!(b_choice.build().is_err());

        // Test non-existent group ref target
        let mut b_grp = SchemaBuilder::new();
        let g_id = b_grp.add_term(QName::local("grp"), TermKind::GroupRef(NodeId(777))).unwrap();
        b_grp.set_root(g_id);
        assert!(b_grp.build().is_err());

        // Test pattern complex with binary child rejection (DFDL-12-088R)
        let mut b_pat = SchemaBuilder::new();
        let mut bin_props = ResolvedProperties::default();
        bin_props.representation = Representation::Binary;
        let bin_elem = CompiledElement {
            name: QName::local("binChild"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let bin_id = b_pat.add_term_with_props(QName::local("binChild"), TermKind::Element(bin_elem), bin_props).unwrap();

        let seq_pat = CompiledSequence {
            members: alloc::vec![bin_id],
        };
        let seq_id = b_pat.add_term(QName::local("patSeq"), TermKind::Sequence(seq_pat)).unwrap();

        let mut pat_props = ResolvedProperties::default();
        pat_props.length_kind = LengthKind::Pattern;
        let pat_elem = CompiledElement {
            name: QName::local("patRoot"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let pat_root_id = b_pat.add_term_with_props(QName::local("patRoot"), TermKind::Element(pat_elem), pat_props).unwrap();
        b_pat.set_root(pat_root_id);
        assert!(b_pat.build().is_err());

        // Test build without root element
        let b_no_root = SchemaBuilder::new();
        assert!(b_no_root.build().is_err());

        // Test root ID referring to missing term
        let mut b_missing_root = SchemaBuilder::new();
        b_missing_root.set_root(NodeId(9999));
        assert!(b_missing_root.build().is_err());

        // Test cycle detection in schema graph
        let mut b_cycle = SchemaBuilder::new();
        let s1_id = b_cycle.add_term(QName::local("s1"), TermKind::Sequence(CompiledSequence { members: alloc::vec![NodeId(1)] })).unwrap();
        let _s2_id = b_cycle.add_term(QName::local("s2"), TermKind::Sequence(CompiledSequence { members: alloc::vec![s1_id] })).unwrap();
        b_cycle.set_root(s1_id);
        assert!(b_cycle.build().is_err());

        // Test Arc<ResolvedProperties> interning and compact CompiledTerm footprint
        assert!(core::mem::size_of::<CompiledTerm>() <= 160);
        let mut b_intern = SchemaBuilder::new();
        let p1 = ResolvedProperties {
            length: Some(4),
            ..Default::default()
        };
        let p2 = ResolvedProperties {
            length: Some(4),
            ..Default::default()
        };
        let e1 = b_intern
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p1,
            )
            .unwrap();
        let e2 = b_intern
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p2,
            )
            .unwrap();
        let seq = b_intern
            .add_term(
                QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![e1, e2],
                }),
            )
            .unwrap();
        let doc = b_intern
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_intern.set_root(doc);
        let built = b_intern.build().unwrap();
        assert!(Arc::ptr_eq(
            &built.get_term(e1).unwrap().properties,
            &built.get_term(e2).unwrap().properties
        ));

        // Verify builder precompilation populates all remaining regex/AST/DfdlProp fields
        // (P2-3: inputValueCalc and outputValueCalc cannot coexist on the same element)
        let mut b_pre = SchemaBuilder::new();
        let p_pre = ResolvedProperties {
            separator_prop: Some(",".into()),
            length_prop: Some(crate::schema::ir::DfdlProp::constant(4)),
            occurs_count_prop: Some(crate::schema::ir::DfdlProp::constant(2)),
            input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("{ 1 + 2 }".into())),
            discriminator: Some("{ fn:true() }".into()),
            discriminator_test_kind: crate::schema::ir::TestKind::Expression,
            choice_dispatch_key: Some("{ 'A' }".into()),
            asserts: alloc::vec![crate::schema::ir::CompiledAssert {
                test_expr: "[0-9]+".into(),
                test_ast: None,
                compiled_regex: None,
                test_kind: crate::schema::ir::TestKind::Pattern,
                failure_type: crate::schema::ir::FailureType::ProcessingError,
                message: None,
            }],
            facets: crate::schema::ir::SimpleTypeFacets {
                pattern: Some("[a-z]+".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let p_pre_ovc = ResolvedProperties {
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("{ ../a }".into())),
            ..Default::default()
        };
        let ep = b_pre
            .add_term_with_props(
                QName::local("pre"),
                TermKind::Element(CompiledElement {
                    name: QName::local("pre"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_pre,
            )
            .unwrap();
        let ep_ovc = b_pre
            .add_term_with_props(
                QName::local("preOvc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("preOvc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_pre_ovc,
            )
            .unwrap();
        let pre_seq = b_pre
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![ep, ep_ovc] }),
            )
            .unwrap();
        let pre_root = b_pre
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(pre_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_pre.set_root(pre_root);
        let built_pre = b_pre.build().unwrap();
        let tp = &built_pre.get_term(ep).unwrap().properties;
        let tp_ovc = &built_pre.get_term(ep_ovc).unwrap().properties;
        assert!(tp.separator_prop.is_some());
        assert!(tp.length_prop.is_some());
        assert!(tp.occurs_count_prop.is_some());
        assert!(tp.input_value_calc_prop.as_ref().is_some_and(|p| p.is_expression()));
        assert!(tp_ovc.output_value_calc_prop.as_ref().is_some_and(|p| p.is_expression()));
        assert!(tp.discriminator_ast.is_some());
        assert!(tp.choice_dispatch_key_ast.is_some());
        assert!(tp.asserts.first().is_some_and(|a| a.compiled_regex.is_some()));
        assert!(tp.facets.compiled_pattern.is_some());

        // Wave C2: invalid regex / expression / non-element root / dangling & cyclic refs propagate SDE
        let mut b_bad_pat = SchemaBuilder::new();
        let mut bad_pat_props = ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Pattern,
            ..Default::default()
        };
        bad_pat_props.ext_mut().length_pattern = Some("[unclosed".into());
        let add_res = b_bad_pat.add_term_with_props(
            QName::local("bp"),
            TermKind::Element(CompiledElement {
                name: QName::local("bp"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bad_pat_props,
        );
        let build_ok = add_res.map(|id| {
            b_bad_pat.set_root(id);
            b_bad_pat.build()
        });
        assert!(matches!(build_ok, Err(_) | Ok(Err(_))));

        let mut b_non_elem = SchemaBuilder::new();
        let seq_root = b_non_elem
            .add_term(
                QName::local("s"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
            )
            .unwrap();
        b_non_elem.set_root(seq_root);
        assert!(b_non_elem.build().is_err());

        let mut b_dangling = SchemaBuilder::new();
        let d_id = b_dangling
            .add_term(
                QName::local("d"),
                TermKind::Element(CompiledElement {
                    name: QName::local("d"),
                    type_ir: CompiledType::Complex(crate::schema::ir::NodeId(999)),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_dangling.set_root(d_id);
        assert!(b_dangling.build().is_err());

        let mut b_cyc = SchemaBuilder::new();
        let c1 = b_cyc
            .add_term(
                QName::local("c1"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
            )
            .unwrap();
        let c2 = b_cyc.add_term(QName::local("c2"), TermKind::GroupRef(c1)).unwrap();
        b_cyc.terms[0].kind = TermKind::Sequence(CompiledSequence { members: alloc::vec![c2] });
        let cyc_doc = b_cyc
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(c1),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_cyc.set_root(cyc_doc);
        assert!(b_cyc.build().is_err());
    }

    #[test]
    fn test_wave_pu31_builder_validations() {
        use crate::infoset::{DfdlSimpleType, DfdlValue};
        use crate::schema::ir::{
            CompiledChoice, CompiledElement, CompiledSequence, CompiledType, OccursCountKind,
            SimpleTypeFacets,
        };

        // Helper to build a single-element root schema
        let build_elem = |props: ResolvedProperties,
                          ty: CompiledType,
                          min: usize,
                          max: Option<usize>| {
            let mut b = SchemaBuilder::new();
            let id = b
                .add_term_with_props(
                    QName::local("e"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e"),
                        type_ir: ty,
                        min_occurs: min,
                        max_occurs: max,
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            b.set_root(id);
            b.build()
        };

        // P1-9: xs:float range bounds in native f32 + clean formatting + INF/NaN bounds
        let f_facets = SimpleTypeFacets {
            min_inclusive: Some("0.1".into()),
            max_inclusive: Some("0.7".into()),
            ..Default::default()
        };
        assert!(f_facets.validate_value_detailed(&DfdlValue::Float(0.1_f32)).is_ok());
        assert!(f_facets.validate_value_detailed(&DfdlValue::Float(0.7_f32)).is_ok());
        let f_err = f_facets.validate_value_detailed(&DfdlValue::Float(0.8_f32)).unwrap_err();
        assert!(!f_err.message.as_str().contains("0.800000"), "{}", f_err.message);
        let inf_facets = SimpleTypeFacets {
            min_inclusive: Some("-INF".into()),
            max_inclusive: Some("INF".into()),
            ..Default::default()
        };
        assert!(inf_facets.validate_value_detailed(&DfdlValue::Float(f32::INFINITY)).is_ok());
        assert!(inf_facets.validate_value_detailed(&DfdlValue::Float(f32::NEG_INFINITY)).is_ok());
        let inf_err = SimpleTypeFacets {
            max_exclusive: Some("INF".into()),
            ..Default::default()
        }
        .validate_value_detailed(&DfdlValue::Float(f32::INFINITY))
        .unwrap_err();
        assert!(!inf_err.message.as_str().contains("INF.0"), "{}", inf_err.message);

        // P1-10: choice SDE checks
        let mut b_exp = SchemaBuilder::new();
        let e1 = b_exp
            .add_term(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let ch_exp = b_exp
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice { branches: alloc::vec![e1] }),
                ResolvedProperties {
                    choice_length_kind: LengthKind::Explicit,
                    choice_length: None,
                    ..Default::default()
                },
            )
            .unwrap();
        let r_exp = b_exp
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(ch_exp),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_exp.set_root(r_exp);
        assert_eq!(b_exp.build().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // Unbraced literal choiceDispatchKey in SchemaBuilder + choiceDispatchKey & initiatedContent="yes"
        for (dk, ic) in [("1", false), ("{ 'a' }", true)] {
            let mut b = SchemaBuilder::new();
            let br = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: Some("a".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch_res = b.add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice { branches: alloc::vec![br] }),
                ResolvedProperties {
                    choice_dispatch_key: Some(dk.into()),
                    initiated_content: ic,
                    ..Default::default()
                },
            );
            let build_res = ch_res.map(|ch| {
                let r = b
                    .add_term(
                        QName::local("doc"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("doc"),
                            type_ir: CompiledType::Complex(ch),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                    )
                    .unwrap();
                b.set_root(r);
                b.build()
            });
            assert!(matches!(build_res, Err(_) | Ok(Err(_))));
        }

        // Duplicate choiceBranchKey and overlapping choiceBranchKeyRanges -> SDE
        for (k1, r1, k2, r2) in [
            (Some("x"), None, Some("x"), None),
            (None, Some("1 5"), None, Some("5 10")),
            (None, None, Some("y"), None),
        ] {
            let mut b = SchemaBuilder::new();
            let b1 = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: k1.map(Into::into),
                        choice_branch_key_ranges: r1.map(Into::into),
                        ..Default::default()
                    },
                )
                .unwrap();
            let b2 = b
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: k2.map(Into::into),
                        choice_branch_key_ranges: r2.map(Into::into),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch = b
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice { branches: alloc::vec![b1, b2] }),
                    ResolvedProperties {
                        choice_dispatch_key: Some("{ ../k }".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let r = b
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(ch),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b.set_root(r);
            assert_eq!(b.build().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }

        // P1-11: occursCountKind SDEs gated by is_optional_or_array
        assert!(build_elem(
            ResolvedProperties { occurs_count_kind: OccursCountKind::Fixed, ..Default::default() },
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(2),
        )
        .is_err());
        assert!(build_elem(
            ResolvedProperties {
                occurs_count_kind: OccursCountKind::Expression,
                ..Default::default()
            },
            CompiledType::Simple(DfdlSimpleType::Int),
            0,
            Some(2),
        )
        .is_err());
        // Scalar (1, Some(1)) inheriting Fixed or Expression remains valid per DFDL §16.1
        assert!(build_elem(
            ResolvedProperties {
                occurs_count_kind: OccursCountKind::Expression,
                ..Default::default()
            },
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
        )
        .is_ok());
        // StopValue with invalid non-string token fails SDE
        let mut sv_props = ResolvedProperties {
            occurs_count_kind: OccursCountKind::StopValue,
            ..Default::default()
        };
        sv_props.ext_mut().occurs_stop_value = Some("NOT_AN_INT".into());
        assert!(
            build_elem(sv_props, CompiledType::Simple(DfdlSimpleType::Int), 0, None).is_err()
        );

        // P2-3: IVC+OVC, IVC on Complex, IVC direct branch under initiatedContent="yes"
        assert!(build_elem(
            ResolvedProperties {
                input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("1".into())),
                output_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("2".into())),
                ..Default::default()
            },
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
        )
        .is_err());

        let mut b_c = SchemaBuilder::new();
        let seq_c = b_c
            .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: alloc::vec![] }))
            .unwrap();
        let e_c = b_c
            .add_term_with_props(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq_c),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        b_c.set_root(e_c);
        assert!(b_c.build().is_err());

        let mut b_ic = SchemaBuilder::new();
        let ivc_br = b_ic
            .add_term_with_props(
                QName::local("ivc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(crate::schema::ir::DfdlProp::constant("1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let ch_ic = b_ic
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice { branches: alloc::vec![ivc_br] }),
                ResolvedProperties { initiated_content: true, ..Default::default() },
            )
            .unwrap();
        let r_ic = b_ic
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(ch_ic),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_ic.set_root(r_ic);
        assert!(b_ic.build().is_err());
    }

    #[test]
    fn test_wave_pu37_builder_validations() {
        use crate::infoset::DfdlSimpleType;
        use crate::schema::ir::{
            CompiledChoice, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
            OccursCountKind,
        };

        // 1. P2-5: occursStopValue rejects expressions and %ES; on non-string/non-hexBinary.
        for bad_sv in ["{ ../s }", "%ES;"] {
            let mut sb = SchemaBuilder::new();
            let mut props = ResolvedProperties {
                occurs_count_kind: OccursCountKind::StopValue,
                ..Default::default()
            };
            props.ext_mut().occurs_stop_value = Some(bad_sv.into());
            let r = sb
                .add_term_with_props(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            sb.set_root(r);
            assert_eq!(sb.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }
        for (st, sv) in [
            (DfdlSimpleType::String, "%ES;"),
            (DfdlSimpleType::HexBinary, "%ES;"),
            (DfdlSimpleType::String, "{{stop}"),
        ] {
            let mut sb = SchemaBuilder::new();
            let mut props = ResolvedProperties {
                occurs_count_kind: OccursCountKind::StopValue,
                ..Default::default()
            };
            props.ext_mut().occurs_stop_value = Some(sv.into());
            let r = sb
                .add_term_with_props(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(st),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            sb.set_root(r);
            assert!(sb.build_semantic().is_ok());
        }

        // 2. P1-13: initiatedContent="yes" validates represented members & branches.
        for bad_init in [None, Some(""), Some("%ES;"), Some("A %WSP*;")] {
            let mut sb = SchemaBuilder::new();
            let el = sb
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        initiator_prop: bad_init.map(DfdlProp::from),
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = sb
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![el],
                    }),
                    ResolvedProperties {
                        initiated_content: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = sb
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb.set_root(root);
            assert_eq!(sb.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }

        // GroupRef with initiator on target + non-represented IVC member inside Sequence succeeds.
        {
            let mut sb = SchemaBuilder::new();
            let gseq = sb
                .add_term_with_props(
                    QName::local("gseq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![],
                    }),
                    ResolvedProperties {
                        initiator_prop: Some("G:".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let gref = sb.add_term(QName::local("gref"), TermKind::GroupRef(gseq)).unwrap();
            let ivc = sb
                .add_term_with_props(
                    QName::local("ivc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("ivc"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        input_value_calc_prop: Some(DfdlProp::constant("1".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = sb
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![gref, ivc],
                    }),
                    ResolvedProperties {
                        initiated_content: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = sb
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb.set_root(root);
            assert!(sb.build_semantic().is_ok());

            let mut sb_ch = SchemaBuilder::new();
            let br_bad = sb_ch
                .add_term(
                    QName::local("br"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("br"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            let ch = sb_ch
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: alloc::vec![br_bad],
                    }),
                    ResolvedProperties {
                        initiated_content: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root_ch = sb_ch
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(ch),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_ch.set_root(root_ch);
            assert_eq!(sb_ch.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }
    }
}
