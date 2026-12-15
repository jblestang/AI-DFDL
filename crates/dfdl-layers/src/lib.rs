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
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;
use alloc::sync::Arc;

pub mod ais;
pub mod base64;
pub mod boundary_mark;
pub mod byteswap;
pub mod check_digit;
pub mod fixed_length;
#[cfg(any(test, feature = "test-layers"))]
pub mod gps_sps;
pub mod gzip;
pub mod ipv4_checksum;
pub mod linefold;
#[cfg(any(test, feature = "test-layers"))]
pub mod stl;

use dfdl_core::kernel::layer::LayerRegistry;

/// Registers all standard and extension layers into the given [`LayerRegistry`].
pub fn register_all(registry: &mut LayerRegistry) {
    // Byte swapping layers
    registry.register(Arc::new(byteswap::ByteSwapLayer {
        word_size: byteswap::SwapWordSize::Two,
    }));
    registry.register(Arc::new(byteswap::ByteSwapLayer {
        word_size: byteswap::SwapWordSize::Four,
    }));

    // Stream transformation layers
    registry.register(Arc::new(fixed_length::FixedLengthLayer));
    registry.register(Arc::new(gzip::GzipLayer));
    registry.register(Arc::new(base64::Base64MimeLayer));
    registry.register(Arc::new(linefold::LineFoldedImfLayer));
    registry.register(Arc::new(ais::AisPayloadArmorLayer));

    // Checksum & verification layers
    registry.register(Arc::new(ipv4_checksum::IPv4ChecksumLayer));
    registry.register(Arc::new(check_digit::CheckDigitLayer));
    registry.register(Arc::new(boundary_mark::BoundaryMarkLayer));

    // Daffodil conformance STL layers & unimplemented GPS-SPS stubs (test-layers / tests only)
    #[cfg(any(test, feature = "test-layers"))]
    {
        registry.register(Arc::new(stl::StlBombOutLayer));
        registry.register(Arc::new(stl::StlOk1Layer));
        registry.register(Arc::new(stl::StlOk2Layer));
        registry.register(Arc::new(stl::StlOk3Layer));
        registry.register(Arc::new(stl::StlOk4Layer));
        registry.register(Arc::new(stl::AllTypesLayer));

        registry.register(Arc::new(gps_sps::GpsSpsParityLayer));
        registry.register(Arc::new(gps_sps::GpsSpsParityHowLayer));
    }
}

/// Initializes the global layer registry in `dfdl-core` with all standard and extension layers.
///
/// Idempotent: subsequent calls after the first return immediately without rebuilding
/// the registry. In `#![no_std]` builds, call [`register_all`] on a local [`LayerRegistry`]
/// and pass it via `SchemaCompiler::with_layer_registry`, `ParserEngine::with_layer_registry`,
/// and `UnparserEngine::with_layer_registry`.
#[cfg(feature = "std")]
pub fn init() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        dfdl_core::kernel::layer::set_default_layer_init(register_all);
        let mut registry = LayerRegistry::new();
        register_all(&mut registry);
        dfdl_core::kernel::layer::set_global_registry(registry);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_layer_registration_and_lookup() {
        let mut reg = LayerRegistry::new();
        register_all(&mut reg);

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
        assert!(reg.is_known_layer("stlBombOutLayer"));
        assert!(reg.is_known_layer("stlOk1"));
        assert!(reg.is_known_layer("stlOk2"));
        assert!(reg.is_known_layer("stlOk3"));
        assert!(reg.is_known_layer("stlOk4"));
        assert!(reg.is_known_layer("allTypesLayer"));

        let empty_vars = dfdl_core::expr::variables::VariableMap::new();
        assert_eq!(reg.get("aisPayloadArmor").map(|l| l.max_input_bytes(&empty_vars)), Some(None));
        assert_eq!(reg.get("IPv4Checksum").map(|l| l.max_input_bytes(&empty_vars)), Some(Some(20)));
        assert_eq!(reg.get("checkDigit").map(|l| l.max_input_bytes(&empty_vars)), Some(Some(10)));
        assert_eq!(reg.get("gzip").map(|l| l.max_input_bytes(&empty_vars)), Some(None));
        assert!(reg.is_known_layer("parityLayer"));
        assert!(reg.is_known_layer("parityLayerHOW"));

        assert!(!reg.is_known_layer("unknownCustomLayer"));
    }

    #[test]
    fn test_layers_p1_3_fixes() {
        use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
        use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
        use dfdl_core::types::QName;

        fn run() -> DFDLResult<()> {
            // 1. ByteSwapLayer 2-byte and 4-byte symmetric parse/unparse
            let bs2 = byteswap::ByteSwapLayer {
                word_size: byteswap::SwapWordSize::Two,
            };
            let empty_vars = VariableMap::new();
            let mut vmap = empty_vars.clone();
            let mut pctx = LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 };
            let res2 = bs2.parse_wrap(&[0x00, 0x01, 0x00, 0x02], &mut pctx)?;
            match res2 {
                LayerParseInput::Transformed { mut data, orig_consumed_bytes, .. } => {
                    assert_eq!(data, alloc::vec![0x01, 0x00, 0x02, 0x00]);
                    assert_eq!(orig_consumed_bytes, Some(4));
                    bs2.unparse_transform(&mut data, &mut LayerUnparseContext { variable_map: &mut vmap, bit_length: 0 })?;
                    assert_eq!(data, alloc::vec![0x00, 0x01, 0x00, 0x02]);
                }
                LayerParseInput::InPlace { .. } => {
                    return Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, "expected Transformed"));
                }
            }

            let bs4 = byteswap::ByteSwapLayer {
                word_size: byteswap::SwapWordSize::Four,
            };
            let mut pctx4 = LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 };
            assert!(matches!(
                bs4.parse_wrap(&[1, 2, 3, 4], &mut pctx4)?,
                LayerParseInput::Transformed { data, .. } if data == alloc::vec![4, 3, 2, 1]
            ));

            // 2. LineFoldedImfLayer folds >78-char lines on unparse and unfolds losslessly
            let lfl = linefold::LineFoldedImfLayer;
            let long_line = b"Subject: This is a sufficiently long email header line that exceeds seventy eight characters and must fold cleanly.\r\n";
            let mut buf = long_line.to_vec();
            lfl.unparse_transform(&mut buf, &mut LayerUnparseContext { variable_map: &mut vmap, bit_length: 0 })?;
            for seg in buf.split(|&b| b == b'\n') {
                let trimmed = seg.strip_suffix(b"\r").unwrap_or(seg);
                assert!(trimmed.len() <= linefold::MAX_IMF_LINE_OCTETS);
            }
            assert!(matches!(
                lfl.parse_wrap(&buf, &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 })?,
                LayerParseInput::Transformed { data, .. } if data == long_line.to_vec()
            ));

            // 3. Base64MimeLayer validation, padding termination, size cap, and consumed tracking
            let b64 = base64::Base64MimeLayer;
            let err_b64 = b64.parse_wrap(
                b"YWJj!!invalid",
                &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 },
            );
            assert!(matches!(err_b64, Err(e) if e.kind == DFDLErrorKind::Parse));

            assert!(matches!(
                b64.parse_wrap(
                    b"YQ==--trailing",
                    &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 },
                )?,
                LayerParseInput::Transformed { data, orig_consumed_bytes, .. }
                    if data == b"a" && orig_consumed_bytes == Some(4)
            ));

            assert!(matches!(
                base64::decode_base64_mime_checked(b"YWJj", 2),
                Err(e) if e.kind == DFDLErrorKind::ImplementationLimit
            ));

            // 4. BoundaryMarkLayer requires non-empty boundaryMark, honors layerEncoding, and rejects missing mark
            let bm = boundary_mark::BoundaryMarkLayer;
            let err_missing_var = bm.parse_wrap(
                b"abc//def",
                &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 },
            );
            assert!(matches!(err_missing_var, Err(e) if e.kind == DFDLErrorKind::SchemaDefinition));

            let mut bm_vmap = VariableMap::new();
            bm_vmap.define_variable(
                QName::local("boundaryMark"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("##"))),
            );
            let err_not_found = bm.parse_wrap(
                b"abcdef",
                &mut LayerParseContext { variable_map: &mut bm_vmap, bit_limit: None, current_position: 0 },
            );
            assert!(matches!(err_not_found, Err(e) if e.kind == DFDLErrorKind::Parse));

            bm_vmap.define_variable(
                QName::local("layerEncoding"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("UTF-16BE"))),
            );
            let input_u16 = [b'A', b'B', 0x00, b'#', 0x00, b'#', b'Z'];
            assert!(matches!(
                bm.parse_wrap(
                    &input_u16,
                    &mut LayerParseContext { variable_map: &mut bm_vmap, bit_limit: None, current_position: 0 },
                )?,
                LayerParseInput::InPlace { bit_limit: Some(16), post_skip_bits: Some(32) }
            ));

            // 5. AisPayloadArmorLayer NMEA 6-bit dearmoring/armoring round-trip & invalid char rejection
            let ais_layer = ais::AisPayloadArmorLayer;
            let armored = b"13aEOK?P00PD2wVMdLDRhgvL289?";
            let res_ais = ais_layer.parse_wrap(
                armored,
                &mut LayerParseContext { variable_map: &mut empty_vars.clone(), bit_limit: None, current_position: 0 },
            )?;
            match res_ais {
                LayerParseInput::Transformed { mut data, orig_consumed_bytes, data_bit_limit, .. } => {
                    assert_eq!(orig_consumed_bytes, Some(armored.len()));
                    assert_eq!(data_bit_limit, Some(armored.len() * 6));
                    assert_eq!(data.first().copied().unwrap_or(0) >> 2, 1);
                    ais_layer.unparse_transform(&mut data, &mut LayerUnparseContext { variable_map: &mut vmap, bit_length: 0 })?;
                    assert_eq!(data.as_slice(), armored);
                }
                LayerParseInput::InPlace { .. } => {
                    return Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, "expected Transformed"));
                }
            }
            let err_ais = ais_layer.parse_wrap(
                b"!BAD!",
                &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 },
            );
            assert!(matches!(err_ais, Err(e) if e.kind == DFDLErrorKind::Parse));

            // 6. GpsSpsParityLayer fails closed with SchemaDefinition
            let gps = gps_sps::GpsSpsParityLayer;
            let err_gps = gps.parse_wrap(
                b"\x00\x00\x00\x00",
                &mut LayerParseContext { variable_map: &mut vmap, bit_limit: None, current_position: 0 },
            );
            assert!(matches!(err_gps, Err(e) if e.kind == DFDLErrorKind::SchemaDefinition));
            Ok(())
        }

        assert!(run().is_ok());
    }

    #[test]
    fn test_layers_p1_24_roundtrip_and_encoding_fixes() {
        use dfdl_core::error::DFDLErrorKind;
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
        use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
        use dfdl_core::types::QName;

        // 1. lineFolded_IMF preserves >78-byte unbreakable lines without inserting spurious spaces.
        let unbreakable = alloc::vec![b'A'; 100];
        let folded = linefold::fold_imf_lines(&unbreakable);
        let (unfolded, _) = linefold::unfold_imf(&folded);
        assert_eq!(unfolded, unbreakable);

        // 2. AIS payload armoring preserves exact 6-bit character count when len % 4 != 0.
        let run_ais_and_bm = || -> dfdl_core::error::DFDLResult<()> {
            for sample in [&b"1"[..], &b"13"[..], &b"13a"[..], &b"13aEOK?P00"[..]] {
                let (decoded, bit_len) = ais::dearmor_ais_payload_with_bits(sample)?;
                let rearmored = ais::armor_ais_payload_bits(&decoded, bit_len)?;
                assert_eq!(rearmored.as_slice(), sample);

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
            let mut bad_vmap = VariableMap::new();
            bad_vmap.define_variable(
                QName::local("boundaryMark"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("##"))),
            );
            bad_vmap.define_variable(
                QName::local("layerEncoding"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(alloc::string::String::from("NOT-AN-ENCODING"))),
            );
            let mut ctx_bad = LayerParseContext {
                variable_map: &mut bad_vmap,
                bit_limit: None,
                current_position: 0,
            };
            let res_bad = boundary_mark::BoundaryMarkLayer.parse_wrap(b"abc##def", &mut ctx_bad);
            assert!(matches!(
                res_bad,
                Err(e) if e.kind == DFDLErrorKind::SchemaDefinition
            ));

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
        assert!(run_ais_and_bm().is_ok());
    }

    #[cfg(feature = "std")]
    #[test]
    fn init_is_idempotent_and_preserves_registry_handle() {
        init();
        let first = dfdl_core::kernel::layer::get_global_registry();
        init();
        let second = dfdl_core::kernel::layer::get_global_registry();

        assert!(first.as_ref().is_some_and(|r| r.is_known_layer("gzip")));
        if let (Some(a), Some(b)) = (first, second) {
            assert!(Arc::ptr_eq(&a, &b));
        }
    }
}
