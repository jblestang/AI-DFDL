//! Resolution and construction of `dfdl:prefixLengthType` descriptors.
//!
//! Extracted from `type_resolution.rs` with zero dependency on `SchemaCompiler`
//! state: only `MissingPropertyPolicy` is required. Bundles recursive lookup
//! context into [`PrefixResolveCtx`] so every function stays at `<= 5` parameters.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `lengthKind='prefixed'`

// Standard library / alloc primitives used across QName, store, and string manipulation.
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

// Core DFDL error, property store, IR descriptor, and QName types.
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::ir::PrefixLengthDescriptor;
use dfdl_hir::properties::PropertyStore;
use dfdl_hir::types::{
    BinaryNumberRep, LengthUnits, Representation, TextJustification, TextPadKind,
};

// Schema-compiler AST types and sibling lowering helpers.
use crate::compiler::MissingPropertyPolicy;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

/// Shared traversal context for recursive `dfdl:prefixLengthType` resolution.
struct PrefixResolveCtx<'a> {
    missing_property_policy: MissingPropertyPolicy,
    limits: dfdl_core::limits::ResourceLimits,
    schema: &'a XsdSchema,
    resolved_global_format: &'a PropertyStore,
    depth: usize,
    visited_plts: &'a mut Vec<(Option<String>, String)>,
}

/// Resolves an explicit `dfdl:prefixLengthType` into a compiled [`PrefixLengthDescriptor`].
///
/// Entry point for prefixed-length resolution on elements with `dfdl:lengthKind="prefixed"`.
/// Initializes an empty cycle-detection trail (`visited_plts`) and starts recursive
/// resolution at `depth = 0` via `resolve_prefix_length_descriptor_with_depth`.
///
/// # Arguments
///
/// * `schema` - Compiled schema containing named `xs:simpleType` definitions, `dfdl:format`
///   definitions, and target namespace context.
/// * `elem` - Host `<xs:element>` AST node whose length is prefixed.
/// * `effective_elem_props` - Resolved DFDL `PropertyStore` for `elem`.
/// * `resolved_global_format` - Ref-expanded root `dfdl:format` defaults for the schema.
///
/// # Returns
///
/// Returns `Ok(Some(descriptor))` when `lengthKind="prefixed"` (and `inputValueCalc` is not
/// set), or `Ok(None)` otherwise.
///
/// # Errors
///
/// Propagates any `DFDLErrorKind::SchemaDefinition` emitted by
/// `resolve_prefix_length_descriptor_with_depth`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `lengthKind='prefixed'`
pub(super) fn resolve_prefix_length_descriptor(
    missing_property_policy: MissingPropertyPolicy,
    limits: dfdl_core::limits::ResourceLimits,
    schema: &XsdSchema,
    elem: &XsdElement,
    effective_elem_props: &PropertyStore,
    resolved_global_format: &PropertyStore,
) -> DFDLResult<Option<PrefixLengthDescriptor>> {
    // Track visited `(namespace, local_name)` pairs across recursive `prefixLengthType` hops.
    let mut visited_plts = Vec::new();
    let mut ctx = PrefixResolveCtx {
        missing_property_policy,
        limits,
        schema,
        resolved_global_format,
        depth: 0,
        visited_plts: &mut visited_plts,
    };
    resolve_prefix_length_descriptor_with_depth(&mut ctx, elem, effective_elem_props)
}

/// Recursively resolves and validates a `dfdl:prefixLengthType` up to one nested prefixed hop.
///
/// Handles both user-defined named `<xs:simpleType>` restriction chains (including a single
/// level of nested `lengthKind="prefixed"` when `depth == 0`) and built-in XSD integer types
/// (such as `xs:unsignedShort` or `xs:int`).
///
/// # Arguments
///
/// * `schema` - Compiled schema context used to look up named simpleTypes and formats.
/// * `elem` - Host `<xs:element>` being lowered (used for error diagnostics and unit checks).
/// * `effective_elem_props` - Property store of the current prefixed item (either the host
///   element at `depth == 0` or the outer `prefixLengthType` at `depth == 1`).
/// * `resolved_global_format` - Ref-expanded schema root `dfdl:format` store.
/// * `depth` - 0-based nesting depth; `depth >= 1` forbids further `lengthKind="prefixed"`.
/// * `visited_plts` - Mutable cycle-detection stack of resolved `(namespace, local_name)` keys.
///
/// # Returns
///
/// Returns `Ok(None)` if `lengthKind != "prefixed"` or `inputValueCalc` is set; otherwise
/// returns `Ok(Some(PrefixLengthDescriptor))` describing the binary/text prefix integer.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - `dfdl:prefixLengthType` is missing, uses an undeclared prefix, or forms a cycle.
/// - The target type is not a valid integer simpleType (rejecting `xs:decimal` and non-numeric
///   primitives) or has a circular/unknown simpleType derivation chain.
/// - Overlapping non-facet properties occur along the simpleType derivation chain.
/// - The `prefixLengthType` declares forbidden annotations/properties (`dfdl:assert`,
///   `dfdl:discriminator`, `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, `dfdl:setVariable`,
///   `dfdl:newVariableInstance`, non-empty `initiator`/`terminator`, `alignment` other than
///   `1`/`implicit`, non-zero `leadingSkip`/`trailingSkip`, expression-valued `dfdl:length`,
///   or `lengthKind` in `{delimited, endOfParent, pattern}`).
/// - `depth >= 1` and the nested `prefixLengthType` also specifies `lengthKind="prefixed"`.
/// - `prefixIncludesPrefixLength="yes"` and the element's `lengthUnits` differs from the
///   prefix type's `lengthUnits`.
/// - Binary bit length falls outside the valid integer bit width (`1..=8`, `1..=16`, `1..=32`,
///   `1..=64`), or text alignment in bits is not a multiple of the encoding character width.
///
/// # Allowed & Forbidden Properties (`prefixLengthType`)
///
/// - **Allowed `lengthKind`**: `"implicit"`, `"explicit"` (with literal `dfdl:length`), and
///   `"prefixed"` (at `depth == 0` only, capped at 1 nested hop).
/// - **Forbidden `lengthKind`**: `"delimited"`, `"endOfParent"`, `"pattern"`, and nested
///   `"prefixed"` at `depth >= 1`.
/// - **Forbidden Annotations**: `dfdl:assert`, `dfdl:discriminator`, `dfdl:setVariable`,
///   `dfdl:newVariableInstance`.
/// - **Forbidden Properties**: `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, non-empty
///   `dfdl:initiator`/`dfdl:terminator`, `dfdl:alignment` other than `"1"`/`"implicit"`,
///   non-zero `dfdl:leadingSkip`/`dfdl:trailingSkip`, and expression-valued `dfdl:length`.
///
/// # Termination & Cycle Guarantees
///
/// - `visited_plts` tracks `(namespace, local_name)` across `prefixLengthType` hops so cycles
///   terminate immediately with a `SchemaDefinition` error.
/// - `visited` inside the `simpleType` loop tracks `(namespace, local_name)` across
///   `<xs:restriction>` hops so cyclic type derivations never loop infinitely.
/// - `depth` enforces at most `MAX_PREFIX_LENGTH_NESTING_DEPTH` nested `lengthKind="prefixed"` hops.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType` and `prefixIncludesPrefixLength`
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and encoding unit divisibility
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length kinds and units
/// - [DFDL 1.0 §8.1.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570099) — Simple-type property non-overlap
fn resolve_prefix_length_descriptor_with_depth(
    ctx: &mut PrefixResolveCtx<'_>,
    elem: &XsdElement,
    effective_elem_props: &PropertyStore,
) -> DFDLResult<Option<PrefixLengthDescriptor>> {
    let schema = ctx.schema;
    let resolved_global_format = ctx.resolved_global_format;
    let depth = ctx.depth;
    let missing_property_policy = ctx.missing_property_policy;
    // Only physical elements with `lengthKind="prefixed"` carry a prefix length field;
    // `inputValueCalc` elements are virtual and never read from the bitstream.
    // Short-circuiting before checking `prefixLengthType` avoids false errors on virtual
    // elements inheriting `lengthKind="prefixed"` from a format default.
    if effective_elem_props.get_property("lengthKind") != Some("prefixed")
        || effective_elem_props
            .get_property("inputValueCalc")
            .is_some()
    {
        return Ok(None);
    }
    // `dfdl:prefixLengthType` is mandatory whenever `lengthKind="prefixed"`.
    let Some(plt) = effective_elem_props
        .get_property("prefixLengthType")
        .map(String::from)
    else {
        // Emit schema definition error naming the host element lacking `prefixLengthType`.
        let msg = alloc::format!(
            "Schema Definition Error: Property dfdl:prefixLengthType is required when dfdl:lengthKind='prefixed' on element '{}'",
            elem.name.local_name
        );
        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
    };
    {
        // Parse `prefixLengthType` QName and resolve its namespace URI from in-scope
        // namespace bindings (prefixed) or default/target namespace fallbacks (unprefixed).
        let parsed_plt = QName::parse(&plt);
        let clean_plt = parsed_plt.local_name.as_str();
        let plt_ns_opt = if let Some(ref p) = parsed_plt.prefix {
            // Use `rfind` so the innermost lexical `xmlns:p` binding shadows outer ones.
            let uri = effective_elem_props
                .in_scope_namespaces()
                .iter()
                .rfind(|(pfx, _)| pfx == p)
                .map(|(_, uri)| uri.as_str());
            // An explicit prefix with no matching `xmlns` declaration is a schema error.
            if uri.is_none() {
                let msg = alloc::format!(
                    "Schema Definition Error: Undeclared namespace prefix '{}' in dfdl:prefixLengthType '{}'",
                    p, plt
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml, &msg));
            }
            uri
        } else {
            // Unprefixed `prefixLengthType` walks a 4-tier fallback:
            // 1) default `xmlns="..."` in scope, 2) store's `target_ns`,
            // 3) host element's namespace, 4) schema-level `target_namespace`.
            effective_elem_props
                .in_scope_namespaces()
                .iter()
                .rfind(|(pfx, _)| pfx.is_empty())
                .map(|(_, uri)| uri.as_str())
                .or_else(|| effective_elem_props.meta().target_ns.as_deref())
                .or(elem.name.namespace.as_deref())
                .or(schema.target_namespace.as_deref())
        };
        // Detect direct or indirect cycles (e.g. type A's prefixLengthType is A or B -> A).
        // Record the resolved `(namespace, local_name)` key before recursing.
        let plt_visit_key = (plt_ns_opt.map(String::from), String::from(clean_plt));
        if ctx.visited_plts.contains(&plt_visit_key) {
            let msg = alloc::format!(
                "Schema Definition Error: Circular prefixLengthType reference '{}' on element '{}'",
                plt,
                elem.name.local_name
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference, &msg));
        }
        ctx.visited_plts.push(plt_visit_key);
        let is_xsd_builtin_ns = plt_ns_opt == Some("http://www.w3.org/2001/XMLSchema");
        // Built-in XSD integer types permitted directly as `prefixLengthType` per DFDL §12.3.4
        // (signed/unsigned fixed-width integers plus `integer` and `nonNegativeInteger`).
        let is_builtin_int = |local: &str| {
            matches!(
                local,
                "byte"
                    | "unsignedByte"
                    | "short"
                    | "unsignedShort"
                    | "int"
                    | "unsignedInt"
                    | "long"
                    | "unsignedLong"
                    | "integer"
                    | "nonNegativeInteger"
            )
        };
        // Primitive `DfdlSimpleType` variants allowed as the base of a user-defined
        // `prefixLengthType` (note: `Decimal` is included here because some integer subtypes
        // lower via `Decimal`, and raw `xs:decimal` is rejected separately via `xsd_raw_type`).
        let is_valid_int_simple = |prim: DfdlSimpleType| {
            matches!(
                prim,
                DfdlSimpleType::Byte
                    | DfdlSimpleType::UnsignedByte
                    | DfdlSimpleType::Short
                    | DfdlSimpleType::UnsignedShort
                    | DfdlSimpleType::Int
                    | DfdlSimpleType::UnsignedInt
                    | DfdlSimpleType::Long
                    | DfdlSimpleType::UnsignedLong
                    | DfdlSimpleType::Decimal
                    | DfdlSimpleType::Integer
                    | DfdlSimpleType::NonNegativeInteger
            )
        };
        // Look up user-defined simpleTypes (falling back to local-name lookup only when
        // unprefixed and not explicitly in the XML Schema built-in namespace).
        let plt_st_opt = if is_xsd_builtin_ns {
            None
        } else {
            schema
                .find_named_simple_type(plt_ns_opt, &parsed_plt.local_name)
                .or_else(|| {
                    // Only attempt prefixless local-name fallback when no prefix was written.
                    if parsed_plt.prefix.is_none() {
                        schema.find_named_simple_type_by_local(&parsed_plt.local_name)
                    } else {
                        None
                    }
                })
        };
        // Reject unknown named simpleTypes and non-integer XSD built-ins (e.g. `xs:string`).
        if (is_xsd_builtin_ns && !is_builtin_int(&parsed_plt.local_name))
            || (!is_xsd_builtin_ns && plt_st_opt.is_none())
        {
            let msg = alloc::format!(
                "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                plt
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
        if let Some(first_plt_st) = plt_st_opt {
            // Walk the user-defined `xs:simpleType` restriction chain from derived to base,
            // merging local and effective properties and validating DFDL §12.3.4 constraints.
            // `merged_chain_props` accumulates effective defaults; `merged_chain_local_props`
            // accumulates only direct simpleType properties/facets.
            let mut merged_chain_props = PropertyStore::new();
            let mut merged_chain_local_props = PropertyStore::new();
            let mut visited = alloc::collections::BTreeSet::new();
            let mut seen_chain_levels: Vec<(String, PropertyStore)> = Vec::new();
            let mut curr_st = first_plt_st;
            let st_type: XsdType;
            loop {
                // Reject cyclic `xs:simpleType` derivations within `prefixLengthType`.
                let visit_key = (
                    curr_st.name.namespace.as_deref(),
                    curr_st.name.local_name.as_str(),
                );
                if !visited.insert(visit_key) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Circular simpleType derivation in dfdl:prefixLengthType '{}'",
                        plt
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference, &msg));
                }
                // Expand `dfdl:ref` formats on this restriction step before overlap checks.
                let mut simple_type_props = curr_st.local_props.clone();
                crate::compiler::annotations::resolve_ref_formats(
                    &mut simple_type_props,
                    &schema.defined_formats,
                )?;
                // Enforce DFDL §8.1.4 non-overlap of non-facet properties across every step
                // of the `prefixLengthType` simpleType chain.
                for (prev_name, prev_props) in &seen_chain_levels {
                    for b in simple_type_props.bindings() {
                        let k = b.key.as_str();
                        // Exempt XSD structural attributes and constraining facets from overlap.
                        if matches!(
                            k,
                            "ref"
                                | "name"
                                | "type"
                                | "minInclusive"
                                | "maxInclusive"
                                | "minExclusive"
                                | "maxExclusive"
                                | "pattern"
                                | "enumeration"
                                | "minLength"
                                | "maxLength"
                                | "totalDigits"
                                | "fractionDigits"
                                | "xsdLength"
                        ) {
                            continue;
                        }
                        if prev_props.get_property(k).is_some() {
                            // Emit overlapping property diagnostic naming both simpleTypes.
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping properties in dfdl:prefixLengthType '{}': {} overlaps between {} and {}",
                                plt, k, prev_name, curr_st.name.local_name
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                    }
                }
                // Record this level before advancing to its base simpleType.
                seen_chain_levels
                    .push((curr_st.name.local_name.clone(), simple_type_props.clone()));
                // DFDL §12.3.4: A `prefixLengthType` simpleType may not contain statement
                // annotations (`assert`, `discriminator`, `setVariable`, `newVariableInstance`)
                // or `inputValueCalc`.
                if simple_type_props.has_asserts() || simple_type_props.discriminator_count > 0 {
                    let msg = alloc::format!(
                        "Schema Definition Error: prefixLengthType '{}' specifies one or more statement annotations: dfdl:assert",
                        plt
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
                // `inputValueCalc` is checked locally here (and again on `resolved_st` below)
                // so errors on a specific restriction step are caught immediately.
                if simple_type_props.get_property("inputValueCalc").is_some() {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:inputValueCalc",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Variable bindings/instances cannot execute inside a prefix length field.
                if !simple_type_props.set_variables().is_empty()
                    || !simple_type_props.new_variable_instances().is_empty()
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot contain dfdl:setVariable or dfdl:newVariableInstance annotations",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Accumulate local and effective properties along the chain (derived-first
                // `try_extend` keeps the more-derived value if a facet is narrowed).
                merged_chain_local_props.try_extend(&simple_type_props)?;
                let mut step_eff = curr_st.effective_props.clone();
                crate::compiler::annotations::resolve_ref_formats(
                    &mut step_eff,
                    &schema.defined_formats,
                )?;
                merged_chain_props.try_extend(&step_eff)?;
                match &curr_st.xsd_type {
                    XsdType::Simple(prim) => {
                        // `xs:decimal` maps to `DfdlSimpleType::Decimal` in some paths, so
                        // explicitly reject raw `decimal` because it is not an `xs:integer`.
                        if simple_type_props.meta().xsd_raw_type.as_deref() == Some("decimal") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:prefixLengthType '{}' has type xs:decimal which is not a subtype of xs:integer",
                                plt
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                        // Reject non-integer primitives (e.g. `xs:string`, `xs:float`, `xs:date`).
                        if !is_valid_int_simple(*prim) {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                                plt
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                        // Reached the primitive root of the restriction chain; exit loop.
                        st_type = XsdType::Simple(*prim);
                        break;
                    }
                    XsdType::Complex(base_q) => {
                        // Resolve base QName namespace against `effective_props` (prefixed) or
                        // `local_props` / type / schema target namespace (unprefixed).
                        let next_ns = if let Some(ref p) = base_q.prefix {
                            curr_st
                                .effective_props
                                .in_scope_namespaces()
                                .iter()
                                .rfind(|(pfx, _)| pfx == p)
                                .map(|(_, uri)| uri.as_str())
                        } else {
                            curr_st
                                .local_props
                                .in_scope_namespaces()
                                .iter()
                                .rfind(|(pfx, _)| pfx.is_empty())
                                .map(|(_, uri)| uri.as_str())
                                .or(curr_st.name.namespace.as_deref())
                                .or(schema.target_namespace.as_deref())
                        };
                        // Look up the base named simpleType; unprefixed names fall back to
                        // local-name matching across the schema.
                        let next_st_opt = schema
                            .find_named_simple_type(next_ns, &base_q.local_name)
                            .or_else(|| {
                                // Unprefixed base types may match across namespaces by local name.
                                if base_q.prefix.is_none() {
                                    schema.find_named_simple_type_by_local(&base_q.local_name)
                                } else {
                                    None
                                }
                            });
                        if let Some(next_st) = next_st_opt {
                            // Advance traversal cursor to the parent simpleType.
                            curr_st = next_st;
                        } else {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:prefixLengthType '{}' references unknown base simpleType '{}'",
                                plt, base_q.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                    // Any other XSD type variant (e.g. inline complexType) cannot serve as
                    // a `prefixLengthType` base.
                    _ => {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                            plt
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                }
            }
            // Bind local and primitive-type results for post-loop validation and descriptor assembly.
            let simple_type_props = &merged_chain_local_props;
            let st_type = &st_type;
            let mut resolved_st = merged_chain_props;
            // Inherit document-level `dfdl:format` defaults (or root `global_format` when
            // the simpleType resides in the root document or has no document key).
            // Passing an empty parent `PropertyStore` prevents host-element container
            // properties from leaking into the global simpleType definition.
            if let Some(st_doc_fmt) =
                schema.doc_format_for(&first_plt_st.local_props, &PropertyStore::new())
            {
                // Apply the simpleType's own document-level default format store.
                resolved_st.try_extend(st_doc_fmt)?;
            } else if first_plt_st
                .local_props
                .meta()
                .doc_key
                .as_deref()
                .is_none_or(|k| schema.root_doc_key.as_deref() == Some(k))
            {
                // SimpleTypes in the root document (or without a doc_key) inherit `global_format`.
                resolved_st.try_extend(resolved_global_format)?;
            }
            // GFD.240 §8.2 / §10: validate `prefixLengthType` as a complete global simpleType
            // when `StrictDfdl10` is active.
            if missing_property_policy == crate::compiler::MissingPropertyPolicy::StrictDfdl10 {
                if let XsdType::Simple(prim_st) = *st_type {
                    let plt_resolved =
                        resolved_st.to_resolved_properties_with_limits(None, &ctx.limits)?;
                    super::validation::required_props::validate_strict_required_simple_type_properties(
                        missing_property_policy,
                        "prefixLengthType",
                        &plt,
                        prim_st,
                        &plt_resolved,
                    )?;
                }
            }
            // Validate `lengthKind` restrictions on `prefixLengthType`: delimited,
            // endOfParent, and pattern are disallowed, and nested `prefixed` is capped at 1 hop.
            let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
            if matches!(len_kind, "delimited" | "endOfParent" | "pattern") {
                // Variable-length delimiter/regex prefix types are forbidden by DFDL §12.3.4.
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:lengthKind='{}'",
                    plt, len_kind
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidRegex, &msg));
            }
            // Bounded nested `lengthKind="prefixed"` indirections (GFD.240 §12.3.4).
            const MAX_PREFIX_LENGTH_NESTING_DEPTH: usize = 8;
            if len_kind == "prefixed" && depth >= MAX_PREFIX_LENGTH_NESTING_DEPTH {
                let msg = alloc::format!(
                    "Schema Definition Error: Nested dfdl:lengthKind=\"prefixed\" exceeds maximum nesting depth {} for prefixLengthType '{}'",
                    MAX_PREFIX_LENGTH_NESTING_DEPTH,
                    plt
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Explicit lengthKind requires a literal (non-expression) `dfdl:length` value.
            if len_kind == "explicit" && resolved_st.get_property("length").is_none() {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' with dfdl:lengthKind='explicit' must define dfdl:length",
                    plt
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            // DFDL §12.3.4 forbids expression-valued `dfdl:length` on a `prefixLengthType`
            // because the prefix size must be statically known or implicit.
            if let Some(len_expr) = resolved_st.get_property("length") {
                match dfdl_core::expr::PropertySyntax::parse(len_expr) {
                    // Dynamic `{ ... }` expressions are disallowed for prefix lengths.
                    dfdl_core::expr::PropertySyntax::Expression(_) => {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:length as an expression",
                            plt
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::IncompatiblePropertyForType,
                            &msg,
                        ));
                    }
                    // Malformed `{ ...` without closing brace surfaces syntax error.
                    dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                        return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                    }
                    // Static numeric literal is valid and validated below.
                    dfdl_core::expr::PropertySyntax::Literal(_) => {}
                }
            }
            // Reject calculated-value properties, delimiters, non-trivial alignment, and
            // leading/trailing skips on `prefixLengthType` per DFDL §12.3.4.
            // Check both `simple_type_props` and `resolved_st` so inherited format defaults
            // cannot introduce forbidden properties silently.
            if simple_type_props.get_property("outputValueCalc").is_some()
                || resolved_st.get_property("outputValueCalc").is_some()
            {
                // Calculated output values cannot be used as length prefixes.
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:outputValueCalc",
                    plt
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            if simple_type_props.get_property("inputValueCalc").is_some()
                || resolved_st.get_property("inputValueCalc").is_some()
            {
                // Calculated input values cannot be read as physical prefix integers.
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:inputValueCalc",
                    plt
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Check both local and inherited `initiator` / `terminator` (`""` is allowed).
            if simple_type_props
                .get_property_or_inherited(PropertyKey::Initiator, Some(&resolved_st))
                .is_some_and(|v| !v.is_empty())
            {
                // Framing initiators on the prefix type itself are prohibited.
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:initiator",
                    plt
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            if simple_type_props
                .get_property_or_inherited(PropertyKey::Terminator, Some(&resolved_st))
                .is_some_and(|v| !v.is_empty())
            {
                // Framing terminators on the prefix type itself are prohibited.
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:terminator",
                    plt
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Only `1` (1-unit alignment) or `implicit` alignment is permitted on prefix types.
            if let Some(align_v) = simple_type_props
                .get_property_or_inherited(PropertyKey::Alignment, Some(&resolved_st))
            {
                // Alignment > 1 unit before the prefix length field is disallowed.
                if align_v != "1" && align_v != "implicit" {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:alignment",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            // Leading and trailing skips must be `0` (no padding regions around the prefix).
            if let Some(ls_v) = simple_type_props
                .get_property_or_inherited(PropertyKey::LeadingSkip, Some(&resolved_st))
            {
                // Non-zero leadingSkip on the prefix field is disallowed.
                if ls_v != "0" {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:leadingSkip",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            if let Some(ts_v) = simple_type_props
                .get_property_or_inherited(PropertyKey::TrailingSkip, Some(&resolved_st))
            {
                // Non-zero trailingSkip on the prefix field is disallowed.
                if ts_v != "0" {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:trailingSkip",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            // Determine representation and length units; when `prefixIncludesPrefixLength`
            // is `"yes"`, both host element and prefix type must share identical `lengthUnits`.
            // Default representation matches `dfdl-hir::properties::resolution::framing` (`"text"`).
            let rep = resolved_st.get_property("representation").unwrap_or("text");
            let units = resolved_st.get_property("lengthUnits").unwrap_or("bytes");
            if effective_elem_props.get_property("prefixIncludesPrefixLength") == Some("yes") {
                // Host element defaults to `"bytes"` when `lengthUnits` is omitted.
                let elem_units = effective_elem_props
                    .get_property("lengthUnits")
                    .unwrap_or("bytes");
                // Mismatched units (e.g. `bits` prefix with `bytes` host element) are illegal.
                if elem_units != units {
                    let msg = alloc::format!(
                        "Schema Definition Error: When dfdl:prefixIncludesPrefixLength=\"yes\", dfdl:prefixLengthType '{}' must have the same dfdl:lengthUnits as element '{}'",
                        plt, elem.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
            }
            // Compute implicit fallback length: fixed byte/bit sizes for binary integers, or
            // `totalDigits` / `maxLength` character counts for text integers.
            let len = resolved_st.get_property("length");
            let implicit_len = if rep == "binary" {
                if let XsdType::Simple(st) = st_type {
                    // Standard DFDL implicit binary integer sizes scaled to `bits` or `bytes`.
                    match st {
                        // 8-bit integer types
                        DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => {
                            Some(if units == "bits" { 8 } else { 1 })
                        }
                        // 16-bit integer types
                        DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
                            Some(if units == "bits" { 16 } else { 2 })
                        }
                        // 32-bit integer types
                        DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
                            Some(if units == "bits" { 32 } else { 4 })
                        }
                        // 64-bit and arbitrary-precision integer types
                        DfdlSimpleType::Long
                        | DfdlSimpleType::UnsignedLong
                        | DfdlSimpleType::Decimal
                        | DfdlSimpleType::Integer
                        | DfdlSimpleType::NonNegativeInteger => {
                            Some(if units == "bits" { 64 } else { 8 })
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            } else {
                // For text-encoded prefixes without `dfdl:length`, infer fixed digit/char
                // width from XSD `totalDigits` (preferred) or `maxLength` facets if present.
                simple_type_props
                    .get_property_or_alternative("totalDigits", "maxLength")
                    .and_then(|s| s.parse::<usize>().ok())
            };
            // Recursively resolve a nested `PrefixLengthDescriptor` when this prefix type
            // itself uses `lengthKind="prefixed"` (guaranteed `depth == 0` by guard above).
            // Carry `first_plt_st`'s namespaces so the nested `prefixLengthType` QName resolves.
            let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
            let nested_descriptor: Option<Box<PrefixLengthDescriptor>> = if len_kind == "prefixed" {
                // Clone `resolved_st` and attach `first_plt_st` namespaces for QName lookup.
                let mut nested_props = resolved_st.clone();
                nested_props.add_namespaces(first_plt_st.local_props.in_scope_namespaces())?;
                resolve_prefix_length_descriptor_with_depth(
                    &mut PrefixResolveCtx {
                        missing_property_policy,
                        limits: ctx.limits,
                        schema,
                        resolved_global_format,
                        depth: depth.saturating_add(1),
                        visited_plts: ctx.visited_plts,
                    },
                    elem,
                    &nested_props,
                )?
                .map(Box::new)
            } else {
                None
            };
            // If length is explicitly specified on the simpleType, take it into account for bounds validation.
            let effective_len = if len_kind == "explicit" || len.is_some() {
                // Explicit `dfdl:length` overrides any implicit type width.
                len.map(alloc::string::ToString::to_string)
            } else {
                // Fall back to computed implicit binary width or text `totalDigits`/`maxLength`.
                implicit_len.map(|n| alloc::string::ToString::to_string(&n))
            };
            // Default binary integer encoding is standard two's-complement/unsigned `"binary"`.
            let bin_num_rep = resolved_st
                .get_property("binaryNumberRep")
                .unwrap_or("binary");
            // Validate binary bit-width bounds for fixed-width twos-complement/unsigned
            // binary integers (e.g. `xs:short` must fit in 1..=16 bits). Arbitrary-precision
            // integer types (`Integer`, `NonNegativeInteger`, `Decimal`) yield `(0, 0)` and
            // skip the fixed-width bit cap.
            if rep == "binary" && bin_num_rep == "binary" {
                if let Some(l_str) = effective_len.as_deref() {
                    if let Ok(explicit_len) = l_str.parse::<usize>() {
                        // Convert length to bits (`saturating_mul(8)` for bytes).
                        let bits = if units == "bits" {
                            explicit_len
                        } else {
                            explicit_len.saturating_mul(8)
                        };
                        if let XsdType::Simple(st) = st_type {
                            // Determine allowed inclusive `[min_bits, max_bits]` range per type.
                            let (min_bits, max_bits) = match st {
                                DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => (1, 8),
                                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => (1, 16),
                                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => (1, 32),
                                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => (1, 64),
                                _ => (0, 0),
                            };
                            // `max_bits > 0` selects only fixed-width integer types.
                            if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                                // Reject lengths of 0 bits or widths exceeding the type's bit capacity.
                                let msg = alloc::format!(
                                    "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} (prefixLengthType '{}' on element '{}')",
                                    bits,
                                    min_bits,
                                    max_bits,
                                    st,
                                    plt,
                                    elem.name.local_name
                                );
                                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                            }
                        }
                    }
                }
            } else if rep == "text" {
                // DFDL §12.1: Text prefix length alignment in bits must be an exact multiple
                // of the encoding's character code-unit width (e.g. 16 bits for UTF-16).
                let enc = resolved_st.get_property("encoding").unwrap_or("UTF-8");
                let unit_bits = if enc.trim_start().starts_with('{') {
                    0
                } else {
                    let enc_kind = dfdl_core::encoding::EncodingKind::parse_name(enc)
                        .map_err(dfdl_core::encoding::encoding_error_to_dfdl)?;
                    dfdl_core::encoding::encoding_unit_bits(enc_kind)
                };
                let align_str = resolved_st.get_property("alignment").unwrap_or("1");
                // Non-numeric `"implicit"` alignment safely falls back to 1 unit.
                let align: usize = align_str.parse().unwrap_or(1);
                let align_units = resolved_st
                    .get_property("alignmentUnits")
                    .unwrap_or("bytes");
                // Convert alignment to bits for divisibility comparison against `unit_bits`.
                let align_bits = if align_units == "bits" {
                    align
                } else {
                    align.saturating_mul(8)
                };
                // `unit_bits == 0` disables the divisibility check for variable/unknown widths.
                if unit_bits > 0 && align_bits.checked_rem(unit_bits) != Some(0) {
                    // Emit DFDL §12.1 alignment/encoding mismatch diagnostic.
                    let msg = alloc::format!(
                        "Schema Definition Error: The alignment ({} bits) must be a multiple of the encoding character width ({} bits) for {}",
                        align_bits,
                        unit_bits,
                        enc
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            // Assemble descriptor from the resolved named simpleType property stores.
            build_prefix_length_descriptor_from_store(
                // Unprefixed `prefixLengthType` name
                clean_plt,
                // Direct simpleType chain properties/facets
                simple_type_props,
                // Effective properties including document/global format defaults
                &resolved_st,
                // Resolved primitive XSD integer type
                st_type,
                // Resolved explicit or implicit length literal
                effective_len.as_deref(),
                // Normalized `(representation, lengthUnits, binaryNumberRep)` tuple
                (rep, units, bin_num_rep),
                // Optional nested prefix descriptor when `lengthKind="prefixed"`
                nested_descriptor,
            )
            .map(Some)
        } else {
            // Built-in XSD integer types (e.g. `xs:unsignedInt`) have no named simpleType
            // store and fall back to schema global format defaults.
            build_builtin_prefix_length_descriptor(
                // Unprefixed built-in XSD integer name
                clean_plt,
                // Original QName string for diagnostics
                &plt,
                // Host element local name for diagnostics
                &elem.name.local_name,
                // Host element store for `prefixIncludesPrefixLength` unit check
                effective_elem_props,
                // Global format store for `representation` and `lengthUnits`
                resolved_global_format,
            )
            .map(Some)
        }
    }
}

/// Assembles a [`PrefixLengthDescriptor`] from a resolved named `<xs:simpleType>` definition.
///
/// Extracts representation, length/unit metadata, integer range facets, text padding/formatting
/// options, binary number representation/sign codes, byte/bit ordering, fill byte, and any
/// nested `PrefixLengthDescriptor` into the IR descriptor consumed at parse/unparse time.
///
/// # Arguments
///
/// * `clean_plt` - Unprefixed local name of the `prefixLengthType`.
/// * `simple_type_props` - Merged local properties/facets from the `prefixLengthType`
///   `xs:simpleType` restriction chain (without document/global defaults).
/// * `resolved_st` - Effective `PropertyStore` for the `prefixLengthType` including inherited
///   document/global format defaults.
/// * `st_type` - Resolved base `XsdType::Simple` primitive used to determine signedness.
/// * `effective_len` - Resolved literal length string (explicit `dfdl:length` or computed
///   implicit length) in `units`.
/// * `(rep, units, bin_num_rep)` - Normalized `(representation, lengthUnits, binaryNumberRep)`
///   property strings.
/// * `nested` - Optional nested `PrefixLengthDescriptor` when this prefix type itself has
///   `dfdl:lengthKind="prefixed"`.
///
/// # Returns
///
/// A populated `PrefixLengthDescriptor` ready to attach to the lowered element IR.
///
/// # Field Sourcing
///
/// - **From `simple_type_props`** (direct `prefixLengthType` simpleType chain only):
///   `minInclusive`, `maxInclusive`, `encoding`, `byteOrder`, `bitOrder`.
/// - **From `resolved_st`** (simpleType chain plus inherited document/global defaults):
///   `pad_char` (`textNumberPadCharacter` / legacy `textPadChar`), `textPadKind`,
///   `textNumberJustification`, `textNumberPattern`, `textStandardBase`,
///   `binaryPackedSignCodes`, `fillByte`, and `prefixIncludesPrefixLength`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType`
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text number properties
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary number representations
fn build_prefix_length_descriptor_from_store(
    clean_plt: &str,
    simple_type_props: &PropertyStore,
    resolved_st: &PropertyStore,
    st_type: &XsdType,
    effective_len: Option<&str>,
    (rep, units, bin_num_rep): (&str, &str, &str),
    nested: Option<Box<PrefixLengthDescriptor>>,
) -> DFDLResult<PrefixLengthDescriptor> {
    let invalid_prop = |prop: &str, val: &str| {
        DFDLError::sde(
        dfdl_core::SdeKind::InvalidPropertyValue,
        &alloc::format!(
            "Schema Definition Error: Invalid value '{}' for property '{}' on dfdl:prefixLengthType '{}'",
            val, prop, clean_plt
        ),
    )
    };
    // Parse integer inclusive range facets (when representable as `i64`) for prefix bounds.
    let min_inclusive = simple_type_props
        .get_property("minInclusive")
        .and_then(|s| s.parse::<i64>().ok());
    let max_inclusive = simple_type_props
        .get_property("maxInclusive")
        .and_then(|s| s.parse::<i64>().ok());
    // Decode DFDL character entities (e.g. `%SP;`, `%#x20;`) for text number pad character.
    let pad_char = resolved_st
        .get_property_or_alternative(PropertyKey::TextNumberPadCharacter, "textPadChar")
        .and_then(|s| {
            // Take the first decoded Unicode scalar character as the pad character.
            dfdl_core::properties::decode_dfdl_character_entities(s)
                .chars()
                .next()
        });
    // Map normalized length units and representation strings strictly (`SF-06`).
    let parsed_len = effective_len
        .map(|s| {
            s.trim()
                .parse::<usize>()
                .map_err(|_| invalid_prop("length", s))
        })
        .transpose()?;
    let length_units = match units.trim() {
        "bits" => LengthUnits::Bits,
        "bytes" => LengthUnits::Bytes,
        "characters" => LengthUnits::Characters,
        other => return Err(invalid_prop("lengthUnits", other)),
    };
    let representation = match rep.trim() {
        "text" => Representation::Text,
        "binary" => Representation::Binary,
        other => return Err(invalid_prop("representation", other)),
    };
    // Signedness follows XSD numeric type taxonomy (`unsigned*` and `nonNegativeInteger` -> false).
    let is_signed = matches!(
        st_type,
        XsdType::Simple(
            DfdlSimpleType::Byte
                | DfdlSimpleType::Short
                | DfdlSimpleType::Int
                | DfdlSimpleType::Long
                | DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
        )
    );
    // Keep ignoring dynamic `{...}` expressions (inherited from `<dfdl:format>`), but reject
    // unrecognized static encoding names instead of silently returning `None` (`SF-06`).
    let encoding = simple_type_props
        .get_property("encoding")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| {
            dfdl_core::encoding::EncodingKind::try_parse_name(s)
                .ok_or_else(|| invalid_prop("encoding", s))
        })
        .transpose()?;
    // Parse explicit byte/bit ordering overrides declared on the `prefixLengthType` chain.
    let byte_order = simple_type_props
        .get_property("byteOrder")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| match s.trim() {
            "bigEndian" => Ok(dfdl_core::io::traits::ByteOrder::BigEndian),
            "littleEndian" => Ok(dfdl_core::io::traits::ByteOrder::LittleEndian),
            other => Err(invalid_prop("byteOrder", other)),
        })
        .transpose()?;
    let bit_order = simple_type_props
        .get_property("bitOrder")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| match s.trim() {
            "mostSignificantBitFirst" => {
                Ok(dfdl_core::io::traits::BitOrder::MostSignificantBitFirst)
            }
            "leastSignificantBitFirst" => {
                Ok(dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst)
            }
            other => Err(invalid_prop("bitOrder", other)),
        })
        .transpose()?;
    // Extract text padding and numeric justification settings from the resolved store.
    let text_pad_kind = resolved_st
        .get_property("textPadKind")
        .map(|s| match s.trim() {
            "padChar" => Ok(TextPadKind::PadChar),
            "none" => Ok(TextPadKind::None),
            other => Err(invalid_prop("textPadKind", other)),
        })
        .transpose()?;
    let text_number_justification = resolved_st
        .get_property("textNumberJustification")
        .map(|s| match s.trim() {
            "left" => Ok(TextJustification::Left),
            "right" => Ok(TextJustification::Right),
            "center" => Ok(TextJustification::Center),
            other => Err(invalid_prop("textNumberJustification", other)),
        })
        .transpose()?;
    // Exclude DFDL expression values (`{...}`) from static `textNumberPattern`.
    let text_number_pattern = resolved_st
        .get_property("textNumberPattern")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(String::from);
    // DFDL §13.6 restricts `textStandardBase` to bases 2, 8, 10, and 16.
    let text_standard_base = resolved_st
        .get_property("textStandardBase")
        .map(|s| {
            let base = s
                .trim()
                .parse::<u32>()
                .map_err(|_| invalid_prop("textStandardBase", s))?;
            if matches!(base, 2 | 8 | 10 | 16) {
                Ok(base)
            } else {
                Err(invalid_prop("textStandardBase", s))
            }
        })
        .transpose()?;
    // Map `binaryNumberRep` (DFDL §13.7) strictly.
    let binary_number_rep = match bin_num_rep.trim() {
        "binary" => BinaryNumberRep::Binary,
        "packed" => BinaryNumberRep::Packed,
        "bcd" => BinaryNumberRep::Bcd,
        "ibm4690Packed" => BinaryNumberRep::Ibm4690Packed,
        other => return Err(invalid_prop("binaryNumberRep", other)),
    };
    // Optional sign nibble overrides (`binaryPackedSignCodes`) for packed-decimal prefixes.
    let binary_packed_sign_codes = resolved_st
        .get_property("binaryPackedSignCodes")
        .map(String::from);
    // Parse `dfdl:fillByte`: either a raw byte entity `%#rHH;` or a single decoded char <= 0xFF.
    let fill_byte = resolved_st
        .get_property("fillByte")
        .map(|fb| {
            let trimmed = fb.trim();
            if let Some(hex_digits) = trimmed
                .strip_prefix("%#r")
                .and_then(|rest| rest.strip_suffix(';'))
                .filter(|h| h.len() == 2)
            {
                u8::from_str_radix(hex_digits, 16).map_err(|_| invalid_prop("fillByte", fb))
            } else {
                let decoded = dfdl_core::properties::decode_dfdl_character_entities(fb);
                let mut chars = decoded.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) => {
                        u8::try_from(ch as u32).map_err(|_| invalid_prop("fillByte", fb))
                    }
                    _ => Err(invalid_prop("fillByte", fb)),
                }
            }
        })
        .transpose()?;
    // Text trimming mode (`PadChar` or `None`).
    let text_trim_kind = resolved_st
        .get_property("textTrimKind")
        .map(|s| match s.trim() {
            "padChar" => Ok(dfdl_hir::types::TextTrimKind::PadChar),
            "none" => Ok(dfdl_hir::types::TextTrimKind::None),
            other => Err(invalid_prop("textTrimKind", other)),
        })
        .transpose()?;
    let text_number_check_policy = resolved_st
        .get_property("textNumberCheckPolicy")
        .map(|s| match s.trim() {
            "strict" => Ok(dfdl_hir::types::TextNumberCheckPolicy::Strict),
            "lax" => Ok(dfdl_hir::types::TextNumberCheckPolicy::Lax),
            other => Err(invalid_prop("textNumberCheckPolicy", other)),
        })
        .transpose()?;
    let text_standard_decimal_separator = resolved_st
        .get_property("textStandardDecimalSeparator")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| String::from(s.trim()));
    let text_standard_grouping_separator = resolved_st
        .get_property("textStandardGroupingSeparator")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| String::from(s.trim()));
    let alignment_kind = resolved_st
        .get_property("alignmentKind")
        .map(|s| match s.trim() {
            "automatic" => Ok(dfdl_hir::types::AlignmentKind::Automatic),
            "manual" => Ok(dfdl_hir::types::AlignmentKind::Manual),
            other => Err(invalid_prop("alignmentKind", other)),
        })
        .transpose()?;
    let alignment_bits = resolved_st
        .get_property("alignment")
        .map(|s| {
            let trimmed = s.trim();
            if trimmed == "implicit" {
                Ok(None)
            } else {
                let units_bytes = match resolved_st.get_property("alignmentUnits") {
                    None => true,
                    Some(u) => match u.trim() {
                        "bytes" => true,
                        "bits" => false,
                        other => return Err(invalid_prop("alignmentUnits", other)),
                    },
                };
                let n = trimmed
                    .parse::<usize>()
                    .map_err(|_| invalid_prop("alignment", s))?;
                Ok(Some(if units_bytes { n.saturating_mul(8) } else { n }))
            }
        })
        .transpose()?
        .flatten();
    let prefix_includes_prefix_length = match resolved_st.get_property("prefixIncludesPrefixLength")
    {
        None | Some("no") => false,
        Some("yes") => true,
        Some(other) => return Err(invalid_prop("prefixIncludesPrefixLength", other)),
    };
    // Construct the finalized descriptor.
    Ok(PrefixLengthDescriptor {
        // Local name of the resolved `prefixLengthType`.
        name: String::from(clean_plt),
        // Physical representation (`Binary` or `Text`).
        representation,
        // Resolved explicit or implicit prefix length in `length_units`.
        length: parsed_len,
        // Unit of `length` (`Bytes`, `Bits`, or `Characters`).
        length_units,
        // Optional inclusive lower bound parsed from XSD `minInclusive`.
        min_inclusive,
        // Optional inclusive upper bound parsed from XSD `maxInclusive`.
        max_inclusive,
        // Decoded padding character for text-formatted numeric prefixes.
        pad_char,
        // Whether the underlying XSD integer type accepts negative values.
        is_signed,
        // Static character encoding when literal and supported by `EncodingKind`.
        encoding,
        // Optional endianness override (`BigEndian` / `LittleEndian`).
        byte_order,
        // Optional bit ordering override (`MostSignificantBitFirst` / `LeastSignificantBitFirst`).
        bit_order,
        // Text padding mode (`PadChar` or `None`).
        text_pad_kind,
        text_trim_kind,
        text_number_check_policy,
        text_standard_decimal_separator,
        text_standard_grouping_separator,
        alignment_bits,
        alignment_kind,
        // Text number alignment within padded fields (`Left` / `Right` / `Center`).
        text_number_justification,
        // Static ICU-like number pattern when not a dynamic DFDL expression.
        text_number_pattern,
        // Numeric radix (`2`, `8`, `10`, or `16`) for text numbers.
        text_standard_base,
        // Binary integer encoding (`Binary`, `Packed`, `Bcd`, or `Ibm4690Packed`).
        binary_number_rep,
        // Sign nibble codes for packed decimal binary representations.
        binary_packed_sign_codes,
        // Single-byte fill value for unparsing/alignment gaps.
        fill_byte,
        // Whether this prefix type's own length includes a nested prefix (`depth == 1`).
        prefix_includes_prefix_length,
        // Optional nested prefix descriptor when `lengthKind="prefixed"` recursively.
        nested,
    })
}

/// Assembles a default [`PrefixLengthDescriptor`] for a built-in XSD `prefixLengthType`.
///
/// Used when `dfdl:prefixLengthType` directly names a built-in XML Schema integer type (such as
/// `xs:unsignedByte`, `xs:unsignedShort`, `xs:int`, or `xs:long`) rather than a user-defined
/// `<xs:simpleType>`. Inherits `representation` and `lengthUnits` from `resolved_global_format`
/// and computes the implicit fixed width in bytes or bits.
///
/// # Arguments
///
/// * `clean_plt` - Local name of the built-in XSD integer type (e.g. `"unsignedShort"`).
/// * `plt` - Original raw `dfdl:prefixLengthType` attribute value for diagnostics.
/// * `elem_name` - Local name of the host `<xs:element>` for diagnostics.
/// * `effective_elem_props` - Effective `PropertyStore` of the host element (checked for
///   `prefixIncludesPrefixLength` unit parity).
/// * `resolved_global_format` - Ref-expanded schema `global_format` supplying default
///   `representation` (`"binary"`) and `lengthUnits` (`"bytes"`).
///
/// # Returns
///
/// Returns a `PrefixLengthDescriptor` with default binary/text settings and implicit bit/byte length.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `prefixIncludesPrefixLength="yes"` on the host
/// element and the element's `lengthUnits` differs from `resolved_global_format`'s `lengthUnits`.
///
/// # Built-in Defaults
///
/// - `byte` / `unsignedByte` -> 1 byte (8 bits)
/// - `short` / `unsignedShort` -> 2 bytes (16 bits)
/// - `int` / `unsignedInt` -> 4 bytes (32 bits)
/// - `long` / `unsignedLong` / `integer` / `nonNegativeInteger` -> 8 bytes (64 bits)
///
/// All optional formatting overrides (`encoding`, `byteOrder`, `bitOrder`, text number options,
/// `fillByte`, inclusive bounds, and `nested`) default to `None`, while `binary_number_rep`
/// defaults to `BinaryNumberRep::Binary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType` and `prefixIncludesPrefixLength`
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in integer datatypes
fn build_builtin_prefix_length_descriptor(
    clean_plt: &str,
    plt: &str,
    elem_name: &str,
    effective_elem_props: &PropertyStore,
    resolved_global_format: &PropertyStore,
) -> DFDLResult<PrefixLengthDescriptor> {
    // Map XSD built-in integer types strictly using the shared `try_for_builtin` helper (`SF-06`).
    let builtin_base = PrefixLengthDescriptor::try_for_builtin(clean_plt)?;
    let default_byte_len = builtin_base.length.unwrap_or(2);
    // Inherit representation and length units from schema-wide `resolved_global_format`.
    // Default representation matches `dfdl-hir::properties::resolution::framing` (`"text"`).
    let rep = resolved_global_format
        .get_property("representation")
        .unwrap_or("text");
    let units = resolved_global_format
        .get_property("lengthUnits")
        .unwrap_or("bytes");
    // Enforce DFDL §12.3.4 unit parity when the prefix length counts itself.
    if effective_elem_props.get_property("prefixIncludesPrefixLength") == Some("yes") {
        let elem_units = effective_elem_props
            .get_property("lengthUnits")
            .unwrap_or("bytes");
        if elem_units != units {
            let msg = alloc::format!(
            "Schema Definition Error: When dfdl:prefixIncludesPrefixLength=\"yes\", dfdl:prefixLengthType '{}' must have the same dfdl:lengthUnits as element '{}'",
            plt, elem_name
        );
            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
        }
    }
    // Scale byte width to bits when `lengthUnits="bits"`.
    let len = if units == "bits" {
        default_byte_len.saturating_mul(8)
    } else {
        default_byte_len
    };
    let length_units = match units.trim() {
        "bits" => LengthUnits::Bits,
        "bytes" => LengthUnits::Bytes,
        "characters" => LengthUnits::Characters,
        other => {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                "Schema Definition Error: Invalid lengthUnits '{}' for dfdl:prefixLengthType '{}'",
                other, plt
            ),
            ));
        }
    };
    let representation = match rep.trim() {
        "binary" => Representation::Binary,
        "text" => Representation::Text,
        other => {
            return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &alloc::format!(
                "Schema Definition Error: Invalid representation '{}' for dfdl:prefixLengthType '{}'",
                other, plt
            ),
        ));
        }
    };
    // Derive signedness from the shared built-in descriptor (`SF-06`).
    let is_signed = builtin_base.is_signed;
    // Build default descriptor for built-in XSD integer types with `BinaryNumberRep::Binary`.
    Ok(PrefixLengthDescriptor {
        // Unprefixed XSD built-in type name (e.g. `"unsignedShort"`).
        name: String::from(clean_plt),
        // Inherit representation from `resolved_global_format` (defaults to `Text`).
        representation,
        // Implicit fixed binary width applies only when representation is binary (`AUD-H11`).
        length: (representation == Representation::Binary).then_some(len),
        // Inherited from `resolved_global_format` (defaults to `Bytes`).
        length_units,
        // Built-in types carry no XSD restriction facets.
        min_inclusive: None,
        max_inclusive: None,
        // No custom text padding or encoding overrides on built-in types.
        pad_char: None,
        // Signedness derived from the built-in XSD integer name.
        is_signed,
        // Inherit runtime defaults for encoding, byte/bit order, and text formatting.
        encoding: None,
        byte_order: None,
        bit_order: None,
        text_pad_kind: None,
        text_trim_kind: None,
        text_number_check_policy: None,
        text_standard_decimal_separator: None,
        text_standard_grouping_separator: None,
        alignment_bits: None,
        alignment_kind: None,
        text_number_justification: None,
        text_number_pattern: None,
        text_standard_base: None,
        // Standard two's-complement / unsigned binary representation.
        binary_number_rep: BinaryNumberRep::Binary,
        binary_packed_sign_codes: None,
        fill_byte: None,
        // Built-in prefix types never carry nested prefixes or self-including prefix flags.
        prefix_includes_prefix_length: false,
        nested: None,
    })
}
