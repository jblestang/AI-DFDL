//! Fixed-length framing layer extension (`fixedLength`).
//!
//! Constrains parsing to an exact byte length given by the `fixedLength` layer
//! variable, and pads or validates buffered output length during unparsing.
//!
//! # Architecture Role
//!
//! `FixedLengthLayer` implements `dfdl_core::kernel::layer::Layer` as an
//! in-place framing layer (`LayerParseInput::InPlace`) rather than copying the
//! payload stream. During parsing it sets `bit_limit` to `fixedLength * 8` bits;
//! during unparsing it enforces the same byte budget on the serialized sequence
//! buffer and right-pads shorter outputs with zero bytes (`0u8`).
//!
//! # Key Invariants
//!
//! - **Mandatory non-negative integer variable**: `fixedLength` must be bound
//!   in `VariableMap` to a signed or unsigned integer `DfdlValue` with value
//!   `>= 0` that fits in `usize`.
//! - **Overflow & OOM guards**: parse checks `fixed_len.checked_mul(8)` before
//!   constructing `bit_limit`; unparse caps `fixed_len` at `MAX_FIXED_LAYER_LEN`
//!   (64 MiB) and reserves padding capacity via `try_reserve`.
//! - **Length enforcement**: shorter input on parse raises
//!   `DFDLErrorKind::Parse`; longer output on unparse raises
//!   `DFDLErrorKind::Unparse`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Reads and validates the `fixedLength` DFDL variable as a byte count.
///
/// Supports all signed and unsigned integer `DfdlValue` variants (`Byte`,
/// `Short`, `Int`, `Long`, `UnsignedByte`, `UnsignedShort`, `UnsignedInt`,
/// `UnsignedLong`), widening to `i128` for uniform non-negativity checking
/// Converts a `DfdlValue` to a non-negative `fixedLength` byte count.
fn parse_fixed_length_value(val: &DfdlValue) -> DFDLResult<usize> {
    // Widen all integer variants into `i128` for a single signed range check.
    let n_i128: i128 = match val {
        DfdlValue::Byte(v) => i128::from(*v),
        DfdlValue::Short(v) => i128::from(*v),
        DfdlValue::Int(v) => i128::from(*v),
        DfdlValue::Long(v) => i128::from(*v),
        DfdlValue::UnsignedByte(v) => i128::from(*v),
        DfdlValue::UnsignedShort(v) => i128::from(*v),
        DfdlValue::UnsignedInt(v) => i128::from(*v),
        DfdlValue::UnsignedLong(v) => i128::from(*v),
        other => {
            // Non-integer types (strings, floats, etc.) violate schema expectations.
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::IncompatiblePropertyForType,
                &alloc::format!(
                    "Schema Definition Error: fixedLength variable must be an integer, got {:?}",
                    other
                ),
            ));
        }
    };
    // Reject negative byte lengths as schema definition errors.
    if n_i128 < 0 {
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &alloc::format!(
                "Schema Definition Error: fixedLength variable cannot be negative ({})",
                n_i128
            ),
        ));
    }
    // Guard against `u64` values exceeding 32-bit `usize::MAX` on 32-bit targets.
    usize::try_from(n_i128).map_err(|_| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::SchemaBytes,
            "Implementation Limit: fixedLength exceeds addressable size",
        )
    })
}

/// Reads and validates the mandatory `fixedLength` variable without leaking `primitive_default`.
fn read_fixed_length_var(variable_map: &VariableMap, is_parsing: bool) -> DFDLResult<usize> {
    let val = variable_map
        .read_variable_opt("fixedLength", is_parsing)?
        .ok_or_else(|| {
            DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyRange,
                "Schema Definition Error: fixedLength layer requires 'fixedLength' variable to be defined",
            )
        })?;
    parse_fixed_length_value(&val)
}

/// Layer implementation that bounds a child term to an explicit `fixedLength` byte count.
///
/// Enforces exact-width framing in place during parsing and right-pads shorter
/// sequence output with `0u8` bytes during unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct FixedLengthLayer;

impl Layer for FixedLengthLayer {
    /// Returns the canonical Daffodil layer name (`"fixedLength"`).
    fn name(&self) -> &'static str {
        "fixedLength"
    }

    /// Matches `"fixedLength"` (with or without an XML namespace prefix) case-insensitively.
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional XML namespace prefix before comparing local names.
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("fixedlength")
    }

    /// Hints the runtime to read at most `fixedLength` bytes before `parse_wrap`.
    ///
    /// Returns `None` if `fixedLength` is unset or invalid so `parse_wrap` can
    /// surface the diagnostic `SchemaDefinition` or `ImplementationLimit` error.
    fn max_input_bytes(&self, variable_map: &VariableMap) -> Option<usize> {
        variable_map
            .peek_variable_defined("fixedLength")
            .and_then(|v| parse_fixed_length_value(v).ok())
    }

    /// Validates available input bytes and returns an in-place bit limit.
    ///
    /// Reads `fixedLength`, checks that `raw_bytes` holds at least `fixed_len`
    /// bytes, computes `fixed_len * 8` with overflow protection, and returns
    /// `LayerParseInput::InPlace` with `post_skip_bits: None`.
    ///
    /// # Errors
    ///
    /// - Propagates `SchemaDefinition` / `ImplementationLimit` from
    ///   `read_fixed_length_var`.
    /// - Returns `DFDLErrorKind::Parse` when `raw_bytes.len() < fixed_len`.
    /// - Returns `DFDLErrorKind::ImplementationLimit` if `fixed_len * 8`
    ///   overflows `usize`.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let fixed_len = read_fixed_length_var(ctx.variable_map, true)?;
        if fixed_len > crate::MAX_LAYER_BUFFER_LEN {
            return Err(DFDLError::limit(
                dfdl_core::LimitKind::LayerBufferLen,
                &alloc::format!(
                    "Implementation Limit: fixedLength {} exceeds maximum layer buffer size ({})",
                    fixed_len,
                    crate::MAX_LAYER_BUFFER_LEN
                ),
            ));
        }
        // Ensure the physical stream provides the full fixed-length frame.
        if raw_bytes.len() < fixed_len {
            let shortage_bits = fixed_len.saturating_sub(raw_bytes.len()).saturating_mul(8);
            let msg = alloc::format!(
                "Parse Error: Insufficient data for fixedLength layer (expected {} byte(s), found {})",
                fixed_len,
                raw_bytes.len()
            );
            return Err(
                DFDLError::parse(dfdl_core::ParseKind::InsufficientData, &msg)
                    .with_shortage_bits(shortage_bits),
            );
        }
        // Convert byte count to bits safely before applying the reader bit limit.
        let bit_limit = fixed_len.checked_mul(8).ok_or_else(|| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::LayerBufferLen,
                "Implementation Limit: fixedLength bit limit overflow",
            )
        })?;
        // Frame the inner sequence in place without allocating a transformed buffer.
        Ok(LayerParseInput::InPlace {
            bit_limit: Some(bit_limit),
            post_skip_bits: None,
        })
    }

    /// Validates unparsed output length and zero-pads short buffers to `fixedLength`.
    ///
    /// Enforces `MAX_FIXED_LAYER_LEN` (64 MiB), rejects buffers exceeding
    /// `fixed_len`, and appends `0u8` padding bytes via fallible `try_reserve`
    /// when `buffer.len() < fixed_len`.
    ///
    /// # Errors
    ///
    /// - Propagates `SchemaDefinition` / `ImplementationLimit` from
    ///   `read_fixed_length_var`.
    /// - Returns `DFDLErrorKind::ImplementationLimit` if `fixed_len` exceeds
    ///   `MAX_FIXED_LAYER_LEN` or padding reservation fails.
    /// - Returns `DFDLErrorKind::Unparse` if `buffer.len() > fixed_len`.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        let fixed_len = read_fixed_length_var(ctx.variable_map, false)?;
        /// Maximum padding buffer size allowed for a single `fixedLength` layer unparse (64 MiB).
        const MAX_FIXED_LAYER_LEN: usize = 64 * 1024 * 1024;
        // Guard against unbounded memory allocation from huge schema-supplied lengths.
        if fixed_len > MAX_FIXED_LAYER_LEN {
            let msg = alloc::format!(
                "Implementation Limit: fixedLength {} exceeds maximum layer buffer size ({MAX_FIXED_LAYER_LEN})",
                fixed_len
            );
            return Err(DFDLError::limit(dfdl_core::LimitKind::OutOfMemory, &msg));
        }
        // Fail if the inner sequence emitted more bytes than the fixed frame allows.
        if buffer.len() > fixed_len {
            let msg = alloc::format!(
                "Unparse Error: Output length {} exceeds fixedLength layer length {}",
                buffer.len(),
                fixed_len
            );
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::LayerError, &msg));
        }
        // Right-pad shorter unparsed output with NUL bytes to fill the frame.
        if buffer.len() < fixed_len {
            let additional = fixed_len.saturating_sub(buffer.len());
            // Reserve fallibly before resizing to keep #![no_std] allocations safe.
            buffer.try_reserve(additional).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: Memory allocation failed for fixedLength layer",
                )
            })?;
            buffer.resize(fixed_len, 0u8);
        }
        Ok(())
    }
}

/// Unit tests for [`FixedLengthLayer`] parse framing and unparse zero-padding.
#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::value::DfdlSimpleType;
    use dfdl_core::types::QName;

    /// Verifies parse bit-limit framing, short-input parse errors, unparse
    /// NUL zero-padding, and oversize unparse rejection for `fixedLength = 4`.
    #[test]
    fn test_fixed_length_layer_parse_and_unparse() {
        // Arrange: configure `fixedLength = 4` (32 bits) in a fresh variable map.
        let layer = FixedLengthLayer;
        let mut vars = VariableMap::new();
        vars.define_variable(
            QName::local("fixedLength"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(4)),
        );

        // Act & Assert (parse): 6 input bytes satisfy 4-byte framing with 32-bit limit;
        // 3 input bytes fail with `DFDLErrorKind::Parse`.
        let mut p_ctx = LayerParseContext {
            variable_map: &mut vars,
            bit_limit: None,
            current_position: 0,
        };
        assert!(matches!(
            layer.parse_wrap(b"abcdef", &mut p_ctx),
            Ok(LayerParseInput::InPlace {
                bit_limit: Some(32),
                post_skip_bits: None,
            })
        ));
        assert!(matches!(
            layer.parse_wrap(b"abc", &mut p_ctx),
            Err(ref e) if e.kind == DFDLErrorKind::Parse
        ));

        // Act & Assert (unparse): 2-byte buffer pads with two NULs (`"ab\0\0"`);
        // 5-byte buffer exceeds 4 bytes and fails with `DFDLErrorKind::Unparse`.
        let mut u_ctx = LayerUnparseContext {
            variable_map: &mut vars,
            bit_length: 16,
        };
        let mut buf = alloc::vec![b'a', b'b'];
        assert!(layer.unparse_transform(&mut buf, &mut u_ctx).is_ok());
        assert_eq!(buf, b"ab\0\0");

        let mut over = alloc::vec![1u8; 5];
        assert!(matches!(
            layer.unparse_transform(&mut over, &mut u_ctx),
            Err(ref e) if e.kind == DFDLErrorKind::Unparse
        ));
    }

    /// Regression test for `AUD-009`: declared-but-undefined `fixedLength` variable must
    /// fail with `SchemaDefinition` instead of leaking `primitive_default = 0`.
    #[test]
    fn test_aud009_fixed_length_undefined_variable_errors() {
        let layer = FixedLengthLayer;
        let mut vars = VariableMap::new();
        vars.define_variable(QName::local("fixedLength"), DfdlSimpleType::Int, None);
        assert!(layer.max_input_bytes(&vars).is_none());
        let mut p_ctx = LayerParseContext {
            variable_map: &mut vars,
            bit_limit: None,
            current_position: 0,
        };
        assert!(matches!(
            layer.parse_wrap(b"abc", &mut p_ctx),
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));
    }
}
