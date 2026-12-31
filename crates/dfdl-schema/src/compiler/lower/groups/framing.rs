//! Sequence/choice member framing, discriminator detection, and delimiter checks.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::TermKind;
use dfdl_hir::properties::PropertyStore;
use dfdl_hir::types::NodeId;

use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

use super::MemberResolveScope;

pub(super) fn resolve_member_occurs_count_kind(
    elem: &XsdElement,
    scope: MemberResolveScope<'_>,
) -> DFDLResult<String> {
    resolve_member_inheritable_prop(elem, scope, "occursCountKind", "implicit")
}

/// Resolves an inheritable element property across local, `dfdl:ref`, referenced global
/// element, document default format, and root global format scopes.
pub(super) fn resolve_member_inheritable_prop(
    elem: &XsdElement,
    scope: MemberResolveScope<'_>,
    prop_name: &str,
    default_val: &str,
) -> DFDLResult<String> {
    let MemberResolveScope {
        schema,
        parent_props,
        resolved_global_format,
    } = scope;
    // Tier 1: local property on `elem` or its `dfdl:ref` format.
    if let Some(val) = elem.properties.get_property(prop_name) {
        return Ok(String::from(val));
    }
    if elem.properties.get_property("ref").is_some() {
        let mut elem_props = elem.properties.clone();
        crate::compiler::annotations::resolve_ref_formats(
            &mut elem_props,
            &schema.defined_formats,
        )?;
        if let Some(val) = elem_props.get_property(prop_name) {
            return Ok(String::from(val));
        }
    }
    // Tier 2: referenced global element declaration and its document format.
    if elem.properties.meta().element_ref.is_some() {
        if let Some(target_global) = schema.top_level_elements.iter().find(|g| {
            g.name.local_name == elem.name.local_name && g.name.namespace == elem.name.namespace
        }) {
            // Direct property on the referenced global element.
            if let Some(val) = target_global.properties.get_property(prop_name) {
                return Ok(String::from(val));
            }
            // `dfdl:ref` format attached to the global element.
            if target_global.properties.get_property("ref").is_some() {
                let mut tg_props = target_global.properties.clone();
                crate::compiler::annotations::resolve_ref_formats(
                    &mut tg_props,
                    &schema.defined_formats,
                )?;
                if let Some(val) = tg_props.get_property(prop_name) {
                    return Ok(String::from(val));
                }
            }
            // Document default format of the file defining the global element
            // (empty parent store avoids leaking the caller's doc_key).
            if let Some(doc_fmt) =
                schema.doc_format_for(&target_global.properties, &PropertyStore::new())
            {
                if let Some(val) = doc_fmt.get_property(prop_name) {
                    return Ok(String::from(val));
                }
                // Also resolve `dfdl:ref` chained on the target document's `<dfdl:format>`.
                if doc_fmt.get_property("ref").is_some() {
                    let mut resolved_doc = doc_fmt.clone();
                    crate::compiler::annotations::resolve_ref_formats(
                        &mut resolved_doc,
                        &schema.defined_formats,
                    )?;
                    if let Some(val) = resolved_doc.get_property(prop_name) {
                        return Ok(String::from(val));
                    }
                }
            }
        }
    }
    // Tier 3: enclosing document default `<dfdl:format>` for `elem`.
    if let Some(doc_fmt) = schema.doc_format_for(&elem.properties, parent_props) {
        if let Some(val) = doc_fmt.get_property(prop_name) {
            return Ok(String::from(val));
        }
        // Resolve `dfdl:ref` on the caller document's `<dfdl:format>` as well.
        if doc_fmt.get_property("ref").is_some() {
            let mut resolved_doc = doc_fmt.clone();
            crate::compiler::annotations::resolve_ref_formats(
                &mut resolved_doc,
                &schema.defined_formats,
            )?;
            if let Some(val) = resolved_doc.get_property(prop_name) {
                return Ok(String::from(val));
            }
        }
    }
    // Tier 4 & 5: root global format (only if in root doc) or caller-supplied default.
    let elem_doc_key = elem.properties.doc_key_or_inherited(Some(parent_props));
    let is_root_doc = match (elem_doc_key, schema.root_doc_key.as_deref()) {
        (Some(k), Some(rk)) => k == rk,
        _ => true,
    };
    // Non-root schema documents cannot fall back to root `global_format`.
    Ok(String::from(if is_root_doc {
        resolved_global_format
            .get_property(prop_name)
            .unwrap_or(default_val)
    } else {
        default_val
    }))
}

/// Recursively checks whether `elem`, its referenced global element, or its
/// inline/named complex type contains any `dfdl:discriminator` annotation.
///
/// Used by `validate_ordered_sequence_members` to determine whether an
/// unbounded `occursCountKind="implicit"` array in a positional sequence is
/// bounded/terminated by a discriminator.
///
/// # Edge Cases
///
/// - **Global element ref resolution**: Matches `top_level_elements` first by
///   `(namespace, local_name)`, then by `(prefix, local_name)`, then
///   unqualified `local_name`, and finally falls back to any global element
///   sharing `local_name`.
/// - **Cycle protection**: `visited` uses disjoint `"E:"`, `"T:"`, and `"G:"`
///   prefixes so an element, complex type, and group with identical names do
///   not collide in the visited set.
///
/// # Arguments
///
/// * `elem` - Element AST node to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving element refs and complex types.
/// * `visited` - Cycle-guard set keyed by `"E:<ns>:<local>"` and
///   `"T:<ns>:<local>"` to avoid infinite recursion on cyclic type/ref graphs.
///
/// # Returns
///
/// `true` if any reachable discriminator is found, otherwise `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
pub(super) fn elem_has_discriminator(
    elem: &XsdElement,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    // Check both parsed `discriminator` annotations and raw/prefixed property keys.
    if elem.properties.discriminator_count > 0
        || elem.properties.get_property("discriminator").is_some()
        || elem.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    // Follow global element reference by namespace, prefix, or unqualified
    // local name fallback.
    if elem.properties.meta().element_ref.is_some() {
        if let Some(target) = schema
            .top_level_elements
            .iter()
            .find(|g| {
                if g.name.local_name != elem.name.local_name {
                    return false;
                }
                if let (Some(ref g_ns), Some(ref e_ns)) = (&g.name.namespace, &elem.name.namespace)
                {
                    g_ns == e_ns
                } else if let (Some(ref g_p), Some(ref e_p)) = (&g.name.prefix, &elem.name.prefix) {
                    g_p == e_p
                } else {
                    elem.name.namespace.is_none()
                }
            })
            .or_else(|| {
                schema
                    .top_level_elements
                    .iter()
                    .find(|g| g.name.local_name == elem.name.local_name)
            })
        {
            // Guard against cyclic element references using an `"E:..."` key.
            let key = alloc::format!("E:{:?}:{}", target.name.namespace, target.name.local_name);
            if visited.insert(key) && elem_has_discriminator(target, schema, visited) {
                return true;
            }
        }
    }
    // Recurse into inline or named complex types containing sequences/choices.
    match &elem.elem_type {
        XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema, visited),
        XsdType::InlineChoice(choice) => choice_has_discriminator(choice, schema, visited),
        XsdType::Complex(type_qname) => {
            let key = alloc::format!("T:{:?}:{}", type_qname.namespace, type_qname.local_name);
            // Stop if this named complex type was already inspected on the path.
            if !visited.insert(key) {
                return false;
            }
            if let Some((_, ct)) = schema
                .find_named_complex_type(type_qname.namespace.as_deref(), &type_qname.local_name)
            {
                match ct {
                    XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema, visited),
                    XsdType::InlineChoice(choice) => {
                        choice_has_discriminator(choice, schema, visited)
                    }
                    _ => false,
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Returns `true` if `seq` itself or any descendant term in `seq.members`
/// defines a `dfdl:discriminator`.
///
/// Short-circuits as soon as a direct discriminator annotation/property on
/// `seq` or any recursive member match is found.
///
/// # Arguments
///
/// * `seq` - Sequence AST node to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving nested refs and types.
/// * `visited` - Cycle-guard set shared across recursive discriminator lookups.
///
/// # Returns
///
/// `true` if `seq` or any reachable descendant contains a discriminator.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
fn seq_has_discriminator(
    seq: &XsdSequence,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    if seq.properties.discriminator_count > 0
        || seq.properties.get_property("discriminator").is_some()
        || seq.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    // Descend into all sequence members until a discriminator is found.
    seq.members
        .iter()
        .any(|m| term_has_discriminator(m, schema, visited))
}

/// Returns `true` if `choice` itself or any branch option in `choice.options`
/// defines a `dfdl:discriminator`.
///
/// Short-circuits on a direct discriminator on `choice` or on the first branch
/// term that contains a discriminator.
///
/// # Arguments
///
/// * `choice` - Choice AST node to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving nested refs and types.
/// * `visited` - Cycle-guard set shared across recursive discriminator lookups.
///
/// # Returns
///
/// `true` if `choice` or any reachable branch contains a discriminator.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
fn choice_has_discriminator(
    choice: &XsdChoice,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    if choice.properties.discriminator_count > 0
        || choice.properties.get_property("discriminator").is_some()
        || choice
            .properties
            .get_property("dfdl:discriminator")
            .is_some()
    {
        return true;
    }
    // Descend into choice branches until a discriminator is found.
    choice
        .options
        .iter()
        .any(|o| term_has_discriminator(o, schema, visited))
}

/// Dispatches recursive discriminator presence detection across `XsdTerm`
/// variants, guarding `<xs:group ref="..."/>` expansion via `"G:<ns>:<local>"`
/// keys in `visited`.
///
/// Missing group definitions and previously visited cyclic group keys return
/// `false` so validation terminates cleanly and leaves missing-group errors to
/// `lower_term_to_ir_with_state`.
///
/// # Arguments
///
/// * `term` - AST term to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving `named_groups`.
/// * `visited` - Cycle-guard set shared across recursive discriminator lookups.
///
/// # Returns
///
/// `true` if `term` or any unvisited referenced definition contains a
/// discriminator.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
pub(super) fn term_has_discriminator(
    term: &XsdTerm,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    match term {
        XsdTerm::Element(e) => elem_has_discriminator(e, schema, visited),
        XsdTerm::Sequence(s) => seq_has_discriminator(s, schema, visited),
        XsdTerm::Choice(c) => choice_has_discriminator(c, schema, visited),
        XsdTerm::GroupRef(qname, props) => {
            // Check discriminators placed directly on the `<xs:group ref="..."/>`.
            if props.discriminator_count > 0
                || props.get_property("discriminator").is_some()
                || props.get_property("dfdl:discriminator").is_some()
            {
                return true;
            }
            // Guard against cyclic group references using `"G:..."` keys.
            let key = alloc::format!("G:{:?}:{}", qname.namespace, qname.local_name);
            if !visited.insert(key) {
                return false;
            }
            if let Some((_, grp)) = schema
                .named_groups
                .iter()
                .find(|(q, _)| q.local_name == qname.local_name && q.namespace == qname.namespace)
            {
                seq_has_discriminator(grp, schema, visited)
            } else {
                false
            }
        }
    }
}

/// Collects all physical, delimited text simple elements reachable beneath
/// `term_id` whose scan is not already bounded by an inner delimiter.
///
/// An element is collected only when:
/// - Its IR type is `CompiledType::Simple`.
/// - `representation == Text` and `lengthKind == Delimited`.
/// - Neither `inputValueCalc` nor `outputValueCalc` is set (so it consumes
///   physical bitstream bytes).
/// - It does not define its own non-empty `dfdl:terminator`.
///
/// Recursion stops at any intermediate `GroupRef`, `Sequence`, or `Choice` that
/// supplies its own non-empty terminator (or `dfdl:separator` on nested
/// sequences), since that inner delimiter determines the scanning encoding.
///
/// # Edge Cases
///
/// - Virtual elements (`inputValueCalc` or `outputValueCalc`) are skipped
///   because they are computed rather than scanned from the input bitstream.
/// - Missing `NodeId` entries return cleanly without error so partial or
///   synthetic builder states never panic.
///
/// # Arguments
///
/// * `builder` - `SchemaBuilder` holding compiled IR terms and properties.
/// * `term_id` - `NodeId` of the term to inspect.
/// * `out` - Output accumulator of `(CompiledElement, ResolvedProperties)` pairs.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164)
fn collect_unterminated_delimited_leaf_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<(
        &'a dfdl_hir::ir::CompiledElement,
        &'a dfdl_hir::ir::ResolvedProperties,
    )>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(e) => {
            // Only physical delimited text simple elements rely on enclosing
            // delimiters to find their end of content.
            if matches!(e.type_ir, dfdl_hir::ir::CompiledType::Simple(_)) {
                let p = &term.properties;
                if p.representation == dfdl_hir::types::Representation::Text
                    && p.length_kind == dfdl_hir::types::LengthKind::Delimited
                    && p.input_value_calc_prop.is_none()
                    && p.output_value_calc_prop.is_none()
                    && p.terminator_str().is_none_or(|t| t.is_empty())
                {
                    out.push((e, p));
                }
            }
        }
        TermKind::GroupRef(target_id) => {
            // Stop descending if the group reference itself defines a terminator.
            if term
                .properties
                .terminator_str()
                .is_none_or(|t| t.is_empty())
            {
                collect_unterminated_delimited_leaf_elems(builder, *target_id, out);
            }
        }
        TermKind::Sequence(seq) => {
            // Nested sequences with their own terminator or separator bound
            // their children locally rather than relying on outer delimiters.
            let has_own_term = term
                .properties
                .terminator_str()
                .is_some_and(|t| !t.is_empty());
            let has_own_sep = term
                .properties
                .separator_str()
                .is_some_and(|s| !s.is_empty());
            if !has_own_term && !has_own_sep {
                for &mid in &seq.members {
                    collect_unterminated_delimited_leaf_elems(builder, mid, out);
                }
            }
        }
        TermKind::Choice(ch) => {
            // Stop descending if the inner choice provides its own terminator.
            if term
                .properties
                .terminator_str()
                .is_none_or(|t| t.is_empty())
            {
                for &bid in &ch.branches {
                    collect_unterminated_delimited_leaf_elems(builder, bid, out);
                }
            }
        }
    }
}

/// Validates that any enclosing or adjacent delimiter capable of terminating an
/// unterminated delimited text leaf element uses a compatible character encoding.
///
/// Handles two regimes:
/// - **Separated sequence (`has_effective_separator == true`)**: If the
///   sequence's `separator` can terminate a leaf element (when
///   `separatorPosition == Postfix`, a subsequent physical sibling exists, or
///   the element is an array with `maxOccurs != Some(1)`), the leaf encoding
///   must match the sequence encoding.
/// - **Unseparated or single-physical-member sequence**: If the sequence itself
///   defines a non-empty `terminator`, its encoding must match; additionally,
///   for a direct `TermKind::Element` member followed by a physical delimited
///   text sibling (having `lengthKind="delimited"`, a terminator, or an
///   initiator), the two adjacent encodings must be compatible.
///
/// # Edge Cases
///
/// - When `has_effective_separator` is `true`, the final scalar member under
///   `Infix` or `Prefix` separator position is exempt from separator encoding
///   matching unless it is an array (`maxOccurs != Some(1)`), because no
///   separator follows its last occurrence.
/// - Virtual `inputValueCalc` siblings are skipped when searching for the next
///   physical sibling in both regimes.
///
/// # Arguments
///
/// * `builder` - `SchemaBuilder` providing compiled IR term lookup.
/// * `members` - Lowered `NodeId` slice of the sequence's members.
/// * `has_effective_separator` - `true` when a non-empty separator applies to
///   more than one physical member.
/// * `resolved_props` - Resolved properties of the enclosing `<xs:sequence>`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a terminating separator,
/// sequence terminator, or next sibling's delimiter has an incompatible encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
pub(super) fn validate_sequence_delimiter_encodings(
    builder: &SchemaBuilder,
    members: &[NodeId],
    has_effective_separator: bool,
    resolved_props: &dfdl_hir::ir::ResolvedProperties,
) -> DFDLResult<()> {
    // Reuse `leaf_buf` across sequence members to avoid per-member allocations.
    let seq_encoding = resolved_props.encoding;
    let mut leaf_buf = Vec::new();
    for (idx, &child_id) in members.iter().enumerate() {
        leaf_buf.clear();
        collect_unterminated_delimited_leaf_elems(builder, child_id, &mut leaf_buf);
        // Adjacent-sibling encoding comparison only applies when the current
        // sequence member is a direct `<xs:element>` rather than a sub-group.
        let direct_elem = matches!(
            builder.get_term(child_id).map(|t| &t.kind),
            Some(TermKind::Element(_))
        );
        for &(child_elem, child_props) in &leaf_buf {
            let child_encoding = child_props.encoding;
            if has_effective_separator {
                // Determine whether the sequence separator can actually appear
                // immediately after this member:
                // - always for `Postfix` separators (every item is followed by sep),
                // - when any later physical (non-`inputValueCalc`) member exists,
                // - or when this element is an array whose occurrences are separated.
                let has_next_physical = members
                    .get(idx.saturating_add(1)..)
                    .unwrap_or(&[])
                    .iter()
                    .any(|&mid| {
                        builder
                            .get_term_props(mid)
                            .map(|p| p.input_value_calc_prop.is_none())
                            .unwrap_or(true)
                    });
                let is_array = child_elem.max_occurs != Some(1);
                let separator_terminates_child = resolved_props.separator_position
                    == dfdl_hir::types::SeparatorPosition::Postfix
                    || has_next_physical
                    || is_array;
                // A terminating separator cannot be scanned reliably if its
                // character encoding differs from the element it terminates.
                if separator_terminates_child && !child_encoding.is_compatible_with(seq_encoding) {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                ));
                }
            } else {
                // Without an active separator, check the sequence's own
                // terminator against every unterminated delimited leaf.
                if resolved_props
                    .terminator_str()
                    .is_some_and(|t| !t.is_empty())
                    && !child_encoding.is_compatible_with(seq_encoding)
                {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                    "Schema Definition Error: encoding of terminator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                ));
                }
                // Check against the next physical sibling if it starts or ends
                // with a text delimiter that could terminate `child_elem`.
                if direct_elem {
                    // Locate the first subsequent non-`inputValueCalc` member.
                    if let Some(next_id) = members.get(idx.saturating_add(1)..).and_then(|rest| {
                        rest.iter().copied().find(|&mid| {
                            builder
                                .get_term_props(mid)
                                .map(|p| p.input_value_calc_prop.is_none())
                                .unwrap_or(true)
                        })
                    }) {
                        if let Some(next_props) = builder.get_term_props(next_id) {
                            // Only delimited text siblings (or siblings with
                            // explicit text initiator/terminator) act as a
                            // scanning delimiter for the preceding element.
                            let next_is_delimited_text = next_props.representation
                                == dfdl_hir::types::Representation::Text
                                && (next_props.length_kind
                                    == dfdl_hir::types::LengthKind::Delimited
                                    || next_props.terminator_str().is_some_and(|t| !t.is_empty())
                                    || next_props.initiator_str().is_some_and(|i| !i.is_empty()));
                            let next_enc = next_props.encoding;
                            if next_is_delimited_text
                                && !child_encoding.is_compatible_with(next_enc)
                            {
                                return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                                "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                            ));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Formats a compiled IR term's `QName` for diagnostic messages.
///
/// Prefers `prefix:local`, then searches `term.properties.in_scope_namespaces`
/// for a non-empty prefix bound to `namespace` (skipping default `""` prefix
/// bindings so prefixed diagnostics remain unambiguous), falling back to Clark
/// notation `{uri}local` or bare `local` when no namespace is present.
///
/// # Arguments
///
/// * `term` - Compiled IR term whose `name` and in-scope namespaces are used.
///
/// # Returns
///
/// Formatted display string for `term.name` suitable for warning messages.
pub(super) fn format_term_qname(term: &dfdl_hir::ir::CompiledTerm) -> String {
    // Use the explicit QName prefix if already preserved on the term.
    if let Some(ref pfx) = term.name.prefix {
        return alloc::format!("{}:{}", pfx, term.name.local_name);
    }
    // Otherwise recover a non-empty prefix bound to the target namespace, or
    // emit `{uri}local` Clark notation if none is bound.
    if let Some(ref ns) = term.name.namespace {
        if let Some((pfx, _)) = term
            .properties
            .in_scope_namespaces
            .iter()
            .find(|(p, uri)| !p.is_empty() && uri == ns.as_str())
        {
            return alloc::format!("{}:{}", pfx, term.name.local_name);
        }
        return alloc::format!("{{{}}}{}", ns.as_str(), term.name.local_name);
    }
    // Unnamespaced element: return local name directly.
    term.name.local_name.clone()
}

/// Collects all visible (non-hidden) element terms reachable under `term_id`
/// for sequence-level duplicate-name diagnostics.
///
/// Skips terms with `is_hidden == true`, flattens `GroupRef` and `Sequence`
/// containers, and deduplicates `(local_name, namespace)` pairs within each
/// `Choice` so two branches declaring the same element name in a choice are
/// not falsely reported as duplicate sequence siblings.
///
/// # Edge Cases
///
/// - Choice deduplication is scoped per `Choice` node rather than globally
///   across the enclosing sequence, so an element appearing in both a choice
///   and a sibling outside that choice is still flagged as a sequence duplicate.
///
/// # Arguments
///
/// * `builder` - `SchemaBuilder` holding compiled IR terms.
/// * `term_id` - `NodeId` of the term to traverse.
/// * `out` - Output list of visible `CompiledTerm` references.
fn collect_seq_member_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<&'a dfdl_hir::ir::CompiledTerm>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    // Hidden terms do not appear in the DFDL infoset.
    if term.properties.is_hidden {
        return;
    }
    match &term.kind {
        TermKind::Element(_) => out.push(term),
        TermKind::GroupRef(target_id) => collect_seq_member_elems(builder, *target_id, out),
        TermKind::Sequence(s) => {
            for &m in &s.members {
                collect_seq_member_elems(builder, m, out);
            }
        }
        TermKind::Choice(c) => {
            // Collect per-choice elements and deduplicate by `(local, ns)`
            // since mutually exclusive choice branches may reuse a name.
            let mut choice_elems: Vec<&'a dfdl_hir::ir::CompiledTerm> = Vec::new();
            for &b in &c.branches {
                collect_seq_member_elems(builder, b, &mut choice_elems);
            }
            let mut seen_in_choice: Vec<(&str, Option<&str>)> = Vec::new();
            for ce in choice_elems {
                let key = (ce.name.local_name.as_str(), ce.name.namespace.as_deref());
                if !seen_in_choice.contains(&key) {
                    seen_in_choice.push(key);
                    out.push(ce);
                }
            }
        }
    }
}

/// Emits non-fatal `Schema Definition Warning` diagnostics for lowered
/// sequence members into `builder`.
///
/// Checks two conditions across the sequence's compiled `members`:
/// 1. **Duplicate element names**: Groups visible elements (flattened across
///    nested groups/choices via `collect_seq_member_elems`) by `local_name`,
///    warning either about namespace collisions across different namespaces
///    (relevant for namespace-unaware infosets such as JSON) or multiple
///    same-name members in the same namespace.
/// 2. **Adjacent bit-alignment mismatch**: For each adjacent pair of non-hidden
///    direct members, if the predecessor (or the trailing member of a fixed
///    complex element's inner sequence) is optional/variable-occurrence
///    (`min_occurs == 0 || max_occurs != Some(min_occurs)`), the successor is
///    an element, at least one uses `AlignmentUnits::Bits`, and their effective
///    bit alignments differ, emits an alignment mismatch warning.
///
/// # Edge Cases
///
/// - When `prev_raw` is a fixed-occurrence complex element whose inner body
///   is a `CompiledSequence`, its trailing member is inspected so an optional
///   or variable-length tail inside the complex type still triggers the
///   alignment mismatch warning against the following sibling element.
/// - Byte alignments are normalized to bits via `saturating_mul(8)` before
///   comparison, avoiding overflow on large alignment values.
/// - Hidden terms (`is_hidden == true`) are excluded from both adjacent-pair
///   checks.
///
/// # Arguments
///
/// * `builder` - Target `SchemaBuilder` used to look up terms and record
///   emitted warnings.
/// * `members` - Lowered `NodeId` slice of the sequence's direct children.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
pub(super) fn collect_sequence_member_warnings(builder: &mut SchemaBuilder, members: &[NodeId]) {
    let mut seq_warnings: Vec<String> = Vec::new();
    let mut visible_elems: Vec<&dfdl_hir::ir::CompiledTerm> = Vec::new();
    // Flatten visible elements across all sequence members before checking names.
    for &mid in members {
        collect_seq_member_elems(builder, mid, &mut visible_elems);
    }
    // Check 1: detect duplicate local names across visible sequence elements.
    let mut reported_names: Vec<&str> = Vec::new();
    for (idx, t) in visible_elems.iter().enumerate() {
        let local = t.name.local_name.as_str();
        // Skip local names already diagnosed earlier in the pass.
        if reported_names.contains(&local) {
            continue;
        }
        // Gather `t` plus every subsequent visible element with the same local name.
        let matches: Vec<&dfdl_hir::ir::CompiledTerm> = visible_elems
            .iter()
            .skip(idx)
            .copied()
            .filter(|cand| cand.name.local_name == local)
            .collect();
        if matches.len() > 1 {
            reported_names.push(local);
            // Collect distinct namespaces in order of first appearance.
            let mut distinct_ns: Vec<Option<&str>> = Vec::new();
            for m in &matches {
                let ns = m.name.namespace.as_deref();
                if !distinct_ns.contains(&ns) {
                    distinct_ns.push(ns);
                }
            }
            // Differentiate cross-namespace collisions (ambiguous in JSON /
            // namespace-unaware infosets) from same-namespace duplicates.
            if distinct_ns.len() > 1 {
                // Render unnamespaced members with empty Clark prefix `{}` for clarity.
                let ns_str = distinct_ns
                    .iter()
                    .map(|ns| ns.unwrap_or("{}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let qnames_str = matches
                    .iter()
                    .map(|m| {
                        if m.name.namespace.is_none() {
                            alloc::format!("{{}}{}", m.name.local_name)
                        } else {
                            format_term_qname(m)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                "Schema Definition Warning: Two or more members of the sequence have the same name '{}' in different namespaces ({}) which may fail with infoset representations that do not support namespaces: {}",
                local, ns_str, qnames_str
            ));
            } else {
                // All duplicate members share a single namespace (or none).
                let qnames_str = matches
                    .iter()
                    .map(|m| format_term_qname(m))
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                "Schema Definition Warning: Two or more members of the sequence have the same name: {}",
                qnames_str
            ));
            }
        }
    }

    // Check 2: detect bit-alignment mismatches after optional/variable-length
    // elements, normalizing bytes -> bits (`alignment * 8`).
    let align_bits = |t: &dfdl_hir::ir::CompiledTerm| -> u64 {
        match t.properties.alignment_units {
            dfdl_hir::types::AlignmentUnits::Bits => t.properties.alignment as u64,
            dfdl_hir::types::AlignmentUnits::Bytes => {
                (t.properties.alignment as u64).saturating_mul(8)
            }
        }
    };
    // An element has variable presence/count if it can be omitted (`min == 0`)
    // or repeated a variable number of times (`max != Some(min)`).
    let is_opt_or_var = |el: &dfdl_hir::ir::CompiledElement| -> bool {
        el.min_occurs == 0 || el.max_occurs != Some(el.min_occurs)
    };
    for pair in members.windows(2) {
        let Some(prev_raw) = pair.first().and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        let Some(next_raw) = pair.get(1).and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        // Ignore hidden terms since hidden groups are excluded from this check.
        if prev_raw.properties.is_hidden || next_raw.properties.is_hidden {
            continue;
        }
        // Inspect either `prev_raw` directly (if optional/variable) or the last
        // member of a fixed-count complex element's sequence, because an
        // optional trailing child leaves the bit cursor at a variable alignment.
        let prev_opt_term = match &prev_raw.kind {
            TermKind::Element(el) if is_opt_or_var(el) => Some(prev_raw),
            TermKind::Element(el) => {
                if let dfdl_hir::ir::CompiledType::Complex(cid) = el.type_ir {
                    builder.get_term(cid).and_then(|ct| {
                        if let TermKind::Sequence(ref inner_seq) = ct.kind {
                            inner_seq
                            .members
                            .last()
                            .and_then(|&lid| builder.get_term(lid))
                            .filter(|lt| {
                                matches!(&lt.kind, TermKind::Element(le) if is_opt_or_var(le))
                            })
                        } else {
                            None
                        }
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        // Only warn when `next_raw` is an element, at least one side uses bit
        // alignment units, and the effective bit alignments differ.
        if let Some(prev_el_term) = prev_opt_term {
            if matches!(next_raw.kind, TermKind::Element(_))
                && (prev_el_term.properties.alignment_units
                    == dfdl_hir::types::AlignmentUnits::Bits
                    || next_raw.properties.alignment_units == dfdl_hir::types::AlignmentUnits::Bits)
                && align_bits(prev_el_term) != align_bits(next_raw)
            {
                seq_warnings.push(alloc::format!(
                "Schema Definition Warning: {} is an optional element or a variable-occurrence array and its alignment ({}) is not the same as {}'s alignment ({})",
                format_term_qname(prev_el_term),
                prev_el_term.properties.alignment,
                format_term_qname(next_raw),
                next_raw.properties.alignment
            ));
            }
        }
    }
    // Commit all collected warnings to `builder`.
    for w in seq_warnings {
        builder.add_warning(w);
    }
}
