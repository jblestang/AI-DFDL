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
use super::keys::{PropertyBinding, PropertyKey, PropertyKeyName};
use super::meta::{EMPTY_META, PropertyMeta};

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

    fn push_binding_indexed(&mut self, binding: PropertyBinding) -> DFDLResult<()> {
        let idx = self.bindings.len();
        let key = binding.key.clone();
        try_push(&mut self.bindings, binding)?;
        self.index.entry(key).or_insert(idx);
        Ok(())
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

    /// Copies all local properties, assertions, and setVariables from `other` into `self`.
    pub fn extend(&mut self, other: &PropertyStore) {
        let self_has_enums = self.index.contains_key(&PropertyKeyName::Known(PropertyKey::Enumeration));
        for binding in &other.bindings {
            if binding.key.starts_with("repValue:") {
                if !self.bindings.iter().any(|b| b.key == binding.key && b.value == binding.value) {
                    let _ = self.push_binding_indexed(binding.clone());
                }
            } else if binding.key == "enumeration" {
                if !self_has_enums
                    && !self.bindings.iter().any(|b| b.key == "enumeration" && b.value == binding.value)
                {
                    let _ = self.push_binding_indexed(binding.clone());
                }
            } else if !self.index.contains_key(&binding.key) {
                let _ = self.push_binding_indexed(binding.clone());
            }
        }
        for assert in &other.asserts {
            let _ = try_push(&mut self.asserts, assert.clone());
        }
        for (idx, (k, v)) in other.set_variables.iter().enumerate() {
            if !self.set_variables.iter().any(|(name, _)| name == k) {
                let line = other.meta().set_variable_lines.get(idx).copied().flatten();
                self.add_set_variable_qname_with_line(k.clone(), v, line);
            }
        }
        for (idx, (k, v)) in other.new_variable_instances.iter().enumerate() {
            if !self.new_variable_instances.iter().any(|(name, _)| name == k) {
                let line = other
                    .meta()
                    .new_variable_instance_lines
                    .get(idx)
                    .copied()
                    .flatten();
                self.add_new_variable_instance_qname_with_line(k.clone(), v.as_deref(), line);
            }
        }
        for err in &other.deferred_schema_errors {
            let _ = try_push(&mut self.deferred_schema_errors, err.clone());
        }
        self.add_namespaces(&other.in_scope_namespaces);
        if self.union_members.is_empty() && !other.union_members.is_empty() {
            self.union_members = other.union_members.clone();
        }
        self.discriminator_count = self
            .discriminator_count
            .saturating_add(other.discriminator_count);
        if let Some(ref other_meta) = other.meta {
            if !other_meta.is_empty() {
                self.meta_mut().extend_from(other_meta, None);
            }
        }
    }

    /// Copies local properties, assertions, and setVariables from `other` into `self`,
    /// excluding any property keys already defined in `exclude`.
    pub fn extend_excluding(&mut self, other: &PropertyStore, exclude: &PropertyStore) {
        let self_has_enums = self.index.contains_key(&PropertyKeyName::Known(PropertyKey::Enumeration));
        for binding in &other.bindings {
            if binding.key.starts_with("repValue:") {
                if !self.bindings.iter().any(|b| b.key == binding.key && b.value == binding.value) {
                    let _ = self.push_binding_indexed(binding.clone());
                }
            } else if binding.key == "enumeration" {
                if !self_has_enums
                    && !self.bindings.iter().any(|b| b.key == "enumeration" && b.value == binding.value)
                {
                    let _ = self.push_binding_indexed(binding.clone());
                }
            } else if !exclude.index.contains_key(&binding.key)
                && !self.index.contains_key(&binding.key)
            {
                let _ = self.push_binding_indexed(binding.clone());
            }
        }
        for assert in &other.asserts {
            let _ = try_push(&mut self.asserts, assert.clone());
        }
        for (idx, (k, v)) in other.set_variables.iter().enumerate() {
            if !self.set_variables.iter().any(|(name, _)| name == k) {
                let line = other.meta().set_variable_lines.get(idx).copied().flatten();
                self.add_set_variable_qname_with_line(k.clone(), v, line);
            }
        }
        for (idx, (k, v)) in other.new_variable_instances.iter().enumerate() {
            if !self.new_variable_instances.iter().any(|(name, _)| name == k) {
                let line = other
                    .meta()
                    .new_variable_instance_lines
                    .get(idx)
                    .copied()
                    .flatten();
                self.add_new_variable_instance_qname_with_line(k.clone(), v.as_deref(), line);
            }
        }
        for err in &other.deferred_schema_errors {
            let _ = try_push(&mut self.deferred_schema_errors, err.clone());
        }
        for (prefix, uri) in &other.in_scope_namespaces {
            if !self.in_scope_namespaces.iter().any(|(p, _)| p == prefix) {
                let _ = try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()));
            }
        }
        if self.union_members.is_empty() && !other.union_members.is_empty() {
            self.union_members = other.union_members.clone();
        }
        self.discriminator_count = self
            .discriminator_count
            .saturating_add(other.discriminator_count);
        if let Some(ref other_meta) = other.meta {
            if !other_meta.is_empty() {
                self.meta_mut()
                    .extend_from(other_meta, exclude.meta.as_deref());
            }
        }
    }

    /// Overrides local properties, assertions, and setVariables with those from `other`.
    pub fn override_with(&mut self, other: &PropertyStore) {
        for binding in &other.bindings {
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
                    let _ = self.push_binding_indexed(binding.clone());
                }
            } else if let Some(&idx) = self.index.get(&binding.key) {
                if let Some(slot) = self.bindings.get_mut(idx) {
                    slot.value = binding.value.clone();
                }
            } else {
                let _ = self.push_binding_indexed(binding.clone());
            }
        }
        for assert in &other.asserts {
            let _ = try_push(&mut self.asserts, assert.clone());
        }
        for (idx, (k, v)) in other.set_variables.iter().enumerate() {
            let line = other.meta().set_variable_lines.get(idx).copied().flatten();
            if let Some(pos) = self.set_variables.iter().position(|(name, _)| name == k) {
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
            } else {
                self.add_new_variable_instance_qname_with_line(k.clone(), v.as_deref(), line);
            }
        }
        self.add_namespaces(&other.in_scope_namespaces);
        for err in &other.deferred_schema_errors {
            let _ = try_push(&mut self.deferred_schema_errors, err.clone());
        }
        self.discriminator_count = self
            .discriminator_count
            .saturating_add(other.discriminator_count);
        if let Some(ref other_meta) = other.meta {
            if !other_meta.is_empty() {
                self.meta_mut().override_from(other_meta);
            }
        }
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

    /// Merges missing parent properties into this property store.
    pub fn merge(&mut self, parent: &PropertyStore) {
        self.merge_parent(parent);
    }

    /// Merges missing inheritable properties from `parent` using [`PropertyKeyName::is_inheritable`]
    /// as the single source of truth alongside statement/facet/internal exclusions.
    pub fn merge_parent(&mut self, parent: &PropertyStore) {
        for binding in &parent.bindings {
            if !binding.key.is_inheritable() {
                continue;
            }
            if self.lookup_key_name(&binding.key).is_none() {
                let _ = self.push_binding_indexed(binding.clone());
            }
        }
        if let Some(ref parent_meta) = parent.meta {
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
        let prop_name = key.into();
        if let Some(&idx) = self.index.get(&prop_name) {
            if let Some(binding) = self.bindings.get_mut(idx) {
                binding.value = value.to_string();
                return Ok(());
            }
        }
        self.push_binding_indexed(PropertyBinding {
            key: prop_name,
            value: value.to_string(),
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
        self.push_binding_indexed(PropertyBinding {
            key: PropertyKeyName::Known(PropertyKey::Enumeration),
            value: value.to_string(),
        })
    }

    /// Adds an enumeration representation value mapping for dfdlx:repType.
    pub fn add_enumeration_rep(&mut self, enum_val: &str, rep_val: &str) {
        let _ = self.push_binding_indexed(PropertyBinding {
            key: PropertyKeyName::Custom(alloc::format!("repValue:{}", enum_val)),
            value: rep_val.to_string(),
        });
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
