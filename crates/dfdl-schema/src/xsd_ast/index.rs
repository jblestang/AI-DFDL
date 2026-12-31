//! Secondary local-name indexing and lookup helpers for [`XsdSchema`].

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;

use super::{DfdlVariableDef, XsdNamedSimpleType, XsdSchema, XsdSequence, XsdType};

/// Index bucket storing one or more 0-based vector positions sharing a local name.
///
/// Optimizes the common unique-name case (`One`) without allocating an inner `Vec`,
/// promoting to `Many` only when multiple declarations across namespaces share the
/// same `local_name`.
#[derive(Debug, Clone)]
enum IndexSlot {
    /// Single declaration index at `0`-based offset in the backing vector.
    One(usize),
    /// Multiple declaration indices colliding on the same `local_name`.
    Many(Vec<usize>),
}

/// Secondary local-name index over a `Vec` in `XsdSchema`.
///
/// Provides `O(log N + k)` lookup via `BTreeMap` by local name while remaining
/// resilient to callers mutating the public `Vec` fields directly: whenever
/// `indexed_len` differs from the slice length, lookups transparently fall back
/// to a linear scan until `push_*` or `rebuild_indices` re-synchronizes it.
#[derive(Debug, Clone, Default)]
pub(super) struct NameIndex {
    /// Expected length of the backing `Vec` when this index was last updated.
    indexed_len: usize,
    /// Map from declaration `local_name` to 0-based slot index(es) in the backing `Vec`.
    by_local: BTreeMap<String, IndexSlot>,
}

impl PartialEq for NameIndex {
    /// Ignores derived index state during `XsdSchema` equality comparisons.
    ///
    /// Because `NameIndex` is strictly a cache over `XsdSchema`'s public `Vec`
    /// fields, two schemas with identical declarations are equal even if one
    /// has an unbuilt or stale index.
    ///
    /// # Arguments
    ///
    /// - `_other`: Right-hand `NameIndex` operand (unused).
    ///
    /// # Returns
    ///
    /// Always returns `true`.
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for NameIndex {}

impl NameIndex {
    /// Records a declaration's `local_name` at 0-based `idx` in the index.
    ///
    /// # Arguments
    ///
    /// - `local_name`: Unqualified local name key to index.
    /// - `idx`: 0-based index of the entry in the corresponding `XsdSchema` vector.
    pub(super) fn push(&mut self, local_name: &str, idx: usize) {
        // Track the highest covered length so direct external pushes invalidate the cache.
        self.indexed_len = self.indexed_len.max(idx.saturating_add(1));
        if let Some(slot) = self.by_local.get_mut(local_name) {
            match slot {
                // Promote a single-entry slot to a collision list on the second occurrence.
                IndexSlot::One(prev) => {
                    let prev_idx = *prev;
                    *slot = IndexSlot::Many(alloc::vec![prev_idx, idx]);
                }
                IndexSlot::Many(vec) => vec.push(idx),
            }
        } else {
            self.by_local
                .insert(String::from(local_name), IndexSlot::One(idx));
        }
    }

    /// Clears and rebuilds the entire local-name index from an iterator of names.
    ///
    /// # Arguments
    ///
    /// - `names`: Sequential iterator yielding each element's `local_name` in vector order.
    pub(super) fn rebuild<'a, I>(&mut self, names: I)
    where
        I: Iterator<Item = &'a str>,
    {
        self.by_local.clear();
        self.indexed_len = 0;
        for (idx, name) in names.enumerate() {
            self.push(name, idx);
        }
    }

    /// Finds the first item matching `local_name` and `pred`, returning its 0-based index and reference.
    ///
    /// Uses the `BTreeMap` index when `self.indexed_len == slice.len()`, and falls back
    /// to an `O(N)` scan over `slice` if the backing vector was modified directly.
    ///
    /// # Arguments
    ///
    /// - `slice`: Backing slice from `XsdSchema` to search.
    /// - `local_name`: Local name key used for indexed lookup.
    /// - `pred`: Predicate verifying exact match (e.g., namespace + local name).
    ///
    /// # Returns
    ///
    /// Returns `Some((index, &T))` for the first matching entry, or `None` if absent.
    pub(super) fn find_with_idx<'a, T, F>(
        &self,
        slice: &'a [T],
        local_name: &str,
        pred: F,
    ) -> Option<(usize, &'a T)>
    where
        F: Fn(&T) -> bool,
    {
        // Fast path: index length matches the backing slice, so missing key guarantees absence.
        if self.indexed_len == slice.len() {
            let slot = self.by_local.get(local_name)?;
            return match slot {
                IndexSlot::One(idx) => slice
                    .get(*idx)
                    .filter(|item| pred(item))
                    .map(|item| (*idx, item)),
                IndexSlot::Many(indices) => indices.iter().find_map(|&idx| {
                    slice
                        .get(idx)
                        .filter(|item| pred(item))
                        .map(|item| (idx, item))
                }),
            };
        }
        // Slow fallback path when callers pushed directly to the public Vec without syncing.
        slice.iter().enumerate().find(|(_, item)| pred(item))
    }
}


impl XsdSchema {
    /// Looks up the file-local default `<dfdl:format>` for a schema AST node.
    ///
    /// Strictly scopes lookup by `PropertyMeta::doc_key` when present so schema
    /// files without a top-level `<dfdl:format>` never inherit another document's
    /// format defaults, falling back to `PropertyMeta::target_ns` or
    /// `parent_props` metadata only for synthetic untagged AST nodes.
    ///
    /// # Arguments
    ///
    /// - `local_props`: Property store on the AST node being resolved.
    /// - `parent_props`: Enclosing parent node's property store used only when `local_props`
    ///   carries neither `doc_key` nor `target_ns`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&PropertyStore)` for the matching document format if registered, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn doc_format_for(
        &self,
        local_props: &PropertyStore,
        parent_props: &PropertyStore,
    ) -> Option<&PropertyStore> {
        // Priority 1: strict per-file isolation via `doc_key` prevents cross-file format leakage.
        if let Some(doc_key) = local_props.meta().doc_key.as_deref() {
            return self
                .doc_formats
                .iter()
                .find(|(n, _)| n.as_deref() == Some(doc_key))
                .map(|(_, f)| f);
        }
        // Priority 2: target namespace match for nodes tagged with `target_ns` without `doc_key`.
        if let Some(tns) = local_props.meta().target_ns.as_deref() {
            return self
                .doc_formats
                .iter()
                .find(|(n, _)| n.as_deref().unwrap_or("") == tns)
                .map(|(_, f)| f);
        }
        // Priority 3: synthetic/untagged child nodes inherit origin metadata from their parent.
        let fallback_key = parent_props
            .meta()
            .doc_key
            .as_deref()
            .or(parent_props.meta().target_ns.as_deref())?;
        self.doc_formats
            .iter()
            .find(|(n, _)| n.as_deref().unwrap_or("") == fallback_key)
            .map(|(_, f)| f)
    }

    /// Rebuilds all five secondary local-name lookup indices from the current schema vectors.
    ///
    /// Call this after bulk mutations to the public `Vec` fields to restore `O(log N)`
    /// indexed lookups across groups, complex types, simple types, formats, and variables.
    pub fn rebuild_indices(&mut self) {
        self.named_groups_index
            .rebuild(self.named_groups.iter().map(|(q, _)| q.local_name.as_str()));
        self.named_complex_types_index.rebuild(
            self.named_complex_types
                .iter()
                .map(|(q, _)| q.local_name.as_str()),
        );
        self.named_simple_types_index.rebuild(
            self.named_simple_types
                .iter()
                .map(|st| st.name.local_name.as_str()),
        );
        self.defined_formats_index.rebuild(
            self.defined_formats
                .iter()
                .map(|(q, _)| q.local_name.as_str()),
        );
        self.defined_variables_index.rebuild(
            self.defined_variables
                .iter()
                .map(|v| v.name.local_name.as_str()),
        );
    }

    /// Re-synchronizes `named_groups_index` if `named_groups` was mutated directly.
    ///
    /// Ensures `push_named_group` never assigns an out-of-sync slot index after external pushes.
    fn ensure_groups_synced(&mut self) {
        if self.named_groups_index.indexed_len != self.named_groups.len() {
            self.named_groups_index
                .rebuild(self.named_groups.iter().map(|(q, _)| q.local_name.as_str()));
        }
    }

    /// Re-synchronizes `named_complex_types_index` if `named_complex_types` was mutated directly.
    ///
    /// Ensures `push_named_complex_type` never assigns an out-of-sync slot index after external pushes.
    fn ensure_complex_types_synced(&mut self) {
        if self.named_complex_types_index.indexed_len != self.named_complex_types.len() {
            self.named_complex_types_index.rebuild(
                self.named_complex_types
                    .iter()
                    .map(|(q, _)| q.local_name.as_str()),
            );
        }
    }

    /// Re-synchronizes `named_simple_types_index` if `named_simple_types` was mutated directly.
    ///
    /// Ensures `push_named_simple_type` never assigns an out-of-sync slot index after external pushes.
    fn ensure_simple_types_synced(&mut self) {
        if self.named_simple_types_index.indexed_len != self.named_simple_types.len() {
            self.named_simple_types_index.rebuild(
                self.named_simple_types
                    .iter()
                    .map(|st| st.name.local_name.as_str()),
            );
        }
    }

    /// Re-synchronizes `defined_formats_index` if `defined_formats` was mutated directly.
    ///
    /// Ensures `push_defined_format` never assigns an out-of-sync slot index after external pushes.
    fn ensure_formats_synced(&mut self) {
        if self.defined_formats_index.indexed_len != self.defined_formats.len() {
            self.defined_formats_index.rebuild(
                self.defined_formats
                    .iter()
                    .map(|(q, _)| q.local_name.as_str()),
            );
        }
    }

    /// Re-synchronizes `defined_variables_index` if `defined_variables` was mutated directly.
    ///
    /// Ensures `push_defined_variable` never assigns an out-of-sync slot index after external pushes.
    fn ensure_variables_synced(&mut self) {
        if self.defined_variables_index.indexed_len != self.defined_variables.len() {
            self.defined_variables_index.rebuild(
                self.defined_variables
                    .iter()
                    .map(|v| v.name.local_name.as_str()),
            );
        }
    }

    /// Appends a named model group (`<xs:group>`) and updates `named_groups_index`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name of the group declaration.
    /// - `seq`: Sequence body defining the group's child terms and local properties.
    pub fn push_named_group(&mut self, name: QName, seq: XsdSequence) {
        self.ensure_groups_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.named_groups.len();
        self.named_groups_index.push(&name.local_name, idx);
        self.named_groups.push((name, seq));
    }

    /// Appends a named complex type (`<xs:complexType>`) and updates `named_complex_types_index`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name of the complex type declaration.
    /// - `ty`: Parsed `XsdType` body (typically `InlineSequence`, `InlineChoice`, or `EmptyComplex`).
    pub fn push_named_complex_type(&mut self, name: QName, ty: XsdType) {
        self.ensure_complex_types_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.named_complex_types.len();
        self.named_complex_types_index.push(&name.local_name, idx);
        self.named_complex_types.push((name, ty));
    }

    /// Appends a named simple type (`<xs:simpleType>`) and updates `named_simple_types_index`.
    ///
    /// # Arguments
    ///
    /// - `st`: Parsed `XsdNamedSimpleType` definition with local and effective properties.
    pub fn push_named_simple_type(&mut self, st: XsdNamedSimpleType) {
        self.ensure_simple_types_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.named_simple_types.len();
        self.named_simple_types_index.push(&st.name.local_name, idx);
        self.named_simple_types.push(st);
    }

    /// Appends a global named format (`<dfdl:defineFormat>`) and updates `defined_formats_index`.
    ///
    /// # Arguments
    ///
    /// - `name`: Qualified name of the `<dfdl:defineFormat>` declaration.
    /// - `store`: Format properties declared inside the format block.
    pub fn push_defined_format(&mut self, name: QName, store: PropertyStore) {
        self.ensure_formats_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.defined_formats.len();
        self.defined_formats_index.push(&name.local_name, idx);
        self.defined_formats.push((name, store));
    }

    /// Appends a variable definition (`<dfdl:defineVariable>`) and updates `defined_variables_index`.
    ///
    /// # Arguments
    ///
    /// - `var`: Parsed `DfdlVariableDef` entry to register in the schema.
    pub fn push_defined_variable(&mut self, var: DfdlVariableDef) {
        self.ensure_variables_synced();
        // Record the 0-based index before pushing so index and vector positions match.
        let idx = self.defined_variables.len();
        self.defined_variables_index.push(&var.name.local_name, idx);
        self.defined_variables.push(var);
    }

    /// Looks up a named model group by unqualified `local` name.
    ///
    /// # Arguments
    ///
    /// - `local`: Unqualified local name of the `<xs:group>`.
    ///
    /// # Returns
    ///
    /// Returns the first matching `(QName, XsdSequence)` pair, or `None` if not found.
    pub fn find_named_group_by_local(&self, local: &str) -> Option<&(QName, XsdSequence)> {
        self.named_groups_index
            .find_with_idx(&self.named_groups, local, |(q, _)| q.local_name == local)
            .map(|(_, item)| item)
    }

    /// Looks up a named complex type by unqualified `local` name.
    ///
    /// # Arguments
    ///
    /// - `local`: Unqualified local name of the `<xs:complexType>`.
    ///
    /// # Returns
    ///
    /// Returns the first matching `(QName, XsdType)` pair, or `None` if not found.
    pub fn find_named_complex_type_by_local(&self, local: &str) -> Option<&(QName, XsdType)> {
        self.named_complex_types_index
            .find_with_idx(&self.named_complex_types, local, |(q, _)| {
                q.local_name == local
            })
            .map(|(_, item)| item)
    }

    /// Looks up a named complex type matching optional namespace URI `ns` and `local` name.
    ///
    /// When `ns` is `Some(target_ns)`, checks for an exact namespace match first and
    /// falls back only to no-namespace (`None`) chameleon definitions — never to a
    /// type declared in a different explicit namespace. When `ns` is `None`, delegates
    /// to `find_named_complex_type_by_local`.
    ///
    /// # Arguments
    ///
    /// - `ns`: Optional target namespace URI of the reference.
    /// - `local`: Unqualified local name of the `<xs:complexType>`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&(QName, XsdType))` if a compatible definition exists, or `None`.
    pub fn find_named_complex_type(
        &self,
        ns: Option<&str>,
        local: &str,
    ) -> Option<&(QName, XsdType)> {
        if let Some(target_ns) = ns {
            // Prefer exact namespace match before considering no-namespace chameleon includes.
            if let Some((_, found)) = self.named_complex_types_index.find_with_idx(
                &self.named_complex_types,
                local,
                |(q, _)| q.namespace.as_deref() == Some(target_ns) && q.local_name == local,
            ) {
                return Some(found);
            }
            return self
                .named_complex_types_index
                .find_with_idx(&self.named_complex_types, local, |(q, _)| {
                    q.namespace.is_none() && q.local_name == local
                })
                .map(|(_, item)| item);
        }
        self.find_named_complex_type_by_local(local)
    }

    /// Looks up a named simple type by unqualified `local` name.
    ///
    /// # Arguments
    ///
    /// - `local`: Unqualified local name of the `<xs:simpleType>`.
    ///
    /// # Returns
    ///
    /// Returns the first matching `XsdNamedSimpleType`, or `None` if not found.
    pub fn find_named_simple_type_by_local(&self, local: &str) -> Option<&XsdNamedSimpleType> {
        self.named_simple_types_index
            .find_with_idx(&self.named_simple_types, local, |st| {
                st.name.local_name == local
            })
            .map(|(_, item)| item)
    }

    /// Looks up a named simple type matching optional namespace URI `ns` and `local` name.
    ///
    /// When `ns` is `Some(target_ns)`, checks for an exact namespace match first and
    /// falls back only to no-namespace (`None`) chameleon definitions — never to a
    /// type declared in a different explicit namespace. When `ns` is `None`, delegates
    /// to `find_named_simple_type_by_local`.
    ///
    /// # Arguments
    ///
    /// - `ns`: Optional target namespace URI of the reference.
    /// - `local`: Unqualified local name of the `<xs:simpleType>`.
    ///
    /// # Returns
    ///
    /// Returns `Some(&XsdNamedSimpleType)` if a compatible definition exists, or `None`.
    pub fn find_named_simple_type(
        &self,
        ns: Option<&str>,
        local: &str,
    ) -> Option<&XsdNamedSimpleType> {
        if let Some(target_ns) = ns {
            // Prefer exact namespace match before considering no-namespace chameleon includes.
            if let Some((_, found)) =
                self.named_simple_types_index
                    .find_with_idx(&self.named_simple_types, local, |st| {
                        st.name.namespace.as_deref() == Some(target_ns)
                            && st.name.local_name == local
                    })
            {
                return Some(found);
            }
            return self
                .named_simple_types_index
                .find_with_idx(&self.named_simple_types, local, |st| {
                    st.name.namespace.is_none() && st.name.local_name == local
                })
                .map(|(_, item)| item);
        }
        self.find_named_simple_type_by_local(local)
    }

    /// Looks up a named simple type matching a parsed `QName` via `QName::matches`.
    ///
    /// `QName::matches` requires identical `local_name` and treats `None` namespace on
    /// either side as a wildcard match while enforcing equality when both specify a namespace.
    ///
    /// # Arguments
    ///
    /// - `qname`: Parsed `QName` to match against registered simple types.
    ///
    /// # Returns
    ///
    /// Returns `Some(&XsdNamedSimpleType)` for the first matching declaration, or `None`.
    pub fn find_named_simple_type_qname(&self, qname: &QName) -> Option<&XsdNamedSimpleType> {
        self.named_simple_types_index
            .find_with_idx(&self.named_simple_types, &qname.local_name, |st| {
                st.name.matches(qname)
            })
            .map(|(_, item)| item)
    }

}
