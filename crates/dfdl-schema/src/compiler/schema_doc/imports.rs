//! `<xs:include>` / `<xs:import>` resolution, chameleon namespace adoption, and RFC 3986 path normalization.
//!
//! # Architecture Role
//!
//! Invoked by `SchemaCompiler::parse_schema_document_internal` whenever a top-level
//! `<xs:include>` or `<xs:import>` directive is encountered while compiling a DFDL schema
//! document. This module handles relative URI resolution, cycle/diamond deduplication,
//! namespace compatibility checks, non-DFDL XML Schema filtering, built-in Apache Daffodil
//! layer fallbacks, and chameleon namespace adoption before merging imported components into
//! the enclosing `XsdSchema`.
//!
//! ```text
//! <xs:include> / <xs:import>
//!   ├── 1. Validate directive attributes (`namespace` vs `schemaLocation`)
//!   ├── 2. Normalize `schemaLocation` against `base_location` (RFC 3986 §5.2)
//!   ├── 3. Deduplicate via `visited` key (`kind|ns|norm_loc`)
//!   ├── 4. Resolve XML via `SchemaResolver` (normalized -> raw -> synthetic gzip layer)
//!   ├── 5. Peek/skip pure non-DFDL XSD imports after validating `targetNamespace`
//!   ├── 6. Recursively parse document & annotate errors/warnings with location
//!   └── 7. Validate TNS or apply chameleon adoption, then merge into parent `XsdSchema`
//! ```
//!
//! # Key Invariants
//!
//! - **Cycle and diamond deduplication**: `visited` tracks `(kind, namespace, normalized_path)`
//!   keys so diamond graphs are parsed once, while a targetless schema included into two
//!   different namespaces still undergoes distinct chameleon adoption per enclosing namespace.
//! - **Include vs. import rules**: `<xs:include>` forbids `namespace` and requires a non-empty
//!   `schemaLocation`; `<xs:import>` forbids an empty `namespace`, self-importing the enclosing
//!   `targetNamespace`, or omitting `namespace` inside a targetless schema.
//! - **Non-DFDL XML Schema tolerance**: Imported schemas lacking any DFDL namespace URI or
//!   `dfdl:` prefix still have their `targetNamespace` verified against `<xs:import>`, but
//!   if parsing fails or yields no DFDL definitions they are ignored with a warning.
//! - **Built-in Daffodil layers**: `urn:org.apache.daffodil.layers.gzip` / `gzipLayer.dfdl.xsd`
//!   synthesizes a minimal schema declaring `compressionLevel` when not supplied by the
//!   resolver, and other built-in runtime/layer namespaces are tolerated when unfetched.
//! - **Chameleon adoption**: Targetless schemas included into a namespaced parent adopt the
//!   parent `targetNamespace` across top-level definitions, qualified local elements, QName
//!   references, format properties, and variable definitions.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL Schema Files)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§4.2.1–§4.2.3 include/import/schemaLocation)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (built-in layer extension schemas)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{XmlEvent, XmlReader};

use crate::compiler::SchemaCompiler;
use crate::resolver::SchemaResolver;
use crate::xsd_ast::{XsdSchema, XsdType};

/// Context passed to [`SchemaCompiler::parse_schema_import_or_include`].
pub(super) struct ImportIncludeCtx<'a, R: SchemaResolver> {
    /// Active schema document being populated.
    pub(super) schema: &'a mut XsdSchema,
    /// Import/include URI resolver.
    pub(super) resolver: &'a mut R,
    /// Cycle-guard list of already-visited `(resolved_loc, eff_ns)` keys.
    pub(super) visited: &'a mut Vec<String>,
    /// Optional root schema XML string (for embedded references).
    pub(super) root_xml: Option<&'a str>,
    /// Enclosing `targetNamespace` for chameleon `<xs:include>`.
    pub(super) enclosing_tns: Option<&'a str>,
    /// Base URI/path used to resolve relative `schemaLocation` values.
    pub(super) base_location: Option<&'a str>,
    /// Cumulative byte count across root + all resolved `<xs:include>`/`<xs:import>` schemas (`AUD-03`).
    pub(super) total_schema_bytes: &'a mut usize,
}

impl SchemaCompiler<'_> {
    /// Resolves, validates, and merges an `<xs:include>` or `<xs:import>` schema directive into `schema`.
    ///
    /// Performs attribute validation per W3C XML Schema 1.0, resolves `schemaLocation` relative
    /// to `base_location`, prevents redundant/cyclic traversal via `visited`, applies built-in
    /// Daffodil layer fallbacks when no external file is supplied, gracefully skips pure non-DFDL
    /// XML Schemas with a warning, validates `targetNamespace` compatibility, and performs
    /// chameleon namespace adoption for targetless `<xs:include>` targets.
    ///
    /// # Arguments
    ///
    /// * `local` - Element local name, expected to be `"include"` or `"import"`.
    /// * `attributes` - Attribute slice on the `<xs:include>` or `<xs:import>` start element.
    /// * `schema` - Enclosing `XsdSchema` into which resolved components, warnings, and
    ///   validation errors are merged.
    /// * `resolver` - External schema loader mapping resolved locations to XML source strings.
    /// * `visited` - Cycle/diamond deduplication set keyed by directive kind, effective
    ///   namespace, and leading-slash-trimmed resolved path.
    /// * `root_xml` - Raw XML text of the entry-point schema document, used to short-circuit
    ///   direct self-inclusion or self-import.
    /// * `enclosing_tns` - Effective `targetNamespace` inherited across nested `<xs:include>`
    ///   chains (reset to `None` across `<xs:import>`).
    /// * `base_location` - Location URI or path of the current schema document, or `None` for
    ///   in-memory root documents without a path.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when the directive is valid and either merged, deduplicated, skipped as
    /// a non-DFDL schema, or satisfied by an `<xs:import>` without a `schemaLocation` / built-in
    /// runtime namespace.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when required attributes are missing or invalid,
    /// `targetNamespace` constraints are violated, an `<xs:include>` target cannot be resolved,
    /// a non-builtin `<xs:import>` fails to resolve, or recursive DFDL schema parsing fails.
    ///
    /// # Cycle and Chameleon Semantics
    ///
    /// Visit keys encode `import|<ns>|<norm_loc>` or `include|<eff_ns>|<norm_loc>` with leading
    /// slashes stripped from `resolved_loc`. Including `eff_ns` on `<xs:include>` keys allows
    /// the same targetless schema to be chameleon-included into multiple distinct target
    /// namespaces while still preventing infinite recursion across chained includes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    pub(super) fn parse_schema_import_or_include<R: SchemaResolver>(
        &self,
        local: &str,
        attributes: &[dfdl_xml::Attribute],
        ctx: &mut ImportIncludeCtx<'_, R>,
    ) -> DFDLResult<()> {
        let ImportIncludeCtx {
            schema,
            resolver,
            visited,
            root_xml,
            enclosing_tns,
            base_location,
            total_schema_bytes,
        } = ctx;
        let resolver: &mut R = resolver;
        let root_xml = *root_xml;
        let enclosing_tns = *enclosing_tns;
        let base_location = *base_location;
        // Extract only unprefixed `namespace` and `schemaLocation` attributes as defined by XSD 1.0.
        // Prefixed extension attributes on `<xs:include>` / `<xs:import>` are ignored here.
        let ns_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "namespace")
            .map(|a| &a.value[..]);
        // `schemaLocation` is optional on `<xs:import>` (namespace-only hint) and mandatory on `<xs:include>`.
        let location_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "schemaLocation")
            .map(|a| &a.value[..]);

        // Validate directive-specific attribute constraints before attempting any I/O resolution.
        if local == "include" {
            // `<xs:include>` shares the enclosing targetNamespace and must never specify `namespace`.
            if ns_opt.is_some() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                    "Schema Definition Error: Attribute 'namespace' is not allowed on xs:include",
                ));
            }
            // `<xs:include>` has no meaning without a non-empty `schemaLocation` target.
            if location_opt.is_none_or(|l| l.trim().is_empty()) {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                    "Schema Definition Error: xs:include requires a 'schemaLocation' attribute",
                ));
            }
        } else if let Some(ns_val) = ns_opt {
            // `<xs:import namespace="...">` must name a non-empty namespace distinct from parent TNS.
            if ns_val.trim().is_empty() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: xs:import 'namespace' attribute cannot be empty",
                ));
            }
            // Importing the enclosing schema's own `targetNamespace` is invalid in W3C XSD §4.2.2;
            // schemas in the same namespace must be combined via `<xs:include>`.
            if Some(ns_val) == schema.target_namespace.as_deref() {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: xs:import cannot specify the enclosing schema's own targetNamespace; use xs:include instead",
                ));
            }
        } else if schema.target_namespace.is_none() {
            // Omitting `namespace` on `<xs:import>` imports a no-namespace schema, which is
            // illegal when the enclosing schema itself has no targetNamespace (`xs:include` must be used).
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: xs:import without namespace is not allowed in a no-namespace schema; use xs:include",
            ));
        }

        // Only fetch and parse a document when `schemaLocation` is provided; `<xs:import>` without
        // `schemaLocation` is legal in XSD when the namespace is resolved elsewhere or built-in.
        if let Some(location) = location_opt {
            // Normalize relative `schemaLocation` against the enclosing document's base path.
            let resolved_loc = resolve_schema_location(base_location, location);
            // Key includes by effective enclosing TNS (falling back to `enclosing_tns` when a
            // targetless file itself includes another targetless file inside a chameleon chain)
            // so the same targetless schema can be adopted into multiple distinct namespaces.
            let eff_ns = schema
                .target_namespace
                .as_deref()
                .or(enclosing_tns)
                .unwrap_or("");
            // Strip leading `/` so classpath-style and relative-root references share one visit key.
            let norm_loc = resolved_loc.trim_start_matches('/');
            // Imports are uniquely identified by `(requested_namespace, location)` whereas includes
            // depend on `(effective_enclosing_namespace, location)` for chameleon semantics.
            let visit_key = if local == "import" {
                alloc::format!("import|{}|{}", ns_opt.unwrap_or(""), norm_loc)
            } else {
                alloc::format!("include|{}|{}", eff_ns, norm_loc)
            };
            // Skip already-visited `(kind, namespace, location)` triples to break cycles/diamonds.
            if !visited.iter().any(|v: &String| v == &visit_key) {
                // Record the visit key before recursing so direct and mutual cycles terminate.
                visited.push(visit_key);
                // Try the normalized location first, then fall back to the raw `schemaLocation`
                // (for custom resolvers keyed by un-normalized strings), and finally built-in
                // synthetic layer schemas.
                let imported_xml_opt = resolver
                    .resolve_schema(&resolved_loc, base_location)
                    .or_else(|| {
                        // Avoid a redundant resolver lookup when normalization left the string intact.
                        if resolved_loc != location {
                            resolver.resolve_schema(location, base_location)
                        } else {
                            None
                        }
                    })
                    .or_else(|| {
                        // Daffodil's built-in gzip layer schema defines `gz:compressionLevel` (`xs:int`, default 6)
                        // so schemas referencing the gzip layer compile without bundling Daffodil's JAR resources.
                        if local == "import"
                            && (ns_opt == Some("urn:org.apache.daffodil.layers.gzip")
                                || location.ends_with("gzipLayer.dfdl.xsd"))
                        {
                            Some(String::from(
                                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="urn:org.apache.daffodil.layers.gzip"><xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:defineVariable name="compressionLevel" type="xs:int" defaultValue="6"/></xs:appinfo></xs:annotation></xs:schema>"#,
                            ))
                        } else {
                            None
                        }
                    });
                if let Some(imported_xml) = imported_xml_opt {
                    // Guard against direct self-inclusion/import when the root document has no
                    // `base_location` or resolves back to the exact same XML source text.
                    if root_xml == Some(imported_xml.as_str()) {
                        return Ok(());
                    }
                    // Reject proprietary extensions inside included/imported DFDL schemas too (`AUD-04`).
                    self.check_disallowed_extensions_xml(&imported_xml)?;
                    // Enforce `ResourceLimits::max_schema_bytes` cumulatively across included/imported
                    // schema documents (`AUD-03`).
                    let next_total = total_schema_bytes.saturating_add(imported_xml.len());
                    if next_total > self.max_schema_bytes {
                        let msg = alloc::format!(
                            "Implementation Limit: Cumulative schema size ({} bytes) exceeds max_schema_bytes ({} bytes)",
                            next_total,
                            self.max_schema_bytes
                        );
                        return Err(DFDLError::limit(dfdl_core::LimitKind::SchemaBytes, &msg));
                    }
                    **total_schema_bytes = next_total;
                    // Warn on Daffodil classpath-relative `org/apache/daffodil/xsd/...` locations
                    // lacking a leading `/`, matching Daffodil's `deprecatedSchemaLocation` diagnostic.
                    if !location.starts_with('/')
                        && location.starts_with("org/apache/daffodil/xsd/")
                    {
                        schema.warnings.push(alloc::format!(
                            "Schema Definition Warning: deprecatedSchemaLocation: Relative schemaLocation '{}' resolved against classpath as '/{}'",
                            location, location
                        ));
                    }
                    // Propagate enclosing TNS only across `<xs:include>`; `<xs:import>` starts a
                    // separate targetNamespace scope.
                    let next_enclosing_tns = if local == "include" {
                        schema.target_namespace.as_deref().or(enclosing_tns)
                    } else {
                        None
                    };
                    // Shared validator verifying that an imported schema's `targetNamespace` matches
                    // the `<xs:import namespace="...">` declaration and differs from the parent TNS.
                    let validate_import_ns = |actual_ns: Option<&str>| -> DFDLResult<()> {
                        // Both presence (`Some` vs `None`) and exact URI string must match.
                        if ns_opt != actual_ns {
                            // Provide a concise message when both URIs exist, and debug-format
                            // `Option` values when one side is missing (targetless vs namespaced).
                            let msg = match (ns_opt, actual_ns) {
                                (Some(req), Some(act)) => alloc::format!(
                                    "Schema Definition Error: Import element specifies namespace {} but namespace {} of imported schema does not match",
                                    req, act
                                ),
                                _ => alloc::format!(
                                    "Schema Definition Error: Import element specifies namespace {:?} which does not match targetNamespace {:?} of imported schema",
                                    ns_opt, actual_ns
                                ),
                            };
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                        // Defensive re-check in case `ns_opt` was resolved or validated out-of-band.
                        if ns_opt.is_some() && ns_opt == schema.target_namespace.as_deref() {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                                "Schema Definition Error: xs:import cannot specify the enclosing schema's own targetNamespace; use xs:include instead",
                            ));
                        }
                        Ok(())
                    };
                    // Identify pure XML Schema imports that contain neither the DFDL 1.0 namespace,
                    // the legacy `dfdl.org/7793` namespace, nor any `dfdl:`-prefixed markup;
                    // such files may use XSD constructs unsupported by DFDL.
                    let imported_has_dfdl_ns = imported_xml
                        .contains("http://www.ogf.org/dfdl/dfdl-1.0/")
                        || imported_xml.contains("http://www.dfdl.org/7793");
                    let is_non_dfdl_candidate = local == "import"
                        && !imported_has_dfdl_ns
                        && !imported_xml.contains("dfdl:");
                    if is_non_dfdl_candidate {
                        // Even when a non-DFDL schema is later ignored, XSD still requires its root
                        // `targetNamespace` to match `<xs:import namespace="...">`. Peek at `<schema>` first
                        // using the compiler's XML limits so malformed XML is still bounded.
                        let mut peek_reader = XmlReader::with_limits(&imported_xml, self.limits);
                        let mut non_dfdl_tns: Option<String> = None;
                        while let Some(ev) = crate::compiler::next_schema_event(&mut peek_reader)? {
                            if let XmlEvent::StartElement {
                                name: ref n,
                                attributes: ref attrs,
                                ..
                            } = ev
                            {
                                // Stop immediately at the root `<xs:schema>` / `<schema>` element
                                // without scanning the rest of the non-DFDL document.
                                if n.local_name == "schema" {
                                    // Match `targetNamespace` by local name regardless of XML prefix.
                                    non_dfdl_tns = attrs
                                        .iter()
                                        .find(|a| a.name.local_name == "targetNamespace")
                                        .map(|a| String::from(&a.value[..]));
                                    break;
                                }
                            }
                        }
                        validate_import_ns(non_dfdl_tns.as_deref())?;
                    }
                    // Recursively parse the resolved schema document using `resolved_loc` as its base,
                    // passing `root_xml` to catch direct self-references and `next_enclosing_tns`
                    // to preserve chameleon context down nested `<xs:include>` edges.
                    let mut imported_reader = XmlReader::with_limits(&imported_xml, self.limits);
                    let mut nested_state = super::SchemaDocState {
                        visited,
                        total_schema_bytes,
                    };
                    let mut imported_schema = match self.parse_schema_document_internal(
                        &mut imported_reader,
                        resolver,
                        &mut nested_state,
                        root_xml,
                        next_enclosing_tns,
                        Some(&resolved_loc),
                    ) {
                        Ok(s) => s,
                        Err(err) => {
                            // If a pure non-DFDL XSD fails DFDL parsing, ignore it with a warning
                            // rather than aborting compilation of the enclosing DFDL schema.
                            if is_non_dfdl_candidate {
                                schema.warnings.push(alloc::format!(
                                    "Schema Definition Warning: Non-DFDL Schema file ignored: {}",
                                    resolved_loc
                                ));
                                return Ok(());
                            }
                            // Annotate parse errors with the resolved schema location unless the
                            // inner message already identifies the file (e.g., from a nested import).
                            let loc_filename =
                                resolved_loc.rsplit('/').next().unwrap_or(&resolved_loc);
                            let err_str = err.message.as_str();
                            if err_str.contains(loc_filename) {
                                return Err(err);
                            }
                            let wrapped =
                                alloc::format!("{} at location '{}'", err_str, resolved_loc);
                            return Err(err.wrap_message(wrapped));
                        }
                    };
                    // Also ignore parsed non-DFDL schemas that declare no DFDL formats, variables,
                    // escape schemes, named types/groups, or non-empty elements (e.g., schemas
                    // containing only empty marker elements or unsupported XSD attributes).
                    if is_non_dfdl_candidate
                        && imported_schema.defined_formats.is_empty()
                        && imported_schema.defined_variables.is_empty()
                        && imported_schema.defined_escape_schemes.is_empty()
                        && imported_schema
                            .top_level_elements
                            .iter()
                            .all(|e| matches!(e.elem_type, XsdType::EmptyComplex))
                        && imported_schema.named_groups.is_empty()
                        && imported_schema.named_complex_types.is_empty()
                        && imported_schema.named_simple_types.is_empty()
                    {
                        schema.warnings.push(alloc::format!(
                            "Schema Definition Warning: Non-DFDL Schema file ignored: {}",
                            resolved_loc
                        ));
                        return Ok(());
                    }
                    // Ensure deferred validation diagnostics carry the resolved file location,
                    // avoiding duplicate suffixes when already attributed by a nested file.
                    let loc_filename = resolved_loc.rsplit('/').next().unwrap_or(&resolved_loc);
                    // Attach file provenance to non-fatal validation errors deferred until post-parse.
                    for verr in &mut imported_schema.validation_errors {
                        if !verr.contains(loc_filename) {
                            *verr = alloc::format!("{} at location '{}'", verr, resolved_loc);
                        }
                    }
                    // Enforce post-parse namespace matching or apply chameleon inclusion.
                    // Note: `<xs:include>` of a targetless schema into a targetless parent merges directly.
                    if local == "import" {
                        validate_import_ns(imported_schema.target_namespace.as_deref())?;
                    } else if local == "include"
                        && imported_schema.target_namespace.is_some()
                        && imported_schema.target_namespace != schema.target_namespace
                    {
                        // Non-empty included `targetNamespace` must match the enclosing schema's TNS.
                        let msg = alloc::format!(
                            "Schema Definition Error: Included schema targetNamespace {:?} does not match enclosing schema targetNamespace {:?}",
                            imported_schema.target_namespace, schema.target_namespace
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    } else if local == "include"
                        && schema.target_namespace.is_some()
                        && imported_schema.target_namespace.is_none()
                    {
                        // Chameleon include: a targetless schema included into a namespaced parent
                        // adopts the parent's `targetNamespace` across all its components.
                        let tns_str = schema.target_namespace.as_deref().unwrap_or("");
                        adopt_chameleon_include(&mut imported_schema, tns_str);
                        imported_schema.target_namespace = schema.target_namespace.clone();
                    }
                    // Merge all parsed definitions, warnings, errors, and conflicts into `schema`.
                    // Colliding top-level declarations (e.g., duplicate elements or formats) are
                    // recorded as deferred conflicts rather than panicking during traversal.
                    schema.merge_collecting_conflicts(imported_schema);
                } else if local == "include" {
                    // DFDL / XML Schema requires that included schemas must be resolved.
                    // Failing to resolve an included schema is a fatal Schema Definition Error.
                    let msg = alloc::format!(
                        "Schema Definition Error: Failed to include schema at Include Location '{}'",
                        resolved_loc
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                } else if !is_builtin_unfetched_import(ns_opt, location) {
                    // Unresolved `<xs:import>` is fatal unless the target is a built-in runtime
                    // namespace (Daffodil layers, XML 1998, or Daffodil extension namespace).
                    // Unfetched built-in imports silently succeed so runtime-provided schemas work.
                    let msg = alloc::format!(
                        "Schema Definition Error: Failed to import schema at location '{}'",
                        resolved_loc
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
            }
        }
        // Return `Ok(())` for valid directives, including `<xs:import>` without `schemaLocation`
        // and duplicate edges already present in `visited`.
        Ok(())
    }
}

/// Resolves a target schema location relative to an optional enclosing base schema location.
///
/// Complies with W3C XML Schema 1.0 Part 1 §4.2.3 and RFC 3986 §5.2 for relative URI
/// resolution. If `target_loc` is already an absolute path (begins with `/`) or includes
/// a scheme (such as `http://` or `urn:`), it is returned verbatim. Otherwise, if an
/// enclosing `base_loc` with directory components is present, the relative path segments
/// (`.` and `..`) are normalized against the enclosing directory path.
///
/// # Arguments
///
/// * `base_loc` - Optional path or URI of the referencing schema document (including its
///   filename segment, e.g. `"/dir/sub/main.dfdl.xsd"`).
/// * `target_loc` - The raw `schemaLocation` attribute value from `<xs:include>` or `<xs:import>`.
///
/// # Returns
///
/// Normalized location string. Leading `/` is preserved iff `base_loc` began with `/` (or
/// `target_loc` itself was absolute). Excess `..` segments past the root are clamped without
/// failing.
///
/// # Examples
///
/// ```text
/// resolve_schema_location(Some("/a/b/main.dfdl.xsd"), "../common/types.dfdl.xsd")
///   => "/a/common/types.dfdl.xsd"
/// resolve_schema_location(Some("a/b/main.dfdl.xsd"), "sub/leaf.dfdl.xsd")
///   => "a/b/sub/leaf.dfdl.xsd"
/// resolve_schema_location(Some("/a/main.dfdl.xsd"), "urn:example:ns")
///   => "urn:example:ns"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§4.2.3)
#[must_use]
pub fn resolve_schema_location(base_loc: Option<&str>, target_loc: &str) -> String {
    // Absolute paths and explicit URI schemes (`http://`, `file://`, `urn:`, etc.) bypass
    // base-relative resolution.
    if target_loc.starts_with('/') || target_loc.contains("://") || target_loc.starts_with("urn:") {
        return alloc::string::String::from(target_loc);
    }
    // Without an enclosing base location, keep `target_loc` unchanged.
    let Some(base) = base_loc else {
        return alloc::string::String::from(target_loc);
    };
    // Preserve whether `base_loc` was rooted at `/` so relative `base_loc` values remain relative.
    let is_absolute = base.starts_with('/');
    // A base location without `/` has no directory prefix to resolve against (bare filename).
    let Some(slash_idx) = base.rfind('/') else {
        return alloc::string::String::from(target_loc);
    };
    // Strip the filename from `base` and collect non-trivial directory segments.
    let dir = &base[..slash_idx];
    let mut parts: Vec<&str> = Vec::new();
    for seg in dir.split('/') {
        // Drop empty segments (from leading/double slashes) and redundant `.` segments.
        if !seg.is_empty() && seg != "." {
            parts.push(seg);
        }
    }
    // Apply each relative segment of `target_loc`, popping on `..` and ignoring `.` or empty segments.
    for seg in target_loc.split('/') {
        if seg.is_empty() || seg == "." {
            // Skip redundant slashes and current-directory markers.
            continue;
        } else if seg == ".." {
            // Clamp `..` at the root directory by ignoring underflow from `Vec::pop`.
            let _ = parts.pop();
        } else {
            parts.push(seg);
        }
    }
    // Rejoin normalized segments and restore the leading `/` only for rooted `base_loc` paths;
    // when all segments are popped, rooted paths yield `"/"` and relative paths yield `""`.
    let joined = parts.join("/");
    if is_absolute {
        alloc::format!("/{}", joined)
    } else {
        joined
    }
}

/// Returns whether an unresolved `<xs:import>` references a synthetic built-in
/// Daffodil layer or XML extension namespace provided natively by the runtime.
///
/// # Arguments
///
/// * `ns_opt` - Optional `namespace` attribute value from `<xs:import>`.
/// * `location` - `schemaLocation` attribute value from `<xs:import>`.
///
/// # Returns
///
/// `true` if `ns_opt` matches a built-in Daffodil layer namespace (`urn:org.apache.daffodil.layers.*`),
/// the standard XML namespace (`http://www.w3.org/XML/1998/namespace`), or the Daffodil
/// extension namespace, or if `location` points into `/org/apache/daffodil/layers/xsd/`.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn is_builtin_unfetched_import(ns_opt: Option<&str>, location: &str) -> bool {
    // Recognize built-in runtime namespaces and classpath layer schema paths that do not need
    // an external XSD file on disk when compiling DFDL schemas:
    // - `urn:org.apache.daffodil.layers.*`: built-in Daffodil layer transforms (gzip, base64, etc.)
    // - `http://www.w3.org/XML/1998/namespace`: standard `xml:lang` / `xml:space` namespace
    // - `urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext`: Daffodil-specific extension properties
    // - `/org/apache/daffodil/layers/xsd/`: Daffodil JAR classpath layer schema location
    ns_opt.is_some_and(|n| {
        n.starts_with("urn:org.apache.daffodil.layers.")
            || n == "http://www.w3.org/XML/1998/namespace"
            || n == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
    }) || location.starts_with("/org/apache/daffodil/layers/xsd/")
}

/// Adopts enclosing `targetNamespace` across all components, local qualified elements,
/// `GroupRef` / type QNames, variable references, and format entries of a targetless
/// schema included via chameleon `<xs:include>` (W3C XSD 1.0 §4.2.1).
///
/// When a schema document without a `targetNamespace` is included into an enclosing schema
/// that defines `tns_str`, all top-level named components, unprefixed/targetless QName
/// references, qualified local elements (`elementFormDefault="qualified"`, `form="qualified"`,
/// or `ref`), format references (`ref`, `escapeSchemeRef`), and variable declarations in
/// `imported_schema` assume the enclosing `targetNamespace`.
///
/// # Arguments
///
/// * `imported_schema` - Mutable parsed representation of the targetless included schema.
/// * `tns_str` - Non-empty `targetNamespace` URI of the enclosing parent schema.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§4.2.1 Chameleon inclusion)
fn adopt_chameleon_include(imported_schema: &mut XsdSchema, tns_str: &str) {
    // Wrap `tns_str` once and reuse across all adopted QNames and property stores.
    let tns_ns = dfdl_core::types::Namespace::new(tns_str);
    // Capture the included document's `elementFormDefault` flag to govern local element qualification.
    let elem_form_default = imported_schema.element_form_default;
    // Helper checking whether an optional `Namespace` is absent or empty (targetless).
    let is_targetless = |ns: &Option<dfdl_core::types::Namespace>| -> bool {
        ns.as_ref().is_none_or(|n| n.as_str().is_empty())
    };
    // Qualifies unprefixed, targetless QNames with the enclosing namespace; prefixed QNames were
    // already bound via XML `xmlns` declarations or refer to built-in namespaces such as `xs:`.
    let adopt_qname = |q: &mut QName| {
        if q.prefix.is_none() && is_targetless(&q.namespace) {
            q.set_namespace(Some(tns_ns.clone()));
        }
    };
    // Rewrites targetless format/escape-scheme references and property metadata to `tns_str`.
    let update_props = |props: &mut PropertyStore| {
        // Both `ref` (named `<dfdl:format>` ref) and `escapeSchemeRef` resolve in the schema's
        // targetNamespace when unprefixed or encoded in empty `{}` Clark notation.
        for prop in &["ref", "escapeSchemeRef"] {
            if let Some(val) = props.get_property(prop) {
                // Upgrade empty Clark-notation `{}` names or bare unprefixed local names to `{tns}local`.
                // Prefixed names (containing `:`) and non-empty `{ns}local` refs already name a
                // specific namespace and are left untouched.
                if let Some(clean) = val.strip_prefix("{}") {
                    let new_val = alloc::format!("{{{}}}{}", tns_str, clean);
                    let _ = props.set_property(prop, &new_val);
                } else if !val.starts_with('{') && !val.contains(':') {
                    let new_val = alloc::format!("{{{}}}{}", tns_str, val);
                    let _ = props.set_property(prop, &new_val);
                }
            }
        }
        // Replace empty `target_ns` metadata sentinel before delegating property-store adoption.
        if props.meta().target_ns.as_deref() == Some("") {
            props.meta_mut().target_ns = Some(String::from(tns_str));
        }
        // Delegate internal QName/expression namespace rewriting inside `PropertyStore`.
        props.adopt_chameleon_namespace(&tns_ns);
    };
    /// Recursively adopts `tns_ns` on an `XsdElement`, its type QName, properties, and inline model groups.
    ///
    /// # Type Parameters
    ///
    /// * `F` - Closure type updating a `PropertyStore` with the enclosing namespace.
    /// * `Q` - Closure type qualifying an unprefixed targetless `QName`.
    ///
    /// # Arguments
    ///
    /// * `el` - Mutable element AST node from the targetless included schema.
    /// * `is_top_level` - `true` for global `<xs:element>` declarations, `false` for local
    ///   particles inside a sequence or choice.
    /// * `elem_form_default` - Whether the included schema declared `elementFormDefault="qualified"`.
    /// * `tns_ns` - Enclosing parent `Namespace` to adopt.
    /// * `update_props` - Closure updating `PropertyStore` references and metadata.
    /// * `adopt_qname` - Closure qualifying unprefixed targetless `QName` references.
    fn adopt_elem<F, Q>(
        el: &mut crate::xsd_ast::XsdElement,
        is_top_level: bool,
        elem_form_default: bool,
        tns_ns: &dfdl_core::types::Namespace,
        update_props: &F,
        adopt_qname: &Q,
    ) where
        F: Fn(&mut PropertyStore),
        Q: Fn(&mut QName),
    {
        // Local elements stay unqualified unless `elementFormDefault="qualified"`, `form="qualified"`,
        // or the element is an `<xs:element ref="..."/>`; top-level elements are always qualified.
        let should_qualify = is_top_level
            || elem_form_default
            || el.properties.meta().form_qualified
            || el.properties.meta().element_ref.is_some();
        // Only assign `tns_ns` if the element name is unprefixed and has no explicit namespace yet.
        if should_qualify
            && el.name.prefix.is_none()
            && el
                .name
                .namespace
                .as_ref()
                .is_none_or(|n| n.as_str().is_empty())
        {
            el.name.set_namespace(Some(tns_ns.clone()));
        }
        // Qualify named complex/simple type references resolved through `XsdType::Complex`.
        if let crate::xsd_ast::XsdType::Complex(ref mut qn) = el.elem_type {
            adopt_qname(qn);
        }
        update_props(&mut el.properties);
        // Recurse into anonymous inline sequence or choice containers attached to this element.
        match &mut el.elem_type {
            crate::xsd_ast::XsdType::InlineSequence(seq) => {
                // Propagate namespace into the sequence's own DFDL properties and each member particle.
                update_props(&mut seq.properties);
                for m in &mut seq.members {
                    adopt_term(m, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            crate::xsd_ast::XsdType::InlineChoice(ch) => {
                // Propagate namespace into the choice's own DFDL properties and each branch particle.
                update_props(&mut ch.properties);
                for o in &mut ch.options {
                    adopt_term(o, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            // Built-in simple types, `EmptyComplex`, and already-handled `Complex` QNames need no recursion.
            _ => {}
        }
    }
    /// Recursively adopts `tns_ns` across an `XsdTerm` (`Element`, `Sequence`, `Choice`, or `GroupRef`).
    ///
    /// # Type Parameters
    ///
    /// * `F` - Closure type updating a `PropertyStore` with the enclosing namespace.
    /// * `Q` - Closure type qualifying an unprefixed targetless `QName`.
    ///
    /// # Arguments
    ///
    /// * `term` - Mutable model-group particle inside a sequence, choice, or named group.
    /// * `elem_form_default` - Whether the included schema declared `elementFormDefault="qualified"`.
    /// * `tns_ns` - Enclosing parent `Namespace` to adopt.
    /// * `update_props` - Closure updating `PropertyStore` references and metadata.
    /// * `adopt_qname` - Closure qualifying unprefixed targetless `QName` references.
    fn adopt_term<F, Q>(
        term: &mut crate::xsd_ast::XsdTerm,
        elem_form_default: bool,
        tns_ns: &dfdl_core::types::Namespace,
        update_props: &F,
        adopt_qname: &Q,
    ) where
        F: Fn(&mut PropertyStore),
        Q: Fn(&mut QName),
    {
        match term {
            crate::xsd_ast::XsdTerm::Element(el) => {
                // Nested elements inside model groups are local (`is_top_level = false`).
                adopt_elem(
                    el,
                    false,
                    elem_form_default,
                    tns_ns,
                    update_props,
                    adopt_qname,
                );
            }
            crate::xsd_ast::XsdTerm::Sequence(seq) => {
                // Update properties on nested `<xs:sequence>` and walk its member terms.
                update_props(&mut seq.properties);
                for m in &mut seq.members {
                    adopt_term(m, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            crate::xsd_ast::XsdTerm::Choice(ch) => {
                // Update properties on nested `<xs:choice>` and walk its option terms.
                update_props(&mut ch.properties);
                for o in &mut ch.options {
                    adopt_term(o, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            crate::xsd_ast::XsdTerm::GroupRef(qname, props) => {
                // `<xs:group ref="..."/>` carries both a referenced group QName and local properties.
                adopt_qname(qname);
                update_props(props);
            }
        }
    }

    // Adopt enclosing namespace on named `<dfdl:defineFormat>` definitions; any format already
    // carrying a non-empty namespace (from a nested import) keeps its original namespace.
    for (fmt_name, fmt_props) in &mut imported_schema.defined_formats {
        if is_targetless(&fmt_name.namespace) {
            fmt_name.set_namespace(Some(tns_ns.clone()));
        }
        update_props(fmt_props);
    }
    // Adopt enclosing namespace on named `<dfdl:defineEscapeScheme>` definitions.
    for (es_name, es_props) in &mut imported_schema.defined_escape_schemes {
        if is_targetless(&es_name.namespace) {
            es_name.set_namespace(Some(tns_ns.clone()));
        }
        update_props(es_props);
    }
    // Update the schema-level default `<dfdl:format>` and per-document format map keys
    // so targetless `None`/`""` document entries resolve under the enclosing `tns_str`.
    update_props(&mut imported_schema.global_format);
    for (doc_key, fmt_props) in &mut imported_schema.doc_formats {
        // Only adopt into entries keyed as targetless (`None` or `""`); preserve keys from nested schemas.
        if doc_key.as_deref().is_none_or(str::is_empty) {
            *doc_key = Some(String::from(tns_str));
        }
        update_props(fmt_props);
    }
    // Qualify all global `<xs:element>` declarations (`is_top_level = true`) and their nested particles.
    for elem in &mut imported_schema.top_level_elements {
        adopt_elem(
            elem,
            true,
            elem_form_default,
            &tns_ns,
            &update_props,
            &adopt_qname,
        );
    }
    // Qualify top-level named `<xs:group>` definitions and their member terms.
    for (gname, seq) in &mut imported_schema.named_groups {
        if is_targetless(&gname.namespace) {
            gname.set_namespace(Some(tns_ns.clone()));
        }
        // Named model groups store their body as an `XsdSequence`, so update its properties and members.
        update_props(&mut seq.properties);
        for m in &mut seq.members {
            adopt_term(m, elem_form_default, &tns_ns, &update_props, &adopt_qname);
        }
    }
    // Qualify top-level named `<xs:complexType>` definitions and their inline particles.
    for (ctname, cttype) in &mut imported_schema.named_complex_types {
        if is_targetless(&ctname.namespace) {
            ctname.set_namespace(Some(tns_ns.clone()));
        }
        match cttype {
            crate::xsd_ast::XsdType::InlineSequence(seq) => {
                // Adopt namespace on the complexType's sequence properties and member particles.
                update_props(&mut seq.properties);
                for m in &mut seq.members {
                    adopt_term(m, elem_form_default, &tns_ns, &update_props, &adopt_qname);
                }
            }
            crate::xsd_ast::XsdType::InlineChoice(ch) => {
                // Adopt namespace on the complexType's choice properties and option particles.
                update_props(&mut ch.properties);
                for o in &mut ch.options {
                    adopt_term(o, elem_form_default, &tns_ns, &update_props, &adopt_qname);
                }
            }
            // EmptyComplex and non-inline variants have no child model-group particles to traverse.
            _ => {}
        }
    }
    // Qualify top-level named `<xs:simpleType>` definitions, base type QNames, and property layers.
    for st in &mut imported_schema.named_simple_types {
        if is_targetless(&st.name.namespace) {
            st.name.set_namespace(Some(tns_ns.clone()));
        }
        // Named restriction/union/list base types stored via `XsdType::Complex` must adopt `tns_ns`.
        if let crate::xsd_ast::XsdType::Complex(ref mut base_q) = st.xsd_type {
            adopt_qname(base_q);
        }
        // Both local annotations and pre-merged effective properties may carry `ref`/`escapeSchemeRef`.
        update_props(&mut st.local_props);
        update_props(&mut st.effective_props);
    }
    // Qualify top-level `<dfdl:defineVariable>` declarations; variable QNames without a namespace
    // belong to the enclosing schema's targetNamespace per DFDL 1.0 §5.2.
    for var in &mut imported_schema.defined_variables {
        if is_targetless(&var.name.namespace) {
            var.name.set_namespace(Some(tns_ns.clone()));
        }
    }
}
