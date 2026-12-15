//! RFC 791 IPv4 Header Checksum layer extension (`IPv4Checksum`).
//!
//! Computes the 16-bit one's complement sum of the 20-byte IPv4 header
//! and validates/injects it into the header stream and infoset variables.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/), [RFC 791 (IPv4)](https://www.rfc-editor.org/rfc/rfc791).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
use dfdl_core::types::QName;

/// Computes the RFC 791 IPv4 header checksum over a 20-byte slice.
#[must_use]
pub fn compute_ipv4_checksum(bytes: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    for i in 0..10usize {
        let w = if i == 5 {
            // Checksum field itself at bytes 10-11 is treated as zero during calculation.
            0u16
        } else {
            let idx0 = i.saturating_mul(2);
            let idx1 = idx0.saturating_add(1);
            let b0 = bytes.get(idx0).copied().unwrap_or(0);
            let b1 = bytes.get(idx1).copied().unwrap_or(0);
            u16::from_be_bytes([b0, b1])
        };
        sum = sum.saturating_add(w as u32);
    }
    while (sum >> 16) > 0 {
        sum = (sum & 0xffff).saturating_add(sum >> 16);
    }
    !(sum as u16)
}

fn set_ipv4_checksum_var(
    variable_map: &mut VariableMap,
    chk: u16,
    is_parsing: bool,
) -> DFDLResult<()> {
    let daffodil_qname = QName::with_namespace(
        "urn:org.apache.daffodil.layers.IPv4Checksum",
        "IPv4Checksum",
        None,
    );
    let owl_qname = QName::with_namespace(
        "urn:owlcyberdefense.com:schema:dfdl:IPv4Checksum:ipv4cs",
        "IPv4Checksum",
        None,
    );
    let target = if variable_map.get_variable_qname(&daffodil_qname).is_none()
        && variable_map.get_variable_qname(&owl_qname).is_some()
    {
        owl_qname
    } else {
        daffodil_qname
    };
    variable_map.set_variable_validated(&target, DfdlValue::UnsignedShort(chk), is_parsing)
}

/// Layer implementation for IPv4 header checksum calculation and validation.
#[derive(Default)]
pub struct IPv4ChecksumLayer;

impl Layer for IPv4ChecksumLayer {
    fn name(&self) -> &'static str {
        "IPv4Checksum"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("ipv4checksum")
            || clean.eq_ignore_ascii_case("IPv4Checksum")
    }

    fn max_input_bytes(&self, _variable_map: &dfdl_core::expr::variables::VariableMap) -> Option<usize> {
        Some(20)
    }

    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        if raw_bytes.len() < 20 {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                "Parse Error: Insufficient data for IPv4 layer (expected 20 bytes)",
            ));
        }

        let chk = compute_ipv4_checksum(raw_bytes.get(..20).unwrap_or(&[]));
        set_ipv4_checksum_var(ctx.variable_map, chk, true)?;

        Ok(LayerParseInput::InPlace {
            bit_limit: Some(160),
            post_skip_bits: None,
        })
    }

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        if buffer.len() < 20 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: IPv4Checksum layer requires at least 20 bytes",
            ));
        }
        let chk = compute_ipv4_checksum(buffer.get(..20).unwrap_or(&[]));
        set_ipv4_checksum_var(ctx.variable_map, chk, false)?;

        let be_bytes = chk.to_be_bytes();
        if let Some(b10) = buffer.get_mut(10) {
            *b10 = *be_bytes.first().unwrap_or(&0);
        }
        if let Some(b11) = buffer.get_mut(11) {
            *b11 = *be_bytes.get(1).unwrap_or(&0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::infoset::value::DfdlSimpleType;

    #[test]
    fn test_ipv4_checksum_layer_supports_both_daffodil_and_owl_urns() {
        let sample = [
            0x45u8, 0x00, 0x00, 0x3c, 0x1c, 0x46, 0x40, 0x00, 0x40, 0x06,
            0x00, 0x00, 0xac, 0x10, 0x0a, 0x63, 0xac, 0x10, 0x0a, 0x0c,
        ];
        let expected_chk = compute_ipv4_checksum(&sample);
        let layer = IPv4ChecksumLayer;

        for ns in [
            "urn:org.apache.daffodil.layers.IPv4Checksum",
            "urn:owlcyberdefense.com:schema:dfdl:IPv4Checksum:ipv4cs",
        ] {
            let mut vmap = VariableMap::new();
            let qn = QName::with_namespace(ns, "IPv4Checksum", None);
            vmap.define_variable(qn.clone(), DfdlSimpleType::UnsignedShort, None);
            let mut ctx = LayerParseContext {
                variable_map: &mut vmap,
                bit_limit: None,
                current_position: 0,
            };
            assert!(layer.parse_wrap(&sample, &mut ctx).is_ok());
            assert_eq!(
                vmap.get_variable_qname(&qn),
                Some(&DfdlValue::UnsignedShort(expected_chk))
            );
        }

        let mut u_vars = VariableMap::new();
        let mut u_ctx_short = LayerUnparseContext {
            variable_map: &mut u_vars,
            bit_length: 80,
        };
        let mut short_buf = alloc::vec![0u8; 10];
        assert!(matches!(
            layer.unparse_transform(&mut short_buf, &mut u_ctx_short),
            Err(ref e) if e.kind == DFDLErrorKind::Unparse
        ));
    }
}
