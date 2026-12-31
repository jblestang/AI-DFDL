//! Merging included and imported [`XsdSchema`] documents with conflict detection.


use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_hir::properties::PropertyStore;

use super::{XsdNamedSimpleType, XsdSchema, XsdType};

impl XsdSchema {
    /// Merges another parsed schema into this schema (for `<xs:include>` and `<xs:import>`).
    ///
    /// Delegates to `merge_collecting_conflicts` and fails fast with the first
    /// `SchemaDefinition` error if any duplicate definitions were recorded.
    ///
    /// # Arguments
    ///
    /// - `other`: Secondary parsed `XsdSchema` whose declarations and diagnostics are merged into `self`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if all definitions merged cleanly, or `Err(DFDLError)` with
    /// `DFDLErrorKind::SchemaDefinition` for the first recorded duplicate conflict.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when `other` (or accumulated state) introduces
    /// conflicting duplicate formats, escape schemes, elements, groups, types, or variables.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    pub fn merge(&mut self, other: Self) -> DFDLResult<()> {
        self.merge_collecting_conflicts(other);
        if let Some((_, msg, _)) = self.duplicate_defs.first() {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                msg,
            ));
        }
        Ok(())
    }

    /// Merges another parsed schema into `self` while accumulating all duplicate-definition conflicts.
    ///
    /// Unlike `merge`, this method never aborts on the first collision; it appends all
    /// conflicting definitions into `self.duplicate_defs` so higher-level callers can
    /// filter or report every schema conflict together. Handles:
    /// - Merging `validation_errors`, `warnings`, `duplicate_defs`, and distinct `doc_formats`.
    /// - Deduplicating identical declarations included multiple times from the same `doc_key`.
    /// - Replacing `<xs:element ref="...">` placeholders when the concrete declaration is merged.
    /// - Propagating `other.global_format` defaults into `other.named_simple_types`' `effective_props`.
    ///
    /// # Arguments
    ///
    /// - `other`: Secondary parsed `XsdSchema` to consume and merge into `self`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn merge_collecting_conflicts(&mut self, other: Self) {
        // Carry over deferred parse diagnostics and prior conflicts from `other`.
        self.validation_errors.extend(other.validation_errors);
        self.warnings.extend(other.warnings);
        self.duplicate_defs.extend(other.duplicate_defs);

        // Preserve first-seen document-level `<dfdl:format>` per `doc_key`/namespace key.
        for (ns, fmt) in other.doc_formats {
            if !self.doc_formats.iter().any(|(n, _)| n == &ns) {
                self.doc_formats.push((ns, fmt));
            }
        }

        // Synchronize indices before probing for duplicates in case public Vecs were mutated directly.
        self.rebuild_indices();

        // Merge `<dfdl:defineFormat>` definitions; any duplicate QName is a format conflict.
        for (fmt_name, fmt_store) in other.defined_formats {
            if self
                .defined_formats_index
                .find_with_idx(&self.defined_formats, &fmt_name.local_name, |(n, _)| {
                    n == &fmt_name
                })
                .is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for {}",
                    fmt_name.local_name
                );
                self.duplicate_defs
                    .push((fmt_name.local_name.clone(), msg, true));
            } else {
                self.push_defined_format(fmt_name, fmt_store);
            }
        }

        // Merge `<dfdl:defineEscapeScheme>` definitions; duplicate QNames are marked as format conflicts.
        for (es_name, es_store) in other.defined_escape_schemes {
            if self
                .defined_escape_schemes
                .iter()
                .any(|(n, _)| n == &es_name)
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for escapeScheme {}",
                    es_name.local_name
                );
                self.duplicate_defs
                    .push((es_name.local_name.clone(), msg, true));
            } else {
                self.defined_escape_schemes.push((es_name, es_store));
            }
        }

        // Helper checking whether two property stores originate from the same parsed XML document
        // (matching `Some(doc_key)`), allowing diamond `<xs:include>` of identical definitions.
        let same_doc = |a: &PropertyStore, b: &PropertyStore| -> bool {
            match (a.meta().doc_key.as_deref(), b.meta().doc_key.as_deref()) {
                (Some(ka), Some(kb)) => ka == kb,
                _ => false,
            }
        };

        // Merge top-level `<xs:element>` declarations, handling `ref` placeholders and same-doc idempotence.
        for elem in other.top_level_elements {
            let is_ref = elem.properties.meta().element_ref.is_some()
                || elem.properties.get_property("ref").is_some();
            if let Some(existing_idx) = self
                .top_level_elements
                .iter()
                .position(|e| e.name == elem.name)
            {
                let existing_elem = self.top_level_elements.get(existing_idx);
                let existing_is_ref = existing_elem
                    .map(|e| {
                        e.properties.meta().element_ref.is_some()
                            || e.properties.get_property("ref").is_some()
                    })
                    .unwrap_or(false);
                // Identical declarations from the exact same `doc_key` represent repeated include paths.
                let is_same_doc_identical = existing_elem
                    .is_some_and(|e| e == &elem && same_doc(&e.properties, &elem.properties));
                // Report conflict only when two concrete (non-ref) distinct declarations collide.
                if !is_ref && !existing_is_ref && !is_same_doc_identical {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        elem.name.local_name
                    );
                    self.duplicate_defs
                        .push((elem.name.local_name.clone(), msg, false));
                }
                // Upgrade an earlier element `ref` placeholder once its concrete declaration arrives.
                if existing_is_ref && !is_ref {
                    if let Some(slot) = self.top_level_elements.get_mut(existing_idx) {
                        *slot = elem;
                    }
                }
            } else {
                self.top_level_elements.push(elem);
            }
        }

        // Merge `<xs:group name="...">` model groups, tolerating identical same-document repeats.
        for (gname, seq) in other.named_groups {
            if let Some((_, existing)) = self.named_groups_index.find_with_idx(
                &self.named_groups,
                &gname.local_name,
                |(n, _)| n == &gname,
            ) {
                if !(existing.1 == seq && same_doc(&existing.1.properties, &seq.properties)) {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        gname.local_name
                    );
                    self.duplicate_defs
                        .push((gname.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_group(gname, seq);
            }
        }

        // Merge `<xs:complexType name="...">` definitions, checking inline model-group equality and `doc_key`.
        for (ctname, ct) in other.named_complex_types {
            if let Some((_, existing)) = self.named_complex_types_index.find_with_idx(
                &self.named_complex_types,
                &ctname.local_name,
                |(n, _)| n == &ctname,
            ) {
                /// Extracts the local `PropertyStore` from inline complex-type variants for `doc_key` comparison.
                ///
                /// # Arguments
                ///
                /// - `t`: Complex-type AST body to inspect.
                ///
                /// # Returns
                ///
                /// Returns `Some(&PropertyStore)` for `InlineSequence` / `InlineChoice`, or `None` otherwise.
                fn props_of(t: &XsdType) -> Option<&PropertyStore> {
                    match t {
                        XsdType::InlineSequence(s) => Some(&s.properties),
                        XsdType::InlineChoice(c) => Some(&c.properties),
                        _ => None,
                    }
                }
                // Only treat identical inline types from the same `doc_key` as idempotent includes.
                let is_same_doc_identical = existing.1 == ct
                    && matches!(
                        (props_of(&existing.1), props_of(&ct)),
                        (Some(pa), Some(pb)) if same_doc(pa, pb)
                    );
                if !is_same_doc_identical {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        ctname.local_name
                    );
                    self.duplicate_defs
                        .push((ctname.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_complex_type(ctname, ct);
            }
        }

        // Merge `<xs:simpleType name="...">` definitions and inherit `other.global_format` into `effective_props`
        // while preserving per-binding namespace provenance (`ns_env`) and source locations (`AUD-M01`).
        for other_st in other.named_simple_types {
            let mut eff_props = other_st.effective_props.clone();
            // `try_extend` keeps `self` (explicit simpleType bindings) over `other` (`global_format`)
            // while preserving per-binding provenance on inherited properties.
            if eff_props.try_extend(&other.global_format).is_err() {
                eff_props = other_st.effective_props;
            }
            if let Some((_, existing)) = self.named_simple_types_index.find_with_idx(
                &self.named_simple_types,
                &other_st.name.local_name,
                |st| st.name == other_st.name,
            ) {
                // Compare syntactic `local_props` (not `effective_props`) alongside `doc_key` for deduplication.
                if !(existing.xsd_type == other_st.xsd_type
                    && existing.local_props == other_st.local_props
                    && same_doc(&existing.local_props, &other_st.local_props))
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: More than one definition for name: {}",
                        other_st.name.local_name
                    );
                    self.duplicate_defs
                        .push((other_st.name.local_name.clone(), msg, false));
                }
            } else {
                self.push_named_simple_type(XsdNamedSimpleType {
                    name: other_st.name,
                    xsd_type: other_st.xsd_type,
                    local_props: other_st.local_props,
                    effective_props: eff_props,
                });
            }
        }

        // Merge `<dfdl:defineVariable>` declarations; any matching `(namespace, local_name)` is a conflict.
        for var in other.defined_variables {
            if self
                .defined_variables_index
                .find_with_idx(&self.defined_variables, &var.name.local_name, |v| {
                    v.name.namespace == var.name.namespace
                        && v.name.local_name == var.name.local_name
                })
                .is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for variable {}",
                    var.name.local_name
                );
                self.duplicate_defs
                    .push((var.name.local_name.clone(), msg, false));
            } else {
                self.push_defined_variable(var);
            }
        }
    }
}

