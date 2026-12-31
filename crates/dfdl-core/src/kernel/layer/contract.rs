//! Pure `#![no_std]` DFDL layer extension SPI trait and hook context types.

extern crate alloc;
use alloc::vec::Vec;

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

