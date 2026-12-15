//! Check digit layer extension (`checkDigit`).
//!
//! Computes modulo-10 sum check digits over ASCII digit sequences.
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
use dfdl_core::types::QName;

/// Computes the check digit over an ASCII data slice.
#[must_use]
pub fn compute_check_digit(bytes: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    for &b in bytes {
        if b.is_ascii_digit() {
            sum = sum.saturating_add(b.saturating_sub(b'0') as u32);
        }
    }
    (sum % 10) as u16
}

/// Layer implementation for check digit computation and validation.
#[derive(Default)]
pub struct CheckDigitLayer;

/// Reads the checkDigit `length` variable across signed, unsigned, and decimal integer types,
/// falling back to `10` when unset or non-positive per DFDL layer conventions.
fn read_check_digit_length(variable_map: &dfdl_core::expr::variables::VariableMap) -> usize {
    variable_map
        .get_variable("length")
        .and_then(|v| match v {
            DfdlValue::Byte(b) if *b > 0 => Some(*b as usize),
            DfdlValue::Short(s) if *s > 0 => Some(*s as usize),
            DfdlValue::Int(i) if *i > 0 => Some(*i as usize),
            DfdlValue::Long(l) if *l > 0 => usize::try_from(*l).ok(),
            DfdlValue::UnsignedByte(b) if *b > 0 => Some(usize::from(*b)),
            DfdlValue::UnsignedShort(s) if *s > 0 => Some(usize::from(*s)),
            DfdlValue::UnsignedInt(i) if *i > 0 => usize::try_from(*i).ok(),
            DfdlValue::UnsignedLong(l) if *l > 0 => usize::try_from(*l).ok(),
            DfdlValue::Decimal(s) => s.trim().parse::<usize>().ok().filter(|&n| n > 0),
            _ => None,
        })
        .unwrap_or(10)
}

impl Layer for CheckDigitLayer {
    fn name(&self) -> &'static str {
        "checkDigit"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("checkdigit")
            || clean.eq_ignore_ascii_case("checkDigit")
    }

    fn max_input_bytes(&self, variable_map: &dfdl_core::expr::variables::VariableMap) -> Option<usize> {
        Some(read_check_digit_length(variable_map))
    }

    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let layer_len = read_check_digit_length(ctx.variable_map);

        if raw_bytes.len() < layer_len {
            let msg = alloc::format!(
                "Parse Error: Insufficient data for checkDigit layer: expected {} bytes",
                layer_len
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        let cd = compute_check_digit(raw_bytes.get(..layer_len).unwrap_or(&[]));
        let var_qname = QName::with_namespace(
            "urn:org.apache.daffodil.layers.checkDigit",
            "checkDigit",
            None,
        );
        ctx.variable_map.set_variable_validated(&var_qname, DfdlValue::UnsignedShort(cd), true)?;

        Ok(LayerParseInput::InPlace {
            bit_limit: Some(layer_len.saturating_mul(8)),
            post_skip_bits: None,
        })
    }

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        let cd = compute_check_digit(buffer);
        let var_qname = QName::with_namespace(
            "urn:org.apache.daffodil.layers.checkDigit",
            "checkDigit",
            None,
        );
        ctx.variable_map.set_variable_validated(&var_qname, DfdlValue::UnsignedShort(cd), false)?;
        Ok(())
    }
}
