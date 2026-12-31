//! Packed decimal and BCD binary number parsing on [`ParserEngine`].

use super::*;

impl<'a> ParserEngine<'a> {
    /// Parses a binary number with `binaryNumberRep="packed"` or `"ibm4690Packed"`.
    ///
    /// Rejects `lengthKind="implicit"` (packed decimals have no fixed intrinsic width) and
    /// enforces a minimum of `8` bits (at least 1 digit nibble plus 1 sign nibble) when
    /// `binaryNumberRep="packed"` is measured in bits. Uses `odd_pad = 0x0F` for
    /// `Ibm4690Packed` (whose leading pad nibble is `0xF`) and `0x00` for standard `Packed`.
    /// Decodes sign and digits via `decode_ibm4690_packed_str` or
    /// `decode_packed_decimal_checked`, then constructs `DfdlValue` via
    /// `decimal_digits_to_dfdl_value`.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Target numeric XSD simple type.
    /// * `term` - Resolved `SemanticTerm` carrying `BinaryFormatPlan` (`binary_packed_sign_codes`,
    ///   `binary_number_check_policy`, `decimal_signed`, `binary_decimal_virtual_point`).
    /// * `dynamic_len` - Explicit/evaluated length in `eff_units`, or `None` for delimited/`endOfParent`.
    /// * `eff_units` - Effective length units (`Bits` for `endOfParent`, else `term.framing.length_units`).
    /// * `rt_len_err_kind` - `Parse` vs `SchemaDefinition` error kind for bit-length validation.
    ///
    /// # Returns
    ///
    /// Typed `DfdlValue` representing the packed decimal or integer.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` for `lengthKind="implicit"` or invalid static lengths.
    /// * `DFDLErrorKind::Parse` for invalid nibbles, disallowed negative values on unsigned types
    ///   or `dfdl:decimalSigned="no"`, range overflow, or EOF.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    ///
    /// # Examples
    ///
    /// ```text
    /// Packed (Comp-3):  [0x12, 0x3C] -> +123  (sign 0xC positive)
    /// Packed (Comp-3):  [0x12, 0x3D] -> -123  (sign 0xD negative)
    /// IBM 4690 Packed:  [0xFF, 0x12, 0x3D] -> -123 (leading 0xF pads, trailing 0xD sign)
    /// ```
    pub(super) fn parse_binary_packed_number(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
        eff_units: LengthUnits,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<DfdlValue> {
        // Extract packed decimal properties from `BinaryFormatPlan` (falling back to DFDL defaults).
        let bin_fmt = term.binary_format(self.core.schema);
        let bin_num_rep = bin_fmt.map_or_else(Default::default, |b| b.binary_number_rep);
        let decimal_signed = bin_fmt.is_none_or(|b| b.decimal_signed);
        let sign_codes = bin_fmt.and_then(|b| b.binary_packed_sign_codes.as_deref());
        let check_policy = bin_fmt.map_or_else(Default::default, |b| b.binary_number_check_policy);
        let virtual_point = bin_fmt.map_or(0, |b| b.binary_decimal_virtual_point);
        // Packed representations have no fixed implicit size in DFDL 1.0.
        if term.framing.length_kind == LengthKind::Implicit && dynamic_len.is_none() {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"implicit\" is not supported for {:?} {:?}",
                    bin_num_rep, simple_type
                ),
            ));
        }
        // Determine effective signedness (unsigned XSD types override `dfdl:decimalSigned="yes"`).
        let eff_signed = dfdl_core::util::effective_binary_signed(simple_type, decimal_signed);
        let is_unsigned_type = matches!(
            simple_type,
            DfdlSimpleType::UnsignedByte
                | DfdlSimpleType::UnsignedShort
                | DfdlSimpleType::UnsignedInt
                | DfdlSimpleType::UnsignedLong
                | DfdlSimpleType::NonNegativeInteger
        );
        // Odd-nibble IBM 4690 payloads prepend 0xF (leading pad); standard packed prepends 0x0.
        let odd_pad = if bin_num_rep == BinaryNumberRep::Ibm4690Packed {
            0x0F
        } else {
            0x00
        };
        // Standard packed decimals require at least 1 digit nibble + 1 sign nibble (8 bits).
        if bin_num_rep == BinaryNumberRep::Packed
            && eff_units == LengthUnits::Bits
            && dynamic_len.is_some_and(|l| l > 0 && l.is_multiple_of(4) && l < 8)
        {
            if let Some(l) = dynamic_len {
                let rt_prefix = if rt_len_err_kind == DFDLErrorKind::Parse {
                    "Parse Error"
                } else {
                    "Schema Definition Error"
                };
                return Err(DFDLError::from_class(dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::ValueOutOfRange).project_to_kind(rt_len_err_kind),
                    &alloc::format!(
                        "{}: The given length in bits ({}) must be at least 8 bits (1 digit + sign nibble) for binaryNumberRep=\"packed\"",
                        rt_prefix, l
                    ),
                ));
            }
        }
        // Read nibble-aligned bytes from the stream according to framing/units.
        let bytes = self.read_nibble_bytes(dynamic_len, term, odd_pad)?;
        // Decode `(is_neg, digits)` using the representation-specific packed decoder.
        let (is_neg, digits) = match bin_num_rep {
            BinaryNumberRep::Ibm4690Packed => {
                // IBM 4690 packed allows leading `0xF` pads and sign nibbles at the end.
                let (neg, digs) = dfdl_core::util::decode_ibm4690_packed_str(&bytes)?;
                if neg && !eff_signed {
                    // Emit type-specific range error for unsigned XSD types vs `decimalSigned="no"`.
                    if is_unsigned_type {
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::InvalidPackedNibble,
                            &alloc::format!(
                                "Parse Error: Error in packed data: -{} out of range for type {}",
                                digs,
                                simple_type.xsd_name()
                            ),
                        ));
                    }
                    return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidPackedNibble,
                        "Parse Error: Packed binary data is negative, but dfdl:decimalSigned is 'no'",
                    ));
                }
                (neg, digs)
            }
            _ => match dfdl_core::util::decode_packed_decimal_checked(
                &bytes,
                sign_codes,
                check_policy,
                eff_signed,
            ) {
                Ok(res) => res,
                // If an unsigned XSD type failed sign-nibble check, probe as signed to report the negative value cleanly.
                Err(e) if is_unsigned_type => {
                    if let Ok((true, digs)) = dfdl_core::util::decode_packed_decimal_checked(
                        &bytes,
                        sign_codes,
                        check_policy,
                        true,
                    ) {
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::InvalidPackedNibble,
                            &alloc::format!(
                                "Parse Error: Error in packed data: -{} out of range for type {}",
                                digs,
                                simple_type.xsd_name()
                            ),
                        ));
                    }
                    return Err(e);
                }
                Err(e) => return Err(e),
            },
        };
        // Scale by `binaryDecimalVirtualPoint` (for `xs:decimal`) and coerce to `simple_type`.
        Self::decimal_digits_to_dfdl_value(
            is_neg,
            &digits,
            simple_type,
            virtual_point,
            "Parse Error: Error in packed data: ",
        )
    }

    /// Parses an unsigned Binary Coded Decimal number (`binaryNumberRep="bcd"`).
    ///
    /// Rejects `lengthKind="implicit"`, reads nibble-aligned octets via `read_nibble_bytes`
    /// (zero-padding any odd high nibble with `0x00`), validates that every nibble lies in
    /// `0..=9`, trims leading `'0'` digits, and converts the resulting unsigned magnitude into
    /// `simple_type` via `decimal_digits_to_dfdl_value`.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Target numeric XSD simple type.
    /// * `term` - Resolved `SemanticTerm` carrying `binary_decimal_virtual_point` and framing.
    /// * `dynamic_len` - Explicit/evaluated length in `term.framing.length_units`, or `None`.
    ///
    /// # Returns
    ///
    /// Non-negative `DfdlValue` corresponding to `simple_type`.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` for `lengthKind="implicit"` or invalid static lengths.
    /// * `DFDLErrorKind::Parse` for empty input, any nibble `> 9`, range overflow, or EOF.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    ///
    /// # Examples
    ///
    /// ```text
    /// bytes = [0x01, 0x23, 0x45], virtual_point = 0 -> "12345"
    /// bytes = [0x01, 0x23, 0x45], virtual_point = 2 -> "123.45"
    /// bytes = [0x1A],             any               -> Err(Parse: Invalid BCD digit '10')
    /// ```
    pub(super) fn parse_binary_bcd_number(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
    ) -> DFDLResult<DfdlValue> {
        // BCD numbers do not have an implicit length in DFDL 1.0.
        if term.framing.length_kind == LengthKind::Implicit && dynamic_len.is_none() {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryNumberRep=\"bcd\"",
            ));
        }
        // Extract virtual decimal point scale (`0` if no binary format plan).
        let virtual_point = term
            .binary_format(self.core.schema)
            .map_or(0, |b| b.binary_decimal_virtual_point);
        // Read BCD payload bytes (odd leading nibble zero-padded with 0x00).
        let bytes = self.read_nibble_bytes(dynamic_len, term, 0x00)?;
        // Reject empty delimited/endOfParent payloads since BCD requires at least one nibble.
        if bytes.is_empty() {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::InvalidPackedNibble,
                "Parse Error: Cannot parse binaryNumberRep=\"bcd\" from empty input",
            ));
        }
        // Extract two decimal nibbles per byte (high nibble first), rejecting 0xA..=0xF.
        let mut digits = String::with_capacity(bytes.len().saturating_mul(2));
        for &b in &bytes {
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            // Unlike packed decimal, BCD has no sign nibble: all nibbles must be 0..=9.
            if high > 9 || low > 9 {
                let bad = if high > 9 { high } else { low };
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidPackedNibble,
                    &alloc::format!("Parse Error: Invalid BCD digit '{}' (must be 0-9)", bad),
                ));
            }
            // Append ASCII `'0'..'9'` characters for high and low nibbles.
            digits.push(core::char::from_digit(u32::from(high), 10).unwrap_or('0'));
            digits.push(core::char::from_digit(u32::from(low), 10).unwrap_or('0'));
        }
        // Normalize leading zeros while preserving `"0"`.
        let trimmed = digits.trim_start_matches('0');
        let norm = if trimmed.is_empty() { "0" } else { trimmed };
        // BCD values are inherently unsigned (`is_neg = false`).
        Self::decimal_digits_to_dfdl_value(false, norm, simple_type, virtual_point, "Parse Error: ")
    }

}
