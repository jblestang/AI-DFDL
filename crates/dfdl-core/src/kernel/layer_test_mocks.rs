//! Mock layer implementations used for unit testing the DFDL layer SPI.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

use super::*;
use crate::error::{DFDLError, DFDLErrorKind};
use crate::infoset::value::DfdlValue;

pub struct MockTwoByteSwap;

impl Layer for MockTwoByteSwap {
    fn name(&self) -> &'static str {
        "twoByteSwap"
    }
    fn parse_wrap(&self, raw_bytes: &[u8], ctx: &mut LayerParseContext<'_>) -> DFDLResult<LayerParseInput> {
        let req = ctx
            .variable_map
            .get_variable("requireLengthInWholeWords")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.as_str()),
                _ => None,
            });
        if req == Some("yes") && !raw_bytes.len().is_multiple_of(2) {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                "Data length is not a multiple of 2 for twoByteSwap layer",
            )
            .with_code(crate::error::DFDLErrorCode::TwoByteSwapOddLength));
        }
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }
    fn unparse_transform(&self, buffer: &mut Vec<u8>, ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        let req = ctx
            .variable_map
            .get_variable("requireLengthInWholeWords")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.as_str()),
                _ => None,
            });
        if req == Some("yes") && !buffer.len().is_multiple_of(2) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                "Data length is not a multiple of 2 for twoByteSwap layer",
            )
            .with_code(crate::error::DFDLErrorCode::TwoByteSwapOddLength));
        }
        let (chunks, _) = buffer.as_chunks_mut::<2>();
        for chunk in chunks {
            chunk.swap(0, 1);
        }
        Ok(())
    }
}

pub struct MockBombOutLayer;

impl Layer for MockBombOutLayer {
    fn name(&self) -> &'static str {
        "stlBombOutLayer"
    }
    fn parse_wrap(&self, _raw: &[u8], ctx: &mut LayerParseContext<'_>) -> DFDLResult<LayerParseInput> {
        let bw = ctx.variable_map.get_variable("bombWhere").and_then(|v| match v {
            DfdlValue::String(s) => Some(s.clone()),
            _ => None,
        });
        let bh = ctx
            .variable_map
            .get_variable("bombHow")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| alloc::string::String::from("PE"));
        if let Some(ref w) = bw {
            if w == "read" {
                if bh.eq_ignore_ascii_case("RSDE") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Runtime Schema Definition Error: Bombed out at {}", w),
                    ));
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Bombed out at {}", w),
                    ));
                }
            }
        }
        if let Some(DfdlValue::String(s)) = ctx
            .variable_map
            .get_variable("stringVar")
            .or_else(|| ctx.variable_map.get_variable("stringVarIn"))
        {
            let doubled = alloc::format!("{} {}", s, s);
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
    fn unparse_transform(&self, _buf: &mut Vec<u8>, ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        let bw = ctx.variable_map.get_variable("bombWhere").and_then(|v| match v {
            DfdlValue::String(s) => Some(s.clone()),
            _ => None,
        });
        let bh = ctx
            .variable_map
            .get_variable("bombHow")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| alloc::string::String::from("PE"));
        if let Some(ref w) = bw {
            if w == "write" {
                if bh.eq_ignore_ascii_case("RSDE") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Runtime Schema Definition Error: Bombed out at {}", w),
                    ));
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Bombed out at {}", w),
                    ));
                }
            }
        }
        Ok(())
    }
}

pub struct MockStlOk1;

impl Layer for MockStlOk1 {
    fn name(&self) -> &'static str {
        "stlOk1"
    }
    fn unparse_transform(&self, _buf: &mut Vec<u8>, _ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        Ok(())
    }
}

pub struct MockBoundaryMarkLayer;

impl Layer for MockBoundaryMarkLayer {
    fn name(&self) -> &'static str {
        "boundaryMark"
    }
    fn parse_wrap(&self, raw: &[u8], ctx: &mut LayerParseContext<'_>) -> DFDLResult<LayerParseInput> {
        let boundary_mark = ctx
            .variable_map
            .get_variable("boundaryMark")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| alloc::string::String::from("//"));
        let mark_bytes = boundary_mark.as_bytes();
        if let Some(pos) = raw.windows(mark_bytes.len()).position(|w| w == mark_bytes) {
            return Ok(LayerParseInput::InPlace {
                bit_limit: Some(pos.saturating_mul(8)),
                post_skip_bits: Some(mark_bytes.len().saturating_mul(8)),
            });
        }
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }
    fn unparse_transform(&self, buf: &mut Vec<u8>, ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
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

pub struct MockCheckDigitLayer;

impl Layer for MockCheckDigitLayer {
    fn name(&self) -> &'static str {
        "checkDigit"
    }
    fn parse_wrap(&self, raw: &[u8], ctx: &mut LayerParseContext<'_>) -> DFDLResult<LayerParseInput> {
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
        if raw.len() < layer_len {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Insufficient data for checkDigit layer: expected {} bytes", layer_len),
            ));
        }
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }
    fn unparse_transform(&self, _buf: &mut Vec<u8>, _ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        Ok(())
    }
}

pub struct MockIpv4Layer;

impl Layer for MockIpv4Layer {
    fn name(&self) -> &'static str {
        "IPv4Checksum"
    }
    fn parse_wrap(&self, raw: &[u8], _ctx: &mut LayerParseContext<'_>) -> DFDLResult<LayerParseInput> {
        if raw.len() < 20 {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                "Parse Error: Insufficient data for IPv4 layer",
            ));
        }
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }
    fn unparse_transform(&self, _buf: &mut Vec<u8>, _ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        Ok(())
    }
}

pub struct MockGzipLayer;

impl Layer for MockGzipLayer {
    fn name(&self) -> &'static str {
        "gzip"
    }
    fn unparse_transform(&self, _buf: &mut Vec<u8>, _ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        Ok(())
    }
}

pub struct MockBase64Layer;

impl Layer for MockBase64Layer {
    fn name(&self) -> &'static str {
        "base64_mime"
    }
    fn unparse_transform(&self, _buf: &mut Vec<u8>, _ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        Ok(())
    }
}

/// Test-only identity layer returning `LayerParseInput::Transformed` to exercise transformed sub-readers.
pub struct MockIdentityTransformedLayer;

impl Layer for MockIdentityTransformedLayer {
    fn name(&self) -> &'static str {
        "identityTransformed"
    }
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        Ok(LayerParseInput::Transformed {
            data: raw_bytes.to_vec(),
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(raw_bytes.len()),
            data_bit_limit: None,
        })
    }
    fn unparse_transform(&self, _buf: &mut Vec<u8>, _ctx: &mut LayerUnparseContext<'_>) -> DFDLResult<()> {
        Ok(())
    }
}
