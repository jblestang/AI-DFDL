//! DFDL `<dfdl:defineEscapeScheme>` parsing, reference resolution, and conflict validation.
//!
//! This module implements compile-time handling of DFDL escape schemes:
//! parsing `<dfdl:defineEscapeScheme>` top-level annotation blocks into named
//! `PropertyStore` definitions, resolving `dfdl:escapeSchemeRef` QName
//! references onto element property stores, and enforcing static delimiter
//! conflict rules.
//!
//! # Architecture Role
//!
//! - `parse_define_escape_scheme_element` is invoked from `annotations/mod.rs`
//!   and `schema_doc/mod.rs` while scanning `<xs:appinfo>` blocks, populating
//!   the schema's `defined_escape_schemes` registry.
//! - `resolve_escape_scheme_ref` and `validate_escape_delimiter_conflict` are
//!   invoked during element lowering (`lower/element/type_resolution.rs`)
//!   once an element's effective property store and enclosing parent properties
//!   have been assembled.
//!
//! # Key Invariants
//!
//! - Every `<dfdl:defineEscapeScheme>` must declare a non-empty NCName `name`
//!   attribute (no `':'`), contain exactly one `<dfdl:escapeScheme>` child
//!   element, and be unique within its `(target_namespace, local_name)` scope.
//! - Entity-syntax validation errors inside a `<dfdl:defineEscapeScheme>` are
//!   stored as deferred schema errors on the scheme's `PropertyStore` and
//!   surfaced when an element resolves that scheme via `escapeSchemeRef`.
//! - Delimiters (`initiator`, `terminator`, enclosing `separator`) cannot begin
//!   with the scheme's active `escapeCharacter`, `escapeBlockStart`, or
//!   `escapeEscapeCharacter` when both are statically known literals.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL character entities and string literals)
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (DFDL annotation elements and property forms)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:defineEscapeScheme` annotation)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:escapeSchemeRef` and scoping)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape scheme properties and delimiter conflict rules)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (namespace prefix resolution)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:NCName` lexical constraints)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{extract_dfdl_attributes, is_any_dfdl_ns, is_dfdl_ns};
use crate::compiler::SchemaCompiler;

impl SchemaCompiler<'_> {
    /// Parses a `<dfdl:defineEscapeScheme>` annotation element and registers it.
    ///
    /// Consumes XML events from `reader` through the closing
    /// `</dfdl:defineEscapeScheme>` tag, validates the `name` attribute as a
    /// unique `xs:NCName`, extracts properties from the single required
    /// `<dfdl:escapeScheme>` child (both attribute form and `<dfdl:property>`
    /// element form), validates DFDL character entities, and appends the named
    /// `(QName, PropertyStore)` pair to `defined_escape_schemes`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Mutable `XmlReader` positioned immediately after the opening
    ///   `<dfdl:defineEscapeScheme>` `StartElement` event; consumed through its
    ///   matching `EndElement`.
    /// - `attributes`: Attributes declared on `<dfdl:defineEscapeScheme>`.
    /// - `defined_escape_schemes`: Registry of parsed escape schemes in the
    ///   current schema document, checked for `(namespace, local_name)` duplicates.
    /// - `target_namespace`: Target namespace URI of the enclosing schema
    ///   document, or `None` for no-namespace schemas.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` after appending the compiled `(QName, PropertyStore)`
    /// entry to `defined_escape_schemes`. Any invalid DFDL entity syntax inside
    /// the scheme's properties is recorded as a deferred schema error on the
    /// scheme's `PropertyStore` and raised when referenced.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` with `DFDLErrorKind::SchemaDefinition` if:
    /// - disallowed, prefixed, or `dfdl:`-qualified attributes appear on
    ///   `<dfdl:defineEscapeScheme>`;
    /// - `name` is missing, empty, or contains `':'` (not an NCName);
    /// - more than one or zero `<dfdl:escapeScheme>` child elements appear;
    /// - `<dfdl:escapeScheme>` carries `dfdl:`-prefixed attributes or duplicate
    ///   property definitions;
    /// - another escape scheme with the same `(target_namespace, name)` already
    ///   exists in `defined_escape_schemes`.
    ///
    /// Also propagates XML reader errors and `PropertyStore` insertion errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(crate) fn parse_define_escape_scheme_element(
        reader: &mut XmlReader,
        attributes: &[Attribute],
        defined_escape_schemes: &mut Vec<(QName, PropertyStore)>,
        target_namespace: Option<&str>,
    ) -> DFDLResult<()> {
        // Only the unprefixed `name` attribute (plus `xmlns*`/`xml*`) is permitted on `dfdl:defineEscapeScheme`.
        Self::check_allowed_annotation_attrs(attributes, &["name"], "dfdl:defineEscapeScheme")?;
        let name_attr = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "name")
            .map(|a| a.value.trim());
        // Validate that `name` is a non-empty NCName (cannot contain a namespace colon).
        let es_name = match name_attr {
            Some(n) if !n.is_empty() => {
                if n.contains(':') {
                    let msg = alloc::format!(
                        "Schema Definition Error: defineEscapeScheme name '{}' must be an NCName and cannot contain a colon",
                        n
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidEscapeScheme,
                        &msg,
                    ));
                }
                n
            }
            _ => {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidEscapeScheme,
                    "Schema Definition Error: defineEscapeScheme requires a name attribute",
                ));
            }
        };

        // Track parsed scheme properties, child `<dfdl:escapeScheme>` multiplicity,
        // duplicate keys across attribute/element property forms, and XML nesting depth.
        let mut scheme_store = PropertyStore::new();
        let mut escape_scheme_count: usize = 0;
        let mut in_escape_scheme = false;
        let mut es_seen_keys: Vec<String> = Vec::new();
        let mut depth: usize = 1;
        while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: ref sub_attrs,
                    ..
                } => {
                    let sub_local = sub_n.local_name.as_str();
                    if sub_local == "defineEscapeScheme" {
                        // Nested `<dfdl:defineEscapeScheme>` is illegal per DFDL 1.0 §6.2 / §13.2.1 (`AUD-H06`).
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidEscapeScheme,
                            "Schema Definition Error: Nested <dfdl:defineEscapeScheme> is not allowed",
                        ));
                    } else if sub_local == "escapeScheme"
                        && is_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        // DFDL §7.3 allows at most one `<dfdl:escapeScheme>` inside `<dfdl:defineEscapeScheme>`.
                        if escape_scheme_count > 0 {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidEscapeScheme,
                                "Schema Definition Error: <dfdl:defineEscapeScheme> must contain at most one <dfdl:escapeScheme> child element",
                            ));
                        }
                        escape_scheme_count = escape_scheme_count.saturating_add(1);
                        in_escape_scheme = true;
                        // Short-form attributes on `<dfdl:escapeScheme>` must be unprefixed per DFDL §7.2.
                        Self::reject_dfdl_prefixed_attrs(sub_attrs, "dfdl:escapeScheme")?;
                        extract_dfdl_attributes(sub_attrs, &mut scheme_store)?;
                        // DFDL §13.2.1: `<dfdl:escapeScheme>` only permits its 8 escape-scheme properties (`AUD-H10`).
                        for b in scheme_store.bindings() {
                            if !matches!(
                                b.key.as_str(),
                                "escapeKind"
                                    | "escapeCharacter"
                                    | "escapeBlockStart"
                                    | "escapeBlockEnd"
                                    | "escapeEscapeCharacter"
                                    | "escapeCharacterPolicy"
                                    | "extraEscapedCharacters"
                                    | "generateEscapeBlock"
                            ) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Property '{}' is not allowed on <dfdl:escapeScheme>",
                                    b.key
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidEscapeScheme,
                                    &msg,
                                ));
                            }
                            es_seen_keys.push(String::from(b.key.as_str()));
                        }
                    } else if sub_local == "property"
                        && is_any_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                        && in_escape_scheme
                    {
                        // Parse `<dfdl:property name="...">val</dfdl:property>`, rejecting duplicate keys.
                        Self::parse_dfdl_property_element(
                            reader,
                            sub_n,
                            sub_attrs,
                            &mut scheme_store,
                            Some(&mut es_seen_keys),
                            true,
                            None,
                        )?;
                    } else {
                        let msg = alloc::format!(
                            "Schema Definition Error: Unexpected child element '{}' inside <dfdl:defineEscapeScheme>",
                            sub_local
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidEscapeScheme,
                            &msg,
                        ));
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } => {
                    if end_n.local_name == "escapeScheme" && in_escape_scheme {
                        in_escape_scheme = false;
                    } else if end_n.local_name == "defineEscapeScheme" {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }

        // Enforce that `<dfdl:defineEscapeScheme>` contained the required `<dfdl:escapeScheme>` child.
        if escape_scheme_count != 1 {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidEscapeScheme,
                "Schema Definition Error: The content of element 'dfdl:defineEscapeScheme' is not complete. Expected 'dfdl:escapeScheme'",
            ));
        }
        // DFDL §13.2.1: validate ALL properties (both short-form attributes and `<dfdl:property>`
        // child elements) against the 8 normative escape-scheme properties (`AUD-H06`).
        for b in scheme_store.bindings() {
            if !matches!(
                b.key.as_str(),
                "escapeKind"
                    | "escapeCharacter"
                    | "escapeBlockStart"
                    | "escapeBlockEnd"
                    | "escapeEscapeCharacter"
                    | "escapeCharacterPolicy"
                    | "extraEscapedCharacters"
                    | "generateEscapeBlock"
            ) {
                let msg = alloc::format!(
                    "Schema Definition Error: Property '{}' is not allowed on <dfdl:escapeScheme>",
                    b.key
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidEscapeScheme,
                    &msg,
                ));
            }
        }

        // Defer entity validation failures on `scheme_store` so they trigger if and when
        // an element actually resolves this escape scheme via `escapeSchemeRef`.
        if let Err(err) = scheme_store.validate_property_entities() {
            let msg = alloc::format!("{}", err);
            scheme_store.add_deferred_schema_error(&msg);
        }

        // Reject duplicate escape scheme names within the same target namespace.
        if defined_escape_schemes
            .iter()
            .any(|(n, _)| n.local_name == es_name && n.namespace.as_deref() == target_namespace)
        {
            let msg = alloc::format!(
                "Schema Definition Error: More than one definition for escapeScheme {}",
                es_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidEscapeScheme,
                &msg,
            ));
        }
        // Construct the qualified scheme identifier and register its PropertyStore.
        let scheme_qname = match target_namespace {
            Some(ns) => QName::with_namespace(ns, es_name, None),
            None => QName::local(es_name),
        };
        defined_escape_schemes.push((scheme_qname, scheme_store));
        Ok(())
    }

    /// Validates that an element's delimiters do not start with its active escape characters.
    ///
    /// Per DFDL §13.2.1, an element's `initiator`, `terminator`, and enclosing
    /// sequence's `separator` may not begin with the active scheme's
    /// `escapeCharacter` (when `escapeKind="escapeCharacter"`),
    /// `escapeBlockStart` (when `escapeKind="escapeBlock"`), or
    /// `escapeEscapeCharacter`.
    ///
    /// Runtime DFDL expressions (`{...}`) and special character-class entities
    /// (`%NL;`, `%WSP;`, `%WSP*;`, `%WSP+;`, `%ES;`) cannot be checked
    /// statically and are skipped here.
    ///
    /// # Arguments
    ///
    /// - `elem_props`: Effective `PropertyStore` of the element after
    ///   `resolve_escape_scheme_ref` has merged any referenced scheme properties.
    /// - `parent_props`: `PropertyStore` of the enclosing sequence/group supplying
    ///   any `separator` delimiter.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if `escapeSchemeRef` is unset/disabled (`""` or `"{}"`)
    /// or if no whitespace-separated literal alternative in `separator`,
    /// `initiator`, or `terminator` begins with a decoded literal escape prefix.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` if:
    /// - any inspected escape or delimiter property contains an unterminated DFDL
    ///   expression (`{...` without closing `}`);
    /// - any decoded delimiter alternative starts with a decoded escape string
    ///   (`DFDLErrorKind::SchemaDefinition`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    pub(crate) fn validate_escape_delimiter_conflict(
        elem_props: &PropertyStore,
        parent_props: &PropertyStore,
    ) -> DFDLResult<()> {
        // Skip conflict checking when no escape scheme is active (`None`, `""`, or `"{}"`).
        if elem_props
            .get_property("escapeSchemeRef")
            .is_none_or(|s| s.trim().is_empty() || s == "{}")
        {
            return Ok(());
        }
        // Default `escapeKind` to `"escapeCharacter"` if unspecified on the resolved store.
        let kind = elem_props
            .get_property("escapeKind")
            .unwrap_or("escapeCharacter");
        let mut escapes: Vec<String> = Vec::new();
        // Helper closure to extract and entity-decode static literal escape strings.
        let mut collect_escape = |prop_name: &str| -> DFDLResult<()> {
            let Some(c) = elem_props.get_property(prop_name) else {
                return Ok(());
            };
            match dfdl_core::expr::PropertySyntax::parse(c) {
                // Runtime expressions cannot be compared statically at compile time.
                dfdl_core::expr::PropertySyntax::Expression(_) => Ok(()),
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    Err(dfdl_core::expr::PropertySyntax::unterminated_error(u))
                }
                dfdl_core::expr::PropertySyntax::Literal(lit) => {
                    let t = lit.trim();
                    // Skip empty literals and whitespace/empty character-class entities.
                    if !t.is_empty()
                        && !matches!(t, "%NL;" | "%WSP;" | "%WSP*;" | "%WSP+;" | "%ES;")
                    {
                        escapes.push(dfdl_core::expr::properties::decode_dfdl_character_entities(
                            lit,
                        ));
                    }
                    Ok(())
                }
            }
        };
        // Collect the primary escape opener matching `escapeKind`, plus optional escape-escape char.
        if kind == "escapeCharacter" {
            collect_escape("escapeCharacter")?;
        } else if kind == "escapeBlock" {
            collect_escape("escapeBlockStart")?;
        }
        collect_escape("escapeEscapeCharacter")?;
        // Drop entries that decoded to empty strings (e.g., pure `%ES;` variants) so
        // `starts_with("")` never produces false-positive delimiter conflicts.
        escapes.retain(|c| !c.is_empty());
        // Inspect enclosing `separator`, element `initiator`, and element `terminator`.
        for delim in parent_props
            .get_property("separator")
            .into_iter()
            .chain(elem_props.get_property("initiator"))
            .chain(elem_props.get_property("terminator"))
        {
            let delim_lit = match dfdl_core::expr::PropertySyntax::parse(delim) {
                dfdl_core::expr::PropertySyntax::Expression(_) => continue,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(lit) => lit,
            };
            // DFDL delimiter lists are whitespace-separated alternatives; check each one.
            for alt in delim_lit.split_whitespace() {
                let decoded_alt = dfdl_core::expr::properties::decode_dfdl_character_entities(alt);
                if escapes.iter().any(|e| decoded_alt.starts_with(e.as_str())) {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidEscapeScheme,
                        "Schema Definition Error: dfdl:initiator, dfdl:terminator and dfdl:separator may not begin with the dfdl:escapeCharacter, dfdl:escapeBlockStart or dfdl:escapeEscapeCharacter: the escape character cannot be the same as the terminating markup",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Resolves `dfdl:escapeSchemeRef` on `store` and merges the scheme's properties.
    ///
    /// Looks up the referenced escape scheme in `defined_escape_schemes` using
    /// `QNameRef` parsing and the lexical `in_scope_namespaces` attached to
    /// `store`. When found, any missing properties from the referenced scheme
    /// are merged into `store` via `PropertyStore::try_extend`.
    ///
    /// # Arguments
    ///
    /// - `store`: Element `PropertyStore` whose `"escapeSchemeRef"` property (if
    ///   present) is resolved and extended in place with the scheme's properties.
    /// - `defined_escape_schemes`: Registry of `(QName, PropertyStore)` escape
    ///   schemes compiled from `<dfdl:defineEscapeScheme>` annotations.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if `escapeSchemeRef` is absent, empty, `"{}"` (which
    /// explicitly turns off any inherited escape scheme), has an empty local
    /// name after QName parsing, or resolves cleanly and merges into `store`.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` with `DFDLErrorKind::SchemaDefinition` if:
    /// - the resolved escape scheme carries a deferred schema error (e.g., from
    ///   invalid DFDL entities in its definition);
    /// - `escapeSchemeRef` does not match any entry in `defined_escape_schemes`.
    ///
    /// Also propagates errors from `PropertyStore::try_extend`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    pub(crate) fn resolve_escape_scheme_ref(
        &self,
        store: &mut PropertyStore,
        defined_escape_schemes: &[(QName, PropertyStore)],
    ) -> DFDLResult<()> {
        if let Some(es_ref) = store.get_property("escapeSchemeRef").map(String::from) {
            let trimmed = es_ref.trim();
            // Empty string or `"{}"` explicitly disables escape-scheme resolution.
            if trimmed.is_empty() || trimmed == "{}" {
                return Ok(());
            }
            // Split `escapeSchemeRef` into optional namespace/prefix qualifier and local name.
            let qref = dfdl_core::types::QNameRef::parse(trimmed);
            let (target_ns_or_prefix, clean_ref) = (qref.qualifier(), qref.local);

            if clean_ref.trim().is_empty() {
                return Ok(());
            }

            // Match against `defined_escape_schemes` according to QName qualification rules.
            let es_opt = if let Some(p) = target_ns_or_prefix {
                if p.is_empty() {
                    // Explicit empty-namespace qualifier (e.g., `{}name`): match no-namespace schemes.
                    defined_escape_schemes.iter().find(|(n, _)| {
                        n.local_name == clean_ref
                            && (n.namespace.is_none()
                                || n.namespace
                                    .as_ref()
                                    .is_some_and(|ns| ns.as_str().is_empty()))
                    })
                } else {
                    // Prefixed or `{uri}local` reference: resolve lexical prefix via most recent binding.
                    let resolved_uri = store
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(pfx, _)| pfx == p)
                        .map(|(_, uri)| uri.as_str());
                    defined_escape_schemes.iter().find(|(n, _)| {
                        n.local_name == clean_ref
                            && (n.namespace.as_ref().is_some_and(|ns| ns.as_str() == p)
                                || (resolved_uri.is_some()
                                    && n.namespace
                                        .as_ref()
                                        .is_some_and(|ns| Some(ns.as_str()) == resolved_uri)))
                    })
                }
            } else {
                // Unprefixed QName: resolve against the active default `xmlns="..."` binding, if any.
                let default_ns = store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, uri)| uri.as_str());
                defined_escape_schemes.iter().find(|(n, _)| {
                    n.local_name == clean_ref
                        && match default_ns {
                            Some(def_uri) => n
                                .namespace
                                .as_ref()
                                .is_some_and(|ns| ns.as_str() == def_uri),
                            None => {
                                n.namespace.is_none()
                                    || n.namespace
                                        .as_ref()
                                        .is_some_and(|ns| ns.as_str().is_empty())
                            }
                        }
                })
            };

            if let Some((_, es_store)) = es_opt {
                // Surface any deferred validation error recorded when the scheme was defined.
                if let Some(err) = es_store.deferred_schema_errors().first() {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, err));
                }
                // Atomically fill missing escape-scheme properties onto the element store.
                store.try_extend(es_store)?;
            } else {
                let msg = alloc::format!(
                    "Schema Definition Error: Failed to resolve escapeSchemeRef '{}'",
                    es_ref
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidEscapeScheme,
                    &msg,
                ));
            }
        }
        Ok(())
    }
}
