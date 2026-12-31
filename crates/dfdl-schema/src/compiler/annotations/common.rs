//! Shared stateless helpers for DFDL annotation parsing and validation.
//!
//! Leaf module inside `compiler::annotations` with zero dependencies on sibling
//! annotation submodules (`assertions`, `escape_scheme`, `format`, `variables`)
//! or on `SchemaCompiler`, keeping the annotation submodule graph strictly acyclic.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{is_daf_ns, is_dfdl_ns, is_dfdlx_ns, validate_known_property_name};

/// Qualified XSD component tag names that support short-form DFDL attributes
/// (`dfdl:*` directly on the XSD element) as well as `<dfdl:assert>` and
/// `<dfdl:discriminator>` child annotations.
///
/// Used both to validate assertion/discriminator host placement in
/// `parse_annotation_container` and to trigger short-form vs. element-form
/// conflict checks (`<dfdl:property>` / `<dfdl:element>` / `<dfdl:sequence>`
/// duplicating an attribute already set on the host XSD tag).
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) —
///   Short-form vs. long-form property syntax on XSD components
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) —
///   Valid host components for `dfdl:assert` and `dfdl:discriminator`
pub(super) const COMPONENT_TAGS_WITH_SHORT_FORM: &[&str] = &[
    "xs:element",
    "xs:sequence",
    "xs:choice",
    "xs:group",
    "xs:simpleType",
];


/// Validates term-level assertion, discriminator, variable-instance, and
/// deferred annotation invariants accumulated in `props`.
///
/// Called after all short-form attributes and `<xs:annotation>` children on
/// a schema term have been collected into `props`. Performs cross-statement
/// consistency checks that cannot be evaluated while individual annotation
/// elements are still streaming.
///
/// # Arguments
///
/// * `props` - The compiled `PropertyStore` for a single schema component
///   (element, sequence, choice, group, or simpleType).
///
/// # Returns
///
/// Returns `Ok(())` when all assertions, discriminators, and variable
/// bindings on the component satisfy DFDL static constraints.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - Any deferred schema error was recorded during annotation parsing.
/// - The component declares both a `<dfdl:assert>` and a `<dfdl:discriminator>`.
/// - The component declares more than one `<dfdl:discriminator>`.
/// - Any `<dfdl:assert>` or `<dfdl:discriminator>` uses `testKind="pattern"`
///   with a whitespace-only or empty `testPattern`.
/// - A `<dfdl:newVariableInstance>` with a `defaultValue` shares the same
///   variable QName `(namespace, local_name)` as a `<dfdl:setVariable>` on
///   the same component (disallowed due to unparse forward-reference races).
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) —
///   Mutual exclusion of `assert` and `discriminator`, single discriminator
///   per component, and `testKind="pattern"` requirements
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) —
///   Interaction between `newVariableInstance` and `setVariable`
pub(crate) fn validate_term_assertions(props: &PropertyStore) -> DFDLResult<()> {
    // Surface the earliest deferred annotation error (e.g., duplicate
    // property or invalid placement recorded on a non-schema component).
    if let Some(err) = props.deferred_schema_errors().first() {
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidAnnotationPlacement,
            err,
        ));
    }
    // DFDL §7.3 forbids combining assertions and discriminators on the same
    // schema component; check both structured counts and legacy property form.
    if props.has_asserts()
        && (props.discriminator_count > 0 || props.get_property("discriminator").is_some())
    {
        let msg = "Schema Definition Error: A component cannot have both a discriminator and an assert statement.";
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::IncompatiblePropertyForType,
            msg,
        ));
    }
    // At most one discriminator statement is permitted per component.
    if props.discriminator_count > 1 {
        let msg = "Schema Definition Error: A component cannot have more than one discriminator statement.";
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::IncompatiblePropertyForType,
            msg,
        ));
    }
    // Every pattern-based assert must supply a non-empty regular expression.
    for assert in props.asserts() {
        if assert.test_kind == dfdl_hir::types::TestKind::Pattern
            && assert.test_expr.trim().is_empty()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidRegex,
                "Schema Definition Error: The attribute testPattern must not be empty for testKind='pattern'",
            ));
        }
    }
    // Mirror the non-empty pattern check when a discriminator was stored in
    // property-map representation (`discriminator` + `discriminatorTestKind`).
    if let Some(disc) = props.get_property("discriminator") {
        if props.get_property("discriminatorTestKind") == Some("pattern")
            && disc.trim().is_empty()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                "Schema Definition Error: The attribute testPattern must not be empty for testKind='pattern'",
            ));
        }
    }
    // Reject `newVariableInstance/@defaultValue` paired with `setVariable`
    // for the same variable QName, which causes an unparse race condition.
    for (nvi_qname, def_val) in props.new_variable_instances() {
        if def_val.is_some()
            && props.set_variables().iter().any(|(sv_qname, _)| {
                sv_qname.namespace == nvi_qname.namespace
                    && sv_qname.local_name == nvi_qname.local_name
            })
        {
            let msg = alloc::format!(
                "Schema Definition Error: In the unparse direction, a default value cannot be used on newVariableInstance in combination with setVariable as it creates a race condition with forward referencing expression for variable '{}'",
                nvi_qname.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                &msg,
            ));
        }
    }
    Ok(())
}

/// Reads the text and CDATA content of an annotation element up to its
/// closing tag or the start of an unexpected child event.
///
/// Designed to be called immediately after consuming the `StartElement` of
/// a leaf or mixed-content annotation element (such as `<dfdl:property>`,
/// `<dfdl:assert>`, `<dfdl:setVariable>`, `<dfdl:defineVariable>`, or
/// `<dfdl:newVariableInstance>`).
///
/// # Arguments
///
/// * `reader` - Streaming XML event reader positioned just inside `target_tag`.
/// * `target_tag` - Local name of the enclosing annotation element whose
///   matching `EndElement` terminates reading.
///
/// # Whitespace & Tag Semantics
///
/// - For `target_tag != "property"`, multiline `Text` chunks containing
///   `\n` or `\r` are trimmed (`str::trim`) to strip XML indentation around
///   expressions, while single-line text and `CData` sections preserve
///   significant leading/trailing whitespace (e.g., delimiters or literals).
/// - For `target_tag == "property"`, text is always appended verbatim because
///   DFDL string properties (such as `separator` or `textStringPadCharacter`)
///   may intentionally contain newlines or whitespace.
/// - Treats `defineVariable` and `newVariableInstance` end tags
///   interchangeably to tolerate paired helper calls sharing this reader.
/// - If a non-text event (such as a nested `StartElement` or mismatched
///   `EndElement`) is encountered before `target_tag` closes, the event is
///   pushed back onto `reader` so the caller can parse or close it.
///
/// # Errors
///
/// Propagates any XML tokenization error returned by `XmlReader::next_event`.
pub(crate) fn read_annotation_inner_text_static(
    reader: &mut XmlReader,
    target_tag: &str,
) -> DFDLResult<String> {
    let mut inner_text = String::new();
    while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
        match sub_ev {
            XmlEvent::Text { content, .. } => {
                // Trim indentation-wrapped multiline expressions outside `<dfdl:property>`,
                // but keep single-line whitespace and all `<dfdl:property>` text intact.
                if target_tag != "property"
                    && (content.contains('\n') || content.contains('\r'))
                {
                    inner_text.push_str(content.trim());
                } else {
                    inner_text.push_str(content.as_ref());
                }
            }
            XmlEvent::CData { content, .. } => {
                // CDATA sections always preserve exact literal characters.
                inner_text.push_str(content.as_ref());
            }
            XmlEvent::Comment { .. } | XmlEvent::ProcessingInstruction { .. } => {
                // Skip XML comments and processing instructions inside DFDL annotations
                // so embedded annotations do not prematurely truncate expression/property text.
                continue;
            }
            XmlEvent::EndElement {
                name: ref end_n, ..
            } if end_n.local_name == target_tag
                || (target_tag == "defineVariable"
                    && end_n.local_name == "newVariableInstance")
                || (target_tag == "newVariableInstance"
                    && end_n.local_name == "defineVariable") =>
            {
                // Reached the matching closing tag; consume it and stop.
                break;
            }
            other => {
                // Preserve unexpected child start/end events for the caller's loop.
                reader.push_back(other);
                break;
            }
        }
    }
    Ok(inner_text)
}

/// Skips an entire XML element subtree starting immediately after its
/// opening `StartElement` event.
///
/// Tracks element nesting depth starting at `1` so balanced nested tags
/// are consumed completely until the matching `EndElement` brings depth
/// back to `0` (or the stream reaches EOF). Used to ignore `<xs:documentation>`,
/// non-DFDL `<xs:appinfo>` blocks, and invalid annotation subtrees whose
/// diagnostics are deferred.
///
/// # Arguments
///
/// * `reader` - Streaming XML event reader positioned right after the
///   opening `StartElement` of the subtree to discard.
/// * `_tag_local` - Local tag name of the skipped element (retained for
///   call-site readability and potential diagnostics).
///
/// # Errors
///
/// Propagates any XML reader error encountered while draining events.
pub(crate) fn skip_element_subtree(reader: &mut XmlReader, _tag_local: &str) -> DFDLResult<()> {
    // Depth begins at 1 because the caller has already consumed the root `StartElement`.
    let mut depth: usize = 1;
    while depth > 0 {
        match crate::compiler::next_schema_event(reader)? {
            Some(XmlEvent::StartElement { .. }) => {
                depth = depth.saturating_add(1);
            }
            Some(XmlEvent::EndElement { .. }) => {
                depth = depth.saturating_sub(1);
            }
            None => break,
            _ => {}
        }
    }
    Ok(())
}

/// Evaluates `<xs:appinfo source="...">` to decide whether its children are
/// DFDL annotations, recording metadata warnings when `source` is missing
/// or non-standard.
///
/// # Arguments
///
/// * `attributes` - Attributes present on the `<xs:appinfo>` element.
/// * `store` - Target `PropertyStore` whose metadata flags record missing
///   or deprecated `source` URI warnings.
///
/// # Returns
///
/// - `true` for the normative URI `"http://www.ogf.org/dfdl/"` and legacy
///   draft URI `"http://www.dfdl.org/7793"` without warning.
/// - `true` for `"http://www.ogf.org/dfdl/dfdl-1.0/"` after recording
///   `appinfo_source_warning` so schema compilers can emit a deprecation
///   warning while still compiling the annotations.
/// - `false` for any other `source` value (recording `appinfo_source_warning`
///   if the string contains `"dfdl"`, indicating a likely typo) or when
///   `source` is absent (setting `appinfo_missing_source_warning = true`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) —
///   Standard XML Schema Annotation Mechanism
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) —
///   Required `source="http://www.ogf.org/dfdl/"` attribute on `<xs:appinfo>`
pub(crate) fn appinfo_source_is_dfdl(
    attributes: &[Attribute],
    store: &mut PropertyStore,
) -> bool {
    // Only an unprefixed `source` attribute is defined by XML Schema `<xs:appinfo>`.
    let source_opt = attributes
        .iter()
        .find(|a| a.name.prefix.is_none() && a.name.local_name == "source")
        .map(|a| &a.value[..]);
    match source_opt {
        Some("http://www.ogf.org/dfdl/") | Some("http://www.dfdl.org/7793") => true,
        Some("http://www.ogf.org/dfdl/dfdl-1.0/") => {
            // Accept the older OGF draft URI for compatibility, but flag a warning.
            store.meta_mut().appinfo_source_warning =
                Some(String::from("http://www.ogf.org/dfdl/dfdl-1.0/"));
            true
        }
        Some(src) => {
            // Flag suspicious `dfdl`-containing URIs (common typos) while skipping.
            if src.contains("dfdl") {
                store.meta_mut().appinfo_source_warning = Some(String::from(src));
            }
            false
        }
        None => {
            // `<xs:appinfo>` without `source` is ignored per §7.1, with a warning recorded.
            store.meta_mut().appinfo_missing_source_warning = true;
            false
        }
    }
}

/// Rejects any `dfdl:`-namespace-qualified attribute appearing on a DFDL
/// annotation element.
///
/// In DFDL long/attribute form, properties placed on a `<dfdl:...>`
/// annotation element itself must be **unqualified** (no `dfdl:` prefix),
/// whereas `dfdl:` prefixes are reserved for short-form attributes on XSD
/// components.
///
/// # Arguments
///
/// * `attributes` - Attribute slice of the DFDL annotation element.
/// * `elem_label` - Display tag name (e.g., `"dfdl:property"`, `"dfdl:format"`)
///   interpolated into the error diagnostic.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on the first attribute whose
/// namespace or prefix resolves to the DFDL namespace.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) —
///   DFDL Namespace Usage
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) —
///   Unqualified Attributes on DFDL Annotation Elements
pub(crate) fn reject_dfdl_prefixed_attrs(
    attributes: &[Attribute],
    elem_label: &str,
) -> DFDLResult<()> {
    for a in attributes {
        if is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix) {
            let msg = alloc::format!(
                "Schema Definition Error: Attribute 'dfdl:{}' is not allowed on DFDL annotation element '<{}>'",
                a.name.local_name, elem_label
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                &msg,
            ));
        }
    }
    Ok(())
}

/// Validates that every attribute on a DFDL annotation element is either an
/// XML/namespace declaration (`xmlns`, `xmlns:*`, `xml:*`) or an unprefixed
/// attribute name listed in `allowed`.
///
/// First invokes `reject_dfdl_prefixed_attrs` so `dfdl:`-qualified misuse
/// produces its dedicated diagnostic before falling through to the general
/// attribute allowlist check.
///
/// # Arguments
///
/// * `attributes` - Attributes present on the annotation element.
/// * `allowed` - Whitelist of permitted unprefixed local attribute names.
/// * `elem_label` - Element label used in error messages (e.g., `"dfdl:property"`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a `dfdl:`-prefixed attribute,
/// any other prefixed non-XML attribute, or an unlisted unprefixed attribute
/// is present.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) —
///   Strict attribute allowlists for DFDL annotation elements
pub(crate) fn check_allowed_annotation_attrs(
    attributes: &[Attribute],
    allowed: &[&str],
    elem_label: &str,
) -> DFDLResult<()> {
    // Check `dfdl:`-prefixed attributes first for a clearer DFDL-specific message.
    reject_dfdl_prefixed_attrs(attributes, elem_label)?;
    for a in attributes {
        let p = a.name.prefix.unwrap_or("");
        let l = a.name.local_name;
        // Namespace declarations and `xml:*` attributes (e.g., `xml:lang`) are always legal.
        if p == "xmlns" || l == "xmlns" || p == "xml" {
            continue;
        }
        if !p.is_empty() || !allowed.contains(&l) {
            let full_name = if p.is_empty() {
                String::from(l)
            } else {
                alloc::format!("{}:{}", p, l)
            };
            let msg = alloc::format!(
                "Schema Definition Error: Attribute '{}' is not allowed to appear in element '{}'",
                full_name, elem_label
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                &msg,
            ));
        }
    }
    Ok(())
}

/// Parses a `<dfdl:property name="...">value</dfdl:property>` (or extension
/// `dfdlx:property` / `daf:property`) element into `store`.
///
/// Validates annotation attributes, reads the raw inner text value, strips
/// optional property-name prefixes (`dfdl:`, `dfdlx:`, `daf:`), rejects
/// `name="ref"` (`DFDL-7-016R`), verifies the property name against the
/// known DFDL / extension property registry, detects duplicates and
/// short-form conflicts, records provenance (source line and in-scope
/// namespace bindings), and expands any QName-valued properties.
///
/// # Arguments
///
/// * `reader` - Streaming XML reader positioned immediately after the
///   `<dfdl:property>` `StartElement`.
/// * `tag_name` - Qualified name of the `<*:property>` element itself, used
///   to infer extension status (`dfdlx` / `daf`) when `@name` is unprefixed.
/// * `attributes` - Attributes on the `<dfdl:property>` element (only `name`
///   and XML namespace declarations are permitted).
/// * `store` - Destination `PropertyStore` receiving the parsed property,
///   provenance metadata, warnings, and any deferred schema errors.
/// * `seen_keys` - Optional list of property keys already defined in the
///   same enclosing format annotation (across both attribute form and
///   earlier `<dfdl:property>` children). When `None`, duplicates are
///   checked directly against `store.get_property(clean_key)` and always
///   fail immediately.
/// * `err_on_dup` - When `seen_keys` is `Some`, controls whether a duplicate
///   key returns an immediate `Err` (`true`, e.g. on `<xs:schema>`) or
///   appends a deferred error to `store` (`false`, on nested components).
/// * `check_short_form_conflict` - Optional XSD component tag (e.g.,
///   `Some("xs:element")`) indicating that `store` may already hold
///   short-form attributes from that component; if `clean_key` already
///   exists in `store`, records a deferred multiple-form error.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on disallowed attributes, missing
/// or empty `@name`, unknown property prefix in `@name`, `name="ref"`,
/// unknown property names, duplicate definitions (when immediate), or
/// invalid property values rejected by `PropertyStore::set_property_with_provenance`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) —
///   Element-form `<dfdl:property>` syntax, `DFDL-7-016R` (`ref` prohibition),
///   and single-form / non-duplicate rules
pub(crate) fn parse_dfdl_property_element(
    reader: &mut XmlReader,
    tag_name: &dfdl_xml::XmlQName,
    attributes: &[Attribute],
    store: &mut PropertyStore,
    seen_keys: Option<&mut Vec<String>>,
    err_on_dup: bool,
    check_short_form_conflict: Option<&str>,
) -> DFDLResult<()> {
    let tag_prefix = tag_name.prefix.as_deref();
    let tag_ns = tag_name.namespace.as_deref();
    // `<dfdl:property>` only accepts an unprefixed `name` attribute.
    check_allowed_annotation_attrs(attributes, &["name"], "dfdl:property")?;
    let name_opt = attributes
        .iter()
        .find(|a| a.name.prefix.is_none() && a.name.local_name == "name")
        .map(|a| &a.value[..]);
    // Drain the element body before validating `@name` so `reader` stays aligned
    // even if validation later fails or records a deferred error.
    let inner_text = read_annotation_inner_text_static(reader, "property")?;
    let Some(raw_name) = name_opt.filter(|n| !n.trim().is_empty()) else {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::MissingRequiredProperty,
            "Schema Definition Error: Missing required 'name' attribute on <dfdl:property>",
        ));
    };
    // Determine whether the property is a standard DFDL property or a
    // `dfdlx:` / `daf:` extension property from `@name` or the element tag.
    let (is_ext, clean_key) = if let Some(k) = raw_name.strip_prefix("dfdl:") {
        (false, k)
    } else if let Some(k) = raw_name
        .strip_prefix("dfdlx:")
        .or_else(|| raw_name.strip_prefix("daf:"))
    {
        (true, k)
    } else if raw_name.contains(':') {
        // Any other prefix in `@name` is an invalid property namespace.
        let msg = alloc::format!(
            "Schema Definition Error: Unknown property prefix in <dfdl:property name='{}'>",
            raw_name
        );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &msg,
        ));
    } else {
        // Unprefixed `@name` inherits extension status when written inside `<dfdlx:property>` / `<daf:property>`.
        (
            is_dfdlx_ns(tag_ns, tag_prefix) || is_daf_ns(tag_ns, tag_prefix),
            raw_name,
        )
    };
    // `ref` is an annotation linkage attribute, never a `<dfdl:property>` value (DFDL-7-016R).
    if clean_key == "ref" {
        return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
            "Schema Definition Error: 'ref' is not a valid value for dfdl:property name. The ref property may only be specified as an attribute or in short form (DFDL-7-016R).",
        ));
    }
    // Verify `clean_key` is a recognized DFDL or extension property name.
    validate_known_property_name(clean_key, is_ext, &mut Vec::new(), false)?;
    // Enforce uniqueness within the enclosing format annotation.
    if let Some(keys) = seen_keys {
        if keys.iter().any(|k| k == clean_key) {
            let msg = alloc::format!(
                "Schema Definition Error: Property '{}' is defined more than once in the same format annotation",
                clean_key
            );
            if err_on_dup {
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            store.add_deferred_schema_error(&msg)?;
        } else {
            keys.push(String::from(clean_key));
        }
    } else if store.get_property(clean_key).is_some() {
        // Without an explicit `seen_keys` tracker (e.g., `<dfdl:defineFormat>`),
        // any pre-existing key in `store` is an immediate duplicate error.
        let msg = alloc::format!(
            "Schema Definition Error: Property '{}' is defined more than once in the same format annotation",
            clean_key
        );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &msg,
        ));
    }
    // Detect conflicts between short-form attributes on the host XSD component
    // and this `<dfdl:property>` element.
    if let Some(comp_tag) = check_short_form_conflict {
        if store.get_property(clean_key).is_some() {
            let msg = alloc::format!(
                "Schema Definition Error: Property '{}' is defined in multiple forms on component '{}'",
                clean_key, comp_tag
            );
            store.add_deferred_schema_error(&msg)?;
        }
    }
    // Emit a deprecation warning when legacy `daf:parseUnparsePolicy` is used.
    if (is_daf_ns(tag_ns, tag_prefix) || raw_name.starts_with("daf:"))
        && clean_key == "parseUnparsePolicy"
    {
        store.meta_mut().daf_parse_unparse_policy_warn = true;
    }
    // Attach source line provenance and in-scope XML namespace bindings so
    // expressions and QName-valued properties resolve accurately later.
    let line_u32 = store.meta().source_line.and_then(|l| u32::try_from(l).ok());
    let ns_bindings = reader.in_scope_namespace_bindings();
    store.set_property_with_provenance(clean_key, &inner_text, line_u32, Some(&ns_bindings))?;
    resolve_qname_properties(reader, store)?;
    Ok(())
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

