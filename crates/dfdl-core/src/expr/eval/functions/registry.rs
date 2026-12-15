//! Extensible function registry for user-defined and extension DFDL functions.
//!
//! Provides two extension mechanisms matching different integration granularities:
//! - [`UserDefinedFunction`]: register an individual `(namespace, local_name)` function.
//! - [`FunctionNamespaceProvider`]: register an entire namespace URI backed by a single provider.
//!
//! Callers may attach a [`FunctionRegistry`] directly to [`ExprContext`], `ParserEngine`,
//! or `UnparserEngine` for isolated evaluation, or (when `std` is enabled) configure a
//! process-wide fallback via `set_global_function_registry` / `set_default_function_init`
//! (mirroring [`crate::kernel::layer`]).
//!
//! Normative reference: [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069), [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [Apache Daffodil UDFs](https://daffodil.apache.org/udf/).

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use super::namespace::format_arity_error;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::infoset::value::DfdlValue;
use crate::types::QName;

/// Trait for an individual user-defined DFDL expression function.
///
/// Implementations must be `Send + Sync` so registries can be shared across threads
/// and stored in [`Arc`] handles without synchronization overhead during evaluation.
pub trait UserDefinedFunction: Send + Sync {
    /// XML namespace URI of the function (e.g. `"urn:example:com:myudfs"`).
    fn namespace(&self) -> &str;

    /// Local function name within [`Self::namespace`] (e.g. `"myFunc"`).
    fn name(&self) -> &str;

    /// Optional inclusive `(min_args, max_args)` arity bounds checked automatically before [`Self::call`].
    ///
    /// Return `None` (default) for variadic or provider-validated functions.
    fn arity(&self) -> Option<(usize, usize)> {
        None
    }

    /// Evaluates the function with already-evaluated argument values.
    fn call(&self, args: &[DfdlValue], ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue>;
}

/// Trait for a namespace-level provider handling a family of DFDL extension functions.
///
/// Useful when a library or plugin exposes many functions under one XML namespace URI
/// without defining a separate struct per function.
pub trait FunctionNamespaceProvider: Send + Sync {
    /// XML namespace URI served by this provider.
    fn namespace(&self) -> &str;

    /// Returns `true` if `local_name` is handled by this provider.
    ///
    /// Used both for dispatch and to recognize unprefixed calls when the schema binds
    /// the XML default namespace (`xmlns="..."`) to [`Self::namespace`].
    fn contains(&self, local_name: &str) -> bool;

    /// Optional inclusive `(min_args, max_args)` arity bounds for `local_name`.
    fn arity(&self, _local_name: &str) -> Option<(usize, usize)> {
        None
    }

    /// Evaluates `local_name` within this provider's namespace.
    ///
    /// Returns `None` if `local_name` is not handled by this provider.
    fn call(
        &self,
        local_name: &str,
        args: &[DfdlValue],
        ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>>;
}

/// Registry mapping `(namespace_uri, local_name)` pairs and namespace providers to evaluators.
///
/// Per-function registrations take precedence over per-namespace providers for the same
/// `(namespace, local_name)`. When multiple [`FunctionNamespaceProvider`]s are registered for
/// the same namespace, later registrations are searched first.
#[derive(Default, Clone)]
pub struct FunctionRegistry {
    functions: BTreeMap<String, BTreeMap<String, Arc<dyn UserDefinedFunction>>>,
    namespaces: BTreeMap<String, Vec<Arc<dyn FunctionNamespaceProvider>>>,
}

impl fmt::Debug for FunctionRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FunctionRegistry")
            .field("function_namespaces", &self.functions.len())
            .field("provider_namespaces", &self.namespaces.len())
            .finish()
    }
}

impl FunctionRegistry {
    /// Creates an empty [`FunctionRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            functions: BTreeMap::new(),
            namespaces: BTreeMap::new(),
        }
    }

    /// Registers a single [`UserDefinedFunction`], replacing any existing per-function entry
    /// with the same `(namespace, name)`.
    pub fn register_function(&mut self, func: Arc<dyn UserDefinedFunction>) {
        let ns = func.namespace().to_string();
        let name = func.name().to_string();
        self.functions.entry(ns).or_default().insert(name, func);
    }

    /// Registers a [`FunctionNamespaceProvider`] for its declared namespace URI.
    pub fn register_namespace(&mut self, provider: Arc<dyn FunctionNamespaceProvider>) {
        let ns = provider.namespace().to_string();
        self.namespaces.entry(ns).or_default().push(provider);
    }

    /// Returns `true` if a function `(namespace, local_name)` is registered via either
    /// [`Self::register_function`] or [`Self::register_namespace`].
    #[must_use]
    pub fn contains(&self, namespace: &str, local_name: &str) -> bool {
        if self
            .functions
            .get(namespace)
            .is_some_and(|m| m.contains_key(local_name))
        {
            return true;
        }
        self.namespaces
            .get(namespace)
            .is_some_and(|providers| providers.iter().rev().any(|p| p.contains(local_name)))
    }

    /// Returns registered arity bounds `(min_args, max_args)` for `(namespace, local_name)`, if any.
    #[must_use]
    pub fn arity(&self, namespace: &str, local_name: &str) -> Option<(usize, usize)> {
        if let Some(func) = self.functions.get(namespace).and_then(|m| m.get(local_name)) {
            return func.arity();
        }
        if let Some(providers) = self.namespaces.get(namespace) {
            for provider in providers.iter().rev() {
                if provider.contains(local_name) {
                    return provider.arity(local_name);
                }
            }
        }
        None
    }

    /// Evaluates a registered function in `namespace`, checking declared arity bounds first.
    ///
    /// Returns `None` if neither a per-function registration nor a matching namespace provider
    /// handles `(namespace, name.local_name)`.
    pub(crate) fn evaluate(
        &self,
        namespace: &str,
        name: &QName,
        args: &[DfdlValue],
        ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        let local = name.local_name.as_str();
        if let Some(func) = self.functions.get(namespace).and_then(|m| m.get(local)) {
            if let Err(err) = check_registered_arity(func.arity(), name, args.len()) {
                return Some(Err(err));
            }
            return Some(func.call(args, ctx));
        }

        if let Some(providers) = self.namespaces.get(namespace) {
            for provider in providers.iter().rev() {
                if provider.contains(local) {
                    if let Err(err) = check_registered_arity(provider.arity(local), name, args.len())
                    {
                        return Some(Err(err));
                    }
                    if let Some(res) = provider.call(local, args, ctx) {
                        return Some(res);
                    }
                }
            }
        }
        None
    }
}

fn check_registered_arity(
    arity: Option<(usize, usize)>,
    name: &QName,
    actual_len: usize,
) -> DFDLResult<()> {
    if let Some((min_args, max_args)) = arity {
        if !(min_args..=max_args).contains(&actual_len) {
            let display = if let Some(pfx) = name.prefix.as_deref().filter(|p| !p.is_empty()) {
                alloc::format!("{}:{}", pfx, name.local_name)
            } else {
                name.local_name.clone()
            };
            let msg = format_arity_error(&display, min_args, max_args);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    Ok(())
}

/// Initialization callback invoked lazily on first access to [`get_global_function_registry`].
#[cfg(any(feature = "std", test))]
pub type FunctionRegistryInitFn = fn(&mut FunctionRegistry);

#[cfg(any(feature = "std", test))]
struct GlobalFunctionRegistryState {
    registry: Option<Arc<FunctionRegistry>>,
    default_init: Option<FunctionRegistryInitFn>,
}

/// Lock-free initialization flag so unconfigured `get_global_function_registry()` calls skip locking.
#[cfg(any(feature = "std", test))]
static HAS_GLOBAL_FN_REGISTRY: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(any(feature = "std", test))]
static GLOBAL_FN_REGISTRY_STATE: std::sync::Mutex<GlobalFunctionRegistryState> =
    std::sync::Mutex::new(GlobalFunctionRegistryState {
        registry: None,
        default_init: None,
    });

#[cfg(any(feature = "std", test))]
#[inline]
fn lock_fn_registry_state() -> std::sync::MutexGuard<'static, GlobalFunctionRegistryState> {
    GLOBAL_FN_REGISTRY_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Sets a fallback initialization function called when [`get_global_function_registry`] is first accessed.
#[cfg(any(feature = "std", test))]
pub fn set_default_function_init(init_fn: FunctionRegistryInitFn) {
    let mut state = lock_fn_registry_state();
    state.default_init = Some(init_fn);
    HAS_GLOBAL_FN_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Replaces the process-wide fallback [`FunctionRegistry`] used when an expression context
/// does not supply a context-scoped registry.
#[cfg(any(feature = "std", test))]
pub fn set_global_function_registry(registry: FunctionRegistry) {
    let arc_reg = Arc::new(registry);
    let mut state = lock_fn_registry_state();
    state.registry = Some(arc_reg);
    HAS_GLOBAL_FN_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Returns a shared handle to the global fallback [`FunctionRegistry`] if initialized.
#[cfg(any(feature = "std", test))]
#[must_use]
pub fn get_global_function_registry() -> Option<Arc<FunctionRegistry>> {
    // Fast-path: when neither a global registry nor a lazy init hook was configured,
    // return immediately without acquiring the mutex.
    #[cfg(not(test))]
    if !HAS_GLOBAL_FN_REGISTRY.load(core::sync::atomic::Ordering::Acquire) {
        return None;
    }

    let init_fn = {
        let state = lock_fn_registry_state();
        if let Some(ref reg) = state.registry {
            return Some(Arc::clone(reg));
        }
        state.default_init
    };

    // Invoke `init_fn` outside the lock so re-entrant registry calls cannot deadlock.
    if let Some(init_fn) = init_fn {
        let mut reg = FunctionRegistry::new();
        init_fn(&mut reg);
        let built = Arc::new(reg);
        let mut state = lock_fn_registry_state();
        if let Some(ref existing) = state.registry {
            return Some(Arc::clone(existing));
        }
        state.registry = Some(Arc::clone(&built));
        HAS_GLOBAL_FN_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
        return Some(built);
    }

    #[cfg(test)]
    {
        let built = Arc::new(super::test_udfs::build_test_function_registry());
        let mut state = lock_fn_registry_state();
        if let Some(ref existing) = state.registry {
            return Some(Arc::clone(existing));
        }
        state.registry = Some(Arc::clone(&built));
        HAS_GLOBAL_FN_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
        Some(built)
    }
    #[cfg(not(test))]
    {
        None
    }
}

/// Returns `None` in strict `#![no_std]` builds without `std`; callers pass a
/// [`FunctionRegistry`] explicitly via `ExprContext`, `ParserEngine`, or `UnparserEngine`.
#[cfg(not(any(feature = "std", test)))]
#[inline]
#[must_use]
pub fn get_global_function_registry() -> Option<Arc<FunctionRegistry>> {
    None
}

#[cfg(test)]
pub(crate) static FUNCTION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serializes tests that mutate global function registry state.
#[cfg(test)]
pub(crate) fn lock_function_registry_test() -> std::sync::MutexGuard<'static, ()> {
    FUNCTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Resets the global function registry to the built-in unit-test UDF fixtures.
#[cfg(test)]
pub(crate) fn init_test_functions() {
    set_global_function_registry(super::test_udfs::build_test_function_registry());
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    struct DummyFn(&'static str);

    impl UserDefinedFunction for DummyFn {
        fn namespace(&self) -> &str {
            "urn:test:registry"
        }

        fn name(&self) -> &str {
            self.0
        }

        fn call(&self, _args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
            Ok(DfdlValue::String(String::from(self.0)))
        }
    }

    #[test]
    fn held_function_registry_handle_remains_valid_after_replacement() {
        let _guard = lock_function_registry_test();
        let mut first = FunctionRegistry::new();
        first.register_function(Arc::new(DummyFn("firstFn")));
        set_global_function_registry(first);

        let held = get_global_function_registry().expect("first registry");
        assert!(held.contains("urn:test:registry", "firstFn"));

        init_test_functions();
        assert!(held.contains("urn:test:registry", "firstFn"));
        assert!(!get_global_function_registry()
            .expect("replaced")
            .contains("urn:test:registry", "firstFn"));
    }

    #[test]
    fn default_function_init_can_reenter_registry_without_deadlock() {
        let _guard = lock_function_registry_test();
        static REENTRY_GUARD: AtomicBool = AtomicBool::new(false);

        fn reentrant_init(reg: &mut FunctionRegistry) {
            if !REENTRY_GUARD.swap(true, AtomicOrdering::SeqCst) {
                set_global_function_registry(super::super::test_udfs::build_test_function_registry());
                let _ = get_global_function_registry();
            }
            reg.register_function(Arc::new(DummyFn("reentrantFn")));
        }

        {
            let mut state = lock_fn_registry_state();
            state.registry = None;
            state.default_init = None;
        }
        REENTRY_GUARD.store(false, AtomicOrdering::SeqCst);
        set_default_function_init(reentrant_init);

        let resolved = get_global_function_registry();
        assert!(resolved.is_some());

        init_test_functions();
        {
            let mut state = lock_fn_registry_state();
            state.default_init = None;
        }
    }
}
