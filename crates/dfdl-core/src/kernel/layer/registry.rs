//! `LayerRegistry` storage and optional `std` process-wide global singleton.

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use super::contract::Layer;

/// Thread-safe registry mapping DFDL layer names to `Arc<dyn Layer>` implementations.
///
/// Lookup preserves registration order via linear scan, matching the first
/// registered layer whose `Layer::matches_name` returns `true`. Typically
/// populated once at startup and shared read-only across parser, unparser, and
/// compiler instances.
///
/// # Normative References
///
/// * [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct LayerRegistry {
    /// Ordered list of registered layer trait objects searched sequentially on lookup.
    layers: Vec<Arc<dyn Layer>>,
}

impl fmt::Debug for LayerRegistry {
    /// Formats a compact summary showing the number of registered layers
    /// without requiring `Layer` implementors to implement `Debug`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LayerRegistry")
            .field("layer_count", &self.layers.len())
            .finish()
    }
}

impl LayerRegistry {
    /// Creates an empty `LayerRegistry` containing no layers.
    #[must_use]
    pub fn new() -> Self {
        Self { layers: Vec::new() }
    }

    /// Appends a layer plugin to this registry.
    ///
    /// If another layer with a matching name was already registered, earlier
    /// entries take precedence during `LayerRegistry::get` lookups.
    ///
    /// # Arguments
    ///
    /// * `layer` - Shared handle to the `Layer` implementation to register.
    pub fn register(&mut self, layer: Arc<dyn Layer>) {
        self.layers.push(layer);
    }

    /// Finds the first registered layer matching `name` (bare name or QName).
    ///
    /// # Arguments
    ///
    /// * `name` - Layer name or prefixed QName to resolve via `Layer::matches_name`.
    ///
    /// # Returns
    ///
    /// `Some(Arc<dyn Layer>)` for the first matching registration, or `None` if
    /// no registered layer matches.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Layer>> {
        self.layers.iter().find(|l| l.matches_name(name)).cloned()
    }

    /// Returns `true` if any registered layer matches `name`.
    ///
    /// # Arguments
    ///
    /// * `name` - Layer name or prefixed QName to test.
    #[must_use]
    pub fn is_known_layer(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

/// Initialization callback invoked lazily on first access to `get_global_registry`.
///
/// Populates a newly constructed `LayerRegistry` when no explicit registry has
/// been installed via `set_global_registry`.
#[cfg(any(feature = "std", test))]
pub type LayerInitFn = fn(&mut LayerRegistry);

/// Process-wide state holding the cached global registry and lazy initializer hook.
#[cfg(any(feature = "std", test))]
pub(super) struct GlobalRegistryState {
    /// Cached shared registry once initialized or explicitly set.
    pub(super) registry: Option<Arc<LayerRegistry>>,
    /// Fallback builder invoked on first demand when `registry` is `None`.
    pub(super) default_init: Option<LayerInitFn>,
}

/// Lock-free initialization flag so unconfigured `get_global_registry()` calls skip locking.
///
/// Set with `Ordering::Release` whenever `default_init` or `registry` becomes
/// `Some(_)` and checked with `Ordering::Acquire` in non-test builds.
#[cfg(any(feature = "std", test))]
static HAS_GLOBAL_LAYER_REGISTRY: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Synchronized backing storage for the process-wide `LayerRegistry`.
#[cfg(any(feature = "std", test))]
static GLOBAL_REGISTRY_STATE: std::sync::Mutex<GlobalRegistryState> =
    std::sync::Mutex::new(GlobalRegistryState {
        registry: None,
        default_init: None,
    });

/// Acquires `GLOBAL_REGISTRY_STATE`, recovering cleanly from mutex poisoning.
///
/// Poisoning can occur if a test panics while holding the guard; unwrapping
/// `into_inner()` prevents cascading failures across subsequent tests.
#[cfg(any(feature = "std", test))]
#[inline]
pub(super) fn lock_registry_state() -> std::sync::MutexGuard<'static, GlobalRegistryState> {
    GLOBAL_REGISTRY_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Registers a fallback initialization callback invoked lazily by `get_global_registry`.
///
/// Does not overwrite an already-materialized global registry; instead stores
/// `init_fn` for the first `get_global_registry` call (or after `registry` is
/// cleared) and sets `HAS_GLOBAL_LAYER_REGISTRY` so the fast path enters the
/// locked initialization branch.
///
/// # Arguments
///
/// * `init_fn` - Pure function pointer that registers standard or custom layers
///   into a fresh `&mut LayerRegistry`.
#[cfg(any(feature = "std", test))]
pub fn set_default_layer_init(init_fn: LayerInitFn) {
    let mut state = lock_registry_state();
    state.default_init = Some(init_fn);
    // Publish availability so subsequent `get_global_registry` calls take the slow path.
    HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Installs an explicit global `LayerRegistry` used by default by parser, unparser, and compiler.
///
/// Wraps `registry` in an `Arc` and replaces any previously stored global
/// registry. Existing `Arc<LayerRegistry>` handles already cloned by callers
/// remain valid and continue seeing their snapshot.
///
/// # Arguments
///
/// * `registry` - Fully populated `LayerRegistry` to become the process-wide default.
#[cfg(any(feature = "std", test))]
pub fn set_global_registry(registry: LayerRegistry) {
    let arc_reg = Arc::new(registry);
    let mut state = lock_registry_state();
    state.registry = Some(arc_reg);
    // Mark global registry active for lock-free callers.
    HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Returns a shared handle to the global `LayerRegistry`, lazily initializing it if configured.
///
/// # Concurrency & Reentrancy
///
/// In non-test builds, checks `HAS_GLOBAL_LAYER_REGISTRY` first to return `None`
/// without locking when no registry or `LayerInitFn` has been configured. When
/// lazy initialization runs, the mutex is released before calling `init_fn`
/// and re-acquired for a double-checked insert, preventing deadlocks if
/// `init_fn` re-enters `set_global_registry` or `find_layer`.
///
/// # Returns
///
/// `Some(Arc<LayerRegistry>)` if a registry is installed, lazily built via
/// `set_default_layer_init`, or auto-populated with mock layers under `#[cfg(test)]`;
/// otherwise `None`.
#[cfg(any(feature = "std", test))]
#[must_use]
pub fn get_global_registry() -> Option<Arc<LayerRegistry>> {
    // Fast-path: when neither a global registry nor a lazy init hook was configured,
    // return immediately without acquiring the mutex.
    #[cfg(not(test))]
    if !HAS_GLOBAL_LAYER_REGISTRY.load(core::sync::atomic::Ordering::Acquire) {
        return None;
    }

    // Check for an already-initialized registry first; otherwise copy out `default_init`
    // and drop the mutex before invoking user code.
    let init_fn = {
        let state = lock_registry_state();
        if let Some(ref reg) = state.registry {
            return Some(Arc::clone(reg));
        }
        state.default_init
    };

    if let Some(init_fn) = init_fn {
        // Build the registry unlocked so `init_fn` can safely re-enter registry APIs.
        let mut reg = LayerRegistry::new();
        init_fn(&mut reg);
        let built = Arc::new(reg);
        let mut state = lock_registry_state();
        // Double-checked insert: preserve any registry installed concurrently or reentrantly.
        if let Some(ref existing) = state.registry {
            return Some(Arc::clone(existing));
        }
        state.registry = Some(Arc::clone(&built));
        HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
        return Some(built);
    }

    // In unit tests without a custom `default_init`, lazily populate the built-in mocks.
    #[cfg(test)]
    {
        let built = Arc::new(build_test_layers());
        let mut state = lock_registry_state();
        if let Some(ref existing) = state.registry {
            return Some(Arc::clone(existing));
        }
        state.registry = Some(Arc::clone(&built));
        HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
        Some(built)
    }
    #[cfg(not(test))]
    {
        None
    }
}

/// Returns `None` in strict `#![no_std]` builds without `std`; callers pass a `LayerRegistry`
/// explicitly via `with_layer_registry`.
#[cfg(not(any(feature = "std", test)))]
#[inline]
#[must_use]
pub fn get_global_registry() -> Option<Arc<LayerRegistry>> {
    None
}

/// Constructs a `LayerRegistry` pre-populated with all internal `dfdl-core` mock layers.
///
/// Registers the test doubles from `layer_test_mocks.rs` (`twoByteSwap`,
/// `bombOut`, `boundaryMark`, `checkDigit`, `IPv4Checksum`, `gzip`, `base64`,
/// `stlOk1`, and `identityTransformed`) for unit and integration tests.
#[cfg(any(test, feature = "test-helpers"))]
pub(super) fn build_test_layers() -> LayerRegistry {
    let mut reg = LayerRegistry::new();
    reg.register(Arc::new(test_mocks::MockTwoByteSwap));
    reg.register(Arc::new(test_mocks::MockBombOutLayer));
    reg.register(Arc::new(test_mocks::MockBoundaryMarkLayer));
    reg.register(Arc::new(test_mocks::MockCheckDigitLayer));
    reg.register(Arc::new(test_mocks::MockIpv4Layer));
    reg.register(Arc::new(test_mocks::MockGzipLayer));
    reg.register(Arc::new(test_mocks::MockBase64Layer));
    reg.register(Arc::new(test_mocks::MockStlOk1));
    reg.register(Arc::new(test_mocks::MockIdentityTransformedLayer));
    reg
}

/// Serialization mutex guarding tests that mutate `GLOBAL_REGISTRY_STATE`.
#[cfg(any(test, feature = "test-helpers"))]
static LAYER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Acquires `LAYER_TEST_LOCK` to prevent concurrent unit tests from racing on
/// the process-wide global registry.
#[cfg(any(test, feature = "test-helpers"))]
pub(super) fn lock_registry_test() -> std::sync::MutexGuard<'static, ()> {
    LAYER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(any(test, feature = "test-helpers"))]
/// Initializes test mock layers when running internal `dfdl-core` tests.
///
/// No-ops if either a global `registry` or a `default_init` callback has
/// already been configured, preserving custom test setups.
#[doc(hidden)]
pub fn init_test_layers() {
    let _test_guard = lock_registry_test();
    let mut state = lock_registry_state();
    // Only seed mock layers when no registry or custom initializer is present.
    if state.registry.is_none() && state.default_init.is_none() {
        state.registry = Some(Arc::new(build_test_layers()));
        HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
    }
}

/// Internal mock layer implementations used by `dfdl-core` tests when `dfdl-layers` is absent.
#[cfg(any(test, feature = "test-helpers"))]
use super::test_mocks;

/// Finds a registered layer matching `name` (bare name or QName) in the global registry.
///
/// # Arguments
///
/// * `name` - Layer name or prefixed QName to resolve.
///
/// # Returns
///
/// `Some(Arc<dyn Layer>)` when the global registry is initialized and contains a
/// matching layer; `None` otherwise (including in strict `#![no_std]` builds).
#[must_use]
pub fn find_layer(name: &str) -> Option<Arc<dyn Layer>> {
    get_global_registry().and_then(|r| r.get(name))
}

/// Checks whether a layer matching `name` is registered in the global registry.
///
/// # Arguments
///
/// * `name` - Layer name or prefixed QName to query.
///
/// # Returns
///
/// `true` if the global registry is available and contains a matching layer;
/// `false` otherwise.
#[must_use]
pub fn is_known_layer(name: &str) -> bool {
    get_global_registry().is_some_and(|r| r.is_known_layer(name))
}

