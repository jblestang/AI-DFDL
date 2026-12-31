//! Lowering of resolved element `XsdType` definitions into `CompiledType` IR.
//!
//! This submodule sits inside `compiler::lower::element` and translates the
//! resolved type AST (`XsdType`) of an `<xs:element>`—along with any XSD
//! `default` or `fixed` value constraint—into a `CompiledType` variant and an
//! optional typed `DfdlValue`.
//!
//! # Architecture & Type Dispatch
//!
//! ```text
//! XsdType
//!   ├── Simple(st)           ─▶ parse optional default/fixed ─▶ CompiledType::Simple(st)
//!   ├── InlineSequence(seq)  ─▶ validate DFDL-14-007R/hidden ─▶ lower_sequence_to_ir ─▶ Complex(seq_id)
//!   ├── InlineChoice(choice) ─▶ reject default/fixed         ─▶ lower_choice_to_ir   ─▶ Complex(choice_id)
//!   ├── EmptyComplex         ─▶ SchemaDefinition error
//!   └── Complex(qname)       ─▶ resolve QName namespace in effective_props_ref scope
//!         ├── find_named_simple_type  ─▶ walk restriction chain (<= 32) + union_member_base ─▶ Simple(st)
//!         ├── find_named_complex_type ─▶ active_complex_types cycle guard ─▶ lower model group ─▶ Complex(id)
//!         └── not found               ─▶ SchemaDefinition error
//! ```
//!
//! # Key Invariants
//!
//! - **Value constraints belong to simple types only**: XSD `default` and
//!   `fixed` attributes are rejected with a `SchemaDefinition` error on all
//!   complex element branches (`InlineSequence`, `InlineChoice`, and named
//!   `complexType` references).
//! - **Bounded simpleType restriction chains**: Named simpleType derivation
//!   walks (`curr_type`) and `union_member_base` lookups are capped at `32`
//!   steps to fail deterministically on circular restrictions.
//! - **Balanced complexType recursion stack**: Every `(namespace, local_name)`
//!   key pushed onto `LowerRecursionState::active_complex_types` is popped
//!   before returning the lowering result (`ct_res?`), permitting sibling
//!   reuse while catching direct or mutual recursion cycles.
//! - **Empty sequence & hidden-group rules**: Inline sequences serving as a
//!   complex type's model group cannot reference a `hiddenGroupRef` and cannot
//!   be empty unless `DFDL-14-007R` framing conditions hold.
//! - **Namespace provenance on `xs:element/@ref`**: Named type `QName`s are
//!   resolved in `effective_props_ref.in_scope_namespaces()`, which belongs
//!   to the global element declaration when lowering a reference so prefixes
//!   declared on the target schema file remain valid.
//! - **Union member refinement**: Simple types carrying
//!   `union_member_base` metadata re-walk up to `32` base hops so typed
//!   coercion and IR emission reflect the concrete member primitive.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (DFDL simple types and restrictions)
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Complex types and element declarations)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default and fixed values on elements)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and DFDL-14-007R empty sequence rule)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups via `hiddenGroupRef`)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Complex type model groups and type resolution)

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::CompiledType;
use dfdl_hir::properties::PropertyStore;

use crate::compiler::lower::helpers::parse_element_default_value;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdSequence, XsdType};

impl SchemaCompiler<'_> {
    /// Validates structural constraints on an `XsdSequence` serving as the direct model group of
    /// a complex-typed `<xs:element>`.
    ///
    /// Enforces two DFDL schema definition rules on reachable complex elements:
    /// 1. A complex type's model group cannot be a sequence carrying `dfdl:hiddenGroupRef`
    ///    (hidden groups may only appear as nested sequence members, and a `hiddenGroupRef`
    ///    sequence itself may not contain children).
    /// 2. Under DFDL-14-007R, a complex type's sequence cannot have zero members unless framing or
    ///    nil semantics establish its boundaries or content: explicit/specified `lengthKind`,
    ///    `representation="binary"`, `nillable="true"`, or a non-empty `initiator`/`terminator` on
    ///    either the effective element or the sequence.
    ///
    /// # Arguments
    /// * `seq` - The `XsdSequence` AST node acting as the complex type's model group.
    /// * `elem` - The enclosing `XsdElement` declaration (checked for a direct `lengthKind` property).
    /// * `is_nillable` - Effective nillability (`true` if either `effective_elem_props` or `elem.is_nillable` enables it).
    /// * `effective_elem_props` - Merged `PropertyStore` for the element (local + referenced global/base properties).
    ///
    /// # Returns
    /// `Ok(())` when the inline sequence satisfies all DFDL complex-type model-group rules.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` when `hiddenGroupRef` is present on the model
    /// group sequence (with a child-specific message if `seq.members.len() > 1` or not set via
    /// attribute) or when an empty sequence violates DFDL-14-007R.
    ///
    /// # Notes
    /// - `depth` is incremented with `saturating_add(1)` whenever descending into an inline or
    ///   named model group so caller depth guards (`>= 128`) cannot wrap on overflow.
    /// - When a named simpleType carries `union_member_base` metadata, default/fixed value
    ///   parsing uses the resolved union member's primitive type rather than the outer fallback.
    /// - `effective_props_ref` is used instead of `effective_elem_props` for type `QName`
    ///   namespace resolution so an `xs:element/@ref` resolves its target's `type="..."` prefix
    ///   in the global element's XML scope.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and empty-sequence constraints)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden group references)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements)
    fn validate_complex_inline_sequence(
        seq: &XsdSequence,
        elem: &XsdElement,
        is_nillable: bool,
        effective_elem_props: &PropertyStore,
    ) -> DFDLResult<()> {
        // Hidden group references are never valid as the top-level model group of a complexType.
        if seq.properties.get_property("hiddenGroupRef").is_some() {
            // Report the stricter child/attribute error first when the AST also carries illegal
            // members (> 1 synthetic/child entry) or used an unexpected non-attribute annotation form.
            if seq.members.len() > 1 || !seq.properties.meta().hidden_group_ref_attr {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::IncompatiblePropertyForType,
                    "Schema Definition Error: A sequence with hiddenGroupRef cannot have children",
                ));
            }
            // Otherwise, the sequence itself is syntactically a valid hiddenGroupRef, which is
            // still illegal directly as a complexType's sole model group.
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::IncompatiblePropertyForType,
                "Schema Definition Error: A complex type cannot have a sequence with a hiddenGroupRef as its model group",
            ));
        }
        // DFDL-14-007R: An empty sequence as a complex type's model group requires an explicit or
        // element-specified lengthKind, binary representation, nillability, or non-empty delimiters.
        if seq.members.is_empty() {
            // Check both effective `lengthKind="explicit"` and any raw `lengthKind` written directly
            // on the element declaration before full format resolution.
            let has_explicit_lk = effective_elem_props.get_property("lengthKind")
                == Some("explicit")
                || elem.properties.get_property("lengthKind").is_some();
            // Binary representation allows zero-child complex types (for example, fixed binary blobs
            // or alignment-only placeholders).
            let is_binary = effective_elem_props.get_property("representation") == Some("binary");
            // Any non-empty initiator or terminator on the element or the sequence gives the empty
            // complex element recognizable syntax on the wire.
            let has_delimiter = effective_elem_props
                .get_property("initiator")
                .is_some_and(|v| !v.is_empty())
                || effective_elem_props
                    .get_property("terminator")
                    .is_some_and(|v| !v.is_empty())
                || seq
                    .properties
                    .get_property("initiator")
                    .is_some_and(|v| !v.is_empty())
                || seq
                    .properties
                    .get_property("terminator")
                    .is_some_and(|v| !v.is_empty());
            // Reject empty sequences that lack any length, binary, nil, or delimiter framing.
            if !has_explicit_lk && !is_binary && !is_nillable && !has_delimiter {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: A complex type's model group cannot be an empty sequence unless lengthKind is explicit or specified, or representation is binary (DFDL-14-007R).",
                ));
            }
        }
        Ok(())
    }

    /// Lowers an element's resolved `XsdType` and optional value constraint into a `CompiledType`
    /// and optional typed `DfdlValue`.
    ///
    /// Handles all five `XsdType` variants:
    /// - Built-in `Simple(DfdlSimpleType)` types, parsing `ref_default` as a literal XSD
    ///   `default`/`fixed` lexical string.
    /// - Inline `InlineSequence` and `InlineChoice` model groups, validating complex-type rules and
    ///   recursively lowering the group at `depth.saturating_add(1)`.
    /// - `EmptyComplex`, which is unconditionally a Schema Definition Error.
    /// - Named `Complex(QName)` references, resolving the prefix against
    ///   `effective_props_ref.in_scope_namespaces()` and searching `schema` first for named simple
    ///   types (including restriction chains up to `32` levels and `union_member_base` resolution)
    ///   and then for named complex types (guarded against cycles via
    ///   `rec_state.active_complex_types`).
    ///
    /// # Arguments
    /// * `builder` - Mutable `SchemaBuilder` accumulating lowered IR terms (`Sequence`, `Choice`,
    ///   nested `Element` nodes) and compiler warnings.
    /// * `schema` - Parsed `XsdSchema` containing top-level named simpleType and complexType definitions.
    /// * `elem` - The `XsdElement` currently being lowered (used for diagnostics, `is_nillable`,
    ///   and direct `lengthKind` checks).
    /// * `args` - `ElementTypeLowerArgs` bundle containing `ref_type`, `ref_default`,
    ///   `effective_props_ref`, `effective_elem_props`, `child_parent_props`, and current `depth`.
    /// * `rec_state` - Mutable `LowerRecursionState` tracking active complex types across recursion.
    ///
    /// # Returns
    /// `Ok((CompiledType, Option<DfdlValue>))` where the `Option<DfdlValue>` is `Some` only for
    /// simple-typed elements with a `default` or `fixed` constraint, and `None` for all complex
    /// elements or simple elements without a constraint.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` on:
    /// - Invalid `default`/`fixed` lexical values for a simple type, or any `default`/`fixed`
    ///   attribute on a complex element.
    /// - Empty complex types or inline sequences violating `validate_complex_inline_sequence`.
    /// - Circular (`>= 32` hops), unknown, or non-simple base types in a simpleType restriction chain.
    /// - Circular named `complexType` references detected via `rec_state.active_complex_types`.
    /// - Unresolved named type `QName`s matching neither a named simpleType nor a named complexType.
    ///
    /// # Notes
    /// - `depth` is incremented with `saturating_add(1)` whenever descending into an inline or
    ///   named model group so caller depth guards (`>= 128`) cannot wrap on overflow.
    /// - When a named simpleType carries `union_member_base` metadata, default/fixed value
    ///   parsing uses the resolved union member's primitive type rather than the outer fallback.
    /// - `effective_props_ref` is used instead of `effective_elem_props` for type `QName`
    ///   namespace resolution so an `xs:element/@ref` resolves its target's `type="..."` prefix
    ///   in the global element's XML scope.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Built-in and user-defined simple types)
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Complex types and model groups)
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (QName namespace resolution)
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Element `default` and `fixed` constraints)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence lowering)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice lowering)
    pub(super) fn lower_element_type_to_ir(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        elem: &XsdElement,
        args: super::ElementTypeLowerArgs<'_>,
        rec_state: &mut super::super::LowerRecursionState,
    ) -> DFDLResult<(CompiledType, Option<DfdlValue>)> {
        // Unpack the borrowed element-lowering context bundle.
        let super::ElementTypeLowerArgs {
            ref_type,
            ref_default,
            effective_props_ref,
            effective_elem_props,
            child_parent_props,
            depth,
        } = args;
        // Effective nillability combines resolved property inheritance with the element's AST flag.
        let is_nillable =
            effective_elem_props.get_property("nillable") == Some("true") || elem.is_nillable;
        let result = match ref_type {
            // Built-in simpleType: coerce any XSD `default`/`fixed` lexical string into `DfdlValue`.
            XsdType::Simple(st) => {
                // Element `default`/`fixed` values are strictly literal XSD strings (never `{...}`
                // expressions) and must parse cleanly against `*st`.
                let default_val = if let Some(ref s) = ref_default {
                    match parse_element_default_value(s, *st) {
                        // Valid lexical representation for `*st`.
                        Some(v) => Some(v),
                        None => {
                            // Surface the invalid lexical value and element local name as an SDE.
                            let msg = alloc::format!(
                                "Schema Definition Error: Invalid value constraint value '{}' for element '{}'",
                                s, elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                } else {
                    // No `default` or `fixed` attribute was supplied on this element or its ref target.
                    None
                };
                (CompiledType::Simple(*st), default_val)
            }
            // Anonymous inline `<xs:complexType><xs:sequence>...`: disallow value constraints,
            // validate sequence-specific complex rules, and lower child terms at depth + 1.
            XsdType::InlineSequence(seq) => {
                // DFDL does not permit `default` or `fixed` value constraints on complex elements.
                if ref_default.is_some() {
                    let msg = alloc::format!(
                        "Schema Definition Error: 'default' or 'fixed' attribute is not allowed on complex element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidAnnotationPlacement,
                        &msg,
                    ));
                }
                // Check hiddenGroupRef and DFDL-14-007R empty-sequence rules before lowering children.
                Self::validate_complex_inline_sequence(
                    seq,
                    elem,
                    is_nillable,
                    effective_elem_props,
                )?;
                // Lower the sequence using `child_parent_props` (lexical context without leaked
                // element formatting properties) at the next nesting level.
                let seq_id = crate::compiler::lower::groups::lower_sequence_to_ir_with_state(
                    self,
                    builder,
                    schema,
                    seq,
                    child_parent_props,
                    depth.saturating_add(1),
                    rec_state,
                )?;
                (CompiledType::Complex(seq_id), None)
            }
            // Anonymous inline `<xs:complexType><xs:choice>...`: disallow value constraints and
            // lower choice alternatives at depth + 1.
            XsdType::InlineChoice(choice) => {
                // Reject `default`/`fixed` attributes on inline-choice complex elements.
                if ref_default.is_some() {
                    let msg = alloc::format!(
                        "Schema Definition Error: 'default' or 'fixed' attribute is not allowed on complex element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidAnnotationPlacement,
                        &msg,
                    ));
                }
                // Lower all choice branches under `child_parent_props` at `depth + 1`.
                let choice_id = crate::compiler::lower::groups::lower_choice_to_ir_with_state(
                    self,
                    builder,
                    schema,
                    choice,
                    child_parent_props,
                    depth.saturating_add(1),
                    rec_state,
                )?;
                (CompiledType::Complex(choice_id), None)
            }
            // Empty `<xs:complexType/>` without a model group is illegal in DFDL.
            XsdType::EmptyComplex => {
                // Every reachable complexType must own a single sequence, choice, or group ref.
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: A complex type must have exactly one model-group element child which is a sequence, choice, or group reference.",
                ));
            }
            // Named type reference (`type="pfx:MyType"`): resolve namespace first, then check
            // named simpleTypes before named complexTypes.
            XsdType::Complex(qname) => {
                // Fall back to the element's in-scope namespace bindings when the QName carries
                // only a prefix (or default namespace) without a pre-resolved URI.
                let resolved_ns = qname.namespace.as_deref().or_else(|| {
                    dfdl_core::types::resolve_prefix_namespace(
                        qname.prefix.as_deref(),
                        None,
                        effective_props_ref.in_scope_namespaces(),
                    )
                });
                // Materialize a QName carrying the resolved namespace URI for schema lookup.
                let qname_with_ns = match resolved_ns {
                    Some(ns) => {
                        QName::with_namespace(ns, &qname.local_name, qname.prefix.as_deref())
                    }
                    None => qname.clone(),
                };
                // Search named `<xs:simpleType>` declarations first; if absent, fall back to
                // named `<xs:complexType>` declarations below.
                let found_st = schema.find_named_simple_type(
                    qname_with_ns.namespace.as_deref(),
                    &qname_with_ns.local_name,
                );
                if let Some(named_st) = found_st {
                    // Walk simpleType restriction base references until reaching a built-in
                    // `XsdType::Simple(primitive)`, guarding against cycles at depth 32.
                    let mut curr_type = &named_st.xsd_type;
                    let mut curr_ns_scope = named_st.local_props.in_scope_namespaces();
                    let mut type_depth: usize = 0;
                    while let XsdType::Complex(ref next_qname) = curr_type {
                        // Fail deterministically if the restriction chain exceeds 32 hops.
                        if type_depth >= 32 {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference,
                                &alloc::format!(
                                    "Schema Definition Error: Circular or overly deep simpleType restriction chain involving '{}'",
                                    named_st.name.local_name
                                ),
                            ));
                        }
                        // Increment hop counter safely before resolving the next restriction step.
                        type_depth = type_depth.saturating_add(1);
                        // Resolve each intermediate base type's prefix using the namespace scope
                        // of the current simpleType step, not the outermost element's scope.
                        let next_ns = next_qname.namespace.as_deref().or_else(|| {
                            dfdl_core::types::resolve_prefix_namespace(
                                next_qname.prefix.as_deref(),
                                None,
                                curr_ns_scope,
                            )
                        });
                        // Advance to the next named simpleType in the chain, or error if the base
                        // type does not exist or is a complexType.
                        if let Some(next_st) =
                            schema.find_named_simple_type(next_ns, &next_qname.local_name)
                        {
                            curr_type = &next_st.xsd_type;
                            curr_ns_scope = next_st.local_props.in_scope_namespaces();
                        } else {
                            // Report unresolvable or non-simple base type on the named simpleType.
                            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                &alloc::format!(
                                    "Schema Definition Error: SimpleType '{}' references unknown or non-simple base type '{}'",
                                    named_st.name.local_name, next_qname.local_name
                                ),
                            ));
                        }
                    }
                    // Ensure the derivation chain ended at a primitive/built-in simple type.
                    let XsdType::Simple(st) = curr_type else {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                            &alloc::format!(
                                "Schema Definition Error: SimpleType '{}' does not resolve to a built-in DFDL simpleType",
                                named_st.name.local_name
                            ),
                        ));
                    };
                    let mut st = *st;
                    // For union-derived simpleTypes, resolve `union_member_base` (capped at 32
                    // hops) so the compiled IR carries the underlying member's primitive type.
                    if let Some(union_base) =
                        named_st.local_props.meta().union_member_base.as_deref()
                    {
                        // Parse the recorded member base QName and resolve its prefix against the
                        // named simpleType's own in-scope namespaces.
                        let base_q = dfdl_core::types::QName::parse(union_base);
                        let base_ns = base_q.namespace.as_deref().or_else(|| {
                            dfdl_core::types::resolve_prefix_namespace(
                                base_q.prefix.as_deref(),
                                None,
                                named_st.local_props.in_scope_namespaces(),
                            )
                        });
                        let mut u_ns = base_ns;
                        let mut u_loc = base_q.local_name.as_str();
                        // Bound union member chain traversal to 32 iterations to avoid cycles.
                        for _ in 0..32 {
                            // Stop gracefully if the union member target is not a user-defined
                            // simpleType (e.g., if already resolved or built-in).
                            let Some(u_st) = schema.find_named_simple_type(u_ns, u_loc) else {
                                break;
                            };
                            match &u_st.xsd_type {
                                // Found the concrete primitive simpleType for this union member.
                                XsdType::Simple(prim) => {
                                    st = *prim;
                                    break;
                                }
                                // Follow intermediate named simpleType restrictions within the union.
                                XsdType::Complex(nq) => {
                                    u_ns = nq.namespace.as_deref().or_else(|| {
                                        dfdl_core::types::resolve_prefix_namespace(
                                            nq.prefix.as_deref(),
                                            None,
                                            u_st.local_props.in_scope_namespaces(),
                                        )
                                    });
                                    u_loc = nq.local_name.as_str();
                                }
                                // Any non-simple AST variant ends union traversal without overriding `st`.
                                _ => break,
                            }
                        }
                    }
                    // Parse any XSD `default`/`fixed` value against the resolved primitive type.
                    let default_val = if let Some(ref s) = ref_default {
                        match parse_element_default_value(s, st) {
                            // Valid lexical value coerced into `DfdlValue`.
                            Some(v) => Some(v),
                            None => {
                                // Report lexical coercion failure against the resolved simpleType `st`.
                                let msg = alloc::format!(
                                    "Schema Definition Error: Invalid value constraint value '{}' for element '{}'",
                                    s, elem.name.local_name
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidPropertyValue,
                                    &msg,
                                ));
                            }
                        }
                    } else {
                        // No `default` or `fixed` attribute was present for this named simpleType element.
                        None
                    };
                    (CompiledType::Simple(st), default_val)
                } else if let Some((ct_qname, type_def)) = schema.find_named_complex_type(
                    qname_with_ns.namespace.as_deref(),
                    &qname_with_ns.local_name,
                ) {
                    // Reject `default` or `fixed` attributes on elements with a named complexType.
                    if ref_default.is_some() {
                        let msg = alloc::format!(
                            "Schema Definition Error: 'default' or 'fixed' attribute is not allowed on complex element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidAnnotationPlacement,
                            &msg,
                        ));
                    }
                    // Normalize the resolved complexType QName into `(Option<String>, String)` for
                    // cycle detection in `rec_state.active_complex_types`.
                    let ct_key = (
                        ct_qname
                            .namespace
                            .as_ref()
                            .map(|ns| alloc::string::String::from(ns.as_str())),
                        ct_qname.local_name.clone(),
                    );
                    // Reject direct or mutually recursive complexType references immediately.
                    if rec_state.active_complex_types.contains(&ct_key) {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference,
                            &alloc::format!(
                                "Schema Definition Error: Circular complexType reference detected: '{}'",
                                ct_qname.local_name
                            ),
                        ));
                    }
                    // Push before lowering the complexType body, and always pop afterward via
                    // `ct_res` so sibling references to the same complexType remain allowed.
                    rec_state.active_complex_types.push(ct_key);
                    let ct_res = match type_def {
                        // Named complexType backed by a `<xs:sequence>` (or `<xs:group>` lowered as sequence).
                        XsdType::InlineSequence(seq) => {
                            // Enforce hiddenGroupRef and DFDL-14-007R empty-sequence checks using
                            // the referencing element's effective properties and nillability.
                            Self::validate_complex_inline_sequence(seq, elem, is_nillable, effective_elem_props)?;
                            let seq_id =
                                crate::compiler::lower::groups::lower_sequence_to_ir_with_state(
                                    self,
                                    builder,
                                    schema,
                                    seq,
                                    child_parent_props,
                                    depth.saturating_add(1),
                                    rec_state,
                                )?;
                            Ok((CompiledType::Complex(seq_id), None))
                        }
                        // Named complexType backed by a `<xs:choice>`.
                        XsdType::InlineChoice(choice) => {
                            // Lower choice alternatives under `child_parent_props` at `depth + 1`.
                            let choice_id =
                                crate::compiler::lower::groups::lower_choice_to_ir_with_state(
                                    self,
                                    builder,
                                    schema,
                                    choice,
                                    child_parent_props,
                                    depth.saturating_add(1),
                                    rec_state,
                                )?;
                            Ok((CompiledType::Complex(choice_id), None))
                        }
                        // Named complexType without a model group is invalid in DFDL.
                        XsdType::EmptyComplex => Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                            "Schema Definition Error: A complex type must have exactly one model-group element child which is a sequence, choice, or group reference.",
                        )),
                        // Fallback for non-model-group `XsdType` placeholders: lower an empty sequence
                        // with an empty `PropertyStore` so the IR still holds a valid sequence node.
                        _ => {
                            let empty_seq =
                                crate::compiler::lower::groups::lower_sequence_to_ir_with_state(
                                    self,
                                    builder,
                                    schema,
                                    &XsdSequence {
                                        members: Vec::new(),
                                        properties: PropertyStore::new(),
                                    },
                                    child_parent_props,
                                    depth.saturating_add(1),
                                    rec_state,
                            )?;
                            Ok((CompiledType::Complex(empty_seq), None))
                        }
                    };
                    // Pop unconditionally before propagating any error from `ct_res`.
                    rec_state.active_complex_types.pop();
                    ct_res?
                } else {
                    // Format the missing type QName with its original prefix (if present) for diagnostics.
                    let qtag = if let Some(ref p) = qname.prefix {
                        alloc::format!("{}:{}", p, qname.local_name)
                    } else {
                        qname.local_name.clone()
                    };
                    // Emit a SchemaDefinition error naming the unresolved type reference.
                    let msg = alloc::format!(
                        "Schema Definition Error: No type definition found for {}",
                        qtag
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::UnresolvedComponent,
                        &msg,
                    ));
                }
            }
        };

        // Return the compiled element type paired with its optional literal default/fixed value.
        Ok(result)
    }
}
