//! DFDL standard and extension layer implementations.
//!
//! Provides isolated implementations for all known DFDL layer extensions:
//! - Byte swapping (`twoByteSwap`, `fourByteSwap`, `byteSwap`)
//! - RFC 1952 GZIP compression (`gzip`)
//! - RFC 2045 MIME Base64 (`base64_MIME`)
//! - RFC 2822 / 5322 Internet Message Format Line Folding (`lineFolded_IMF`)
//! - ITU-R M.1371 AIS payload armoring (`aisPayloadArmor`, `aisPayloadArmoring`)
//! - RFC 791 IPv4 header checksum (`IPv4Checksum`)
//! - Check digit verification (`checkDigit`)
//! - Boundary mark stream limiting (`boundaryMark`)
//! - Simple test layers (`stlBombOutLayer`, `stlOk1`, `stlOk2`, `stlOk3`, `stlOk4`, `allTypesLayer`)
//! - GPS-SPS navigation parity layers (`parityLayer`, `parityLayerHOW`)
//!
//! # Architecture Role
//!
//! `dfdl-core` defines the `Layer` trait, `LayerRegistry`, and global registry
//! hooks without depending on concrete transforms, preventing circular crate
//! dependencies. This crate implements each concrete layer and wires them into
//! either a caller-supplied `LayerRegistry` (via `register_all`) or the
//! process-wide registry (via `init` when the `std` feature is enabled).
//!
//! # Usage
//!
//! In `std` environments, call `init` once at startup (safe to repeat) to
//! populate the process-wide default registry:
//!
//! ```text
//! dfdl_layers::init();
//! ```
//!
//! In `#![no_std]` or isolated multi-tenant environments, create a local
//! `LayerRegistry`, populate it via `register_all`, and pass it explicitly
//! to the schema compiler, parser, and unparser:
//!
//! ```text
//! let mut registry = LayerRegistry::new();
//! dfdl_layers::register_all(&mut registry);
//! let schema = SchemaCompiler::new().with_layer_registry(&registry).compile(...)?;
//! let parsed = ParserEngine::new(...).with_layer_registry(&registry).parse(...)?;
//! ```
//!
//! # Layer Categories
//!
//! - **In-place framing & validation** (`LayerParseInput::InPlace`): `fixedLength`,
//!   `boundaryMark`, `IPv4Checksum`, and `checkDigit` constrain or inspect the
//!   underlying bitstream without allocating a transformed buffer.
//! - **Stream transforms** (`LayerParseInput::Transformed`): `twoByteSwap`,
//!   `fourByteSwap`, `byteSwap`, `gzip`, `base64_MIME`, `lineFolded_IMF`, and
//!   `aisPayloadArmor` decode/re-encode byte buffers between parse and unparse.
//!
//! # Key Invariants
//!
//! - `#![no_std]` + `alloc` compatible by default; only `init` requires `std`
//!   for `std::sync::Once` synchronization.
//! - `#![forbid(unsafe_code)]` guarantees all layer transforms are safe Rust.
//! - `#![deny(missing_docs)]` enforces public API documentation coverage.
//! - Conformance test layers (`stl`, `gps_sps`) are compiled and registered
//!   only under `#[cfg(any(test, feature = "test-layers"))]`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Length and Layering Framing
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Built-in and extension layer framework

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;
use alloc::sync::Arc;

/// ITU-R M.1371 AIS 6-bit NMEA payload armoring and de-armoring (`aisPayloadArmor`).
///
/// Converts between packed binary AIS bitstreams and printable 6-bit ASCII
/// NMEA armor characters while tracking exact decoded bit counts.
pub mod ais;
/// RFC 2045 MIME Base64 content transfer encoding layer (`base64_MIME`).
///
/// Decodes Base64 payloads with strict alphabet validation, `=` padding
/// termination, and configurable decoded-size limits.
pub mod base64;
/// Delimiter-terminated stream limiting layer (`boundaryMark`).
///
/// Scans for an encoded `boundaryMark` string in the active `layerEncoding`
/// and exposes the bounded payload window in-place with delimiter skip bits.
pub mod boundary_mark;
/// Fixed-width endian byte-swapping layers (`twoByteSwap`, `fourByteSwap`, `byteSwap`).
///
/// Reverses byte order within 2-byte or 4-byte words symmetrically during
/// parse and unparse.
pub mod byteswap;
/// Modulo-10 decimal check-digit verification and computation layer (`checkDigit`).
///
/// Scans ASCII decimal digit bytes (`b'0'..=b'9'`) over a bounded window and
/// binds the computed check digit to the Daffodil `checkDigit` variable.
pub mod check_digit;
/// Fixed byte-length framing and zero-padding layer (`fixedLength`).
///
/// Enforces an exact byte budget from the `fixedLength` variable on parse and
/// right-pads shorter unparsed buffers with zero bytes.
pub mod fixed_length;
/// GPS-SPS navigation parity stub layers (`parityLayer`, `parityLayerHOW`) for test suites.
///
/// Fails closed with `DFDLErrorKind::SchemaDefinition` when invoked until
/// full GPS subframe parity decoding is implemented.
#[cfg(any(test, feature = "test-layers"))]
pub mod gps_sps;
/// RFC 1952 GZIP compression and decompression stream layer (`gzip`).
///
/// Uses `miniz_oxide` with `alloc` to remain `#![no_std]`-compatible while
/// enforcing bounded decompression memory limits.
pub mod gzip;
/// RFC 791 20-byte IPv4 header checksum calculation and injection layer (`IPv4Checksum`).
///
/// Exports the 16-bit one's complement header checksum on parse and patches
/// header byte offsets `10..12` on unparse.
pub mod ipv4_checksum;
/// RFC 2822 / 5322 Internet Message Format header line folding layer (`lineFolded_IMF`).
///
/// Unfolds CRLF+WSP continuation sequences on parse and re-folds lines exceeding
/// 78 octets on unparse.
pub mod linefold;
/// Apache Daffodil Simple Test Layers (`stl*`, `allTypesLayer`) for conformance testing.
///
/// Exercises layer variable types, bidirectional parameter marshaling, and
/// deliberate error propagation in TDML test suites.
#[cfg(any(test, feature = "test-layers"))]
pub mod stl;

use dfdl_core::kernel::layer::LayerRegistry;

/// Maximum buffer length permitted for a single bounded layer transform (`64 MiB`, `AUD-M13`).
///
/// Shared across `byteSwap`, `checkDigit`, and `fixedLength` layers so oversized inputs
/// fail consistently with `DFDLErrorKind::ImplementationLimit`.
pub const MAX_LAYER_BUFFER_LEN: usize = 64 * 1024 * 1024;

/// Registers all standard and extension layers into the given `LayerRegistry`.
///
/// Populates `registry` with every production DFDL layer implemented by this
/// crate (byte swapping, fixed-length framing, GZIP, MIME Base64, IMF line
/// folding, AIS payload armoring, IPv4 checksum, check digit, and boundary mark).
/// When compiled for tests or with the `test-layers` feature enabled, also
/// registers the Daffodil Simple Test Layers (`stl*`, `allTypesLayer`) and the
/// fail-closed GPS-SPS parity stubs (`parityLayer`, `parityLayerHOW`).
///
/// # Arguments
///
/// * `registry` - Target `LayerRegistry` instance that receives `Arc<dyn Layer>`
///   handles. Callers in `#![no_std]` environments create a local registry,
///   pass it here, and attach it to `SchemaCompiler`, `ParserEngine`, and
///   `UnparserEngine`.
///
/// # Registration Behavior
///
/// - Registers two distinct `ByteSwapLayer` instances (`SwapWordSize::Two` and
///   `SwapWordSize::Four`); both respond to their own canonical names and the
///   2-byte instance also matches `"twoByteSwap"` / `"byteSwap"` lookups.
/// - Safe to invoke on an empty `LayerRegistry`; preserves any user-defined
///   layers previously registered in the same `LayerRegistry`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — DFDL framing and layering
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Standard Daffodil layer catalog
pub fn register_all(registry: &mut LayerRegistry) {
    // Byte swapping layers (register both 2-byte and 4-byte word widths)
    registry.register(Arc::new(byteswap::ByteSwapLayer {
        word_size: byteswap::SwapWordSize::Two,
    }));
    registry.register(Arc::new(byteswap::ByteSwapLayer {
        word_size: byteswap::SwapWordSize::Four,
    }));

    // Stream transformation layers (framing, compression, transfer encodings, and armoring)
    registry.register(Arc::new(fixed_length::FixedLengthLayer));
    registry.register(Arc::new(gzip::GzipLayer));
    registry.register(Arc::new(base64::Base64MimeLayer));
    registry.register(Arc::new(linefold::LineFoldedImfLayer));
    registry.register(Arc::new(ais::AisPayloadArmorLayer));

    // Checksum, verification, and delimiter-bounded windowing layers
    registry.register(Arc::new(ipv4_checksum::IPv4ChecksumLayer));
    registry.register(Arc::new(check_digit::CheckDigitLayer));
    registry.register(Arc::new(boundary_mark::BoundaryMarkLayer));

    // Daffodil conformance STL layers & unimplemented GPS-SPS stubs (test-layers / tests only)
    #[cfg(any(test, feature = "test-layers"))]
    {
        // Daffodil Simple Test Layers (STL) validating variable marshaling and error handling
        registry.register(Arc::new(stl::StlBombOutLayer));
        registry.register(Arc::new(stl::StlOk1Layer));
        registry.register(Arc::new(stl::StlOk2Layer));
        registry.register(Arc::new(stl::StlOk3Layer));
        registry.register(Arc::new(stl::StlOk4Layer));
        registry.register(Arc::new(stl::AllTypesLayer));

        // Fail-closed GPS-SPS parity stubs that surface SchemaDefinition until implemented
        registry.register(Arc::new(gps_sps::GpsSpsParityLayer));
        registry.register(Arc::new(gps_sps::GpsSpsParityHowLayer));
    }
}

/// Initializes the global layer registry in `dfdl-core` with all standard and extension layers.
///
/// Idempotent: subsequent calls after the first return immediately without rebuilding
/// the registry. In `#![no_std]` builds, call `register_all` on a local `LayerRegistry`
/// and pass it via `SchemaCompiler::with_layer_registry`, `ParserEngine::with_layer_registry`,
/// and `UnparserEngine::with_layer_registry`.
///
/// # Concurrency & Lifecycle
///
/// Uses a `static std::sync::Once` guard so concurrent initialization across
/// worker or test threads runs exactly once. Also installs `register_all` as
/// `dfdl-core`'s default lazy initializer before publishing the populated
/// global `LayerRegistry`.
///
/// # Registration Behavior
///
/// - Registers two distinct `ByteSwapLayer` instances (`SwapWordSize::Two` and
///   `SwapWordSize::Four`); both respond to their own canonical names and the
///   2-byte instance also matches `"twoByteSwap"` / `"byteSwap"` lookups.
/// - Safe to invoke on an empty `LayerRegistry`; preserves any user-defined
///   layers previously registered in the same `LayerRegistry`.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer discovery and registration
#[cfg(feature = "std")]
pub fn init() {
    // Ensure global layer registration executes at most once across all threads.
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        // Register the lazy default-initializer hook for isolated registries created later.
        dfdl_core::kernel::layer::set_default_layer_init(register_all);
        // Build and populate a fresh registry with all enabled layer implementations.
        let mut registry = LayerRegistry::new();
        register_all(&mut registry);
        // Publish the populated registry as the process-wide global default.
        dfdl_core::kernel::layer::set_global_registry(registry);
    });
}

/// Integration and regression tests verifying layer registration, name resolution,
/// input-size contracts, transform round-trips, and global initialization idempotency.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `register_all` registers every built-in and test layer name,
    /// preserves each layer's `max_input_bytes` contract, and rejects unknown names.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Built-in layer names and discovery
    #[test]
    fn test_layer_registration_and_lookup() {
        // Arrange: create an empty LayerRegistry and populate it via register_all.
        let mut reg = LayerRegistry::new();
        register_all(&mut reg);

        // Assert: all production layer names and aliases resolve via is_known_layer.
        assert!(reg.is_known_layer("fourByteSwap"));
        assert!(reg.is_known_layer("twoByteSwap"));
        assert!(reg.is_known_layer("byteSwap"));
        assert!(reg.is_known_layer("gzip"));
        assert!(reg.is_known_layer("base64_MIME"));
        assert!(reg.is_known_layer("lineFolded_IMF"));
        assert!(reg.is_known_layer("aisPayloadArmor"));
        assert!(reg.is_known_layer("IPv4Checksum"));
        assert!(reg.is_known_layer("checkDigit"));
        assert!(reg.is_known_layer("boundaryMark"));
        // Assert: Daffodil STL conformance test layers are registered under cfg(test).
        assert!(reg.is_known_layer("stlBombOutLayer"));
        assert!(reg.is_known_layer("stlOk1"));
        assert!(reg.is_known_layer("stlOk2"));
        assert!(reg.is_known_layer("stlOk3"));
        assert!(reg.is_known_layer("stlOk4"));
        assert!(reg.is_known_layer("allTypesLayer"));

        // Assert: unbounded stream layers report None while fixed-window layers report exact byte caps.
        let empty_vars = dfdl_core::expr::variables::VariableMap::new();
        assert_eq!(
            reg.get("aisPayloadArmor")
                .map(|l| l.max_input_bytes(&empty_vars)),
            Some(None)
        );
        assert_eq!(
            reg.get("IPv4Checksum")
                .map(|l| l.max_input_bytes(&empty_vars)),
            Some(Some(20))
        );
        assert_eq!(
            reg.get("checkDigit")
                .map(|l| l.max_input_bytes(&empty_vars)),
            Some(Some(10))
        );
        assert_eq!(
            reg.get("gzip").map(|l| l.max_input_bytes(&empty_vars)),
            Some(None)
        );
        // Assert: GPS-SPS parity stub layers are registered under cfg(test).
        assert!(reg.is_known_layer("parityLayer"));
        assert!(reg.is_known_layer("parityLayerHOW"));

        // Assert: unregistered layer identifiers return false.
        assert!(!reg.is_known_layer("unknownCustomLayer"));
    }

    /// Regression suite covering P1.3 layer correctness fixes across byte swapping,
    /// IMF line folding, MIME Base64 decoding, `boundaryMark` scoping, AIS armoring,
    /// and GPS-SPS fail-closed diagnostics.
    #[test]
    fn test_layers_p1_3_fixes() {
        use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
        use dfdl_core::kernel::layer::{
            Layer, LayerParseContext, LayerParseInput, LayerUnparseContext,
        };
        use dfdl_core::types::QName;

        /// Executes the end-to-end P1.3 layer checks, propagating `DFDLError` via `?`.
        ///
        /// # Errors
        ///
        /// Returns any unexpected `DFDLError` raised by a round-trip transform
        /// or when a layer produces `LayerParseInput::InPlace` instead of `Transformed`.
        fn run() -> DFDLResult<()> {
            // 1. ByteSwapLayer 2-byte and 4-byte symmetric parse/unparse
            // Arrange: create a 2-byte ByteSwapLayer and empty VariableMap for parse/unparse testing.
            let bs2 = byteswap::ByteSwapLayer {
                word_size: byteswap::SwapWordSize::Two,
            };
            let empty_vars = VariableMap::new();
            let mut vmap = empty_vars.clone();
            let mut pctx = LayerParseContext {
                variable_map: &mut vmap,
                bit_limit: None,
                current_position: 0,
            };
            // Parse 2-byte big-endian words and verify swapped output plus 4-byte consumption.
            let res2 = bs2.parse_wrap(&[0x00, 0x01, 0x00, 0x02], &mut pctx)?;
            match res2 {
                LayerParseInput::Transformed {
                    mut data,
                    orig_consumed_bytes,
                    ..
                } => {
                    // Confirm each 16-bit pair was byte-swapped and all 4 input bytes were consumed.
                    assert_eq!(data, alloc::vec![0x01, 0x00, 0x02, 0x00]);
                    assert_eq!(orig_consumed_bytes, Some(4));
                    // Unparse must invert the 2-byte swap back to the original wire octets.
                    bs2.unparse_transform(
                        &mut data,
                        &mut LayerUnparseContext {
                            variable_map: &mut vmap,
                            bit_length: 0,
                        },
                    )?;
                    assert_eq!(data, alloc::vec![0x00, 0x01, 0x00, 0x02]);
                }
                LayerParseInput::InPlace { .. } => {
                    // ByteSwapLayer must always produce a Transformed buffer rather than InPlace.
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "expected Transformed",
                    ));
                }
            }

            // Verify 4-byte word reversal on `[1, 2, 3, 4] -> [4, 3, 2, 1]`.
            let bs4 = byteswap::ByteSwapLayer {
                word_size: byteswap::SwapWordSize::Four,
            };
            let mut pctx4 = LayerParseContext {
                variable_map: &mut vmap,
                bit_limit: None,
                current_position: 0,
            };
            assert!(matches!(
                bs4.parse_wrap(&[1, 2, 3, 4], &mut pctx4)?,
                LayerParseInput::Transformed { data, .. } if data == alloc::vec![4, 3, 2, 1]
            ));

            // 2. LineFoldedImfLayer folds >78-char lines on unparse and unfolds losslessly
            let lfl = linefold::LineFoldedImfLayer;
            let long_line = b"Subject: This is a sufficiently long email header line that exceeds seventy eight characters and must fold cleanly.\r\n";
            let mut buf = long_line.to_vec();
            lfl.unparse_transform(
                &mut buf,
                &mut LayerUnparseContext {
                    variable_map: &mut vmap,
                    bit_length: 0,
                },
            )?;
            // Every physical CRLF-delimited line in the folded output must respect RFC 5322's 78-octet limit.
            for seg in buf.split(|&b| b == b'\n') {
                let trimmed = seg.strip_suffix(b"\r").unwrap_or(seg);
                assert!(trimmed.len() <= linefold::MAX_IMF_LINE_OCTETS);
            }
            // Unfolding via parse_wrap must reconstruct the exact original header line.
            assert!(matches!(
                lfl.parse_wrap(&buf, &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 })?,
                LayerParseInput::Transformed { data, .. } if data == long_line.to_vec()
            ));

            // 3. Base64MimeLayer validation, padding termination, size cap, and consumed tracking
            let b64 = base64::Base64MimeLayer;
            // Non-Base64 characters (`!!`) must trigger a DFDL Parse error rather than silent skipping.
            let err_b64 = b64.parse_wrap(
                b"YWJj!!invalid",
                &mut LayerParseContext {
                    variable_map: &mut vmap,
                    bit_limit: None,
                    current_position: 0,
                },
            );
            assert!(matches!(err_b64, Err(e) if e.kind == DFDLErrorKind::Parse));

            // Padding `==` terminates the Base64 stream at 4 consumed input bytes without reading `--trailing`.
            assert!(matches!(
                b64.parse_wrap(
                    b"YQ==--trailing",
                    &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 },
                )?,
                LayerParseInput::Transformed { data, orig_consumed_bytes, .. }
                    if data == b"a" && orig_consumed_bytes == Some(4)
            ));

            // Exceeding the configured decoded output byte cap must raise ImplementationLimit.
            assert!(matches!(
                base64::decode_base64_mime_checked(b"YWJj", 2),
                Err(e) if e.kind == DFDLErrorKind::ImplementationLimit
            ));

            // 4. BoundaryMarkLayer requires non-empty boundaryMark, honors layerEncoding, and rejects missing mark
            let bm = boundary_mark::BoundaryMarkLayer;
            // Missing `boundaryMark` variable definition must fail with SchemaDefinition.
            let err_missing_var = bm.parse_wrap(
                b"abc//def",
                &mut LayerParseContext {
                    variable_map: &mut vmap,
                    bit_limit: None,
                    current_position: 0,
                },
            );
            assert!(matches!(err_missing_var, Err(e) if e.kind == DFDLErrorKind::SchemaDefinition));

            // Define `boundaryMark = "##"` and verify a stream lacking the delimiter fails with Parse.
            let mut bm_vmap = VariableMap::new();
            bm_vmap.define_variable(
                QName::local("boundaryMark"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("##"))),
            );
            let err_not_found = bm.parse_wrap(
                b"abcdef",
                &mut LayerParseContext {
                    variable_map: &mut bm_vmap,
                    bit_limit: None,
                    current_position: 0,
                },
            );
            assert!(matches!(err_not_found, Err(e) if e.kind == DFDLErrorKind::Parse));

            // Under UTF-16BE, `"##"` encodes to 4 bytes (`0x00 0x23 0x00 0x23`), yielding 16-bit payload + 32-bit skip.
            bm_vmap.define_variable(
                QName::local("layerEncoding"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("UTF-16BE"))),
            );
            let input_u16 = [b'A', b'B', 0x00, b'#', 0x00, b'#', b'Z'];
            assert!(matches!(
                bm.parse_wrap(
                    &input_u16,
                    &mut LayerParseContext {
                        variable_map: &mut bm_vmap,
                        bit_limit: None,
                        current_position: 0
                    },
                )?,
                LayerParseInput::InPlace {
                    bit_limit: Some(16),
                    post_skip_bits: Some(32)
                }
            ));

            // 5. AisPayloadArmorLayer NMEA 6-bit dearmoring/armoring round-trip & invalid char rejection
            let ais_layer = ais::AisPayloadArmorLayer;
            let armored = b"13aEOK?P00PD2wVMdLDRhgvL289?";
            let res_ais = ais_layer.parse_wrap(
                armored,
                &mut LayerParseContext {
                    variable_map: &mut empty_vars.clone(),
                    bit_limit: None,
                    current_position: 0,
                },
            )?;
            match res_ais {
                LayerParseInput::Transformed {
                    mut data,
                    orig_consumed_bytes,
                    data_bit_limit,
                    ..
                } => {
                    // Verify consumed byte count, 6-bit-per-char bit limit, and AIS message type 1 in top 6 bits.
                    assert_eq!(orig_consumed_bytes, Some(armored.len()));
                    assert_eq!(data_bit_limit, Some(armored.len() * 6));
                    assert_eq!(data.first().copied().unwrap_or(0) >> 2, 1);
                    // Rearmoring during unparse must reproduce the exact NMEA armor ASCII sequence.
                    ais_layer.unparse_transform(
                        &mut data,
                        &mut LayerUnparseContext {
                            variable_map: &mut vmap,
                            bit_length: 0,
                        },
                    )?;
                    assert_eq!(data.as_slice(), armored);
                }
                LayerParseInput::InPlace { .. } => {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "expected Transformed",
                    ));
                }
            }
            // Characters outside the ITU-R M.1371 6-bit armor alphabet (`!`) must fail with Parse.
            let err_ais = ais_layer.parse_wrap(
                b"!BAD!",
                &mut LayerParseContext {
                    variable_map: &mut vmap,
                    bit_limit: None,
                    current_position: 0,
                },
            );
            assert!(matches!(err_ais, Err(e) if e.kind == DFDLErrorKind::Parse));

            // 6. GpsSpsParityLayer fails closed with SchemaDefinition
            let gps = gps_sps::GpsSpsParityLayer;
            let err_gps = gps.parse_wrap(
                b"\x00\x00\x00\x00",
                &mut LayerParseContext {
                    variable_map: &mut vmap,
                    bit_limit: None,
                    current_position: 0,
                },
            );
            assert!(matches!(err_gps, Err(e) if e.kind == DFDLErrorKind::SchemaDefinition));
            Ok(())
        }

        // Assert that every P1.3 layer sub-scenario completed without error.
        assert!(run().is_ok());
    }

    /// Regression suite covering P1.24 fixes: unbreakable IMF lines exceeding 78 bytes,
    /// AIS 6-bit bit-length preservation for non-multiple-of-4 character counts, and
    /// `boundaryMark` encoding validation plus UTF-16 code-unit alignment.
    #[test]
    fn test_layers_p1_24_roundtrip_and_encoding_fixes() {
        use dfdl_core::error::DFDLErrorKind;
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
        use dfdl_core::kernel::layer::{
            Layer, LayerParseContext, LayerParseInput, LayerUnparseContext,
        };
        use dfdl_core::types::QName;

        // 1. lineFolded_IMF preserves >78-byte unbreakable lines without inserting spurious spaces.
        // Arrange a 100-byte contiguous token with no whitespace fold points, fold, then unfold.
        let unbreakable = alloc::vec![b'A'; 100];
        let folded = linefold::fold_imf_lines(&unbreakable);
        let (unfolded, _) = linefold::unfold_imf(&folded);
        assert_eq!(unfolded, unbreakable);

        // 2. AIS payload armoring preserves exact 6-bit character count when len % 4 != 0.
        // Closure encapsulates fallible AIS and boundaryMark round-trip checks with `?`.
        let run_ais_and_bm = || -> dfdl_core::error::DFDLResult<()> {
            // Test 1-, 2-, 3-, and 10-character AIS payloads across both helper and Layer APIs.
            for sample in [&b"1"[..], &b"13"[..], &b"13a"[..], &b"13aEOK?P00"[..]] {
                // Dearmor to raw bytes + exact bit count, then verify helper re-armoring matches.
                let (decoded, bit_len) = ais::dearmor_ais_payload_with_bits(sample)?;
                let rearmored = ais::armor_ais_payload_bits(&decoded, bit_len)?;
                assert_eq!(rearmored.as_slice(), sample);

                // Pass exact `bit_length` through LayerUnparseContext so trailing padding bits are not emitted as extra chars.
                let mut buf = decoded;
                let mut vmap = VariableMap::new();
                ais::AisPayloadArmorLayer.unparse_transform(
                    &mut buf,
                    &mut LayerUnparseContext {
                        variable_map: &mut vmap,
                        bit_length: bit_len,
                    },
                )?;
                assert_eq!(buf.as_slice(), sample);
            }

            // 3. boundaryMark rejects unknown layerEncoding with SDE and scans UTF-16 at even byte offsets.
            // Arrange a VariableMap with a valid `boundaryMark` and an invalid `layerEncoding`.
            let mut bad_vmap = VariableMap::new();
            bad_vmap.define_variable(
                QName::local("boundaryMark"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("##"))),
            );
            bad_vmap.define_variable(
                QName::local("layerEncoding"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from(
                    "NOT-AN-ENCODING",
                ))),
            );
            let mut ctx_bad = LayerParseContext {
                variable_map: &mut bad_vmap,
                bit_limit: None,
                current_position: 0,
            };
            // Unrecognized `layerEncoding` must surface a SchemaDefinition error before scanning bytes.
            let res_bad = boundary_mark::BoundaryMarkLayer.parse_wrap(b"abc##def", &mut ctx_bad);
            assert!(matches!(
                res_bad,
                Err(e) if e.kind == DFDLErrorKind::SchemaDefinition
            ));

            // Configure a single-character `#` boundaryMark in UTF-16BE (`0x00 0x23`).
            let mut u16_vmap = VariableMap::new();
            u16_vmap.define_variable(
                QName::local("boundaryMark"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("#"))),
            );
            u16_vmap.define_variable(
                QName::local("layerEncoding"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("UTF-16BE"))),
            );
            // Unaligned 0x00 0x23 straddling bytes 1..3 must NOT match; real mark at bytes 4..6 matches.
            let wire = [0x41u8, 0x00, 0x23, 0x42, 0x00, 0x23];
            let mut ctx_u16 = LayerParseContext {
                variable_map: &mut u16_vmap,
                bit_limit: None,
                current_position: 0,
            };
            // Verify payload is 4 bytes (32 bits) and delimiter skip is 2 bytes (16 bits).
            let res = boundary_mark::BoundaryMarkLayer.parse_wrap(&wire, &mut ctx_u16)?;
            assert!(matches!(
                res,
                LayerParseInput::InPlace {
                    bit_limit: Some(32),
                    post_skip_bits: Some(16),
                }
            ));
            Ok(())
        };
        // Assert all AIS bit-length and boundaryMark encoding checks succeeded.
        assert!(run_ais_and_bm().is_ok());
    }

    /// Verifies that `init` is idempotent under `feature = "std"` and preserves
    /// the exact same global `LayerRegistry` `Arc` pointer across repeated calls.
    #[cfg(feature = "std")]
    #[test]
    fn init_is_idempotent_and_preserves_registry_handle() {
        // Initialize twice and snapshot the global registry handle after each call.
        init();
        let first = dfdl_core::kernel::layer::get_global_registry();
        init();
        let second = dfdl_core::kernel::layer::get_global_registry();

        // Confirm the registry is populated and both calls reference the identical Arc allocation.
        assert!(first.as_ref().is_some_and(|r| r.is_known_layer("gzip")));
        if let (Some(a), Some(b)) = (first, second) {
            assert!(Arc::ptr_eq(&a, &b));
        }
    }

    /// Verifies that `boundaryMark` rejects non-string `layerEncoding` values
    /// and sub-byte encodings cleanly with `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Length and layering framing
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `boundaryMark` variable contract
    #[test]
    fn boundary_mark_rejects_non_string_and_sub_byte_layer_encoding() {
        use dfdl_core::error::DFDLErrorKind;
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
        use dfdl_core::kernel::layer::{Layer, LayerParseContext};
        use dfdl_core::types::QName;

        // Shared layer variable QNames evaluated by BoundaryMarkLayer::parse_wrap.
        let bm_name = QName::local("boundaryMark");
        let enc_name = QName::local("layerEncoding");

        // 1. Non-string `layerEncoding` must fail with `SchemaDefinition`.
        // Arrange: bind `boundaryMark` to a valid string but `layerEncoding` to an integer.
        let mut vmap_non_str = VariableMap::new();
        vmap_non_str.define_variable(
            bm_name.clone(),
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("END"))),
        );
        vmap_non_str.define_variable(
            enc_name.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(42)),
        );
        let mut ctx_non_str = LayerParseContext {
            variable_map: &mut vmap_non_str,
            bit_limit: None,
            current_position: 0,
        };
        // Act & Assert: parsing must fail with SchemaDefinition before delimiter scanning.
        let res_non_str = boundary_mark::BoundaryMarkLayer.parse_wrap(b"abcEND", &mut ctx_non_str);
        assert!(res_non_str.is_err());
        if let Err(err) = res_non_str {
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        }

        // 2. Sub-byte `layerEncoding` (e.g. `X-DFDL-BITS`) must fail with `SchemaDefinition`.
        // Arrange: bind `layerEncoding` to a non-byte-aligned bit encoding.
        let mut vmap_sub_byte = VariableMap::new();
        vmap_sub_byte.define_variable(
            bm_name,
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("101"))),
        );
        vmap_sub_byte.define_variable(
            enc_name,
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from(
                "X-DFDL-BITS",
            ))),
        );
        let mut ctx_sub_byte = LayerParseContext {
            variable_map: &mut vmap_sub_byte,
            bit_limit: None,
            current_position: 0,
        };
        // Act & Assert: sub-byte encodings cannot align delimiter octets and must fail with SchemaDefinition.
        let res_sub_byte = boundary_mark::BoundaryMarkLayer.parse_wrap(b"abc", &mut ctx_sub_byte);
        assert!(res_sub_byte.is_err());
        if let Err(err) = res_sub_byte {
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        }
    }
}
