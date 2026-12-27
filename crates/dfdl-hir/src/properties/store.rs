//! Scoped property storage, statement attachment, and inheritance resolution.
//!
//! Implements DFDL property scoping, format merging, lexical inheritance, and
//! statement attachment for schema components (elements, sequences, choices,
//! simple types, and named formats).
//!
//! # Architecture Role
//! Every schema component carries a `PropertyStore` produced during XSD/DFDL
//! annotation parsing. During schema compilation, stores are combined in
//! precedence order using `PropertyMergePolicy` (local override, `dfdl:ref` /
//! named format fill, XSD type restriction inheritance, and lexical parent
//! inheritance).
//!
//! # Core Invariants
//! - **Indexed binding table**: `bindings` preserves insertion order for
//!   multi-valued facets (`enumeration`, `pattern`, `repValue:*`), while
//!   `index` (`BTreeMap<PropertyKeyName, usize>`) maps each distinct key to its
//!   first slot index in `bindings`. `remove_property` rebuilds `index` after
//!   filtering `bindings`.
//! - **Provenance preservation**: Each `PropertyBinding` tracks an optional
//!   1-based XML `source_line` and an `NsEnvId` handle pointing into
//!   `PropertyMeta::ns_envs` (1-based index = `id - 1`), or
//!   `NsEnvId::INHERITED` (`0`) to use `in_scope_namespaces`. This ensures
//!   properties imported from another schema document keep their original
//!   prefix-to-URI mappings for QName and XPath resolution.
//! - **Aligned statement line metadata**: When source line numbers are
//!   recorded for `set_variables` or `new_variable_instances`,
//!   `PropertyMeta::set_variable_lines` and
//!   `PropertyMeta::new_variable_instance_lines` are padded with `None` so
//!   indices match 1:1.
//! - **Transactional layer merging**: `try_apply_layer` validates binding
//!   capacity against `effective_max_bindings()` and calls `try_reserve` on
//!   all destination vectors before mutating `self`, preventing partial writes
//!   on allocation or limit errors.
//!
//! # Normative References
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) — Simple types and XSD facet inheritance
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and character entities
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — `dfdl:format` annotation
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) — `dfdl:defineFormat` and `dfdl:ref`
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — `dfdl:assert` and `dfdl:discriminator` statements
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — `dfdl:newVariableInstance` and `dfdl:setVariable`
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) — Property scoping and combination rules
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple type properties and lexical inheritance
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) — Chameleon `xs:include` namespace adoption (§4.2.1)

extern crate alloc;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::ir::CompiledAssert;
use dfdl_core::util::try_push;
use dfdl_types::error::{DFDLError, DFDLResult};

use super::entities::validate_dfdl_property_entities;
use super::keys::{NsEnvId, PropertyBinding, PropertyKey, PropertyKeyName};
use super::meta::{PropertyMeta, EMPTY_META};

/// Explicit resolution policy governing how properties from a source [`PropertyStore`]
/// are merged into a destination [`PropertyStore`] (DFDL 1.0 §8.1, §10, §13).
///
/// Controls both conflict resolution for property bindings and whether non-binding
/// payloads (statements, namespaces, `union_members`, `discriminator_count`, and
/// `PropertyMeta`) participate in the merge.
///
/// # Normative References
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158)
#[derive(Debug, Clone, Copy)]
pub enum PropertyMergePolicy<'a> {
    /// Incoming properties override existing local bindings (e.g., `element/@ref` over global declaration).
    ///
    /// Single-valued keys overwrite existing bindings in place, while multi-valued
    /// `pattern`, `enumeration`, and `repValue:*` entries are appended (`pattern`
    /// unconditionally; `enumeration` and `repValue:*` deduplicated by `(key, value)`).
    /// Variable statements (`set_variables`, `new_variable_instances`) also overwrite
    /// matching `QName` entries.
    LocalOverride,
    /// Incoming properties fill only keys absent locally (e.g., `dfdl:ref`, `<dfdl:format>`).
    ///
    /// Existing local bindings, statements, and `enumeration` facets take precedence.
    /// `repValue:*` mappings are merged by `(key, value)` deduplication.
    FillMissing,
    /// Incoming properties fill absent keys unless present in `exclude` (e.g., `xs:simpleType` restriction base).
    ///
    /// Used when resolving `<xs:element>` or `<xs:simpleType>` inheritance chains so
    /// properties overridden at an intermediate or local layer block lower-precedence defaults.
    FillMissingExcluding {
        /// Store whose keys block lower-precedence inheritance.
        ///
        /// Note: `repValue:*` keys bypass `exclude` filtering and deduplicate solely
        /// against `self`, while `enumeration` is skipped whenever `self` already
        /// defines at least one `enumeration` binding.
        exclude: &'a PropertyStore,
    },
    /// Parent lexical scope fills missing keys ONLY when [`PropertyKeyName::is_inheritable`] holds (§13).
    ///
    /// Statements, namespaces, `union_members`, `discriminator_count`, and general
    /// metadata are not inherited from the lexical parent; only `doc_key` and
    /// `target_ns` propagate if unset locally.
    LexicalInheritance,
}

/// Scoped property store handling property binding and inheritance resolution.
///
/// Holds all DFDL format property bindings, attached statements (`asserts`,
/// `set_variables`, `new_variable_instances`, `discriminator_count`), lexical
/// XML namespace declarations, `xs:union` member facet stores, deferred schema
/// errors, and lazily allocated `PropertyMeta` compiler metadata.
///
/// # Normative References
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
#[derive(Debug, Clone, Default)]
pub struct PropertyStore {
    /// Ordered list of property bindings attached to this schema component.
    ///
    /// Single-valued keys appear once; multi-valued keys (`enumeration`, `pattern`,
    /// `repValue:*`) may appear multiple times in declaration/merge order.
    pub(crate) bindings: Vec<PropertyBinding>,
    /// Lookup index mapping each `PropertyKeyName` to its first slot index in `bindings`.
    ///
    /// Maintained as a derived cache for O(log N) lookups; excluded from `PartialEq`
    /// and rebuilt on removal via `rebuild_index`.
    pub(crate) index: BTreeMap<PropertyKeyName, usize>,
    /// Compiled `dfdl:assert` and `dfdl:discriminator` assertions attached to this component.
    ///
    /// See [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088).
    pub(crate) asserts: Vec<CompiledAssert>,
    /// Attached `dfdl:setVariable` statements as `(variable_qname, value_expr)` pairs.
    ///
    /// Positional line numbers, when recorded, live in `PropertyMeta::set_variable_lines`.
    /// See [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093).
    pub(crate) set_variables: Vec<(dfdl_types::QName, String)>,
    /// Attached `dfdl:newVariableInstance` declarations as `(variable_qname, optional_default_expr)` pairs.
    ///
    /// Positional line numbers, when recorded, live in `PropertyMeta::new_variable_instance_lines`.
    /// See [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092).
    pub(crate) new_variable_instances: Vec<(dfdl_types::QName, Option<String>)>,
    /// Number of discriminator statements attached locally.
    ///
    /// Accumulated with saturating addition during non-lexical layer merges.
    pub discriminator_count: usize,
    /// Schema definition errors captured during annotation parsing and deferred until term validation.
    pub(crate) deferred_schema_errors: Vec<String>,
    /// In-scope XML namespace bindings as `(prefix, uri)` pairs (`""` prefix represents default `xmlns`).
    ///
    /// Used to resolve variable `QName` references and as fallback when a binding's
    /// `ns_env` is `NsEnvId::INHERITED`.
    pub(crate) in_scope_namespaces: Vec<(String, String)>,
    /// Facet property stores of `xs:union` member simpleTypes.
    pub union_members: Vec<PropertyStore>,
    /// Lazily allocated compiler-internal metadata (`__doc_key`, `element_ref`, diagnostics, etc.).
    pub(crate) meta: Option<Box<PropertyMeta>>,
}

/// Compares two `PropertyStore` instances for semantic equality.
///
/// Compares all stored bindings, statements, namespaces, union members, and
/// normalized metadata (`self.meta() == other.meta()`), treating `meta: None`
/// as equivalent to `Some(empty)`. The derived `index` cache is omitted because
/// it is uniquely determined by `bindings`.
impl PartialEq for PropertyStore {
    /// Returns `true` if `self` and `other` hold identical semantic bindings, statements, and metadata.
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

/// Structural equivalence marker for `PropertyStore` (all fields implement `Eq`).
impl Eq for PropertyStore {}

impl PropertyStore {
    /// Constructs an empty [`PropertyStore`].
    ///
    /// Allocates no heap buffers and leaves `meta` as `None` until metadata
    /// or non-inherited namespace environments are needed.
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
    ///
    /// Falls back to the shared static `EMPTY_META` sentinel when `self.meta` is `None`.
    #[inline]
    #[must_use]
    pub fn meta(&self) -> &PropertyMeta {
        self.meta.as_deref().unwrap_or(&EMPTY_META)
    }

    /// Returns mutable compiler-internal metadata for this property store, allocating lazily on demand.
    ///
    /// Initializes `self.meta` with `Box::new(PropertyMeta::new())` if not yet allocated.
    #[inline]
    pub fn meta_mut(&mut self) -> &mut PropertyMeta {
        self.meta
            .get_or_insert_with(|| Box::new(PropertyMeta::new()))
    }

    /// Returns this store's `doc_key` if set, falling back to `parent`'s `doc_key`.
    ///
    /// # Arguments
    /// * `parent` — Optional lexical parent `PropertyStore` checked when `self` has no `doc_key`.
    ///
    /// # Returns
    /// The document origin key string slice if present on `self` or `parent`, otherwise `None`.
    #[inline]
    #[must_use]
    pub fn doc_key_or_inherited<'a>(
        &'a self,
        parent: Option<&'a PropertyStore>,
    ) -> Option<&'a str> {
        self.meta()
            .doc_key
            .as_deref()
            .or_else(|| parent.and_then(|p| p.meta().doc_key.as_deref()))
    }

    /// Returns resolved `xs:union` member property stores.
    ///
    /// Each entry represents the property/facet store of a member `xs:simpleType`
    /// in declaration order. See [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058).
    #[inline]
    #[must_use]
    pub fn union_members(&self) -> &[PropertyStore] {
        &self.union_members
    }

    /// Replaces the resolved `xs:union` member property stores.
    ///
    /// # Arguments
    /// * `members` — Complete ordered vector of member `PropertyStore` values.
    #[inline]
    pub fn set_union_members(&mut self, members: Vec<PropertyStore>) {
        self.union_members = members;
    }

    /// Appends one `xs:union` member property store, propagating OOM / limit errors (`SF-11`).
    #[inline]
    pub fn try_add_union_member(&mut self, member: PropertyStore) -> DFDLResult<()> {
        try_push(&mut self.union_members, member)
    }

    /// Appends one `xs:union` member property store.
    ///
    /// Uses fallible `try_push`, silently ignoring allocation failures when invoked
    /// from this infallible convenience setter. Prefer [`Self::try_add_union_member`].
    ///
    /// # Arguments
    /// * `member` — Member simple type `PropertyStore` to append.
    #[inline]
    pub fn add_union_member(&mut self, member: PropertyStore) {
        let _ = self.try_add_union_member(member);
    }

    /// Returns the effective maximum number of property bindings permitted in this store.
    ///
    /// Uses `PropertyMeta::max_bindings_limit` when explicitly overridden (for tests),
    /// otherwise defaults to `dfdl_types::limits::MAX_COMPILE_PROPERTY_BINDINGS`.
    #[inline]
    fn effective_max_bindings(&self) -> usize {
        self.meta
            .as_deref()
            .and_then(|m| m.max_bindings_limit)
            .unwrap_or(dfdl_types::limits::MAX_COMPILE_PROPERTY_BINDINGS)
    }

    /// Configures a strict binding capacity ceiling for deterministic resource-limit tests.
    ///
    /// # Arguments
    /// * `max_bindings` — Maximum binding count allowed before `ImplementationLimit` is raised.
    #[cfg(test)]
    pub(crate) fn set_max_bindings_for_test(&mut self, max_bindings: usize) {
        self.meta_mut().max_bindings_limit = Some(max_bindings);
    }

    /// Appends `binding` to `self.bindings` and records its index if the key is not yet indexed.
    ///
    /// Enforces `effective_max_bindings()` before pushing and preserves the first slot index
    /// in `self.index` for multi-valued keys (`enumeration`, `pattern`, `repValue:*`).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if `self.bindings.len() >= max_bindings`
    /// or if `try_push` fails to allocate capacity.
    fn push_binding_indexed(&mut self, binding: PropertyBinding) -> DFDLResult<()> {
        // Reject insertions at or above the configured binding ceiling before mutating state.
        let max_bindings = self.effective_max_bindings();
        if self.bindings.len() >= max_bindings {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "Resource Limit Error: PropertyStore binding capacity exceeded",
            ));
        }
        let idx = self.bindings.len();
        let key = binding.key.clone();
        try_push(&mut self.bindings, binding)?;
        // Only insert into `index` if absent so the index always points to the first binding of `key`.
        self.index.entry(key).or_insert(idx);
        Ok(())
    }

    /// Interns a lexical namespace environment in [`PropertyMeta::ns_envs`] and returns its handle.
    ///
    /// Deduplicates identical prefix/URI tables and avoids allocating `PropertyMeta` when `ns`
    /// is empty or matches `self.in_scope_namespaces` by returning `NsEnvId::INHERITED`.
    ///
    /// # Arguments
    /// * `ns` — Lexical `(prefix, uri)` namespace pairs active at the binding's declaration site.
    ///
    /// # Returns
    /// `NsEnvId::INHERITED` (`0`) when `ns` matches the store's own scope or is empty, otherwise
    /// a 1-based `NsEnvId` handle into `PropertyMeta::ns_envs`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if the table size exceeds `u32::MAX` or
    /// memory reservation fails.
    pub fn intern_ns_env(&mut self, ns: &[(String, String)]) -> DFDLResult<NsEnvId> {
        // Empty scopes or scopes identical to the store's default scope need no side-table entry.
        if ns.is_empty() || ns == self.in_scope_namespaces.as_slice() {
            return Ok(NsEnvId::INHERITED);
        }
        let envs = &mut self.meta_mut().ns_envs;
        // Reuse an existing matching entry to keep `ns_envs` compact across imported schemas.
        if let Some(pos) = envs.iter().position(|existing| existing.as_slice() == ns) {
            let id_raw = u32::try_from(pos.saturating_add(1)).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::TunableLimit,
                    "Resource Limit Error: PropertyStore namespace environment table overflow",
                )
            })?;
            return Ok(NsEnvId(id_raw));
        }
        // Assign the next 1-based ID (`envs.len() + 1`), guarding against `u32` overflow.
        let next_idx = envs.len().saturating_add(1);
        let id_raw = u32::try_from(next_idx).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::TunableLimit,
                "Resource Limit Error: PropertyStore namespace environment table overflow",
            )
        })?;
        try_push(envs, ns.to_vec())?;
        Ok(NsEnvId(id_raw))
    }

    /// Returns the lexical namespace environment associated with `ns_env`, falling back to `self.in_scope_namespaces`.
    ///
    /// # Arguments
    /// * `ns_env` — Handle (`NsEnvId::INHERITED` for store scope, or 1-based index into `meta().ns_envs`).
    #[inline]
    #[must_use]
    pub fn binding_namespaces_by_id(&self, ns_env: NsEnvId) -> &[(String, String)] {
        if ns_env == NsEnvId::INHERITED {
            return &self.in_scope_namespaces;
        }
        // Convert 1-based `NsEnvId` into 0-based `ns_envs` slice index.
        let idx = (ns_env.0 as usize).saturating_sub(1);
        self.meta()
            .ns_envs
            .get(idx)
            .map_or(self.in_scope_namespaces.as_slice(), Vec::as_slice)
    }

    /// Returns the effective lexical namespace bindings for a property key (preserving imported/format provenance).
    ///
    /// Looks up the first binding for `key` via `self.index` and resolves its `ns_env`;
    /// falls back to `self.in_scope_namespaces` when the key is absent.
    ///
    /// # Arguments
    /// * `key` — Any key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    /// Slice of `(prefix, uri)` namespace bindings active for that property's declaration site.
    #[inline]
    #[must_use]
    pub fn binding_namespaces(&self, key: impl Into<PropertyKeyName>) -> &[(String, String)] {
        let prop_name = key.into();
        // Resolve provenance via the binding's interned `NsEnvId` if present.
        if let Some(&idx) = self.index.get(&prop_name) {
            if let Some(binding) = self.bindings.get(idx) {
                return self.binding_namespaces_by_id(binding.ns_env);
            }
        }
        &self.in_scope_namespaces
    }

    /// Returns the recorded 1-based XML source line for a property key, if present.
    ///
    /// # Arguments
    /// * `key` — Any key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    /// `Some(line)` (1-based) if the binding exists and recorded a source line, otherwise `None`.
    #[inline]
    #[must_use]
    pub fn binding_source_line(&self, key: impl Into<PropertyKeyName>) -> Option<u32> {
        let prop_name = key.into();
        self.index
            .get(&prop_name)
            .and_then(|&idx| self.bindings.get(idx))
            .and_then(|b| b.source_line)
    }

    /// Reconstructs `self.index` from `self.bindings` after non-append mutations such as `remove_property`.
    ///
    /// Preserves the invariant that `index` maps each `PropertyKeyName` to its first occurrence in `bindings`.
    fn rebuild_index(&mut self) {
        self.index.clear();
        for (idx, binding) in self.bindings.iter().enumerate() {
            self.index.entry(binding.key.clone()).or_insert(idx);
        }
    }

    /// Returns the in-scope namespace bindings associated with this property store.
    ///
    /// Entries are `(prefix, uri)` pairs where an empty prefix `""` denotes the default XML namespace.
    #[inline]
    #[must_use]
    pub fn in_scope_namespaces(&self) -> &[(String, String)] {
        &self.in_scope_namespaces
    }

    /// Sets the in-scope namespace bindings associated with this property store.
    ///
    /// Replaces any existing `in_scope_namespaces` entries with `ns`.
    ///
    /// # Arguments
    /// * `ns` — Ordered `(prefix, uri)` pairs representing the component's XML namespace scope.
    pub fn set_in_scope_namespaces(&mut self, ns: Vec<(String, String)>) {
        self.in_scope_namespaces = ns;
    }

    /// Adds namespace bindings to the in-scope namespaces of this property store.
    ///
    /// Existing prefixes are preserved (first-seen wins); new `(prefix, uri)` pairs are appended.
    ///
    /// # Arguments
    /// * `ns` — Candidate `(prefix, uri)` namespace declarations to add if absent.
    pub fn add_namespaces(&mut self, ns: &[(String, String)]) -> DFDLResult<()> {
        // Only insert prefixes not already bound in `self.in_scope_namespaces`.
        for (prefix, uri) in ns {
            if !self.in_scope_namespaces.iter().any(|(p, _)| p == prefix) {
                try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()))?;
            }
        }
        Ok(())
    }

    /// Adds or updates namespace bindings in the in-scope namespaces of this property store.
    ///
    /// If a prefix is already bound, its URI is updated to reflect inner XML shadowing.
    ///
    /// # Arguments
    /// * `ns` — `(prefix, uri)` namespace declarations from an inner XML scope.
    pub fn update_namespaces(&mut self, ns: &[(String, String)]) -> DFDLResult<()> {
        // Update matching prefixes in place to honor inner XML namespace shadowing, or append new ones.
        for (prefix, uri) in ns {
            if let Some(existing) = self
                .in_scope_namespaces
                .iter_mut()
                .find(|(p, _)| p == prefix)
            {
                existing.1 = uri.clone();
            } else {
                try_push(&mut self.in_scope_namespaces, (prefix.clone(), uri.clone()))?;
            }
        }
        Ok(())
    }

    /// Returns `true` if the property store contains no bindings, statements, namespaces, validation errors, or metadata.
    ///
    /// Treats `meta: None` and `meta: Some(empty)` identically via `PropertyMeta::is_empty`.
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
    ///
    /// Resolution order:
    /// 1. Prefixed `prefix:local` — searches `in_scope_namespaces` in reverse (innermost first) for `prefix`.
    /// 2. Already-resolved Clark notation `{uri}local` — returns as-is.
    /// 3. Unprefixed `local` — binds to the innermost non-empty default namespace `""` if present.
    /// 4. Fallback — returns `QName::local(local_name)`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    #[must_use]
    fn resolve_variable_qname(&self, var_name: &str) -> dfdl_types::QName {
        let parsed = dfdl_types::QName::parse(var_name);
        if let Some(ref pfx) = parsed.prefix {
            // Search in reverse so inner XML prefix shadowing wins over outer bindings.
            if let Some((_, uri)) = self
                .in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == pfx)
            {
                return dfdl_types::QName::with_namespace(
                    uri.as_str(),
                    parsed.local_name.as_str(),
                    Some(pfx.as_str()),
                );
            }
        } else if parsed.namespace.is_some() {
            // Already parsed with an explicit namespace URI (e.g., `{uri}local`).
            return parsed;
        } else if let Some((_, uri)) = self
            .in_scope_namespaces
            .iter()
            .rev()
            .find(|(p, _)| p.is_empty())
        {
            // Bind unprefixed names to the innermost non-empty default `xmlns="..."` declaration.
            if !uri.is_empty() {
                return dfdl_types::QName::with_namespace(
                    uri.as_str(),
                    parsed.local_name.as_str(),
                    None,
                );
            }
        }
        dfdl_types::QName::local(parsed.local_name.as_str())
    }

    /// Adds a DFDL setVariable declaration to this property store (§7.7).
    ///
    /// Resolves `var_name` against `self.in_scope_namespaces` before recording.
    ///
    /// # Arguments
    /// * `var_name` — Variable QName string (prefixed, unprefixed, or Clark notation).
    /// * `value_expr` — Literal value or DFDL expression string assigned by `dfdl:setVariable`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093)
    pub fn add_set_variable(&mut self, var_name: &str, value_expr: &str) {
        let qname = self.resolve_variable_qname(var_name);
        self.add_set_variable_qname(qname, value_expr);
    }

    /// Adds a pre-resolved QName `dfdl:setVariable` declaration to this property store (§7.7).
    ///
    /// Records the statement without a source line number; see `add_set_variable_qname_with_line`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093)
    pub fn add_set_variable_qname(&mut self, qname: dfdl_types::QName, value_expr: &str) {
        self.add_set_variable_qname_with_line(qname, value_expr, None);
    }

    /// Adds a pre-resolved QName `dfdl:setVariable` declaration along with its optional source line number.
    ///
    /// Keeps `PropertyMeta::set_variable_lines` lazily allocated and positionally synchronized
    /// with `self.set_variables`, padding earlier entries with `None` if line tracking starts mid-way.
    ///
    /// # Arguments
    /// * `qname` — Resolved variable `QName`.
    /// * `value_expr` — Literal value or DFDL expression string.
    /// * `source_line` — Optional 1-based XML source line number.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093)
    pub fn add_set_variable_qname_with_line(
        &mut self,
        qname: dfdl_types::QName,
        value_expr: &str,
        source_line: Option<usize>,
    ) {
        let prev_len = self.set_variables.len();
        // Only materialize `set_variable_lines` if this entry has a line or the table is already active.
        if try_push(&mut self.set_variables, (qname, value_expr.to_string())).is_ok()
            && (source_line.is_some()
                || self
                    .meta
                    .as_deref()
                    .is_some_and(|m| !m.set_variable_lines.is_empty()))
        {
            let lines = &mut self.meta_mut().set_variable_lines;
            // Backfill `None` for any prior `set_variables` added without line metadata.
            if lines.len() < prev_len {
                lines.resize(prev_len, None);
            }
            lines.push(source_line);
        }
    }

    /// Adds a DFDL newVariableInstance declaration to this property store (§7.7).
    ///
    /// Resolves `var_name` against `self.in_scope_namespaces` before recording.
    ///
    /// # Arguments
    /// * `var_name` — Variable QName string.
    /// * `default_val_expr` — Optional `defaultValue` literal or DFDL expression.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    pub fn add_new_variable_instance(&mut self, var_name: &str, default_val_expr: Option<&str>) {
        let qname = self.resolve_variable_qname(var_name);
        self.add_new_variable_instance_qname(qname, default_val_expr);
    }

    /// Adds a pre-resolved QName `dfdl:newVariableInstance` declaration to this property store (§7.7).
    ///
    /// Records the declaration without a source line number; see
    /// `add_new_variable_instance_qname_with_line`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    pub fn add_new_variable_instance_qname(
        &mut self,
        qname: dfdl_types::QName,
        default_val_expr: Option<&str>,
    ) {
        self.add_new_variable_instance_qname_with_line(qname, default_val_expr, None);
    }

    /// Adds a pre-resolved QName `dfdl:newVariableInstance` declaration with an optional source line number.
    ///
    /// Keeps `PropertyMeta::new_variable_instance_lines` lazily allocated and positionally aligned
    /// with `self.new_variable_instances`.
    ///
    /// # Arguments
    /// * `qname` — Resolved variable `QName`.
    /// * `default_val_expr` — Optional `defaultValue` literal or DFDL expression.
    /// * `source_line` — Optional 1-based XML source line number.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092)
    pub fn add_new_variable_instance_qname_with_line(
        &mut self,
        qname: dfdl_types::QName,
        default_val_expr: Option<&str>,
        source_line: Option<usize>,
    ) {
        let prev_len = self.new_variable_instances.len();
        // Lazily allocate `new_variable_instance_lines` only when line info exists or was already started.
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
            // Pad preceding entries with `None` so vector indices remain aligned.
            if lines.len() < prev_len {
                lines.resize(prev_len, None);
            }
            lines.push(source_line);
        }
    }

    /// Adds a recorded assertion definition error to be reported during term validation.
    ///
    /// Errors recorded here are propagated across non-lexical merges so malformed
    /// annotations surface at schema compilation rather than being silently dropped.
    pub fn add_deferred_schema_error(&mut self, err: &str) -> DFDLResult<()> {
        try_push(&mut self.deferred_schema_errors, err.to_string())
    }

    /// Returns recorded assertion definition errors for this property store.
    ///
    /// Returns a slice of human-readable error strings queued during annotation parsing.
    #[inline]
    #[must_use]
    pub fn deferred_schema_errors(&self) -> &[String] {
        &self.deferred_schema_errors
    }

    /// Returns recorded newVariableInstances declarations on this property store.
    ///
    /// Each element is `(variable_qname, optional_default_value_expr)`.
    /// See [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092).
    #[inline]
    #[must_use]
    pub fn new_variable_instances(&self) -> &[(dfdl_types::QName, Option<String>)] {
        &self.new_variable_instances
    }

    /// Returns recorded setVariable statements on this property store.
    ///
    /// Each element is `(variable_qname, value_expr)`.
    /// See [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093).
    #[inline]
    #[must_use]
    pub fn set_variables(&self) -> &[(dfdl_types::QName, String)] {
        &self.set_variables
    }

    /// Adopts `ns` onto unprefixed targetless `setVariable` and `newVariableInstance`
    /// references during chameleon `xs:include` composition (W3C XSD 1.0 §4.2.1).
    ///
    /// Variable declarations with an explicit prefix or non-empty namespace URI are left untouched.
    ///
    /// # Arguments
    /// * `ns` — Target namespace of the including schema document.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    pub fn adopt_chameleon_namespace(&mut self, ns: &dfdl_types::Namespace) {
        // Adopt onto targetless `dfdl:setVariable` references lacking an explicit prefix or URI.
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
        // Adopt onto targetless `dfdl:newVariableInstance` references lacking an explicit prefix or URI.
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

    /// Returns reference to attached assert items.
    ///
    /// Preserves attachment/evaluation order for `dfdl:assert` and `dfdl:discriminator` checks.
    /// See [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088).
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

        // Phase 1: Dry-run count of bindings that will actually be appended (overrides in-place add 0).
        let mut new_binding_count: usize = 0;
        let is_override = matches!(policy, PropertyMergePolicy::LocalOverride);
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

    /// Adds a DFDL assertion definition to this property store.
    ///
    /// Defaults to `TestKind::Expression` and `FailureType::ProcessingError`.
    ///
    /// # Arguments
    /// * `test_expr` — DFDL `{ ... }` expression text evaluated at runtime.
    /// * `message` — Optional diagnostic failure message template.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
    pub fn add_assert(&mut self, test_expr: &str, message: Option<&str>) -> DFDLResult<()> {
        self.add_assert_with_kind(crate::ir::TestKind::Expression, test_expr, message)
    }

    /// Adds a DFDL assertion definition with explicit TestKind.
    ///
    /// Defaults to `FailureType::ProcessingError`.
    ///
    /// # Arguments
    /// * `test_kind` — Either `TestKind::Expression` or `TestKind::Pattern`.
    /// * `test_expr` — Expression or regular expression pattern string.
    /// * `message` — Optional diagnostic failure message template.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
    pub fn add_assert_with_kind(
        &mut self,
        test_kind: crate::ir::TestKind,
        test_expr: &str,
        message: Option<&str>,
    ) -> DFDLResult<()> {
        self.add_assert_with_failure_type(
            test_kind,
            test_expr,
            message,
            crate::ir::FailureType::ProcessingError,
        )
    }

    /// Adds a DFDL assertion definition with explicit TestKind and FailureType.
    ///
    /// Pre-compiles `test_ast` when `test_kind` is `TestKind::Expression` or
    /// `compiled_regex` when `test_kind` is `TestKind::Pattern`; parse errors leave
    /// the compiled artifact as `None` for later reporting.
    ///
    /// # Arguments
    /// * `test_kind` — Assertion evaluation mode (`Expression` or `Pattern`).
    /// * `test_expr` — Raw expression or regex text.
    /// * `message` — Optional failure message string.
    /// * `failure_type` — `ProcessingError` or `RecoverableError`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
    pub fn add_assert_with_failure_type(
        &mut self,
        test_kind: crate::ir::TestKind,
        test_expr: &str,
        message: Option<&str>,
        failure_type: crate::ir::FailureType,
    ) -> DFDLResult<()> {
        // Pre-parse expression ASTs so runtime assertion checks avoid repeated parsing.
        let test_ast = if test_kind == crate::ir::TestKind::Expression {
            dfdl_core::expr::parse_expr(test_expr).ok()
        } else {
            None
        };
        // Pre-compile pattern regexes for `testKind="pattern"` assertions.
        let compiled_regex = if test_kind == crate::ir::TestKind::Pattern {
            dfdl_core::pattern::DfdlRegex::new(test_expr).ok()
        } else {
            None
        };
        try_push(
            &mut self.asserts,
            CompiledAssert {
                test_kind,
                test_expr: test_expr.to_string(),
                test_ast,
                compiled_regex,
                message: message.map(String::from),
                failure_type,
            },
        )
    }

    /// Validates DFDL entity syntax and validity across all stored property bindings.
    ///
    /// Checks each binding in `self.bindings` using `validate_dfdl_property_entities`
    /// (for example `%NL;`, `%SP;`, `%#xNN;` character entities and invalid `%` escapes).
    ///
    /// # Returns
    /// `Ok(())` when every property binding passes entity validation.
    ///
    /// # Errors
    /// Returns the first `DFDLError` produced by `validate_dfdl_property_entities`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    pub fn validate_property_entities(&self) -> DFDLResult<()> {
        for binding in &self.bindings {
            validate_dfdl_property_entities(&binding.key, &binding.value)?;
        }
        Ok(())
    }

    /// Sets or overrides a property key-value binding.
    ///
    /// Convenience wrapper over `set_property_with_provenance` with `source_line = None`
    /// and `lexical_ns = None` (`NsEnvId::INHERITED`).
    ///
    /// # Arguments
    /// * `key` — Property key convertible into `PropertyKeyName`.
    /// * `value` — Raw property string value.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if adding a new key exceeds `effective_max_bindings()`.
    pub fn set_property(&mut self, key: impl Into<PropertyKeyName>, value: &str) -> DFDLResult<()> {
        self.set_property_with_provenance(key, value, None, None)
    }

    /// Sets or overrides a property binding alongside optional 1-based source line and lexical namespaces.
    ///
    /// If `key` is already indexed, updates its value and `ns_env` in place (updating
    /// `source_line` only when `Some`). Otherwise appends a new indexed `PropertyBinding`.
    ///
    /// # Arguments
    /// * `key` — Property key convertible into `PropertyKeyName`.
    /// * `value` — Raw property string value.
    /// * `source_line` — Optional 1-based XML source line number.
    /// * `lexical_ns` — Optional lexical `(prefix, uri)` bindings active where the property was written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if interning `lexical_ns` overflows or
    /// inserting a new binding exceeds `effective_max_bindings()`.
    pub fn set_property_with_provenance(
        &mut self,
        key: impl Into<PropertyKeyName>,
        value: &str,
        source_line: Option<u32>,
        lexical_ns: Option<&[(String, String)]>,
    ) -> DFDLResult<()> {
        let prop_name = key.into();
        // Intern non-inherited lexical namespaces so property provenance survives merges.
        let ns_env = if let Some(ns) = lexical_ns {
            self.intern_ns_env(ns)?
        } else {
            NsEnvId::INHERITED
        };
        // Update existing slot in place when present; preserve prior `source_line` if `None` is passed.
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
        // Key not yet present: append a new binding and record its slot in `self.index`.
        self.push_binding_indexed(PropertyBinding {
            key: prop_name,
            value: value.to_string(),
            ns_env,
            source_line,
        })
    }

    /// Removes a property binding by [`PropertyKeyName`], [`PropertyKey`], or string key.
    ///
    /// Removes every entry matching `key` from `self.bindings` and rebuilds `self.index`
    /// so remaining slot indices remain consistent.
    ///
    /// # Arguments
    /// * `key` — Property key convertible into `PropertyKeyName`.
    pub fn remove_property(&mut self, key: impl Into<PropertyKeyName>) {
        let prop_name = key.into();
        if self.index.contains_key(&prop_name) {
            self.bindings.retain(|b| b.key != prop_name);
            // Recompute slot offsets after shifting elements in `self.bindings`.
            self.rebuild_index();
        }
    }

    /// Adds an enumeration value facet to this property store.
    ///
    /// Appends a `PropertyKey::Enumeration` binding after verifying that `value` does not
    /// duplicate an existing enumeration facet in `self.bindings`.
    ///
    /// # Arguments
    /// * `value` — Lexical enumeration facet value string.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` on duplicate enumeration values, or
    /// `DFDLErrorKind::ImplementationLimit` if binding capacity is exceeded.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub fn add_enumeration(&mut self, value: &str) -> DFDLResult<()> {
        // XSD requires enumeration values within a single restriction step to be distinct.
        for b in &self.bindings {
            if b.key == PropertyKeyName::Known(PropertyKey::Enumeration) && b.value == value {
                let msg = alloc::format!(
                    "Schema Definition Error: Enumerations must be unique: duplicate value '{}'",
                    value
                );
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
            }
        }
        self.push_binding_indexed(PropertyBinding::new(
            PropertyKeyName::Known(PropertyKey::Enumeration),
            value.to_string(),
        ))
    }

    /// Adds an enumeration representation value mapping for dfdlx:repType.
    ///
    /// Stores the mapping under the custom key `"repValue:<enum_val>"` mapping to `rep_val`
    /// used by Apache Daffodil `dfdlx:repValues` / `dfdlx:repValueRanges` lookups.
    ///
    /// # Arguments
    /// * `enum_val` — Logical XSD enumeration string value.
    /// * `rep_val` — Corresponding physical representation value string.
    pub fn add_enumeration_rep(&mut self, enum_val: &str, rep_val: &str) -> DFDLResult<()> {
        self.push_binding_indexed(PropertyBinding::new(
            PropertyKeyName::Custom(alloc::format!("repValue:{}", enum_val)),
            rep_val.to_string(),
        ))
    }

    /// Looks up a pre-converted `PropertyKeyName` without re-interning or allocating a key.
    ///
    /// Returns the first binding's value slice when `key` exists in `self.index`.
    #[inline]
    #[must_use]
    pub(crate) fn lookup_key_name(&self, key: &PropertyKeyName) -> Option<&str> {
        self.index
            .get(key)
            .and_then(|&idx| self.bindings.get(idx))
            .map(|b| b.value.as_str())
    }

    /// Retrieves an explicitly set local property value by [`PropertyKeyName`], [`PropertyKey`], or string key.
    ///
    /// Does not consult parent stores or spec defaults; returns `None` if absent locally.
    ///
    /// # Arguments
    /// * `key` — Property key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    /// `Some(value)` if bound locally on `self`, otherwise `None`.
    #[must_use]
    pub fn get_property(&self, key: impl Into<PropertyKeyName>) -> Option<&str> {
        let prop_name = key.into();
        self.lookup_key_name(&prop_name)
    }

    /// Retrieves a property from this store, falling back to `parent` if not set locally.
    ///
    /// Note: unlike `try_merge_parent`, this direct lookup checks `parent` without
    /// filtering by `is_inheritable()`.
    ///
    /// # Arguments
    /// * `key` — Property key to look up.
    /// * `parent` — Optional fallback `PropertyStore` checked when `self` lacks `key`.
    ///
    /// # Returns
    /// `Some(value)` from `self` if present, else from `parent`, or `None` if unset in both.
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
    ///
    /// Useful for properties that accept a primary or fallback attribute name on the same component.
    ///
    /// # Arguments
    /// * `key` — Primary property key checked first.
    /// * `alternative` — Secondary property key checked when `key` is unset on `self`.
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
    ///
    /// Includes multi-valued entries (`enumeration`, `pattern`, `repValue:*`) in insertion order.
    #[must_use]
    pub fn bindings(&self) -> &[PropertyBinding] {
        &self.bindings
    }

    /// Resolves property value along lookup chain (local -> supplied parent/default store -> default).
    ///
    /// # Arguments
    /// * `parent` — Optional fallback `PropertyStore` (e.g., lexical parent or default format).
    /// * `key` — Property key to resolve.
    /// * `default_val` — Normative default value returned when neither `self` nor `parent` defines `key`.
    ///
    /// # Returns
    /// The resolved property string slice from `self`, `parent`, or `default_val`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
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
