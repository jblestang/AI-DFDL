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

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use crate::error::DFDLResult;
use crate::expr::variables::VariableMap;

/// Mutable execution context passed to `Layer::parse_wrap` and `Layer::post_parse`.
///
/// Exposes the active DFDL variable scope alongside the parent `BitReader`'s
/// bounding bit limit and 0-based bit offset at the time of the hook call.
///
/// # Normative References
///
/// * [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// * [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct LayerParseContext<'a> {
    /// Active mutable variable map for the current sequence scope.
    ///
    /// Layers read input configuration variables (such as `layerLength`,
    /// `boundaryMark`, or `layerEncoding`) and write output variables (such as
    /// computed checksums or byte counts) into this map.
    pub variable_map: &'a mut VariableMap,
    /// Optional absolute 0-based bit limit active on the enclosing reader.
    ///
    /// Represents the outer framing boundary inherited from enclosing elements
    /// or layers, in bits from the start of the underlying stream (not relative
    /// to `current_position`). `None` when the enclosing reader is unbounded.
    pub bit_limit: Option<usize>,
    /// Starting 0-based bit position in the reader when the hook is invoked.
    ///
    /// In `parse_wrap`, this is the layer's entry bit offset prior to inner
    /// sequence parsing. In `post_parse`, this is the bit offset after inner
    /// sequence consumption and any `InPlace` post-skip alignment.
    pub current_position: usize,
}

/// Stream preparation mode returned by `Layer::parse_wrap` during parsing.
///
/// Determines whether the parser kernel executes the inner `<xs:sequence>`
/// against a newly decoded byte buffer (`Transformed`) or directly against the
/// parent `BitReader` (`InPlace`).
///
/// # Normative References
///
/// * [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub enum LayerParseInput {
    /// Transformed stream: replaces the input data with decoded bytes for the inner sequence.
    ///
    /// The parser creates an isolated sub-reader over `data` (inheriting the
    /// active bit order and effective sequence byte order) and advances the
    /// parent reader only if the inner sequence succeeds.
    Transformed {
        /// Decompressed, decoded, or unfolded bytes supplied to the inner sequence.
        ///
        /// Stored in logical byte order starting at bit offset `0` of the
        /// temporary `SliceByteSource`.
        data: Vec<u8>,
        /// Optional cumulative mapping from decoded byte count to original stream byte count.
        ///
        /// When `Some(offsets)`, `offsets[k]` (where `k` is the 0-based number of
        /// decoded bytes consumed, rounded up via `(bits + 7) / 8`) gives the
        /// exact number of original input bytes to skip in the parent reader.
        /// Used by variable-rate layers such as line folding; falls back to the
        /// raw slice length if `k` is out of bounds.
        orig_byte_offsets: Option<Vec<usize>>,
        /// Optional fixed number of original input bytes consumed on success.
        ///
        /// Ignored when `orig_byte_offsets` is `Some(_)`. When `Some(n)`, the
        /// parent reader skips `min(n, raw_len)` whole bytes on success instead
        /// of consuming the entire raw slice passed to `parse_wrap`. When both
        /// this field and `orig_byte_offsets` are `None`, all `raw_len` bytes
        /// are consumed.
        orig_consumed_bytes: Option<usize>,
        /// Optional exact valid bit length of `data`, in bits (0-based limit).
        ///
        /// Applied as a bit limit on the transformed sub-reader to trim trailing
        /// pad bits in bit-packed encodings (such as AIS 6-bit armor) where the
        /// decoded payload is not an exact multiple of 8 bits.
        data_bit_limit: Option<usize>,
    },
    /// In-place stream: inspects bytes or sets variables without copying or replacing the stream.
    ///
    /// The parser executes the inner sequence directly on the parent `BitReader`
    /// with an isolated delimiter/terminator stack and a reset `layer_bit_origin`.
    InPlace {
        /// Optional relative bit limit to enforce from `current_position`, in bits.
        ///
        /// The parser clamps `current_position + bit_limit` against any existing
        /// enclosing reader limit so a layer can only narrow, never widen, its
        /// bounds. On success, any unread bits up to this target limit are
        /// skipped; when `None`, consumed bits are rounded up to a byte boundary.
        bit_limit: Option<usize>,
        /// Optional number of trailing bits to skip after inner sequence completion.
        ///
        /// Applied after any `bit_limit` padding or byte-boundary alignment on
        /// success, typically to consume a framing delimiter such as a boundary
        /// mark. Units are bits.
        post_skip_bits: Option<usize>,
    },
}

/// Mutable execution context passed to `Layer::unparse_transform`.
///
/// Provides access to the post-sequence variable scope and the exact unpadded
/// bit count emitted by the inner sequence prior to byte flushing.
///
/// # Normative References
///
/// * [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// * [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct LayerUnparseContext<'a> {
    /// Active mutable variable map for the current sequence scope.
    ///
    /// Layers may read framing parameters (such as target length or boundary
    /// mark) or update output-value-calculated (OVC) layer variables during
    /// unparsing.
    pub variable_map: &'a mut VariableMap,
    /// Exact bit length written into the sub-writer before byte-boundary flush.
    ///
    /// Measured in 0-based bits from the start of the layer's temporary
    /// `VecByteSink`. Bit-packed layers (such as 6-bit armor) inspect this
    /// value to distinguish meaningful payload bits from trailing zero-fill bits
    /// introduced by flushing the final partial byte.
    pub bit_length: usize,
}

/// Core extension trait implemented by all DFDL layer plugins.
///
/// Each `Layer` represents a `dfdlx:layerTransform` algorithm registered under
/// a canonical name and attached to an `<xs:sequence>` in a DFDL schema. Because
/// layer instances are stored behind `Arc<dyn Layer>` inside `LayerRegistry`,
/// implementations must be thread-safe (`Send + Sync`) and stateless across
/// independent parse/unparse calls (passing per-invocation state via
/// `LayerParseContext` / `LayerUnparseContext` variables).
///
/// # Normative References
///
/// * [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
/// * [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub trait Layer: Send + Sync {
    /// Returns the canonical local name of this layer (e.g. `"gzip"`, `"twoByteSwap"`).
    ///
    /// Used by `Layer::matches_name` for case-insensitive lookup against schema
    /// `dfdlx:layer` / `dfdlx:layerTransform` attributes.
    fn name(&self) -> &'static str;

    /// Returns `true` if `name` matches this layer's canonical name.
    ///
    /// Strips any XML QName prefix before `':'` (for example `"dfdlx:gzip"` ->
    /// `"gzip"`) and compares the local segment ASCII case-insensitively
    /// against `self.name()`.
    ///
    /// # Arguments
    ///
    /// * `name` - Layer identifier from schema IR, either a bare local name or
    ///   a prefixed QName.
    fn matches_name(&self, name: &str) -> bool {
        // Extract the local part if a namespace prefix is present (`prefix:local`).
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case(self.name())
    }

    /// Returns an optional upper bound (in whole bytes) on raw input needed by `Layer::parse_wrap`.
    ///
    /// The parser clamps the slice buffered or peeked from the `BitReader` to
    /// `min(available_whole_bytes, max)` before enforcing resource limits.
    /// Returning `Some(0)` completely skips input peeking/buffering for layers
    /// that only inspect or initialize variables. Returning `None` (the default)
    /// exposes all remaining bounded whole bytes up to `ResourceLimits::max_schema_bytes`.
    ///
    /// # Arguments
    ///
    /// * `variable_map` - Read-only view of the active (or schema-default)
    ///   `VariableMap`, allowing dynamic bounds derived from DFDL variables
    ///   such as `layerLength`.
    fn max_input_bytes(&self, variable_map: &VariableMap) -> Option<usize> {
        let _ = variable_map;
        None
    }

    /// Pre-parse hook executed immediately before parsing the layered `<xs:sequence>`.
    ///
    /// Inspects `raw_bytes` starting at `ctx.current_position` without advancing
    /// the caller's `BitReader`, optionally mutates `ctx.variable_map`, and
    /// returns either `LayerParseInput::Transformed` (decoded sub-stream) or
    /// `LayerParseInput::InPlace` (default, unbounded pass-through).
    ///
    /// # Arguments
    ///
    /// * `raw_bytes` - Contiguous slice of whole bytes starting at the layer
    ///   entry position, bounded by any enclosing `bit_limit` and `max_input_bytes`.
    /// * `ctx` - Mutable `LayerParseContext` carrying variables, outer limit,
    ///   and 0-based starting bit position.
    ///
    /// # Errors
    ///
    /// Implementations should return `DFDLErrorKind::Parse` on malformed layer
    /// framing, insufficient data, or invalid decoded payloads, or propagate
    /// variable lookup/assignment errors.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let _ = (raw_bytes, ctx);
        // Default pass-through: parse in place with no layer-imposed bounds or skip.
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Post-parse hook executed immediately after the inner sequence succeeds.
    ///
    /// Called only when `parse_sequence_members` succeeds and the parent reader
    /// has advanced past the layer's consumed bits/bytes and any `post_skip_bits`.
    /// Layers use this hook to validate trailing checksums or publish derived
    /// variables (such as byte lengths). Default implementation is a no-op.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Mutable `LayerParseContext` positioned at the end of the layer
    ///   with the post-sequence `variable_map`.
    ///
    /// # Errors
    ///
    /// Implementations may return `DFDLErrorKind::Parse` if post-parse
    /// verification (such as checksum validation) fails, or propagate variable
    /// assignment errors.
    fn post_parse(&self, ctx: &mut LayerParseContext<'_>) -> DFDLResult<()> {
        let _ = ctx;
        Ok(())
    }

    /// Unparse transform hook applied to the buffered output of the inner sequence.
    ///
    /// During unparsing, the engine serializes the `<xs:sequence>` into a fresh
    /// byte buffer (flushed to a whole-byte boundary), records the exact bit
    /// count in `ctx.bit_length`, and passes the mutable `Vec<u8>` here so the
    /// layer can compress, encode, swap bytes, compute checksums, or append
    /// boundary delimiters before the bytes are written to the outer stream.
    ///
    /// # Arguments
    ///
    /// * `buffer` - Mutable byte vector containing the flushed inner sequence
    ///   output; modified in place to become the physical wire representation.
    /// * `ctx` - Mutable `LayerUnparseContext` providing active variables and
    ///   the exact `bit_length` produced prior to flushing.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` (or other `DFDLError`) if encoding,
    /// length constraints, or variable updates fail.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()>;
}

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
        Self {
            layers: Vec::new(),
        }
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
struct GlobalRegistryState {
    /// Cached shared registry once initialized or explicitly set.
    registry: Option<Arc<LayerRegistry>>,
    /// Fallback builder invoked on first demand when `registry` is `None`.
    default_init: Option<LayerInitFn>,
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
fn lock_registry_state() -> std::sync::MutexGuard<'static, GlobalRegistryState> {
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
    reg.register(Arc::new(test_mocks::MockIdentityTransformedLayer));
    reg
}

/// Serialization mutex guarding tests that mutate `GLOBAL_REGISTRY_STATE`.
#[cfg(test)]
static LAYER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Acquires `LAYER_TEST_LOCK` to prevent concurrent unit tests from racing on
/// the process-wide global registry.
#[cfg(test)]
fn lock_registry_test() -> std::sync::MutexGuard<'static, ()> {
    LAYER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
/// Initializes test mock layers when running internal `dfdl-core` tests.
///
/// No-ops if either a global `registry` or a `default_init` callback has
/// already been configured, preserving custom test setups.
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
#[cfg(test)]
#[path = "layer_test_mocks.rs"]
mod test_mocks;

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

/// Unit tests for global registry lifecycle, reentrancy, and per-engine isolation.
#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(held.as_ref().is_some_and(|r| r.is_known_layer("oldCustomLayer")));

        // Replace global registry with a fresh instance without `oldCustomLayer`.
        set_global_registry(build_test_layers());

        // Assert: held `Arc` still resolves the old layer while global lookups reflect the new one.
        assert!(held.as_ref().is_some_and(|r| r.is_known_layer("oldCustomLayer")));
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
        assert!(reg2.as_ref().is_some_and(|r| r.is_known_layer("reentrantLayer")));

        // Restore standard test registry cleanly for sibling tests.
        {
            let mut state = lock_registry_state();
            state.default_init = prev_default;
            state.registry = Some(Arc::new(build_test_layers()));
        }
    }

    /// Verifies end-to-end parser and unparser execution with a custom local
    /// `LayerRegistry`, and confirms an explicit empty registry strictly
    /// isolates an engine from globally registered layers.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn engines_with_layer_registry_support_custom_layers_and_isolate_from_globals() {
        use crate::encoding::EncodingKind;
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement};
        use crate::infoset::{DfdlSimpleType, DfdlValue};
        use crate::io::bitstream::{BitReader, BitWriter};
        use crate::io::sink::VecByteSink;
        use crate::io::source::SliceByteSource;
        use crate::io::traits::{BitOrder, ByteOrder};
        use crate::kernel::{ParserEngine, UnparserEngine};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, LengthUnits,
            Representation, ResolvedProperties, TermKind,
        };
        use crate::types::QName;

        /// Test layer performing bitwise `0xFF` inversion on transformed streams.
        struct XorInvertLayer;
        impl Layer for XorInvertLayer {
            /// Returns `"xorInvert"` as the canonical layer identifier.
            fn name(&self) -> &'static str {
                "xorInvert"
            }

            /// Decodes every raw byte via XOR `0xFF` and consumes the full slice.
            fn parse_wrap(
                &self,
                raw_bytes: &[u8],
                _ctx: &mut LayerParseContext<'_>,
            ) -> DFDLResult<LayerParseInput> {
                let data: Vec<u8> = raw_bytes.iter().map(|b| b ^ 0xFF).collect();
                let len = data.len();
                Ok(LayerParseInput::Transformed {
                    data,
                    orig_byte_offsets: None,
                    orig_consumed_bytes: Some(len),
                    data_bit_limit: None,
                })
            }

            /// Re-encodes buffered output bytes in place via XOR `0xFF`.
            fn unparse_transform(
                &self,
                buffer: &mut Vec<u8>,
                _ctx: &mut LayerUnparseContext<'_>,
            ) -> DFDLResult<()> {
                for b in buffer.iter_mut() {
                    *b ^= 0xFF;
                }
                Ok(())
            }
        }

        // Helper building a single-leaf `<root><lseq dfdlx:layer=...><val/></lseq></root>` schema
        // where `val` is a 2-byte explicit-length ASCII string.
        let build_layered_schema = |layer_name: &str| {
            let mut b = SchemaBuilder::new();
            let leaf = b
                .add_term_with_props(
                    QName::local("val"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("val"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(DfdlProp::Constant(2)),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut lprops = ResolvedProperties::default();
            lprops.ext_mut().layer = Some(layer_name.into());
            let lseq = b
                .add_term_with_props(
                    QName::local("lseq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![leaf],
                    }),
                    lprops,
                )
                .unwrap();
            let root = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(lseq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            b.set_root(root);
            b.build_semantic().unwrap()
        };

        // Helper building an infoset document `<root><val>{text}</val></root>` for unparsing.
        let make_doc = |text: &str| {
            let mut root = InfosetElement::complex(QName::local("root"));
            root.try_add_child(crate::infoset::tree::InfosetNode::Element(
                InfosetElement::simple(
                    QName::local("val"),
                    ElementState::Value(DfdlValue::String(text.into())),
                ),
            ))
            .unwrap();
            InfosetDocument::with_root(root)
        };

        // 1. Custom layer registered ONLY locally (never in global registry).
        let custom_schema = build_layered_schema("xorInvert");
        let mut custom_reg = LayerRegistry::new();
        custom_reg.register(Arc::new(XorInvertLayer));

        // Act & Assert (parse): wire bytes `['A'^0xFF, 'B'^0xFF]` decode to `"AB"`.
        let wire = [b'A' ^ 0xFF, b'B' ^ 0xFF];
        let mut reader = BitReader::new(
            SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let parsed = ParserEngine::new(&custom_schema, &mut reader)
            .with_layer_registry(&custom_reg)
            .parse_document()
            .unwrap();
        let root = parsed.root.as_ref().unwrap();
        let crate::infoset::tree::InfosetNode::Element(leaf_el) = root.children.first().unwrap();
        assert_eq!(leaf_el.state, ElementState::Value(DfdlValue::String("AB".into())));

        // Act & Assert (unparse): `"AB"` re-encodes back to the exact `0xFF`-XORed wire bytes.
        let doc = make_doc("AB");
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&custom_schema, &mut writer)
            .with_layer_registry(&custom_reg)
            .unparse_document(&doc)
            .unwrap();
        assert_eq!(writer.sink().as_slice(), &wire);

        // 2. Empty explicit registry strictly isolates engines from global layers (`twoByteSwap`).
        let swap_schema = build_layered_schema("twoByteSwap");
        let empty_reg = LayerRegistry::new();
        let mut iso_writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = UnparserEngine::new(&swap_schema, &mut iso_writer)
            .with_layer_registry(&empty_reg)
            .unparse_document(&doc)
            .unwrap_err();
        // Global `twoByteSwap` is NOT visible to an engine given an explicit empty registry.
        assert_eq!(err.kind, crate::error::DFDLErrorKind::SchemaDefinition);
        assert!(err.message.as_str().contains("twoByteSwap"));
        assert!(err.message.as_str().contains("not registered"));
    }
}
