//! Post-lowering diagnostics, unordered-sequence IVC checks, and unused-component warnings.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::CompiledSchema;

use super::element;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdSchema;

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
        if term.properties.sequence_kind == dfdl_hir::types::SequenceKind::Unordered {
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
/// or escalates it to a `SchemaDefinition` error if `compiler.escalate_warnings` is set.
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
/// Returns `DFDLErrorKind::SchemaDefinition` when `compiler.escalate_warnings` is `true`
/// and an unsuppressed `<xs:appinfo>` source warning is present.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Schema Annotations & Conformance)
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (DFDL Annotation Syntax)
pub(crate) fn collect_appinfo_warnings(
    compiler: &SchemaCompiler<'_>,
    props: &dfdl_hir::properties::PropertyStore,
    scope: &dfdl_hir::properties::PropertyScope<'_>,
    warnings: &mut Vec<String>,
) -> DFDLResult<()> {
    // Respect both component-scoped suppression and compiler-wide warning suppression.
    let suppressed_local = scope
        .get_property(dfdl_core::expr::PropertyKey::SuppressSchemaDefinitionWarnings)
        .is_some_and(|s| s.contains("appinfoDFDLSourceWrong"));
    let suppressed_global = compiler.is_warning_suppressed("appinfoDFDLSourceWrong");
    // Short-circuit before emitting either wrong-source or missing-source warnings.
    if suppressed_local || suppressed_global {
        return Ok(());
    }
    // Handle `<xs:appinfo source="...">` with a non-canonical DFDL source URI.
    if let Some(src) = props.meta().appinfo_source_warning.as_deref() {
        // Escalated warnings immediately abort compilation as Schema Definition Errors.
        if compiler.escalate_warnings {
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
        if compiler.escalate_warnings {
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
pub(super) fn collect_reachable_def_names(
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
pub(super) fn collect_unused_component_expr_warnings(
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
