//! Scoped property storage and inheritance manipulation.
//!
//! Follows DFDL 1.0 Specification §6.3, §7, and §8.1.
//! Handles property bindings, assertions, variables, enumerations, and parent merging.
//!
//! Normative reference: [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077), [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086), [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088), [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095).

extern crate alloc;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::CompiledAssert;
use crate::util::try_push;

use super::entities::validate_dfdl_property_entities;
use super::keys::{NsEnvId, PropertyBinding, PropertyKey, PropertyKeyName};
use super::meta::{EMPTY_META, PropertyMeta};

/// Explicit resolution policy governing how properties from a source [`PropertyStore`]
/// are merged into a destination [`PropertyStore`] (DFDL 1.0 §8.1, §10, §13).
#[derive(Debug, Clone, Copy)]
pub enum PropertyMergePolicy<'a> {
    /// Incoming properties override existing local bindings (e.g., `element/@ref` over global declaration).
    LocalOverride,
    /// Incoming properties fill only keys absent locally (e.g., `dfdl:ref`, `<dfdl:format>`).
    FillMissing,
    /// Incoming properties fill absent keys unless present in `exclude` (e.g., `xs:simpleType` restriction base).
    FillMissingExcluding {
        /// Store whose keys block lower-precedence inheritance.
        exclude: &'a PropertyStore,
    },
    /// Parent lexical scope fills missing keys ONLY when [`PropertyKeyName::is_inheritable`] holds (§13).
    LexicalInheritance,
}

/// Scoped property store handling property binding and inheritance resolution.
#[derive(Debug, Clone, Default)]
pub struct PropertyStore {
    pub(crate) bindings: Vec<PropertyBinding>,
    pub(crate) index: BTreeMap<PropertyKeyName, usize>,
    pub(crate) asserts: Vec<CompiledAssert>,
    pub(crate) set_variables: Vec<(crate::types::QName, String)>,
    pub(crate) new_variable_instances: Vec<(crate::types::QName, Option<String>)>,
    /// Number of discriminator statements attached locally.
    pub discriminator_count: usize,
    pub(crate) deferred_schema_errors: Vec<String>,
    pub(crate) in_scope_namespaces: Vec<(String, String)>,
    /// Facet property stores of `xs:union` member simpleTypes.
    pub union_members: Vec<PropertyStore>,
    /// Lazily allocated compiler-internal metadata (`__doc_key`, `element_ref`, diagnostics, etc.).
    pub(crate) meta: Option<Box<PropertyMeta>>,
}

impl PartialEq for PropertyStore {
    fn eq(&self, other: &Self) -> bool {
        self.bindings == other.bindings
            && self.asserts == other.asserts
            && self.set_variables == other.set_variables
            && self.new_variable_instances == other.new_variable_instances
            && self.discriminator_count == other.discriminator_count
            && self.deferred_schema_errors == other.deferred_schema_errors
            && self.in_scope_namespaces == other.in_scope_namespaces
            && self.union_members == other.union_members
            && self.meta() == other.meta()
    }
}

impl Eq for PropertyStore {}

impl PropertyStore {
    /// Constructs an empty [`PropertyStore`].
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            bindings: Vec::new(),
            index: BTreeMap::new(),
            asserts: Vec::new(),
            set_variables: Vec::new(),
            new_variable_instances: Vec::new(),
            discriminator_count: 0,
            deferred_schema_errors: Vec::new(),
            in_scope_namespaces: Vec::new(),
            union_members: Vec::new(),
            meta: None,
        }
    }

    /// Returns read-only compiler-internal metadata for this property store without allocating.
    #[inline]
    #[must_use]
    pub fn meta(&self) -> &PropertyMeta {
        self.meta.as_deref().unwrap_or(&EMPTY_META)
    }

    /// Returns mutable compiler-internal metadata for this property store, allocating lazily on demand.
    #[inline]
    pub fn meta_mut(&mut self) -> &mut PropertyMeta {
        self.meta.get_or_insert_with(|| Box::new(PropertyMeta::new()))
    }

    /// Returns this store's `doc_key` if set, falling back to `parent`'s `doc_key`.
    #[inline]
    #[must_use]
    pub fn doc_key_or_inherited<'a>(&'a self, parent: Option<&'a PropertyStore>) -> Option<&'a str> {
        self.meta()
            .doc_key
            .as_deref()
            .or_else(|| parent.and_then(|p| p.meta().doc_key.as_deref()))
    }

    /// Returns resolved `xs:union` member property stores.
    #[inline]
    #[must_use]
    pub fn union_members(&self) -> &[PropertyStore] {
        &self.union_members
    }

    /// Replaces the resolved `xs:union` member property stores.
    #[inline]
    pub fn set_union_members(&mut self, members: Vec<PropertyStore>) {
        self.union_members = members;
    }

    /// Appends one `xs:union` member property store.
    #[inline]
    pub fn add_union_member(&mut self, member: PropertyStore) {
        let _ = try_push(&mut self.union_members, member);
    }

    #[inline]
    fn effective_max_bindings(&self) -> usize {
        self.meta
            .as_deref()
            .and_then(|m| m.max_bindings_limit)
            .unwrap_or(crate::limits::MAX_COMPILE_PROPERTY_BINDINGS)
    }

    /// Configures a strict binding capacity ceiling for deterministic resource-limit tests.
    #[cfg(test)]
    pub(crate) fn set_max_bindings_for_test(&mut self, max_bindings: usize) {
        self.meta_mut().max_bindings_limit = Some(max_bindings);
    }

    fn push_binding_indexed(&mut self, binding: PropertyBinding) -> DFDLResult<()> {
        let max_bindings = self.effective_max_bindings();
        if self.bindings.len() >= max_bindings {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Resource Limit Error: PropertyStore binding capacity exceeded",
            ));
        }
        let idx = self.bindings.len();
        let key = binding.key.clone();
        try_push(&mut self.bindings, binding)?;
        self.index.entry(key).or_insert(idx);
        Ok(())
    }

    /// Interns a lexical namespace environment in [`PropertyMeta::ns_envs`] and returns its handle.
    pub fn intern_ns_env(&mut self, ns: &[(String, String)]) -> DFDLResult<NsEnvId> {
        if ns.is_empty() || ns == self.in_scope_namespaces.as_slice() {
            return Ok(NsEnvId::INHERITED);
        }
        let envs = &mut self.meta_mut().ns_envs;
        if let Some(pos) = envs.iter().position(|existing| existing.as_slice() == ns) {
            let id_raw = u32::try_from(pos.saturating_add(1)).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Resource Limit Error: PropertyStore namespace environment table overflow",
                )
            })?;
            return Ok(NsEnvId(id_raw));
        }
        let next_idx = envs.len().saturating_add(1);
        let id_raw = u32::try_from(next_idx).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Resource Limit Error: PropertyStore namespace environment table overflow",
            )
        })?;
        try_push(envs, ns.to_vec())?;
        Ok(NsEnvId(id_raw))
    }

    /// Returns the lexical namespace environment associated with `ns_env`, falling back to `self.in_scope_namespaces`.
    #[inline]
    #[must_use]
    pub fn binding_namespaces_by_id(&self, ns_env: NsEnvId) -> &[(String, String)] {
        if ns_env == NsEnvId::INHERITED {
            return &self.in_scope_namespaces;
        }
        let idx = (ns_env.0 as usize).saturating_sub(1);
        self.meta()
            .ns_envs
            .get(idx)
            .map_or(self.in_scope_namespaces.as_slice(), Vec::as_slice)
    }

    /// Returns the effective lexical namespace bindings for a property key (preserving imported/format provenance).
    #[inline]
    #[must_use]
    pub fn binding_namespaces(&self, key: impl Into<PropertyKeyName>) -> &[(String, String)] {
        let prop_name = key.into();
        if let Some(&idx) = self.index.get(&prop_name) {
            if let Some(binding) = self.bindings.get(idx) {
                return self.binding_namespaces_by_id(binding.ns_env);
            }
        }
        &self.in_scope_namespaces
    }

    /// Returns the recorded 1-based XML source line for a property key, if present.
    #[inline]
    #[must_use]
    pub fn binding_source_line(&self, key: impl Into<PropertyKeyName>) -> Option<u32> {
        let prop_name = key.into();
        self.index
            .get(&prop_name)
            .and_then(|&idx| self.bindings.get(idx))
            .and_then(|b| b.source_line)
    }

    fn rebuild_index(&mut self) {
        self.index.clear();
        for (idx, binding) in self.bindings.iter().enumerate() {
            self.index.entry(binding.key.clone()).or_insert(idx);
        }
    }

    /// Returns the in-scope namespace bindings associated with this property store.
    #[inline]
    #[must_use]
    pub fn in_scope_namespaces(&self) -> &[(String, String)] {
        &self.in_scope_namespaces
    }

    /// Sets the in-scope namespace bindings associated with this property store.
    pub fn set_in_scope_namespaces(&mut self, ns: Vec<(String, String)>) {
        self.in_scope_namespaces = ns;
    }

    /// Adds namespace bindings to the in-scope namespaces of this property store.
    pub fn add_namespaces(&mut self, ns: &[(String, String)]) {
        for (prefix, uri) in ns {
            if !self.in_scope_namespaces.iter().any(|(p, _)| p == prefix) {
                let _ = try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()));
            }
        }
    }

    /// Adds or updates namespace bindings in the in-scope namespaces of this property store.
    ///
    /// If a prefix is already bound, its URI is updated to reflect inner XML shadowing.
    pub fn update_namespaces(&mut self, ns: &[(String, String)]) {
        for (prefix, uri) in ns {
            if let Some(existing) = self.in_scope_namespaces.iter_mut().find(|(p, _)| p == prefix) {
                existing.1 = uri.clone();
            } else {
                let _ = try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()));
            }
        }
    }

    /// Returns `true` if the property store contains no bindings, statements, namespaces, validation errors, or metadata.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.asserts.is_empty()
            && self.set_variables.is_empty()
            && self.new_variable_instances.is_empty()
            && self.deferred_schema_errors.is_empty()
            && self.discriminator_count == 0
            && self.union_members.is_empty()
            && self.in_scope_namespaces.is_empty()
            && self.meta.as_deref().is_none_or(PropertyMeta::is_empty)
    }

    /// Resolves a variable reference or declaration name using `self.in_scope_namespaces`.
    #[must_use]
    fn resolve_variable_qname(&self, var_name: &str) -> crate::types::QName {
        let parsed = crate::types::QName::parse(var_name);
        if let Some(ref pfx) = parsed.prefix {
            if let Some((_, uri)) = self
                .in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == pfx)
            {
                return crate::types::QName::with_namespace(
                    uri.as_str(),
                    parsed.local_name.as_str(),
                    Some(pfx.as_str()),
                );
            }
        } else if parsed.namespace.is_some() {
            return parsed;
        } else if let Some((_, uri)) = self
            .in_scope_namespaces
            .iter()
            .rev()
            .find(|(p, _)| p.is_empty())
        {
            if !uri.is_empty() {
                return crate::types::QName::with_namespace(
                    uri.as_str(),
                    parsed.local_name.as_str(),
                    None,
                );
            }
        }
        crate::types::QName::local(parsed.local_name.as_str())
    }

    /// Adds a DFDL setVariable declaration to this property store (§7.7).
    pub fn add_set_variable(&mut self, var_name: &str, value_expr: &str) {
        let qname = self.resolve_variable_qname(var_name);
        self.add_set_variable_qname(qname, value_expr);
    }

    /// Adds a pre-resolved QName `dfdl:setVariable` declaration to this property store (§7.7).
    pub fn add_set_variable_qname(&mut self, qname: crate::types::QName, value_expr: &str) {
        self.add_set_variable_qname_with_line(qname, value_expr, None);
    }

    /// Adds a pre-resolved QName `dfdl:setVariable` declaration along with its optional source line number.
    pub fn add_set_variable_qname_with_line(
        &mut self,
        qname: crate::types::QName,
        value_expr: &str,
        source_line: Option<usize>,
    ) {
        let prev_len = self.set_variables.len();
        if try_push(&mut self.set_variables, (qname, value_expr.to_string())).is_ok()
            && (source_line.is_some()
                || self
                    .meta
                    .as_deref()
                    .is_some_and(|m| !m.set_variable_lines.is_empty()))
        {
            let lines = &mut self.meta_mut().set_variable_lines;
            if lines.len() < prev_len {
                lines.resize(prev_len, None);
            }
            lines.push(source_line);
        }
    }

    /// Adds a DFDL newVariableInstance declaration to this property store (§7.7).
    pub fn add_new_variable_instance(&mut self, var_name: &str, default_val_expr: Option<&str>) {
        let qname = self.resolve_variable_qname(var_name);
        self.add_new_variable_instance_qname(qname, default_val_expr);
    }

    /// Adds a pre-resolved QName `dfdl:newVariableInstance` declaration to this property store (§7.7).
    pub fn add_new_variable_instance_qname(
        &mut self,
        qname: crate::types::QName,
        default_val_expr: Option<&str>,
    ) {
        self.add_new_variable_instance_qname_with_line(qname, default_val_expr, None);
    }

    /// Adds a pre-resolved QName `dfdl:newVariableInstance` declaration with an optional source line number.
    pub fn add_new_variable_instance_qname_with_line(
        &mut self,
        qname: crate::types::QName,
        default_val_expr: Option<&str>,
        source_line: Option<usize>,
    ) {
        let prev_len = self.new_variable_instances.len();
        if try_push(
            &mut self.new_variable_instances,
            (
                qname,
                default_val_expr.map(alloc::string::ToString::to_string),
            ),
        )
        .is_ok()
            && (source_line.is_some()
                || self
                    .meta
                    .as_deref()
                    .is_some_and(|m| !m.new_variable_instance_lines.is_empty()))
        {
            let lines = &mut self.meta_mut().new_variable_instance_lines;
            if lines.len() < prev_len {
                lines.resize(prev_len, None);
            }
            lines.push(source_line);
        }
    }

    /// Adds a recorded assertion definition error to be reported during term validation.
    pub fn add_deferred_schema_error(&mut self, err: &str) {
        let _ = try_push(&mut self.deferred_schema_errors, err.to_string());
    }

    /// Returns recorded assertion definition errors for this property store.
    #[inline]
    #[must_use]
    pub fn deferred_schema_errors(&self) -> &[String] {
        &self.deferred_schema_errors
    }

    /// Returns recorded newVariableInstances declarations on this property store.
    #[inline]
    #[must_use]
    pub fn new_variable_instances(&self) -> &[(crate::types::QName, Option<String>)] {
        &self.new_variable_instances
    }

    /// Returns recorded setVariable statements on this property store.
    #[inline]
    #[must_use]
    pub fn set_variables(&self) -> &[(crate::types::QName, String)] {
        &self.set_variables
    }

    /// Adopts `ns` onto unprefixed targetless `setVariable` and `newVariableInstance`
    /// references during chameleon `xs:include` composition (W3C XSD 1.0 §4.2.1).
    pub fn adopt_chameleon_namespace(&mut self, ns: &crate::types::Namespace) {
        for (qn, _) in &mut self.set_variables {
            if qn.prefix.is_none()
                && qn
                    .namespace
                    .as_ref()
                    .is_none_or(|existing| existing.as_str().is_empty())
            {
                qn.set_namespace(Some(ns.clone()));
            }
        }
        for (qn, _) in &mut self.new_variable_instances {
            if qn.prefix.is_none()
                && qn
                    .namespace
                    .as_ref()
                    .is_none_or(|existing| existing.as_str().is_empty())
            {
                qn.set_namespace(Some(ns.clone()));
            }
        }
    }

    /// Copies missing local properties, assertions, and setVariables from `other` into `self` (test helper).
    #[cfg(test)]
    pub fn extend(&mut self, other: &PropertyStore) {
        let _ = self.try_extend(other);
    }

    /// Fallibly and atomically merges missing local properties, assertions, and statements from `other` into `self`.
    ///
    /// On error (e.g., capacity limit or allocation failure), `self` is guaranteed unchanged.
    pub fn try_extend(&mut self, other: &PropertyStore) -> DFDLResult<()> {
        self.try_apply_layer(other, PropertyMergePolicy::FillMissing)
    }

    /// Copies local properties, assertions, and setVariables from `other` into `self`,
    /// excluding any property keys already defined in `exclude` (test helper).
    #[cfg(test)]
    pub fn extend_excluding(&mut self, other: &PropertyStore, exclude: &PropertyStore) {
        let _ = self.try_extend_excluding(other, exclude);
    }

    /// Fallibly and atomically merges `other` into `self`, excluding keys present in `exclude`.
    ///
    /// On error, `self` is guaranteed unchanged.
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
    #[cfg(test)]
    pub fn override_with(&mut self, other: &PropertyStore) {
        let _ = self.try_override_with(other);
    }

    /// Fallibly and atomically overrides local properties, assertions, and statements with `other`.
    ///
    /// On error, `self` is guaranteed unchanged.
    pub fn try_override_with(&mut self, other: &PropertyStore) -> DFDLResult<()> {
        self.try_apply_layer(other, PropertyMergePolicy::LocalOverride)
    }

    /// Returns reference to attached assert items.
    #[inline]
    #[must_use]
    pub fn asserts(&self) -> &[CompiledAssert] {
        &self.asserts
    }

    /// Returns true if any asserts are attached.
    #[inline]
    #[must_use]
    pub fn has_asserts(&self) -> bool {
        !self.asserts.is_empty()
    }

    /// Merges missing parent properties into this property store (test helper).
    #[cfg(test)]
    pub fn merge(&mut self, parent: &PropertyStore) {
        let _ = self.try_merge(parent);
    }

    /// Fallibly and atomically merges missing inheritable parent properties into `self`.
    pub fn try_merge(&mut self, parent: &PropertyStore) -> DFDLResult<()> {
        self.try_merge_parent(parent)
    }

    /// Merges missing inheritable properties from `parent` (test helper).
    #[cfg(test)]
    pub fn merge_parent(&mut self, parent: &PropertyStore) {
        let _ = self.try_merge_parent(parent);
    }

    /// Fallibly and atomically merges missing inheritable properties from `parent`.
    ///
    /// On error, `self` is guaranteed unchanged.
    pub fn try_merge_parent(&mut self, parent: &PropertyStore) -> DFDLResult<()> {
        self.try_apply_layer(parent, PropertyMergePolicy::LexicalInheritance)
    }

    /// Centralized, transactional property merge dispatcher implementing [`PropertyMergePolicy`].
    ///
    /// Validates binding capacities and reserves memory before mutating `self` so any
    /// error returns cleanly without partial state mutation (`HIR-04`), while preserving
    /// per-binding lexical namespace provenance and source line metadata (`HIR-03`).
    pub fn try_apply_layer(
        &mut self,
        other: &PropertyStore,
        policy: PropertyMergePolicy<'_>,
    ) -> DFDLResult<()> {
        self.try_apply_layer_inner(other, policy, false)
    }

    fn try_apply_layer_inner(
        &mut self,
        other: &PropertyStore,
        policy: PropertyMergePolicy<'_>,
        bindings_only: bool,
    ) -> DFDLResult<()> {
        let self_has_enums = self
            .index
            .contains_key(&PropertyKeyName::Known(PropertyKey::Enumeration));

        let mut new_binding_count: usize = 0;
        let is_override = matches!(policy, PropertyMergePolicy::LocalOverride);
        for binding in &other.bindings {
            match policy {
                PropertyMergePolicy::LexicalInheritance => {
                    if binding.key.is_inheritable() && self.lookup_key_name(&binding.key).is_none()
                    {
                        new_binding_count = new_binding_count.saturating_add(1);
                    }
                }
                PropertyMergePolicy::LocalOverride => {
                    if binding.key.starts_with("repValue:")
                        || binding.key == "enumeration"
                        || binding.key == "pattern"
                    {
                        if binding.key == "pattern"
                            || !self
                                .bindings
                                .iter()
                                .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if !self.index.contains_key(&binding.key) {
                        new_binding_count = new_binding_count.saturating_add(1);
                    }
                }
                PropertyMergePolicy::FillMissing => {
                    if binding.key.starts_with("repValue:") {
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if binding.key == "enumeration" {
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
                    if binding.key.starts_with("repValue:") {
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            new_binding_count = new_binding_count.saturating_add(1);
                        }
                    } else if binding.key == "enumeration" {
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

        let total_bindings = self
            .bindings
            .len()
            .checked_add(new_binding_count)
            .ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Resource Limit Error: PropertyStore binding count overflow",
                )
            })?;
        if total_bindings > self.effective_max_bindings() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Resource Limit Error: PropertyStore binding capacity exceeded",
            ));
        }

        let reserve_err = |_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Resource Limit Error: PropertyStore allocation failed",
            )
        };
        self.bindings
            .try_reserve(new_binding_count)
            .map_err(reserve_err)?;

        if !matches!(policy, PropertyMergePolicy::LexicalInheritance) {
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
                for (prefix, uri) in &other.in_scope_namespaces {
                    if !self.in_scope_namespaces.iter().any(|(p, _)| p == prefix) {
                        try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()))?;
                    }
                }
            } else {
                for (prefix, uri) in &other.in_scope_namespaces {
                    if !prefix.is_empty()
                        && !self.in_scope_namespaces.iter().any(|(p, _)| p == prefix)
                    {
                        try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()))?;
                    }
                }
            }
        }

        for binding in &other.bindings {
            let remap_binding = |store: &mut Self, b: &PropertyBinding| -> DFDLResult<PropertyBinding> {
                let src_ns = other.binding_namespaces_by_id(b.ns_env);
                let ns_env = if !src_ns.is_empty() && src_ns != store.in_scope_namespaces.as_slice()
                {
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
                        let mapped = remap_binding(self, binding)?;
                        if let Some(slot) = self.bindings.get_mut(idx) {
                            slot.value = mapped.value;
                            slot.ns_env = mapped.ns_env;
                            if mapped.source_line.is_some() {
                                slot.source_line = mapped.source_line;
                            }
                        }
                    } else {
                        let mapped = remap_binding(self, binding)?;
                        self.push_binding_indexed(mapped)?;
                    }
                }
                PropertyMergePolicy::FillMissing => {
                    if binding.key.starts_with("repValue:") {
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            let mapped = remap_binding(self, binding)?;
                            self.push_binding_indexed(mapped)?;
                        }
                    } else if binding.key == "enumeration" {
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
                        let mapped = remap_binding(self, binding)?;
                        self.push_binding_indexed(mapped)?;
                    }
                }
                PropertyMergePolicy::FillMissingExcluding { exclude } => {
                    if binding.key.starts_with("repValue:") {
                        if !self
                            .bindings
                            .iter()
                            .any(|b| b.key == binding.key && b.value == binding.value)
                        {
                            let mapped = remap_binding(self, binding)?;
                            self.push_binding_indexed(mapped)?;
                        }
                    } else if binding.key == "enumeration" {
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
                        let mapped = remap_binding(self, binding)?;
                        self.push_binding_indexed(mapped)?;
                    }
                }
            }
        }

        if bindings_only || matches!(policy, PropertyMergePolicy::LexicalInheritance) {
            if matches!(policy, PropertyMergePolicy::LexicalInheritance) {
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

        for assert in &other.asserts {
            try_push(&mut self.asserts, assert.clone())?;
        }
        for (idx, (k, v)) in other.set_variables.iter().enumerate() {
            let line = other.meta().set_variable_lines.get(idx).copied().flatten();
            if let Some(pos) = self.set_variables.iter().position(|(name, _)| name == k) {
                if is_override {
                    if let Some(slot) = self.set_variables.get_mut(pos) {
                        slot.1 = v.clone();
                    }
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
                self.add_set_variable_qname_with_line(k.clone(), v, line);
            }
        }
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
                if is_override {
                    if let Some(slot) = self.new_variable_instances.get_mut(pos) {
                        slot.1 = v.clone();
                    }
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
                self.add_new_variable_instance_qname_with_line(k.clone(), v.as_deref(), line);
            }
        }
        for err in &other.deferred_schema_errors {
            try_push(&mut self.deferred_schema_errors, err.clone())?;
        }
        if !is_override && self.union_members.is_empty() && !other.union_members.is_empty() {
            self.union_members = other.union_members.clone();
        }
        self.discriminator_count = self
            .discriminator_count
            .saturating_add(other.discriminator_count);
        if let Some(ref other_meta) = other.meta {
            if !other_meta.is_empty() {
                match policy {
                    PropertyMergePolicy::LocalOverride => self.meta_mut().override_from(other_meta),
                    PropertyMergePolicy::FillMissingExcluding { exclude } => {
                        self.meta_mut()
                            .extend_from(other_meta, exclude.meta.as_deref());
                    }
                    PropertyMergePolicy::FillMissing => self.meta_mut().extend_from(other_meta, None),
                    PropertyMergePolicy::LexicalInheritance => {}
                }
            }
        }
        Ok(())
    }

    /// Adds a DFDL assertion definition to this property store.
    pub fn add_assert(&mut self, test_expr: &str, message: Option<&str>) {
        self.add_assert_with_kind(crate::schema::ir::TestKind::Expression, test_expr, message);
    }

    /// Adds a DFDL assertion definition with explicit TestKind.
    pub fn add_assert_with_kind(
        &mut self,
        test_kind: crate::schema::ir::TestKind,
        test_expr: &str,
        message: Option<&str>,
    ) {
        self.add_assert_with_failure_type(
            test_kind,
            test_expr,
            message,
            crate::schema::ir::FailureType::ProcessingError,
        );
    }

    /// Adds a DFDL assertion definition with explicit TestKind and FailureType.
    pub fn add_assert_with_failure_type(
        &mut self,
        test_kind: crate::schema::ir::TestKind,
        test_expr: &str,
        message: Option<&str>,
        failure_type: crate::schema::ir::FailureType,
    ) {
        let test_ast = if test_kind == crate::schema::ir::TestKind::Expression {
            crate::expr::parse_expr(test_expr).ok()
        } else {
            None
        };
        let compiled_regex = if test_kind == crate::schema::ir::TestKind::Pattern {
            crate::pattern::DfdlRegex::new(test_expr).ok()
        } else {
            None
        };
        let _ = try_push(
            &mut self.asserts,
            CompiledAssert {
                test_kind,
                test_expr: test_expr.to_string(),
                test_ast,
                compiled_regex,
                message: message.map(String::from),
                failure_type,
            },
        );
    }

    /// Validates DFDL entity syntax and validity across all stored property bindings.
    pub fn validate_property_entities(&self) -> DFDLResult<()> {
        for binding in &self.bindings {
            validate_dfdl_property_entities(&binding.key, &binding.value)?;
        }
        Ok(())
    }

    /// Sets or overrides a property key-value binding.
    pub fn set_property(&mut self, key: impl Into<PropertyKeyName>, value: &str) -> DFDLResult<()> {
        self.set_property_with_provenance(key, value, None, None)
    }

    /// Sets or overrides a property binding alongside optional 1-based source line and lexical namespaces.
    pub fn set_property_with_provenance(
        &mut self,
        key: impl Into<PropertyKeyName>,
        value: &str,
        source_line: Option<u32>,
        lexical_ns: Option<&[(String, String)]>,
    ) -> DFDLResult<()> {
        let prop_name = key.into();
        let ns_env = if let Some(ns) = lexical_ns {
            self.intern_ns_env(ns)?
        } else {
            NsEnvId::INHERITED
        };
        if let Some(&idx) = self.index.get(&prop_name) {
            if let Some(binding) = self.bindings.get_mut(idx) {
                binding.value = value.to_string();
                binding.ns_env = ns_env;
                if source_line.is_some() {
                    binding.source_line = source_line;
                }
                return Ok(());
            }
        }
        self.push_binding_indexed(PropertyBinding {
            key: prop_name,
            value: value.to_string(),
            ns_env,
            source_line,
        })
    }

    /// Removes a property binding by [`PropertyKeyName`], [`PropertyKey`], or string key.
    pub fn remove_property(&mut self, key: impl Into<PropertyKeyName>) {
        let prop_name = key.into();
        if self.index.contains_key(&prop_name) {
            self.bindings.retain(|b| b.key != prop_name);
            self.rebuild_index();
        }
    }

    /// Adds an enumeration value facet to this property store.
    pub fn add_enumeration(&mut self, value: &str) -> DFDLResult<()> {
        for b in &self.bindings {
            if b.key == PropertyKeyName::Known(PropertyKey::Enumeration) && b.value == value {
                let msg = alloc::format!(
                    "Schema Definition Error: Enumerations must be unique: duplicate value '{}'",
                    value
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        self.push_binding_indexed(PropertyBinding::new(
            PropertyKeyName::Known(PropertyKey::Enumeration),
            value.to_string(),
        ))
    }

    /// Adds an enumeration representation value mapping for dfdlx:repType.
    pub fn add_enumeration_rep(&mut self, enum_val: &str, rep_val: &str) {
        let _ = self.push_binding_indexed(PropertyBinding::new(
            PropertyKeyName::Custom(alloc::format!("repValue:{}", enum_val)),
            rep_val.to_string(),
        ));
    }

    #[inline]
    #[must_use]
    pub(crate) fn lookup_key_name(&self, key: &PropertyKeyName) -> Option<&str> {
        self.index
            .get(key)
            .and_then(|&idx| self.bindings.get(idx))
            .map(|b| b.value.as_str())
    }

    /// Retrieves an explicitly set local property value by [`PropertyKeyName`], [`PropertyKey`], or string key.
    #[must_use]
    pub fn get_property(&self, key: impl Into<PropertyKeyName>) -> Option<&str> {
        let prop_name = key.into();
        self.lookup_key_name(&prop_name)
    }

    /// Retrieves a property from this store, falling back to `parent` if not set locally.
    #[must_use]
    pub fn get_property_or_inherited<'a>(
        &'a self,
        key: impl Into<PropertyKeyName>,
        parent: Option<&'a PropertyStore>,
    ) -> Option<&'a str> {
        let prop_name = key.into();
        self.lookup_key_name(&prop_name)
            .or_else(|| parent.and_then(|p| p.lookup_key_name(&prop_name)))
    }

    /// Retrieves a property by primary key, falling back to an alternative key on the same store.
    #[must_use]
    pub fn get_property_or_alternative(
        &self,
        key: impl Into<PropertyKeyName>,
        alternative: impl Into<PropertyKeyName>,
    ) -> Option<&str> {
        self.get_property(key)
            .or_else(|| self.get_property(alternative))
    }

    /// Returns a reference slice of all property bindings stored locally.
    #[must_use]
    pub fn bindings(&self) -> &[PropertyBinding] {
        &self.bindings
    }

    /// Resolves property value along lookup chain (local -> supplied parent/default store -> default).
    #[must_use]
    pub fn resolve_property<'a>(
        &'a self,
        parent: Option<&'a PropertyStore>,
        key: impl Into<PropertyKeyName>,
        default_val: &'a str,
    ) -> &'a str {
        self.get_property_or_inherited(key, parent)
            .unwrap_or(default_val)
    }
}
