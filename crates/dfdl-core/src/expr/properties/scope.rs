//! Hierarchical property scoping and delegation.
//!
//! Follows DFDL 1.0 Specification §13 for property inheritance along the lexical scope chain.
//!
//! Normative reference: [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132).

use super::keys::PropertyKeyName;
use super::store::PropertyStore;

/// Hierarchical lexical property scope maintaining parent delegation without full store cloning.
///
/// Implements RUST-SCH-02 to prevent deep cloning of `PropertyStore` and strings during tree descent.
#[derive(Debug, Clone, Copy)]
pub struct PropertyScope<'a> {
    local: &'a PropertyStore,
    parent: Option<&'a PropertyScope<'a>>,
}

impl<'a> PropertyScope<'a> {
    /// Constructs a root property scope from a base property store.
    #[inline]
    #[must_use]
    pub const fn root(local: &'a PropertyStore) -> Self {
        Self { local, parent: None }
    }

    /// Creates a child scope inheriting from this scope.
    #[inline]
    #[must_use]
    pub const fn child(&'a self, local: &'a PropertyStore) -> Self {
        Self {
            local,
            parent: Some(self),
        }
    }

    /// Returns the local property store for this scope level.
    #[inline]
    #[must_use]
    pub const fn local(&self) -> &'a PropertyStore {
        self.local
    }

    fn lookup_key_name(&self, key: &PropertyKeyName) -> Option<&'a str> {
        if let Some(val) = self.local.lookup_key_name(key) {
            return Some(val);
        }
        if key.is_inheritable() {
            if let Some(parent) = self.parent {
                return parent.lookup_key_name(key);
            }
        }
        None
    }

    /// Retrieves a property value by [`PropertyKeyName`], [`crate::expr::properties::PropertyKey`], or string key,
    /// querying local bindings first, then delegating up the parent scope chain if inheritable (§13).
    #[must_use]
    pub fn get_property(&self, key: impl Into<PropertyKeyName>) -> Option<&'a str> {
        let prop_name = key.into();
        self.lookup_key_name(&prop_name)
    }

    /// Retrieves a property by primary key across the scope chain, falling back to an alternative key.
    #[must_use]
    pub fn get_property_or_alternative(
        &self,
        key: impl Into<PropertyKeyName>,
        alternative: impl Into<PropertyKeyName>,
    ) -> Option<&'a str> {
        self.get_property(key)
            .or_else(|| self.get_property(alternative))
    }

    /// Fallibly resolves and materializes all effective properties into an owned [`PropertyStore`].
    pub fn try_materialize(&self) -> crate::error::DFDLResult<PropertyStore> {
        if let Some(parent) = self.parent {
            let parent_store = parent.try_materialize()?;
            let mut result = self.local.clone();
            result.try_merge_parent(&parent_store)?;
            if result.union_members.is_empty() && !parent_store.union_members.is_empty() {
                result.union_members = parent_store.union_members;
            }
            Ok(result)
        } else {
            Ok(self.local.clone())
        }
    }

    /// Resolves and materializes all effective properties into an owned [`PropertyStore`].
    #[must_use]
    pub fn materialize(&self) -> PropertyStore {
        self.try_materialize()
            .unwrap_or_else(|_| self.local.clone())
    }
}
