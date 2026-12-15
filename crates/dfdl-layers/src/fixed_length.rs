//! Fixed-length framing layer extension (`fixedLength`).
//!
//! Constrains parsing to an exact byte length given by the `fixedLength` layer
//! variable, and pads or validates buffered output length during unparsing.
//!
//! Normative reference: [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

fn read_fixed_length_var(variable_map: &VariableMap) -> DFDLResult<usize> {
    let val = variable_map.get_variable("fixedLength").ok_or_else(|| {
        DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: fixedLength layer requires 'fixedLength' variable to be defined",
        )
    })?;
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
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: fixedLength variable must be an integer, got {:?}",
                    other
                ),
            ));
        }
    };
    if n_i128 < 0 {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: fixedLength variable cannot be negative ({})",
                n_i128
            ),
        ));
    }
    usize::try_from(n_i128).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: fixedLength exceeds addressable size",
        )
    })
}

/// Layer implementation that bounds a child term to an explicit `fixedLength` byte count.
#[derive(Default)]
pub struct FixedLengthLayer;

impl Layer for FixedLengthLayer {
    fn name(&self) -> &'static str {
        "fixedLength"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("fixedlength")
    }

    fn max_input_bytes(&self, variable_map: &VariableMap) -> Option<usize> {
        read_fixed_length_var(variable_map).ok()
    }

    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let fixed_len = read_fixed_length_var(ctx.variable_map)?;
        if raw_bytes.len() < fixed_len {
            let msg = alloc::format!(
                "Parse Error: Insufficient data for fixedLength layer (expected {} byte(s), found {})",
                fixed_len,
                raw_bytes.len()
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }
        let bit_limit = fixed_len.checked_mul(8).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: fixedLength bit limit overflow",
            )
        })?;
        Ok(LayerParseInput::InPlace {
            bit_limit: Some(bit_limit),
            post_skip_bits: None,
        })
    }

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        let fixed_len = read_fixed_length_var(ctx.variable_map)?;
        /// Maximum padding buffer size allowed for a single `fixedLength` layer unparse (64 MiB).
        const MAX_FIXED_LAYER_LEN: usize = 64 * 1024 * 1024;
        if fixed_len > MAX_FIXED_LAYER_LEN {
            let msg = alloc::format!(
                "Implementation Limit: fixedLength {} exceeds maximum layer buffer size ({MAX_FIXED_LAYER_LEN})",
                fixed_len
            );
            return Err(DFDLError::new(DFDLErrorKind::ImplementationLimit, &msg));
        }
        if buffer.len() > fixed_len {
            let msg = alloc::format!(
                "Unparse Error: Output length {} exceeds fixedLength layer length {}",
                buffer.len(),
                fixed_len
            );
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        }
        if buffer.len() < fixed_len {
            let additional = fixed_len.saturating_sub(buffer.len());
            buffer.try_reserve(additional).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: Memory allocation failed for fixedLength layer",
                )
            })?;
            buffer.resize(fixed_len, 0u8);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::infoset::value::DfdlSimpleType;
    use dfdl_core::types::QName;

    #[test]
    fn test_fixed_length_layer_parse_and_unparse() {
        let layer = FixedLengthLayer;
        let mut vars = VariableMap::new();
        vars.define_variable(
            QName::local("fixedLength"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(4)),
        );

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
}
