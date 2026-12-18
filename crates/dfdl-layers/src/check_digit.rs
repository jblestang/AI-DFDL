//! Check digit layer extension (`checkDigit`).
//!
//! Computes a modulo-10 sum check digit over ASCII decimal digit bytes and
//! exposes it through the Daffodil `checkDigit` layer output variable.
//!
//! # Architecture Role
//!
//! `CheckDigitLayer` implements `dfdl_core::kernel::layer::Layer` as an
//! in-place layer (`LayerParseInput::InPlace`): it leaves the underlying byte
//! stream unmodified during both parsing and unparsing while computing the
//! check digit into `{urn:org.apache.daffodil.layers.checkDigit}checkDigit`.
//!
//! # Key Invariants
//!
//! - **Digit filtering**: only ASCII decimal bytes (`b'0'..=b'9'`) contribute
//!   to the running sum; non-digit bytes within the span are ignored.
//! - **Window length**: parsing reads `length` from the DFDL variable map
//!   (defaulting to `10` bytes when unset or non-positive) and enforces that at
//!   least `length` bytes are available; unparsing inspects the entire emitted
//!   sequence `buffer`.
//! - **Variable binding**: requires `{urn:org.apache.daffodil.layers.checkDigit}checkDigit`
//!   to be declared in the active `VariableMap`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
use dfdl_core::types::QName;

/// Computes the modulo-10 check digit over an ASCII byte slice.
///
/// Sums the numeric values (`0..=9`) of all ASCII decimal digits in `bytes`
/// using saturating `u32` addition, then returns `sum % 10`. Non-digit bytes
/// are ignored so delimiters or spaces inside the layer window do not fail
/// computation.
///
/// # Arguments
///
/// * `bytes` - Input byte slice to scan for ASCII digits (`b'0'..=b'9'`).
///
/// # Returns
///
/// Remainder `sum % 10` in the range `0..=9` as a `u16` matching `xs:unsignedShort`.
#[must_use]
pub fn compute_check_digit(bytes: &[u8]) -> u16 {
    // Accumulate digit values in u32 with saturation to avoid overflow on large slices.
    let mut sum: u32 = 0;
    for &b in bytes {
        // Ignore non-ASCII-digit bytes; only '0'..='9' contribute to the check sum.
        if b.is_ascii_digit() {
            sum = sum.saturating_add(b.saturating_sub(b'0') as u32);
        }
    }
    // Reduce modulo 10; value is guaranteed to fit in 0..=9.
    (sum % 10) as u16
}

/// Layer implementation for check digit computation and variable publication.
///
/// Operates in-place over a byte-bounded window during parsing and over the
/// serialized child-term buffer during unparsing, publishing the result into
/// `{urn:org.apache.daffodil.layers.checkDigit}checkDigit` (`xs:unsignedShort`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct CheckDigitLayer;

/// Reads the `checkDigit` `length` variable across integer and decimal types.
///
/// Accepts signed integers, unsigned integers, and trimmed decimal strings
/// representing positive values (`> 0`), falling back to `10` bytes when the
/// variable is unset, non-positive, unparseable, or overflows `usize` per
/// Daffodil `checkDigit` layer defaults.
///
/// # Arguments
///
/// * `variable_map` - Active DFDL variable scope for the enclosing sequence.
///
/// # Returns
///
/// Positive byte count for the check-digit window, or `10` as the default.
fn read_check_digit_length(variable_map: &dfdl_core::expr::variables::VariableMap) -> usize {
    variable_map
        .get_variable("length")
        .and_then(|v| match v {
            // Require strictly positive lengths; 0 or negative values trigger the default.
            DfdlValue::Byte(b) if *b > 0 => Some(*b as usize),
            DfdlValue::Short(s) if *s > 0 => Some(*s as usize),
            DfdlValue::Int(i) if *i > 0 => Some(*i as usize),
            DfdlValue::Long(l) if *l > 0 => usize::try_from(*l).ok(),
            DfdlValue::UnsignedByte(b) if *b > 0 => Some(usize::from(*b)),
            DfdlValue::UnsignedShort(s) if *s > 0 => Some(usize::from(*s)),
            DfdlValue::UnsignedInt(i) if *i > 0 => usize::try_from(*i).ok(),
            DfdlValue::UnsignedLong(l) if *l > 0 => usize::try_from(*l).ok(),
            // Decimal values are stored as strings in `DfdlValue::Decimal`.
            DfdlValue::Decimal(s) => s.trim().parse::<usize>().ok().filter(|&n| n > 0),
            _ => None,
        })
        // Default Daffodil checkDigit layer length is 10 bytes.
        .unwrap_or(10)
}

impl Layer for CheckDigitLayer {
    /// Returns the canonical Daffodil layer name (`"checkDigit"`).
    fn name(&self) -> &'static str {
        "checkDigit"
    }

    /// Matches `"checkDigit"` (with or without an XML namespace prefix) case-insensitively.
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional QName prefix before matching the local layer name.
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("checkdigit")
            || clean.eq_ignore_ascii_case("checkDigit")
    }

    /// Caps buffered lookahead to the configured `length` variable (or `10` bytes).
    fn max_input_bytes(&self, variable_map: &dfdl_core::expr::variables::VariableMap) -> Option<usize> {
        Some(read_check_digit_length(variable_map))
    }

    /// Computes the check digit over the first `length` bytes and limits the inner parse.
    ///
    /// Sets `{urn:org.apache.daffodil.layers.checkDigit}checkDigit` with
    /// `is_parsing = true` and returns `LayerParseInput::InPlace` with a bit
    /// limit of `layer_len * 8` (saturating on `usize` overflow).
    ///
    /// # Errors
    ///
    /// - Returns `DFDLErrorKind::Parse` if `raw_bytes.len() < layer_len`.
    /// - Propagates `DFDLErrorKind::SchemaDefinition` if the `checkDigit`
    ///   output variable is undefined or invalid in `ctx.variable_map`.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let layer_len = read_check_digit_length(ctx.variable_map);

        // Fail early if the physical stream has fewer bytes than the layer requires.
        if raw_bytes.len() < layer_len {
            let msg = alloc::format!(
                "Parse Error: Insufficient data for checkDigit layer: expected {} bytes",
                layer_len
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        // Compute the check digit strictly across the bounded `layer_len` prefix.
        let cd = compute_check_digit(raw_bytes.get(..layer_len).unwrap_or(&[]));
        let var_qname = QName::with_namespace(
            "urn:org.apache.daffodil.layers.checkDigit",
            "checkDigit",
            None,
        );
        // Publish the computed digit under parse-phase variable validation (`is_parsing = true`).
        ctx.variable_map.set_variable_validated(&var_qname, DfdlValue::UnsignedShort(cd), true)?;

        // Bound the inner sequence to `layer_len` bytes without copying the stream.
        Ok(LayerParseInput::InPlace {
            bit_limit: Some(layer_len.saturating_mul(8)),
            post_skip_bits: None,
        })
    }

    /// Computes the check digit over the unparsed `buffer` and updates `checkDigit`.
    ///
    /// Leaves `buffer` untouched and writes
    /// `{urn:org.apache.daffodil.layers.checkDigit}checkDigit` with
    /// `is_parsing = false`.
    ///
    /// # Errors
    ///
    /// Propagates `DFDLErrorKind::SchemaDefinition` if the `checkDigit`
    /// output variable is undefined or invalid in `ctx.variable_map`.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Compute check digit across all unparsed bytes produced by the inner sequence.
        let cd = compute_check_digit(buffer);
        let var_qname = QName::with_namespace(
            "urn:org.apache.daffodil.layers.checkDigit",
            "checkDigit",
            None,
        );
        // Publish the computed digit under unparse-phase variable validation (`is_parsing = false`).
        ctx.variable_map.set_variable_validated(&var_qname, DfdlValue::UnsignedShort(cd), false)?;
        Ok(())
    }
}
