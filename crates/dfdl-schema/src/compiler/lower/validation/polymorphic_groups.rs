//! Polymorphic named-group expression type and multiplicity consistency validation.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::ExprAst;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::{InfosetPath, QName};

use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

use super::var_refs::{collect_ast_paths, format_infoset_path};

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
    source_name: Option<&str>,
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
            // Skip literal property values; wrap expression syntax errors as compile-time SDEs.
            let Some(body) = dfdl_core::expr::PropertySyntax::parse(&raw_expr).as_expression()
            else {
                continue;
            };
            let ast = dfdl_core::expr::parse_expr_sde(body)?;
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
                            if let Some(sname) = source_name {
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
    validate_polymorphic_group_multiplicity(schema)?;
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
