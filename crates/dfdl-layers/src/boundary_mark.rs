//! Boundary mark layer extension (`boundaryMark`).
//!
//! Delimits variable-length bitstreams using an explicit boundary marker string
//! without consuming or retaining trailing delimiters in the infoset.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::encoding::{encode_text_string, EncodingKind};
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Extracts `boundaryMark` and optional `layerEncoding`, returning `(mark_bytes, code_unit_bytes)`.
fn resolve_boundary_mark_bytes(variable_map: &VariableMap) -> DFDLResult<(Vec<u8>, usize)> {
    let mark = match variable_map.get_variable("boundaryMark") {
        Some(DfdlValue::String(s)) if !s.is_empty() => s.as_str(),
        _ => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: boundaryMark layer requires non-empty boundaryMark variable",
            ));
        }
    };
    let enc = match variable_map.get_variable("layerEncoding") {
        Some(DfdlValue::String(enc_name)) if !enc_name.trim().is_empty() => {
            EncodingKind::try_parse_name(enc_name).ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Unknown layerEncoding '{}' for boundaryMark layer",
                        enc_name
                    ),
                )
            })?
        }
        _ => EncodingKind::Utf8,
    };
    let code_unit_bytes = match enc {
        EncodingKind::Utf16Be | EncodingKind::Utf16Le => 2,
        EncodingKind::Utf32Be | EncodingKind::Utf32Le => 4,
        _ => 1,
    };
    let bytes = encode_text_string(mark, &enc);
    if bytes.is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: boundaryMark encoded to 0 bytes",
        ));
    }
    Ok((bytes, code_unit_bytes))
}

/// Layer implementation for stream limiting by explicit boundary mark.
#[derive(Default)]
pub struct BoundaryMarkLayer;

impl Layer for BoundaryMarkLayer {
    fn name(&self) -> &'static str {
        "boundaryMark"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("boundarymark")
    }

    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let (mark_bytes, code_unit_bytes) = resolve_boundary_mark_bytes(ctx.variable_map)?;

        let mut offset = 0usize;
        while offset.saturating_add(mark_bytes.len()) <= raw_bytes.len() {
            if raw_bytes.get(offset..offset.saturating_add(mark_bytes.len()))
                == Some(mark_bytes.as_slice())
            {
                return Ok(LayerParseInput::InPlace {
                    bit_limit: Some(offset.saturating_mul(8)),
                    post_skip_bits: Some(mark_bytes.len().saturating_mul(8)),
                });
            }
            offset = offset.saturating_add(code_unit_bytes);
        }

        Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Expected boundaryMark delimiter not found in input stream",
        ))
    }

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        let (mark_bytes, _) = resolve_boundary_mark_bytes(ctx.variable_map)?;
        buffer.extend_from_slice(&mark_bytes);
        Ok(())
    }
}
