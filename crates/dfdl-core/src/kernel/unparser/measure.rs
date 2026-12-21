//! Content- and value-length bit/character measurement for DFDL unparsing.
//!
//! This module implements speculative dry-run unparsing to evaluate
//! `dfdl:contentLength($node, $units)` and `dfdl:valueLength($node, $units)`
//! expressions during unparsing, as well as `dfdl:outputValueCalc` length
//! dependencies and `lengthKind="prefixed"` prefix-length headers.
//!
//! # Architecture Role
//!
//! Measurement runs an isolated `UnparserEngine` against an in-memory
//! `VecByteSink` wrapped in a `BitWriter` seeded at the caller's
//! `start_bit_offset`. By executing the same serialization, escape-scheme,
//! alignment, and fill-byte logic as normal unparsing, measured lengths remain
//! exact down to the single bit even under `MSBF`/`LSBF` bit ordering,
//! variable-width encodings, and dynamic `outputValueCalc` chains.
//!
//! # Key Invariants
//!
//! - **Framing boundary**: Leading `prefixLength` fields and the element's
//!   own initiator/terminator are always excluded from content/value length.
//! - **Content vs. value length**: `include_element_unused = true`
//!   (`dfdl:contentLength`) retains explicit-length complex `fillByte` trailing
//!   padding and simple padding; `include_element_unused = false`
//!   (`dfdl:valueLength`) strips unused padding via `MeasureStrip` while
//!   preserving `dfdl:truncateSpecifiedLengthString` semantics.
//! - **Memoization soundness**: `measure_element_content_bits_ex` keys
//!   `ContentLengthCache` by element pointer, term ID, bit offset, array
//!   context, and 64-bit FNV-1a hashes of both element subtree state and
//!   active unparser environment (`VariableMap`, `ovc_values`,
//!   `unparsed_start_bits`), preventing stale hits or quadratic re-measurement.
//! - **Constant fast path**: Simple binary elements with statically proven
//!   `constant_content_and_value_bits` bypass `UnparserEngine` allocation only
//!   after `binary_value_fits_exact_bits` validates value range constraints.
//!
//! # Measurement Flow
//!
//! ```text
//! measure_element_content_bits / measure_element_content_bits_with_cache
//!   └─▶ measure_element_content_bits_ex
//!         ├─[static constant bits & range OK]─▶ return exact_bits (O(1))
//!         ├─[ContentLengthCache hit]          ─▶ return cached bits
//!         └─[miss] ─▶ measure_element_content_core(req, collect_bytes=false)
//!                       ├─ seed BitWriter at start_bit_offset
//!                       ├─ execute newVariableInstance (parent scope)
//!                       ├─ seed enclosing active delimiters (escape schemes)
//!                       ├─ unparse SimpleElement / ComplexElement payload
//!                       └─ compute bit delta & merge child cache entries
//!
//! measure_element_content_chars_ex
//!   └─▶ measure_element_content_core(req, collect_bytes=true)
//!         ├─ realign bit-shifted sink bytes back to bit offset 0
//!         └─ count fixed char bits / UTF-16 code units / decoded chars
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` and explicit/prefixed/delimited sizing)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape schemes and enclosing active delimiters)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (String padding, trimming, and `truncateSpecifiedLengthString`)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`xs:hexBinary` representation and length rules)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparser model, `outputValueCalc`, and suspension resolution)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` and `dfdl:valueLength` functions)
//!
//! # Sub-byte Realignment (`collect_bytes = true`)
//!
//! `BitWriter::with_bit_offset` initializes an empty sink with `pad = start_bit_offset % 8`
//! leading bits rather than `start_bit_offset / 8` zero bytes. When extracting
//! payload bytes for character decoding:
//! - In `LSBF`, payload bit 0 starts at bit `pad` of byte 0, so each byte `i`
//!   is `(b[i] >> pad) | (b[i + 1] << (8 - pad))`.
//! - In `MSBF`, payload bit 0 starts `pad` bits from the MSB of byte 0, so each
//!   byte `i` is `(b[i] << pad) | (b[i + 1] >> (8 - pad))`.
//! - Any unused trailing bits in the final byte (`measured % 8 != 0`) are masked
//!   to zero so text decoders never observe garbage pad bits.

extern crate alloc;

use super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetDocument, InfosetElement};
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::sink::VecByteSink;
use crate::schema::semantic::{SemanticSchema, SemanticTerm, SemanticTermKind};
use crate::schema::types::{
    LengthKind, LengthUnits, NilKind, NodeId, Representation, Utf16Width,
};

/// Full evaluation context for content- and value-length measurement during parsing and unparsing.
///
/// Bundles the target infoset node, its canonical schema path, and all active
/// unparser environment state needed to evaluate dynamic DFDL properties
/// (such as expressions for `encoding`, `byteOrder`, `length`, `outputValueCalc`,
/// `newVariableInstance`, and enclosing delimiters) identically to live unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparser evaluation state)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` and `dfdl:valueLength`)
#[derive(Clone, Copy)]
pub(crate) struct MeasurementRequest<'a> {
    /// Compiled semantic schema containing term definitions, encodings, and codec plans.
    pub schema: &'a SemanticSchema,
    /// Optional root infoset document used to evaluate cross-element XPath expressions.
    pub doc: Option<&'a InfosetDocument>,
    /// Target infoset element whose content or value length is being measured.
    pub elem: &'a InfosetElement,
    /// Absolute infoset path to `elem`, used for term lookup and relative path navigation.
    pub path: &'a crate::types::InfosetPath,
    /// Optional active variable bindings visible at the measurement site.
    pub vmap: Option<&'a crate::expr::variables::VariableMap>,
    /// Optional shared memoization cache keyed by `ContentLengthCacheKey` to avoid
    /// quadratic re-measurement of nested length-prefixed containers.
    pub cache: Option<&'a core::cell::RefCell<crate::expr::eval::context::ContentLengthCache>>,
    /// Selects between content length (`true`) and value length (`false`).
    ///
    /// When `true` (`dfdl:contentLength`), explicit-length complex trailing `fillByte`
    /// padding and simple padding are retained. When `false` (`dfdl:valueLength`),
    /// unused padding is stripped while keeping string truncation semantics.
    pub include_element_unused: bool,
    /// 0-based bit offset in the output stream where `elem` begins.
    ///
    /// Seeded into `BitWriter::with_bit_offset` so internal alignment fill bits
    /// are computed modulo 8 relative to the element's true stream position.
    pub start_bit_offset: usize,
    /// 1-based occurrence index (`dfdl:occursIndex()`) active when measuring array items.
    ///
    /// Defaults to `1` for scalar or non-array elements.
    pub occurs_index: usize,
    /// Whether measurement is occurring inside an array context for `dfdl:occursIndex()`.
    ///
    /// When `false`, `dfdl:occursIndex()` expressions outside arrays follow DFDL §18.5.4 rules.
    pub in_array_context: bool,
    /// Pre-evaluated `dfdl:outputValueCalc` values keyed by infoset path string.
    ///
    /// Consulted before re-evaluating an element's `outputValueCalc` expression during
    /// speculative unparsing so already-resolved forward dependencies remain consistent.
    pub ovc_values: Option<&'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    /// Recorded 0-based start bit positions of already-unparsed elements, used by
    /// length expressions or nested `dfdl:contentLength` / `dfdl:valueLength` calls.
    pub unparsed_start_bits: Option<&'a alloc::collections::BTreeMap<alloc::string::String, usize>>,
    /// Active XML namespace prefix-to-URI bindings inherited from enclosing scopes.
    ///
    /// Used as a fallback whenever `schema.term_namespaces(term.id)` is empty.
    pub in_scope_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    /// Optional custom DFDL extension function registry for expression evaluation.
    ///
    /// Forwarded to both the speculative `UnparserEngine` and OVC `ExprContext`.
    pub function_registry: Option<&'a crate::expr::FunctionRegistry>,
    /// Optional DFDL layer transform registry for layered sequences.
    ///
    /// Required when measuring complex elements containing `dfdlx:layerTransform` sequences.
    pub layer_registry: Option<&'a crate::kernel::layer::LayerRegistry>,
}

/// Measures the exact content length in bits of an infoset element according to `schema`.
///
/// Convenience wrapper around `measure_element_content_bits_with_cache` with no
/// memoization cache (`cache = None`) and `include_element_unused = true`.
/// For complex elements, unparses children with their internal alignment and framing,
/// including any explicit-length trailing `fillByte` padding, while excluding outer
/// initiator, terminator, and prefix length. For simple elements, unparses the
/// payload without outer delimiters.
///
/// # Arguments
///
/// - `schema`: Compiled `SemanticSchema` (or wrapper implementing `AsRef<SemanticSchema>`).
/// - `doc`: Optional root `InfosetDocument` for XPath context resolution.
/// - `elem`: Target `InfosetElement` to measure.
/// - `path`: Canonical `InfosetPath` locating `elem` in the schema and document.
/// - `vmap`: Optional `VariableMap` supplying active DFDL variables.
///
/// # Returns
///
/// Measured content length in bits (`usize`).
///
/// # Errors
///
/// Returns `DFDLError` if the schema term cannot be resolved, an unparse error
/// occurs (e.g., nil element without `nilValue`, out-of-range scalar), or a
/// retryable suspension is triggered by an unresolved `outputValueCalc` dependency.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparsing and length calculation)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength`)
pub fn measure_element_content_bits<S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    doc: Option<&InfosetDocument>,
    elem: &InfosetElement,
    path: &crate::types::InfosetPath,
    vmap: Option<&crate::expr::variables::VariableMap>,
) -> DFDLResult<usize> {
    measure_element_content_bits_with_cache(schema, doc, elem, path, vmap, None)
}

/// Memoized version of `measure_element_content_bits` that avoids quadratic re-measurement
/// on nested length-prefixed containers.
///
/// Constructs a default `MeasurementRequest` at 0-based `start_bit_offset = 0`,
/// 1-based `occurs_index = 1`, and `include_element_unused = true`, then delegates
/// to `measure_element_content_bits_ex`.
///
/// # Arguments
///
/// - `schema`: Compiled `SemanticSchema` (or wrapper implementing `AsRef<SemanticSchema>`).
/// - `doc`: Optional root `InfosetDocument` for XPath context resolution.
/// - `elem`: Target `InfosetElement` to measure.
/// - `path`: Canonical `InfosetPath` locating `elem` in the schema and document.
/// - `vmap`: Optional `VariableMap` supplying active DFDL variables.
/// - `cache`: Optional shared `ContentLengthCache` cell used for memoizing results.
///
/// # Returns
///
/// Measured content length in bits (`usize`).
///
/// # Errors
///
/// Propagates any schema lookup, encoding, range, or suspension error from
/// `measure_element_content_bits_ex`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength`)
pub fn measure_element_content_bits_with_cache<S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    doc: Option<&InfosetDocument>,
    elem: &InfosetElement,
    path: &crate::types::InfosetPath,
    vmap: Option<&crate::expr::variables::VariableMap>,
    cache: Option<&core::cell::RefCell<crate::expr::eval::context::ContentLengthCache>>,
) -> DFDLResult<usize> {
    measure_element_content_bits_ex(&MeasurementRequest {
        schema: schema.as_ref(),
        doc,
        elem,
        path,
        vmap,
        cache,
        include_element_unused: true,
        start_bit_offset: 0,
        occurs_index: 1,
        in_array_context: false,
        ovc_values: None,
        unparsed_start_bits: None,
        in_scope_namespaces: &[],
        function_registry: None,
        layer_registry: None,
    })
}

/// 64-bit FNV-1a offset basis (`14695981039346656037`) used to seed cache key hashes.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// 64-bit FNV-1a prime multiplier (`1099511628211`) used per mixed byte.
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// Mixes a raw byte slice into the 64-bit FNV-1a accumulator `h`.
///
/// Follows standard FNV-1a order (XOR byte, then wrapping multiply by `FNV_PRIME`)
/// with zero heap allocation.
///
/// # Arguments
///
/// - `h`: Mutable 64-bit FNV-1a state accumulator.
/// - `bytes`: Byte slice to fold sequentially into `h`.
///
/// # Invariants
///
/// Mixing is order-sensitive and streaming-associative: calling `fnv_mix_bytes`
/// on concatenated sub-slices yields the exact same hash as calling it once on
/// the combined slice.
#[inline]
fn fnv_mix_bytes(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        // XOR lowest 8 bits first, then spread via wrapping multiplication by FNV prime.
        *h ^= u64::from(b);
        *h = h.wrapping_mul(FNV_PRIME);
    }
}

/// Mixes a `usize` into the 64-bit FNV-1a accumulator `h` in little-endian byte order.
///
/// Used as a domain separator for string/byte slice lengths and vector counts so
/// adjacent variable-length fields cannot collide by concatenation (for example,
/// `"ab" + "c"` vs. `"a" + "bc"`).
///
/// # Arguments
///
/// - `h`: Mutable 64-bit FNV-1a state accumulator.
/// - `v`: Unsigned length or count encoded as fixed-width `to_le_bytes()`.
///
/// # Invariants
///
/// Always encodes `v` in little-endian byte order for deterministic hashing across
/// targets of the same pointer width.
#[inline]
fn fnv_mix_usize(h: &mut u64, v: usize) {
    fnv_mix_bytes(h, &v.to_le_bytes());
}

/// Mixes a `DfdlValue` directly into the FNV-1a hash state without heap allocation.
///
/// Each variant mixes a unique 1-byte discriminant tag (`0..=16`) before its payload
/// so identically formatted representations of distinct types (e.g., `Int(5)` vs.
/// `Long(5)` or `String("5")` vs. `Decimal("5")`) produce distinct hashes.
///
/// # Design Notes
///
/// - Integer types serialize via fixed-width little-endian byte slices.
/// - Floating-point types hash `to_bits()` rather than numeric equality so `-0.0`
///   and `+0.0` remain distinguishable under IEEE-754 bit representations.
/// - Calendar types (`DateTime`, `Date`, `Time`) format into a stack-allocated
///   `IsoStackBuf` so hashing stays allocation-free.
/// - Variable-length slices (`String`, `HexBinary`, `Decimal`, formatted calendars)
///   mix `fnv_mix_usize(len)` before their bytes as a length delimiter.
///
/// # Arguments
///
/// - `h`: Mutable 64-bit FNV-1a state accumulator.
/// - `val`: Typed scalar `DfdlValue` to fold into `h`.
fn fnv_mix_dfdl_value(h: &mut u64, val: &DfdlValue) {
    match val {
        // Tag 0: UTF-8 string with length prefix to prevent concatenation collisions.
        DfdlValue::String(s) => {
            fnv_mix_bytes(h, &[0]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        // Tag 1: 32-bit signed integer (`xs:int`) in little-endian bytes.
        DfdlValue::Int(v) => {
            fnv_mix_bytes(h, &[1]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        // Tag 2: 64-bit signed integer (`xs:long`) in little-endian bytes.
        DfdlValue::Long(v) => {
            fnv_mix_bytes(h, &[2]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        // Tag 3: 16-bit signed integer (`xs:short`) in little-endian bytes.
        DfdlValue::Short(v) => {
            fnv_mix_bytes(h, &[3]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        // Tag 4: 8-bit signed integer (`xs:byte`) as raw unsigned byte.
        DfdlValue::Byte(v) => {
            fnv_mix_bytes(h, &[4, *v as u8]);
        }
        // Tag 5: 64-bit unsigned integer (`xs:unsignedLong`) in little-endian bytes.
        DfdlValue::UnsignedLong(v) => {
            fnv_mix_bytes(h, &[5]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        // Tag 6: 32-bit unsigned integer (`xs:unsignedInt`) in little-endian bytes.
        DfdlValue::UnsignedInt(v) => {
            fnv_mix_bytes(h, &[6]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        // Tag 7: 16-bit unsigned integer (`xs:unsignedShort`) in little-endian bytes.
        DfdlValue::UnsignedShort(v) => {
            fnv_mix_bytes(h, &[7]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        // Tag 8: 8-bit unsigned integer (`xs:unsignedByte`).
        DfdlValue::UnsignedByte(v) => {
            fnv_mix_bytes(h, &[8, *v]);
        }
        // Tag 9: Boolean (`xs:boolean`) encoded as 0 or 1.
        DfdlValue::Boolean(b) => {
            fnv_mix_bytes(h, &[9, u8::from(*b)]);
        }
        // Tag 10: 32-bit float (`xs:float`) hashed by raw IEEE-754 bits so +0.0 != -0.0.
        DfdlValue::Float(f) => {
            fnv_mix_bytes(h, &[10]);
            fnv_mix_bytes(h, &f.to_bits().to_le_bytes());
        }
        // Tag 11: 64-bit float (`xs:double`) hashed by raw IEEE-754 bits so +0.0 != -0.0.
        DfdlValue::Double(d) => {
            fnv_mix_bytes(h, &[11]);
            fnv_mix_bytes(h, &d.to_bits().to_le_bytes());
        }
        // Tag 12: Raw byte sequence (`xs:hexBinary`) with length prefix.
        DfdlValue::HexBinary(b) => {
            fnv_mix_bytes(h, &[12]);
            fnv_mix_usize(h, b.len());
            fnv_mix_bytes(h, b);
        }
        // Tag 13: ISO-8601 `xs:dateTime` formatted into a stack buffer to avoid heap allocation.
        DfdlValue::DateTime(dt) => {
            let mut cal_buf = crate::infoset::IsoStackBuf::new();
            let s = dt.as_str_in(&mut cal_buf);
            fnv_mix_bytes(h, &[13]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        // Tag 14: ISO-8601 `xs:date` formatted into a stack buffer to avoid heap allocation.
        DfdlValue::Date(d) => {
            let mut cal_buf = crate::infoset::IsoStackBuf::new();
            let s = d.as_str_in(&mut cal_buf);
            fnv_mix_bytes(h, &[14]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        // Tag 15: ISO-8601 `xs:time` formatted into a stack buffer to avoid heap allocation.
        DfdlValue::Time(t) => {
            let mut cal_buf = crate::infoset::IsoStackBuf::new();
            let s = t.as_str_in(&mut cal_buf);
            fnv_mix_bytes(h, &[15]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        // Tag 16: Arbitrary-precision decimal (`xs:decimal`) lexical string with length prefix.
        DfdlValue::Decimal(s) => {
            fnv_mix_bytes(h, &[16]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
    }
}

/// Recursively mixes an `InfosetElement` subtree into the FNV-1a hash state `h`.
///
/// Captures element local name, `ElementState` discriminant (`0..=4`), any scalar
/// `DfdlValue`, child count, and every descendant element in document order so any
/// mutation to the measured subtree invalidates cached length entries.
///
/// # Arguments
///
/// - `h`: Mutable 64-bit FNV-1a state accumulator.
/// - `elem`: Root of the infoset element subtree to digest.
///
/// # Invariants
///
/// Prefixing `elem.children.len()` ensures `[A, [B]]` and `[A, B]` produce distinct
/// subtree digests even if local names match.
fn fnv_mix_elem(h: &mut u64, elem: &InfosetElement) {
    // Mix local element name so renamed or substituted elements hash differently.
    fnv_mix_bytes(h, elem.name.local_name.as_bytes());
    // Encode ElementState variant so Absent/Empty/Nil/NoValue/Value remain distinct.
    let tag: u8 = match &elem.state {
        ElementState::Absent => 0,
        ElementState::Empty => 1,
        ElementState::Nil => 2,
        ElementState::NoValue => 3,
        ElementState::Value(_) => 4,
    };
    fnv_mix_bytes(h, &[tag]);
    // Fold the typed value only when present in `ElementState::Value`.
    if let ElementState::Value(ref val) = elem.state {
        fnv_mix_dfdl_value(h, val);
    }
    // Length-prefix children before recursing to distinguish subtree boundaries.
    fnv_mix_usize(h, elem.children.len());
    // Recurse into every child element in document order.
    for crate::infoset::InfosetNode::Element(child) in &elem.children {
        fnv_mix_elem(h, child);
    }
}

/// Computes a 64-bit FNV-1a digest of an element's `InfosetPath` and `InfosetElement` subtree.
///
/// Used as `ContentLengthCacheKey::state_hash` so memoized measurements are never
/// reused across different schema paths or mutated element/descendant states.
///
/// # Arguments
///
/// - `path`: Canonical `InfosetPath` identifying the element's position.
/// - `elem`: Target `InfosetElement` subtree.
///
/// # Returns
///
/// 64-bit FNV-1a hash digest covering path absoluteness, path segments, and subtree state.
fn hash_element_state(path: &crate::types::InfosetPath, elem: &InfosetElement) -> u64 {
    let mut h = FNV_OFFSET;
    // Hash path absoluteness (`true` for `/` paths, `false` for relative) and segment count.
    fnv_mix_bytes(&mut h, &[u8::from(path.is_absolute())]);
    fnv_mix_usize(&mut h, path.segments().len());
    // Mix each segment with an explicit byte-length prefix to avoid boundary ambiguity.
    for seg in path.segments() {
        fnv_mix_usize(&mut h, seg.len());
        fnv_mix_bytes(&mut h, seg.as_bytes());
    }
    // Fold the element's local name, state, value, and entire child subtree.
    fnv_mix_elem(&mut h, elem);
    h
}

/// Computes a 64-bit FNV-1a digest of the external unparser environment affecting measurement.
///
/// Captures all visible DFDL variables (name, `VariableState` tag, current value),
/// resolved `outputValueCalc` values, and recorded `unparsed_start_bits` positions.
/// Any change in these maps alters expression evaluation during measurement and
/// therefore invalidates cached `ContentLengthCache` hits.
///
/// # Arguments
///
/// - `vmap`: Optional active `VariableMap`.
/// - `ovc_values`: Optional map of path strings to resolved `outputValueCalc` values.
/// - `unparsed_start_bits`: Optional map of path strings to 0-based start bit positions.
///
/// # Returns
///
/// 64-bit FNV-1a hash digest representing the combined environment state.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:newVariableInstance` scoping)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc` dependency state)
fn hash_env_state(
    vmap: Option<&crate::expr::variables::VariableMap>,
    ovc_values: Option<&alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    unparsed_start_bits: Option<&alloc::collections::BTreeMap<alloc::string::String, usize>>,
) -> u64 {
    let mut h = FNV_OFFSET;
    // Mix variable count, local names, lifecycle states, and current bound values.
    // VariableState affects `dfdl:newVariableInstance` and read/default resolution rules.
    if let Some(vm) = vmap {
        fnv_mix_usize(&mut h, vm.variables.len());
        for v in &vm.variables {
            fnv_mix_bytes(&mut h, v.name.local_name.as_bytes());
            // Encode every `VariableState` variant distinctly so default vs. set values differ.
            let st_tag = match v.state.get() {
                crate::expr::variables::VariableState::Undefined => 0u8,
                crate::expr::variables::VariableState::Defined => 1,
                crate::expr::variables::VariableState::Evaluating => 2,
                crate::expr::variables::VariableState::ReadDefault => 3,
                crate::expr::variables::VariableState::Read => 4,
                crate::expr::variables::VariableState::Set => 5,
            };
            fnv_mix_bytes(&mut h, &[st_tag]);
            // Fold the bound variable value when populated.
            if let Some(ref cur) = v.current_value {
                fnv_mix_dfdl_value(&mut h, cur);
            }
        }
    }
    // Mix resolved outputValueCalc entries in deterministic BTreeMap key order.
    // Length-prefix keys so adjacent path/value pairs cannot collide.
    if let Some(ovc) = ovc_values {
        fnv_mix_usize(&mut h, ovc.len());
        for (k, val) in ovc {
            fnv_mix_usize(&mut h, k.len());
            fnv_mix_bytes(&mut h, k.as_bytes());
            fnv_mix_dfdl_value(&mut h, val);
        }
    }
    // Mix recorded element start-bit positions in deterministic BTreeMap key order.
    // Changes in upstream element bit positions alter downstream alignment padding.
    if let Some(usb) = unparsed_start_bits {
        fnv_mix_usize(&mut h, usb.len());
        for (k, &pos) in usb {
            fnv_mix_usize(&mut h, k.len());
            fnv_mix_bytes(&mut h, k.as_bytes());
            fnv_mix_usize(&mut h, pos);
        }
    }
    h
}

/// Collects the sequence, choice, and group-reference chain from `curr_id` down to `target_id`.
///
/// Performs a cycle-safe depth-first search over model-group nodes (`Sequence`,
/// `Choice`, `GroupRef`) beneath `curr_id` without descending into child element
/// terms. When `target_id` is reached, `chain` receives the enclosing group
/// `NodeId`s in bottom-up (innermost-to-outermost) order.
///
/// # Arguments
///
/// - `schema`: Compiled `SemanticSchema` containing term graph nodes.
/// - `curr_id`: Current `NodeId` being inspected in the traversal.
/// - `target_id`: Child element or group `NodeId` being searched for.
/// - `visited`: Cycle-guard list of already-visited `NodeId`s.
/// - `chain`: Output accumulator populated in bottom-up order on success.
///
/// # Returns
///
/// `true` if `target_id` is reachable through model-group nodes from `curr_id`,
/// `false` otherwise.
///
/// # Invariants
///
/// `chain` is left untouched on branches that return `false`, and only receives
/// ancestor model-group `NodeId`s on the single successful path to `target_id`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence and choice model groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Model group references and delimiter scoping)
pub(crate) fn collect_enclosing_group_chain(
    schema: &SemanticSchema,
    curr_id: NodeId,
    target_id: NodeId,
    visited: &mut alloc::vec::Vec<NodeId>,
    chain: &mut alloc::vec::Vec<NodeId>,
) -> bool {
    // Base case: reached the target term.
    if curr_id == target_id {
        return true;
    }
    // Guard against cyclic group references in malformed or recursive schemas.
    if visited.contains(&curr_id) {
        return false;
    }
    visited.push(curr_id);
    // Missing node ID cannot enclose the target.
    let Some(curr) = schema.semantic_term(curr_id) else {
        return false;
    };
    // Recurse only through model groups and group references; element boundaries stop the search
    // because nested elements establish their own framing and delimiter scopes.
    let found = match &curr.kind {
        // Check each sequence member in schema order until one reaches `target_id`.
        SemanticTermKind::Sequence(seq) => seq.members.iter().any(|m| {
            collect_enclosing_group_chain(schema, m.member_id, target_id, visited, chain)
        }),
        // Check each choice branch until one reaches `target_id`.
        SemanticTermKind::Choice(ch) => ch.branches.iter().any(|b| {
            collect_enclosing_group_chain(schema, b.branch_id, target_id, visited, chain)
        }),
        // Follow group references transparently through their resolved target group.
        SemanticTermKind::GroupRef(gref) => {
            collect_enclosing_group_chain(schema, gref.immediate_target, target_id, visited, chain)
        }
        // Do not cross child element boundaries into nested complex structures.
        SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => false,
    };
    // Push on unwind so `chain` records groups from innermost to outermost.
    if found {
        chain.push(curr_id);
    }
    found
}

/// Seeds `unparser.active_delimiters` with enclosing and own terminators/separators for delimited measurement.
///
/// Under DFDL escape schemes (`dfdl:escapeKind="escapeCharacter"` or
/// `"escapeBlock"`), text values must escape not only their own terminator but
/// also any active enclosing sequence/choice/element delimiters that remain in
/// scope. Because speculative measurement starts from a fresh `UnparserEngine`,
/// this helper reconstructs the enclosing delimiter stack from root down to
/// `term`—clearing the stack whenever an explicit/prefixed/pattern element or
/// `choiceLengthKind="explicit"` choice blocks outer delimiter visibility.
///
/// # Arguments
///
/// - `unparser`: Freshly created measurement `UnparserEngine` whose `active_delimiters`
///   and temporary path/namespace fields are updated and then restored.
/// - `schema`: Compiled `SemanticSchema` used to walk ancestor terms and model groups.
/// - `path`: Absolute `InfosetPath` to the measured element.
/// - `term`: Compiled `SemanticTerm` corresponding to `path`.
///
/// # Returns
///
/// `Ok(())` once active delimiters are populated (or skipped when not delimited).
///
/// # Errors
///
/// Propagates errors from evaluating dynamic delimiter expressions via
/// `push_term_active_delimiters`, or returns an unparse error if an ancestor
/// element lacks a complex group child.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthKind="delimited"` delimiter scoping)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape schemes and enclosing delimiters)
fn seed_measurement_active_delimiters<'a>(
    unparser: &mut UnparserEngine<'a>,
    schema: &'a SemanticSchema,
    path: &crate::types::InfosetPath,
    term: &'a SemanticTerm,
) -> DFDLResult<()> {
    let is_complex = term.complex_child_id().is_some();
    // Complex elements with fixed/pattern/prefixed bounds do not rely on outer active delimiters.
    if is_complex
        && matches!(
            term.framing.length_kind,
            LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern
        )
    {
        return Ok(());
    }
    // Non-delimited simple elements never escape against enclosing delimiters during measurement.
    if !is_complex && term.framing.length_kind != LengthKind::Delimited {
        return Ok(());
    }

    // Save the target term and namespace scope before walking ancestors.
    let orig_term_id = unparser.current_term_id;
    let orig_namespaces = unparser.current_namespaces;
    let mut ancestors: alloc::vec::Vec<(crate::types::InfosetPath, &SemanticTerm)> =
        alloc::vec::Vec::new();
    let mut cur_path = path.clone();
    let mut last_id = term.id;
    // Collect distinct ancestor element terms from immediate parent up to root.
    // Deduplicating by `last_id` handles array element paths that share a schema term.
    while let Some(parent_path) = cur_path.parent_path() {
        if let Some(anc_term) = schema.find_term_by_path(&parent_path) {
            if anc_term.id != last_id {
                last_id = anc_term.id;
                ancestors.push((parent_path.clone(), anc_term));
            }
        }
        cur_path = parent_path;
    }
    // Reverse so iteration proceeds from the outermost document root down to `term`.
    ancestors.reverse();

    // Walk each ancestor from outermost to innermost, rebuilding `active_delimiters`
    // and intermediate group separators/terminators along the path to `term`.
    for (idx, (anc_path, anc_term)) in ancestors.iter().enumerate() {
        // Identify the next element along the ancestor chain (or `term.id` at the bottom).
        let next_elem_id = ancestors
            .get(idx.saturating_add(1))
            .map(|(_, t)| t.id)
            .unwrap_or(term.id);
        // Temporarily switch `unparser` path/term/namespace context so dynamic delimiter
        // expressions on this ancestor evaluate relative to the ancestor's infoset node.
        unparser.base_path = anc_path.clone();
        unparser.current_path = anc_path.clone();
        unparser.current_term_id = Some(anc_term.id);
        // Only override namespaces when the ancestor declares non-empty scope bindings.
        let anc_ns = schema.term_namespaces(anc_term.id);
        if !anc_ns.is_empty() {
            unparser.current_namespaces = anc_ns;
        }
        // Bounded complex ancestors isolate inner delimited fields from outer delimiters.
        if matches!(
            anc_term.framing.length_kind,
            LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern
        ) {
            // Fixed-length or regex-bounded containers shield nested delimiters from outer ones.
            unparser.active_delimiters.clear();
        } else {
            // Delimited/implicit ancestor terminators stay active for inner escape schemes.
            unparser.push_term_active_delimiters(
                "terminator",
                anc_term.framing.terminator,
                anc_term,
                true,
            )?;
        }
        // Walk the ancestor's model-group chain down to `next_elem_id` to collect separators/terminators.
        if anc_term.is_element() {
            if let Some(group_id) = anc_term.complex_child_id() {
                let mut visited = alloc::vec::Vec::new();
                let mut chain = alloc::vec::Vec::new();
                if collect_enclosing_group_chain(
                    schema,
                    group_id,
                    next_elem_id,
                    &mut visited,
                    &mut chain,
                ) {
                    // Iterate outermost-to-innermost along the enclosing model-group chain.
                    for &g_id in chain.iter().rev() {
                        if let Some(g_term) = schema.semantic_term(g_id) {
                            // Explicit-length choices establish a delimiter isolation boundary.
                            if matches!(
                                &g_term.kind,
                                SemanticTermKind::Choice(ch) if ch.choice_length_kind == LengthKind::Explicit
                            ) {
                                unparser.active_delimiters.clear();
                                continue;
                            }
                            // Update term and namespace context for group-level delimiter expressions.
                            unparser.current_term_id = Some(g_id);
                            let g_ns = schema.term_namespaces(g_id);
                            if !g_ns.is_empty() {
                                unparser.current_namespaces = g_ns;
                            }
                            // Push group separator first, then group terminator, matching parser/unparser order.
                            unparser.push_term_active_delimiters(
                                "separator",
                                g_term.framing.separator,
                                g_term,
                                true,
                            )?;
                            unparser.push_term_active_delimiters(
                                "terminator",
                                g_term.framing.terminator,
                                g_term,
                                true,
                            )?;
                        }
                    }
                }
            } else {
                // An ancestor on the path must be a complex element with a model-group child.
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:hexBinary",
                ));
            }
        }
    }

    // Restore target element context and push the element's own terminator (for escaping).
    // Allow deferral only for complex elements (`allow_defer = is_complex`).
    unparser.base_path = path.clone();
    unparser.current_path = path.clone();
    unparser.current_term_id = orig_term_id;
    unparser.current_namespaces = orig_namespaces;
    unparser.push_term_active_delimiters(
        "terminator",
        term.framing.terminator,
        term,
        is_complex,
    )?;
    Ok(())
}

/// Core speculative unparser runner for `dfdl:contentLength` and `dfdl:valueLength`.
///
/// Spins up an isolated `UnparserEngine` backed by an in-memory `BitWriter`,
/// replays `newVariableInstance` scoping, active delimiters, dynamic
/// byte-order/encoding evaluation, `outputValueCalc` resolution, `MeasureStrip`
/// padding removal, and payload serialization, then computes the exact bit delta
/// from `start_bit_offset`. When `collect_bytes` is `true`, also extracts and
/// bit-shifts the serialized payload bytes back to bit offset 0 for character-unit
/// decoding in `measure_element_content_chars_ex`.
///
/// # Arguments
///
/// - `req`: Borrowed `MeasurementRequest` carrying schema, element, path, and
///   unparser state snapshots.
/// - `collect_bytes`: When `true`, flushes and realigns the serialized bits into a
///   returned byte vector; when `false`, skips byte extraction.
///
/// # Returns
///
/// Tuple `(measured_bits, bytes, eff_encoding, utf16_width)` where:
/// - `measured_bits`: Exact serialized content/value length in bits.
/// - `bytes`: Bit-realigned payload bytes (empty when `collect_bytes` is `false`
///   or `measured_bits == 0`).
/// - `eff_encoding`: Effective `EncodingKind` resolved for the measured element.
/// - `utf16_width`: Schema `Utf16Width` (`Fixed` vs. `Variable`) for UTF-16 character counting.
///
/// # Errors
///
/// Returns `DFDLError` on missing term resolution, unresolved `outputValueCalc`
/// (marked retryable for suspension), missing `nilValue` on a nil element, or
/// underlying unparser/encoding failures.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Padding, trimming, and string truncation)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparser evaluation and `outputValueCalc`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` / `dfdl:valueLength`)
fn measure_element_content_core(
    req: &MeasurementRequest<'_>,
    collect_bytes: bool,
) -> DFDLResult<(usize, alloc::vec::Vec<u8>, crate::encoding::EncodingKind, Utf16Width)> {
    let MeasurementRequest {
        schema,
        doc,
        elem,
        path,
        vmap,
        cache,
        include_element_unused,
        start_bit_offset,
        occurs_index,
        in_array_context,
        ovc_values,
        unparsed_start_bits,
        in_scope_namespaces,
        function_registry,
        layer_registry,
    } = *req;
    // Resolve semantic term by canonical path first, falling back to element local name.
    let term = schema
        .find_term_by_path(path)
        .or_else(|| {
            schema
                .find_term_by_name(&elem.name.local_name)
                .and_then(|id| schema.semantic_term(id))
        })
        .ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term not found for measurement",
            )
        })?;
    // Seed BitWriter at `start_bit_offset` so sub-byte alignments match live unparsing.
    // The sink starts empty; `BitWriter` pads only `start_bit_offset % 8` initial bits.
    let sink = VecByteSink::new();
    let mut writer = BitWriter::with_bit_offset(
        sink,
        term.framing.bit_order,
        term.framing.byte_order,
        start_bit_offset,
    );
    let mut unparser = UnparserEngine::new(schema, &mut writer);
    // Mark engine as speculative measurement so side effects (e.g., variable set) stay isolated.
    unparser.measuring_length = true;
    // Wire custom extension function and layer transform registries into the engine.
    unparser.function_registry = function_registry;
    unparser.layer_registry = layer_registry;
    // Seed 1-based array occurrence index and array-context flag for `dfdl:occursIndex()`.
    unparser.current_occurs_index = occurs_index;
    unparser.in_array_context = in_array_context;
    unparser.current_term_id = Some(term.id);
    // Prefer term-specific namespace bindings when non-empty; otherwise inherit caller scope.
    let term_ns = schema.term_namespaces(term.id);
    unparser.current_namespaces = if !term_ns.is_empty() {
        term_ns
    } else {
        in_scope_namespaces
    };
    // Clone variable map without undo log since the speculative engine is discarded after measurement.
    if let Some(vm) = vmap {
        unparser.active_variable_map = Some(vm.clone_without_undo_log());
    }
    // Seed any already-resolved `outputValueCalc` values from the caller's unparse pass.
    if let Some(ovc) = ovc_values {
        unparser.ovc_values.replace_map(ovc.clone());
    }
    // Seed previously recorded start-bit offsets so nested length queries resolve accurately.
    if let Some(usb) = unparsed_start_bits {
        unparser.unparsed_start_bits = usb.clone();
    }
    // Seed nested measurement cache so child length expressions reuse prior measurements.
    if let Some(c) = cache {
        *unparser.content_length_cache.borrow_mut() = c.borrow().clone();
    }
    unparser.doc = doc;
    unparser.base_path = path.clone();
    // Execute `dfdl:newVariableInstance` in the parent path context per DFDL §7.7.2 before entering `term`.
    // Evaluating NVI defaultValue expressions in the parent scope avoids self-reference cycles.
    let has_nvi = term.stmt_flags.has_new_variable_instances();
    if has_nvi {
        let parent_path = path
            .parent_path()
            .unwrap_or_else(crate::types::InfosetPath::root);
        unparser.base_path = parent_path.clone();
        unparser.current_path = parent_path;
        unparser.execute_new_variable_instances(term)?;
        // Restore base_path to the element itself after initializing NVI bindings.
        unparser.base_path = path.clone();
    }
    unparser.current_path = path.clone();
    // Populate active delimiters for escape-scheme escaping inside delimited elements.
    seed_measurement_active_delimiters(&mut unparser, schema, path, term)?;

    // Run body inside a closure so `pop_new_variable_instances` always runs even on error.
    let body_res: DFDLResult<crate::encoding::EncodingKind> = (|| {
        match &term.kind {
            SemanticTermKind::SimpleElement { simple_type, .. } => {
                let st = *simple_type;
                // Binary scalars other than `xs:hexBinary` and `xs:string` depend on `dfdl:byteOrder`;
                // suppressing `reads_byte_order` for opaque byte/text types avoids spurious errors if
                // `byteOrder` is unset or dynamic-unresolved on a text/hexBinary schema.
                let is_simple_non_hex = !matches!(
                    st,
                    crate::infoset::DfdlSimpleType::HexBinary
                        | crate::infoset::DfdlSimpleType::String
                );
                let reads_byte_order =
                    term.framing.representation == Representation::Binary && is_simple_non_hex;
                // Resolve dynamic `byteOrder` and `encoding` expressions before unparsing.
                unparser.evaluate_unparse_dynamic_bo_enc(term, reads_byte_order)?;
                // Snapshot the resolved effective encoding to return alongside measured bit/byte data.
                let enc = unparser.eff_encoding(term);
                // If this element uses `dfdl:outputValueCalc`, look up or evaluate its value now;
                // raise a retryable suspension if dependent elements are not yet available.
                let ovc_fallback_val = if unparser.has_ovc(term) {
                    // Build an unparser-mode `ExprContext` mirroring active namespaces, variables,
                    // array occurrence index, and recorded start-bit positions.
                    let mut meas_ctx = crate::expr::eval::context::ExprContext::new(doc, path, &[]);
                    // Provide compiled schema metadata for path resolution and type coercion.
                    meas_ctx.schema = Some(schema);
                    // Unparser-mode expressions allow forward-looking OVC dependencies and unparser functions.
                    meas_ctx.is_parsing = false;
                    // Propagate 1-based array occurrence index for `dfdl:occursIndex()`.
                    meas_ctx.occurs_index = occurs_index;
                    meas_ctx.in_array_context = in_array_context;
                    // Bind active XML namespace prefixes and unqualified path-step lookup policy.
                    meas_ctx.in_scope_namespaces = unparser.current_namespaces;
                    meas_ctx.unqualified_path_step_policy = schema.unqualified_path_step_policy();
                    meas_ctx.ovc_values = ovc_values;
                    // Prefer the engine's NVI-updated variable map when present, falling back to `vmap`.
                    meas_ctx.variable_map = unparser.active_variable_map.as_ref().or(vmap);
                    // Propagate custom function and layer registries into OVC expression evaluation.
                    meas_ctx.function_registry = function_registry;
                    meas_ctx.layer_registry = layer_registry;
                    // Expose `unparsed_start_bits` whenever either start bits or OVC values were provided.
                    meas_ctx.unparsed_start_bits = unparsed_start_bits
                        .map(|_| &unparser.unparsed_start_bits)
                        .or_else(|| ovc_values.map(|_| &unparser.unparsed_start_bits));
                    // Prefer already-resolved OVC values; otherwise evaluate the OVC expression directly.
                    if let Some(found) = ovc_values.and_then(|m| {
                        crate::expr::eval::navigation::lookup_ovc_map(m, path, &meas_ctx)
                    }) {
                        Some(found.clone())
                    } else if let Some(evaled) =
                        crate::expr::eval::navigation::eval_ovc_for_path(&meas_ctx, path)
                    {
                        Some(evaled)
                    } else {
                        // Signal a retryable suspension so the caller can re-measure after forward references resolve.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Unresolved outputValueCalc value during length measurement",
                        )
                        .into_suspension_retryable());
                    }
                } else {
                    None
                };
                // For `dfdl:valueLength` (`!include_element_unused`) on text or `xs:string` elements
                // (or `xs:hexBinary`), omit explicit padding while preserving string truncation when
                // `truncateSpecifiedLengthString` is enabled (DFDL §13.7, §18.5.3).
                // Note: `xs:string` under an inherited `Representation::Binary` still formats as text
                // and therefore enters this text-stripping branch.
                unparser.measure_strip = super::MeasureStrip::None;
                if !include_element_unused
                    && (term.framing.representation == Representation::Text
                        || st == crate::infoset::DfdlSimpleType::String)
                {
                    let mut keep_len = false;
                    // Check whether string truncation actively shortens this value to `target_len`.
                    // When truncation triggers, `MeasureStrip::Text { keep_len: true }` keeps the
                    // target length bound so `dfdl:valueLength` equals the truncated string length
                    // rather than the untrimmed input string length.
                    if st == crate::infoset::DfdlSimpleType::String
                        && term.framing.truncate_specified_length_string
                        && matches!(
                            term.framing.length_kind,
                            LengthKind::Explicit | LengthKind::Implicit
                        )
                    {
                        // Obtain the string value from OVC if computed, or directly from `elem.state`.
                        let trunc_str = match ovc_fallback_val.as_ref() {
                            Some(DfdlValue::String(s)) => Some(s),
                            _ => match elem.state {
                                ElementState::Value(DfdlValue::String(ref s)) => Some(s),
                                _ => None,
                            },
                        };
                        if let Some(s) = trunc_str {
                            // Resolve the specified length target from `dfdl:length` or `xs:maxLength` facet.
                            let target_len = if term.framing.length_kind == LengthKind::Explicit {
                                unparser.resolve_explicit_length(term)?
                            } else {
                                term.implicit_string_length()
                            };
                            if let Some(tl) = target_len {
                                // Apply escape scheme before comparing serialized length against `tl`
                                // because escape characters count toward the specified wire length.
                                let esc_s = if let Some(scheme) = term.escape_scheme(schema) {
                                    let eff_enc = unparser.eff_encoding(term);
                                    alloc::borrow::Cow::Owned(
                                        unparser.apply_escape_scheme_with_delims(
                                            s,
                                            scheme,
                                            false,
                                            Some(&eff_enc),
                                        )?,
                                    )
                                } else {
                                    alloc::borrow::Cow::Borrowed(s.as_str())
                                };
                                // Measure escaped string in the schema's `lengthUnits` (bits/bytes/chars).
                                let eff_enc_ref = unparser.eff_encoding_ref(term);
                                let cur_len = match term.framing.length_units {
                                    // For bit units, multiply fixed char bits or encode to byte length * 8.
                                    LengthUnits::Bits => {
                                        if let Some(cb) = eff_enc_ref.char_bits() {
                                            esc_s.chars().count().saturating_mul(cb)
                                        } else {
                                            crate::encoding::encode_text_string(&esc_s, eff_enc_ref)
                                                .len()
                                                .saturating_mul(8)
                                        }
                                    }
                                    // For byte units, encode using the effective character encoding.
                                    LengthUnits::Bytes => {
                                        crate::encoding::encode_text_string(&esc_s, eff_enc_ref)
                                            .len()
                                    }
                                    // For character units, count UTF-16 code units under `Fixed` or Unicode scalars otherwise.
                                    _ => {
                                        if matches!(
                                            eff_enc_ref,
                                            crate::encoding::EncodingKind::Utf16Be
                                                | crate::encoding::EncodingKind::Utf16Le
                                        ) && term.framing.utf16_width == Utf16Width::Fixed
                                        {
                                            esc_s.encode_utf16().count()
                                        } else {
                                            esc_s.chars().count()
                                        }
                                    }
                                };
                                // Keep explicit/implicit length bound only when truncation actually triggers.
                                if cur_len > tl {
                                    keep_len = true;
                                }
                            }
                        }
                    }
                    unparser.measure_strip = super::MeasureStrip::Text { keep_len };
                } else if !include_element_unused
                    && st == crate::infoset::DfdlSimpleType::HexBinary
                {
                    // Strip trailing fill bytes from `xs:hexBinary` under `dfdl:valueLength`.
                    unparser.measure_strip = super::MeasureStrip::HexBinary;
                }
                // Unwrap `RepType` codec plans so measurement uses the physical wire representation plan.
                // Logical-to-wire `dfdlx:repType` conversion produces a value already in wire form or
                // dispatches via the underlying `wire_plan`.
                let wire_codec_plan = schema.codec_plan(term.id).map(|p| match p {
                    crate::schema::semantic::PhysicalCodecPlan::RepType { wire_plan, .. } => {
                        wire_plan.as_ref()
                    }
                    other => other,
                });
                // Dispatch on element state: OVC/present value, Nil, Empty, or NoValue.
                if let Some(val_ref) = ovc_fallback_val.as_ref().or(match &elem.state {
                    ElementState::Value(v) => Some(v),
                    _ => None,
                }) {
                    // Coerce the scalar into the schema's simple type before invoking the codec plan.
                    let coerced = st.coerce_value(val_ref).unwrap_or_else(|| val_ref.clone());
                    unparser.unparse_simple_payload_with_plan(
                        wire_codec_plan,
                        &coerced,
                        term,
                        Some(st),
                        true,
                    )?;
                } else if matches!(elem.state, ElementState::Nil) {
                    // Serialize the configured `nilValue` indicator when the element is nilled.
                    if let Some(nil_val) = term.nil_plan(schema).and_then(|n| n.nil_value.as_deref()) {
                        let is_lit_char = term
                            .nil_plan(schema)
                            .is_some_and(|n| n.nil_kind == NilKind::LiteralCharacter);
                        // Preserve `LiteralCharacter` nil fill width even during `dfdl:valueLength`.
                        let prev_strip = unparser.measure_strip;
                        if is_lit_char {
                            unparser.measure_strip = super::MeasureStrip::None;
                        }
                        let nil_res = unparser.unparse_nil_payload_for_term(term, nil_val);
                        unparser.measure_strip = prev_strip;
                        nil_res?;
                    } else {
                        // A nilled element without a compiled `nilValue` violates schema definitions.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Element in Nil state but nilValue property is not defined in schema",
                        ));
                    }
                } else if matches!(elem.state, ElementState::Empty | ElementState::NoValue) {
                    // For `NoValue`, prefer default value before falling back to empty string/hexBinary;
                    // for `Empty`, unparse empty string/hexBinary directly (or default for other simple types).
                    if matches!(elem.state, ElementState::NoValue) {
                        // Missing value with schema default serializes the coerced default value.
                        if let Some(def_val) = term.effective_default_value() {
                            let coerced =
                                st.coerce_value(def_val).unwrap_or_else(|| def_val.clone());
                            unparser.unparse_simple_payload_with_plan(
                                wire_codec_plan,
                                &coerced,
                                term,
                                Some(st),
                                true,
                            )?;
                        } else if st == crate::infoset::DfdlSimpleType::String {
                            // String with no default unparses as empty string (still subject to explicit padding).
                            unparser.unparse_simple_payload_with_plan(
                                wire_codec_plan,
                                &DfdlValue::String(alloc::string::String::new()),
                                term,
                                Some(st),
                                true,
                            )?;
                        } else if st == crate::infoset::DfdlSimpleType::HexBinary {
                            // HexBinary with no default unparses as zero bytes (still subject to fill padding).
                            unparser.unparse_simple_payload_with_plan(
                                wire_codec_plan,
                                &DfdlValue::HexBinary(alloc::vec::Vec::new()),
                                term,
                                Some(st),
                                true,
                            )?;
                        }
                    } else if st == crate::infoset::DfdlSimpleType::String {
                        // Empty `xs:string` element serializes `""` plus any active framing padding.
                        unparser.unparse_simple_payload_with_plan(
                            wire_codec_plan,
                            &DfdlValue::String(alloc::string::String::new()),
                            term,
                            Some(st),
                            true,
                        )?;
                    } else if st == crate::infoset::DfdlSimpleType::HexBinary {
                        // Empty `xs:hexBinary` element serializes `[]` plus any active fill bytes.
                        unparser.unparse_simple_payload_with_plan(
                            wire_codec_plan,
                            &DfdlValue::HexBinary(alloc::vec::Vec::new()),
                            term,
                            Some(st),
                            true,
                        )?;
                    } else if let Some(def_val) = term.effective_default_value() {
                        // Non-string/non-hex empty simple elements fall back to effective default if defined.
                        let coerced = st.coerce_value(def_val).unwrap_or_else(|| def_val.clone());
                        unparser.unparse_simple_payload_with_plan(
                            wire_codec_plan,
                            &coerced,
                            term,
                            Some(st),
                            true,
                        )?;
                    }
                }
                // Reset `measure_strip` before returning so state never leaks across calls.
                unparser.measure_strip = super::MeasureStrip::None;
                Ok(enc)
            }
            SemanticTermKind::ComplexElement { child_id, .. } => {
                // Evaluate dynamic encoding on the complex container without requiring binary byte order.
                unparser.evaluate_unparse_dynamic_bo_enc(term, false)?;
                let enc = unparser.eff_encoding(term);
                if matches!(elem.state, ElementState::Nil) {
                    // Complex nilled element writes its nil indicator instead of descending into children.
                    if let Some(nil_val) = term.nil_plan(schema).and_then(|n| n.nil_value.as_deref()) {
                        let prev_strip = unparser.measure_strip;
                        // Strip padding around `LiteralValue` nil indicators for `dfdl:valueLength`.
                        if !include_element_unused
                            && term
                                .nil_plan(schema)
                                .is_some_and(|n| n.nil_kind == NilKind::LiteralValue)
                        {
                            unparser.measure_strip = super::MeasureStrip::Text { keep_len: false };
                        }
                        let nil_res = unparser.unparse_nil_payload_for_term(term, nil_val);
                        // Restore prior `measure_strip` regardless of nil serialization outcome.
                        unparser.measure_strip = prev_strip;
                        nil_res?;
                    } else {
                        // Missing `nilValue` on a nilled complex element is an unparse error.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Element in Nil state but nilValue property is not defined in schema",
                        ));
                    }
                } else {
                    // Unparse complex element's model group (children, separators, alignments).
                    unparser.unparse_term(*child_id, elem)?;
                    // Under `dfdl:contentLength`, pad explicit-length complex elements up to `explicit_bits`
                    // with `fillByte`; `dfdl:valueLength` omits this trailing unused region (§18.5.3).
                    if include_element_unused && term.framing.length_kind == LengthKind::Explicit {
                        if let Some(l) = unparser.resolve_explicit_length(term)? {
                            // Convert `dfdl:length` into bits according to the element's `lengthUnits`.
                            let explicit_bits = match term.framing.length_units {
                                // Bits require no unit scaling.
                                LengthUnits::Bits => l,
                                // Bytes scale by 8 bits per byte using saturating arithmetic.
                                LengthUnits::Bytes => l.saturating_mul(8),
                                // Characters scale by the fixed character width of the effective encoding.
                                LengthUnits::Characters => {
                                    let eff_enc_ref = unparser.eff_encoding_ref(term);
                                    l.saturating_mul(crate::encoding::encoding_char_width_bits(
                                        eff_enc_ref,
                                    ))
                                }
                            };
                            // Compute total child bits written so far and fill any remaining unused tail.
                            let written =
                                unparser.writer.position().0.saturating_sub(start_bit_offset);
                            // Only emit fill bytes if children wrote fewer bits than `explicit_bits`;
                            // overlong content is left unpadded so downstream length checks catch it.
                            if written < explicit_bits {
                                let pad_bits = explicit_bits.saturating_sub(written);
                                let fill = unparser.eff_fill_byte_value(term)?;
                                super::framing::write_fill_padding(
                                    unparser.writer,
                                    fill,
                                    pad_bits,
                                )?;
                            }
                        }
                    }
                }
                Ok(enc)
            }
            // Non-element terms fall back to their static compiled encoding without emitting bits.
            _ => Ok(*schema.encoding(term.framing.encoding_id)),
        }
    })();
    // Always pop `newVariableInstance` frames before propagating any error from `body_res`.
    if has_nvi {
        unparser.pop_new_variable_instances(term);
    }
    // Propagate errors before touching the shared cache so failed/suspended runs never poison it.
    let eff_enc = body_res?;
    // Merge any nested measurements discovered during child unparsing back into caller's cache.
    if let Some(c) = cache {
        let mut guard = c.borrow_mut();
        for (k, &v) in unparser.content_length_cache.borrow().iter() {
            guard.insert(k.clone(), v);
        }
    }
    // Drop `unparser` to release its mutable borrow on `writer`, then read delta bit position.
    drop(unparser);
    // Compute exact serialized bit count relative to the seeded `start_bit_offset`.
    let measured = writer.position().0.saturating_sub(start_bit_offset);
    let bytes = if collect_bytes {
        // Flush any partial trailing byte buffered in `BitWriter` into the sink.
        writer.flush()?;
        let all_bytes = writer.into_sink().into_vec();
        // `BitWriter::with_bit_offset` seeds only `start_bit_offset % 8` pad bits into
        // an empty sink, so never skip `start_bit_offset / 8` payload bytes.
        let pad = start_bit_offset % 8;
        // Round bit count up to whole bytes so partial final bytes are included for decoding.
        let out_byte_len = measured.div_ceil(8);
        if pad == 0 {
            // Byte-aligned start: slice directly to `out_byte_len` without bit shifting.
            all_bytes.get(..out_byte_len).unwrap_or(&all_bytes).to_vec()
        } else if measured == 0 {
            // Zero-length output needs no shifting or byte allocation.
            alloc::vec::Vec::new()
        } else {
            // Realign bit-shifted output back to bit offset 0 according to `bitOrder`:
            // - LSBF fills low-to-high bits, so payload starts at bit `pad` and shifts right by `pad`.
            // - MSBF fills high-to-low bits, so payload starts at bit `pad` from MSB and shifts left by `pad`.
            let mut out = alloc::vec::Vec::with_capacity(out_byte_len);
            let is_lsbf =
                term.framing.bit_order == crate::io::traits::BitOrder::LeastSignificantBitFirst;
            // Number of payload bits contributed by the next sink byte `b1` into byte `i`.
            let shift_rest = 8usize.saturating_sub(pad);
            for i in 0..out_byte_len {
                // Fetch current byte and next byte (0-padded past sink end for final partial byte).
                let b0 = all_bytes.get(i).copied().unwrap_or(0);
                let b1 = all_bytes.get(i.saturating_add(1)).copied().unwrap_or(0);
                // Reassemble aligned byte `i` from low/high halves of `b0` and `b1`.
                let shifted = if is_lsbf {
                    (b0 >> pad) | (b1 << shift_rest)
                } else {
                    (b0 << pad) | (b1 >> shift_rest)
                };
                out.push(shifted);
            }
            // Clear any trailing unused bits in the final byte when `measured` is not byte-aligned.
            let rem = measured % 8;
            if rem != 0 {
                if let Some(last) = out.last_mut() {
                    // Keep only the valid `rem` bits (low `rem` bits for LSBF; high `rem` bits for MSBF).
                    let mask = if is_lsbf {
                        (1u8 << rem).wrapping_sub(1)
                    } else {
                        !((1u8 << 8usize.saturating_sub(rem)).wrapping_sub(1))
                    };
                    *last &= mask;
                }
            }
            out
        }
    } else {
        // Skip sink flushing and vector copying when callers only need the bit count.
        alloc::vec::Vec::new()
    };
    Ok((measured, bytes, eff_enc, term.framing.utf16_width))
}

/// Measures the exact content or value length in bits of `req.elem` using full context.
///
/// Checks an `O(1)` static-bit fast path first when `elem` holds a concrete scalar
/// value whose compiled `TermAnalysis::constant_content_and_value_bits` is known
/// and whose range is verified by `binary_value_fits_exact_bits`. Otherwise, probes
/// `req.cache` using `ContentLengthCacheKey` (combining pointer, term ID, offsets,
/// array context, subtree state hash, and environment hash) and falls back to
/// `measure_element_content_core(req, false)` on a miss, storing the result in
/// `req.cache`. Leading `prefixLength` framing is always excluded.
///
/// # Arguments
///
/// - `req`: Full `MeasurementRequest` describing the element, path, and environment.
///
/// # Returns
///
/// Exact measured length in bits (`usize`).
///
/// # Errors
///
/// Returns `DFDLError` if term lookup fails, value range checking fails during
/// core unparsing, or an unresolved `outputValueCalc` dependency triggers a suspension.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparser length resolution)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` and `dfdl:valueLength`)
pub(crate) fn measure_element_content_bits_ex(req: &MeasurementRequest<'_>) -> DFDLResult<usize> {
    let MeasurementRequest {
        schema,
        elem,
        path,
        vmap,
        cache,
        include_element_unused,
        start_bit_offset,
        occurs_index,
        in_array_context,
        ovc_values,
        unparsed_start_bits,
        ..
    } = *req;
    // Resolve semantic term so we can inspect static bit-width analysis and cache by term ID.
    let term = schema
        .find_term_by_path(path)
        .or_else(|| {
            schema
                .find_term_by_name(&elem.name.local_name)
                .and_then(|id| schema.semantic_term(id))
        })
        .ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term not found for measurement",
            )
        })?;

    // Fast path: return static bit width in O(1) only if value range checking succeeds.
    // Complex, nil, empty, dynamic-length, padded, or delimited elements yield `None` from
    // `constant_content_and_value_bits()` and proceed to memoized speculative unparsing.
    if let ElementState::Value(ref val) = elem.state {
        if let Some(st) = term.simple_type() {
            if let Some(exact_bits) = schema
                .term_analysis(term.id)
                .and_then(crate::schema::semantic::TermAnalysis::constant_content_and_value_bits)
            {
                // Coerce runtime value (e.g., Decimal/String/Int) before range-checking bit width.
                let coerced = st.coerce_value(val).unwrap_or_else(|| val.clone());
                // OVC-backed bit-fields permit unsigned bit-pattern upper bounds during unparsing.
                let is_ovc = term
                    .analysis
                    .local_effects
                    .contains(crate::schema::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC);
                // Out-of-range scalars fall through to full unparse measurement so validation errors fire.
                if crate::kernel::unparser::element::binary_value_fits_exact_bits(
                    &coerced,
                    st,
                    exact_bits,
                    is_ovc,
                    schema.disallow_signed_integer_length_1bit(),
                ) {
                    return Ok(exact_bits);
                }
            }
        }
    }

    // Build cache key combining identity, framing mode, alignment offset, and state/env digests.
    // `elem_ptr` disambiguates distinct element instances with identical subtree contents.
    let cache_key = crate::expr::eval::context::ContentLengthCacheKey {
        elem_ptr: elem as *const InfosetElement as usize,
        term_id: term.id.0,
        include_element_unused,
        start_bit_offset,
        occurs_index,
        in_array_context,
        state_hash: hash_element_state(path, elem),
        env_hash: hash_env_state(vmap, ovc_values, unparsed_start_bits),
    };
    // Return memoized bit length immediately on cache hit.
    if let Some(c) = cache {
        if let Some(&bits) = c.borrow().get(&cache_key) {
            return Ok(bits);
        }
    }

    // Cache miss: run core measurement without byte collection and record the result.
    let (measured, _, _, _) = measure_element_content_core(req, false)?;
    if let Some(c) = cache {
        c.borrow_mut().insert(cache_key, measured);
    }
    Ok(measured)
}

/// Measures character count of `req.elem` during unparse in its effective encoding.
///
/// Runs `measure_element_content_core(req, true)` to obtain both the exact bit
/// width and the realigned payload byte sequence, then converts to characters:
/// - Fixed bit-width encodings (`eff_enc.char_bits() == Some(cb)`): divides `bits`
///   by `cb` cleanly in `O(1)`.
/// - Fixed-width UTF-16 (`Utf16Width::Fixed`): counts 2-byte UTF-16 code units
///   (`bytes.len() / 2`), treating surrogate pairs as 2 characters per DFDL §11.2.
/// - Variable-width encodings (e.g., UTF-8 or variable UTF-16): decodes `bytes`
///   with `eff_enc.decode_text_bytes` and counts Unicode scalar values.
///
/// # Arguments
///
/// - `req`: Full `MeasurementRequest` describing the element, path, and environment.
///
/// # Returns
///
/// Measured length in characters (`usize`) under the element's effective encoding.
///
/// # Errors
///
/// Propagates measurement errors from `measure_element_content_core` or character
/// decoding errors from `EncodingKind::decode_text_bytes`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Character encoding and UTF-16 code-unit width)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` and `dfdl:valueLength` in `'characters'`)
pub(crate) fn measure_element_content_chars_ex(req: &MeasurementRequest<'_>) -> DFDLResult<usize> {
    // Collect both bit width and bit-realigned bytes for multi-byte character counting.
    let (bits, bytes, eff_enc, utf16_width) = measure_element_content_core(req, true)?;
    // Fixed bits-per-character encodings compute character count directly from measured bits;
    // `.max(1)` guards against division by zero on pathological encoding metadata.
    if let Some(cb) = eff_enc.char_bits() {
        return Ok(bits.checked_div(cb.max(1)).unwrap_or(0));
    }
    // Fixed UTF-16 counts 16-bit code units rather than Unicode scalar values (DFDL §11.2).
    if matches!(
        eff_enc,
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
    ) && utf16_width == crate::schema::types::Utf16Width::Fixed
    {
        return Ok(bytes.len() / 2);
    }
    // Variable-width encodings (UTF-8, variable UTF-16) decode bytes to count characters.
    Ok(eff_enc.decode_text_bytes(&bytes)?.chars().count())
}

/// Unit tests verifying cache hash collision resistance and constant-bit fast-path soundness.
///
/// Covers:
/// - Variant tag isolation, IEEE-754 signed zero bit distinction, and byte sensitivity
///   in `fnv_mix_dfdl_value`.
/// - Agreement between `measure_element_content_bits_ex`'s O(1) constant-bit fast path
///   and full `measure_element_content_core` execution, including non-zero `start_bit_offset`
///   and rejection of out-of-range scalar values.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{fnv_mix_dfdl_value, FNV_OFFSET};
    use crate::infoset::value::DfdlValue;

    /// Computes the 64-bit FNV-1a hash of a single `DfdlValue` seeded from `FNV_OFFSET`.
    ///
    /// # Arguments
    ///
    /// - `v`: Borrowed `DfdlValue` to hash.
    ///
    /// # Returns
    ///
    /// 64-bit FNV-1a digest.
    fn hash_val(v: &DfdlValue) -> u64 {
        let mut h = FNV_OFFSET;
        fnv_mix_dfdl_value(&mut h, v);
        h
    }

    /// Verifies that `fnv_mix_dfdl_value` distinguishes variant types, signed zero bits,
    /// booleans, and raw byte payloads while remaining deterministic for equal values.
    #[test]
    fn fnv_value_hash_distinguishes_variants_and_values() {
        // Distinct numeric widths (`xs:int` vs. `xs:long`) with the same value must not collide.
        assert_ne!(hash_val(&DfdlValue::Int(5)), hash_val(&DfdlValue::Long(5)));
        // `xs:string` vs. `xs:decimal` with identical lexical text `"5"` must use distinct tags.
        assert_ne!(
            hash_val(&DfdlValue::String(alloc::string::String::from("5"))),
            hash_val(&DfdlValue::Decimal(alloc::string::String::from("5")))
        );
        // IEEE-754 +0.0 and -0.0 have distinct bit patterns (`0x0000_0000` vs. `0x8000_0000`).
        assert_ne!(
            hash_val(&DfdlValue::Float(0.0)),
            hash_val(&DfdlValue::Float(-0.0))
        );
        // Boolean true vs. false must produce distinct hashes.
        assert_ne!(
            hash_val(&DfdlValue::Boolean(true)),
            hash_val(&DfdlValue::Boolean(false))
        );
        // Identical values must hash deterministically across independent invocations.
        assert_eq!(hash_val(&DfdlValue::Long(42)), hash_val(&DfdlValue::Long(42)));
        // Single-byte difference in `xs:hexBinary` must alter the digest.
        assert_ne!(
            hash_val(&DfdlValue::HexBinary(alloc::vec![0xAA])),
            hash_val(&DfdlValue::HexBinary(alloc::vec![0xAB]))
        );
    }

    /// Verifies that the O(1) constant-bit fast path in `measure_element_content_bits_ex`
    /// agrees with `measure_element_content_core` at non-byte-aligned bit offsets and
    /// does not bypass range validation for out-of-range scalar values.
    #[test]
    fn test_measure_constant_binary_fast_path_soundness() {
        use super::{measure_element_content_bits_ex, measure_element_content_core, MeasurementRequest};
        use crate::infoset::{DfdlSimpleType, ElementState, InfosetDocument, InfosetElement};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            AlignmentKind, AlignmentUnits, CompiledElement, CompiledType, LengthKind, LengthUnits,
            Representation, ResolvedProperties, TermKind,
        };
        use crate::types::{InfosetPath, QName};

        // Arrange: build a minimal schema with a 4-bit unsigned binary integer element.
        // Bit-level alignment (1 bit) ensures `constant_content_and_value_bits` stays `Some(4)`
        // even when `start_bit_offset` is unaligned.
        let mut sb = SchemaBuilder::new();
        // Configure explicit 4-bit binary representation with 1-bit alignment.
        let bin_int_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(4),
            length_units: LengthUnits::Bits,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        // Register root element `/nibble` of type `xs:unsignedInt`.
        let int4 = sb
            .add_term_with_props(
                QName::local("nibble"),
                TermKind::Element(CompiledElement {
                    name: QName::local("nibble"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_int_props,
            )
            .unwrap();
        sb.set_root(int4);
        let schema = sb.build_semantic().unwrap();
        // Confirm static analysis recognizes the element as constant 4 bits.
        assert_eq!(
            schema
                .term_analysis(int4)
                .and_then(crate::schema::semantic::TermAnalysis::constant_content_and_value_bits),
            Some(4)
        );

        // Parse canonical infoset path `/nibble` matching the root element.
        let path = InfosetPath::parse("/nibble");

        // Act & Assert (in-range): value 9 fits in 4 unsigned bits (`0..=15`) and matches full
        // core measurement even when starting at sub-byte bit offset 3.
        let elem_ok = InfosetElement::simple(QName::local("nibble"), ElementState::Value(DfdlValue::UnsignedInt(9)));
        let doc_ok = InfosetDocument::with_root(elem_ok.clone());
        let req_ok = MeasurementRequest {
            schema: &schema,
            doc: Some(&doc_ok),
            elem: &elem_ok,
            path: &path,
            vmap: None,
            cache: None,
            include_element_unused: true,
            start_bit_offset: 3,
            occurs_index: 1,
            in_array_context: false,
            ovc_values: None,
            unparsed_start_bits: None,
            in_scope_namespaces: &[],
            function_registry: None,
            layer_registry: None,
        };
        // Fast path and full speculative unparse must both yield exactly 4 bits.
        assert_eq!(measure_element_content_bits_ex(&req_ok).unwrap(), 4);
        assert_eq!(measure_element_content_core(&req_ok, false).unwrap().0, 4);

        // Act & Assert (out-of-range): value 99 exceeds 4 bits (`max = 15`), so fast path must fall
        // through to core unparsing and return a range-check error instead of silently returning 4.
        let elem_oob =
            InfosetElement::simple(QName::local("nibble"), ElementState::Value(DfdlValue::UnsignedInt(99)));
        let doc_oob = InfosetDocument::with_root(elem_oob.clone());
        let req_oob = MeasurementRequest {
            doc: Some(&doc_oob),
            elem: &elem_oob,
            ..req_ok
        };
        // Assert error return on out-of-range integer value.
        assert!(measure_element_content_bits_ex(&req_oob).is_err());
    }
}
