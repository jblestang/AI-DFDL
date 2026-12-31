//! DFDL Layer Extension Trait and Registry.
//!
//! Provides the core abstraction for DFDL layer extensions (`dfdlx:layer` /
//! `dfdlx:layerTransform`), allowing external and standard layer plugins to hook
//! into parsing, unparsing, and schema compilation without hardcoding concrete
//! layer implementations inside `dfdl-core`.
//!
//! # Architecture Role
//!
//! * **Trait contract (`Layer`)**: Defines pre-parse buffering hints
//!   (`Layer::max_input_bytes`), pre-parse stream inspection or transformation
//!   (`Layer::parse_wrap`), post-sequence validation/variable emission
//!   (`Layer::post_parse`), and unparse buffer transformation
//!   (`Layer::unparse_transform`).
//! * **Registry (`LayerRegistry`)**: Thread-safe collection of `Arc<dyn Layer>`
//!   instances resolved by local name or QName. Engines can either share a
//!   process-wide registry (`get_global_registry`) under `std` or receive an
//!   explicit isolated registry via `with_layer_registry` (mandatory in strict
//!   `#![no_std]` builds).
//!
//! # Key Invariants
//!
//! * **Zero-advance pre-parse contract**: `Layer::parse_wrap` inspects raw input
//!   bytes at the parent reader's starting position without advancing it; the
//!   parser kernel advances the outer stream only after the inner sequence
//!   succeeds.
//! * **Reentrancy-safe global initialization**: `get_global_registry` drops the
//!   `GLOBAL_REGISTRY_STATE` mutex before invoking `LayerInitFn` and uses a
//!   double-checked insert so initialization callbacks may call
//!   `set_global_registry` or `find_layer` without deadlocking.
//! * **Explicit registry isolation**: Passing an explicit `LayerRegistry` to an
//!   engine completely bypasses the global registry.
//!
//! # Normative References
//!
//! * [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Sequence Groups)
//! * [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (DFDL Extensions)
//! * [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

pub mod contract;
pub mod registry;
#[cfg(any(test, feature = "test-helpers"))]
mod test_mocks;

pub use contract::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
pub use registry::{find_layer, get_global_registry, is_known_layer, LayerRegistry};
#[cfg(any(test, feature = "test-helpers"))]
pub use registry::init_test_layers;
#[cfg(any(feature = "std", test))]
pub use registry::{set_default_layer_init, set_global_registry, LayerInitFn};

/// Unit tests for global registry lifecycle, reentrancy, and per-engine isolation.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::DFDLResult;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use registry::{build_test_layers, lock_registry_state, lock_registry_test};

    /// Minimal identity layer fixture parameterized by its canonical name.
    struct CustomLayer(&'static str);
    impl Layer for CustomLayer {
        /// Returns the fixture's static layer name.
        fn name(&self) -> &'static str {
            self.0
        }
        /// Leaves the unparsed byte buffer unchanged.
        fn unparse_transform(
            &self,
            _buffer: &mut Vec<u8>,
            _ctx: &mut LayerUnparseContext<'_>,
        ) -> DFDLResult<()> {
            Ok(())
        }
    }

    /// Verifies that `Arc<LayerRegistry>` handles obtained prior to a global
    /// registry replacement remain valid snapshots while new lookups observe the
    /// replacement registry.
    #[test]
    fn held_registry_handle_remains_valid_after_replacement() {
        // Arrange: serialize global registry mutations and install a registry with `oldCustomLayer`.
        let _test_guard = lock_registry_test();
        let mut first = build_test_layers();
        first.register(Arc::new(CustomLayer("oldCustomLayer")));
        set_global_registry(first);

        // Act: capture a shared snapshot handle before swapping the global registry.
        let held = get_global_registry();
        assert!(held
            .as_ref()
            .is_some_and(|r| r.is_known_layer("oldCustomLayer")));

        // Replace global registry with a fresh instance without `oldCustomLayer`.
        set_global_registry(build_test_layers());

        // Assert: held `Arc` still resolves the old layer while global lookups reflect the new one.
        assert!(held
            .as_ref()
            .is_some_and(|r| r.is_known_layer("oldCustomLayer")));
        assert!(!is_known_layer("oldCustomLayer"));
        assert!(is_known_layer("twoByteSwap"));
    }

    /// Verifies that a lazy `LayerInitFn` can re-enter `set_global_registry` and
    /// `find_layer` during `get_global_registry` without deadlocking, and that
    /// double-checked insertion preserves a concurrently installed registry.
    #[test]
    fn default_init_can_reenter_registry_without_deadlock() {
        // Arrange: serialize against sibling tests and guard against infinite reentrant recursion.
        let _test_guard = lock_registry_test();
        use core::sync::atomic::{AtomicBool, Ordering};
        static GUARD: AtomicBool = AtomicBool::new(false);

        /// Lazy initializer that optionally overwrites the global registry on first entry.
        fn reentrant_init(reg: &mut LayerRegistry) {
            *reg = build_test_layers();
            reg.register(Arc::new(CustomLayer("reentrantLayer")));
            if !GUARD.swap(true, Ordering::SeqCst) {
                // Calling `set_global_registry` / `find_layer` from within `init_fn` must not deadlock.
                set_global_registry(build_test_layers());
                let _ = find_layer("twoByteSwap");
            }
        }

        // Save the previous `default_init` hook and clear the cached registry so `reentrant_init` fires.
        let prev_default = {
            let mut state = lock_registry_state();
            let prev_def = state.default_init;
            state.registry = None;
            state.default_init = Some(reentrant_init);
            prev_def
        };
        GUARD.store(false, Ordering::SeqCst);

        // Act & Assert (reentrant branch): `get_global_registry` completes without deadlock.
        let reg = get_global_registry();
        assert!(reg.is_some());

        // Also exercise normal unlocked initialization without overwriting inside `init_fn`:
        {
            let mut state = lock_registry_state();
            state.registry = None;
        }
        // Assert (non-overwriting branch): `reentrantLayer` built by `init_fn` is retained.
        let reg2 = get_global_registry();
        assert!(reg2
            .as_ref()
            .is_some_and(|r| r.is_known_layer("reentrantLayer")));

        // Restore standard test registry cleanly for sibling tests.
        {
            let mut state = lock_registry_state();
            state.default_init = prev_default;
            state.registry = Some(Arc::new(build_test_layers()));
        }
    }
}
