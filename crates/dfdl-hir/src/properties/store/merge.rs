//! Layer merging, inheritance, and override operations on [`PropertyStore`].
//!
//! Extracted from `properties::store` to separate core storage/lookup APIs from transactional
//! layer application and statement/metadata merging.

use super::{PropertyMergePolicy, PropertyStore};
use dfdl_core::properties::{NsEnvId, PropertyBinding, PropertyKey, PropertyKeyName};
use dfdl_core::util::try_push;
use dfdl_types::error::{DFDLError, DFDLResult};

impl PropertyStore {
    /// Copies missing local properties, assertions, and setVariables from `other` into `self` (test helper).
    ///
    /// Discards any `Err` returned by `try_extend`.
    #[cfg(test)]
    pub fn extend(&mut self, other: &PropertyStore) {
        let _ = self.try_extend(other);
    }

    /// Fallibly and atomically merges missing local properties, assertions, and statements from `other` into `self`.
    ///
    /// Delegates to `try_apply_layer` with `PropertyMergePolicy::FillMissing`.
    /// On error (e.g., capacity limit or allocation failure), `self` is guaranteed unchanged.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if binding capacity or memory reservation fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn try_extend(&mut self, other: &PropertyStore) -> DFDLResult<()> {
        self.try_apply_layer(other, PropertyMergePolicy::FillMissing)
    }

    /// Copies local properties, assertions, and setVariables from `other` into `self`,
    /// excluding any property keys already defined in `exclude` (test helper).
    ///
    /// Discards any `Err` returned by `try_extend_excluding`.
    #[cfg(test)]
    pub fn extend_excluding(&mut self, other: &PropertyStore, exclude: &PropertyStore) {
        let _ = self.try_extend_excluding(other, exclude);
    }

    /// Fallibly and atomically merges `other` into `self`, excluding keys present in `exclude`.
    ///
    /// Delegates to `try_apply_layer` with `PropertyMergePolicy::FillMissingExcluding`.
    /// On error, `self` is guaranteed unchanged.
    ///
    /// # Arguments
    /// * `other` — Lower-precedence source store (e.g., base `xs:simpleType` or default format).
    /// * `exclude` — Higher-precedence blocker store whose keys prevent fallback from `other`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if binding capacity or memory reservation fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn try_extend_excluding(
        &mut self,
        other: &PropertyStore,
        exclude: &PropertyStore,
    ) -> DFDLResult<()> {
        self.try_apply_layer(other, PropertyMergePolicy::FillMissingExcluding { exclude })
    }

    /// Fallibly and atomically merges missing property bindings from `other` that are not
    /// present in `exclude`, preserving per-binding namespace/line provenance without duplicating
    /// statements, discriminators, or metadata (`HIR-04`, `HIR-03`).
    ///
    /// Equivalent to `try_extend_excluding` with `bindings_only = true`, merging bindings and
    /// non-conflicting namespaces while skipping `asserts`, variable statements, `union_members`,
    /// `discriminator_count`, and `PropertyMeta`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if binding capacity or memory reservation fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn try_extend_bindings_excluding(
        &mut self,
        other: &PropertyStore,
        exclude: &PropertyStore,
    ) -> DFDLResult<()> {
        self.try_apply_layer_inner(
            other,
            PropertyMergePolicy::FillMissingExcluding { exclude },
            true,
        )
    }

    /// Overrides local properties, assertions, and setVariables with those from `other` (test helper).
    ///
    /// Discards any `Err` returned by `try_override_with`.
    #[cfg(test)]
    pub fn override_with(&mut self, other: &PropertyStore) {
        let _ = self.try_override_with(other);
    }

    /// Fallibly and atomically overrides local properties, assertions, and statements with `other`.
    ///
    /// Delegates to `try_apply_layer` with `PropertyMergePolicy::LocalOverride`.
    /// On error, `self` is guaranteed unchanged.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if binding capacity or memory reservation fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn try_override_with(&mut self, other: &PropertyStore) -> DFDLResult<()> {
        self.try_apply_layer(other, PropertyMergePolicy::LocalOverride)
    }

    /// Merges missing parent properties into this property store (test helper).
    ///
    /// Discards any `Err` returned by `try_merge`.
    #[cfg(test)]
    pub fn merge(&mut self, parent: &PropertyStore) {
        let _ = self.try_merge(parent);
    }

    /// Fallibly and atomically merges missing inheritable parent properties into `self`.
    ///
    /// Alias for `try_merge_parent`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if binding capacity or memory reservation fails.
    pub fn try_merge(&mut self, parent: &PropertyStore) -> DFDLResult<()> {
        self.try_merge_parent(parent)
    }

    /// Merges missing inheritable properties from `parent` (test helper).
    ///
    /// Discards any `Err` returned by `try_merge_parent`.
    #[cfg(test)]
    pub fn merge_parent(&mut self, parent: &PropertyStore) {
        let _ = self.try_merge_parent(parent);
    }

    /// Fallibly and atomically merges missing inheritable properties from `parent`.
    ///
    /// Delegates to `try_apply_layer` with `PropertyMergePolicy::LexicalInheritance`,
    /// copying only keys where `PropertyKeyName::is_inheritable()` holds.
    /// On error, `self` is guaranteed unchanged.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if binding capacity or memory reservation fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158)
    pub fn try_merge_parent(&mut self, parent: &PropertyStore) -> DFDLResult<()> {
        self.try_apply_layer(parent, PropertyMergePolicy::LexicalInheritance)
    }

    /// Centralized, transactional property merge dispatcher implementing [`PropertyMergePolicy`].
    ///
    /// Validates binding capacities and reserves memory before mutating `self` so any
    /// error returns cleanly without partial state mutation (`HIR-04`), while preserving
    /// per-binding lexical namespace provenance and source line metadata (`HIR-03`).
    ///
    /// # Arguments
    /// * `other` — Source property store layer to merge from.
    /// * `policy` — Conflict resolution and inheritance policy.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if the merged binding count would exceed
    /// `effective_max_bindings()`, overflows `usize`, or fails vector capacity reservation.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158)
    pub fn try_apply_layer(
        &mut self,
        other: &PropertyStore,
        policy: PropertyMergePolicy<'_>,
    ) -> DFDLResult<()> {
        self.try_apply_layer_inner(other, policy, false)
    }

    /// Internal transactional merge implementation parameterized by `bindings_only`.
    ///
    /// Executes in four phases so any limit or allocation error leaves `self` untouched:
    /// 1. Count net new bindings required under `policy` and verify `effective_max_bindings()`.
    /// 2. Reserve capacity upfront across `bindings`, statements, errors, and namespaces.
    /// 3. Merge non-lexical namespaces and apply/remap bindings with per-binding `NsEnvId`.
    /// 4. If neither `bindings_only` nor `LexicalInheritance`, merge statements, deferred errors,
    ///    `union_members`, `discriminator_count`, and `PropertyMeta`.
    fn try_apply_layer_inner(
        &mut self,
        other: &PropertyStore,
        policy: PropertyMergePolicy<'_>,
        bindings_only: bool,
    ) -> DFDLResult<()> {
        // Snapshot whether `self` already defines any `xs:enumeration` facet before mutating `bindings`.
        let self_has_enums = self
            .index
            .contains_key(&PropertyKeyName::Known(PropertyKey::Enumeration));

        let new_binding_count = self.count_new_layer_bindings(other, policy, self_has_enums);

        // Enforce checked addition and capacity ceiling before any vector allocation or mutation.
        let total_bindings = self
            .bindings
            .len()
            .checked_add(new_binding_count)
            .ok_or_else(|| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::OutOfMemory,
                    "Resource Limit Error: PropertyStore binding count overflow",
                )
            })?;
        if total_bindings > self.effective_max_bindings() {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::CompileGraphCap,
                "Resource Limit Error: PropertyStore binding capacity exceeded",
            ));
        }

        // Phase 2: Pre-reserve capacity for all mutated vectors to maintain transactional atomicity.
        let reserve_err = |_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "Resource Limit Error: PropertyStore allocation failed",
            )
        };
        self.bindings
            .try_reserve(new_binding_count)
            .map_err(reserve_err)?;

        // Lexical inheritance only copies inheritable bindings (and doc_key/target_ns), not statements or namespaces.
        if !matches!(policy, PropertyMergePolicy::LexicalInheritance) {
            // Skip statement/error reservations when `bindings_only` is requested.
            if !bindings_only {
                self.asserts
                    .try_reserve(other.asserts.len())
                    .map_err(reserve_err)?;
                self.set_variables
                    .try_reserve(other.set_variables.len())
                    .map_err(reserve_err)?;
                self.new_variable_instances
                    .try_reserve(other.new_variable_instances.len())
                    .map_err(reserve_err)?;
                self.deferred_schema_errors
                    .try_reserve(other.deferred_schema_errors.len())
                    .map_err(reserve_err)?;
            }
            self.in_scope_namespaces
                .try_reserve(other.in_scope_namespaces.len())
                .map_err(reserve_err)?;
        }

        // Pre-check done; merge non-default prefixes when self already has its own scope so an
        // imported/included schema's default `xmlns` never shadows unqualified references in self.
        if !matches!(policy, PropertyMergePolicy::LexicalInheritance) {
            if self.in_scope_namespaces.is_empty() {
                // `self` has no prior namespace scope, so inherit all entries including default `xmlns`.
                for (prefix, uri) in &other.in_scope_namespaces {
                    if !self.in_scope_namespaces.iter().any(|(p, _)| p == prefix) {
                        try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()))?;
                    }
                }
            } else {
                // `self` already has a scope: import only prefixed bindings so default `xmlns` stays local.
                for (prefix, uri) in &other.in_scope_namespaces {
                    if !prefix.is_empty()
                        && !self.in_scope_namespaces.iter().any(|(p, _)| p == prefix)
                    {
                        try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()))?;
                    }
                }
            }
        }

        self.apply_layer_bindings(other, policy, self_has_enums)?;

        // Phase 4: Early return for binding-only merges and lexical parent inheritance.
        if bindings_only || matches!(policy, PropertyMergePolicy::LexicalInheritance) {
            if matches!(policy, PropertyMergePolicy::LexicalInheritance) {
                // Propagate document origin and targetNamespace from lexical parent when unset locally.
                if let Some(ref parent_meta) = other.meta {
                    if self.meta().doc_key.is_none() {
                        if let Some(ref dk) = parent_meta.doc_key {
                            self.meta_mut().doc_key = Some(dk.clone());
                        }
                    }
                    if self.meta().target_ns.is_none() {
                        if let Some(ref tns) = parent_meta.target_ns {
                            self.meta_mut().target_ns = Some(tns.clone());
                        }
                    }
                }
            }
            return Ok(());
        }

        self.merge_layer_statements_and_meta(other, policy)
    }

    /// Counts how many bindings from `other` will append (rather than overwrite in place) under `policy`.
    fn count_new_layer_bindings(
        &self,
        other: &PropertyStore,
        policy: PropertyMergePolicy<'_>,
        self_has_enums: bool,
    ) -> usize {
        // Phase 1: Dry-run count of bindings that will actually be appended (overrides in-place add 0).
        let mut new_binding_count: usize = 0;
        for binding in &other.bindings {
            match policy {
                PropertyMergePolicy::LexicalInheritance => {
                    // Only inheritable keys absent from `self` are copied from lexical parents.
                    if binding.key.is_inheritable() && self.lookup_key_name(&binding.key).is_none()
                    {
                        new_binding_count = new_binding_count.saturating_add(1);
                    }
                }
                PropertyMergePolicy::LocalOverride => {
                    // Multi-valued facets append rather than overwriting slot 0; `pattern` always appends,
                    // while `enumeration` and `repValue:*` deduplicate by `(key, value)`.
                    if binding.key.starts_with("repValue:")
                        || binding.key == "enumeration"
                        || binding.key == "pattern"
                    {
                        // `pattern` always appends; `enumeration` and `repValue:*` skip exact `(key, value)` duplicates.
                        if binding.key == "pattern"
                            || !self
                                .bindings
                                .iter()
                                .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if !self.index.contains_key(&binding.key) {
                        // New single-valued key requires a fresh slot; existing keys overwrite in place.
                        new_binding_count = new_binding_count.saturating_add(1);
                    }
                }
                PropertyMergePolicy::FillMissing => {
                    // `repValue:*` mappings merge individually by `(key, value)`; `enumeration` facets
                    // are blocked once `self` declares any enumeration.
                    if binding.key.starts_with("repValue:") {
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if binding.key == "enumeration" {
                        // Only inherit base enumerations if `self` declared none of its own.
                        if !self_has_enums
                            && !self
                                .bindings
                                .iter()
                                .any(|b| b.key == "enumeration" && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if !self.index.contains_key(&binding.key) {
                        new_binding_count = new_binding_count.saturating_add(1);
                    }
                }
                PropertyMergePolicy::FillMissingExcluding { exclude } => {
                    // Same facet rules as `FillMissing`, plus `exclude` blocks standard fallback keys.
                    if binding.key.starts_with("repValue:") {
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if binding.key == "enumeration" {
                        // Skip base enumerations when `self` already narrowed the enumeration set.
                        if !self_has_enums
                            && !self
                                .bindings
                                .iter()
                                .any(|b| b.key == "enumeration" && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if !exclude.index.contains_key(&binding.key)
                        && !self.index.contains_key(&binding.key)
                    {
                        new_binding_count = new_binding_count.saturating_add(1);
                    }
                }
            }
        }

        new_binding_count
    }

    /// Remaps namespace environments and applies qualifying bindings from `other` under `policy`.
    fn apply_layer_bindings(
        &mut self,
        other: &PropertyStore,
        policy: PropertyMergePolicy<'_>,
        self_has_enums: bool,
    ) -> DFDLResult<()> {
        // Phase 3: Remap each qualifying binding's namespace handle into `self` and apply per policy.
        for binding in &other.bindings {
            // Preserve the binding's original lexical namespace table if it differs from `self`.
            let remap_binding =
                |store: &mut Self, b: &PropertyBinding| -> DFDLResult<PropertyBinding> {
                    let src_ns = other.binding_namespaces_by_id(b.ns_env);
                    // Intern a distinct namespace table into `store`, or collapse to `INHERITED` when identical.
                    let ns_env =
                        if !src_ns.is_empty() && src_ns != store.in_scope_namespaces.as_slice() {
                            store.intern_ns_env(src_ns)?
                        } else {
                            NsEnvId::INHERITED
                        };
                    Ok(PropertyBinding {
                        key: b.key.clone(),
                        value: b.value.clone(),
                        ns_env,
                        source_line: b.source_line,
                    })
                };

            match policy {
                PropertyMergePolicy::LexicalInheritance => {
                    // Inherit only properties marked `is_inheritable()` that are not already bound locally.
                    if binding.key.is_inheritable() && self.lookup_key_name(&binding.key).is_none()
                    {
                        let mapped = remap_binding(self, binding)?;
                        self.push_binding_indexed(mapped)?;
                    }
                }
                PropertyMergePolicy::LocalOverride => {
                    if binding.key.starts_with("repValue:")
                        || binding.key == "enumeration"
                        || binding.key == "pattern"
                    {
                        // Append multi-valued facet bindings (`pattern` unconditionally; others deduplicated).
                        if binding.key == "pattern"
                            || !self
                                .bindings
                                .iter()
                                .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            let mapped = remap_binding(self, binding)?;
                            self.push_binding_indexed(mapped)?;
                        }
                    } else if let Some(&idx) = self.index.get(&binding.key) {
                        // Overwrite single-valued property in place; keep existing line if override omits it.
                        let mapped = remap_binding(self, binding)?;
                        if let Some(slot) = self.bindings.get_mut(idx) {
                            slot.value = mapped.value;
                            slot.ns_env = mapped.ns_env;
                            if mapped.source_line.is_some() {
                                slot.source_line = mapped.source_line;
                            }
                        }
                    } else {
                        // Key absent locally: append and index the incoming override binding.
                        let mapped = remap_binding(self, binding)?;
                        self.push_binding_indexed(mapped)?;
                    }
                }
                PropertyMergePolicy::FillMissing => {
                    if binding.key.starts_with("repValue:") {
                        // Merge missing `repValue:<enum>` mappings individually.
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            let mapped = remap_binding(self, binding)?;
                            self.push_binding_indexed(mapped)?;
                        }
                    } else if binding.key == "enumeration" {
                        // Fill base enumerations only when `self` has no local enumerations.
                        if !self_has_enums
                            && !self
                                .bindings
                                .iter()
                                .any(|b| b.key == "enumeration" && b.value == binding.value)
                        {
                            let mapped = remap_binding(self, binding)?;
                            self.push_binding_indexed(mapped)?;
                        }
                    } else if !self.index.contains_key(&binding.key) {
                        // Fill single-valued property only if not set locally.
                        let mapped = remap_binding(self, binding)?;
                        self.push_binding_indexed(mapped)?;
                    }
                }
                PropertyMergePolicy::FillMissingExcluding { exclude } => {
                    if binding.key.starts_with("repValue:") {
                        // `repValue:*` keys bypass `exclude` and deduplicate directly against `self`.
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            let mapped = remap_binding(self, binding)?;
                            self.push_binding_indexed(mapped)?;
                        }
                    } else if binding.key == "enumeration" {
                        // Fill base enumerations only when `self` has no local enumerations.
                        if !self_has_enums
                            && !self
                                .bindings
                                .iter()
                                .any(|b| b.key == "enumeration" && b.value == binding.value)
                        {
                            let mapped = remap_binding(self, binding)?;
                            self.push_binding_indexed(mapped)?;
                        }
                    } else if !exclude.index.contains_key(&binding.key)
                        && !self.index.contains_key(&binding.key)
                    {
                        // Fill key only if absent from both the blocker store `exclude` and `self`.
                        let mapped = remap_binding(self, binding)?;
                        self.push_binding_indexed(mapped)?;
                    }
                }
            }
        }

        Ok(())
    }

    /// Merges assertions, variables, deferred errors, union members, discriminators, and metadata.
    fn merge_layer_statements_and_meta(
        &mut self,
        other: &PropertyStore,
        policy: PropertyMergePolicy<'_>,
    ) -> DFDLResult<()> {
        let is_override = matches!(policy, PropertyMergePolicy::LocalOverride);
        // Merge assertions in attachment order.
        for assert in &other.asserts {
            try_push(&mut self.asserts, assert.clone())?;
        }
        // Merge `dfdl:setVariable` statements keyed by resolved QName, preserving aligned line metadata.
        for (idx, (k, v)) in other.set_variables.iter().enumerate() {
            let line = other.meta().set_variable_lines.get(idx).copied().flatten();
            if let Some(pos) = self.set_variables.iter().position(|(name, _)| name == k) {
                // Overwrite existing variable assignment only under `LocalOverride`.
                if is_override {
                    if let Some(slot) = self.set_variables.get_mut(pos) {
                        slot.1 = v.clone();
                    }
                    // Keep `set_variable_lines` aligned with `pos` when line tracking is active.
                    if line.is_some()
                        || self
                            .meta
                            .as_deref()
                            .is_some_and(|m| !m.set_variable_lines.is_empty())
                    {
                        let total_vars = self.set_variables.len();
                        let lines = &mut self.meta_mut().set_variable_lines;
                        if lines.len() <= pos {
                            lines.resize(total_vars, None);
                        }
                        if let Some(line_slot) = lines.get_mut(pos) {
                            *line_slot = line;
                        }
                    }
                }
            } else {
                // Append unseen `setVariable` statement along with its source line.
                self.add_set_variable_qname_with_line(k.clone(), v, line);
            }
        }
        // Merge `dfdl:newVariableInstance` declarations keyed by resolved QName with aligned line metadata.
        for (idx, (k, v)) in other.new_variable_instances.iter().enumerate() {
            let line = other
                .meta()
                .new_variable_instance_lines
                .get(idx)
                .copied()
                .flatten();
            if let Some(pos) = self
                .new_variable_instances
                .iter()
                .position(|(name, _)| name == k)
            {
                // Overwrite existing `newVariableInstance` default only under `LocalOverride`.
                if is_override {
                    if let Some(slot) = self.new_variable_instances.get_mut(pos) {
                        slot.1 = v.clone();
                    }
                    // Keep `new_variable_instance_lines` aligned with `pos` when line tracking is active.
                    if line.is_some()
                        || self
                            .meta
                            .as_deref()
                            .is_some_and(|m| !m.new_variable_instance_lines.is_empty())
                    {
                        let total_nvi = self.new_variable_instances.len();
                        let lines = &mut self.meta_mut().new_variable_instance_lines;
                        if lines.len() <= pos {
                            lines.resize(total_nvi, None);
                        }
                        if let Some(line_slot) = lines.get_mut(pos) {
                            *line_slot = line;
                        }
                    }
                }
            } else {
                // Append unseen `newVariableInstance` declaration along with its source line.
                self.add_new_variable_instance_qname_with_line(k.clone(), v.as_deref(), line);
            }
        }
        // Propagate deferred schema diagnostics, fallback union members, discriminators, and metadata.
        for err in &other.deferred_schema_errors {
            try_push(&mut self.deferred_schema_errors, err.clone())?;
        }
        // Inherit `union_members` only during fill merges when `self` has none of its own.
        if !is_override && self.union_members.is_empty() && !other.union_members.is_empty() {
            self.union_members = other.union_members.clone();
        }
        self.discriminator_count = self
            .discriminator_count
            .saturating_add(other.discriminator_count);
        // Merge non-empty `PropertyMeta` according to the active layer policy.
        if let Some(ref other_meta) = other.meta {
            if !other_meta.is_empty() {
                match policy {
                    PropertyMergePolicy::LocalOverride => self.meta_mut().override_from(other_meta),
                    PropertyMergePolicy::FillMissingExcluding { exclude } => {
                        self.meta_mut()
                            .extend_from(other_meta, exclude.meta.as_deref());
                    }
                    PropertyMergePolicy::FillMissing => {
                        self.meta_mut().extend_from(other_meta, None)
                    }
                    PropertyMergePolicy::LexicalInheritance => {}
                }
            }
        }
        Ok(())
    }

}
