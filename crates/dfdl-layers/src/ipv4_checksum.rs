//! RFC 791 IPv4 Header Checksum layer extension (`IPv4Checksum`).
//!
//! Computes the 16-bit one's complement sum of the 20-byte IPv4 header
//! and validates/injects it into the header stream and infoset variables.
//!
//! # Architecture Role
//!
//! `IPv4ChecksumLayer` implements the `dfdl-core` `Layer` trait for fixed
//! 20-byte (160-bit) IPv4 base headers. During parsing it operates zero-copy
//! via `LayerParseInput::InPlace`, leaving the underlying bitstream untouched
//! while publishing the computed 16-bit checksum into the DFDL `VariableMap`.
//! During unparsing it recalculates the checksum from the serialized 20-byte
//! header buffer, updates the DFDL variable, and patches bytes `10..12` in
//! big-endian network byte order.
//!
//! # Key Invariants
//!
//! - Input and output windows are fixed at 20 bytes (160 bits); IPv4 options
//!   beyond the base 20-byte header are not included in this layer's span.
//! - Byte offsets `10..12` (16-bit word index `5`) are always treated as zero
//!   during checksum summation, matching RFC 791 header checksum rules.
//! - Variable bindings support both the Apache Daffodil built-in namespace
//!   (`urn:org.apache.daffodil.layers.IPv4Checksum`) and the legacy Owl Cyber
//!   Defense namespace (`urn:owlcyberdefense.com:schema:dfdl:IPv4Checksum:ipv4cs`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — DFDL Variables
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Length and Layering Framing
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Built-in `IPv4Checksum` layer specification
//! - [RFC 791 (IPv4)](https://www.rfc-editor.org/rfc/rfc791) — Internet Protocol Header Checksum (§3.1)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
use dfdl_core::types::QName;

/// Computes the RFC 791 IPv4 header checksum over a 20-byte slice.
///
/// Sums the first ten 16-bit big-endian words (`bytes[0..20]`) using 32-bit
/// arithmetic, skipping word index `5` (byte offsets `10..12`, the header
/// checksum field itself) by treating it as `0x0000`. End-around carries
/// above bit 15 are folded back into the low 16 bits until none remain, and
/// the final 16-bit sum is bitwise-inverted (one's complement).
///
/// # Arguments
///
/// * `bytes` - Raw IPv4 header octets. Only the first 20 bytes (0-based
///   indices `0..20`) are examined; if fewer than 20 bytes are provided,
///   missing trailing bytes are safely zero-padded via checked indexing.
///
/// # Returns
///
/// The 16-bit RFC 791 one's complement checksum in host integer form (to be
/// serialized big-endian into offsets `10..12`).
///
/// # Normative References
///
/// - [RFC 791 (IPv4)](https://www.rfc-editor.org/rfc/rfc791) — Header Checksum definition (§3.1)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `IPv4Checksum` layer semantics
#[must_use]
pub fn compute_ipv4_checksum(bytes: &[u8]) -> u16 {
    // Accumulate 16-bit words in u32 so carries across all 10 words never overflow
    // (maximum possible intermediate sum is 10 * 0xFFFF = 0x9FFF6).
    let mut sum: u32 = 0;
    // Iterate over the 10 16-bit words comprising a standard 20-byte IPv4 header.
    for i in 0..10usize {
        let w = if i == 5 {
            // Checksum field itself at bytes 10-11 is treated as zero during calculation.
            0u16
        } else {
            // Compute 0-based byte offsets for big-endian word `i` without overflow.
            let idx0 = i.saturating_mul(2);
            let idx1 = idx0.saturating_add(1);
            // Fall back to 0x00 if `bytes` is shorter than 20 bytes to prevent panics.
            let b0 = bytes.get(idx0).copied().unwrap_or(0);
            let b1 = bytes.get(idx1).copied().unwrap_or(0);
            u16::from_be_bytes([b0, b1])
        };
        // Add the 16-bit word into the 32-bit running sum.
        sum = sum.saturating_add(w as u32);
    }
    // Fold any carry bits from the upper 16 bits back into the lower 16 bits
    // (RFC 791 end-around carry addition).
    while (sum >> 16) > 0 {
        sum = (sum & 0xffff).saturating_add(sum >> 16);
    }
    // Take the bitwise one's complement of the folded 16-bit sum.
    !(sum as u16)
}

/// Writes the computed 16-bit checksum into the `IPv4Checksum` layer output variable.
///
/// Resolves the target variable QName with Daffodil compatibility precedence:
/// uses the standard Apache Daffodil layer namespace unless it is absent from
/// `variable_map` while the legacy Owl Cyber Defense namespace is present.
///
/// # Arguments
///
/// * `variable_map` - Mutable DFDL variable environment for the active parse or
///   unparse scope.
/// * `chk` - Computed 16-bit RFC 791 header checksum stored as
///   `DfdlValue::UnsignedShort`.
/// * `is_parsing` - Direction flag (`true` during parse, `false` during unparse)
///   passed to `VariableMap::set_variable_validated` to enforce DFDL variable
///   lifecycle state rules.
///
/// # Errors
///
/// Returns a `DFDLError` if `set_variable_validated` rejects the write due to
/// missing variable declaration, incompatible type, or illegal re-assignment
/// in the current DFDL variable state.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) — DFDL Variables and `setVariable` lifecycle
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `IPv4Checksum` output variable convention
fn set_ipv4_checksum_var(
    variable_map: &mut VariableMap,
    chk: u16,
    is_parsing: bool,
) -> DFDLResult<()> {
    // Primary QName defined by Apache Daffodil's built-in IPv4Checksum layer.
    let daffodil_qname = QName::with_namespace(
        "urn:org.apache.daffodil.layers.IPv4Checksum",
        "IPv4Checksum",
        None,
    );
    // Legacy QName used by Owl Cyber Defense DFDL schemas prior to Daffodil integration.
    let owl_qname = QName::with_namespace(
        "urn:owlcyberdefense.com:schema:dfdl:IPv4Checksum:ipv4cs",
        "IPv4Checksum",
        None,
    );
    // Prefer the Daffodil URN unless only the Owl URN is declared in the schema's VariableMap.
    let target = if !variable_map.has_variable_qname(&daffodil_qname)
        && variable_map.has_variable_qname(&owl_qname)
    {
        owl_qname
    } else {
        daffodil_qname
    };
    // Commit the checksum value using validated variable assignment semantics.
    variable_map.set_variable_validated(&target, DfdlValue::UnsignedShort(chk), is_parsing)
}

/// Layer implementation for IPv4 header checksum calculation and validation.
///
/// Models a non-transforming parse window of 20 bytes (`160` bits) that exports
/// the computed RFC 791 checksum into the `IPv4Checksum` DFDL variable on parse,
/// and recomputes plus injects the big-endian checksum at byte offsets `10..12`
/// during unparse.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing and layer boundaries
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `IPv4Checksum` layer specification
/// - [RFC 791 (IPv4)](https://www.rfc-editor.org/rfc/rfc791) — IPv4 header layout and checksum
#[derive(Default)]
pub struct IPv4ChecksumLayer;

impl Layer for IPv4ChecksumLayer {
    /// Returns the canonical DFDL layer name (`"IPv4Checksum"`).
    ///
    /// Used by `LayerRegistry` and schema diagnostics to identify this layer.
    fn name(&self) -> &'static str {
        "IPv4Checksum"
    }

    /// Checks whether a schema's `dfdlx:layer` attribute refers to this layer.
    ///
    /// Strips any XML namespace prefix before the `:` separator and compares
    /// case-insensitively against `"ipv4checksum"` / `"IPv4Checksum"`.
    ///
    /// # Arguments
    ///
    /// * `name` - Prefixed or unprefixed layer identifier from the DFDL schema.
    ///
    /// # Returns
    ///
    /// `true` if the local name matches `IPv4Checksum` (ASCII case-insensitive).
    fn matches_name(&self, name: &str) -> bool {
        // Drop any XML namespace prefix (e.g., `tns:IPv4Checksum` -> `IPv4Checksum`).
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("ipv4checksum") || clean.eq_ignore_ascii_case("IPv4Checksum")
    }

    /// Declares the fixed 20-byte upper bound of the IPv4 base header layer.
    ///
    /// # Arguments
    ///
    /// * `_variable_map` - Active DFDL variables (unused; IPv4Checksum is fixed-size).
    ///
    /// # Returns
    ///
    /// `Some(20)` bytes (`160` bits), instructing the layer driver not to buffer
    /// beyond the 20-byte IPv4 header.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(20)
    }

    /// Validates the 20-byte IPv4 header slice, exports its checksum, and returns
    /// an in-place 160-bit parse window.
    ///
    /// Does not modify or copy the header bytes; instead, schemas read the
    /// computed checksum from the `IPv4Checksum` DFDL variable (e.g., in an
    /// assertion or `dfdl:inputValueCalc`).
    ///
    /// # Arguments
    ///
    /// * `raw_bytes` - Slice of available input octets starting at the layer boundary.
    /// * `ctx` - Parse context supplying mutable access to the active `VariableMap`.
    ///
    /// # Returns
    ///
    /// `LayerParseInput::InPlace` with `bit_limit: Some(160)` (20 bytes) and
    /// `post_skip_bits: None`.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse` if `raw_bytes.len() < 20`.
    /// - Any variable-assignment error propagated from `set_ipv4_checksum_var`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `IPv4Checksum` parse behavior
    /// - [RFC 791 (IPv4)](https://www.rfc-editor.org/rfc/rfc791) — 20-byte base IPv4 header format
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Fail with a DFDL parse error if fewer than 20 bytes remain for the base header.
        if raw_bytes.len() < 20 {
            let shortage_bits = 20usize.saturating_sub(raw_bytes.len()).saturating_mul(8);
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::InsufficientData,
                "Parse Error: Insufficient data for IPv4 layer (expected 20 bytes)",
            )
            .with_shortage_bits(shortage_bits));
        }

        // Compute the RFC 791 checksum over the 20-byte header and publish it to the variable map.
        let chk = compute_ipv4_checksum(raw_bytes.get(..20).unwrap_or(&[]));
        set_ipv4_checksum_var(ctx.variable_map, chk, true)?;

        // Parse child terms directly from the input stream within a 160-bit (20-byte) limit.
        Ok(LayerParseInput::InPlace {
            bit_limit: Some(160),
            post_skip_bits: None,
        })
    }

    /// Computes the IPv4 header checksum over the unparsed 20-byte buffer and writes
    /// it into offsets `10..12` in big-endian byte order.
    ///
    /// Also updates the `IPv4Checksum` DFDL variable with `is_parsing = false`.
    ///
    /// # Arguments
    ///
    /// * `buffer` - Mutable unparsed layer bytes; must contain at least 20 bytes.
    /// * `ctx` - Unparse context providing mutable access to the `VariableMap`.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the variable is updated and bytes `10` and `11` hold the
    /// big-endian checksum.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Unparse` if `buffer.len() < 20`.
    /// - Any variable-assignment error propagated from `set_ipv4_checksum_var`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — `IPv4Checksum` unparse behavior
    /// - [RFC 791 (IPv4)](https://www.rfc-editor.org/rfc/rfc791) — Header checksum field at octets 10..12
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Require at least the 20-byte base IPv4 header, symmetric with `parse_wrap` (`AUD-M13`).
        if buffer.len() < 20 {
            let msg = alloc::format!(
                "Unparse Error: IPv4Checksum layer requires at least 20 bytes, got {}",
                buffer.len()
            );
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::LayerError, &msg));
        }
        // Calculate the checksum from the 20-byte header (bytes 10..12 are ignored) and store it.
        let chk = compute_ipv4_checksum(buffer.get(..20).unwrap_or(&[]));
        set_ipv4_checksum_var(ctx.variable_map, chk, false)?;

        // Inject the 16-bit big-endian checksum into IPv4 header byte offsets 10 and 11.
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

/// Unit tests covering RFC 791 checksum computation, dual-URN variable binding,
/// and unparse short-buffer error handling.
#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::value::DfdlSimpleType;

    /// Verifies that `IPv4ChecksumLayer::parse_wrap` binds the computed checksum
    /// for both the Daffodil URN and the Owl Cyber Defense URN, and that
    /// `unparse_transform` rejects buffers shorter than 20 bytes with
    /// `DFDLErrorKind::Unparse`.
    #[test]
    fn test_ipv4_checksum_layer_supports_both_daffodil_and_owl_urns() {
        // Arrange: standard 20-byte IPv4 header sample with checksum bytes 10..12 zeroed.
        let sample = [
            0x45u8, 0x00, 0x00, 0x3c, 0x1c, 0x46, 0x40, 0x00, 0x40, 0x06, 0x00, 0x00, 0xac, 0x10,
            0x0a, 0x63, 0xac, 0x10, 0x0a, 0x0c,
        ];
        let expected_chk = compute_ipv4_checksum(&sample);
        let layer = IPv4ChecksumLayer;

        // Act & Assert (parse): verify variable population under both supported namespace URNs.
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

        // Act & Assert (unparse): reject a 10-byte (80-bit) buffer as an unparse error.
        let mut u_vars = VariableMap::new();
        let u_qn = QName::with_namespace(
            "urn:org.apache.daffodil.layers.IPv4Checksum",
            "IPv4Checksum",
            None,
        );
        u_vars.define_variable(u_qn, DfdlSimpleType::UnsignedShort, None);
        let mut u_ctx_short = LayerUnparseContext {
            variable_map: &mut u_vars,
            bit_length: 80,
        };
        let mut short_buf = alloc::vec![0u8; 10];
        assert!(matches!(
            layer.unparse_transform(&mut short_buf, &mut u_ctx_short),
            Err(ref e) if e.kind == DFDLErrorKind::Unparse
        ));
        // Act & Assert (unparse): accept buffers >= 20 bytes symmetrically with `parse_wrap`
        // (`AUD-M13`), computing the checksum over bytes `..20`.
        let mut long_buf = alloc::vec![0u8; 21];
        if let Some(hdr) = long_buf.get_mut(..20) {
            hdr.copy_from_slice(&sample);
        }
        if let Some(tail) = long_buf.get_mut(20) {
            *tail = 0xEE;
        }
        assert!(layer
            .unparse_transform(&mut long_buf, &mut u_ctx_short)
            .is_ok());
        assert_eq!(
            long_buf.get(10..12),
            Some(expected_chk.to_be_bytes().as_slice())
        );
        assert_eq!(long_buf.get(20), Some(&0xEE));
    }
}
