//! Extensible function registry for user-defined and extension DFDL functions.
//!
//! Provides two extension mechanisms matching different integration granularities:
//! - [`UserDefinedFunction`]: register an individual `(namespace, local_name)` function.
//! - [`FunctionNamespaceProvider`]: register an entire namespace URI backed by a single provider.
//!
//! # Architecture Role
//!
//! Both static schema compilation (arity and unprefixed default-namespace function checks) and
//! runtime expression evaluation consult [`FunctionRegistry`] before falling back to built-in
//! XPath/XSD/DFDL/DFDLX/Math dispatchers. Callers may attach a [`FunctionRegistry`] directly to
//! [`ExprContext`], `ParserEngine`, or `UnparserEngine` for isolated evaluation, or (when `std` is
//! enabled) configure a process-wide fallback via `set_global_function_registry` /
//! `set_default_function_init` (mirroring [`dfdl_core::kernel::layer`]).
//!
//! # Precedence and Key Invariants
//!
//! - **Per-context over global**: a context-attached registry takes precedence over the global
//!   fallback when present.
//! - **Per-function over namespace provider**: an explicit `UserDefinedFunction` entry for
//!   `(namespace, local_name)` shadows any `FunctionNamespaceProvider` for the same namespace.
//! - **LIFO provider stack**: when multiple `FunctionNamespaceProvider`s are registered for the
//!   same namespace URI, later registrations are queried first; returning `None` from `call`
//!   allows fallback to earlier providers.
//! - **Thread-safe sharing**: registered handlers require `Send + Sync` and are stored in `Arc`,
//!   making `FunctionRegistry::clone` O(number of namespaces/providers) pointer clones.
//! - **Deadlock-free lazy initialization**: `default_init` hooks run outside the global registry
//!   mutex so re-entrant registry calls cannot deadlock.
//! - **`no_std` support**: core registry traits and `FunctionRegistry` rely only on `alloc`;
//!   process-wide mutable global state is gated behind `std` (or `test`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Function Call Resolution)
//! - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/) (User-Defined Functions)

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use super::ExprContext;
use dfdl_core::expr::fn_signatures::format_arity_error;
use dfdl_types::types::QName;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Trait for an individual user-defined DFDL expression function.
///
/// Implementations must be `Send + Sync` so registries can be shared across threads
/// and stored in `Arc` handles without synchronization overhead during evaluation.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
pub trait UserDefinedFunction: Send + Sync {
    /// Returns the XML namespace URI of the function (for example `"urn:example:com:myudfs"`).
    ///
    /// Must return the resolved namespace URI rather than a namespace prefix; prefix-to-URI
    /// resolution happens beforehand against the schema's in-scope namespace bindings.
    fn namespace(&self) -> &str;

    /// Returns the local function name within `Self::namespace` (for example `"myFunc"`).
    ///
    /// Must be an unprefixed XML NCName matching the local part of the called `QName`.
    fn name(&self) -> &str;

    /// Returns optional inclusive `(min_args, max_args)` arity bounds checked before `Self::call`.
    ///
    /// # Returns
    ///
    /// - `Some((min, max))`: `FunctionRegistry::evaluate` rejects calls outside `min..=max`
    ///   with a `SchemaDefinition` error before invoking `Self::call`. Use `usize::MAX` for an
    ///   unbounded upper arity.
    /// - `None` (default): skips automatic arity validation for variadic or custom-validated
    ///   functions.
    fn arity(&self) -> Option<(usize, usize)> {
        None
    }

    /// Evaluates the function with already-evaluated argument values.
    ///
    /// # Arguments
    ///
    /// - `args`: Positional argument slice evaluated left-to-right from the expression AST.
    /// - `ctx`: Read-only `ExprContext` providing infoset navigation, variables, and error mode.
    ///
    /// # Returns
    ///
    /// The resulting `DfdlValue` on success.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (typically `SchemaDefinition` or the context's processing error kind)
    /// when argument types, values, or runtime evaluation constraints fail.
    fn call(&self, args: &[DfdlValue], ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue>;
}

/// Trait for a namespace-level provider handling a family of DFDL extension functions.
///
/// Useful when a library or plugin exposes many functions under one XML namespace URI
/// without defining a separate struct per function. Implementations must be `Send + Sync`
/// to support thread-safe sharing via `Arc`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
pub trait FunctionNamespaceProvider: Send + Sync {
    /// Returns the XML namespace URI served by this provider.
    fn namespace(&self) -> &str;

    /// Returns `true` if `local_name` is handled by this provider.
    ///
    /// Used both for dispatch and to recognize unprefixed calls when the schema binds
    /// the XML default namespace (`xmlns="..."`) to `Self::namespace`.
    ///
    /// # Arguments
    ///
    /// - `local_name`: Unprefixed XML local function name to test for membership.
    fn contains(&self, local_name: &str) -> bool;

    /// Returns optional inclusive `(min_args, max_args)` arity bounds for `local_name`.
    ///
    /// # Arguments
    ///
    /// - `_local_name`: Unprefixed local function name within `Self::namespace`.
    ///
    /// # Returns
    ///
    /// `None` by default (meaning arity is checked inside `Self::call`, if at all), or
    /// `Some((min_args, max_args))` enforced by `FunctionRegistry::evaluate`.
    fn arity(&self, _local_name: &str) -> Option<(usize, usize)> {
        None
    }

    /// Evaluates `local_name` within this provider's namespace.
    ///
    /// # Arguments
    ///
    /// - `local_name`: Unprefixed local function name within `Self::namespace`.
    /// - `args`: Positional slice of already-evaluated argument `DfdlValue`s.
    /// - `ctx`: Active `ExprContext` for infoset/variable access and error classification.
    ///
    /// # Returns
    ///
    /// - `Some(result)` when this provider handles `local_name`.
    /// - `None` if `local_name` is not handled by this provider, allowing `FunctionRegistry`
    ///   to fall back to any earlier registered provider for the same namespace.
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
/// `(namespace, local_name)`. When multiple `FunctionNamespaceProvider`s are registered for
/// the same namespace, later registrations are searched first.
///
/// Cloning a `FunctionRegistry` clones the `BTreeMap` structure and increments `Arc` reference
/// counts without copying underlying handler implementations.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
#[derive(Default, Clone)]
pub struct FunctionRegistry {
    /// Two-level map from `namespace_uri -> local_name -> UserDefinedFunction`.
    /// Uses `BTreeMap` for deterministic ordering and `no_std` + `alloc` compatibility.
    functions: BTreeMap<String, BTreeMap<String, Arc<dyn UserDefinedFunction>>>,
    /// Map from `namespace_uri -> Vec<FunctionNamespaceProvider>` in registration order;
    /// lookup iterates in reverse (LIFO) so later overrides take precedence.
    namespaces: BTreeMap<String, Vec<Arc<dyn FunctionNamespaceProvider>>>,
}

impl fmt::Debug for FunctionRegistry {
    /// Formats a compact structural summary of the registry without requiring `Debug` on trait objects.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FunctionRegistry")
            .field("function_namespaces", &self.functions.len())
            .field("provider_namespaces", &self.namespaces.len())
            .finish()
    }
}

impl FunctionRegistry {
    /// Creates an empty `FunctionRegistry` with no registered functions or namespace providers.
    #[must_use]
    pub fn new() -> Self {
        Self {
            functions: BTreeMap::new(),
            namespaces: BTreeMap::new(),
        }
    }

    /// Registers a single `UserDefinedFunction`, replacing any existing per-function entry
    /// with the same `(namespace, name)`.
    ///
    /// Per-function registrations shadow any `FunctionNamespaceProvider` handling the same
    /// `(namespace, name)`, while leaving unrelated functions and providers untouched.
    ///
    /// # Arguments
    ///
    /// - `func`: Shared handle to the `UserDefinedFunction` implementation to register.
    pub fn register_function(&mut self, func: Arc<dyn UserDefinedFunction>) {
        // Materialize owned keys once from the trait metadata before mutating the nested map.
        let ns = func.namespace().to_string();
        let name = func.name().to_string();
        self.functions.entry(ns).or_default().insert(name, func);
    }

    /// Registers a `FunctionNamespaceProvider` for its declared namespace URI.
    ///
    /// Providers for the same URI are stored in registration order and queried in reverse (LIFO),
    /// so newly registered providers override earlier ones for overlapping local names.
    ///
    /// # Arguments
    ///
    /// - `provider`: Shared handle to the `FunctionNamespaceProvider` implementation.
    pub fn register_namespace(&mut self, provider: Arc<dyn FunctionNamespaceProvider>) {
        let ns = provider.namespace().to_string();
        self.namespaces.entry(ns).or_default().push(provider);
    }

    /// Returns `true` if a function `(namespace, local_name)` is registered via either
    /// `Self::register_function` or `Self::register_namespace`.
    ///
    /// # Arguments
    ///
    /// - `namespace`: Resolved XML namespace URI (not a prefix).
    /// - `local_name`: Unprefixed XML local function name.
    #[must_use]
    pub fn contains(&self, namespace: &str, local_name: &str) -> bool {
        // Check exact per-function registrations first.
        if self
            .functions
            .get(namespace)
            .is_some_and(|m| m.contains_key(local_name))
        {
            return true;
        }
        // Fall back to namespace providers in reverse registration order.
        self.namespaces
            .get(namespace)
            .is_some_and(|providers| providers.iter().rev().any(|p| p.contains(local_name)))
    }

    /// Returns registered arity bounds `(min_args, max_args)` for `(namespace, local_name)`, if any.
    ///
    /// # Arguments
    ///
    /// - `namespace`: Resolved XML namespace URI.
    /// - `local_name`: Unprefixed local function name.
    ///
    /// # Returns
    ///
    /// Inclusive `(min_args, max_args)` from the highest-priority handler that owns
    /// `(namespace, local_name)`, or `None` if unregistered or if the handler leaves arity
    /// unchecked.
    #[must_use]
    pub fn arity(&self, namespace: &str, local_name: &str) -> Option<(usize, usize)> {
        // Per-function registrations take precedence over namespace providers.
        if let Some(func) = self
            .functions
            .get(namespace)
            .and_then(|m| m.get(local_name))
        {
            return func.arity();
        }
        // Query matching providers from newest to oldest, matching dispatch precedence.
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
    /// # Arguments
    ///
    /// - `namespace`: Resolved XML namespace URI for the call target.
    /// - `name`: Parsed `QName` (its `local_name` selects the function and its `prefix` formats
    ///   diagnostic messages on arity errors).
    /// - `args`: Slice of pre-evaluated argument values in positional order.
    /// - `ctx`: Read-only `ExprContext` passed through to the handler.
    ///
    /// # Returns
    ///
    /// - `Some(Ok(val))` / `Some(Err(err))` when a per-function entry or provider handles the call.
    /// - `None` if neither a per-function registration nor a matching namespace provider
    ///   handles `(namespace, name.local_name)`, allowing the caller to try built-in functions.
    pub(crate) fn evaluate(
        &self,
        namespace: &str,
        name: &QName,
        args: &[DfdlValue],
        ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        let local = name.local_name.as_str();
        // Priority 1: exact `(namespace, local)` per-function registration.
        if let Some(func) = self.functions.get(namespace).and_then(|m| m.get(local)) {
            if let Err(err) = check_registered_arity(func.arity(), name, args.len()) {
                return Some(Err(err));
            }
            return Some(func.call(args, ctx));
        }

        // Priority 2: namespace providers searched LIFO (newest registration first).
        if let Some(providers) = self.namespaces.get(namespace) {
            for provider in providers.iter().rev() {
                if provider.contains(local) {
                    if let Err(err) =
                        check_registered_arity(provider.arity(local), name, args.len())
                    {
                        return Some(Err(err));
                    }
                    // If `call` returns `None` despite `contains` returning `true`, continue
                    // searching older providers rather than treating the lookup as fatal.
                    if let Some(res) = provider.call(local, args, ctx) {
                        return Some(res);
                    }
                }
            }
        }
        None
    }
}

/// Validates an actual argument count against optional inclusive `(min_args, max_args)` bounds.
///
/// # Arguments
///
/// - `arity`: Optional inclusive `(min_args, max_args)` bounds; `None` disables checking.
/// - `name`: Called `QName` used to render `prefix:local_name` (or `local_name`) in error output.
/// - `actual_len`: Number of arguments supplied at the call site.
///
/// # Returns
///
/// `Ok(())` if `arity` is `None` or `actual_len` lies within `min_args..=max_args`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` formatted via `format_arity_error` on mismatch.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
fn check_registered_arity(
    arity: Option<(usize, usize)>,
    name: &QName,
    actual_len: usize,
) -> DFDLResult<()> {
    if let Some((min_args, max_args)) = arity {
        if !(min_args..=max_args).contains(&actual_len) {
            // Preserve the caller's XML prefix in diagnostics when non-empty.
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

/// Initialization callback invoked lazily on first access to `get_global_function_registry`.
///
/// Receives a mutable empty `FunctionRegistry` to populate outside the global registry lock.
#[cfg(any(feature = "std", test))]
pub type FunctionRegistryInitFn = fn(&mut FunctionRegistry);

/// Process-wide singleton state backing `get_global_function_registry`.
#[cfg(any(feature = "std", test))]
struct GlobalFunctionRegistryState {
    /// Active shared registry snapshot, if explicitly installed or lazily built.
    registry: Option<Arc<FunctionRegistry>>,
    /// Optional lazy builder invoked once if `registry` is `None` on first access.
    default_init: Option<FunctionRegistryInitFn>,
}

/// Lock-free initialization flag so unconfigured `get_global_function_registry()` calls skip locking.
///
/// Uses Acquire/Release ordering paired with writes under `GLOBAL_FN_REGISTRY_STATE` so callers
/// reading `false` in non-test builds safely observe that neither `registry` nor `default_init`
/// has been configured.
#[cfg(any(feature = "std", test))]
static HAS_GLOBAL_FN_REGISTRY: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Mutex-guarded holder for the process-wide fallback `FunctionRegistry` and lazy initializer.
#[cfg(any(feature = "std", test))]
static GLOBAL_FN_REGISTRY_STATE: std::sync::Mutex<GlobalFunctionRegistryState> =
    std::sync::Mutex::new(GlobalFunctionRegistryState {
        registry: None,
        default_init: None,
    });

/// Acquires `GLOBAL_FN_REGISTRY_STATE`, recovering cleanly from mutex poisoning.
///
/// Poison recovery prevents a panic in one test or initialization hook from cascading into
/// unrelated expression evaluations across the process.
#[cfg(any(feature = "std", test))]
#[inline]
fn lock_fn_registry_state() -> std::sync::MutexGuard<'static, GlobalFunctionRegistryState> {
    GLOBAL_FN_REGISTRY_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Sets a fallback initialization function called when `get_global_function_registry` is first accessed.
///
/// Has no effect if `set_global_function_registry` has already installed a registry instance,
/// because `get_global_function_registry` checks `state.registry` before `state.default_init`.
///
/// # Arguments
///
/// - `init_fn`: Function pointer populating a fresh `FunctionRegistry`.
#[cfg(any(feature = "std", test))]
pub fn set_default_function_init(init_fn: FunctionRegistryInitFn) {
    let mut state = lock_fn_registry_state();
    state.default_init = Some(init_fn);
    // Publish availability so fast-path callers in non-test builds enter the slow path.
    HAS_GLOBAL_FN_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Replaces the process-wide fallback `FunctionRegistry` used when an expression context
/// does not supply a context-scoped registry.
///
/// Any `Arc<FunctionRegistry>` handles previously obtained from `get_global_function_registry`
/// remain valid immutable snapshots of the prior registry.
///
/// # Arguments
///
/// - `registry`: Fully configured `FunctionRegistry` to publish globally.
#[cfg(any(feature = "std", test))]
pub fn set_global_function_registry(registry: FunctionRegistry) {
    let arc_reg = Arc::new(registry);
    let mut state = lock_fn_registry_state();
    state.registry = Some(arc_reg);
    HAS_GLOBAL_FN_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Returns a shared handle to the global fallback `FunctionRegistry` if initialized.
///
/// On first access with no installed registry, invokes the configured `default_init` hook outside
/// the mutex lock (preventing deadlocks on re-entrant calls), or installs the built-in unit-test
/// UDF fixtures when compiled with `cfg(test)`.
///
/// # Returns
///
/// - `Some(Arc<FunctionRegistry>)` if a global registry is installed or lazily initialized.
/// - `None` if unconfigured (in non-test `std` builds).
#[cfg(any(feature = "std", test))]
#[must_use]
pub fn get_global_function_registry() -> Option<Arc<FunctionRegistry>> {
    // Fast-path: when neither a global registry nor a lazy init hook was configured,
    // return immediately without acquiring the mutex. (Disabled under `cfg(test)` so tests
    // still auto-populate `test_udfs` on first access.)
    #[cfg(not(test))]
    if !HAS_GLOBAL_FN_REGISTRY.load(core::sync::atomic::Ordering::Acquire) {
        return None;
    }

    // Phase 1: check for an already-installed registry or copy out the lazy init hook.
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
        // Re-acquire lock and verify another thread or re-entrant call did not win the race.
        let mut state = lock_fn_registry_state();
        if let Some(ref existing) = state.registry {
            return Some(Arc::clone(existing));
        }
        state.registry = Some(Arc::clone(&built));
        HAS_GLOBAL_FN_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
        return Some(built);
    }

    // In unit tests with no explicit registry or `default_init`, lazily install the test UDFs.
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
/// `FunctionRegistry` explicitly via `ExprContext`, `ParserEngine`, or `UnparserEngine`.
///
/// # Returns
///
/// Always returns `None` when neither the `std` feature nor `cfg(test)` is active.
#[cfg(not(any(feature = "std", test)))]
#[inline]
#[must_use]
pub fn get_global_function_registry() -> Option<Arc<FunctionRegistry>> {
    None
}

/// Process-wide test synchronization mutex guarding tests that mutate global registry state.
#[cfg(test)]
pub(crate) static FUNCTION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serializes tests that mutate global function registry state.
///
/// Recovers from mutex poisoning so one failing test does not abort subsequent tests holding
/// `FUNCTION_TEST_LOCK`.
///
/// # Returns
///
/// A `MutexGuard` held for the duration of the test's global registry mutations.
#[cfg(test)]
pub(crate) fn lock_function_registry_test() -> std::sync::MutexGuard<'static, ()> {
    FUNCTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Resets the global function registry to the built-in unit-test UDF fixtures.
///
/// Callers in unit tests should hold `lock_function_registry_test` to avoid racing with
/// parallel tests.
#[cfg(test)]
pub(crate) fn init_test_functions() {
    set_global_function_registry(super::test_udfs::build_test_function_registry());
}

/// Unit tests covering `Arc` handle snapshot stability and re-entrant `default_init` safety.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    /// Minimal test `UserDefinedFunction` that echoes its fixed local name under `"urn:test:registry"`.
    struct DummyFn(&'static str);

    impl UserDefinedFunction for DummyFn {
        /// Returns the fixed test namespace URI `"urn:test:registry"`.
        fn namespace(&self) -> &str {
            "urn:test:registry"
        }

        /// Returns the local name stored in `self.0`.
        fn name(&self) -> &str {
            self.0
        }

        /// Returns `DfdlValue::String(self.0)` regardless of arguments or context.
        fn call(&self, _args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
            Ok(DfdlValue::String(String::from(self.0)))
        }
    }

    /// Verifies that replacing the global registry leaves previously cloned `Arc` handles intact.
    #[test]
    fn held_function_registry_handle_remains_valid_after_replacement() {
        // Arrange: isolate global registry mutations and install a custom registry with `firstFn`.
        let _guard = lock_function_registry_test();
        let mut first = FunctionRegistry::new();
        first.register_function(Arc::new(DummyFn("firstFn")));
        set_global_function_registry(first);

        // Act: obtain a shared handle, confirm membership, then replace the global registry.
        let held = get_global_function_registry().expect("first registry");
        assert!(held.contains("urn:test:registry", "firstFn"));

        init_test_functions();
        // Assert: the held `Arc` snapshot still sees `firstFn`, while the new global does not.
        assert!(held.contains("urn:test:registry", "firstFn"));
        assert!(!get_global_function_registry()
            .expect("replaced")
            .contains("urn:test:registry", "firstFn"));
    }

    /// Verifies that `default_init` can call back into `set_global_function_registry` and
    /// `get_global_function_registry` without deadlocking on `GLOBAL_FN_REGISTRY_STATE`.
    #[test]
    fn default_function_init_can_reenter_registry_without_deadlock() {
        // Arrange: serialize test execution and define a one-shot re-entrant init hook.
        let _guard = lock_function_registry_test();
        static REENTRY_GUARD: AtomicBool = AtomicBool::new(false);

        /// Initialization hook that re-enters the global registry API on its first invocation.
        fn reentrant_init(reg: &mut FunctionRegistry) {
            if !REENTRY_GUARD.swap(true, AtomicOrdering::SeqCst) {
                set_global_function_registry(
                    super::super::test_udfs::build_test_function_registry(),
                );
                let _ = get_global_function_registry();
            }
            reg.register_function(Arc::new(DummyFn("reentrantFn")));
        }

        // Clear global registry state before registering the re-entrant initializer.
        {
            let mut state = lock_fn_registry_state();
            state.registry = None;
            state.default_init = None;
        }
        REENTRY_GUARD.store(false, AtomicOrdering::SeqCst);
        set_default_function_init(reentrant_init);

        // Act: trigger lazy initialization and verify a registry handle is returned without deadlock.
        let resolved = get_global_function_registry();
        assert!(resolved.is_some());

        // Cleanup: restore standard test UDFs and clear `default_init` for subsequent tests.
        init_test_functions();
        {
            let mut state = lock_fn_registry_state();
            state.default_init = None;
        }
    }
}
