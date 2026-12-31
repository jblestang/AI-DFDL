//! Choice group lowering and XSD `cos-element-consistent` validation.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{CompiledChoice, TermKind};
use dfdl_hir::properties::{PropertyScope, PropertyStore};
use dfdl_hir::types::NodeId;

use crate::compiler::lower::LowerRecursionState;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdTerm, XsdType};

use super::{apply_structural_parent_props, framing, GroupLowerCtx};

/// Canonicalized type signature for an element declaration used when checking
/// W3C XML Schema 1.0 `cos-element-consistent` within a model group.
///
/// Two sibling elements sharing the same `(namespace, local_name)` in a
/// sequence or choice are valid only if their resolved `MemberTypeSig` values
/// compare equal.
///
/// # Invariants
///
/// - `Simple(a) == Simple(b)` iff both elements reduce to the same primitive
///   `DfdlSimpleType` (allowing derived `<xs:simpleType>` restrictions to match
///   their base primitive type).
/// - `Named(ns_a, local_a) == Named(ns_b, local_b)` iff both refer to the same
///   expanded complex type QName.
/// - `InlineComplex(ptr_a) == InlineComplex(ptr_b)` iff both resolve to the
///   same AST `XsdElement` allocation (e.g., two `<xs:element ref="..."/>`
///   particles targeting one global inline-complex element).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(PartialEq, Eq)]
enum MemberTypeSig {
    /// Built-in primitive or derived simple type resolved to `DfdlSimpleType`
    /// (including named `<xs:simpleType>` restrictions traced to their base).
    Simple(DfdlSimpleType),
    /// Named `<xs:complexType>` (or unresolved named type) identified by
    /// `(resolved_namespace, local_name)`.
    Named(Option<String>, String),
    /// Anonymous inline complex type or empty complex type keyed by the target
    /// `XsdElement`'s pointer address so distinct inline complex types never
    /// compare equal, while repeated references to the same global element do.
    InlineComplex(usize),
}

/// Enforces W3C XML Schema 1.0 `cos-element-consistent` recursively across
/// sequence and choice model-group members.
///
/// Resolves `<xs:element ref="..."/>` declarations to their global
/// definitions, flattens nested `<xs:sequence>`, `<xs:choice>`, and
/// non-hidden `<xs:group ref="..."/>` particles, and verifies that no two
/// element particles sharing the same `(namespace, local_name)` carry
/// incompatible type signatures. Also rejects malformed element `type`
/// QNames containing more than one colon.
///
/// # Edge Cases
///
/// - **Derived `<xs:simpleType>` chains**: Restrictions/derivations up to 32
///   hops are resolved to their primitive `DfdlSimpleType` so compatible
///   simple types (e.g. a restricted `xs:string` vs `xs:string`) agree.
/// - **Anonymous complex types**: Keyed by the target `XsdElement`'s
///   pointer address (`InlineComplex`) so two inline complex elements
///   never match, whereas two references to the same global element do.
/// - **Hidden groups**: Sequences carrying `hiddenGroupRef` and group refs
///   with `is_hidden_group` emit no infoset elements and are skipped.
/// - **Cyclic group references**: `visited_groups` uses insert-on-entry /
///   remove-on-exit DFS backtracking so cycles terminate without masking
///   sibling references to the same group.
///
/// # Arguments
///
/// * `schema` - Parsed `XsdSchema` containing global elements, named
///   simple types, and named model groups.
/// * `terms` - Slice of direct `XsdTerm` members to validate recursively.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if an element `type` attribute
/// is not a valid QName or if two particles with the same expanded name
/// resolve to different `MemberTypeSig` values.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
pub(super) fn validate_cos_element_consistent(
    schema: &XsdSchema,
    terms: &[XsdTerm],
) -> DFDLResult<()> {
    /// Resolves the namespace URI for a `QName` either from its already-bound
    /// `namespace` field or by searching `store`'s in-scope namespace
    /// declarations (preferring the innermost matching prefix or default
    /// namespace via `rfind`).
    fn resolve_type_ns<'n>(q: &'n QName, store: &'n PropertyStore) -> Option<&'n str> {
        // Fast path: QName already carries a resolved namespace URI.
        if q.namespace.is_some() {
            return q.namespace.as_deref();
        }
        // Otherwise resolve prefix (or unprefixed default namespace) from
        // innermost to outermost in-scope declarations.
        if let Some(ref p) = q.prefix {
            // Explicit prefix: match the innermost `xmlns:p="..."` binding.
            store
                .in_scope_namespaces()
                .iter()
                .rfind(|(pfx, _)| pfx == p)
                .map(|(_, u)| u.as_str())
        } else {
            // Unprefixed QName: match the innermost default `xmlns="..."` binding.
            store
                .in_scope_namespaces()
                .iter()
                .rfind(|(pfx, _)| pfx.is_empty())
                .map(|(_, u)| u.as_str())
        }
    }

    // Resolve named xs:simpleType chains to their primitive DfdlSimpleType so compatible
    // simple-type restrictions (e.g. a restricted xs:string vs xs:string) match properly
    // while keeping distinct complex types and different primitive types distinct.
    /// Walks up to 32 derivation hops through `schema.named_simple_types`
    /// to map a named `<xs:simpleType>` to its underlying `DfdlSimpleType`,
    /// returning `None` for non-simple types or cyclic/overly deep chains.
    fn resolve_named_simple_base(
        schema: &XsdSchema,
        ns: Option<&str>,
        local: &str,
    ) -> Option<DfdlSimpleType> {
        let mut cur_ns = ns.map(String::from);
        let mut cur_local = String::from(local);
        // Bounded at 32 hops to guard against cyclic simpleType restrictions.
        for _ in 0..32 {
            // Stop with `None` if the base name is a complex type or built-in
            // not listed in `named_simple_types`.
            let st_def = schema.named_simple_types.iter().find(|st| {
                st.name.local_name == cur_local && st.name.namespace.as_deref() == cur_ns.as_deref()
            })?;
            match &st_def.xsd_type {
                // Reached the primitive/built-in DFDL simple type at the root.
                XsdType::Simple(st) => return Some(*st),
                // Named base type reference: advance one derivation step.
                XsdType::Complex(next_q) => {
                    cur_ns = resolve_type_ns(next_q, &st_def.local_props).map(String::from);
                    cur_local = next_q.local_name.clone();
                }
                // Inline complex types cannot be simple types.
                _ => return None,
            }
        }
        // Exceeding 32 hops indicates a cycle or malformed chain.
        None
    }

    /// Computes the `MemberTypeSig` of `elem`, dereferencing global
    /// `<xs:element ref="..."/>` declarations when present.
    fn elem_sig(schema: &XsdSchema, elem: &XsdElement) -> MemberTypeSig {
        // Follow element_ref to its global declaration so type comparison
        // inspects the actual target type rather than the stub ref node.
        // Fall back to `elem` if the ref target is missing (reported later).
        let target = if elem.properties.meta().element_ref.is_some() {
            schema
                .top_level_elements
                .iter()
                .find(|g| {
                    g.name.local_name == elem.name.local_name
                        && g.name.namespace == elem.name.namespace
                })
                .unwrap_or(elem)
        } else {
            elem
        };
        match &target.elem_type {
            XsdType::Simple(st) => MemberTypeSig::Simple(*st),
            XsdType::Complex(qn) => {
                // Named types may refer either to a derived `<xs:simpleType>`
                // (normalized to `Simple`) or a `<xs:complexType>` (`Named`).
                let ns = resolve_type_ns(qn, &target.properties);
                if let Some(st) = resolve_named_simple_base(schema, ns, &qn.local_name) {
                    MemberTypeSig::Simple(st)
                } else {
                    MemberTypeSig::Named(ns.map(String::from), qn.local_name.clone())
                }
            }
            // Identify anonymous complex types by target pointer address:
            // two distinct inline complex elements differ, while two refs
            // to the same global element resolve to the same target address.
            XsdType::InlineSequence(_) | XsdType::InlineChoice(_) | XsdType::EmptyComplex => {
                MemberTypeSig::InlineComplex(target as *const XsdElement as usize)
            }
        }
    }

    /// Recursively flattens `terms` into `seen` and rejects conflicting
    /// element type signatures, using `visited_groups` to avoid infinite
    /// recursion on cyclic `<xs:group>` references.
    fn walk<'a>(
        schema: &'a XsdSchema,
        terms: &'a [XsdTerm],
        seen: &mut alloc::collections::BTreeMap<(Option<&'a str>, &'a str), MemberTypeSig>,
        visited_groups: &mut BTreeSet<(Option<String>, String)>,
    ) -> DFDLResult<()> {
        // Check against every element signature seen so far in this group.
        for term in terms {
            match term {
                XsdTerm::Element(elem) => {
                    // Reject invalid QName syntax (multiple colons) early
                    // before comparing element signatures.
                    if let Some(raw_tn) = elem.type_name.as_deref() {
                        if raw_tn.matches(':').count() > 1 {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                &alloc::format!(
                                    "Schema Definition Error: Error loading schema: '{}' is not a valid value for 'QName'",
                                    raw_tn
                                ),
                            ));
                        }
                    }
                    let key = (
                        elem.name.namespace.as_ref().map(|ns| ns.as_str()),
                        elem.name.local_name.as_str(),
                    );
                    let sig = elem_sig(schema, elem);
                    // Compare against the first seen particle with the same
                    // expanded `(namespace, local_name)` key; identical
                    // signatures are allowed by `cos-element-consistent`.
                    if let Some(prev_sig) = seen.get(&key) {
                        if prev_sig != &sig {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                                &alloc::format!(
                                    "Schema Definition Error: Multiple elements with name '{}', with different types, appear in the model group",
                                    elem.name.local_name
                                ),
                            ));
                        }
                    } else {
                        // First occurrence of `(namespace, local_name)`: record its signature.
                        seen.insert(key, sig);
                    }
                }
                XsdTerm::Sequence(seq) => {
                    // Hidden sequences carry `hiddenGroupRef` and do not
                    // contribute elements to the infoset, so exclude them.
                    if seq.properties.get_property("hiddenGroupRef").is_none() {
                        walk(schema, &seq.members, seen, visited_groups)?;
                    }
                }
                XsdTerm::Choice(ch) => {
                    // Flatten choice branches into the same model-group scope.
                    walk(schema, &ch.options, seen, visited_groups)?;
                }
                XsdTerm::GroupRef(qname, props) => {
                    // Hidden group references produce no infoset elements
                    // and therefore cannot violate `cos-element-consistent`.
                    if props.get_property("is_hidden_group").is_some() {
                        continue;
                    }
                    // Missing group definitions are ignored here and reported
                    // with full schema context during term lowering.
                    if let Some((_, g_seq)) = schema.named_groups.iter().find(|(n, _)| {
                        n.local_name == qname.local_name && n.namespace == qname.namespace
                    }) {
                        let gkey = (
                            qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                            qname.local_name.clone(),
                        );
                        // Insert before descending and remove on unwind so
                        // sibling refs to the same group are still checked
                        // while recursive cycles are skipped cleanly.
                        if visited_groups.insert(gkey.clone()) {
                            walk(schema, &g_seq.members, seen, visited_groups)?;
                            visited_groups.remove(&gkey);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    let mut seen = alloc::collections::BTreeMap::new();
    let mut visited_groups = BTreeSet::new();
    walk(schema, terms, &mut seen, &mut visited_groups)
}

/// Validates XSD `cos-element-consistent` on all `<xs:choice>` model groups
/// across the schema (matching Xerces whole-schema UPA validation before
/// root lowering).
///
/// Traverses all top-level elements, named complex types, and named model
/// groups so even choices outside the active root element are checked.
///
/// # Edge Cases
///
/// - `XsdTerm::GroupRef` does not recurse inside `scan_terms` because every
///   entry in `schema.named_groups` is already scanned once by the top-level
///   loop, preventing redundant traversals and group-cycle recursion.
/// - Each encountered `<xs:choice>` is validated via
///   `validate_cos_element_consistent` on its `options` before descending
///   into nested choices.
///
/// # Arguments
///
/// * `schema` - Parsed `XsdSchema` whose global declarations and definitions
///   are scanned for `<xs:choice>` particles.
///
/// # Errors
///
/// Propagates any `DFDLErrorKind::SchemaDefinition` raised by
/// `validate_cos_element_consistent`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
pub(in crate::compiler::lower) fn validate_all_choices_cos_consistent(
    schema: &XsdSchema,
) -> DFDLResult<()> {
    /// Recursively scans `terms` for nested `<xs:choice>` particles and
    /// validates each encountered choice.
    fn scan_terms(schema: &XsdSchema, terms: &[XsdTerm]) -> DFDLResult<()> {
        // Validate each choice's direct options before recursing into nested terms.
        for t in terms {
            match t {
                XsdTerm::Element(el) => scan_type(schema, &el.elem_type)?,
                XsdTerm::Sequence(s) => scan_terms(schema, &s.members)?,
                XsdTerm::Choice(c) => {
                    validate_cos_element_consistent(schema, &c.options)?;
                    scan_terms(schema, &c.options)?;
                }
                // Named groups are scanned directly in the outer loop below.
                XsdTerm::GroupRef(_, _) => {}
            }
        }
        Ok(())
    }
    /// Scans inline sequence/choice types attached to elements or named
    /// complex types.
    fn scan_type(schema: &XsdSchema, ty: &XsdType) -> DFDLResult<()> {
        match ty {
            // Sequences are validated when lowered; here we only look for
            // nested `<xs:choice>` particles inside them.
            XsdType::InlineSequence(s) => scan_terms(schema, &s.members),
            XsdType::InlineChoice(c) => {
                validate_cos_element_consistent(schema, &c.options)?;
                scan_terms(schema, &c.options)
            }
            _ => Ok(()),
        }
    }
    // Cover all three schema-level roots: elements, complex types, groups.
    for el in &schema.top_level_elements {
        scan_type(schema, &el.elem_type)?;
    }
    for (_, ct) in &schema.named_complex_types {
        scan_type(schema, ct)?;
    }
    for (_, grp) in &schema.named_groups {
        scan_terms(schema, &grp.members)?;
    }
    Ok(())
}

/// Lowers an `<xs:choice>` AST node into a `CompiledChoice` IR term and
/// registers it in `builder`.
///
/// Resolves choice format properties, checks `choiceLengthKind="explicit"`
/// requirements and disallowed occurrence attributes on `<xs:choice>`,
/// validates `cos-element-consistent` and branch validity, parses and
/// validates `dfdl:choiceDispatchKey` expressions (rejecting combination with
/// `dfdl:initiatedContent="yes"`), enforces presence, uniqueness, and
/// non-overlap of `dfdl:choiceBranchKey` values and
/// `dfdlx:choiceBranchKeyRanges` integer intervals across all branches, and
/// lowers each branch under lexical parent scoping.
///
/// # Dispatch Validation Rules
///
/// - `dfdl:choiceDispatchKey` must be a DFDL expression `{...}` whose inner
///   XPath parses successfully, and is mutually exclusive with
///   `dfdl:initiatedContent="yes"`.
/// - Even if `choiceDispatchKey` is absent, any `dfdl:choiceBranchKey` and
///   `dfdlx:choiceBranchKeyRanges` declared on branches are validated for
///   non-emptiness, entity decoding, uniqueness, well-formed `i64` range
///   pairs (`min <= max`), and pairwise non-overlap.
/// - When `choiceDispatchKey` is present, every branch must define at least
///   one key or range (resolving branch-level `dfdl:ref` formats first).
///
/// # Arguments
///
/// * `builder` - Target `SchemaBuilder` accumulating compiled IR nodes and
///   warnings.
/// * `schema` - Parsed `XsdSchema` supplying formats, elements, and groups.
/// * `choice` - The `<xs:choice>` AST node to lower.
/// * `parent_props` - Lexical parent `PropertyStore`.
/// * `depth` - Current 0-based lowering recursion depth; rejected when
///   `depth >= 128`.
/// * `rec_state` - Mutable recursion state tracking active group references.
///
/// # Returns
///
/// The `NodeId` of the newly registered `TermKind::Choice` term.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if nesting depth exceeds 127,
/// `choiceLength` is missing for `explicit` length kind, forbidden XSD
/// attributes appear on `<xs:choice>`, `choiceDispatchKey` is non-expression
/// or invalid XPath, `initiatedContent="yes"` is combined with dispatch keys,
/// branch keys/ranges are missing, empty, duplicated, malformed, inverted
/// (`min > max`), or overlapping, or any branch fails to lower.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(in crate::compiler::lower) fn lower_choice_to_ir_with_state(
    compiler: &SchemaCompiler<'_>,
    builder: &mut SchemaBuilder,
    schema: &XsdSchema,
    choice: &XsdChoice,
    parent_props: &PropertyStore,
    depth: usize,
    rec_state: &mut LowerRecursionState,
) -> DFDLResult<NodeId> {
    // Hard recursion cap preventing stack overflow on pathological nesting.
    if depth >= 128 {
        return Err(DFDLError::sde_static(dfdl_core::SdeKind::CircularReference,
            "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
        ));
    }

    // Resolve format properties in DFDL precedence order while restricting
    // parent inheritance to structural flags and namespaces.
    let mut effective_props = choice.properties.clone();
    // Validate DFDL `%...;` character entity syntax before resolving refs.
    choice.properties.validate_property_entities()?;
    crate::compiler::annotations::resolve_ref_formats(
        &mut effective_props,
        &schema.defined_formats,
    )?;
    let mut resolved_global_format = schema.global_format.clone();
    crate::compiler::annotations::resolve_ref_formats(
        &mut resolved_global_format,
        &schema.defined_formats,
    )?;
    // Isolate included/imported schema documents from root global defaults;
    // default to root-scoped if document metadata is absent.
    let choice_doc_key = choice.properties.doc_key_or_inherited(Some(parent_props));
    let is_root_doc = match (choice_doc_key, schema.root_doc_key.as_deref()) {
        (Some(k), Some(rk)) => k == rk,
        _ => true,
    };
    if let Some(fmt) = schema.doc_format_for(&choice.properties, parent_props) {
        if fmt.get_property("ref").is_some() {
            let mut resolved_doc_fmt = fmt.clone();
            crate::compiler::annotations::resolve_ref_formats(
                &mut resolved_doc_fmt,
                &schema.defined_formats,
            )?;
            effective_props.try_extend(&resolved_doc_fmt)?;
        } else {
            effective_props.try_extend(fmt)?;
        }
    }
    if is_root_doc {
        effective_props.try_extend(&resolved_global_format)?;
    }
    apply_structural_parent_props(&mut effective_props, parent_props)?;
    // Validate choice-level assert/discriminator test syntax early.
    crate::compiler::annotations::validate_term_assertions(&effective_props)?;
    // Materialize typed IR properties with only structural parent flags and
    // configured compiler resource limits.
    let structural_parent =
        crate::compiler::lower::helpers::structural_parent_context(parent_props)?;
    let resolved_props = effective_props.to_resolved_properties_with_limits(
        Some(&structural_parent),
        &compiler.resource_limits(),
    )?;
    // Enforce GFD.240 §10 required choice properties under `StrictDfdl10`.
    crate::compiler::lower::element::validation::required_props::validate_strict_required_choice_properties(
        compiler.missing_property_policy,
        &resolved_props)?;
    // Drain appinfo warnings declared on `<xs:choice>` into the builder.
    let mut choice_warnings: Vec<String> = Vec::new();
    compiler.collect_appinfo_warnings(
        &choice.properties,
        &PropertyScope::root(&effective_props),
        &mut choice_warnings,
    )?;
    for w in choice_warnings {
        builder.add_warning(w);
    }
    // Reject `dfdl:floating="yes"` on direct element branches of a choice (GFD.240 §14.4).
    for branch in &choice.options {
        if let XsdTerm::Element(elem) = branch {
            let floating_val = framing::resolve_member_inheritable_prop(
                elem,
                super::MemberResolveScope {
                    schema,
                    parent_props,
                    resolved_global_format: &resolved_global_format,
                },
                "floating",
                "no",
            )?;
            if floating_val == "yes" {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: dfdl:floating='yes' is not permitted in a choice group",
                ));
            }
        }
    }
    // `choiceLengthKind="explicit"` requires an explicit `choiceLength`.
    if resolved_props.choice_length_kind == dfdl_hir::types::LengthKind::Explicit
        && resolved_props.choice_length.is_none()
    {
        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: Property choiceLength is not defined when choiceLengthKind='explicit'",
        ));
    }
    // Reject XSD occurrence attributes (`minOccurs`/`maxOccurs`) recorded
    // by the parser as invalid on `<xs:choice>`.
    if let Some(bad_attr) = choice.properties.meta().choice_bad_occurs.as_deref() {
        let msg = alloc::format!(
            "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'xs:choice'",
            bad_attr
        );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &msg,
        ));
    }
    // Enforce XSD `cos-element-consistent` and DFDL branch restrictions
    // (e.g. non-optional/non-array direct branch elements) before lowering.
    validate_cos_element_consistent(schema, &choice.options)?;
    crate::compiler::groups::validate_choice_branches(&choice.options)?;
    let mut branches = Vec::new();

    // Validate `dfdl:choiceDispatchKey` syntax (`{...}` DFDL expression)
    // and parse its inner XPath expression at compile time.
    let raw_cdk = choice
        .properties
        .get_property_or_inherited(PropertyKey::ChoiceDispatchKey, Some(&effective_props))
        .map(str::trim)
        .unwrap_or("");
    let has_dispatch_key = !raw_cdk.is_empty();
    if has_dispatch_key {
        // `choiceDispatchKey` must be a runtime expression `{...}`, never a literal.
        let Some(inner) = dfdl_core::expr::PropertySyntax::parse(raw_cdk).as_expression() else {
            return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax,
                &alloc::format!(
                    "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{{...}}', got '{}'",
                    raw_cdk
                ),
            ));
        };
        // Verify the inner XPath expression parses cleanly at compile time.
        dfdl_core::expr::parse_expr(inner).map_err(|e| {
            DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax,
                &alloc::format!(
                    "Schema Definition Error: Invalid expression '{}' in dfdl:choiceDispatchKey: {}",
                    raw_cdk, e
                ),
            )
        })?;
    }

    // Direct dispatch (`choiceDispatchKey`) and initiated choice resolution
    // (`initiatedContent="yes"`) are mutually exclusive in DFDL §15.1.2.
    if has_dispatch_key && resolved_props.initiated_content {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::General,
            "Schema Definition Error: choiceDispatchKey is defined with initiatedContent='yes'",
        ));
    }

    // Validate branch dispatch keys and integer ranges across all options.
    // Keys and ranges are checked even when `has_dispatch_key` is false so
    // duplicate or malformed keys on unused branches are still caught.
    let mut branch_keys: Vec<(String, String)> = Vec::new();
    let mut branch_ranges: Vec<(i64, i64)> = Vec::new();
    for option in &choice.options {
        // Extract branch properties and human-readable labels for diagnostics.
        let (option_props, branch_label, missing_kind) = match option {
            XsdTerm::Element(e) => {
                let kind = if e.properties.meta().element_ref.is_some() {
                    "global element"
                } else {
                    "element"
                };
                (&e.properties, e.name.local_name.clone(), kind)
            }
            XsdTerm::Sequence(s) => (&s.properties, String::from("sequence"), "sequence"),
            XsdTerm::Choice(c) => (&c.properties, String::from("choice"), "choice"),
            XsdTerm::GroupRef(q, props) => (
                props,
                q.local_name.clone(),
                "global group definition (choice/sequence)",
            ),
        };
        // Resolve named format references on the branch option before reading
        // `choiceBranchKey` / `choiceBranchKeyRanges`.
        let resolved_opt_owned = if option_props.get_property("ref").is_some() {
            let mut cp = option_props.clone();
            crate::compiler::annotations::resolve_ref_formats(&mut cp, &schema.defined_formats)?;
            Some(cp)
        } else {
            None
        };
        let eff_option_props = resolved_opt_owned.as_ref().unwrap_or(option_props);
        let key_opt = eff_option_props.get_property(PropertyKey::ChoiceBranchKey);
        // Support both standard `dfdlx:choiceBranchKeyRanges` and its
        // legacy `choiceBranchRanges` property alias.
        let range_opt = eff_option_props
            .get_property_or_alternative(PropertyKey::ChoiceBranchKeyRanges, "choiceBranchRanges");

        // When `choiceDispatchKey` is active, every branch must declare at
        // least one `choiceBranchKey` or `choiceBranchKeyRanges`.
        if has_dispatch_key && key_opt.is_none() && range_opt.is_none() {
            let msg = alloc::format!(
                "Schema Definition Error: Every branch of a choice must have choiceBranchKey or choiceBranchKeyRanges defined when choiceDispatchKey is defined (missing on {} '{}')",
                missing_kind, branch_label
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
        if let Some(key_str) = key_opt {
            // Reject empty or whitespace-only `choiceBranchKey` values.
            if key_str.split_whitespace().next().is_none() {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                    &alloc::format!(
                        "Schema Definition Error: choiceBranchKey cannot be empty on {} '{}'",
                        missing_kind,
                        branch_label
                    ),
                ));
            }
            // Whitespace-separated list of tokens; decode DFDL entities
            // (e.g. `%SP;`) before checking uniqueness and range conflicts.
            for raw_k in key_str.split_whitespace() {
                let k = dfdl_core::properties::decode_dfdl_character_entities(raw_k);
                // Guard against entity sequences that decode to empty text.
                if k.is_empty() {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                        &alloc::format!(
                            "Schema Definition Error: choiceBranchKey cannot decode to empty string on {} '{}'",
                            missing_kind, branch_label
                        ),
                    ));
                }
                // Each decoded dispatch key must map uniquely to one branch.
                if let Some((_, existing_branch)) =
                    branch_keys.iter().find(|(existing_k, _)| existing_k == &k)
                {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                        &alloc::format!(
                            "Schema Definition Error: choiceBranchKey value '{}' is not unique among branches '{}' and '{}'",
                            k, existing_branch, branch_label
                        ),
                    ));
                }
                // If this key parses as `i64`, verify it does not fall into
                // any previously registered `[r_min, r_max]` range.
                if let Ok(key_num) = k.parse::<i64>() {
                    for &(r_min, r_max) in &branch_ranges {
                        if key_num >= r_min && key_num <= r_max {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:choiceBranchKey '{}' conflicts with dfdlx:choiceBranchKeyRanges",
                                    k
                                ),
                            ));
                        }
                    }
                }
                branch_keys.push((k, branch_label.clone()));
            }
        }
        if let Some(range_str) = range_opt {
            // `choiceBranchKeyRanges` encodes inclusive `[r_min, r_max]`
            // pairs as whitespace-separated `i64` tokens.
            let tokens: Vec<&str> = range_str.split_whitespace().collect();
            if !tokens.len().is_multiple_of(2) {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                    "Schema Definition Error: Integer range for dfdlx:choiceBranchKeyRanges must contain an even number of values",
                ));
            }
            for chunk in tokens.chunks(2) {
                let (Some(c0), Some(c1)) = (chunk.first(), chunk.get(1)) else {
                    continue;
                };
                // Parse inclusive lower and upper bounds as signed 64-bit ints.
                let r_min = c0.parse::<i64>().map_err(|_| {
                    DFDLError::sde_static(dfdl_core::SdeKind::General,
                        "Schema Definition Error: Failed to parse integer in dfdlx:choiceBranchKeyRanges",
                    )
                })?;
                let r_max = c1.parse::<i64>().map_err(|_| {
                    DFDLError::sde_static(dfdl_core::SdeKind::General,
                        "Schema Definition Error: Failed to parse integer in dfdlx:choiceBranchKeyRanges",
                    )
                })?;
                // Reject inverted `[r_min, r_max]` intervals.
                if r_min > r_max {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                        &alloc::format!(
                            "Schema Definition Error: Integer range min value ({}) is greater than max value ({}) in dfdlx:choiceBranchKeyRanges",
                            r_min, r_max
                        ),
                    ));
                }
                // Check backward against already-registered discrete keys.
                for (k, _) in &branch_keys {
                    if let Ok(k_num) = k.parse::<i64>() {
                        if k_num >= r_min && k_num <= r_max {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:choiceBranchKey '{}' conflicts with dfdlx:choiceBranchKeyRanges",
                                    k
                                ),
                            ));
                        }
                    }
                }
                // Check interval overlap with all previously registered ranges
                // (partial overlap or containment in either direction).
                for &(ex_min, ex_max) in &branch_ranges {
                    if (r_min >= ex_min && r_min <= ex_max)
                        || (r_max >= ex_min && r_max <= ex_max)
                        || (ex_min >= r_min && ex_min <= r_max)
                    {
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                            "Schema Definition Error: dfdlx:choiceBranchKeyRanges conflicts with another range",
                        ));
                    }
                }
                branch_ranges.push((r_min, r_max));
            }
        }
    }

    // Lower each branch option under lexical parent scoping (choices do
    // not introduce a sequence separator, so pass `None`).
    let child_parent_props = crate::compiler::lower::helpers::lexical_child_parent_props(
        parent_props,
        &choice.properties,
        None,
    )?;

    for option in &choice.options {
        let child_id = super::lower_term_to_ir_with_state(
            compiler,
            &mut GroupLowerCtx {
                builder,
                schema,
                parent_props: &child_parent_props,
                rec_state,
            },
            option,
            depth.saturating_add(1),
        )?;
        branches.push(child_id);
    }

    // Register the compiled choice IR node with its resolved properties.
    let choice_term = TermKind::Choice(CompiledChoice { branches });
    builder.add_term_with_props(QName::local("choice"), choice_term, resolved_props)
}
