//! Binary decoding and parsing logic for the DFDL parser engine.
//!
//! Normative reference: [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172), [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::ir::ResolvedProperties;
use crate::util::try_push;

use super::ParserEngine;

pub(crate) use crate::kernel::shared::binary_scalar::sign_extend;

impl<'a> ParserEngine<'a> {
    pub(crate) fn read_binary_bits(&mut self, bits: usize) -> DFDLResult<u64> {
        if bits == 0 {
            return Ok(0);
        }
        self.reader.read_bits(bits.min(64))
    }

    /// Converts an unsigned big-endian byte slice into a base-10 decimal string.
    pub(crate) fn bytes_to_decimal_string(bytes: &[u8]) -> String {
        let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
        let sig_bytes = bytes.get(start..).unwrap_or(&[]);
        if sig_bytes.is_empty() {
            return String::from("0");
        }

        let mut limbs: Vec<u32> = Vec::new();
        let mut rem_bytes = sig_bytes;
        while !rem_bytes.is_empty() {
            let chunk_len = rem_bytes.len().min(4);
            let split_idx = rem_bytes.len().saturating_sub(chunk_len);
            let mut limb = 0u32;
            if let Some(chunk) = rem_bytes.get(split_idx..) {
                for &b in chunk {
                    limb = (limb << 8) | (b as u32);
                }
            }
            limbs.push(limb);
            rem_bytes = rem_bytes.get(..split_idx).unwrap_or(&[]);
        }

        let mut dec_chunks: Vec<u32> = Vec::new();
        while !limbs.is_empty() {
            let mut rem = 0u64;
            for limb in limbs.iter_mut().rev() {
                let cur = (rem << 32) | (*limb as u64);
                *limb = (cur / 1_000_000_000) as u32;
                rem = cur % 1_000_000_000;
            }
            dec_chunks.push(rem as u32);
            while limbs.last() == Some(&0) {
                limbs.pop();
            }
        }

        let mut s = String::new();
        if let Some(&highest) = dec_chunks.last() {
            s.push_str(&alloc::format!("{}", highest));
        }
        for &chunk in dec_chunks.iter().rev().skip(1) {
            s.push_str(&alloc::format!("{:09}", chunk));
        }
        if s.is_empty() {
            String::from("0")
        } else {
            s
        }
    }

    #[cfg(test)]
    pub(crate) fn format_virtual_decimal(val: i64, scale: i32) -> String {
        Self::format_virtual_decimal_str(&alloc::format!("{}", val), scale)
    }

    pub(crate) fn format_virtual_decimal_str(val_str: &str, scale: i32) -> String {
        let is_neg = val_str.starts_with('-');
        let raw_digits = val_str.strip_prefix('-').unwrap_or(val_str);
        let stripped = raw_digits.trim_start_matches('0');
        let digits = if stripped.is_empty() { "0" } else { stripped };
        if digits == "0" {
            if scale <= 0 {
                return String::from("0");
            }
            let scale_usize = scale as usize;
            let mut out = String::with_capacity(scale_usize.saturating_add(2));
            out.push_str("0.");
            out.extend(core::iter::repeat_n('0', scale_usize));
            return out;
        }
        if scale == 0 {
            return if is_neg {
                alloc::format!("-{}", digits)
            } else {
                alloc::string::ToString::to_string(digits)
            };
        }
        if scale < 0 {
            let neg_scale = scale.unsigned_abs() as usize;
            let mut out = String::with_capacity(digits.len().saturating_add(neg_scale).saturating_add(1));
            if is_neg {
                out.push('-');
            }
            out.push_str(digits);
            out.extend(core::iter::repeat_n('0', neg_scale));
            return out;
        }
        let scale_usize = scale as usize;
        let formatted = if digits.len() <= scale_usize {
            let mut out = String::with_capacity(scale_usize.saturating_add(2));
            out.push_str("0.");
            out.extend(core::iter::repeat_n(
                '0',
                scale_usize.saturating_sub(digits.len()),
            ));
            out.push_str(digits);
            out
        } else {
            let split_pos = digits.len().saturating_sub(scale_usize);
            let head = digits.get(..split_pos).unwrap_or("");
            let tail = digits.get(split_pos..).unwrap_or("");
            alloc::format!("{}.{}", head, tail)
        };
        if is_neg {
            alloc::format!("-{}", formatted)
        } else {
            formatted
        }
    }

    /// Reads byte- or 4-bit-nibble-aligned packed/BCD data into a byte vector.
    ///
    /// When `lengthUnits="bits"` and bit count is `8k + 4`, reads the first nibble directly
    /// and prepends `odd_nibble_pad` as its high nibble so byte decoders see exact digits.
    fn read_nibble_bytes(
        &mut self,
        dynamic_len: Option<usize>,
        props: &ResolvedProperties,
        odd_nibble_pad: u8,
    ) -> DFDLResult<Vec<u8>> {
        let mut bytes = Vec::new();
        let eff_units = if props.length_kind == crate::schema::ir::LengthKind::EndOfParent {
            crate::schema::ir::LengthUnits::Bits
        } else {
            props.length_units
        };
        if let Some(l) = dynamic_len {
            let runtime_or_prefixed_len =
                props.length_kind == crate::schema::ir::LengthKind::Prefixed
                    || props.length_kind == crate::schema::ir::LengthKind::EndOfParent
                    || props.length_prop.as_ref().is_some_and(|p| p.is_expression());
            let nibble_err_kind = if runtime_or_prefixed_len {
                DFDLErrorKind::Parse
            } else {
                DFDLErrorKind::SchemaDefinition
            };
            let nibble_err_prefix = if runtime_or_prefixed_len {
                "Parse Error"
            } else {
                "Schema Definition Error"
            };
            if eff_units == crate::schema::ir::LengthUnits::Bits {
                if l == 0 {
                    return Err(DFDLError::new(
                        nibble_err_kind,
                        &alloc::format!(
                            "{}: The given length in bits 0 out of range (must be greater than 0) when using packed binary formats",
                            nibble_err_prefix
                        ),
                    ));
                }
                if !l.is_multiple_of(4) {
                    return Err(DFDLError::new(
                        nibble_err_kind,
                        &alloc::format!(
                            "{}: The given length ({} bits) must be a multiple of 4 when using packed binary formats",
                            nibble_err_prefix, l
                        ),
                    ));
                }
                if self.reader.available_bits() < l {
                    return Err(self.reader.insufficient_bits_err(l));
                }
                let rem8 = l.checked_rem(8).unwrap_or(0);
                let full_bytes = l.checked_div(8).unwrap_or(0);
                if rem8 == 4 {
                    let first_nibble = self.read_binary_bits(4)? as u8;
                    try_push(&mut bytes, ((odd_nibble_pad & 0x0F) << 4) | (first_nibble & 0x0F))?;
                }
                for _ in 0..full_bytes {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
            } else {
                let needed_bits = l.saturating_mul(8);
                if self.reader.available_bits() < needed_bits {
                    return Err(self.reader.insufficient_bits_err(needed_bits));
                }
                for _ in 0..l {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
            }
        } else {
            let scan_delimiters = props.length_kind != crate::schema::ir::LengthKind::EndOfParent;
            loop {
                if scan_delimiters {
                    let mut matched_in_scope = false;
                    if let Some(term) = props.terminator_str() {
                        if !term.is_empty() && self.peek_literal_delimiter(term) {
                            matched_in_scope = true;
                        }
                    }
                    if !matched_in_scope && self.peek_any_in_scope_delimiter() {
                        matched_in_scope = true;
                    }
                    if matched_in_scope {
                        break;
                    }
                }
                let Ok(b) = self.read_binary_bits(8) else {
                    break;
                };
                try_push(&mut bytes, b as u8)?;
            }
        }
        Ok(bytes)
    }

    /// Converts an arbitrary-precision `(is_neg, digits)` packed/BCD number into `simple_type`.
    fn decimal_digits_to_dfdl_value(
        is_neg: bool,
        digits: &str,
        simple_type: DfdlSimpleType,
        virtual_point: i32,
        err_prefix: &str,
    ) -> DFDLResult<DfdlValue> {
        let signed_str = if is_neg && digits != "0" {
            alloc::format!("-{}", digits)
        } else {
            alloc::string::ToString::to_string(digits)
        };
        let eff_vp = crate::util::effective_virtual_point(simple_type, virtual_point);
        if matches!(
            simple_type,
            DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger
                | DfdlSimpleType::String
        ) {
            let formatted = Self::format_virtual_decimal_str(&signed_str, eff_vp);
            if simple_type == DfdlSimpleType::NonNegativeInteger && formatted.starts_with('-') {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "{}Value {} is negative, out of range for type xs:nonNegativeInteger",
                        err_prefix, formatted
                    ),
                ));
            }
            if matches!(
                simple_type,
                DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
            ) {
                if let Some((int_part, frac_part)) = formatted.split_once('.') {
                    if !frac_part.chars().all(|c| c == '0') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "{}Value {} is not a valid {}",
                                err_prefix,
                                formatted,
                                simple_type.xsd_name()
                            ),
                        ));
                    }
                    return Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(
                        int_part,
                    )));
                }
            }
            return Ok(DfdlValue::Decimal(formatted));
        }

        let xsd_type_name = match simple_type {
            DfdlSimpleType::Long => "xs:long",
            DfdlSimpleType::Int => "xs:int",
            DfdlSimpleType::Short => "xs:short",
            DfdlSimpleType::Byte => "xs:byte",
            DfdlSimpleType::UnsignedLong => "xs:unsignedLong",
            DfdlSimpleType::UnsignedInt => "xs:unsignedInt",
            DfdlSimpleType::UnsignedShort => "xs:unsignedShort",
            DfdlSimpleType::UnsignedByte => "xs:unsignedByte",
            _ => "integer",
        };
        let parse_signed_i128 = || -> DFDLResult<i128> {
            signed_str.parse::<i128>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} out of range for type {}", err_prefix, signed_str, xsd_type_name),
                )
            })
        };
        let parse_unsigned_u64 = || -> DFDLResult<u64> {
            if is_neg && digits != "0" {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} is negative, out of range for type {}", err_prefix, signed_str, xsd_type_name),
                ));
            }
            digits.parse::<u64>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} out of range for type {}", err_prefix, signed_str, xsd_type_name),
                )
            })
        };

        match simple_type {
            DfdlSimpleType::Long => i64::try_from(parse_signed_i128()?).map(DfdlValue::Long).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} out of range for type xs:long", err_prefix, signed_str),
                )
            }),
            DfdlSimpleType::Int => i32::try_from(parse_signed_i128()?).map(DfdlValue::Int).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} out of range for type xs:int", err_prefix, signed_str),
                )
            }),
            DfdlSimpleType::Short => i16::try_from(parse_signed_i128()?).map(DfdlValue::Short).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} out of range for type xs:short", err_prefix, signed_str),
                )
            }),
            DfdlSimpleType::Byte => i8::try_from(parse_signed_i128()?).map(DfdlValue::Byte).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} out of range for type xs:byte", err_prefix, signed_str),
                )
            }),
            DfdlSimpleType::UnsignedLong => Ok(DfdlValue::UnsignedLong(parse_unsigned_u64()?)),
            DfdlSimpleType::UnsignedInt => u32::try_from(parse_unsigned_u64()?)
                .map(DfdlValue::UnsignedInt)
                .map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("{}Value {} out of range for type xs:unsignedInt", err_prefix, signed_str),
                    )
                }),
            DfdlSimpleType::UnsignedShort => u16::try_from(parse_unsigned_u64()?)
                .map(DfdlValue::UnsignedShort)
                .map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("{}Value {} out of range for type xs:unsignedShort", err_prefix, signed_str),
                    )
                }),
            DfdlSimpleType::UnsignedByte => u8::try_from(parse_unsigned_u64()?)
                .map(DfdlValue::UnsignedByte)
                .map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("{}Value {} out of range for type xs:unsignedByte", err_prefix, signed_str),
                    )
                }),
            _ => i64::try_from(parse_signed_i128()?).map(DfdlValue::Long).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("{}Value {} out of range", err_prefix, signed_str),
                )
            }),
        }
    }

    /// Parses a binary scalar value without a precomputed term plan (used by standalone unit tests).
    #[cfg(test)]
    pub(crate) fn parse_binary_value(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
    ) -> DFDLResult<DfdlValue> {
        let plan = crate::schema::semantic::PhysicalCodecPlan::from_binary_simple_type(
            simple_type,
            props,
        );
        self.parse_binary_value_with_plan(&plan, simple_type, props, dynamic_len)
    }

    /// Parses a binary scalar value using a single exhaustive [`PhysicalCodecPlan`] dispatch.
    pub(crate) fn parse_binary_value_with_plan(
        &mut self,
        plan: &crate::schema::semantic::PhysicalCodecPlan,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
    ) -> DFDLResult<DfdlValue> {
        use crate::schema::semantic::PhysicalCodecPlan;

        let eff_units = if props.length_kind == crate::schema::ir::LengthKind::EndOfParent {
            crate::schema::ir::LengthUnits::Bits
        } else {
            props.length_units
        };
        let requested_bits_opt = dynamic_len.map(|len| match eff_units {
            crate::schema::ir::LengthUnits::Bits => len,
            crate::schema::ir::LengthUnits::Bytes | crate::schema::ir::LengthUnits::Characters => {
                len.saturating_mul(8)
            }
        });
        let runtime_or_prefixed_len = props.length_kind == crate::schema::ir::LengthKind::Prefixed
            || props.length_kind == crate::schema::ir::LengthKind::EndOfParent
            || props.length_prop.as_ref().is_some_and(|p| p.is_expression());
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Parse
        } else {
            DFDLErrorKind::SchemaDefinition
        };

        self.validate_binary_length_constraints(
            simple_type,
            props,
            requested_bits_opt,
            rt_len_err_kind,
        )?;

        let eff_byte_order = self.eff_byte_order(props);
        let int_byte_order = crate::kernel::shared::binary_scalar::effective_int_byte_order_parse(
            eff_byte_order,
            self.reader.bit_order(),
        );

        let wire_plan = match plan {
            PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
            other => other,
        };
        match wire_plan {
            PhysicalCodecPlan::BinaryPacked { simple_type: st, .. } => {
                self.parse_binary_packed_number(*st, props, dynamic_len, eff_units, rt_len_err_kind)
            }
            PhysicalCodecPlan::BinaryBcd { simple_type: st, .. } => {
                self.parse_binary_bcd_number(*st, props, dynamic_len)
            }
            PhysicalCodecPlan::BinaryStandardInt { simple_type: st, .. } => {
                self.parse_binary_standard_int(*st, requested_bits_opt, int_byte_order)
            }
            PhysicalCodecPlan::BinaryBoolean { .. } => {
                self.parse_binary_boolean(props, requested_bits_opt, int_byte_order, rt_len_err_kind)
            }
            PhysicalCodecPlan::BinaryFloat { .. } => self.parse_binary_float_or_double(
                simple_type,
                props,
                requested_bits_opt,
                int_byte_order,
                runtime_or_prefixed_len,
            ),
            PhysicalCodecPlan::BinaryHex { .. } => {
                self.parse_binary_hex_binary(props, dynamic_len, eff_units)
            }
            PhysicalCodecPlan::BinaryString { .. }
            | PhysicalCodecPlan::TextString { .. }
            | PhysicalCodecPlan::TextNumber { .. }
            | PhysicalCodecPlan::TextBoolean { .. }
            | PhysicalCodecPlan::TextCalendar { .. }
            | PhysicalCodecPlan::TextHexBinary { .. } => {
                self.parse_binary_string(props, dynamic_len)
            }
            PhysicalCodecPlan::BinaryDecimalOrBigInt { simple_type: st, .. } => self
                .parse_binary_decimal_or_integer(
                    *st,
                    props,
                    dynamic_len,
                    requested_bits_opt,
                    (eff_byte_order, int_byte_order),
                ),
            PhysicalCodecPlan::BinaryCalendar { simple_type: st, .. } => self
                .parse_binary_calendar(
                    *st,
                    props,
                    dynamic_len,
                    eff_units,
                    runtime_or_prefixed_len,
                ),
            PhysicalCodecPlan::RepType { .. } => {
                // Already unwrapped to `wire_plan` above.
                self.parse_binary_string(props, dynamic_len)
            }
        }
    }

    fn validate_binary_length_constraints(
        &self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<()> {
        if simple_type != DfdlSimpleType::String
            && props.length_units == crate::schema::ir::LengthUnits::Characters
            && matches!(
                props.length_kind,
                crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Prefixed
            )
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed with representation=\"binary\" for {}",
                    simple_type.xsd_name()
                ),
            ));
        }
        if props.length_kind == crate::schema::ir::LengthKind::Pattern
            && !matches!(
                simple_type,
                DfdlSimpleType::String | DfdlSimpleType::HexBinary
            )
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"pattern\" is not allowed for binary {}",
                    simple_type.xsd_name()
                ),
            ));
        }
        if matches!(
            props.length_kind,
            crate::schema::ir::LengthKind::Delimited | crate::schema::ir::LengthKind::EndOfParent
        ) && (matches!(
            simple_type,
            DfdlSimpleType::Float | DfdlSimpleType::Double | DfdlSimpleType::Boolean
        ) || (crate::util::is_binary_number_type(simple_type)
            && props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Binary))
        {
            let lk_name = match props.length_kind {
                crate::schema::ir::LengthKind::Delimited => "delimited",
                _ => "endOfParent",
            };
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"{}\" is not allowed for binary {}",
                    lk_name,
                    simple_type.xsd_name()
                ),
            ));
        }
        if props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Binary {
            if let Some(bits) = requested_bits_opt {
                let is_runtime_len = props.length_kind == crate::schema::ir::LengthKind::Prefixed
                    || matches!(
                        props.length_prop,
                        Some(crate::schema::ir::DfdlProp::Expression(_))
                    );
                let int_len_err_kind = if is_runtime_len {
                    DFDLErrorKind::Parse
                } else {
                    DFDLErrorKind::SchemaDefinition
                };
                let int_len_err_prefix = if is_runtime_len {
                    "Parse Error"
                } else {
                    "Schema Definition Error"
                };
                let is_unsigned_int = matches!(
                    simple_type,
                    DfdlSimpleType::UnsignedByte
                        | DfdlSimpleType::UnsignedShort
                        | DfdlSimpleType::UnsignedInt
                        | DfdlSimpleType::UnsignedLong
                );
                let is_signed_int = matches!(
                    simple_type,
                    DfdlSimpleType::Byte
                        | DfdlSimpleType::Short
                        | DfdlSimpleType::Int
                        | DfdlSimpleType::Long
                );

                if is_unsigned_int && bits == 0 {
                    let msg = alloc::format!(
                        "{}: unsigned binary integer: minimum length is 1 bit(s), but {} out of range",
                        int_len_err_prefix, bits
                    );
                    return Err(DFDLError::new(int_len_err_kind, &msg));
                }
                if is_signed_int
                    && bits < 2
                    && (bits == 0 || self.schema.disallow_signed_integer_length_1bit())
                {
                    let msg = alloc::format!(
                        "{}: signed binary integer: minimum length is 2 bit(s), but {} out of range",
                        int_len_err_prefix, bits
                    );
                    return Err(DFDLError::new(int_len_err_kind, &msg));
                }

                let (min_bits, max_bits) = match simple_type {
                    DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => (1, 8),
                    DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => (1, 16),
                    DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => (1, 32),
                    DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => (1, 64),
                    _ => (0, 0),
                };
                if matches!(
                    simple_type,
                    DfdlSimpleType::Decimal
                        | DfdlSimpleType::Integer
                        | DfdlSimpleType::NonNegativeInteger
                ) {
                    let eff_signed =
                        crate::util::effective_binary_signed(simple_type, props.decimal_signed);
                    if !eff_signed && bits == 0 {
                        let msg = alloc::format!(
                            "{}: unsigned binary number: minimum length is 1 bit(s), but {} out of range",
                            int_len_err_prefix, bits
                        );
                        return Err(DFDLError::new(int_len_err_kind, &msg));
                    }
                    if eff_signed
                        && bits < 2
                        && (bits == 0 || self.schema.disallow_signed_integer_length_1bit())
                    {
                        let msg = alloc::format!(
                            "{}: signed binary number: minimum length is 2 bit(s), but {} out of range",
                            int_len_err_prefix, bits
                        );
                        return Err(DFDLError::new(int_len_err_kind, &msg));
                    }
                }
                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                    let msg = alloc::format!(
                        "{}: Length in bits {} out of range. Expected between {} and {} for {:?}",
                        int_len_err_prefix, bits, min_bits, max_bits, simple_type
                    );
                    return Err(DFDLError::new(int_len_err_kind, &msg));
                }
            }
        }
        if simple_type == DfdlSimpleType::Boolean {
            if let Some(bits) = requested_bits_opt {
                if bits == 0 || bits > 32 {
                    return Err(DFDLError::new(
                        rt_len_err_kind,
                        &alloc::format!(
                            "Parse Error: binary xs:boolean length in bits must be 1..=32, got {}",
                            bits
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    fn parse_binary_packed_number(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        eff_units: crate::schema::ir::LengthUnits,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<DfdlValue> {
        if props.length_kind == crate::schema::ir::LengthKind::Implicit && dynamic_len.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"implicit\" is not supported for {:?} {:?}",
                    props.binary_number_rep, simple_type
                ),
            ));
        }
        let eff_signed = crate::util::effective_binary_signed(simple_type, props.decimal_signed);
        let is_unsigned_type = matches!(
            simple_type,
            DfdlSimpleType::UnsignedByte
                | DfdlSimpleType::UnsignedShort
                | DfdlSimpleType::UnsignedInt
                | DfdlSimpleType::UnsignedLong
                | DfdlSimpleType::NonNegativeInteger
        );
        let odd_pad = if props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Ibm4690Packed {
            0x0F
        } else {
            0x00
        };
        if props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Packed
            && eff_units == crate::schema::ir::LengthUnits::Bits
            && dynamic_len.is_some_and(|l| l > 0 && l.is_multiple_of(4) && l < 8)
        {
            if let Some(l) = dynamic_len {
                let rt_prefix = if rt_len_err_kind == DFDLErrorKind::Parse {
                    "Parse Error"
                } else {
                    "Schema Definition Error"
                };
                return Err(DFDLError::new(
                    rt_len_err_kind,
                    &alloc::format!(
                        "{}: The given length in bits ({}) must be at least 8 bits (1 digit + sign nibble) for binaryNumberRep=\"packed\"",
                        rt_prefix, l
                    ),
                ));
            }
        }
        let bytes = self.read_nibble_bytes(dynamic_len, props, odd_pad)?;
        let (is_neg, digits) = match props.binary_number_rep {
            crate::schema::ir::BinaryNumberRep::Ibm4690Packed => {
                let (neg, digs) = crate::util::decode_ibm4690_packed_str(&bytes)?;
                if neg && !eff_signed {
                    if is_unsigned_type {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Error in packed data: -{} out of range for type {}",
                                digs,
                                simple_type.xsd_name()
                            ),
                        ));
                    }
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        "Parse Error: Packed binary data is negative, but dfdl:decimalSigned is 'no'",
                    ));
                }
                (neg, digs)
            }
            _ => match crate::util::decode_packed_decimal_checked(
                &bytes,
                props.binary_packed_sign_codes(),
                props.binary_number_check_policy(),
                eff_signed,
            ) {
                Ok(res) => res,
                Err(e) if is_unsigned_type => {
                    if let Ok((true, digs)) = crate::util::decode_packed_decimal_checked(
                        &bytes,
                        props.binary_packed_sign_codes(),
                        props.binary_number_check_policy(),
                        true,
                    ) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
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
        Self::decimal_digits_to_dfdl_value(
            is_neg,
            &digits,
            simple_type,
            props.binary_decimal_virtual_point,
            "Parse Error: Error in packed data: ",
        )
    }

    fn parse_binary_bcd_number(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
    ) -> DFDLResult<DfdlValue> {
        if props.length_kind == crate::schema::ir::LengthKind::Implicit && dynamic_len.is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryNumberRep=\"bcd\"",
            ));
        }
        let bytes = self.read_nibble_bytes(dynamic_len, props, 0x00)?;
        if bytes.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Cannot parse binaryNumberRep=\"bcd\" from empty input",
            ));
        }
        let mut digits = String::with_capacity(bytes.len().saturating_mul(2));
        for &b in &bytes {
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            if high > 9 || low > 9 {
                let bad = if high > 9 { high } else { low };
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Invalid BCD digit '{}' (must be 0-9)", bad),
                ));
            }
            digits.push(core::char::from_digit(u32::from(high), 10).unwrap_or('0'));
            digits.push(core::char::from_digit(u32::from(low), 10).unwrap_or('0'));
        }
        let trimmed = digits.trim_start_matches('0');
        let norm = if trimmed.is_empty() { "0" } else { trimmed };
        Self::decimal_digits_to_dfdl_value(
            false,
            norm,
            simple_type,
            props.binary_decimal_virtual_point,
            "Parse Error: ",
        )
    }

    fn parse_binary_standard_int(
        &mut self,
        simple_type: DfdlSimpleType,
        requested_bits_opt: Option<usize>,
        int_byte_order: ByteOrder,
    ) -> DFDLResult<DfdlValue> {
        let default_bits = match simple_type {
            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 32,
            DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 64,
            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 16,
            _ => 8,
        };
        let bits = requested_bits_opt.unwrap_or(default_bits);
        let val_u64 = self.read_binary_bits(bits)?;
        Ok(crate::kernel::shared::binary_scalar::decode_binary_standard_int_bits(
            val_u64,
            simple_type,
            bits,
            int_byte_order,
        ))
    }

    fn parse_binary_boolean(
        &mut self,
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
        int_byte_order: ByteOrder,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<DfdlValue> {
        let bits = requested_bits_opt.unwrap_or(32);
        if bits == 0 || bits > 32 {
            return Err(DFDLError::new(
                rt_len_err_kind,
                &alloc::format!(
                    "Parse Error: binary xs:boolean length in bits must be 1..=32, got {}",
                    bits
                ),
            ));
        }
        let true_rep = crate::kernel::shared::binary_scalar::validate_binary_boolean_rep(
            props.binary_boolean_true_rep(),
            bits,
        )?;
        let false_rep = crate::kernel::shared::binary_scalar::validate_binary_boolean_rep(
            props.binary_boolean_false_rep(),
            bits,
        )?;
        if let (Some(t), Some(f)) = (true_rep, false_rep) {
            if t == f {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:binaryBooleanTrueRep and dfdl:binaryBooleanFalseRep must not be equal",
                ));
            }
        }
        let raw_u64 = self.read_binary_bits(bits)?;
        let is_true = crate::kernel::shared::binary_scalar::decode_binary_boolean_bits(
            raw_u64,
            bits,
            int_byte_order,
            true_rep,
            false_rep,
        )?;
        Ok(DfdlValue::Boolean(is_true))
    }

    fn parse_binary_float_or_double(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
        int_byte_order: ByteOrder,
        runtime_or_prefixed_len: bool,
    ) -> DFDLResult<DfdlValue> {
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Parse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        if simple_type == DfdlSimpleType::Float {
            let bits = requested_bits_opt.unwrap_or(32);
            if bits != 32 {
                let msg = alloc::format!(
                    "{}: binary xs:float must be 32 bits, got {} bits",
                    if runtime_or_prefixed_len { "Parse Error" } else { "Schema Definition Error" },
                    bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
            let val_u32 = self.read_binary_bits(bits)? as u32;
            let ordered =
                crate::kernel::shared::binary_scalar::reorder_float32_bits_parse(val_u32, int_byte_order);
            let f = match self.eff_binary_float_rep(props) {
                crate::schema::ir::BinaryFloatRep::Ibm390Hex => crate::util::decode_ibm390_f32(ordered)?,
                crate::schema::ir::BinaryFloatRep::Ieee => f32::from_bits(ordered),
            };
            Ok(DfdlValue::Float(f))
        } else {
            let bits = requested_bits_opt.unwrap_or(64);
            if bits != 64 {
                let msg = alloc::format!(
                    "{}: binary xs:double must be 64 bits, got {} bits",
                    if runtime_or_prefixed_len { "Parse Error" } else { "Schema Definition Error" },
                    bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
            let val_u64 = self.read_binary_bits(bits)?;
            let ordered =
                crate::kernel::shared::binary_scalar::reorder_float64_bits_parse(val_u64, int_byte_order);
            let d = match self.eff_binary_float_rep(props) {
                crate::schema::ir::BinaryFloatRep::Ibm390Hex => crate::util::decode_ibm390_f64(ordered),
                crate::schema::ir::BinaryFloatRep::Ieee => f64::from_bits(ordered),
            };
            Ok(DfdlValue::Double(d))
        }
    }

    fn parse_binary_hex_binary(
        &mut self,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        eff_units: crate::schema::ir::LengthUnits,
    ) -> DFDLResult<DfdlValue> {
        let imp_byte_len = if props.length_kind == crate::schema::ir::LengthKind::Implicit {
            let Some(l) = props.facets.max_length.or(props.facets.length) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: xs:hexBinary with lengthKind='implicit' requires xs:length or xs:maxLength facet",
                ));
            };
            Some(l)
        } else {
            None
        };
        if let Some(max_len) = self.schema.max_hex_binary_length_in_bytes() {
            let expected_bytes = if let Some(l) = imp_byte_len {
                Some(l)
            } else if eff_units == crate::schema::ir::LengthUnits::Bits {
                dynamic_len.map(|l| l.div_ceil(8))
            } else {
                dynamic_len
            };
            if let Some(exp_len) = expected_bytes {
                if exp_len > max_len {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                            exp_len, max_len
                        ),
                    ));
                }
            }
        }
        let mut bytes = Vec::new();
        if let Some(imp_len) = imp_byte_len {
            let need_bits = imp_len.saturating_mul(8);
            if self.reader.available_bits() < need_bits {
                return Err(self.reader.insufficient_bits_err(need_bits));
            }
            for _ in 0..imp_len {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if eff_units == crate::schema::ir::LengthUnits::Bits {
            if let Some(mut bits_left) = dynamic_len {
                if self.reader.available_bits() < bits_left {
                    return Err(self.reader.insufficient_bits_err(bits_left));
                }
                while bits_left > 0 {
                    let chunk = bits_left.min(8);
                    let val = self.read_binary_bits(chunk)? as u8;
                    let shift = 8usize.saturating_sub(chunk);
                    let byte_val =
                        if chunk < 8 && props.bit_order == BitOrder::MostSignificantBitFirst {
                            val.checked_shl(shift as u32).unwrap_or(0)
                        } else {
                            val
                        };
                    try_push(&mut bytes, byte_val)?;
                    bits_left = bits_left.saturating_sub(chunk);
                }
            } else if props.length_kind == crate::schema::ir::LengthKind::EndOfParent {
                while !self.reader.is_eof() {
                    let avail = self.reader.available_bits();
                    let chunk = avail.min(8);
                    if chunk == 0 {
                        break;
                    }
                    let val = self.read_binary_bits(chunk)? as u8;
                    let byte_val =
                        if chunk < 8 && props.bit_order == BitOrder::MostSignificantBitFirst {
                            val.checked_shl(8u32.saturating_sub(chunk as u32)).unwrap_or(0)
                        } else {
                            val
                        };
                    try_push(&mut bytes, byte_val)?;
                }
            } else {
                while !self.reader.is_eof() && !self.peek_any_in_scope_delimiter() {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
            }
        } else if props.length_kind == crate::schema::ir::LengthKind::EndOfParent
            && props.length_units == crate::schema::ir::LengthUnits::Characters
        {
            // DFDL §12.3.8: lengthUnits="characters" is ignored for hexBinary endOfParent.
            while !self.reader.is_eof() {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if let Some(len) = dynamic_len {
            let need_bits = len.saturating_mul(8);
            if self.reader.available_bits() < need_bits {
                return Err(self.reader.insufficient_bits_err(need_bits));
            }
            for _ in 0..len {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if props.length_kind == crate::schema::ir::LengthKind::EndOfParent {
            while !self.reader.is_eof() {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else {
            while !self.reader.is_eof() && !self.peek_any_in_scope_delimiter() {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        }
        if let Some(max_len) = self.schema.max_hex_binary_length_in_bytes() {
            if bytes.len() > max_len {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                        bytes.len(), max_len
                    ),
                ));
            }
        }
        Ok(DfdlValue::HexBinary(bytes))
    }

    fn parse_binary_string(
        &mut self,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
    ) -> DFDLResult<DfdlValue> {
        let explicit_len = dynamic_len.unwrap_or(0);
        let eff_char_bits = self.eff_encoding_char_bits(props);
        let (is_utf8_enc, default_char_bits) = {
            let enc = self.eff_encoding_ref(props);
            (*enc == crate::encoding::EncodingKind::Utf8, enc.char_bits())
        };
        if let Some(char_bits) = eff_char_bits.or(default_char_bits) {
            let sub_byte_enc = self.eff_encoding(props);
            let mut s = String::new();
            if let Some(l) = dynamic_len {
                let num_chars = match props.length_units {
                    crate::schema::ir::LengthUnits::Bits => l.checked_div(char_bits).unwrap_or(0),
                    _ => l,
                };
                for _ in 0..num_chars {
                    let val = self.read_binary_bits(char_bits)?;
                    s.push(crate::encoding::decode_sub_byte_char(val, &sub_byte_enc));
                }
            } else {
                while !self.reader.is_eof() {
                    if let Ok(val) = self.read_binary_bits(char_bits) {
                        s.push(crate::encoding::decode_sub_byte_char(val, &sub_byte_enc));
                    } else {
                        break;
                    }
                }
            }
            return Ok(DfdlValue::String(s));
        }
        let mut bytes = Vec::new();
        if props.length_units == crate::schema::ir::LengthUnits::Characters && is_utf8_enc {
            for _ in 0..explicit_len {
                let lead = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, lead)?;
                let extra = match lead {
                    0x00..=0x7F => 0,
                    0xC0..=0xDF => 1,
                    0xE0..=0xEF => 2,
                    0xF0..=0xF7 => 3,
                    _ => 0,
                };
                for _ in 0..extra {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
            }
        } else if props.length_units == crate::schema::ir::LengthUnits::Bits {
            let mut bits_left = explicit_len;
            while bits_left > 0 {
                let chunk = bits_left.min(8);
                let val = self.read_binary_bits(chunk)? as u8;
                let shift = 8usize.saturating_sub(chunk);
                let byte_val =
                    if chunk < 8 && props.bit_order == BitOrder::MostSignificantBitFirst {
                        val.checked_shl(shift as u32).unwrap_or(0)
                    } else {
                        val
                    };
                try_push(&mut bytes, byte_val)?;
                bits_left = bits_left.saturating_sub(chunk);
            }
        } else {
            for _ in 0..explicit_len {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        }
        let s = crate::encoding::decode_text_bytes(&bytes, self.eff_encoding_ref(props))?;
        Ok(DfdlValue::String(s))
    }

    fn parse_binary_decimal_or_integer(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        requested_bits_opt: Option<usize>,
        byte_orders: (ByteOrder, ByteOrder),
    ) -> DFDLResult<DfdlValue> {
        let (eff_byte_order, int_byte_order) = byte_orders;
        if props.length_kind == crate::schema::ir::LengthKind::Implicit && dynamic_len.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"implicit\" is not supported for binary {}",
                    simple_type.xsd_name()
                ),
            ));
        }
        let eff_signed = crate::util::effective_binary_signed(simple_type, props.decimal_signed);
        let eff_vp =
            crate::util::effective_virtual_point(simple_type, props.binary_decimal_virtual_point);
        let bits = requested_bits_opt.unwrap_or(32);
        let raw_dec = if bits <= 64 {
            let val_u64 = self.read_binary_bits(bits)?;
            let ordered = crate::util::order_integer_bytes(val_u64, bits, int_byte_order);
            let val_str = if eff_signed {
                alloc::format!("{}", sign_extend(ordered, bits))
            } else {
                alloc::format!("{}", ordered)
            };
            if eff_vp == 0 {
                val_str
            } else {
                Self::format_virtual_decimal_str(&val_str, eff_vp)
            }
        } else {
            let total_bytes = (bits.saturating_add(7)).checked_div(8).unwrap_or(0);
            let rem8 = bits.checked_rem(8).unwrap_or(0);
            let leading_bits = if rem8 == 0 { 8 } else { rem8 };
            let remaining_bits = if leading_bits < 8 {
                bits.saturating_sub(leading_bits)
            } else {
                bits
            };
            let full_bytes = remaining_bits.checked_div(8).unwrap_or(0);
            let mut raw_bytes = Vec::with_capacity(total_bytes);
            if eff_byte_order == ByteOrder::LittleEndian {
                for _ in 0..full_bytes {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
                if leading_bits < 8 {
                    let b = self.read_binary_bits(leading_bits)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
                raw_bytes.reverse();
            } else {
                if leading_bits < 8 {
                    let b = self.read_binary_bits(leading_bits)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
                for _ in 0..full_bytes {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
            }

            let first_byte = raw_bytes.first().copied().unwrap_or(0);
            let is_neg = if eff_signed {
                if leading_bits < 8 {
                    (first_byte & (1 << (leading_bits.saturating_sub(1)))) != 0
                } else {
                    (first_byte & 0x80) != 0
                }
            } else {
                false
            };

            if is_neg {
                for (i, b) in raw_bytes.iter_mut().enumerate() {
                    if i == 0 && leading_bits < 8 {
                        let mask =
                            (1u8.checked_shl(leading_bits as u32).unwrap_or(0)).saturating_sub(1);
                        *b = (!*b) & mask;
                    } else {
                        *b = !*b;
                    }
                }
                let mut carry = 1u16;
                for b in raw_bytes.iter_mut().rev() {
                    let sum = (*b as u16).saturating_add(carry);
                    *b = sum as u8;
                    carry = sum >> 8;
                }
            }

            let dec_str = Self::bytes_to_decimal_string(&raw_bytes);
            let val_str = if is_neg {
                alloc::format!("-{}", dec_str)
            } else {
                dec_str
            };
            Self::format_virtual_decimal_str(&val_str, eff_vp)
        };
        if simple_type == DfdlSimpleType::NonNegativeInteger && raw_dec.starts_with('-') {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Value {} is negative, out of range for type xs:nonNegativeInteger",
                    raw_dec
                ),
            ));
        }
        if matches!(
            simple_type,
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
        ) {
            if let Some((int_part, frac_part)) = raw_dec.split_once('.') {
                if !frac_part.chars().all(|c| c == '0') {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Value {} is not a valid {}",
                            raw_dec,
                            simple_type.xsd_name()
                        ),
                    ));
                }
                return Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(
                    int_part,
                )));
            }
        }
        Ok(DfdlValue::Decimal(raw_dec))
    }

    pub(in crate::kernel::parser) fn parse_binary_calendar(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        eff_units: crate::schema::ir::LengthUnits,
        runtime_or_prefixed_len: bool,
    ) -> DFDLResult<DfdlValue> {
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Parse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        let cal_rep = props.binary_calendar_rep();
        if matches!(
            cal_rep,
            crate::schema::ir::BinaryCalendarRep::BinarySeconds
                | crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds
        ) {
            if simple_type != DfdlSimpleType::DateTime {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: {:?} is only allowed for xs:dateTime, not {}",
                        cal_rep,
                        simple_type.xsd_name()
                    ),
                ));
            }
            if matches!(
                props.length_kind,
                crate::schema::ir::LengthKind::Delimited
                    | crate::schema::ir::LengthKind::EndOfParent
                    | crate::schema::ir::LengthKind::Pattern
            ) {
                let lk_name = match props.length_kind {
                    crate::schema::ir::LengthKind::Delimited => "delimited",
                    crate::schema::ir::LengthKind::EndOfParent => "endOfParent",
                    _ => "pattern",
                };
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"{}\" is not allowed with binaryCalendarRep=\"{}\"",
                        lk_name,
                        if cal_rep == crate::schema::ir::BinaryCalendarRep::BinarySeconds {
                            "binarySeconds"
                        } else {
                            "binaryMilliseconds"
                        }
                    ),
                ));
            }
            if let Some(l) = dynamic_len {
                let bits = match props.length_units {
                    crate::schema::ir::LengthUnits::Bits => l,
                    _ => l.saturating_mul(8),
                };
                let expected_bits =
                    if cal_rep == crate::schema::ir::BinaryCalendarRep::BinarySeconds {
                        32
                    } else {
                        64
                    };
                if bits != expected_bits {
                    return Err(DFDLError::new(
                        rt_len_err_kind,
                        &alloc::format!(
                            "{}: {:?} requires exact length of {} bits, got {} bits",
                            if runtime_or_prefixed_len { "Parse Error" } else { "Schema Definition Error" },
                            cal_rep, expected_bits, bits
                        ),
                    ));
                }
            }
        } else if matches!(
            cal_rep,
            crate::schema::ir::BinaryCalendarRep::Packed
                | crate::schema::ir::BinaryCalendarRep::Bcd
                | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed
        ) {
            if !props.calendar_pattern_kind_explicit() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: calendarPatternKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
            if props.length_kind == crate::schema::ir::LengthKind::Implicit && dynamic_len.is_none()
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
        }

        let mut small_bytes = [0u8; 64];
        let mut small_len: usize = 0;
        let mut heap_bytes: Vec<u8> = Vec::new();
        let mut use_heap = false;
        let push_byte = |b: u8,
                         small_bytes: &mut [u8; 64],
                         small_len: &mut usize,
                         heap_bytes: &mut Vec<u8>,
                         use_heap: &mut bool|
         -> DFDLResult<()> {
            if !*use_heap {
                if let Some(slot) = small_bytes.get_mut(*small_len) {
                    *slot = b;
                    *small_len = small_len.saturating_add(1);
                    return Ok(());
                }
                for &sb in small_bytes.iter() {
                    try_push(heap_bytes, sb)?;
                }
                *use_heap = true;
            }
            try_push(heap_bytes, b)
        };
        let mut odd_nibbles = false;
        if let Some(l) = dynamic_len {
            if matches!(
                cal_rep,
                crate::schema::ir::BinaryCalendarRep::Packed
                    | crate::schema::ir::BinaryCalendarRep::Bcd
                    | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed
            ) {
                let rt_prefix = if runtime_or_prefixed_len {
                    "Parse Error"
                } else {
                    "Schema Definition Error"
                };
                if l == 0 {
                    return Err(DFDLError::new(
                        rt_len_err_kind,
                        &alloc::format!(
                            "{}: Length in bits 0 out of range for packed/BCD calendar",
                            rt_prefix
                        ),
                    ));
                }
                if eff_units == crate::schema::ir::LengthUnits::Bits && !l.is_multiple_of(4) {
                    return Err(DFDLError::new(
                        rt_len_err_kind,
                        &alloc::format!(
                            "{}: The given length ({} bits) must be a multiple of 4 when using packed binary formats",
                            rt_prefix, l
                        ),
                    ));
                }
                if eff_units == crate::schema::ir::LengthUnits::Bits
                    && cal_rep == crate::schema::ir::BinaryCalendarRep::Packed
                    && l < 8
                {
                    return Err(DFDLError::new(
                        rt_len_err_kind,
                        &alloc::format!(
                            "{}: Packed binary calendar length ({} bits) must be at least 8 bits",
                            rt_prefix, l
                        ),
                    ));
                }
            }
            let needed_bits = match eff_units {
                crate::schema::ir::LengthUnits::Bits => l,
                _ => l.saturating_mul(8),
            };
            if self.reader.available_bits() < needed_bits {
                return Err(self.reader.insufficient_bits_err(needed_bits));
            }
            if eff_units == crate::schema::ir::LengthUnits::Bits && !needed_bits.is_multiple_of(8) {
                // 8k + 4 bits (odd nibble count): read leading 4-bit nibble first without
                // over-reading 4 extra stream bits, and skip its dummy high 0-nibble below.
                odd_nibbles = true;
                let lead = self.read_binary_bits(4)? as u8;
                push_byte(
                    lead & 0x0F,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
            let full_bytes = needed_bits / 8;
            for _ in 0..full_bytes {
                let b = self.read_binary_bits(8)? as u8;
                push_byte(
                    b,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
        } else if props.length_kind == crate::schema::ir::LengthKind::Implicit
            && matches!(
                cal_rep,
                crate::schema::ir::BinaryCalendarRep::BinarySeconds
                    | crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds
            )
        {
            let len_bytes = if cal_rep == crate::schema::ir::BinaryCalendarRep::BinarySeconds {
                4usize
            } else {
                8usize
            };
            let needed_bits = len_bytes.saturating_mul(8);
            if self.reader.available_bits() < needed_bits {
                return Err(self.reader.insufficient_bits_err(needed_bits));
            }
            for _ in 0..len_bytes {
                let b = self.read_binary_bits(8)? as u8;
                push_byte(
                    b,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
        } else {
            loop {
                let mut matched_in_scope = false;
                if let Some(term) = props.terminator_str() {
                    if !term.is_empty() && self.peek_literal_delimiter(term) {
                        matched_in_scope = true;
                    }
                }
                if !matched_in_scope && self.peek_any_in_scope_delimiter() {
                    matched_in_scope = true;
                }
                if matched_in_scope {
                    break;
                }
                let Ok(b) = self.read_binary_bits(8) else {
                    break;
                };
                push_byte(
                    b as u8,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
        }
        let bytes: &[u8] = if use_heap {
            &heap_bytes
        } else {
            small_bytes.get(..small_len).unwrap_or(&[])
        };

        let s = match cal_rep {
            crate::schema::ir::BinaryCalendarRep::Packed => {
                let digits = Self::decode_packed_calendar_digits(bytes, odd_nibbles, props, simple_type)?;
                self.parse_calendar_from_digits(&digits, props, simple_type)?
            }
            crate::schema::ir::BinaryCalendarRep::Ibm4690Packed => {
                let digits = Self::decode_ibm4690_calendar_digits(bytes, odd_nibbles, simple_type)?;
                self.parse_calendar_from_digits(&digits, props, simple_type)?
            }
            crate::schema::ir::BinaryCalendarRep::Bcd => {
                let mut stack_digits = [0u8; 64];
                if bytes.len() <= 32 {
                    let digit_len = Self::decode_bcd_calendar_digits_stack(
                        bytes,
                        odd_nibbles,
                        simple_type,
                        &mut stack_digits,
                    )?;
                    let digit_slice = core::str::from_utf8(
                        stack_digits.get(..digit_len).unwrap_or(&[]),
                    )
                    .map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Invalid ASCII BCD digit byte",
                        )
                    })?;
                    self.parse_calendar_from_digits(digit_slice, props, simple_type)?
                } else {
                    let digits = Self::decode_bcd_calendar_digits(bytes, odd_nibbles, simple_type)?;
                    self.parse_calendar_from_digits(&digits, props, simple_type)?
                }
            }
            crate::schema::ir::BinaryCalendarRep::BinarySeconds
            | crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds => {
                let eff_bo = self.eff_byte_order(props);
                Self::parse_binary_seconds_or_millis(bytes, props, simple_type, eff_bo)?
            }
        };
        match simple_type {
            DfdlSimpleType::DateTime => Ok(DfdlValue::DateTime(s)),
            DfdlSimpleType::Date => Ok(DfdlValue::Date(s)),
            _ => Ok(DfdlValue::Time(s)),
        }
    }

    fn decode_packed_calendar_digits(
        bytes: &[u8],
        odd_nibbles: bool,
        props: &ResolvedProperties,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        if bytes.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Cannot parse calendar from empty packed bytes",
            ));
        }
        let mut digits = String::with_capacity(bytes.len().saturating_mul(2));
        let mut all_zero = true;
        let mut sign_nibble = 0u8;
        for (i, &b) in bytes.iter().enumerate() {
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            if i.saturating_add(1) == bytes.len() {
                if !odd_nibbles || i > 0 {
                    if high > 9 {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Invalid high nibble in packed calendar sign byte",
                        ));
                    }
                    if high != 0 {
                        all_zero = false;
                    }
                    digits.push((b'0'.saturating_add(high)) as char);
                }
                sign_nibble = low;
            } else {
                if (!odd_nibbles || i > 0) && high > 9 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Invalid nibble in packed calendar data",
                    ));
                }
                if low > 9 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Invalid nibble in packed calendar data",
                    ));
                }
                if (!odd_nibbles || i > 0) && high != 0 {
                    all_zero = false;
                }
                if low != 0 {
                    all_zero = false;
                }
                if !odd_nibbles || i > 0 {
                    digits.push((b'0'.saturating_add(high)) as char);
                }
                digits.push((b'0'.saturating_add(low)) as char);
            }
        }
        if digits.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Packed binary calendar must contain at least one digit nibble",
            ));
        }
        let is_neg = crate::util::validate_packed_sign_nibble(
            sign_nibble,
            all_zero,
            props.binary_packed_sign_codes(),
            props.binary_number_check_policy(),
            true,
        )?;
        if is_neg {
            let type_name = simple_type.xsd_name();
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Unable to parse {} from negative packed number", type_name),
            ));
        }
        Ok(digits)
    }

    fn decode_ibm4690_calendar_digits(
        bytes: &[u8],
        odd_nibbles: bool,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        let type_name = simple_type.xsd_name();
        let mut digits = String::with_capacity(bytes.len().saturating_mul(2));
        let mut saw_digits = false;
        for (i, &b) in bytes.iter().enumerate() {
            let nibbles = if odd_nibbles && i == 0 {
                [None, Some(b & 0x0F)]
            } else {
                [Some((b >> 4) & 0x0F), Some(b & 0x0F)]
            };
            for nib in nibbles.into_iter().flatten() {
                if nib == 0x0F {
                    if saw_digits {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Unable to parse {} from IBM 4690 packed calendar: unexpected 0xF pad nibble after digits",
                                type_name
                            ),
                        ));
                    }
                } else if nib <= 9 {
                    saw_digits = true;
                    digits.push(core::char::from_digit(u32::from(nib), 10).unwrap_or('0'));
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Unable to parse {} from IBM 4690 packed calendar: invalid nibble",
                            type_name
                        ),
                    ));
                }
            }
        }
        if !saw_digits {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from IBM 4690 packed calendar: no digits found",
                    type_name
                ),
            ));
        }
        Ok(digits)
    }

    fn decode_bcd_calendar_digits_stack(
        bytes: &[u8],
        odd_nibbles: bool,
        simple_type: DfdlSimpleType,
        out: &mut [u8; 64],
    ) -> DFDLResult<usize> {
        if bytes.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Cannot parse calendar from empty BCD bytes",
            ));
        }
        let mut pos: usize = 0;
        for (i, &b) in bytes.iter().enumerate() {
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            if (!odd_nibbles || i > 0) && high > 9 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Unable to parse {} from packed data: Invalid high nibble",
                        simple_type.xsd_name()
                    ),
                ));
            }
            if low > 9 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid low nibble",
                ));
            }
            if !odd_nibbles || i > 0 {
                if let Some(slot) = out.get_mut(pos) {
                    *slot = b'0'.saturating_add(high);
                    pos = pos.saturating_add(1);
                }
            }
            if let Some(slot) = out.get_mut(pos) {
                *slot = b'0'.saturating_add(low);
                pos = pos.saturating_add(1);
            }
        }
        Ok(pos)
    }

    fn decode_bcd_calendar_digits(
        bytes: &[u8],
        odd_nibbles: bool,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        if bytes.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Cannot parse calendar from empty BCD bytes",
            ));
        }
        let mut digits = String::new();
        for (i, &b) in bytes.iter().enumerate() {
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            if (!odd_nibbles || i > 0) && high > 9 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Unable to parse {} from packed data: Invalid high nibble",
                        simple_type.xsd_name()
                    ),
                ));
            }
            if low > 9 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid low nibble",
                ));
            }
            if !odd_nibbles || i > 0 {
                digits.push(core::char::from_digit(u32::from(high), 10).unwrap_or('0'));
            }
            digits.push(core::char::from_digit(u32::from(low), 10).unwrap_or('0'));
        }
        Ok(digits)
    }
}
