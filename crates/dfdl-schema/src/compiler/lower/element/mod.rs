//! Lowering of `<xs:element>` AST declarations into `CompiledElement` IR terms.
//!
//! This module coordinates the end-to-end compilation of an `XsdElement` into an
//! indexed `NodeId` inside `SchemaBuilder`, bridging element reference resolution,
//! property inheritance, type lowering, static validation, and IR emission.
//!
//! # Architecture & Submodules
//!
//! - `type_resolution`: Resolves `xs:element/@ref` targets, `dfdl:ref` format
//!   chains, base-type property inheritance, appinfo warning escalations, and
//!   `dfdl:prefixLengthType` descriptors.
//! - `complex_type`: Lowers resolved `XsdType` variants (`Simple`,
//!   `InlineSequence`, `InlineChoice`, and named `simpleType`/`complexType`
//!   definitions) into `(CompiledType, Option<DfdlValue>)`.
//! - `validation`: Executes pre-resolution static checks and post-resolution
//!   `dfdlx:repType`, facet, and binary/text representation checks.
//!
//! ```text
//! XsdElement (at nesting depth)
//!   ├── Guard depth >= 128
//!   ├── resolve_element_ref_and_props        ─▶ ResolvedElementMeta + warnings
//!   ├── Push active_element_refs (if ref)    ─▶ cycle check on (ns, local_name)
//!   ├── Build PropertyScope chain            ─▶ global ─▶ parent ─▶ elem
//!   ├── resolve_prefix_length_descriptor     ─▶ Option<PrefixLengthDescriptor>
//!   ├── lower_element_type_to_ir             ─▶ (CompiledType, default_value)
//!   ├── objectKind="bytes" String─▶HexBinary
//!   ├── validate_element_pre_resolution
//!   ├── to_resolved_properties_with_limits   ─▶ ResolvedProperties
//!   ├── apply_rep_type_and_validate_resolved
//!   ├── Parse literal fixed_value (if simple)
//!   ├── builder.add_term_with_props          ─▶ NodeId
//!   └── Pop active_element_refs (always)
//! ```
//!
//! # Key Invariants
//!
//! - **Cycle and depth safety**: Nesting is bounded at `depth < 128`, and every
//!   element reference pushed onto `LowerRecursionState::active_element_refs`
//!   is unconditionally popped after the inner closure completes (success or error).
//! - **Scoped property propagation**: Child model groups receive only lexical
//!   context via `lexical_child_parent_props`, while property resolution receives
//!   only structural flags via `structural_parent_context` so non-inherited
//!   DFDL properties do not leak across element boundaries.
//! - **Error attribution**: Errors from reference resolution and property
//!   resolution are enriched with `on element '<name>'` whenever the element's
//!   local name is not already present in the diagnostic message.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Element declarations and references)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property scoping and inheritance)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema validation rules)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Element `default` and `fixed` attributes)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"` and `prefixLengthType`)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Occurs count and array bounds)

/// Lowers resolved `XsdType` definitions (simple, inline model groups, and named types) to IR.
mod complex_type;
/// Resolves `dfdl:prefixLengthType` descriptors for `lengthKind="prefixed"` elements.
mod prefix_length;
/// Resolves `xs:element/@ref`, DFDL property inheritance chains, and union member types.
mod type_resolution;
/// Pre-resolution and post-resolution static Schema Definition validations for elements.
pub(in crate::compiler::lower) mod validation;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{CompiledElement, CompiledType, TermKind};
use dfdl_hir::properties::{PropertyScope, PropertyStore};
use dfdl_hir::types::NodeId;

use super::LowerRecursionState;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

/// Borrowed inputs passed to `SchemaCompiler::lower_element_type_to_ir` when lowering an
/// element's resolved `XsdType` and value constraint into IR.
pub(super) struct ElementTypeLowerArgs<'a> {
    /// Resolved `XsdType` of the element (taken from the target global element if this is an
    /// `xs:element/@ref`, otherwise from the element declaration itself).
    pub(super) ref_type: &'a XsdType,
    /// Optional raw `default` or `fixed` lexical string inherited from the target global element
    /// or declared locally on the element.
    pub(super) ref_default: &'a Option<alloc::string::String>,
    /// Property store of the referenced global element (when `is_ref`) or the local element; its
    /// `in_scope_namespaces()` are used to resolve named type `QName` prefixes.
    pub(super) effective_props_ref: &'a PropertyStore,
    /// Merged `PropertyStore` combining inherited base-type/global properties and local element
    /// properties, used for complex inline sequence checks (`lengthKind`, `representation`, `nillable`).
    pub(super) effective_elem_props: &'a PropertyStore,
    /// Lexical parent `PropertyStore` forwarded down when lowering inline or named complexType
    /// child model groups (contains only structural flags, namespaces, and immediate separator).
    pub(super) child_parent_props: &'a PropertyStore,
    /// Current schema recursion depth (0-based from root lowering; incremented via `saturating_add(1)`
    /// when descending into child model groups).
    pub(super) depth: usize,
}

/// Borrowed inputs passed to `SchemaCompiler::apply_rep_type_and_validate_resolved` after
/// resolving `PropertyStore` into `ResolvedProperties`.
pub(super) struct ResolvedValidationArgs<'a> {
    /// Resolved global `<xs:element>` declaration when lowering an `xs:element/@ref`, or `None`
    /// for inline/global non-ref declarations.
    pub(super) target_global: Option<&'a XsdElement>,
    /// Enclosing model group's lexical `PropertyStore` before merging this element's properties.
    pub(super) parent_props: &'a PropertyStore,
    /// Merged `PropertyStore` for the element prior to final `ResolvedProperties` conversion.
    pub(super) effective_elem_props: &'a PropertyStore,
    /// Lexical `PropertyScope` chain (`root(effective_doc_format) -> parent_props -> effective_elem_props`)
    /// used to inspect property provenance and scoping during validation.
    pub(super) elem_scope: &'a PropertyScope<'a>,
    /// Lowered `CompiledType` of the element (after any `objectKind="bytes"` promotion to `HexBinary`).
    pub(super) compiled_type: &'a CompiledType,
    /// Compiled `dfdl:prefixLengthType` descriptor when `lengthKind="prefixed"` (and not computed
    /// via `inputValueCalc`), or `None` otherwise.
    pub(super) direct_prefix_desc: Option<dfdl_hir::ir::PrefixLengthDescriptor>,
    /// Whether `dfdl:calendarPattern` was specified directly on the element/type rather than only
    /// inherited from a surrounding format scope.
    pub(super) elem_has_direct_pat: bool,
}

impl SchemaCompiler<'_> {
    /// Lowers a single `XsdElement` declaration (or element reference) and its subtree into
    /// `SchemaBuilder`, returning the resulting IR `NodeId`.
    ///
    /// Executes the complete element lowering pipeline:
    /// 1. Enforces the nesting limit (`depth >= 128`).
    /// 2. Resolves `xs:element/@ref` targets, `dfdl:ref` format chains, and base-type inheritance
    ///    via `resolve_element_ref_and_props`, emitting collected appinfo warnings into `builder`.
    /// 3. Tracks `(namespace, local_name)` in `rec_state.active_element_refs` for element
    ///    references so recursive references fail cleanly and sibling references remain allowed.
    /// 4. Resolves any `dfdl:prefixLengthType` descriptor and lowers the element's `XsdType` via
    ///    `lower_element_type_to_ir`.
    /// 5. Promotes `String` to `HexBinary` when `objectKind="bytes"` is active.
    /// 6. Runs pre-resolution static checks, materializes `ResolvedProperties` with resource limits,
    ///    applies `dfdlx:repType` / facet / representation post-resolution validation, parses any
    ///    simple-type `fixed` value, and registers the `CompiledElement` in `builder`.
    ///
    /// # Arguments
    /// * `builder` - Target `SchemaBuilder` receiving warnings, child terms, and the compiled element node.
    /// * `schema` - Parsed `XsdSchema` containing global elements, named types, and defined formats.
    /// * `elem` - The `XsdElement` AST node to compile.
    /// * `parent_props` - Enclosing sequence/choice/group `PropertyStore` providing lexical context.
    /// * `depth` - Current recursion depth (`0` at top level); guarded against `>= 128`.
    /// * `rec_state` - Mutable `LowerRecursionState` tracking active element refs, complex types, and groups.
    ///
    /// # Returns
    /// `Ok(NodeId)` identifying the newly added `TermKind::Element` node inside `builder`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` on excessive nesting depth (`>= 128`),
    /// unresolvable or circular element references, invalid types or value constraints, failed
    /// pre/post-resolution validations, or property/resource-limit errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Element components and references)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property resolution and scoping)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition error validation)
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (`default` and `fixed` values)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed length resolution)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (`minOccurs` and `maxOccurs`)
    pub(in crate::compiler::lower) fn lower_element_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        elem: &XsdElement,
        parent_props: &PropertyStore,
        depth: usize,
        rec_state: &mut LowerRecursionState,
    ) -> DFDLResult<NodeId> {
        // Hard depth cap prevents stack overflow on deeply nested anonymous or mixed chains.
        if depth >= 128 {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::CircularReference,
                "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
            ));
        }

        // Resolve any `xs:element/@ref`, `dfdl:ref`, base-type properties, and appinfo warnings,
        // annotating errors with the current element name if not already mentioned.
        let mut meta = self
            .resolve_element_ref_and_props(schema, elem, parent_props)
            .map_err(|e| {
                let msg = e.message.as_str();
                if msg.contains(&elem.name.local_name) {
                    e
                } else {
                    let msg = alloc::format!("{} on element '{}'", msg, elem.name.local_name);
                    e.wrap_message(msg)
                }
            })?;
        // Drain resolution warnings into the builder before entering type lowering.
        for warn in core::mem::take(&mut meta.warnings) {
            builder.add_warning(warn);
        }

        // Track active global element references by `(namespace, local_name)` to detect cycles.
        let elem_ref_key = if meta.is_ref {
            meta.target_global.map(|g| {
                (
                    g.name
                        .namespace
                        .as_ref()
                        .map(|ns| alloc::string::String::from(ns.as_str())),
                    g.name.local_name.clone(),
                )
            })
        } else {
            None
        };
        if let Some(ref key) = elem_ref_key {
            if rec_state.active_element_refs.contains(key) {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::CircularReference,
                    &alloc::format!(
                        "Schema Definition Error: Circular element reference detected for '{}'",
                        key.1
                    ),
                ));
            }
            rec_state.active_element_refs.push(key.clone());
        }

        // Run the rest of element lowering inside an immediately-invoked closure so
        // `active_element_refs` is guaranteed to be popped on both `Ok` and `Err` paths.
        let result = (|| -> DFDLResult<NodeId> {
            // Assemble the three-tier lookup scope: document format -> parent group -> element.
            let global_scope = PropertyScope::root(meta.effective_doc_format.as_ref());
            let parent_scope = global_scope.child(parent_props);
            let elem_scope = parent_scope.child(&meta.effective_elem_props);

            // Resolve `dfdl:prefixLengthType` before lowering the element type or validating lengths.
            let direct_prefix_desc = prefix_length::resolve_prefix_length_descriptor(
            self.missing_property_policy,
            self.resource_limits(),
            
                schema,
                elem,
                &meta.effective_elem_props,
                meta.effective_doc_format.as_ref(),
            )?;

            // Build a restricted lexical context for child model groups without leaking element
            // formatting properties downward.
            let child_parent_props = crate::compiler::lower::helpers::lexical_child_parent_props(
                parent_props,
                meta.effective_props_ref,
                None,
            )?;
            let (mut compiled_type, default_value) = self.lower_element_type_to_ir(
                builder,
                schema,
                elem,
                ElementTypeLowerArgs {
                    ref_type: meta.ref_type,
                    ref_default: &meta.ref_default,
                    effective_props_ref: meta.effective_props_ref,
                    effective_elem_props: &meta.effective_elem_props,
                    child_parent_props: &child_parent_props,
                    depth,
                },
                rec_state,
            )?;

            // DFDL `dfdl:objectKind="bytes"` treats a string-declared element as raw opaque bytes
            // (`xs:hexBinary`) in the compiled IR.
            if meta.effective_elem_props.get_property("objectKind") == Some("bytes")
                && compiled_type == CompiledType::Simple(DfdlSimpleType::String)
            {
                compiled_type = CompiledType::Simple(DfdlSimpleType::HexBinary);
            }

            // Validate static pre-resolution constraints (facets, occurs, framing, calcs, lengths).
            validation::pre_resolution::validate_element_pre_resolution(
            validation::pre_resolution::PreResolutionConfig {
                disallow_expression_result_coercion: self.disallow_expression_result_coercion,
                source_name: self.source_name.as_deref(),
                invalid_restriction_policy: self.invalid_restriction_policy,
            },
            
                schema,
                elem,
                meta.is_ref,
                &compiled_type,
                &meta.effective_elem_props,
                &elem_scope,
            )?;

            // Forward only structural flags/namespaces when resolving effective properties against
            // configured compiler resource limits.
            let structural_parent =
                crate::compiler::lower::helpers::structural_parent_context(parent_props)?;
            let mut resolved_props = meta
                .effective_elem_props
                .to_resolved_properties_with_limits(
                    Some(&structural_parent),
                    &self.resource_limits(),
                )
                .map_err(|e| {
                    let msg = e.message.as_str();
                    if msg.contains(&elem.name.local_name) {
                        e
                    } else {
                        let msg = alloc::format!("{} on element '{}'", msg, elem.name.local_name);
                        e.wrap_message(msg)
                    }
                })?;

            // Apply `dfdlx:repType` inheritance, attach prefix-length metadata, and validate
            // resolved binary/text representation rules.
            let mut elem_warnings: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
            validation::apply_rep_type_and_validate_resolved(
            self,
            
                schema,
                elem,
                ResolvedValidationArgs {
                    target_global: meta.target_global,
                    parent_props,
                    effective_elem_props: &meta.effective_elem_props,
                    elem_scope: &elem_scope,
                    compiled_type: &compiled_type,
                    direct_prefix_desc,
                    elem_has_direct_pat: meta.elem_has_direct_calendar_pattern,
                },
                &mut resolved_props,
                &mut elem_warnings,
            )?;
            for warn in elem_warnings {
                builder.add_warning(warn);
            }
            // Enforce GFD.240 §10 required-property presence when `StrictDfdl10` policy is active.
            validation::required_props::validate_strict_required_element_properties(
            self.missing_property_policy,
            
                elem,
                &compiled_type,
                &meta.effective_elem_props,
                &resolved_props,
            )?;

            // Materialize any `fixed` attribute on simple-typed elements (preferring the global
            // target's `fixed_value` over a local ref's if both exist).
            if let CompiledType::Simple(st) = compiled_type {
                let raw_fixed = meta
                    .target_global
                    .and_then(|g| g.fixed_value.as_ref())
                    .or(elem.fixed_value.as_ref());
                if let Some(fixed_str) = raw_fixed {
                    if let Some(fixed_val) =
                        crate::compiler::lower::helpers::parse_element_default_value(fixed_str, st)
                    {
                        resolved_props.ext_mut().fixed_value = Some(fixed_val);
                    }
                }
            }

            // Assemble the final IR element descriptor and register it in `SchemaBuilder`.
            let compiled_elem = CompiledElement {
                name: elem.name.clone(),
                type_ir: compiled_type,
                min_occurs: elem.min_occurs,
                max_occurs: elem.max_occurs,
                is_nillable: meta.is_nillable,
                default_value,
            };

            builder.add_term_with_props(
                elem.name.clone(),
                TermKind::Element(compiled_elem),
                resolved_props,
            )
        })();

        // Always pop the element ref key before returning so sibling references are not blocked.
        if elem_ref_key.is_some() {
            rec_state.active_element_refs.pop();
        }
        result
    }
}
