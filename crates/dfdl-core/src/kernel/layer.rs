//! DFDL Layer Extension Trait and Registry.
//!
//! Provides the core abstraction for DFDL layer extensions (§dfdlx:layer),
//! allowing external and standard layers to hook into the parsing and unparsing pipelines
//! without hardcoded knowledge of specific layers in the core engine.

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;
#[cfg(not(feature = "std"))]
use core::cell::UnsafeCell;
#[cfg(not(feature = "std"))]
use core::ops::{Deref, DerefMut};
#[cfg(not(feature = "std"))]
use core::sync::atomic::{AtomicBool, Ordering};

use crate::error::DFDLResult;
use crate::expr::variables::VariableMap;

/// Context provided to a layer during parsing.
pub struct LayerParseContext<'a> {
    /// Active variable map for the current sequence scope.
    pub variable_map: &'a mut VariableMap,
    /// Current bit limit of the reader, if any.
    pub bit_limit: Option<usize>,
    /// Starting bit position in the reader before layer processing.
    pub current_position: usize,
}

/// Result of a layer's stream preparation hook during parsing.
pub enum LayerParseInput {
    /// Transformed stream: replaces the input data with transformed bytes for the inner sequence.
    Transformed {
        /// Decompressed, decoded, or unfolded bytes to be parsed by the inner sequence.
        data: Vec<u8>,
        /// Optional mapping from sub-reader consumed byte offset to original stream consumed byte offset.
        orig_byte_offsets: Option<Vec<usize>>,
        /// If specified, skips exactly this many original input bytes upon success.
        orig_consumed_bytes: Option<usize>,
    },
    /// In-place stream: layer inspects input bytes or sets variables without replacing the stream.
    InPlace {
        /// Relative bit limit to apply to the sequence from the current position.
        bit_limit: Option<usize>,
        /// Number of bits to skip after the sequence parsing completes (e.g. boundary marks).
        post_skip_bits: Option<usize>,
    },
}

/// Context provided to a layer during unparsing.
pub struct LayerUnparseContext<'a> {
    /// Active variable map for the current sequence scope.
    pub variable_map: &'a mut VariableMap,
}

/// Trait defining a DFDL Layer extension.
pub trait Layer: Send + Sync {
    /// Canonical name of the layer.
    fn name(&self) -> &'static str;

    /// Checks if this layer matches the specified layer name or QName.
    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case(self.name())
    }

    /// Optional upper bound on raw input bytes needed by [`Layer::parse_wrap`].
    /// Returning `Some(0)` skips input buffering for layers that operate solely on variables/in-place.
    fn max_input_bytes(&self, variable_map: &VariableMap) -> Option<usize> {
        let _ = variable_map;
        None
    }

    /// Pre-parse hook: inspects raw input bytes, sets variables, or transforms input bytes.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let _ = (raw_bytes, ctx);
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Post-parse hook: called after the inner sequence has parsed successfully.
    fn post_parse(&self, ctx: &mut LayerParseContext<'_>) -> DFDLResult<()> {
        let _ = ctx;
        Ok(())
    }

    /// Unparse transform hook: transforms or modifies the unparsed sequence buffer before writing.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()>;
}

/// Thread-safe registry of registered DFDL layers.
#[derive(Default)]
pub struct LayerRegistry {
    layers: Vec<Arc<dyn Layer>>,
}

impl LayerRegistry {
    /// Creates a new empty [`LayerRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
        }
    }

    /// Registers a layer in this registry.
    pub fn register(&mut self, layer: Arc<dyn Layer>) {
        self.layers.push(layer);
    }

    /// Finds a registered layer matching the given name or QName.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Layer>> {
        self.layers.iter().find(|l| l.matches_name(name)).cloned()
    }

    /// Returns `true` if a layer matching the given name is registered.
    #[must_use]
    pub fn is_known_layer(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

type LayerInitFn = fn(&mut LayerRegistry);

struct GlobalRegistryState {
    registry: Option<Arc<LayerRegistry>>,
    default_init: Option<LayerInitFn>,
}

/// Minimal `#![no_std]` spin-mutex synchronizing global layer registry access.
#[cfg(not(feature = "std"))]
struct SpinMutex<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// Safety: Mutual exclusion is enforced by `locked` acquire/release transitions.
#[cfg(not(feature = "std"))]
unsafe impl<T: Send> Sync for SpinMutex<T> {}
#[cfg(not(feature = "std"))]
unsafe impl<T: Send> Send for SpinMutex<T> {}

#[cfg(not(feature = "std"))]
impl<T> SpinMutex<T> {
    const fn new(val: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(val),
        }
    }

    fn lock(&self) -> SpinGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.locked.load(Ordering::Relaxed) {
                core::hint::spin_loop();
            }
        }
        SpinGuard { mutex: self }
    }
}

#[cfg(not(feature = "std"))]
struct SpinGuard<'a, T> {
    mutex: &'a SpinMutex<T>,
}

#[cfg(not(feature = "std"))]
impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        // Safety: The spin guard holds exclusive access to `data`.
        unsafe { &*self.mutex.data.get() }
    }
}

#[cfg(not(feature = "std"))]
impl<T> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // Safety: The spin guard holds exclusive access to `data`.
        unsafe { &mut *self.mutex.data.get() }
    }
}

#[cfg(not(feature = "std"))]
impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.locked.store(false, Ordering::Release);
    }
}

#[cfg(not(feature = "std"))]
static GLOBAL_REGISTRY_STATE: SpinMutex<GlobalRegistryState> = SpinMutex::new(GlobalRegistryState {
    registry: None,
    default_init: None,
});

#[cfg(not(feature = "std"))]
#[inline]
fn lock_registry_state() -> SpinGuard<'static, GlobalRegistryState> {
    GLOBAL_REGISTRY_STATE.lock()
}

#[cfg(feature = "std")]
static GLOBAL_REGISTRY_STATE: std::sync::Mutex<GlobalRegistryState> =
    std::sync::Mutex::new(GlobalRegistryState {
        registry: None,
        default_init: None,
    });

#[cfg(feature = "std")]
#[inline]
fn lock_registry_state() -> std::sync::MutexGuard<'static, GlobalRegistryState> {
    GLOBAL_REGISTRY_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Sets a fallback initialization function called when [`get_global_registry`] is first accessed.
pub fn set_default_layer_init(init_fn: LayerInitFn) {
    let mut state = lock_registry_state();
    state.default_init = Some(init_fn);
}

/// Sets the global layer registry used by default by parser, unparser, and compiler.
pub fn set_global_registry(registry: LayerRegistry) {
    let arc_reg = Arc::new(registry);
    let mut state = lock_registry_state();
    state.registry = Some(arc_reg);
}

/// Returns a shared handle to the global layer registry if initialized.
#[must_use]
pub fn get_global_registry() -> Option<Arc<LayerRegistry>> {
    let init_fn = {
        let state = lock_registry_state();
        if let Some(ref reg) = state.registry {
            return Some(Arc::clone(reg));
        }
        state.default_init
    };

    if let Some(init_fn) = init_fn {
        let mut reg = LayerRegistry::new();
        init_fn(&mut reg);
        let built = Arc::new(reg);
        let mut state = lock_registry_state();
        if let Some(ref existing) = state.registry {
            return Some(Arc::clone(existing));
        }
        state.registry = Some(Arc::clone(&built));
        return Some(built);
    }

    #[cfg(test)]
    {
        let built = Arc::new(build_test_layers());
        let mut state = lock_registry_state();
        if let Some(ref existing) = state.registry {
            return Some(Arc::clone(existing));
        }
        state.registry = Some(Arc::clone(&built));
        Some(built)
    }
    #[cfg(not(test))]
    {
        None
    }
}

#[cfg(test)]
fn build_test_layers() -> LayerRegistry {
    let mut reg = LayerRegistry::new();
    reg.register(Arc::new(test_mocks::MockTwoByteSwap));
    reg.register(Arc::new(test_mocks::MockBombOutLayer));
    reg.register(Arc::new(test_mocks::MockBoundaryMarkLayer));
    reg.register(Arc::new(test_mocks::MockCheckDigitLayer));
    reg.register(Arc::new(test_mocks::MockIpv4Layer));
    reg.register(Arc::new(test_mocks::MockGzipLayer));
    reg.register(Arc::new(test_mocks::MockBase64Layer));
    reg.register(Arc::new(test_mocks::MockStlOk1));
    reg
}

#[cfg(test)]
#[cfg(feature = "std")]
static LAYER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
#[cfg(not(feature = "std"))]
static LAYER_TEST_LOCK: SpinMutex<()> = SpinMutex::new(());

#[cfg(test)]
fn lock_registry_test() -> impl Drop {
    #[cfg(feature = "std")]
    {
        LAYER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
    #[cfg(not(feature = "std"))]
    {
        LAYER_TEST_LOCK.lock()
    }
}

#[cfg(test)]
/// Initializes test mock layers when running internal dfdl-core tests.
pub fn init_test_layers() {
    let _test_guard = lock_registry_test();
    let mut state = lock_registry_state();
    if state.registry.is_none() && state.default_init.is_none() {
        state.registry = Some(Arc::new(build_test_layers()));
    }
}

#[cfg(test)]
#[path = "layer_test_mocks.rs"]
mod test_mocks;

/// Finds a registered layer by name from the global registry.
#[must_use]
pub fn find_layer(name: &str) -> Option<Arc<dyn Layer>> {
    get_global_registry().and_then(|r| r.get(name))
}

/// Checks whether a layer is registered in the global registry.
#[must_use]
pub fn is_known_layer(name: &str) -> bool {
    get_global_registry().is_some_and(|r| r.is_known_layer(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CustomLayer(&'static str);
    impl Layer for CustomLayer {
        fn name(&self) -> &'static str {
            self.0
        }
        fn unparse_transform(
            &self,
            _buffer: &mut Vec<u8>,
            _ctx: &mut LayerUnparseContext<'_>,
        ) -> DFDLResult<()> {
            Ok(())
        }
    }

    #[test]
    fn held_registry_handle_remains_valid_after_replacement() {
        let _test_guard = lock_registry_test();
        let mut first = build_test_layers();
        first.register(Arc::new(CustomLayer("oldCustomLayer")));
        set_global_registry(first);

        let held = get_global_registry();
        assert!(held.as_ref().is_some_and(|r| r.is_known_layer("oldCustomLayer")));

        // Replace global registry with a fresh instance without `oldCustomLayer`.
        set_global_registry(build_test_layers());

        // Held Arc still safely resolves the old layer; new lookups see the replacement.
        assert!(held.as_ref().is_some_and(|r| r.is_known_layer("oldCustomLayer")));
        assert!(!is_known_layer("oldCustomLayer"));
        assert!(is_known_layer("twoByteSwap"));
    }

    #[test]
    fn default_init_can_reenter_registry_without_deadlock() {
        let _test_guard = lock_registry_test();
        use core::sync::atomic::{AtomicBool, Ordering};
        static GUARD: AtomicBool = AtomicBool::new(false);

        fn reentrant_init(reg: &mut LayerRegistry) {
            *reg = build_test_layers();
            reg.register(Arc::new(CustomLayer("reentrantLayer")));
            if !GUARD.swap(true, Ordering::SeqCst) {
                // Calling `set_global_registry` / `find_layer` from within `init_fn` must not deadlock.
                set_global_registry(build_test_layers());
                let _ = find_layer("twoByteSwap");
            }
        }

        let prev_default = {
            let mut state = lock_registry_state();
            let prev_def = state.default_init;
            state.registry = None;
            state.default_init = Some(reentrant_init);
            prev_def
        };
        GUARD.store(false, Ordering::SeqCst);

        let reg = get_global_registry();
        assert!(reg.is_some());

        // Also exercise normal unlocked initialization without overwriting inside `init_fn`:
        {
            let mut state = lock_registry_state();
            state.registry = None;
        }
        let reg2 = get_global_registry();
        assert!(reg2.as_ref().is_some_and(|r| r.is_known_layer("reentrantLayer")));

        // Restore standard test registry cleanly for sibling tests.
        {
            let mut state = lock_registry_state();
            state.default_init = prev_default;
            state.registry = Some(Arc::new(build_test_layers()));
        }
    }
}
