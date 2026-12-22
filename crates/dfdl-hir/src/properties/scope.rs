//! Hierarchical property scoping and delegation.
//!
//! # Architecture Role
//!
//! Provides `PropertyScope`, a lightweight, `Copy`-able borrowed parent-linked
//! chain over `PropertyStore` instances used during schema tree traversal and
//! IR lowering. Instead of eagerly cloning and merging `PropertyStore` maps at
//! every schema node, callers push child scopes in `O(1)` time and query or
//! lazily materialize inherited bindings on demand.
//!
//! # Key Invariants
//!
//! - **Lexical Inheritance Gate**: Local bindings on the current `PropertyStore`
//!   always shadow ancestors; parent delegation occurs only when
//!   `PropertyKeyName::is_inheritable()` returns `true` (preventing local-only
//!   framing/length/statement properties from leaking downward).
//! - **Zero-Copy Traversal**: `PropertyScope` borrows both `local` and `parent`
//!   for lifetime `'a`, avoiding heap allocations until `try_materialize` or
//!   `materialize` is explicitly invoked.
//! - **Union Member Propagation**: Materializing a child scope whose local
//!   `union_members` list is empty preserves non-empty `union_members` from its
//!   materialized parent.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Resolution Rules)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (DFDL Properties Overview)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types and Lexical Inheritance)

use super::keys::PropertyKeyName;
use super::store::PropertyStore;

/// Hierarchical lexical property scope maintaining parent delegation without full store cloning.
///
/// Implements RUST-SCH-02 to prevent deep cloning of `PropertyStore` and strings during tree descent.
/// Forms an immutable linked list of borrowed `PropertyStore` references from the innermost
/// schema component outward toward the root schema default scope.
#[derive(Debug, Clone, Copy)]
pub struct PropertyScope<'a> {
    /// Property store bound directly to the current schema node or format level.
    local: &'a PropertyStore,
    /// Enclosing lexical parent scope consulted for inheritable properties when
    /// a key is absent from `local`, or `None` at the root scope.
    parent: Option<&'a PropertyScope<'a>>,
}

impl<'a> PropertyScope<'a> {
    /// Constructs a root property scope from a base `PropertyStore`.
    ///
    /// # Arguments
    ///
    /// * `local` - Top-level `PropertyStore` (typically schema defaults) with no parent scope.
    ///
    /// # Returns
    ///
    /// A root `PropertyScope` whose `parent` is `None`.
    #[inline]
    #[must_use]
    pub const fn root(local: &'a PropertyStore) -> Self {
        Self {
            local,
            parent: None,
        }
    }

    /// Creates a child scope inheriting from `self` in `O(1)` time without cloning.
    ///
    /// # Arguments
    ///
    /// * `local` - Local `PropertyStore` for the nested schema component.
    ///
    /// # Returns
    ///
    /// A new `PropertyScope` whose `parent` points to `self`.
    #[inline]
    #[must_use]
    pub const fn child(&'a self, local: &'a PropertyStore) -> Self {
        Self {
            local,
            parent: Some(self),
        }
    }

    /// Returns the local `PropertyStore` bound directly to this scope level.
    ///
    /// # Returns
    ///
    /// Borrowed reference to `self.local`, excluding inherited parent bindings.
    #[inline]
    #[must_use]
    pub const fn local(&self) -> &'a PropertyStore {
        self.local
    }

    /// Recursively resolves `key` starting at `self.local` and walking `parent` links
    /// only when `key` is inheritable under DFDL §13.
    ///
    /// # Arguments
    ///
    /// * `key` - Canonical or custom property key to resolve.
    ///
    /// # Returns
    ///
    /// `Some(&str)` for the closest matching binding, or `None` if unbound locally
    /// and either non-inheritable or unbound in all ancestors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping Rules)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Lexical Inheritance)
    fn lookup_key_name(&self, key: &PropertyKeyName) -> Option<&'a str> {
        // Local bindings always take precedence over enclosing scopes, even for non-inheritable keys.
        if let Some(val) = self.local.lookup_key_name(key) {
            return Some(val);
        }
        // Only walk up the parent chain if the property participates in lexical inheritance.
        if key.is_inheritable() {
            if let Some(parent) = self.parent {
                return parent.lookup_key_name(key);
            }
        }
        // Unbound locally and either non-inheritable or absent across all ancestors.
        None
    }

    /// Retrieves a property value by `PropertyKeyName`, `PropertyKey`, or string key,
    /// querying local bindings first and delegating up the parent scope chain if inheritable (§13).
    ///
    /// # Arguments
    ///
    /// * `key` - Property identifier convertible into `PropertyKeyName`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if bound locally or inherited from an ancestor, otherwise `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158)
    #[must_use]
    pub fn get_property(&self, key: impl Into<PropertyKeyName>) -> Option<&'a str> {
        let prop_name = key.into();
        self.lookup_key_name(&prop_name)
    }

    /// Retrieves a property by primary key across the scope chain, falling back to an alternative key.
    ///
    /// Evaluates the full local-and-parent lookup for `key` before attempting `alternative`.
    ///
    /// # Arguments
    ///
    /// * `key` - Preferred `PropertyKeyName`-convertible property key.
    /// * `alternative` - Fallback property key queried only if `key` resolves to `None`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` from `key` if present in scope, else from `alternative`, else `None`.
    #[must_use]
    pub fn get_property_or_alternative(
        &self,
        key: impl Into<PropertyKeyName>,
        alternative: impl Into<PropertyKeyName>,
    ) -> Option<&'a str> {
        self.get_property(key)
            .or_else(|| self.get_property(alternative))
    }

    /// Fallibly resolves and materializes all effective properties into an owned `PropertyStore`.
    ///
    /// Walks from the root scope down to `self`, merging each ancestor's inheritable
    /// properties via `PropertyStore::try_merge_parent` (`LexicalInheritance`) and
    /// propagating `union_members` when the child defines none of its own.
    ///
    /// # Returns
    ///
    /// `Ok(PropertyStore)` containing local bindings plus all inherited ancestor bindings.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (such as `ImplementationLimit` if combined bindings exceed
    /// `PropertyStore` capacity limits) if any ancestor materialization or merge fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    pub fn try_materialize(&self) -> dfdl_types::error::DFDLResult<PropertyStore> {
        if let Some(parent) = self.parent {
            // Materialize the enclosing chain first so ancestor defaults cascade downward in order.
            let parent_store = parent.try_materialize()?;
            let mut result = self.local.clone();
            // Apply only inheritable keys from `parent_store` that are not shadowed locally.
            result.try_merge_parent(&parent_store)?;
            // Preserve inherited `xs:union` member stores unless this scope declares its own members.
            if result.union_members.is_empty() && !parent_store.union_members.is_empty() {
                result.union_members = parent_store.union_members;
            }
            Ok(result)
        } else {
            // Base case at root scope: clone the root `PropertyStore` directly.
            Ok(self.local.clone())
        }
    }

    /// Resolves and materializes all effective properties into an owned `PropertyStore`.
    ///
    /// Delegates to `try_materialize` and falls back to cloning `self.local` alone if
    /// materializing or merging an ancestor fails (e.g., on binding limit overflow).
    ///
    /// # Returns
    ///
    /// Owned `PropertyStore` with effective scoped bindings, or `self.local.clone()` on error.
    #[must_use]
    pub fn materialize(&self) -> PropertyStore {
        // Best-effort fallback to `self.local` preserves local bindings when `try_materialize` errors.
        self.try_materialize()
            .unwrap_or_else(|_| self.local.clone())
    }
}
