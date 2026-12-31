//! Phases 4 & 7 of schema lowering: root element selection and `unqualifiedPathStepPolicy`.

use alloc::string::String;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_hir::properties::PropertyStore;
use dfdl_core::types::{QName, UnqualifiedPathStepPolicy};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

/// Resolves the root global `<xs:element>` using Clark notation, prefix bindings, or default order.
pub(super) fn select_root_element<'a>(
    schema: &'a XsdSchema,
    target_root: Option<&str>,
) -> DFDLResult<&'a XsdElement> {
        // Phase 4: Resolve the root global `<xs:element>` declaration.
        let main_ns = schema.target_namespace.as_deref();
        let root_elem = if let Some(r_name) = target_root {
            // Match an explicit root strictly against declared global elements; handle explicit
            // `{}local` no-namespace syntax and resolve `pfx:local` against schema bindings.
            if let Some(clean_local) = r_name.strip_prefix("{}") {
                // Explicit empty-braces Clark syntax `{}` selects only no-namespace elements.
                schema
                    .top_level_elements
                    .iter()
                    .find(|e| e.name.local_name == clean_local && e.name.namespace.is_none())
            } else {
                let parsed_r = QName::parse(r_name);
                let clean_r = parsed_r.local_name.as_str();
                // Explicit `{ns}local` Clark notation: require exact namespace URI match.
                if parsed_r.namespace.is_some() {
                    schema.top_level_elements.iter().find(|e| {
                        e.name.local_name == clean_r && e.name.namespace == parsed_r.namespace
                    })
                // Prefixed `pfx:local`: resolve prefix via innermost binding in `global_format`.
                } else if let Some(ref pfx) = parsed_r.prefix {
                    // Use `rfind` so the innermost `xmlns:pfx` declaration shadows outer bindings.
                    let resolved_pfx_ns = schema
                        .global_format
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(p, _)| p == pfx)
                        .map(|(_, u)| u.as_str());
                    if let Some(ns_uri) = resolved_pfx_ns {
                        schema.top_level_elements.iter().find(|e| {
                            e.name.local_name == clean_r
                                && e.name.namespace.as_deref() == Some(ns_uri)
                        })
                    } else {
                        // Prefix was not bound in `global_format`; fall back to `QName::matches`.
                        schema
                            .top_level_elements
                            .iter()
                            .find(|e| e.name.matches(&parsed_r))
                    }
                // Unprefixed `local`: prefer `targetNamespace` match, then any namespace fallback.
                } else {
                    // 1. Exact QName match within `targetNamespace`.
                    schema
                        .top_level_elements
                        .iter()
                        .find(|e| {
                            e.name.matches(&parsed_r) && e.name.namespace.as_deref() == main_ns
                        })
                        // 2. Exact QName match across imported/no-namespace elements.
                        .or_else(|| {
                            schema
                                .top_level_elements
                                .iter()
                                .find(|e| e.name.matches(&parsed_r))
                        })
                        // 3. Local-name match within `targetNamespace` (for bindings where prefix differs).
                        .or_else(|| {
                            schema.top_level_elements.iter().find(|e| {
                                e.name.local_name == clean_r
                                    && e.name.namespace.as_deref() == main_ns
                            })
                        })
                        // 4. Unqualified local-name fallback across all declared global elements.
                        .or_else(|| {
                            schema
                                .top_level_elements
                                .iter()
                                .find(|e| e.name.local_name == clean_r)
                        })
                }
            }
        } else {
            // Without an explicit root, select the first global element in `targetNamespace`
            // (or the first global element overall if none match `targetNamespace`).
            schema
                .top_level_elements
                .iter()
                .find(|e| e.name.namespace.as_deref() == main_ns)
                .or_else(|| schema.top_level_elements.first())
        };
        // Helper closure scanning a complex type's inline model group for disallowed
        // `minOccurs`/`maxOccurs` attributes recorded on `xs:choice` during parsing.
        let find_bad_choice_occurs = |ct_ty: &crate::xsd_ast::XsdType| -> Option<String> {
            /// Recursively inspects an `XsdChoice` and its options for `choice_bad_occurs`.
            ///
            /// # Arguments
            ///
            /// - `c`: Parsed `<xs:choice>` node to check for disallowed occurrence attributes.
            ///
            /// # Returns
            ///
            /// `Some(attr_name)` for the first invalid occurrence attribute found, or `None`.
            fn walk_choice(c: &crate::xsd_ast::XsdChoice) -> Option<String> {
                if let Some(ref bad) = c.properties.meta().choice_bad_occurs {
                    return Some(bad.clone());
                }
                c.options.iter().find_map(walk)
            }
            /// Dispatches model-group traversal over nested `Choice` and `Sequence` terms.
            ///
            /// # Arguments
            ///
            /// - `t`: Nested term inside a complex type's content model.
            ///
            /// # Returns
            ///
            /// `Some(attr_name)` if any nested `<xs:choice>` carries a disallowed occurrence attribute.
            fn walk(t: &crate::xsd_ast::XsdTerm) -> Option<String> {
                match t {
                    crate::xsd_ast::XsdTerm::Choice(c) => walk_choice(c),
                    crate::xsd_ast::XsdTerm::Sequence(s) => s.members.iter().find_map(walk),
                    // Elements and group references are not inline `xs:choice` particles here.
                    _ => None,
                }
            }
            // Inspect top-level inline sequence or choice of the named complex type.
            match ct_ty {
                crate::xsd_ast::XsdType::InlineSequence(s) => s.members.iter().find_map(walk),
                crate::xsd_ast::XsdType::InlineChoice(c) => walk_choice(c),
                _ => None,
            }
        };
        let root_elem = match root_elem {
            Some(e) => e,
            None => {
                // If an explicit root matched a named complexType instead of a global element,
                // still surface any invalid `xs:choice` occurrence attribute inside it first.
                if let Some(r_name) = target_root {
                    let parsed_r = QName::parse(r_name);
                    let clean_r = parsed_r.local_name.as_str();
                    if let Some((_, ct_ty)) = schema
                        .named_complex_types
                        .iter()
                        .find(|(q, _)| q.local_name == clean_r)
                    {
                        if let Some(bad_attr) = find_bad_choice_occurs(ct_ty) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'xs:choice'",
                                bad_attr
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                    // When global elements exist but none match the requested explicit root,
                    // surface an explicit SchemaDefinition error rather than misleadingly
                    // reporting that the XSD contains no top-level elements at all.
                    if !schema.top_level_elements.is_empty() {
                        let msg = alloc::format!(
                            "Schema Definition Error: No global element found matching root '{}'",
                            r_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::UnresolvedComponent,
                            &msg,
                        ));
                    }
                    // Distinguish no-namespace schemas with zero global elements when an
                    // explicit root name was supplied.
                    if main_ns.is_none() {
                        let msg = alloc::format!(
                            "Schema Definition Error: Root element '{}' not found in no namespace (No top-level element found in XSD schema)",
                            clean_r
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::UnresolvedComponent,
                            &msg,
                        ));
                    }
                }
                // Fallback diagnostic when no global elements exist in a namespaced schema
                // or no `target_root` was provided.
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::UnresolvedComponent,
                    "Schema Definition Error: No top-level element found in XSD schema",
                ));
            }
        };


    Ok(root_elem)
}

/// Resolves effective `unqualifiedPathStepPolicy` from the global format and compiler override.
pub(super) fn resolve_unqualified_path_step_policy(
    compiler: &SchemaCompiler<'_>,
    schema: &XsdSchema,
    resolved_schema_global_format: &PropertyStore,
) -> UnqualifiedPathStepPolicy {
        // Phase 7: Determine `unqualifiedPathStepPolicy` for XPath step resolution.
        let policy_str = resolved_schema_global_format.get_property("unqualifiedPathStepPolicy");
        let policy = if let Some(p) = policy_str {
            // Explicit `dfdl:unqualifiedPathStepPolicy` property overrides compiler defaults.
            match p {
                // Unqualified steps match only elements in no namespace.
                "noNamespace" => dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace,
                // Unqualified steps resolve exclusively in the schema's default namespace.
                "defaultNamespace" => dfdl_core::types::UnqualifiedPathStepPolicy::DefaultNamespace,
                // Unqualified steps try the default namespace first, then no-namespace elements.
                "preferDefaultNamespace" => {
                    dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
                }
                // Unknown string values fall back to the compiler's configured policy.
                _ => compiler.unqualified_path_step_policy,
            }
        } else if !compiler.unqualified_path_step_policy_explicit
            && compiler.unqualified_path_step_policy
                == dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace
            && (schema.target_namespace.is_some()
                || schema
                    .global_format
                    .in_scope_namespaces()
                    .iter()
                    .any(|(p, _)| p.is_empty()))
        {
            // Per Daffodil compatibility: when compiling schemas with a default/target namespace,
            // default unqualified path step resolution to preferDefaultNamespace so unqualified
            // XPath expressions (e.g. `{ ../Word_J12.7I/... }`) resolve correctly.
            dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
        } else {
            // Preserve the caller-specified or default `SchemaCompiler` policy.
            compiler.unqualified_path_step_policy
        };


    policy
}
