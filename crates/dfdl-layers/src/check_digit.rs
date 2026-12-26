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
    // Reduce modulo 10 per digit so arbitrarily large slices never saturate/overflow `u32` (`AUD-M13`).
    let mut sum: u32 = 0;
    for &b in bytes {
        // Ignore non-ASCII-digit bytes; only '0'..='9' contribute to the check sum.
        if b.is_ascii_digit() {
            sum = (sum.saturating_add(u32::from(b.saturating_sub(b'0')))) % 10;
        }
    }
    // Value is guaranteed to fit in 0..=9.
    sum as u16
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
fn parse_check_digit_length_val(v: &DfdlValue) -> Option<usize> {
    match v {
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
    }
}

/// Reads optional `checkDigit` `length` with full variable lifecycle validation.
///
/// Defaults to `10` only when the `length` variable is absent; explicit non-positive,
/// non-numeric, or overflowing values fail with `DFDLErrorKind::Parse` (`AUD-14`).
fn read_check_digit_length(
    variable_map: &dfdl_core::expr::variables::VariableMap,
    is_parsing: bool,
) -> DFDLResult<usize> {
    match variable_map.read_variable_opt("length", is_parsing)? {
        None => Ok(10),
        Some(v) => parse_check_digit_length_val(&v).ok_or_else(|| {
            let kind = if is_parsing {
                DFDLErrorKind::Parse
            } else {
                DFDLErrorKind::Unparse
            };
            let phase = if is_parsing { "Parse" } else { "Unparse" };
            DFDLError::new(
                kind,
                &alloc::format!(
                    "{phase} Error: Invalid checkDigit layer length '{v}' (must be a positive integer)"
                ),
            )
        }),
    }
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
        clean.eq_ignore_ascii_case("checkdigit") || clean.eq_ignore_ascii_case("checkDigit")
    }

    /// Caps buffered lookahead to the configured `length` variable (or `10` bytes).
    fn max_input_bytes(
        &self,
        variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        variable_map
            .peek_variable_defined("length")
            .and_then(parse_check_digit_length_val)
            .or(Some(10))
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
        let layer_len = read_check_digit_length(ctx.variable_map, true)?;
        /// Maximum parse buffer size allowed for a single `checkDigit` layer (64 MiB, `AUD-M13`).
        const MAX_CHECK_DIGIT_LAYER_LEN: usize = 64 * 1024 * 1024;
        if layer_len > MAX_CHECK_DIGIT_LAYER_LEN {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                &alloc::format!(
                    "Implementation Limit: checkDigit length {} exceeds maximum layer buffer size ({MAX_CHECK_DIGIT_LAYER_LEN})",
                    layer_len
                ),
            ));
        }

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
        ctx.variable_map
            .set_variable_validated(&var_qname, DfdlValue::UnsignedShort(cd), true)?;

        // Guard against `usize` overflow when converting byte length to bit limit.
        let bit_limit = layer_len.checked_mul(8).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: checkDigit bit limit overflow",
            )
        })?;
        // Bound the inner sequence to `layer_len` bytes without copying the stream.
        Ok(LayerParseInput::InPlace {
            bit_limit: Some(bit_limit),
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
        let layer_len = read_check_digit_length(ctx.variable_map, false)?;
        if buffer.len() != layer_len {
            let msg = alloc::format!(
                "Unparse Error: checkDigit layer expected exactly {} bytes, got {}",
                layer_len,
                buffer.len()
            );
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        }
        // Compute check digit across the validated `layer_len`-byte buffer.
        let cd = compute_check_digit(buffer);
        let var_qname = QName::with_namespace(
            "urn:org.apache.daffodil.layers.checkDigit",
            "checkDigit",
            None,
        );
        // Publish the computed digit under unparse-phase variable validation (`is_parsing = false`).
        ctx.variable_map
            .set_variable_validated(&var_qname, DfdlValue::UnsignedShort(cd), false)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::expr::variables::VariableMap;
    use dfdl_core::infoset::value::DfdlSimpleType;

    /// Regression test for `AUD-009`: undefined `length` variable raises `SchemaDefinition`,
    /// mismatched unparse buffer length raises `Unparse`, and matching length sets `checkDigit`.
    #[test]
    fn test_aud009_check_digit_undefined_var_and_unparse_length() {
        let layer = CheckDigitLayer;
        let cd_qname = QName::with_namespace(
            "urn:org.apache.daffodil.layers.checkDigit",
            "checkDigit",
            None,
        );

        // 1. Declared-but-undefined `length` variable must raise SchemaDefinition.
        let mut undef_vars = VariableMap::new();
        undef_vars.define_variable(QName::local("length"), DfdlSimpleType::Int, None);
        undef_vars.define_variable(cd_qname.clone(), DfdlSimpleType::UnsignedShort, None);
        let mut u_ctx_undef = LayerUnparseContext {
            variable_map: &mut undef_vars,
            bit_length: 0,
        };
        let mut buf = alloc::vec![1u8; 10];
        assert!(matches!(
            layer.unparse_transform(&mut buf, &mut u_ctx_undef),
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));

        // 2. Mismatched buffer length (5 bytes when length=4) must fail with Unparse.
        let mut vars = VariableMap::new();
        vars.define_variable(
            QName::local("length"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(4)),
        );
        vars.define_variable(cd_qname.clone(), DfdlSimpleType::UnsignedShort, None);
        let mut u_ctx = LayerUnparseContext {
            variable_map: &mut vars,
            bit_length: 40,
        };
        let mut bad_buf = alloc::vec![1u8; 5];
        assert!(matches!(
            layer.unparse_transform(&mut bad_buf, &mut u_ctx),
            Err(ref e) if e.kind == DFDLErrorKind::Unparse
        ));

        // 3. Matching buffer length (4 bytes) succeeds and publishes the checkDigit variable.
        let mut ok_buf = alloc::vec![1u8, 2, 3, 4];
        assert!(layer.unparse_transform(&mut ok_buf, &mut u_ctx).is_ok());
        assert_eq!(
            vars.get_variable_qname(&cd_qname),
            Some(&DfdlValue::UnsignedShort(compute_check_digit(&ok_buf)))
        );
    }

    /// Verifies `read_check_digit_length` defaults to `10` when unset, while rejecting
    /// explicit invalid values (`0`, `-1`) with `DFDLErrorKind::Parse` (`AUD-14`).
    #[test]
    fn test_aud14_check_digit_rejects_explicit_invalid_length() {
        let unset = VariableMap::new();
        assert_eq!(read_check_digit_length(&unset, true).ok(), Some(10));

        for bad in [DfdlValue::Int(0), DfdlValue::Int(-1)] {
            let mut vars = VariableMap::new();
            vars.define_variable(QName::local("length"), DfdlSimpleType::Int, Some(bad));
            let err = read_check_digit_length(&vars, true);
            assert!(matches!(err, Err(ref e) if e.kind == DFDLErrorKind::Parse));
        }
    }
}
