//! GPS Standard Positioning Service (SPS) parity layers.
//!
//! Includes `parityLayer` and `parityLayerHOW` used in GPS NAV telemetry subframes.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Layer implementation for GPS-SPS 30-bit word parity decoding.
#[derive(Default)]
pub struct GpsSpsParityLayer;

impl Layer for GpsSpsParityLayer {
    fn name(&self) -> &'static str {
        "parityLayer"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("paritylayer")
    }

    fn max_input_bytes(&self, _variable_map: &dfdl_core::expr::variables::VariableMap) -> Option<usize> {
        Some(0)
    }

    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: GPS-SPS parity layer is not supported",
        ))
    }

    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: GPS-SPS parity layer unparsing is not supported",
        ))
    }
}

/// Layer implementation for GPS-SPS Hand-Over Word (HOW) parity decoding.
#[derive(Default)]
pub struct GpsSpsParityHowLayer;

impl Layer for GpsSpsParityHowLayer {
    fn name(&self) -> &'static str {
        "parityLayerHOW"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("paritylayerhow")
    }

    fn max_input_bytes(&self, _variable_map: &dfdl_core::expr::variables::VariableMap) -> Option<usize> {
        Some(0)
    }

    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: GPS-SPS HOW parity layer is not supported",
        ))
    }

    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: GPS-SPS HOW parity layer unparsing is not supported",
        ))
    }
}
