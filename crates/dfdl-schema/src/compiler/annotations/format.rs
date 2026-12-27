//! DFDL `dfdl:defineFormat` parsing, `dfdl:ref` resolution, and format annotation handling.
//!
//! This module implements the schema-compilation pass for named and inline DFDL
//! format annotations inside `<xs:appinfo>`:
//!
//! - Parsing top-level `<dfdl:defineFormat>` definitions and their single
//!   `<dfdl:format>` child (including `<dfdl:property>` element-form children).
//! - Resolving `ref` chains on `PropertyStore` instances against the accumulated
//!   `defined_formats` registry, with cycle detection and namespace-aware `QName`
//!   lookup.
//! - Processing component-level format annotations (`<dfdl:format>`,
//!   `<dfdl:element>`, `<dfdl:sequence>`, `<dfdl:choice>`, `<dfdl:group>`, and
//!   `<dfdl:simpleType>`) while enforcing DFDL cardinality and form-conflict rules.
//!
//! # Key Invariants
//!
//! - At most one DFDL format annotation element may appear on a single schema
//!   component (`DFDL-7-015R`).
//! - Attributes on DFDL annotation elements must be unprefixed; `dfdl:`-qualified
//!   attributes are rejected on annotation elements (e.g., `<dfdl:format>`).
//! - Format references (`ref`) and `escapeSchemeRef` values are normalized into
//!   Clark-notation `{namespace}local` strings when in-scope namespaces resolve.
//! - Format inheritance (`ref`) cycles are detected via DFS index tracking and
//!   reported with `DFDLErrorCode::CircularDefineFormat`.
//! - On `<xs:schema>`, schema definition errors fail immediately; on non-schema
//!   components, selected diagnostics are recorded as deferred errors on the
//!   `PropertyStore` so downstream validation can surface them in order.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) — DFDL annotation namespaces and syntax.
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — DFDL format annotation elements.
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) — Short, attribute, and element (`dfdl:property`) forms.
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — Named format definitions (`dfdl:defineFormat`).
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) — Format property scoping and `ref` resolution.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{extract_dfdl_attributes, is_any_dfdl_ns, is_dfdl_ns};
use crate::compiler::SchemaCompiler;

use super::COMPONENT_TAGS_WITH_SHORT_FORM;

impl SchemaCompiler<'_> {
    /// Parses a `<dfdl:defineFormat>` annotation element and registers the named format.
    ///
    /// Expects `reader` to be positioned immediately after the `<dfdl:defineFormat>`
    /// `StartElement` event. Validates attributes (`name` required, no `dfdl:`-prefixed
    /// attributes, NCName restriction), consumes the single required `<dfdl:format>`
    /// child and any nested `<dfdl:property>` elements, normalizes QName-valued
    /// properties, and appends `(QName, PropertyStore)` to `defined_formats`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Streaming XML reader positioned right after `<dfdl:defineFormat>`.
    /// - `attributes`: Attributes present on the `<dfdl:defineFormat>` start tag.
    /// - `defined_formats`: Registry of previously compiled named formats, checked for
    ///   duplicates and extended with the parsed `(QName, PropertyStore)`.
    /// - `target_namespace`: Target namespace URI of the enclosing `<xs:schema>`, or
    ///   `None` for no-namespace schemas.
    /// - `validation_errors`: Accumulator for deferred schema validation messages
    ///   collected while validating `<dfdl:format>` attributes.
    ///
    /// # Returns
    ///
    /// `Ok(())` after consuming the matching `</dfdl:defineFormat>` end tag and
    /// registering the format definition.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when:
    /// - Disallowed or `dfdl:`-prefixed attributes appear on `<dfdl:defineFormat>`.
    /// - The `name` attribute is missing, empty, or not an NCName (contains `:`).
    /// - `<dfdl:defineFormat>` does not contain exactly one `<dfdl:format>` child,
    ///   contains a `<dfdl:property>` outside `<dfdl:format>`, or has unexpected elements.
    /// - A duplicate format with the same `(target_namespace, name)` already exists.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:NCName`)
    pub(crate) fn parse_define_format_element(
        reader: &mut XmlReader,
        attributes: &[Attribute],
        defined_formats: &mut Vec<(QName, PropertyStore)>,
        target_namespace: Option<&str>,
        validation_errors: &mut Vec<String>,
    ) -> DFDLResult<()> {
        // Reject any `dfdl:`-prefixed attributes or attributes other than `name` / `xmlns*`.
        let mut disallowed = Vec::new();
        for a in attributes {
            // DFDL annotation elements forbid `dfdl:`-qualified attributes on themselves.
            if is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix) {
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute 'dfdl:{}' is not allowed on DFDL annotation element '<dfdl:defineFormat>'",
                    a.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                    &msg,
                ));
            }
            let pfx = a.name.prefix.unwrap_or("");
            let loc = a.name.local_name;
            if pfx != "xmlns" && loc != "xmlns" && loc != "name" {
                disallowed.push(loc);
            }
        }
        if !disallowed.is_empty() {
            let msg = alloc::format!(
                "Schema Definition Error: The attribute(s) {} are not allowed on 'defineFormat'. Format properties must be defined on a 'format' child element.",
                disallowed.join(", ")
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::MissingRequiredProperty,
                &msg,
            ));
        }
        // Require a non-empty unprefixed `name` attribute conforming to `xs:NCName`.
        let name_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "name")
            .map(|a| a.value.trim());
        let Some(fmt_name) = name_opt.filter(|n| !n.is_empty()) else {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                "Schema Definition Error: Attribute 'name' must appear on element 'dfdl:defineFormat'",
            ));
        };
        if fmt_name.contains(':') {
            let msg = alloc::format!(
                "Schema Definition Error: defineFormat name '{}' must be an NCName and cannot contain a colon",
                fmt_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                &msg,
            ));
        }
        // Initialize the format's PropertyStore with in-scope namespace bindings so
        // `ref` and `escapeSchemeRef` QNames can be resolved accurately.
        let mut fmt_props = PropertyStore::new();
        fmt_props.add_namespaces(&reader.in_scope_namespace_bindings())?;
        // Track the single `<dfdl:format>` child, nesting depth, and duplicate keys.
        let mut format_count: usize = 0;
        let mut in_format = false;
        let mut format_seen_keys: Vec<String> = Vec::new();
        let mut depth: usize = 1;
        while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: ref sub_attrs,
                    ..
                } => {
                    let sub_local = sub_n.local_name.as_str();
                    if sub_local == "defineFormat" {
                        // OGF GFD.240 §7.1: `<dfdl:defineFormat>` cannot be nested inside another.
                        return Err(DFDLError::sde_static(
                            dfdl_core::SdeKind::InvalidAnnotationPlacement,
                            "Schema Definition Error: Nested <dfdl:defineFormat> is not allowed",
                        ));
                    } else if sub_local == "format"
                        && is_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        // Enforce the cardinality rule: at most one `<dfdl:format>` child.
                        if format_count > 0 {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                                "Schema Definition Error: <dfdl:defineFormat> must contain exactly one <dfdl:format> child element",
                            ));
                        }
                        format_count = format_count.saturating_add(1);
                        in_format = true;
                        // Extract attribute-form properties, deferring facet/enum errors for collection.
                        Self::reject_dfdl_prefixed_attrs(sub_attrs, "dfdl:format")?;
                        crate::annotation::extract_dfdl_attributes_collecting(
                            sub_attrs,
                            &mut fmt_props,
                            None,
                            validation_errors,
                            true,
                        )?;
                        // Seed duplicate-key tracking with attributes already seen on `<dfdl:format>`.
                        for b in fmt_props.bindings() {
                            format_seen_keys.push(String::from(b.key.as_str()));
                        }
                        // Merge `<dfdl:format>`-local namespace declarations and resolve QName props.
                        fmt_props.update_namespaces(
                            &reader
                                .try_current_element_namespace_bindings()
                                .map_err(crate::xml_error_to_dfdl)?,
                        )?;
                        Self::resolve_qname_properties(reader, &mut fmt_props)?;
                    } else if sub_local == "property"
                        && is_any_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        // Element-form `<dfdl:property>` is only valid inside `<dfdl:format>`.
                        if !in_format {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                                "Schema Definition Error: <dfdl:property> must appear inside <dfdl:format>, not directly under <dfdl:defineFormat>",
                            ));
                        }
                        // Parse element-form property and error immediately on duplicate keys.
                        Self::parse_dfdl_property_element(
                            reader,
                            sub_n,
                            sub_attrs,
                            &mut fmt_props,
                            Some(&mut format_seen_keys),
                            true,
                            None,
                        )?;
                    } else {
                        // Any other child element inside `<dfdl:defineFormat>` is invalid.
                        let msg = alloc::format!(
                            "Schema Definition Error: Unexpected child element '{}' inside <dfdl:defineFormat>",
                            sub_local
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } => {
                    if end_n.local_name == "format" && in_format {
                        // Resolve QName properties while `<dfdl:format>` local namespaces are still active (`AUD-018`).
                        fmt_props.update_namespaces(
                            &reader
                                .try_current_element_namespace_bindings()
                                .map_err(crate::xml_error_to_dfdl)?,
                        )?;
                        Self::resolve_qname_properties(reader, &mut fmt_props)?;
                        // Leave `<dfdl:format>` scope; subsequent `<dfdl:property>` tags are rejected.
                        in_format = false;
                    } else if end_n.local_name == "defineFormat" {
                        // Merge `<dfdl:defineFormat>` namespace bindings before popping its scope.
                        fmt_props.update_namespaces(
                            &reader
                                .try_current_element_namespace_bindings()
                                .map_err(crate::xml_error_to_dfdl)?,
                        )?;
                        Self::resolve_qname_properties(reader, &mut fmt_props)?;
                        // Exit when the matching `</dfdl:defineFormat>` closes depth 1 -> 0.
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        // Enforce the lower-bound cardinality rule: `<dfdl:format>` child is mandatory.
        if format_count != 1 {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                "Schema Definition Error: <dfdl:defineFormat> must contain exactly one <dfdl:format> child element",
            ));
        }
        // Key the defined format by the enclosing schema's `targetNamespace` (or local).
        let fmt_qname = if let Some(tns) = target_namespace {
            QName::with_namespace(tns, fmt_name, None)
        } else {
            QName::local(fmt_name)
        };
        // Reject duplicate `<dfdl:defineFormat>` names within the same target namespace.
        if defined_formats.iter().any(|(n, _)| n == &fmt_qname) {
            let msg = alloc::format!(
                "Schema Definition Error: More than one definition for {}",
                fmt_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
        defined_formats.push((fmt_qname, fmt_props));
        Ok(())
    }

    /// Recursively resolves any `ref` format inheritance chain on `store`.
    ///
    /// Thin entry point around `resolve_ref_formats_bounded` that initializes an empty
    /// cycle-detection stack. Referenced format properties from `defined_formats` fill
    /// only keys not already defined locally on `store`.
    ///
    /// # Arguments
    ///
    /// - `store`: Target `PropertyStore` whose `ref` property (if present) is expanded
    ///   in place with inherited properties.
    /// - `defined_formats`: Slice of compiled `(QName, PropertyStore)` named formats
    ///   available for lookup.
    ///
    /// # Returns
    ///
    /// `Ok(())` if `store` has no `ref` property or its entire inheritance chain resolves
    /// without cycles or missing targets.
    ///
    /// # Errors
    ///
    /// Propagates `DFDLErrorKind::SchemaDefinition` on missing target formats, circular
    /// `defineFormat` chains (`DFDLErrorCode::CircularDefineFormat`), or store merge failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub(crate) fn resolve_ref_formats(
        &self,
        store: &mut PropertyStore,
        defined_formats: &[(QName, PropertyStore)],
    ) -> DFDLResult<()> {
        // Initialize the active DFS path of `defined_formats` indices for cycle checks.
        let mut visited = Vec::new();
        self.resolve_ref_formats_bounded(store, defined_formats, &mut visited)
    }

    /// Recursively resolves a `ref` format reference with bounded cycle detection.
    ///
    /// Looks up `store`'s `ref` value (supporting Clark `{ns}local`, prefixed `p:local`,
    /// and unprefixed `local` syntax) inside `defined_formats`. When found, recursively
    /// resolves the referenced format's own `ref` chain using `visited_indices` as an
    /// active DFS stack, then merges non-overridden properties into `store` via
    /// `PropertyStore::try_extend`.
    ///
    /// # Arguments
    ///
    /// - `store`: `PropertyStore` whose `ref` property (if any) is resolved and extended.
    /// - `defined_formats`: Slice of `(QName, PropertyStore)` pairs representing all
    ///   compiled `<dfdl:defineFormat>` definitions in scope.
    /// - `visited_indices`: Stack of indices into `defined_formats` along the current
    ///   recursion path; pushed before recursing and popped on return so diamond DAGs
    ///   are permitted while true cycles fail.
    ///
    /// # Returns
    ///
    /// `Ok(())` when no `ref` exists or when the referenced format chain resolves and
    /// merges cleanly.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition`:
    /// - With `DFDLErrorCode::CircularDefineFormat` if `idx` is already in `visited_indices`.
    /// - If the referenced `defineFormat` `QName` is not found in `defined_formats`.
    /// - If merging the resolved properties via `PropertyStore::try_extend` fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub(crate) fn resolve_ref_formats_bounded(
        &self,
        store: &mut PropertyStore,
        defined_formats: &[(QName, PropertyStore)],
        visited_indices: &mut Vec<usize>,
    ) -> DFDLResult<()> {
        // Only resolve when the `store` carries an explicit `ref` property.
        if let Some(ref_name) = store.get_property("ref").map(String::from) {
            // Split `ref` into optional Clark namespace / lexical prefix and local name.
            let qref = dfdl_core::types::QNameRef::parse(&ref_name);
            let (target_ns_or_prefix, clean_ref) = (qref.qualifier(), qref.local);
            // Match target format using explicit qualifier, prefix mapping, or default namespace.
            let fmt_opt = if let Some(p) = target_ns_or_prefix {
                if p.is_empty() {
                    // Explicit empty Clark namespace `{}` selects a no-namespace `defineFormat`.
                    defined_formats.iter().enumerate().find(|(_, (n, _))| {
                        n.local_name == clean_ref
                            && (n.namespace.is_none()
                                || n.namespace.as_ref().map(|ns| ns.as_str()) == Some(""))
                    })
                } else {
                    // Non-empty qualifier may be a lexical prefix or an already-resolved namespace URI.
                    let resolved_uri = store
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(pfx, _)| pfx == p)
                        .map(|(_, uri)| uri.as_str());
                    defined_formats.iter().enumerate().find(|(_, (n, _))| {
                        n.local_name == clean_ref
                            && (n.prefix.as_deref() == Some(p)
                                || n.namespace
                                    .as_ref()
                                    .map(|ns| ns.as_str() == p)
                                    .unwrap_or(false)
                                || (resolved_uri.is_some()
                                    && n.namespace.as_ref().map(|ns| ns.as_str()) == resolved_uri))
                    })
                }
            } else {
                // Unprefixed `ref`: resolve against the in-scope default `xmlns="..."`, or no-namespace.
                let default_ns = store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, uri)| uri.as_str());
                defined_formats.iter().enumerate().find(|(_, (n, _))| {
                    n.local_name == clean_ref
                        && match default_ns {
                            Some(def_uri) => {
                                n.namespace.as_ref().map(|ns| ns.as_str()) == Some(def_uri)
                            }
                            None => {
                                n.namespace.is_none()
                                    || n.namespace.as_ref().map(|ns| ns.as_str()) == Some("")
                            }
                        }
                })
            };
            if let Some((idx, (_, fmt_store))) = fmt_opt {
                // Abort if `idx` is already active on the DFS stack (circular `ref` chain).
                if visited_indices.contains(&idx) {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::CircularDefineFormat,
                        &alloc::format!(
                            "Schema Definition Error: Circular dfdl:defineFormat reference cycle involving '{}'",
                            ref_name
                        ),
                    )
                    .with_code(dfdl_core::DFDLErrorCode::CircularDefineFormat));
                }
                // Push `idx`, recursively expand transitive `ref`s on a clone, then pop `idx`
                // and merge only missing properties into `store` (local properties win).
                visited_indices.push(idx);
                let mut resolved_fmt = fmt_store.clone();
                self.resolve_ref_formats_bounded(
                    &mut resolved_fmt,
                    defined_formats,
                    visited_indices,
                )?;
                visited_indices.pop();
                store.try_extend(&resolved_fmt)?;
            } else {
                // Format the resolved namespace URI (or raw prefix) for the missing-format error.
                let ns_display = if let Some(p) = target_ns_or_prefix {
                    if let Some((_, uri)) =
                        store.in_scope_namespaces().iter().find(|(pfx, _)| pfx == p)
                    {
                        uri.as_str()
                    } else {
                        p
                    }
                } else {
                    ""
                };
                let msg = alloc::format!(
                    "Schema Definition Error: defineFormat {{{}}}{} not found",
                    ns_display,
                    clean_ref
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::UnresolvedComponent,
                    &msg,
                ));
            }
        }
        Ok(())
    }

    /// Processes a single DFDL format annotation element inside an `<xs:appinfo>` container.
    ///
    /// Handles `<dfdl:format>`, `<dfdl:element>`, `<dfdl:sequence>`, `<dfdl:choice>`,
    /// `<dfdl:group>`, and `<dfdl:simpleType>`. Enforces the single-format-annotation
    /// rule (`DFDL-7-015R`), rejects `dfdl:`-prefixed attributes on annotation elements,
    /// detects duplicate properties within `<dfdl:format>`, checks for short-form vs
    /// long-form property conflicts (including `ref`) on components that permit short
    /// form, extracts attributes into `store`, and normalizes QName-valued properties.
    ///
    /// # Arguments
    ///
    /// - `reader`: Streaming XML reader positioned right after the annotation's start tag
    ///   (used to skip excess annotation subtrees and resolve QName prefixes).
    /// - `local`: Local element name of the DFDL annotation (e.g., `"format"`, `"element"`).
    /// - `attributes`: Attributes on the annotation element's start tag.
    /// - `store`: Enclosing component's `PropertyStore`, already populated with any
    ///   short-form attributes from the XSD element itself.
    /// - `component_tag`: Qualified tag name of the enclosing XSD component (e.g.,
    ///   `Some("xs:schema")`, `Some("xs:element")`), or `None` when unknown.
    /// - `state`: Mutable container tracking state bundled in `FormatAnnotationState`.
    ///
    /// # Returns
    ///
    /// `Ok(())` on success or when a non-`xs:schema` violation is recorded as a
    /// deferred schema error on `store`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` immediately when:
    /// - A `dfdl:`-prefixed attribute is used on the annotation element.
    /// - A duplicate format annotation or duplicate `<dfdl:format>` property occurs on
    ///   `<xs:schema>`.
    /// - Attribute extraction (`extract_dfdl_attributes`) or subtree skipping fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
    pub(super) fn handle_format_annotation_element(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[Attribute],
        store: &mut PropertyStore,
        component_tag: Option<&str>,
        state: &mut FormatAnnotationState<'_>,
    ) -> DFDLResult<()> {
        // Enforce DFDL-7-015R: at most one format annotation per schema component.
        if *state.has_format_annotation {
            let msg = alloc::format!(
                "Schema Definition Error: At most one DFDL format annotation is allowed on '{}' (DFDL-7-015R)",
                component_tag.unwrap_or("component")
            );
            // Fail fast on `<xs:schema>`; on other components skip subtree and defer error.
            if component_tag == Some("xs:schema") {
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            Self::skip_element_subtree(reader, local)?;
            store.add_deferred_schema_error(&msg)?;
            return Ok(());
        }
        // Record that a format annotation is active and reset per-`<dfdl:format>` key list.
        *state.has_format_annotation = true;
        *state.enclosing_annotation = Some(String::from(local));
        if local == "format" {
            state.format_local_keys.clear();
        }
        // Reject `dfdl:`-qualified attributes directly on `<dfdl:format>` / `<dfdl:element>` etc.
        Self::reject_dfdl_prefixed_attrs(attributes, &alloc::format!("dfdl:{}", local))?;
        let is_component_with_short_form =
            component_tag.is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c));
        // Validate every non-`xmlns` attribute for duplicate `<dfdl:format>` keys and
        // short-form vs long-form conflicts on `store`.
        for a in attributes {
            let attr_local = a.name.local_name;
            if local == "format"
                && attr_local != "ref"
                && a.name.prefix != Some("xmlns")
                && attr_local != "xmlns"
            {
                if state.format_local_keys.iter().any(|k| k == attr_local) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Property '{}' is defined more than once in the same format annotation",
                        attr_local
                    );
                    if component_tag == Some("xs:schema") {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    }
                    store.add_deferred_schema_error(&msg)?;
                } else {
                    state.format_local_keys.push(String::from(attr_local));
                }
            }
            // If `store` already holds `attr_local` from short-form XSD attributes, flag conflict.
            if is_component_with_short_form
                && attr_local != "ref"
                && a.name.prefix != Some("xmlns")
                && attr_local != "xmlns"
                && store.get_property(attr_local).is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Property '{}' is defined in both short and long form on component '{}'",
                    attr_local, component_tag.unwrap_or("")
                );
                store.add_deferred_schema_error(&msg)?;
            }
        }
        // Separately check `ref` conflict between component annotation attribute and short-form `dfdl:ref`.
        if matches!(
            local,
            "element" | "sequence" | "choice" | "group" | "simpleType"
        ) {
            let has_long_ref = attributes.iter().any(|a| {
                (is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix)
                    || (a.name.namespace.is_none() && a.name.prefix.unwrap_or("").is_empty()))
                    && a.name.local_name == "ref"
            });
            if has_long_ref && store.get_property("ref").is_some() {
                store.add_deferred_schema_error(
                    "Schema Definition Error: Both long form and short form ref attribute found",
                )?;
            }
        }
        // Extract annotation attributes into `store` and expand QName-valued properties.
        extract_dfdl_attributes(attributes, store)?;
        Self::resolve_qname_properties(reader, store)?;
        Ok(())
    }
}

/// Mutable tracking state threaded across format annotation elements within a single
/// `<xs:annotation>` / `<xs:appinfo>` container.
///
/// Bundled into a struct so `handle_format_annotation_element` remains compact while
/// preserving caller-owned state across sibling elements in the annotation parser loop.
pub(super) struct FormatAnnotationState<'a> {
    /// Set to `true` once a format annotation element (`<dfdl:format>`, `<dfdl:element>`,
    /// etc.) has been encountered on the current component to enforce `DFDL-7-015R`.
    pub has_format_annotation: &'a mut bool,
    /// Local tag name of the active enclosing format annotation (used by `<dfdl:property>`
    /// handling in the parent loop to validate nesting and conflict checks).
    pub enclosing_annotation: &'a mut Option<String>,
    /// Property keys already seen on the current `<dfdl:format>` element, used to detect
    /// duplicate definitions across attribute form and child `<dfdl:property>` elements.
    pub format_local_keys: &'a mut Vec<String>,
}
