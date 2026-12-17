//! DFDL Layer Extension Trait and Registry.
//!
//! Provides the core abstraction for DFDL layer extensions (§dfdlx:layer),
//! allowing external and standard layers to hook into the parsing and unparsing pipelines
//! without hardcoded knowledge of specific layers in the core engine.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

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
        /// Optional exact valid bit length of `data` (used to trim trailing pad bits in bit-packed layers such as AIS 6-bit armor).
        data_bit_limit: Option<usize>,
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
    /// Exact bit length written to the layer buffer prior to final byte flush.
    pub bit_length: usize,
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

impl fmt::Debug for LayerRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LayerRegistry")
            .field("layer_count", &self.layers.len())
            .finish()
    }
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

/// Initialization callback invoked lazily on first access to [`get_global_registry`].
#[cfg(any(feature = "std", test))]
pub type LayerInitFn = fn(&mut LayerRegistry);

#[cfg(any(feature = "std", test))]
struct GlobalRegistryState {
    registry: Option<Arc<LayerRegistry>>,
    default_init: Option<LayerInitFn>,
}

/// Lock-free initialization flag so unconfigured `get_global_registry()` calls skip locking.
#[cfg(any(feature = "std", test))]
static HAS_GLOBAL_LAYER_REGISTRY: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(any(feature = "std", test))]
static GLOBAL_REGISTRY_STATE: std::sync::Mutex<GlobalRegistryState> =
    std::sync::Mutex::new(GlobalRegistryState {
        registry: None,
        default_init: None,
    });

#[cfg(any(feature = "std", test))]
#[inline]
fn lock_registry_state() -> std::sync::MutexGuard<'static, GlobalRegistryState> {
    GLOBAL_REGISTRY_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Sets a fallback initialization function called when [`get_global_registry`] is first accessed.
#[cfg(any(feature = "std", test))]
pub fn set_default_layer_init(init_fn: LayerInitFn) {
    let mut state = lock_registry_state();
    state.default_init = Some(init_fn);
    HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Sets the global layer registry used by default by parser, unparser, and compiler.
#[cfg(any(feature = "std", test))]
pub fn set_global_registry(registry: LayerRegistry) {
    let arc_reg = Arc::new(registry);
    let mut state = lock_registry_state();
    state.registry = Some(arc_reg);
    HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
}

/// Returns a shared handle to the global layer registry if initialized.
#[cfg(any(feature = "std", test))]
#[must_use]
pub fn get_global_registry() -> Option<Arc<LayerRegistry>> {
    // Fast-path: when neither a global registry nor a lazy init hook was configured,
    // return immediately without acquiring the mutex.
    #[cfg(not(test))]
    if !HAS_GLOBAL_LAYER_REGISTRY.load(core::sync::atomic::Ordering::Acquire) {
        return None;
    }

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
        HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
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
        HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
        Some(built)
    }
    #[cfg(not(test))]
    {
        None
    }
}

/// Returns `None` in strict `#![no_std]` builds without `std`; callers pass a [`LayerRegistry`]
/// explicitly via `with_layer_registry`.
#[cfg(not(any(feature = "std", test)))]
#[inline]
#[must_use]
pub fn get_global_registry() -> Option<Arc<LayerRegistry>> {
    None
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
    reg.register(Arc::new(test_mocks::MockIdentityTransformedLayer));
    reg
}

#[cfg(test)]
static LAYER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
fn lock_registry_test() -> std::sync::MutexGuard<'static, ()> {
    LAYER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
/// Initializes test mock layers when running internal dfdl-core tests.
pub fn init_test_layers() {
    let _test_guard = lock_registry_test();
    let mut state = lock_registry_state();
    if state.registry.is_none() && state.default_init.is_none() {
        state.registry = Some(Arc::new(build_test_layers()));
        HAS_GLOBAL_LAYER_REGISTRY.store(true, core::sync::atomic::Ordering::Release);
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

        struct XorInvertLayer;
        impl Layer for XorInvertLayer {
            fn name(&self) -> &'static str {
                "xorInvert"
            }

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
