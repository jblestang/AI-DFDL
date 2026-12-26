//! GPS Standard Positioning Service (SPS) parity layers.
//!
//! Provides placeholder `Layer` implementations for `parityLayer` and
//! `parityLayerHOW` used in GPS NAV telemetry subframes.
//!
//! # Architecture Role
//!
//! Registered only under `#[cfg(any(test, feature = "test-layers"))]` in
//! `dfdl-layers` so schemas referencing Daffodil's GPS-SPS parity layers
//! resolve in `LayerRegistry` and fail deterministically with
//! `DFDLErrorKind::SchemaDefinition` rather than failing layer lookup or
//! silently passing unvalidated bitstreams.
//!
//! # Key Invariants
//!
//! - Both `GpsSpsParityLayer` and `GpsSpsParityHowLayer` return
//!   `max_input_bytes(...) = Some(0)` so the runtime skips input buffering before
//!   reporting the unsupported-layer error.
//! - Both `parse_wrap` and `unparse_transform` unconditionally return
//!   `DFDLErrorKind::SchemaDefinition`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Layer implementation stub for GPS-SPS 30-bit word parity decoding.
///
/// Represents Daffodil's `parityLayer` for standard 30-bit GPS NAV words
/// (24 data bits plus 6 Hamming parity bits). Currently unimplemented:
/// parsing and unparsing immediately return `DFDLErrorKind::SchemaDefinition`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct GpsSpsParityLayer;

impl Layer for GpsSpsParityLayer {
    /// Returns the canonical layer name (`"parityLayer"`).
    fn name(&self) -> &'static str {
        "parityLayer"
    }

    /// Matches `"parityLayer"` (with or without an XML namespace prefix) case-insensitively.
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional QName prefix before matching the local layer name.
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("paritylayer")
    }

    /// Returns `Some(0)` so the engine skips input buffering before failing.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Rejects parsing because GPS-SPS parity decoding is not yet supported.
    ///
    /// # Errors
    ///
    /// Always returns `DFDLErrorKind::SchemaDefinition`.
    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Surface an explicit unsupported-layer schema definition error.
        Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: GPS-SPS parity layer is not supported",
        ))
    }

    /// Rejects unparsing because GPS-SPS parity encoding is not yet supported.
    ///
    /// # Errors
    ///
    /// Always returns `DFDLErrorKind::SchemaDefinition`.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Surface an explicit unsupported-layer schema definition error.
        Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: GPS-SPS parity layer unparsing is not supported",
        ))
    }
}

/// Layer implementation stub for GPS-SPS Hand-Over Word (HOW) parity decoding.
///
/// Represents Daffodil's `parityLayerHOW` for word 2 (Hand-Over Word) of each
/// GPS NAV subframe, whose last two parity bits carry special `0` alignment
/// constraints. Currently unimplemented: parsing and unparsing immediately
/// return `DFDLErrorKind::SchemaDefinition`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct GpsSpsParityHowLayer;

impl Layer for GpsSpsParityHowLayer {
    /// Returns the canonical layer name (`"parityLayerHOW"`).
    fn name(&self) -> &'static str {
        "parityLayerHOW"
    }

    /// Matches `"parityLayerHOW"` (with or without an XML namespace prefix) case-insensitively.
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional QName prefix before matching the local layer name.
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("paritylayerhow")
    }

    /// Returns `Some(0)` so the engine skips input buffering before failing.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Rejects parsing because GPS-SPS HOW parity decoding is not yet supported.
    ///
    /// # Errors
    ///
    /// Always returns `DFDLErrorKind::SchemaDefinition`.
    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Surface an explicit unsupported-layer schema definition error.
        Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: GPS-SPS HOW parity layer is not supported",
        ))
    }

    /// Rejects unparsing because GPS-SPS HOW parity encoding is not yet supported.
    ///
    /// # Errors
    ///
    /// Always returns `DFDLErrorKind::SchemaDefinition`.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Surface an explicit unsupported-layer schema definition error.
        Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: GPS-SPS HOW parity layer unparsing is not supported",
        ))
    }
}
