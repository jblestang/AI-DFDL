//! Boundary mark layer extension (`boundaryMark`).
//!
//! Delimits variable-length bitstreams using an explicit boundary marker string
//! without consuming or retaining trailing delimiters in the infoset.
//!
//! # Architecture Role
//!
//! `BoundaryMarkLayer` implements `dfdl_core::kernel::layer::Layer` using in-place framing
//! (`LayerParseInput::InPlace`) on parse and trailing marker appending on unparse. It relies on
//! the DFDL variables `boundaryMark` (required non-empty string) and `layerEncoding` (optional
//! encoding name, defaulting to UTF-8).
//!
//! # Key Invariants
//!
//! - `boundaryMark` must be present as a non-empty `DfdlValue::String` and encode to at least
//!   one byte under `layerEncoding`; otherwise a `DFDLErrorKind::SchemaDefinition` error is raised.
//! - `layerEncoding` must be a `DfdlValue::String` naming a byte-oriented encoding (absent/blank
//!   defaults to UTF-8); non-string values and sub-byte encodings fail with `SchemaDefinition`.
//! - Parsing scans the input stream at `code_unit_bytes` alignment (`2` for UTF-16BE/LE, `4` for
//!   UTF-32BE/LE, `1` for single-byte/UTF-8 encodings) so a multi-byte sequence cannot match across
//!   character code-unit boundaries.
//! - On match at byte offset `offset`, `bit_limit` restricts the inner sequence to `offset * 8`
//!   bits and `post_skip_bits` skips the `mark_bytes.len() * 8` delimiter bits afterward.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding and Character Sets)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Layering)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Length Properties)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Extracts `boundaryMark` and optional `layerEncoding` from `variable_map`, returning
/// `(mark_bytes, code_unit_bytes)`.
///
/// Encodes the boundary marker string into raw bytes according to `layerEncoding` (defaulting to
/// UTF-8) and determines the minimum byte-step alignment (`code_unit_bytes`) required to scan
/// encoded streams without splitting multi-byte code units.
///
/// # Arguments
///
/// - `variable_map`: Active DFDL `VariableMap` for the current layer sequence scope.
///
/// # Returns
///
/// `Ok((mark_bytes, code_unit_bytes))` where `mark_bytes` is guaranteed non-empty and
/// `code_unit_bytes` is `1`, `2`, or `4`.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` if `boundaryMark` is missing, not a string, empty,
///   encodes to 0 bytes, or if `layerEncoding` names an unrecognized encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
fn resolve_boundary_mark_bytes(
    variable_map: &VariableMap,
    is_parsing: bool,
) -> DFDLResult<(Vec<u8>, usize)> {
    // Require a validated non-empty string value for the `boundaryMark` DFDL layer variable.
    let mark_val = variable_map.read_variable_opt("boundaryMark", is_parsing)?;
    let mark = match mark_val.as_ref() {
        Some(DfdlValue::String(s)) if !s.is_empty() => s.as_str(),
        _ => {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: boundaryMark layer requires non-empty boundaryMark variable",
            ));
        }
    };
    // Resolve optional `layerEncoding`, defaulting to UTF-8 when absent or blank,
    // and rejecting non-string values cleanly.
    let enc_val = variable_map.read_variable_opt("layerEncoding", is_parsing)?;
    let enc = match enc_val.as_ref() {
        Some(DfdlValue::String(enc_name)) if !enc_name.trim().is_empty() => {
            EncodingKind::try_parse_name(enc_name).ok_or_else(|| {
                DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: Unknown layerEncoding '{}' for boundaryMark layer",
                        enc_name
                    ),
                )
            })?
        }
        Some(DfdlValue::String(_)) | None => EncodingKind::Utf8,
        Some(_) => {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: layerEncoding for boundaryMark layer must be a string",
            ));
        }
    };
    // Align scan stride to the fixed code-unit width; sub-byte encodings are unsupported.
    let code_unit_bytes = enc.code_unit_bytes().ok_or_else(|| {
        DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: boundaryMark layer does not support sub-byte layerEncoding",
        )
    })?;
    // Reject boundaryMark characters unrepresentable in `layerEncoding` instead of lossy `'?'` substitution (`AUD-14`).
    if let Some(ch) = dfdl_core::encoding::find_unmappable_char(mark, enc) {
        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
            &alloc::format!(
                "Schema Definition Error: boundaryMark character '{}' (U+{:04X}) cannot be encoded in layerEncoding '{}'",
                ch, ch as u32, enc
            ),
        ));
    }
    // Encode the delimiter string to wire bytes and guard against zero-length encodings.
    let bytes = dfdl_core::encoding::try_encode_text_string(mark, enc)?;
    if bytes.is_empty() {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: boundaryMark encoded to 0 bytes",
        ));
    }
    Ok((bytes, code_unit_bytes))
}

/// Layer implementation for stream limiting by explicit boundary mark (`boundaryMark`).
///
/// Registered in `dfdl_core::kernel::layer::LayerRegistry` to frame DFDL `dfdlx:layer`
/// sequences delimited by an explicit string marker.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct BoundaryMarkLayer;

impl Layer for BoundaryMarkLayer {
    /// Returns the canonical layer name `"boundaryMark"`.
    fn name(&self) -> &'static str {
        "boundaryMark"
    }

    /// Matches `"boundaryMark"` case-insensitively after stripping any XML namespace prefix.
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional QName prefix (e.g. "dfdlx:boundaryMark" -> "boundaryMark").
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("boundarymark")
    }

    /// Locates the first `code_unit_bytes`-aligned occurrence of `boundaryMark` in `raw_bytes`.
    ///
    /// Returns `LayerParseInput::InPlace` with `bit_limit` set to the bit offset immediately before
    /// the marker and `post_skip_bits` set to the marker's bit length so the delimiter is skipped
    /// after parsing the bounded inner sequence.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition` if `boundaryMark` or `layerEncoding` is invalid.
    /// - `DFDLErrorKind::Parse` if the encoded boundary marker does not appear in `raw_bytes`.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let (mark_bytes, code_unit_bytes) = resolve_boundary_mark_bytes(ctx.variable_map, true)?;

        // Scan raw_bytes in code_unit_bytes increments until the encoded delimiter matches.
        let mut offset = 0usize;
        while offset.saturating_add(mark_bytes.len()) <= raw_bytes.len() {
            if raw_bytes.get(offset..offset.saturating_add(mark_bytes.len()))
                == Some(mark_bytes.as_slice())
            {
                // Limit inner sequence to [0..offset*8) bits and skip the marker bits afterward.
                let bit_limit = offset.checked_mul(8).ok_or_else(|| {
                    DFDLError::limit_static(
                        dfdl_core::LimitKind::SkipLength,
                        "Implementation Limit: boundaryMark bit limit overflow",
                    )
                })?;
                let post_skip_bits = mark_bytes.len().checked_mul(8).ok_or_else(|| {
                    DFDLError::limit_static(
                        dfdl_core::LimitKind::SkipLength,
                        "Implementation Limit: boundaryMark skip bit length overflow",
                    )
                })?;
                return Ok(LayerParseInput::InPlace {
                    bit_limit: Some(bit_limit),
                    post_skip_bits: Some(post_skip_bits),
                });
            }
            offset = offset.saturating_add(code_unit_bytes);
        }

        // Fail if the input stream ends before encountering the expected boundary mark.
        Err(DFDLError::parse_static(
            dfdl_core::ParseKind::DelimiterMismatch,
            "Parse Error: Expected boundaryMark delimiter not found in input stream",
        ))
    }

    /// Appends the encoded `boundaryMark` bytes to the end of the unparsed `buffer`.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition` if `boundaryMark` or `layerEncoding` is invalid.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Resolve delimiter bytes and reject payloads that already contain the boundary mark
        // (which would otherwise truncate prematurely on re-parse).
        let (mark_bytes, code_unit_bytes) = resolve_boundary_mark_bytes(ctx.variable_map, false)?;
        if !buffer.len().is_multiple_of(code_unit_bytes) {
            return Err(DFDLError::unparse_static(dfdl_core::UnparseKind::DelimiterConflict,
                "Unparse Error: boundaryMark payload length is not aligned to layerEncoding code unit width",
            ));
        }
        let mut offset = 0usize;
        while offset.saturating_add(mark_bytes.len()) <= buffer.len() {
            if buffer.get(offset..offset.saturating_add(mark_bytes.len()))
                == Some(mark_bytes.as_slice())
            {
                return Err(DFDLError::unparse_static(
                    dfdl_core::UnparseKind::DelimiterConflict,
                    "Unparse Error: boundaryMark payload contains the boundaryMark delimiter",
                ));
            }
            offset = offset.saturating_add(code_unit_bytes);
        }
        buffer.try_reserve(mark_bytes.len()).map_err(|_| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::OutOfMemory,
                "Implementation Limit: Memory allocation failed appending boundaryMark",
            )
        })?;
        buffer.extend_from_slice(&mark_bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::value::DfdlSimpleType;
    use dfdl_core::types::QName;

    /// Regression test for `AUD-009`: reject boundaryMark embedded in unparse payload.
    #[test]
    fn test_aud009_boundary_mark_unparse_rejects_embedded_mark() {
        let layer = BoundaryMarkLayer;
        let mut vars = VariableMap::new();
        vars.define_variable(
            QName::local("boundaryMark"),
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("END"))),
        );
        let mut u_ctx = LayerUnparseContext {
            variable_map: &mut vars,
            bit_length: 0,
        };
        let mut buf = b"helloENDworld".to_vec();
        assert!(matches!(
            layer.unparse_transform(&mut buf, &mut u_ctx),
            Err(ref e) if e.kind == DFDLErrorKind::Unparse
        ));
    }

    /// Verifies `boundaryMark` rejects unmappable characters under `layerEncoding="US-ASCII"`
    /// instead of silently substituting `'?'` (`AUD-14`).
    #[test]
    fn test_aud14_boundary_mark_rejects_unmappable_char() {
        let mut vars = VariableMap::new();
        vars.define_variable(
            QName::local("boundaryMark"),
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("é"))),
        );
        vars.define_variable(
            QName::local("layerEncoding"),
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("US-ASCII"))),
        );
        let err = resolve_boundary_mark_bytes(&vars, true);
        assert!(matches!(
            err,
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));
    }
}
