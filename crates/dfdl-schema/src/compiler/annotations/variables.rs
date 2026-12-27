//! DFDL variable definition and binding annotation parsing.
//!
//! This module implements schema-compilation support for the three DFDL
//! variable-related annotation elements inside `<xs:appinfo>`:
//! - `<dfdl:defineVariable>`: top-level or embedded schema variable declarations,
//!   including XSD simple-type resolution, `xs:NCName` scoping to
//!   `targetNamespace`, default values (attribute or body), `external` flag, and
//!   `direction` (`parseOnly` / `unparseOnly` / `both`).
//! - `<dfdl:setVariable>`: statement annotations that assign a literal or DFDL
//!   expression value to an in-scope variable on allowed schema components.
//! - `<dfdl:newVariableInstance>`: scoped variable-shadowing annotations on
//!   `xs:sequence`, `xs:choice`, or `xs:group` (including group references).
//!
//! It also provides shared helpers for dual-form value resolution (attribute vs.
//! element content), variable `QName` resolution against XML reader and
//! `PropertyStore` namespace bindings, and eager Clark-notation canonicalization
//! of QName-valued properties (`escapeSchemeRef`, `ref`).
//!
//! # Architecture & Key Invariants
//! - Called from `compiler::annotations` during `<xs:appinfo>` dispatch and
//!   from `compiler::schema_doc` when finalizing format/simple-type properties.
//! - `<dfdl:defineVariable>` names are `xs:NCName`s bound strictly to the
//!   defining schema's `targetNamespace` (never inheriting default `xmlns`).
//! - Variable defaults/values may be supplied via attribute or non-blank body,
//!   never both; expression defaults have their namespace prefixes validated
//!   eagerly while in-scope XML namespace bindings are available.
//! - Statement annotations enforce component placement and per-location
//!   distinctness, recording recoverable errors in `PropertyStore` as deferred
//!   schema errors for term-level validation (`validate_term_assertions`).
//!
//! # Normative References
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
//! - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091)
//! - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
//! - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, SourceLocation, XmlReader};

use crate::annotation::is_dfdlx_ns;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdType;

use super::COMPONENT_TAGS_WITH_SHORT_FORM;

impl SchemaCompiler<'_> {
    /// Parses a `<dfdl:defineVariable>` annotation element and appends the
    /// resulting `DfdlVariableDef` to `defined_vars`.
    ///
    /// Validates allowed attributes (`name`, `type`, `defaultValue`, `external`,
    /// `direction`, and Daffodil's `dfdlx:direction` extension), rejects any
    /// `dfdl:`-prefixed attributes, reads optional inner element text, validates
    /// expression namespace prefixes inside the default value, resolves the XSD
    /// simple type, and enforces per-schema uniqueness by `(namespace, local_name)`.
    ///
    /// # Arguments
    /// - `reader`: Streaming XML reader positioned right after the
    ///   `<dfdl:defineVariable>` start tag; consumed through its matching end tag.
    /// - `attributes`: Attributes present on `<dfdl:defineVariable>`.
    /// - `xsd_prefixes`: Active XML Schema namespace prefixes (e.g. `xs`, `xsd`)
    ///   used when resolving the variable's `type` QName.
    /// - `defined_vars`: Accumulator receiving validated `DfdlVariableDef` entries
    ///   for the enclosing schema document.
    /// - `target_namespace`: `targetNamespace` of the enclosing `<xs:schema>`, or
    ///   `None` for no-namespace schemas.
    /// - `_store_for_errors`: Enclosing `PropertyStore` (unused here because
    ///   `defineVariable` failures are reported immediately as hard errors).
    ///
    /// # Returns
    /// `Ok(())` after pushing the parsed `DfdlVariableDef` into `defined_vars`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - Any `dfdl:`-prefixed or disallowed attribute is present.
    /// - `external` is not a valid XML Schema boolean (`true`, `1`, `false`, `0`).
    /// - `direction` is not one of `parseOnly`, `unparseOnly`, or `both`.
    /// - Both `defaultValue` attribute and non-whitespace element content exist.
    /// - A default expression references an undeclared namespace prefix.
    /// - `name` is missing, empty, or contains a colon (not an `xs:NCName`).
    /// - `type` does not resolve to an `XsdType::Simple`.
    /// - A variable with the same `(namespace, local_name)` already exists.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(crate) fn parse_define_variable_element(
        &self,
        reader: &mut XmlReader,
        attributes: &[Attribute],
        xsd_prefixes: &[String],
        defined_vars: &mut Vec<crate::xsd_ast::DfdlVariableDef>,
        target_namespace: Option<&str>,
        _store_for_errors: &mut PropertyStore,
    ) -> DFDLResult<()> {
        // DFDL annotation elements forbid `dfdl:`-prefixed attributes on themselves.
        Self::reject_dfdl_prefixed_attrs(attributes, "dfdl:defineVariable")?;
        // Verify every non-namespace attribute is either an allowed unprefixed
        // DFDL attribute or Daffodil's `dfdlx:direction` extension.
        for a in attributes {
            let p = a.name.prefix.unwrap_or("");
            let l = a.name.local_name;
            // Skip XML namespace declarations (`xmlns`, `xmlns:*`) and `xml:*` metadata.
            if p == "xmlns" || l == "xmlns" || p == "xml" {
                continue;
            }
            let is_dfdlx_dir =
                l == "direction" && is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix);
            let is_allowed_unpref = p.is_empty()
                && matches!(
                    l,
                    "name" | "type" | "defaultValue" | "external" | "direction"
                );
            if !is_allowed_unpref && !is_dfdlx_dir {
                let full_name = if p.is_empty() {
                    String::from(l)
                } else {
                    alloc::format!("{}:{}", p, l)
                };
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'dfdl:defineVariable'",
                    full_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                    &msg,
                ));
            }
        }
        // Extract raw attribute values; `type` defaults to `xs:string` per §7.6.
        let name_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim());
        let type_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "type")
            .map(|a| &a.value[..])
            .unwrap_or("xs:string");
        // Preserve `defaultValue` verbatim (untrimmed) so significant whitespace survives.
        let default_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "defaultValue")
            .map(|a| alloc::string::ToString::to_string(&a.value));
        // Parse `external` against the XML Schema xs:boolean lexical space; default false.
        let external = if let Some(ext_attr) = attributes
            .iter()
            .find(|a| a.name.local_name == "external")
            .map(|a| a.value.trim())
        {
            match ext_attr {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => {
                    let msg = alloc::format!(
                        "Schema Definition Error: Invalid boolean value '{}' for attribute 'external' on dfdl:defineVariable",
                        ext_attr
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
        } else {
            false
        };
        // Parse optional `direction` (unprefixed or `dfdlx:`-prefixed); default `Both`.
        let dir_attr = attributes
            .iter()
            .find(|a| {
                a.name.local_name == "direction"
                    && (a.name.prefix.is_none()
                        || is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix))
            })
            .map(|a| &a.value[..]);
        let direction = match dir_attr {
            Some("parseOnly") => dfdl_core::expr::variables::VariableDirection::ParseOnly,
            Some("unparseOnly") => dfdl_core::expr::variables::VariableDirection::UnparseOnly,
            Some("both") => dfdl_core::expr::variables::VariableDirection::Both,
            Some(other) => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid variable direction '{}'",
                    other
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            None => dfdl_core::expr::variables::VariableDirection::Both,
        };
        // Consume element body text and enforce attribute-vs-body mutual exclusion.
        let inner_text = Self::read_annotation_inner_text_static(reader, "defineVariable")?;
        let final_default = Self::resolve_variable_value(
            default_opt.as_deref(),
            &inner_text,
            "Schema Definition Error: Default value of variable was supplied both as attribute and element value",
        )?;
        // Validate any `{...}` DFDL expression QName prefixes while XML bindings are in scope
        // and retain them so default-value evaluation resolves prefixes in imported schemas (`AUD-018`).
        let namespaces: Vec<(String, String)> = reader.in_scope_namespace_bindings();
        if let Some(ref def_str) = final_default {
            dfdl_core::expr::validate_expression_namespaces(def_str, &namespaces)?;
        }
        // Enforce mandatory, non-empty `name` conforming to `xs:NCName` (no colons).
        let Some(var_name) = name_opt.filter(|n| !n.is_empty()) else {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::ExpressionSyntax,
                "Schema Definition Error: dfdl:defineVariable requires a 'name' attribute",
            ));
        };
        if var_name.contains(':') {
            let msg = alloc::format!(
                "Schema Definition Error: defineVariable name '{}' must be an NCName and cannot contain a colon",
                var_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                &msg,
            ));
        }
        // OGF DFDL v1.0 §7.6: dfdl:defineVariable/@name is an xs:NCName scoped to the
        // enclosing schema's targetNamespace (never inherits default xmlns=... attributes).
        let var_qname = match target_namespace {
            Some(ns) if !ns.is_empty() => QName::with_namespace(ns, var_name, None),
            _ => QName::local(var_name),
        };
        // Resolve the `type` QName and require a DFDL-supported simple type
        // (variables cannot hold complex types per §7.6).
        let (st, _) = self.parse_xsd_type_name_in_scope(reader, type_opt, xsd_prefixes);
        let XsdType::Simple(var_type) = st else {
            let msg = alloc::format!(
                "Schema Definition Error: Unsupported or invalid type '{}' for dfdl:defineVariable '{}'",
                type_opt, var_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        };
        // Reject duplicate variable definitions within the same `(namespace, local_name)`.
        if defined_vars.iter().any(|v| {
            v.name.namespace == var_qname.namespace && v.name.local_name == var_qname.local_name
        }) {
            let msg = alloc::format!(
                "Schema Definition Error: Duplicate dfdl:defineVariable '{}'",
                var_qname.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
        // Record the validated variable definition in the schema's variable table.
        defined_vars.push(crate::xsd_ast::DfdlVariableDef {
            name: var_qname,
            var_type,
            default_value: final_default,
            direction,
            external,
            namespaces,
        });
        Ok(())
    }

    /// Resolves a variable default or assignment value supplied either as an
    /// attribute or as element body content, but never both.
    ///
    /// Whitespace-only element content is treated as absent, whereas non-blank
    /// element content preserves `body` verbatim so significant whitespace inside
    /// literal string defaults/values is not stripped.
    ///
    /// # Arguments
    /// - `attr`: Optional value from `@defaultValue` or `@value`.
    /// - `body`: Raw text collected between the annotation's start and end tags.
    /// - `both_msg`: Static `SchemaDefinition` error message emitted when both
    ///   `attr` and non-blank `body` are supplied.
    ///
    /// # Returns
    /// - `Ok(Some(value))` when exactly one source was provided (attribute wins
    ///   when `body` is blank; otherwise `body`).
    /// - `Ok(None)` when neither attribute nor non-blank element content exists.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` with `both_msg` if `attr` is
    /// `Some(_)` and `body.trim()` is non-empty.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091)
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    pub(crate) fn resolve_variable_value(
        attr: Option<&str>,
        body: &str,
        both_msg: &'static str,
    ) -> DFDLResult<Option<String>> {
        // Ignore pure formatting whitespace between annotation tags.
        let body_given = !body.trim().is_empty();
        match (attr, body_given) {
            // Supplying both attribute and element content is always illegal.
            (Some(_), true) => Err(DFDLError::sde_static(
                dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                both_msg,
            )),
            (Some(a), false) => Ok(Some(String::from(a))),
            (None, true) => Ok(Some(String::from(body))),
            (None, false) => Ok(None),
        }
    }

    /// Resolves a raw variable reference (`prefix:local` or unprefixed `local`)
    /// into a namespace-qualified `QName`.
    ///
    /// Prefixed references look up the prefix in the live `XmlReader` scope
    /// first, then fall back to `store`'s recorded `in_scope_namespaces` (taking
    /// the innermost binding via `.rfind`). Unprefixed references use the
    /// reader's active default `xmlns` declaration if present, otherwise `default_ns`,
    /// or `QName::local` when neither exists.
    ///
    /// # Arguments
    /// - `reader`: Active XML reader supplying current namespace bindings.
    /// - `store`: Optional enclosing `PropertyStore` providing fallback prefix
    ///   bindings captured on parent elements.
    /// - `raw`: Raw QName string from `@ref` or variable expression lookup.
    /// - `default_ns`: Fallback namespace URI used for unprefixed names when
    ///   no default `xmlns` binding is active on `reader`.
    ///
    /// # Returns
    /// The resolved `QName` preserving the original lexical prefix when present.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` when `raw` carries a namespace
    /// prefix that is unbound in both `reader` and `store`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091)
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    pub(crate) fn resolve_variable_qname(
        reader: &XmlReader,
        store: Option<&PropertyStore>,
        raw: &str,
        default_ns: Option<&str>,
    ) -> DFDLResult<QName> {
        // Split optional `prefix:local` into prefix and local parts.
        let parsed = QName::parse(raw);
        if let Some(ref pfx) = parsed.prefix {
            // Prefer live XML reader bindings; fall back to `store`'s outer-to-inner
            // list using `.rfind` so the innermost shadowing declaration wins.
            let uri_opt = reader.resolve_prefix(pfx).or_else(|| {
                store.and_then(|s| {
                    s.in_scope_namespaces()
                        .iter()
                        .rfind(|(p, _)| p == pfx)
                        .map(|(_, u)| u.as_str())
                })
            });
            let Some(uri) = uri_opt else {
                return Err(DFDLError::sde(dfdl_core::SdeKind::UndefinedVariable,
                    &alloc::format!(
                        "Schema Definition Error: Undeclared namespace prefix '{}' in variable reference '{}'",
                        pfx, raw
                    ),
                ));
            };
            return Ok(QName::with_namespace(
                uri,
                parsed.local_name.as_str(),
                Some(pfx.as_str()),
            ));
        }
        // Unprefixed references follow the active default `xmlns`, else `default_ns`.
        let resolved_default = reader.resolve_default_ns().or(default_ns);
        if let Some(uri) = resolved_default {
            Ok(QName::with_namespace(uri, parsed.local_name.as_str(), None))
        } else {
            Ok(QName::local(parsed.local_name.as_str()))
        }
    }

    /// Canonicalizes QName-valued DFDL properties (`escapeSchemeRef`, `ref`) in
    /// `store` into Clark notation (`{namespaceURI}localName`).
    ///
    /// Called before the XML reader leaves the element's lexical scope so that
    /// downstream format/escape-scheme resolution does not depend on transient
    /// XML namespace prefix mappings. Values that are blank or already start
    /// with `'{'` are left unchanged; prefixed values whose prefix cannot be
    /// resolved are also left untouched rather than failing eagerly here.
    ///
    /// # Arguments
    /// - `reader`: Active XML reader at the annotation/component scope.
    /// - `store`: `PropertyStore` whose `escapeSchemeRef` and `ref` entries are
    ///   rewritten in place when resolvable.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086)
    pub(crate) fn resolve_qname_properties(
        reader: &XmlReader,
        store: &mut PropertyStore,
    ) -> DFDLResult<()> {
        // Both `escapeSchemeRef` (referencing `<dfdl:defineEscapeScheme>`) and
        // `ref` (referencing `<dfdl:defineFormat>`) carry QNames in schema scope.
        for prop in &["escapeSchemeRef", "ref"] {
            if let Some(val) = store.get_property(prop) {
                // Skip blank values so invalid-empty checks remain intact downstream.
                if val.trim().is_empty() {
                    continue;
                }
                // Only rewrite lexical QNames; skip values already in Clark notation.
                if !val.starts_with('{') {
                    if let Some((prefix, local)) = val.split_once(':') {
                        // Resolve `prefix:local` via reader first, then innermost store binding.
                        let uri_opt = reader.resolve_prefix(prefix).or_else(|| {
                            store
                                .in_scope_namespaces()
                                .iter()
                                .rfind(|(p, _)| p == prefix)
                                .map(|(_, u)| u.as_str())
                        });
                        if let Some(uri) = uri_opt {
                            let clark = alloc::format!("{{{}}}{}", uri, local);
                            // Property is already registered; update its value in place.
                            store.set_property(prop, &clark)?;
                        }
                    } else {
                        // Unprefixed QName uses default `xmlns` if bound, else empty URI `""`.
                        let uri = reader
                            .resolve_default_ns()
                            .or_else(|| {
                                store
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(p, _)| p.is_empty())
                                    .map(|(_, u)| u.as_str())
                            })
                            .unwrap_or("");
                        let clark = alloc::format!("{{{}}}{}", uri, val);
                        store.set_property(prop, &clark)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Parses a `<dfdl:setVariable>` statement annotation inside `<xs:appinfo>`
    /// and records the resolved assignment in `store`.
    ///
    /// Enforces host-component eligibility (`COMPONENT_TAGS_WITH_SHORT_FORM`:
    /// `xs:element`, `xs:sequence`, `xs:choice`, `xs:group`, `xs:simpleType`),
    /// checks allowed attributes (`ref`, `value`), resolves the dual-form value,
    /// qualifies `ref` into a `QName`, guards against duplicate assignments to the
    /// same variable in the same annotation location, and stores the assignment
    /// along with its 1-based source line number.
    ///
    /// # Arguments
    /// - `reader`: Streaming XML reader positioned after `<dfdl:setVariable>`.
    /// - `local`: Local element name (`"setVariable"`), passed to the body reader.
    /// - `attributes`: Attributes on `<dfdl:setVariable>`.
    /// - `location`: Source byte offset of the `<dfdl:setVariable>` start tag.
    /// - `store`: Target `PropertyStore` receiving the assignment and any
    ///   deferred schema errors.
    /// - `component_tag`: Qualified tag name of the enclosing XSD component
    ///   (e.g. `Some("xs:element")`), or `None` if unknown.
    /// - `set_refs`: Per-annotation-block tracker of `(namespace, local_name)`
    ///   pairs already targeted by `<dfdl:setVariable>` at this location.
    ///
    /// # Returns
    /// `Ok(())` when the statement is recorded (possibly with deferred errors
    /// appended to `store` for dual values or duplicate variable targets).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` immediately if:
    /// - `component_tag` is not in `COMPONENT_TAGS_WITH_SHORT_FORM`.
    /// - Disallowed or `dfdl:`-prefixed attributes appear on `<dfdl:setVariable>`.
    /// - `ref` is missing or empty, or uses an undeclared namespace prefix.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091)
    pub(super) fn handle_set_variable_element(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[Attribute],
        location: SourceLocation,
        store: &mut PropertyStore,
        component_tag: Option<&str>,
        set_refs: &mut Vec<(Option<dfdl_core::Namespace>, String)>,
    ) -> DFDLResult<()> {
        // Reject `<dfdl:setVariable>` on schema/complexType/other disallowed components.
        if !component_tag.is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c)) {
            let msg = alloc::format!(
                "Schema Definition Error: dfdl:setVariable is not allowed on {}",
                component_tag.unwrap_or("this component")
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                &msg,
            ));
        }
        // Only unprefixed `ref` and `value` attributes are valid on `dfdl:setVariable`.
        Self::check_allowed_annotation_attrs(attributes, &["ref", "value"], "dfdl:setVariable")?;
        // Trim `ref` for QName lookup, but keep `value` verbatim for string literals.
        let ref_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "ref")
            .map(|a| a.value.trim());
        let val_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "value")
            .map(|a| &a.value[..]);
        // Consume body text and resolve value; defer dual-source errors to term validation.
        let inner_text = Self::read_annotation_inner_text_static(reader, local)?;
        let final_val = match Self::resolve_variable_value(
            val_opt,
            &inner_text,
            "Schema Definition Error: Cannot have both a value attribute and an element value",
        ) {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => {
                store.add_deferred_schema_error(&alloc::format!("{}", e))?;
                String::new()
            }
        };
        // Require a non-empty `ref` and resolve it against in-scope namespaces.
        let Some(r) = ref_opt.filter(|s| !s.is_empty()) else {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: dfdl:setVariable requires a 'ref' attribute",
            ));
        };
        let resolved_r = Self::resolve_variable_qname(reader, Some(store), r, None)?;
        // Enforce distinct variable targets across this block and prior annotations on `store`.
        let key = (resolved_r.namespace.clone(), resolved_r.local_name.clone());
        if set_refs.contains(&key)
            || store
                .set_variables()
                .iter()
                .any(|(qn, _)| qn.namespace == key.0 && qn.local_name == key.1)
        {
            let msg = alloc::format!(
                "Schema Definition Error: Variables set by setVariable must be distinct at the same location: {}",
                resolved_r.local_name
            );
            store.add_deferred_schema_error(&msg)?;
        }
        set_refs.push(key);
        // Preserve 1-based line number for diagnostics and deterministic statement ordering.
        let (line, _) = reader.line_col_at(location.byte_offset);
        store.add_set_variable_qname_with_line(resolved_r, &final_val, Some(line));
        Ok(())
    }

    /// Parses a `<dfdl:newVariableInstance>` statement annotation inside
    /// `<xs:appinfo>` and records the scoped variable instance in `store`.
    ///
    /// Per DFDL 1.0 §7.7.2, `newVariableInstance` is permitted only on
    /// `xs:sequence`, `xs:choice`, and `xs:group` (including group references).
    /// On `xs:schema` or `xs:complexType`, placement violations fail immediately;
    /// on other disallowed components (e.g. `xs:element`), the element subtree
    /// is skipped and the error is deferred on `store`. Also validates allowed
    /// attributes (`ref`, `defaultValue`), dual-form default resolution,
    /// expression namespace prefixes, and scope-level distinctness.
    ///
    /// # Arguments
    /// - `reader`: Streaming XML reader positioned after `<dfdl:newVariableInstance>`.
    /// - `local`: Local element name (`"newVariableInstance"`).
    /// - `attributes`: Attributes on `<dfdl:newVariableInstance>`.
    /// - `location`: Source byte offset of the start tag, mapped to a line number.
    /// - `store`: Target `PropertyStore` receiving the new variable instance and
    ///   any deferred schema errors.
    /// - `component_tag`: Qualified tag name of the enclosing XSD component.
    /// - `nvi_refs`: Per-annotation-block tracker of `(namespace, local_name)`
    ///   pairs already declared via `newVariableInstance` at this scope.
    ///
    /// # Returns
    /// `Ok(())` when handled (including deferred placement, dual-default, or
    /// duplicate-scope errors recorded in `store`).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` immediately if:
    /// - `component_tag` is `Some("xs:schema")` or `Some("xs:complexType")`.
    /// - Disallowed or `dfdl:`-prefixed attributes appear.
    /// - A default expression references an undeclared namespace prefix.
    /// - `ref` is missing, empty, or uses an undeclared namespace prefix.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093)
    pub(super) fn handle_new_variable_instance_element(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[Attribute],
        location: SourceLocation,
        store: &mut PropertyStore,
        component_tag: Option<&str>,
        nvi_refs: &mut Vec<(Option<dfdl_core::Namespace>, String)>,
    ) -> DFDLResult<()> {
        // Restrict `newVariableInstance` to sequence, choice, and group/group-ref hosts.
        if !matches!(
            component_tag,
            Some("xs:sequence") | Some("xs:choice") | Some("xs:group")
        ) {
            let msg = "Schema Definition Error: newVariableInstance may only be used on group reference, sequence or choice";
            // Schema/complexType hosts abort immediately; term hosts defer after skipping body.
            if matches!(component_tag, Some("xs:schema") | Some("xs:complexType")) {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::General, msg));
            }
            Self::skip_element_subtree(reader, local)?;
            store.add_deferred_schema_error(msg)?;
            return Ok(());
        }
        // Only unprefixed `ref` and `defaultValue` attributes are permitted.
        Self::check_allowed_annotation_attrs(
            attributes,
            &["ref", "defaultValue"],
            "dfdl:newVariableInstance",
        )?;
        let ref_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "ref")
            .map(|a| a.value.trim());
        let default_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "defaultValue")
            .map(|a| alloc::string::ToString::to_string(&a.value));
        // Read optional body content and defer dual-supply errors so parsing continues.
        let inner_text = Self::read_annotation_inner_text_static(reader, local)?;
        let final_default = match Self::resolve_variable_value(
            default_opt.as_deref(),
            &inner_text,
            "Schema Definition Error: Default value of variable was supplied both as attribute and element value",
        ) {
            Ok(v) => v,
            Err(e) => {
                store.add_deferred_schema_error(&alloc::format!("{}", e))?;
                None
            }
        };
        // Validate namespace prefixes in any `{...}` default expression before leaving scope.
        if let Some(ref def_str) = final_default {
            dfdl_core::expr::validate_expression_namespaces(
                def_str,
                &reader.in_scope_namespace_bindings(),
            )?;
        }
        // Require a non-empty `ref` and resolve it into a namespace-qualified `QName`.
        let Some(var_name) = ref_opt.filter(|s| !s.is_empty()) else {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::ExpressionSyntax,
                "Schema Definition Error: dfdl:newVariableInstance requires a 'ref' attribute",
            ));
        };
        let var_qname = Self::resolve_variable_qname(reader, Some(store), var_name, None)?;
        // Enforce scope-level uniqueness across `nvi_refs` (same `<xs:appinfo>`) and
        // prior `newVariableInstance` entries already attached to `store`.
        let key = (var_qname.namespace.clone(), var_qname.local_name.clone());
        if nvi_refs.contains(&key)
            || store
                .new_variable_instances()
                .iter()
                .any(|(qn, _)| qn.namespace == key.0 && qn.local_name == key.1)
        {
            let msg = alloc::format!(
                "Schema Definition Error: newVariableInstances must all be distinct within the same scope: {}",
                var_qname.local_name
            );
            store.add_deferred_schema_error(&msg)?;
        }
        nvi_refs.push(key);
        // Attach the 1-based source line number and register the instance on `store`.
        let (line, _) = reader.line_col_at(location.byte_offset);
        store.add_new_variable_instance_qname_with_line(
            var_qname,
            final_default.as_deref(),
            Some(line),
        );
        Ok(())
    }
}
