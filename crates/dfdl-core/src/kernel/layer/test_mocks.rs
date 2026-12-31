//! Mock layer implementations used for unit testing the DFDL layer SPI.
//!
//! # Architecture Role
//!
//! Compiled only under `#[cfg(test)]` as `crate::kernel::layer::test_mocks` and registered
//! into the global test `LayerRegistry` by `build_test_layers` / `init_test_layers`.
//! These mocks allow `dfdl-core` kernel tests to exercise `dfdlx:layer` dispatch,
//! variable-map interactions, error propagation, bit-limit framing, and sub-reader
//! transformation without depending on the external `dfdl-layers` crate.
//!
//! # Key Invariants
//!
//! - Every mock is a stateless zero-sized unit struct, automatically `Send + Sync`.
//! - Stubs for standard layers (`checkDigit`, `IPv4Checksum`, `gzip`, `base64_mime`)
//!   intentionally omit full algorithmic payloads (checksums, compression, Base64 codecs)
//!   and instead validate registration, minimum byte lengths, or pass-through behavior.
//! - Variable lookups read unqualified names from `LayerParseContext::variable_map` or
//!   `LayerUnparseContext::variable_map`, falling back to spec-inspired defaults when unset.
//! - All bit-offset calculations (`bit_limit`, `post_skip_bits`) convert byte counts to
//!   bits via `saturating_mul(8)` to prevent overflow on 0-based byte slices.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing Errors and Runtime Schema Definition Errors)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (DFDL Variables)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Sequence Groups and Layer Framing)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer Extension SPI)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (Test Data Markup Language Layer Fixtures)

use super::*;
use crate::error::{DFDLError, DFDLResult};
use crate::infoset::value::DfdlValue;
use alloc::vec::Vec;

/// Mock implementation of the Daffodil `twoByteSwap` layer for unit tests.
///
/// Simulates 16-bit word byte-swapping (`[b0, b1]` <-> `[b1, b0]`) and enforces an
/// optional even-byte-length invariant controlled by the `requireLengthInWholeWords`
/// DFDL variable.
///
/// # Behavior Summary
///
/// - **Parse**: validates even length when `requireLengthInWholeWords == "yes"` and
///   returns `LayerParseInput::InPlace` with unbounded limits.
/// - **Unparse**: validates even length under the same condition, then swaps each
///   adjacent 2-byte pair in `buffer` in place.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct MockTwoByteSwap;

impl Layer for MockTwoByteSwap {
    /// Returns the canonical layer name `"twoByteSwap"`.
    fn name(&self) -> &'static str {
        "twoByteSwap"
    }

    /// Validates whole-word length constraints before in-place parsing of the layer body.
    ///
    /// # Arguments
    ///
    /// - `raw_bytes`: 0-indexed slice of raw input bytes available at the layer start.
    /// - `ctx`: Mutable parse context providing `variable_map` lookup for
    ///   `requireLengthInWholeWords`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(LayerParseInput::InPlace { bit_limit: None, post_skip_bits: None })`
    /// when length validation passes or `requireLengthInWholeWords` is not `"yes"`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` with `DFDLErrorCode::TwoByteSwapOddLength` if
    /// `requireLengthInWholeWords` equals `"yes"` and `raw_bytes.len()` is odd.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Read the optional string variable controlling strict 16-bit word alignment.
        let req = ctx
            .variable_map
            .get_variable("requireLengthInWholeWords")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.as_str()),
                _ => None,
            });
        // Reject odd-length byte slices when whole-word framing is explicitly required.
        if req == Some("yes") && !raw_bytes.len().is_multiple_of(2) {
            return Err(DFDLError::parse(
                crate::ParseKind::LayerError,
                "Data length is not a multiple of 2 for twoByteSwap layer",
            )
            .with_code(crate::error::DFDLErrorCode::TwoByteSwapOddLength));
        }
        // Proceed with an unbounded in-place reader; no byte-swap transformation is applied here.
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Swaps adjacent pairs of bytes in `buffer` in place during unparsing.
    ///
    /// # Arguments
    ///
    /// - `buffer`: Unparsed layer byte buffer (in bytes) mutated in place.
    /// - `ctx`: Mutable unparse context providing `variable_map` lookup for
    ///   `requireLengthInWholeWords`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` after swapping all full 2-byte chunks (`buffer.as_chunks_mut::<2>()`).
    /// Any trailing single byte is left untouched when `requireLengthInWholeWords` is not `"yes"`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` with `DFDLErrorCode::TwoByteSwapOddLength` if
    /// `requireLengthInWholeWords` equals `"yes"` and `buffer.len()` is odd.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Read the optional string variable controlling strict 16-bit word alignment.
        let req = ctx
            .variable_map
            .get_variable("requireLengthInWholeWords")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.as_str()),
                _ => None,
            });
        // Reject odd-length unparsed buffers when whole-word framing is required.
        if req == Some("yes") && !buffer.len().is_multiple_of(2) {
            return Err(DFDLError::unparse(
                crate::UnparseKind::LayerError,
                "Data length is not a multiple of 2 for twoByteSwap layer",
            )
            .with_code(crate::error::DFDLErrorCode::TwoByteSwapOddLength));
        }
        // Swap each complete 2-byte word; trailing remainder byte (if any) stays unmodified.
        let (chunks, _) = buffer.as_chunks_mut::<2>();
        for chunk in chunks {
            chunk.swap(0, 1);
        }
        Ok(())
    }
}

/// Mock of Daffodil's Simple Test Layer `stlBombOutLayer` for testing error paths and
/// variable mutation across layer boundaries.
///
/// Controlled via DFDL variables in `ctx.variable_map`:
/// - `bombWhere`: `"read"` triggers an error in `parse_wrap`; `"write"` triggers an error
///   in `unparse_transform`.
/// - `bombHow`: `"RSDE"` (case-insensitive) raises `DFDLErrorKind::SchemaDefinition`;
///   any other value (default `"PE"`) raises `DFDLErrorKind::Parse` or `DFDLErrorKind::Unparse`.
/// - `stringVar` / `stringVarIn`: when present during `parse_wrap` and no error is triggered,
///   its value is duplicated (`"<s> <s>"`) and written back to `{urn:STL}stringVar`.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing vs Runtime Schema Definition Errors)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub struct MockBombOutLayer;

impl Layer for MockBombOutLayer {
    /// Returns the canonical layer name `"stlBombOutLayer"`.
    fn name(&self) -> &'static str {
        "stlBombOutLayer"
    }

    /// Simulates a parse-time layer failure or variable transformation based on STL variables.
    ///
    /// # Arguments
    ///
    /// - `_raw`: Raw input bytes (unused by this control-flow mock).
    /// - `ctx`: Mutable parse context whose `variable_map` supplies `bombWhere`, `bombHow`,
    ///   and optional `stringVar` / `stringVarIn`, and receives updated `{urn:STL}stringVar`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(LayerParseInput::InPlace { bit_limit: None, post_skip_bits: None })`
    /// when `bombWhere` is not `"read"`.
    ///
    /// # Errors
    ///
    /// When `bombWhere == "read"`, returns `DFDLErrorKind::SchemaDefinition` if `bombHow`
    /// matches `"RSDE"` (ASCII case-insensitive), or `DFDLErrorKind::Parse` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn parse_wrap(
        &self,
        _raw: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Inspect the target failure phase (`"read"` vs `"write"`).
        let bw = ctx
            .variable_map
            .get_variable("bombWhere")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            });
        // Determine error severity: `"RSDE"` for Runtime Schema Definition Error, default `"PE"` for Processing Error.
        let bh = ctx
            .variable_map
            .get_variable("bombHow")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| alloc::string::String::from("PE"));
        // Trigger the requested parse-phase failure when `bombWhere` targets `"read"`.
        if let Some(ref w) = bw {
            if w == "read" {
                if bh.eq_ignore_ascii_case("RSDE") {
                    return Err(DFDLError::sde(
                        crate::SdeKind::RuntimeSde,
                        &alloc::format!("Runtime Schema Definition Error: Bombed out at {}", w),
                    ));
                } else {
                    return Err(DFDLError::parse(
                        crate::ParseKind::InputSourceError,
                        &alloc::format!("Parse Error: Bombed out at {}", w),
                    ));
                }
            }
        }
        // Exercise layer output-variable propagation by doubling `stringVar` (or `stringVarIn`).
        if let Some(DfdlValue::String(s)) = ctx
            .variable_map
            .get_variable("stringVar")
            .or_else(|| ctx.variable_map.get_variable("stringVarIn"))
        {
            let doubled = alloc::format!("{} {}", s, s);
            // Best-effort variable update in `urn:STL`; errors are ignored if `stringVar` is undeclared.
            let _ = ctx.variable_map.set_variable_validated(
                &crate::types::QName::with_namespace("urn:STL", "stringVar", None),
                DfdlValue::String(doubled),
                true,
            );
        }
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Simulates an unparse-time layer failure when `bombWhere == "write"`.
    ///
    /// # Arguments
    ///
    /// - `_buf`: Unparsed byte buffer (unmodified).
    /// - `ctx`: Mutable unparse context whose `variable_map` supplies `bombWhere` and `bombHow`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when `bombWhere` is unset or does not equal `"write"`.
    ///
    /// # Errors
    ///
    /// When `bombWhere == "write"`, returns `DFDLErrorKind::SchemaDefinition` if `bombHow`
    /// matches `"RSDE"` (ASCII case-insensitive), or `DFDLErrorKind::Unparse` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn unparse_transform(
        &self,
        _buf: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Inspect the target failure phase (`"read"` vs `"write"`).
        let bw = ctx
            .variable_map
            .get_variable("bombWhere")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            });
        // Determine error severity: `"RSDE"` for Runtime Schema Definition Error, default `"PE"` for Processing Error.
        let bh = ctx
            .variable_map
            .get_variable("bombHow")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| alloc::string::String::from("PE"));
        // Trigger the requested unparse-phase failure when `bombWhere` targets `"write"`.
        if let Some(ref w) = bw {
            if w == "write" {
                if bh.eq_ignore_ascii_case("RSDE") {
                    return Err(DFDLError::sde(
                        crate::SdeKind::RuntimeSde,
                        &alloc::format!("Runtime Schema Definition Error: Bombed out at {}", w),
                    ));
                } else {
                    return Err(DFDLError::unparse(
                        crate::UnparseKind::General,
                        &alloc::format!("Unparse Error: Bombed out at {}", w),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Mock of Daffodil's minimal passing Simple Test Layer `stlOk1`.
///
/// Acts as a pure no-op pass-through layer: `parse_wrap` uses the default `Layer`
/// trait implementation (unbounded `LayerParseInput::InPlace`) and `unparse_transform`
/// leaves the buffer untouched. Used to verify basic layer resolution and lifecycle hooks.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub struct MockStlOk1;

impl Layer for MockStlOk1 {
    /// Returns the canonical layer name `"stlOk1"`.
    fn name(&self) -> &'static str {
        "stlOk1"
    }

    /// Pass-through unparse hook that preserves `_buf` unmodified and always succeeds.
    ///
    /// # Arguments
    ///
    /// - `_buf`: Unparsed byte buffer (unused).
    /// - `_ctx`: Unparse context (unused).
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`.
    fn unparse_transform(
        &self,
        _buf: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Mock implementation of the Daffodil `boundaryMark` layer for delimiter-framed layers.
///
/// Reads the `boundaryMark` string variable from `variable_map` to bound an inner
/// sequence during parsing (defaulting to `"//"`) and appends a trailing boundary mark
/// during unparsing (defaulting to `b"##"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct MockBoundaryMarkLayer;

impl Layer for MockBoundaryMarkLayer {
    /// Returns the canonical layer name `"boundaryMark"`.
    fn name(&self) -> &'static str {
        "boundaryMark"
    }

    /// Scans `raw` for the configured `boundaryMark` byte sequence and constrains the
    /// inner sequence to stop immediately before it.
    ///
    /// # Arguments
    ///
    /// - `raw`: 0-indexed raw byte slice starting at the layer body.
    /// - `ctx`: Mutable parse context providing `variable_map` lookup for `boundaryMark`.
    ///
    /// # Returns
    ///
    /// - When `boundaryMark` is found at 0-based byte offset `pos`, returns
    ///   `LayerParseInput::InPlace` with `bit_limit = Some(pos * 8)` (in bits) and
    ///   `post_skip_bits = Some(mark_bytes.len() * 8)` (in bits) so the parser consumes
    ///   the delimiter after the inner sequence finishes.
    /// - When `boundaryMark` is absent, returns `LayerParseInput::InPlace` with `None`
    ///   limits so parsing proceeds without a layer-imposed cap.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn parse_wrap(
        &self,
        raw: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Resolve the boundary mark string from variables, defaulting to `"//"` for test fixtures.
        let boundary_mark = ctx
            .variable_map
            .get_variable("boundaryMark")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| alloc::string::String::from("//"));
        let mark_bytes = boundary_mark.as_bytes();
        // Search for the first matching byte window and convert byte offsets/lengths to bit units.
        if let Some(pos) = raw.windows(mark_bytes.len()).position(|w| w == mark_bytes) {
            return Ok(LayerParseInput::InPlace {
                bit_limit: Some(pos.saturating_mul(8)),
                post_skip_bits: Some(mark_bytes.len().saturating_mul(8)),
            });
        }
        // No boundary mark found in `raw`; leave bit_limit and post_skip_bits unset.
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Appends the `boundaryMark` bytes to the end of `buf` during unparsing.
    ///
    /// # Arguments
    ///
    /// - `buf`: Unparsed sequence output buffer (in bytes) to which the delimiter is appended.
    /// - `ctx`: Mutable unparse context providing `variable_map` lookup for `boundaryMark`.
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`; defaults the appended marker to `b"##"` when `boundaryMark`
    /// is unset or not a string.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn unparse_transform(
        &self,
        buf: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Resolve the boundary mark bytes from `variable_map`, falling back to `b"##"`.
        let mark = ctx
            .variable_map
            .get_variable("boundaryMark")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.as_bytes().to_vec()),
                _ => None,
            })
            .unwrap_or_else(|| alloc::vec![b'#', b'#']);
        buf.extend_from_slice(&mark);
        Ok(())
    }
}

/// Mock stub for a DFDL `checkDigit` verification layer.
///
/// Enforces a minimum available byte length given by the positive integer `length`
/// variable (defaulting to `10` bytes) during `parse_wrap`, without computing an actual
/// check digit. Used in kernel tests to verify length-prefixed/variable-driven layer
/// error handling.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct MockCheckDigitLayer;

impl Layer for MockCheckDigitLayer {
    /// Returns the canonical layer name `"checkDigit"`.
    fn name(&self) -> &'static str {
        "checkDigit"
    }

    /// Checks that `raw` contains at least `length` bytes before in-place parsing.
    ///
    /// # Arguments
    ///
    /// - `raw`: Raw input byte slice available at the start of the layer.
    /// - `ctx`: Mutable parse context providing `variable_map` lookup for `length`
    ///   (accepted as positive `Short`, `Int`, `Long`, `UnsignedShort`, or `UnsignedInt`,
    ///   in bytes; defaults to `10` bytes if missing, non-positive, or another type).
    ///
    /// # Returns
    ///
    /// Returns `Ok(LayerParseInput::InPlace { bit_limit: None, post_skip_bits: None })`
    /// when `raw.len() >= layer_len`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when `raw.len() < layer_len`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn parse_wrap(
        &self,
        raw: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Extract positive integer `length` in bytes from supported DFDL numeric types; default to 10.
        let layer_len = ctx
            .variable_map
            .get_variable("length")
            .and_then(|v| match v {
                DfdlValue::Short(s) if *s > 0 => Some(*s as usize),
                DfdlValue::Int(i) if *i > 0 => Some(*i as usize),
                DfdlValue::Long(l) if *l > 0 => Some(*l as usize),
                DfdlValue::UnsignedShort(s) if *s > 0 => Some(*s as usize),
                DfdlValue::UnsignedInt(i) if *i > 0 => Some(*i as usize),
                _ => None,
            })
            .unwrap_or(10);
        // Guard against truncated inputs that cannot cover the declared check-digit span.
        if raw.len() < layer_len {
            return Err(DFDLError::parse(
                crate::ParseKind::InsufficientData,
                &alloc::format!(
                    "Parse Error: Insufficient data for checkDigit layer: expected {} bytes",
                    layer_len
                ),
            ));
        }
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Pass-through unparse hook (mock does not compute or append a check digit).
    ///
    /// # Arguments
    ///
    /// - `_buf`: Unparsed byte buffer (unused).
    /// - `_ctx`: Unparse context (unused).
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`.
    fn unparse_transform(
        &self,
        _buf: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Mock stub for the Daffodil `IPv4Checksum` layer.
///
/// Validates only that at least 20 bytes (the minimum IPv4 header size) are present
/// during `parse_wrap` and performs no checksum calculation or mutation.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct MockIpv4Layer;

impl Layer for MockIpv4Layer {
    /// Returns the canonical layer name `"IPv4Checksum"`.
    fn name(&self) -> &'static str {
        "IPv4Checksum"
    }

    /// Verifies that `raw` contains at least the 20-byte minimum IPv4 header length.
    ///
    /// # Arguments
    ///
    /// - `raw`: Raw input byte slice starting at the IPv4 header.
    /// - `_ctx`: Parse context (unused).
    ///
    /// # Returns
    ///
    /// Returns `Ok(LayerParseInput::InPlace { bit_limit: None, post_skip_bits: None })`
    /// when `raw.len() >= 20`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when fewer than 20 bytes are available.
    fn parse_wrap(
        &self,
        raw: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Require at least 20 bytes (standard IPv4 header without options).
        if raw.len() < 20 {
            return Err(DFDLError::parse(
                crate::ParseKind::LayerError,
                "Parse Error: Insufficient data for IPv4 layer",
            ));
        }
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Pass-through unparse hook (mock does not patch an IPv4 header checksum).
    ///
    /// # Arguments
    ///
    /// - `_buf`: Unparsed byte buffer (unused).
    /// - `_ctx`: Unparse context (unused).
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`.
    fn unparse_transform(
        &self,
        _buf: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Mock stub for the Daffodil `gzip` compression layer.
///
/// Registers the `"gzip"` layer name in test registries as a pure pass-through without
/// compressing or decompressing bytes.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct MockGzipLayer;

impl Layer for MockGzipLayer {
    /// Returns the canonical layer name `"gzip"`.
    fn name(&self) -> &'static str {
        "gzip"
    }

    /// Pass-through unparse hook (mock does not gzip-compress `_buf`).
    ///
    /// # Arguments
    ///
    /// - `_buf`: Unparsed byte buffer (unused).
    /// - `_ctx`: Unparse context (unused).
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`.
    fn unparse_transform(
        &self,
        _buf: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Mock stub for the Daffodil `base64_mime` encoding layer.
///
/// Registers the `"base64_mime"` layer name in test registries as a pure pass-through
/// without Base64 encoding or decoding bytes.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct MockBase64Layer;

impl Layer for MockBase64Layer {
    /// Returns the canonical layer name `"base64_mime"`.
    fn name(&self) -> &'static str {
        "base64_mime"
    }

    /// Pass-through unparse hook (mock does not Base64-encode `_buf`).
    ///
    /// # Arguments
    ///
    /// - `_buf`: Unparsed byte buffer (unused).
    /// - `_ctx`: Unparse context (unused).
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`.
    fn unparse_transform(
        &self,
        _buf: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Test-only identity layer returning `LayerParseInput::Transformed` to exercise transformed sub-readers.
///
/// Copies `raw_bytes` verbatim into a transformed buffer and reports
/// `orig_consumed_bytes = Some(raw_bytes.len())`, allowing tests to verify sub-reader
/// instantiation, byte-consumption accounting, and position advancing without data changes.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct MockIdentityTransformedLayer;

impl Layer for MockIdentityTransformedLayer {
    /// Returns the canonical layer name `"identityTransformed"`.
    fn name(&self) -> &'static str {
        "identityTransformed"
    }

    /// Clones `raw_bytes` into a `LayerParseInput::Transformed` payload for sub-reader testing.
    ///
    /// # Arguments
    ///
    /// - `raw_bytes`: 0-indexed raw input bytes passed into the layer.
    /// - `_ctx`: Parse context (unused).
    ///
    /// # Returns
    ///
    /// Returns `Ok(LayerParseInput::Transformed { .. })` with `data = raw_bytes.to_vec()`,
    /// `orig_byte_offsets = None`, `orig_consumed_bytes = Some(raw_bytes.len())` (in bytes),
    /// and `data_bit_limit = None`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Emit an identical transformed byte buffer and mark the full input slice as consumed.
        Ok(LayerParseInput::Transformed {
            data: raw_bytes.to_vec(),
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(raw_bytes.len()),
            data_bit_limit: None,
        })
    }

    /// Pass-through unparse hook leaving `_buf` unmodified.
    ///
    /// # Arguments
    ///
    /// - `_buf`: Unparsed byte buffer (unused).
    /// - `_ctx`: Unparse context (unused).
    ///
    /// # Returns
    ///
    /// Always returns `Ok(())`.
    fn unparse_transform(
        &self,
        _buf: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}
