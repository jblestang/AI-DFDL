//! Binary representation and binary calendar unparsing methods.

extern crate alloc;
use alloc::vec::Vec;

use super::super::framing::fill_byte_value;
use super::super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::io::traits::{BitOrder, ByteOrder, ByteSink};
use crate::schema::ir::ResolvedProperties;

impl<'a, S: ByteSink> UnparserEngine<'a, S> {
    pub(crate) fn unparse_binary_value(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let explicit_len_opt = self.resolve_explicit_length(props)?;
        let requested_bits_opt = explicit_len_opt.map(|len| match props.length_units {
            crate::schema::ir::LengthUnits::Bits => len,
            crate::schema::ir::LengthUnits::Bytes | crate::schema::ir::LengthUnits::Characters => {
                len.saturating_mul(8)
            }
        });

        if props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Binary {
            if let Some(bits) = requested_bits_opt {
                let is_unsigned_int = matches!(
                    val,
                    DfdlValue::UnsignedByte(_)
                        | DfdlValue::UnsignedShort(_)
                        | DfdlValue::UnsignedInt(_)
                        | DfdlValue::UnsignedLong(_)
                ) || (matches!(val, DfdlValue::Decimal(_)) && !props.decimal_signed);
                let is_signed_int = matches!(
                    val,
                    DfdlValue::Byte(_)
                        | DfdlValue::Short(_)
                        | DfdlValue::Int(_)
                        | DfdlValue::Long(_)
                ) || (matches!(val, DfdlValue::Decimal(_)) && props.decimal_signed);

                if is_unsigned_int && bits == 0 {
                    let msg = alloc::format!(
                        "Unparse Error: unsigned binary number: minimum length is 1 bit(s), but {} out of range",
                        bits
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }

                if is_signed_int
                    && bits < 2
                    && (bits == 0 || self.schema.disallow_signed_integer_length_1bit)
                {
                    let msg = alloc::format!(
                        "Unparse Error: signed binary number: minimum length is 2 bit(s), but {} out of range",
                        bits
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }

                let (min_bits, max_bits, type_name) = match val {
                    DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => (1, 8, "Byte"),
                    DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => (1, 16, "Short"),
                    DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => (1, 32, "Int"),
                    DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) => (1, 64, "Long"),
                    _ => (0, 0, ""),
                };
                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {}",
                        bits,
                        min_bits,
                        max_bits,
                        type_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        match props.binary_number_rep {
            crate::schema::ir::BinaryNumberRep::Packed => {
                let val_i64 = match val {
                    DfdlValue::Int(v) => *v as i64,
                    DfdlValue::Long(v) => *v,
                    DfdlValue::Short(v) => *v as i64,
                    DfdlValue::Byte(v) => *v as i64,
                    DfdlValue::UnsignedInt(v) => *v as i64,
                    DfdlValue::UnsignedLong(v) => *v as i64,
                    DfdlValue::UnsignedShort(v) => *v as i64,
                    DfdlValue::UnsignedByte(v) => *v as i64,
                    DfdlValue::Decimal(s) | DfdlValue::String(s) => {
                        let parsed = s.parse::<f64>().map_err(|_| {
                            DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!("Invalid decimal: {}", s),
                            )
                        })?;
                        let scale = props.binary_decimal_virtual_point;
                        let mut multiplier = 1.0f64;
                        if scale >= 0 {
                            for _ in 0..scale {
                                multiplier *= 10.0;
                            }
                        } else {
                            for _ in 0..scale.unsigned_abs() {
                                multiplier /= 10.0;
                            }
                        }
                        let prod = parsed * multiplier;
                        let rounded = if prod >= 0.0 { prod + 0.5 } else { prod - 0.5 };
                        rounded as i64
                    }
                    _ => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!("Cannot unparse {:?} as packed decimal", val),
                        ));
                    }
                };
                let bytes = crate::util::encode_packed_decimal(val_i64);
                let min_bytes = requested_bits_opt.map(|b| b.saturating_add(7) / 8);
                let final_bytes = if let Some(target) = min_bytes {
                    if bytes.len() < target {
                        let pad = target.saturating_sub(bytes.len());
                        let mut padded = alloc::vec![0u8; pad];
                        padded.extend_from_slice(&bytes);
                        padded
                    } else {
                        bytes
                    }
                } else {
                    bytes
                };
                self.writer.write_bytes(&final_bytes)?;
                return Ok(());
            }
            crate::schema::ir::BinaryNumberRep::Ibm4690Packed => {
                let val_i64 = match val {
                    DfdlValue::Int(v) => *v as i64,
                    DfdlValue::Long(v) => *v,
                    DfdlValue::Short(v) => *v as i64,
                    DfdlValue::Byte(v) => *v as i64,
                    DfdlValue::UnsignedInt(v) => *v as i64,
                    DfdlValue::UnsignedLong(v) => *v as i64,
                    DfdlValue::UnsignedShort(v) => *v as i64,
                    DfdlValue::UnsignedByte(v) => *v as i64,
                    DfdlValue::Decimal(s) | DfdlValue::String(s) => {
                        let parsed = s.parse::<f64>().map_err(|_| {
                            DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!("Invalid decimal: {}", s),
                            )
                        })?;
                        let scale = props.binary_decimal_virtual_point;
                        let mut multiplier = 1.0f64;
                        if scale >= 0 {
                            for _ in 0..scale {
                                multiplier *= 10.0;
                            }
                        } else {
                            for _ in 0..scale.unsigned_abs() {
                                multiplier /= 10.0;
                            }
                        }
                        let prod = parsed * multiplier;
                        let rounded = if prod >= 0.0 { prod + 0.5 } else { prod - 0.5 };
                        rounded as i64
                    }
                    _ => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!("Cannot unparse {:?} as ibm4690 packed decimal", val),
                        ));
                    }
                };
                let bytes = crate::util::encode_ibm4690_packed(val_i64);
                let min_bytes = requested_bits_opt.map(|b| b.saturating_add(7) / 8);
                let final_bytes = if let Some(target) = min_bytes {
                    if bytes.len() < target {
                        let pad = target.saturating_sub(bytes.len());
                        let mut padded = alloc::vec![0xFFu8; pad];
                        padded.extend_from_slice(&bytes);
                        padded
                    } else {
                        bytes
                    }
                } else {
                    bytes
                };
                self.writer.write_bytes(&final_bytes)?;
                return Ok(());
            }
            crate::schema::ir::BinaryNumberRep::Bcd => {
                let val_u64 = match val {
                    DfdlValue::UnsignedInt(v) => *v as u64,
                    DfdlValue::UnsignedLong(v) => *v,
                    DfdlValue::UnsignedShort(v) => *v as u64,
                    DfdlValue::UnsignedByte(v) => *v as u64,
                    DfdlValue::Int(v) => {
                        if *v < 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: bcd only positive, cannot be negative: {}",
                                    v
                                ),
                            ));
                        }
                        *v as u64
                    }
                    DfdlValue::Long(v) => {
                        if *v < 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: bcd only positive, cannot be negative: {}",
                                    v
                                ),
                            ));
                        }
                        *v as u64
                    }
                    DfdlValue::Short(v) => {
                        if *v < 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: bcd only positive, cannot be negative: {}",
                                    v
                                ),
                            ));
                        }
                        *v as u64
                    }
                    DfdlValue::Byte(v) => {
                        if *v < 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: bcd only positive, cannot be negative: {}",
                                    v
                                ),
                            ));
                        }
                        *v as u64
                    }
                    DfdlValue::Decimal(s) | DfdlValue::String(s) => {
                        let parsed = s.parse::<f64>().map_err(|_| {
                            DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!("Invalid decimal: {}", s),
                            )
                        })?;
                        if parsed < 0.0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: bcd only positive, cannot be negative: {}",
                                    parsed
                                ),
                            ));
                        }
                        let scale = props.binary_decimal_virtual_point;
                        let mut multiplier = 1.0f64;
                        if scale >= 0 {
                            for _ in 0..scale {
                                multiplier *= 10.0;
                            }
                        } else {
                            for _ in 0..scale.unsigned_abs() {
                                multiplier /= 10.0;
                            }
                        }
                        let prod = parsed * multiplier;
                        let rounded = prod + 0.5;
                        rounded as u64
                    }
                    _ => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!("Cannot unparse {:?} as bcd", val),
                        ));
                    }
                };
                let min_bytes = requested_bits_opt.map(|b| b.saturating_add(7) / 8);
                let bytes = crate::util::encode_bcd(val_u64, min_bytes)?;
                self.writer.write_bytes(&bytes)?;
                return Ok(());
            }
            _ => {}
        }

        let eff_byte_order = self.eff_byte_order(props);
        let needs_byte_swap = eff_byte_order == ByteOrder::LittleEndian
            && props.bit_order == BitOrder::MostSignificantBitFirst;

        match val {
            DfdlValue::Int(v) => {
                let bits = requested_bits_opt.unwrap_or(32);
                let raw_u64 = (*v as u32) as u64;
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            DfdlValue::Long(v) => {
                let bits = requested_bits_opt.unwrap_or(64);
                let raw_u64 = *v as u64;
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else if bits == 32 {
                    raw_u64 & 0xFFFF_FFFF
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            DfdlValue::Short(v) => {
                let bits = requested_bits_opt.unwrap_or(16);
                let raw_u64 = (*v as u16) as u64;
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            DfdlValue::Byte(v) => {
                let bits = requested_bits_opt.unwrap_or(8);
                self.writer.write_bits((*v as u8) as u64, bits)
            }
            DfdlValue::UnsignedInt(v) => {
                let bits = requested_bits_opt.unwrap_or(32);
                let raw_u64 = *v as u64;
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            DfdlValue::UnsignedLong(v) => {
                let bits = requested_bits_opt.unwrap_or(64);
                let raw_u64 = *v;
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            DfdlValue::UnsignedShort(v) => {
                let bits = requested_bits_opt.unwrap_or(16);
                let raw_u64 = *v as u64;
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            DfdlValue::UnsignedByte(v) => {
                let bits = requested_bits_opt.unwrap_or(8);
                self.writer.write_bits(*v as u64, bits)
            }
            DfdlValue::Boolean(b) => {
                let bits = requested_bits_opt.unwrap_or(32);
                let mask = if bits >= 64 {
                    u64::MAX
                } else {
                    (1u64 << bits).wrapping_sub(1)
                };
                let raw_val: u64 = if *b {
                    match props.binary_boolean_true_rep() {
                        crate::schema::ir::BinaryBooleanRep::Value(t) => (t as u64) & mask,
                        crate::schema::ir::BinaryBooleanRep::Empty => {
                            match props.binary_boolean_false_rep() {
                                crate::schema::ir::BinaryBooleanRep::Value(f) => (!f as u64) & mask,
                                _ => 1 & mask,
                            }
                        }
                        crate::schema::ir::BinaryBooleanRep::NotSpecified => 1 & mask,
                    }
                } else {
                    match props.binary_boolean_false_rep() {
                        crate::schema::ir::BinaryBooleanRep::Value(f) => (f as u64) & mask,
                        crate::schema::ir::BinaryBooleanRep::Empty => {
                            match props.binary_boolean_true_rep() {
                                crate::schema::ir::BinaryBooleanRep::Value(t) => (!t as u64) & mask,
                                _ => 0,
                            }
                        }
                        crate::schema::ir::BinaryBooleanRep::NotSpecified => 0,
                    }
                };
                let ordered = if needs_byte_swap {
                    match bits {
                        16 => (raw_val as u16).swap_bytes() as u64,
                        24 => {
                            let b0 = raw_val & 0xFF;
                            let b1 = (raw_val >> 8) & 0xFF;
                            let b2 = (raw_val >> 16) & 0xFF;
                            (b0 << 16) | (b1 << 8) | b2
                        }
                        32 => (raw_val as u32).swap_bytes() as u64,
                        64 => raw_val.swap_bytes(),
                        _ => raw_val,
                    }
                } else {
                    raw_val
                };
                self.writer.write_bits(ordered, bits)
            }
            DfdlValue::Float(f) => {
                let bits = if needs_byte_swap {
                    f.to_bits().swap_bytes()
                } else {
                    f.to_bits()
                };
                self.writer.write_bits(bits as u64, 32)
            }
            DfdlValue::Double(d) => {
                let bits = if needs_byte_swap {
                    d.to_bits().swap_bytes()
                } else {
                    d.to_bits()
                };
                self.writer.write_bits(bits, 64)
            }
            DfdlValue::HexBinary(b) => {
                if props.length_kind == crate::schema::ir::LengthKind::Explicit
                    && props.length_units == crate::schema::ir::LengthUnits::Bits
                {
                    if let Some(target_bits) = requested_bits_opt {
                        let max_bytes = target_bits.div_ceil(8);
                        if b.len() > max_bytes {
                            let actual_bits = b.len().saturating_mul(8);
                            let msg = alloc::format!(
                                "Unparse Error: Blob length {} bits exceeds {} bits",
                                actual_bits, target_bits
                            );
                            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                        }
                        let full_bytes = target_bits.checked_div(8).unwrap_or(0);
                        let rem_bits = target_bits.checked_rem(8).unwrap_or(0);
                        let need_fill = b.len() < full_bytes || (rem_bits > 0 && b.len() <= full_bytes);
                        let fill = if need_fill { fill_byte_value(props)? } else { 0 };
                        for i in 0..full_bytes {
                            let byte_val = b.get(i).copied().map_or(fill, u64::from);
                            self.writer.write_bits(byte_val, 8)?;
                        }
                        if rem_bits > 0 {
                            let raw_tail = b.get(full_bytes).copied().unwrap_or(fill as u8);
                            let tail_bits = if props.bit_order == BitOrder::MostSignificantBitFirst {
                                let shift = 8usize.saturating_sub(rem_bits);
                                u64::from(raw_tail >> shift)
                            } else {
                                let mask = 1u8.checked_shl(rem_bits as u32).unwrap_or(0).wrapping_sub(1);
                                u64::from(raw_tail & mask)
                            };
                            self.writer.write_bits(tail_bits, rem_bits)?;
                        }
                        return Ok(());
                    }
                }
                let fill = fill_byte_value(props)?;
                let target_bytes = if props.length_kind == crate::schema::ir::LengthKind::Explicit {
                    self.resolve_explicit_length(props)?.map(|target_len| match props.length_units {
                        crate::schema::ir::LengthUnits::Bits => target_len.div_ceil(8),
                        _ => target_len,
                    })
                } else if props.length_kind == crate::schema::ir::LengthKind::Implicit {
                    props
                        .facets
                        .length
                        .or(props.facets.max_length)
                        .or(props.facets.min_length)
                } else if props.length_kind == crate::schema::ir::LengthKind::Delimited {
                    props.facets.min_length
                } else {
                    None
                };
                if let Some(target) = target_bytes {
                    if b.len() > target {
                        let actual_bits = b.len().saturating_mul(8);
                        let target_bits = match (props.length_kind, props.length_units) {
                            (crate::schema::ir::LengthKind::Explicit, crate::schema::ir::LengthUnits::Bits) => {
                                self.resolve_explicit_length(props)?.unwrap_or(target.saturating_mul(8))
                            }
                            _ => target.saturating_mul(8),
                        };
                        let msg = alloc::format!(
                            "Unparse Error: Blob length {} bits exceeds {} bits",
                            actual_bits, target_bits
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                    }
                    for &byte in b {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                    if b.len() < target {
                        for _ in 0..(target.saturating_sub(b.len())) {
                            self.writer.write_bits(fill as u64, 8)?;
                        }
                    }
                } else {
                    for &byte in b {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                }
                Ok(())
            }
            DfdlValue::String(s) => {
                let clean = s.trim();
                if clean.len() % 2 == 0
                    && !clean.is_empty()
                    && clean.chars().all(|c| c.is_ascii_hexdigit())
                {
                    let b_arr = clean.as_bytes();
                    for i in (0..b_arr.len()).step_by(2) {
                        if let (Some(&b1), Some(&b2)) =
                            (b_arr.get(i), b_arr.get(i.saturating_add(1)))
                        {
                            if let (Some(h1), Some(h2)) =
                                ((b1 as char).to_digit(16), (b2 as char).to_digit(16))
                            {
                                self.writer.write_bits(((h1 << 4) | h2) as u64, 8)?;
                            }
                        }
                    }
                    Ok(())
                } else if let Ok(val_i64) = clean.parse::<i64>() {
                    let bits = requested_bits_opt.unwrap_or(32);
                    let val_u64 = match eff_byte_order {
                        ByteOrder::BigEndian => {
                            (val_i64 as u64)
                                & (if bits == 64 {
                                    u64::MAX
                                } else {
                                    (1u64 << bits).wrapping_sub(1)
                                })
                        }
                        ByteOrder::LittleEndian => match bits {
                            32 => (val_i64 as u32).swap_bytes() as u64,
                            64 => (val_i64 as u64).swap_bytes(),
                            _ => val_i64 as u64,
                        },
                    };
                    self.writer.write_bits(val_u64, bits)
                } else {
                    for &byte in s.as_bytes() {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                    Ok(())
                }
            }
            DfdlValue::Decimal(s) => {
                let is_prefixed_unbounded = props.length_kind
                    == crate::schema::ir::LengthKind::Prefixed
                    && requested_bits_opt.is_none();
                let target_bits = requested_bits_opt.unwrap_or(32);
                let is_large_or_exact =
                    target_bits > 64 || is_prefixed_unbounded || (target_bits.is_multiple_of(8) && s.len() > 15);
                if is_large_or_exact {
                    let is_be = eff_byte_order == ByteOrder::BigEndian;
                    if is_prefixed_unbounded {
                        let bytes = decimal_str_to_twos_complement_bytes(
                            s,
                            props.binary_decimal_virtual_point,
                            None,
                            props.decimal_signed,
                            is_be,
                        )?;
                        for byte in bytes {
                            self.writer.write_bits(byte as u64, 8)?;
                        }
                        return Ok(());
                    }
                    let num_bytes = target_bits.div_ceil(8);
                    let mut bytes = decimal_str_to_twos_complement_bytes(
                        s,
                        props.binary_decimal_virtual_point,
                        Some(num_bytes),
                        props.decimal_signed,
                        true,
                    )?;
                    if !is_be {
                        bytes.reverse();
                    }
                    let rem8 = target_bits.checked_rem(8).unwrap_or(0);
                    if rem8 == 0 {
                        for byte in bytes {
                            self.writer.write_bits(byte as u64, 8)?;
                        }
                    } else if let Some((&first, rest)) = bytes.split_first() {
                        let mask = 1u8.checked_shl(rem8 as u32).unwrap_or(0).wrapping_sub(1);
                        self.writer.write_bits((first & mask) as u64, rem8)?;
                        for &byte in rest {
                            self.writer.write_bits(byte as u64, 8)?;
                        }
                    }
                    return Ok(());
                }
                let parsed = s.parse::<f64>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Invalid decimal: {}", s),
                    )
                })?;
                let scale = props.binary_decimal_virtual_point;
                let mut multiplier = 1.0f64;
                if scale >= 0 {
                    for _ in 0..scale {
                        multiplier *= 10.0;
                    }
                } else {
                    for _ in 0..scale.unsigned_abs() {
                        multiplier /= 10.0;
                    }
                }
                let prod = parsed * multiplier;
                let rounded = if prod >= 0.0 { prod + 0.5 } else { prod - 0.5 };
                let val_i64 = rounded as i64;
                let bits = target_bits;
                let raw_u64 = if bits >= 64 {
                    val_i64 as u64
                } else {
                    (val_i64 as u64) & ((1u64 << bits).wrapping_sub(1))
                };
                let ordered = match eff_byte_order {
                    ByteOrder::BigEndian => raw_u64,
                    ByteOrder::LittleEndian => match bits {
                        16 => (raw_u64 as u16).swap_bytes() as u64,
                        24 => {
                            let b0 = raw_u64 & 0xFF;
                            let b1 = (raw_u64 >> 8) & 0xFF;
                            let b2 = (raw_u64 >> 16) & 0xFF;
                            (b0 << 16) | (b1 << 8) | b2
                        }
                        32 => (raw_u64 as u32).swap_bytes() as u64,
                        64 => raw_u64.swap_bytes(),
                        _ => raw_u64,
                    },
                };
                self.writer.write_bits(ordered, bits)
            }
            DfdlValue::DateTime(s)
            | DfdlValue::Date(s)
            | DfdlValue::Time(s) => {
                self.unparse_binary_calendar(s, props)
            }
        }
    }

    pub(crate) fn unparse_binary_calendar(
        &mut self,
        s_val: &str,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let requested_bytes = self.resolve_explicit_length(props)?.map(|len| match props.length_units {
            crate::schema::ir::LengthUnits::Bits => len.saturating_add(7) / 8,
            _ => len,
        });

        match props.binary_calendar_rep() {
            crate::schema::ir::BinaryCalendarRep::Bcd
            | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed => {
                let mut stack_digits = [0u8; 64];
                let heap_digits: Vec<u8>;
                let digits: &[u8] = if props.calendar_pattern_str().is_none_or(str::is_empty) {
                    let mut n = 0;
                    for b in s_val.bytes() {
                        if b.is_ascii_digit() {
                            if let Some(slot) = stack_digits.get_mut(n) {
                                *slot = b.saturating_sub(b'0');
                                n = n.saturating_add(1);
                            }
                        }
                    }
                    stack_digits.get(..n).unwrap_or(&[])
                } else {
                    let pat = props.calendar_pattern_str().unwrap_or("");
                    let dyn_lang;
                    let lang_ref: Option<&str> = match props.calendar_language_prop() {
                        Some(crate::schema::ir::DfdlProp::Constant(c)) => Some(c.as_str()),
                        Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                            let mut ctx = self.make_expr_context();
                            dyn_lang = crate::expr::eval_expr(&expr.ast, &mut ctx)
                                .ok()
                                .map(|v| alloc::format!("{}", v));
                            dyn_lang.as_deref()
                        }
                        None => None,
                    };
                    let dyn_tz;
                    let tz_ref: Option<&str> = match props.calendar_time_zone_prop() {
                        Some(crate::schema::ir::DfdlProp::Constant(c)) => Some(c.as_str()),
                        Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                            let mut ctx = self.make_expr_context();
                            dyn_tz = crate::expr::eval_expr(&expr.ast, &mut ctx)
                                .ok()
                                .map(|v| alloc::format!("{}", v));
                            dyn_tz.as_deref()
                        }
                        None => None,
                    };
                    // Fast-path: When calendarPattern is standard time format "hhmmss" or "HHmmss"
                    // and s_val is a standard XML time "hh:mm:ss" without tz/language override,
                    // the BCD digits are simply the decimal digits of s_val in order.
                    // This bypasses format_calendar_with_pattern and avoids String allocation.
                    if matches!(pat, "hhmmss" | "HHmmss")
                        && lang_ref.is_none()
                        && tz_ref.is_none()
                        && s_val.len() >= 8
                        && s_val.as_bytes().get(2) == Some(&b':')
                        && s_val.as_bytes().get(5) == Some(&b':')
                    {
                        let mut n = 0;
                        if let Some(prefix) = s_val.as_bytes().get(..8) {
                            for &b in prefix {
                                if b.is_ascii_digit() {
                                    if let Some(slot) = stack_digits.get_mut(n) {
                                        *slot = b.saturating_sub(b'0');
                                        n = n.saturating_add(1);
                                    }
                                }
                            }
                        }
                        stack_digits.get(..n).unwrap_or(&[])
                    } else {
                        let formatted = crate::kernel::parser::calendar::format_calendar_with_pattern_opts(
                            s_val,
                            pat,
                            lang_ref,
                            tz_ref,
                            props.calendar_first_day_of_week(),
                            props.calendar_days_in_first_week(),
                        )?;
                        let mut n = 0;
                        for b in formatted.bytes() {
                            if b.is_ascii_digit() {
                                if let Some(slot) = stack_digits.get_mut(n) {
                                    *slot = b.saturating_sub(b'0');
                                    n = n.saturating_add(1);
                                }
                            }
                        }
                        if n <= 64 && formatted.bytes().filter(|b| b.is_ascii_digit()).count() <= 64 {
                            stack_digits.get(..n).unwrap_or(&[])
                        } else {
                            heap_digits = formatted
                                .bytes()
                                .filter(|b| b.is_ascii_digit())
                                .map(|b| b.saturating_sub(b'0'))
                                .collect();
                            &heap_digits[..]
                        }
                    }
                };

                let pad_count = if let Some(target_b) = requested_bytes {
                    let target_digits = target_b.saturating_mul(2);
                    target_digits.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    1
                } else {
                    0
                };

                let total_digits = pad_count.saturating_add(digits.len());
                let mut packed_bytes = [0u8; 32];
                let mut byte_count = 0;
                for chunk_idx in (0..total_digits).step_by(2) {
                    let get_digit = |i: usize| -> u8 {
                        if i < pad_count {
                            0
                        } else {
                            digits.get(i.saturating_sub(pad_count)).copied().unwrap_or(0)
                        }
                    };
                    let high = get_digit(chunk_idx);
                    let low = get_digit(chunk_idx.saturating_add(1));
                    if let Some(slot) = packed_bytes.get_mut(byte_count) {
                        *slot = (high << 4) | (low & 0x0F);
                        byte_count = byte_count.saturating_add(1);
                    }
                }
                self.writer.write_bytes(packed_bytes.get(..byte_count).unwrap_or(&[]))?;
                Ok(())
            }
            crate::schema::ir::BinaryCalendarRep::Packed => {
                let mut stack_digits = [0u8; 64];
                let heap_digits: Vec<u8>;
                let digits: &[u8] = if props.calendar_pattern_str().is_none_or(str::is_empty) {
                    let mut n = 0;
                    for b in s_val.bytes() {
                        if b.is_ascii_digit() && n < 63 {
                            if let Some(slot) = stack_digits.get_mut(n) {
                                *slot = b.saturating_sub(b'0');
                                n = n.saturating_add(1);
                            }
                        }
                    }
                    if let Some(slot) = stack_digits.get_mut(n) {
                        *slot = 0x0C;
                        n = n.saturating_add(1);
                    }
                    stack_digits.get(..n).unwrap_or(&[])
                } else {
                    let pat = props.calendar_pattern_str().unwrap_or("");
                    let lang = props.calendar_language_str();
                    let tz = props.calendar_time_zone_str();
                    let formatted = crate::kernel::parser::calendar::format_calendar_with_pattern_opts(
                        s_val,
                        pat,
                        lang,
                        tz,
                        props.calendar_first_day_of_week(),
                        props.calendar_days_in_first_week(),
                    )?;
                    let mut n = 0;
                    for b in formatted.bytes() {
                        if b.is_ascii_digit() && n < 63 {
                            if let Some(slot) = stack_digits.get_mut(n) {
                                *slot = b.saturating_sub(b'0');
                                n = n.saturating_add(1);
                            }
                        }
                    }
                    if n < 63 && formatted.bytes().filter(|b| b.is_ascii_digit()).count() <= 63 {
                        if let Some(slot) = stack_digits.get_mut(n) {
                            *slot = 0x0C;
                            n = n.saturating_add(1);
                        }
                        stack_digits.get(..n).unwrap_or(&[])
                    } else {
                        let mut d: Vec<u8> = formatted
                            .bytes()
                            .filter(|b| b.is_ascii_digit())
                            .map(|b| b.saturating_sub(b'0'))
                            .collect();
                        d.push(0x0C);
                        heap_digits = d;
                        &heap_digits[..]
                    }
                };
                let digits = if digits.len() > 2
                    && digits.first() == Some(&0)
                    && (requested_bytes.is_some_and(|b| digits.len() > b.saturating_mul(2))
                        || (requested_bytes.is_none() && !digits.len().is_multiple_of(2)))
                {
                    digits.get(1..).unwrap_or(digits)
                } else {
                    digits
                };
                let pad_count = if let Some(target_b) = requested_bytes {
                    let target_digits = target_b.saturating_mul(2);
                    target_digits.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    1
                } else {
                    0
                };

                let total_digits = pad_count.saturating_add(digits.len());
                for chunk_idx in (0..total_digits).step_by(2) {
                    let get_digit = |i: usize| -> u8 {
                        if i < pad_count {
                            0
                        } else {
                            digits.get(i.saturating_sub(pad_count)).copied().unwrap_or(0)
                        }
                    };
                    let high = get_digit(chunk_idx);
                    let low = get_digit(chunk_idx.saturating_add(1));
                    let b = (high << 4) | (low & 0x0F);
                    self.writer.write_bits(b as u64, 8)?;
                }
                Ok(())
            }
            crate::schema::ir::BinaryCalendarRep::BinarySeconds
            | crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds => {
                let is_sec = props.binary_calendar_rep()
                    == crate::schema::ir::BinaryCalendarRep::BinarySeconds;
                let byte_len = requested_bytes.unwrap_or(if is_sec { 4 } else { 8 });
                let epoch_str = props
                    .binary_calendar_epoch()
                    .unwrap_or("1970-01-01T00:00:00+00:00");
                let (epoch_wall_ms, epoch_tz) =
                    crate::kernel::parser::calendar::parse_xs_date_time_wall_ms(epoch_str)?;
                let (val_wall_ms, val_tz) =
                    crate::kernel::parser::calendar::parse_xs_date_time_wall_ms(s_val)?;
                let epoch_utc_ms = if epoch_tz == val_tz {
                    epoch_wall_ms
                } else {
                    let off = crate::kernel::parser::calendar::parse_tz_offset_minutes(epoch_tz)
                        .unwrap_or(0);
                    epoch_wall_ms.wrapping_sub(i64::from(off).saturating_mul(60_000))
                };
                let val_utc_ms = if epoch_tz == val_tz {
                    val_wall_ms
                } else {
                    let off = crate::kernel::parser::calendar::parse_tz_offset_minutes(val_tz)
                        .unwrap_or(0);
                    val_wall_ms.wrapping_sub(i64::from(off).saturating_mul(60_000))
                };
                let diff_ms = val_utc_ms.wrapping_sub(epoch_utc_ms);
                let raw_val = if is_sec {
                    diff_ms.div_euclid(1000)
                } else {
                    diff_ms
                };
                let eff_bo = self.eff_byte_order(props);
                let is_be = eff_bo == ByteOrder::BigEndian;
                let mut stack_buf = [0u8; 8];
                let out_len = byte_len.min(8);
                if is_be {
                    let bytes = raw_val.to_be_bytes();
                    let src_start = 8usize.saturating_sub(out_len);
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(src_start..))
                    {
                        dst.copy_from_slice(src);
                    }
                } else {
                    let bytes = raw_val.to_le_bytes();
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(..out_len))
                    {
                        dst.copy_from_slice(src);
                    }
                }
                if let Some(slice) = stack_buf.get(..out_len) {
                    if self.writer.is_byte_aligned() {
                        self.writer.write_bytes(slice)?;
                    } else {
                        for &byte in slice {
                            self.writer.write_bits(byte as u64, 8)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

/// Converts an arbitrary-precision decimal string (scaled by `10^scale`) into two's-complement bytes.
fn decimal_str_to_twos_complement_bytes(
    s: &str,
    scale: i32,
    num_bytes: Option<usize>,
    signed: bool,
    is_be: bool,
) -> DFDLResult<Vec<u8>> {
    let trimmed = s.trim();
    let (is_neg, unsigned_str) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let (int_part, frac_part) = unsigned_str.split_once('.').unwrap_or((unsigned_str, ""));

    let mut scaled_digits = Vec::<u8>::with_capacity(
        int_part
            .len()
            .saturating_add(frac_part.len())
            .saturating_add(scale.unsigned_abs() as usize),
    );
    for b in int_part.bytes() {
        if b.is_ascii_digit() {
            scaled_digits.push(b.saturating_sub(b'0'));
        } else {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!("Invalid decimal: {}", s),
            ));
        }
    }
    if scale >= 0 {
        let mut frac_bytes = frac_part.bytes();
        for _ in 0..scale {
            if let Some(b) = frac_bytes.next() {
                if b.is_ascii_digit() {
                    scaled_digits.push(b.saturating_sub(b'0'));
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Invalid decimal: {}", s),
                    ));
                }
            } else {
                scaled_digits.push(0);
            }
        }
    } else {
        let drop_cnt = scale.unsigned_abs() as usize;
        let keep = scaled_digits.len().saturating_sub(drop_cnt);
        scaled_digits.truncate(keep);
    }

    // Repeatedly divide decimal digit array by 256 to collect little-endian base-256 bytes.
    let mut le_bytes = Vec::<u8>::new();
    let mut work = scaled_digits;
    while work.iter().any(|&d| d != 0) {
        let mut rem: u16 = 0;
        let mut next = Vec::with_capacity(work.len());
        let mut started = false;
        for d in work {
            let cur = rem.saturating_mul(10).saturating_add(u16::from(d));
            let q = (cur / 256) as u8;
            rem = cur % 256;
            if q != 0 || started {
                started = true;
                next.push(q);
            }
        }
        le_bytes.push(rem as u8);
        work = next;
    }
    if le_bytes.is_empty() {
        le_bytes.push(0);
    }

    let mut be_bytes = le_bytes;
    be_bytes.reverse();

    if is_neg && be_bytes.iter().any(|&b| b != 0) {
        // Check if negation needs an extra leading sign byte when fitting unbounded width.
        if num_bytes.is_none() && (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0 {
            let is_min_pow2 = be_bytes.first().copied() == Some(0x80)
                && be_bytes.iter().skip(1).all(|&b| b == 0);
            if !is_min_pow2 {
                be_bytes.insert(0, 0);
            }
        }
        for b in &mut be_bytes {
            *b = !*b;
        }
        let mut carry = 1u16;
        for b in be_bytes.iter_mut().rev() {
            let sum = u16::from(*b).saturating_add(carry);
            *b = sum as u8;
            carry = sum >> 8;
        }
    } else if !is_neg
        && num_bytes.is_none()
        && signed
        && (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0
    {
        be_bytes.insert(0, 0);
    }

    if let Some(target_len) = num_bytes {
        let fill_byte = if is_neg { 0xFF } else { 0x00 };
        if be_bytes.len() < target_len {
            let pad = target_len.saturating_sub(be_bytes.len());
            let mut out = alloc::vec![fill_byte; pad];
            out.extend_from_slice(&be_bytes);
            be_bytes = out;
        } else if be_bytes.len() > target_len {
            let start = be_bytes.len().saturating_sub(target_len);
            be_bytes = be_bytes.get(start..).unwrap_or(&[]).to_vec();
        }
    }

    if !is_be {
        be_bytes.reverse();
    }
    Ok(be_bytes)
}
