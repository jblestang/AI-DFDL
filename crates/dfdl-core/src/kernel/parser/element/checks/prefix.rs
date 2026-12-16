//! `dfdl:prefixLengthType` recursive prefix parsing for text and binary representations.
//!
//! Normative reference: [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::io::traits::ByteOrder;
use crate::schema::ir::{PrefixLengthDescriptor, ResolvedProperties};
use crate::util::try_push;

pub(super) struct PrefixLengthReadReq<'a> {
    pub(super) desc: &'a PrefixLengthDescriptor,
    pub(super) props: &'a ResolvedProperties,
    pub(super) elem_name: Option<&'a str>,
    pub(super) include_prefix_len: bool,
    pub(super) parent_units: crate::schema::ir::LengthUnits,
    pub(super) parent_encoding: &'a crate::encoding::EncodingKind,
    pub(super) builder: &'a InfosetBuilder,
}

impl<'a> ParserEngine<'a> {
    /// Parses a `dfdl:prefixLengthType` descriptor recursively, returning `(effective_len, total_consumed_bits)` (§12.3.4).
    /// Reads exact `bits` (multiple of 4, `>= min_bits`) for packed/BCD/IBM4690 prefix lengths,
    /// prepending `odd_nibble_pad` as the high nibble of byte 0 when `bits % 8 == 4`.
    fn read_exact_prefix_nibble_bytes(
        &mut self,
        bits: usize,
        min_bits: usize,
        odd_nibble_pad: u8,
    ) -> DFDLResult<Vec<u8>> {
        if bits < min_bits || !bits.is_multiple_of(4) {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Prefix length ({} bits) must be at least {} bits and a multiple of 4 for packed binary formats",
                    bits, min_bits
                ),
            ));
        }
        if self.reader.available_bits() < bits {
            return Err(self.reader.insufficient_bits_err(bits));
        }
        let rem8 = bits % 8;
        let full_bytes = bits / 8;
        let mut bytes = Vec::new();
        if rem8 == 4 {
            let first_nibble = self.read_binary_bits(4)? as u8;
            try_push(
                &mut bytes,
                ((odd_nibble_pad & 0x0F) << 4) | (first_nibble & 0x0F),
            )?;
        }
        for _ in 0..full_bytes {
            let b = self.read_binary_bits(8)? as u8;
            try_push(&mut bytes, b)?;
        }
        Ok(bytes)
    }

    pub(super) fn read_prefix_length_desc(
        &mut self,
        req: &PrefixLengthReadReq<'_>,
    ) -> DFDLResult<(usize, usize, Option<usize>)> {
        let desc = req.desc;
        let props = req.props;
        let elem_name = req.elem_name;
        let include_prefix_len = req.include_prefix_len;
        let parent_units = req.parent_units;
        let parent_encoding = req.parent_encoding;
        let _builder = req.builder;
        let is_text = desc.is_text();
        let eff_enc = desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref(props))
            .clone();
        let eff_bo = desc.byte_order.unwrap_or_else(|| self.eff_byte_order(props));
        let (bits, nested_consumed_bits, nested_consumed_chars) =
            if let Some(ref nested) = desc.nested {
                let nested_req = PrefixLengthReadReq {
                    desc: nested,
                    props,
                    elem_name,
                    include_prefix_len: desc.prefix_includes_prefix_length,
                    parent_units: desc.length_units,
                    parent_encoding: &eff_enc,
                    builder: _builder,
                };
                let (n_val, n_consumed, n_chars) = self.read_prefix_length_desc(&nested_req)?;
                let outer_bits = match desc.length_units {
                    crate::schema::ir::LengthUnits::Bits => n_val,
                    crate::schema::ir::LengthUnits::Bytes => n_val.saturating_mul(8),
                    crate::schema::ir::LengthUnits::Characters => n_val
                        .saturating_mul(crate::encoding::encoding_char_width_bits(&eff_enc)),
                };
                (outer_bits, n_consumed, n_chars)
            } else {
                (desc.prefix_bits_for_encoding(&eff_enc), 0, Some(0))
            };

        if is_text && props.alignment_kind == crate::schema::ir::AlignmentKind::Automatic {
            self.align_mandatory_text(&eff_enc)?;
        }
        let prev_bit_order = self.reader.bit_order();
        let switched_bit_order = if let Some(pfx_bit_order) = desc.bit_order {
            if pfx_bit_order != prev_bit_order {
                self.ensure_bit_order(pfx_bit_order)?;
                true
            } else {
                false
            }
        } else {
            false
        };
        let outer_start_bit = self.reader.position().0;
        let mut outer_consumed_chars: Option<usize> = None;
        let len = if is_text {
            self.read_text_prefix_length(desc, props, &eff_enc, bits, &mut outer_consumed_chars)
        } else {
            self.read_binary_prefix_length(desc, props, eff_bo, bits)
        }
        .inspect_err(|_| {
            if switched_bit_order && self.alignment_bit_position().is_multiple_of(8) {
                self.reader.set_bit_order(prev_bit_order);
            }
        })?;
        if switched_bit_order {
            self.ensure_bit_order(prev_bit_order)?;
        }

        if let Some(max) = desc.max_inclusive {
            if (len as i128) > i128::from(max) {
                let name = elem_name.unwrap_or("element");
                let msg = alloc::format!(
                    "Parse Error: failed check {name} ({len}) facet maxInclusive ({max})"
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }
        if let Some(min) = desc.min_inclusive {
            if (len as i128) < i128::from(min) {
                let name = elem_name.unwrap_or("element");
                let msg = alloc::format!(
                    "Parse Error: failed check {name} ({len}) facet minInclusive ({min})"
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }

        let outer_consumed_bits = self.reader.position().0.saturating_sub(outer_start_bit);
        let total_consumed_bits = nested_consumed_bits.saturating_add(outer_consumed_bits);
        let total_consumed_chars = if eff_enc == *parent_encoding {
            nested_consumed_chars
                .zip(outer_consumed_chars)
                .map(|(a, b)| a.saturating_add(b))
        } else {
            None
        };
        let effective_len = if include_prefix_len {
            adjust_prefix_includes_length(
                len,
                desc,
                props,
                parent_units,
                parent_encoding,
                total_consumed_bits,
                total_consumed_chars,
            )?
        } else {
            len
        };
        Ok((effective_len, total_consumed_bits, total_consumed_chars))
    }

    fn read_text_prefix_length(
        &mut self,
        desc: &PrefixLengthDescriptor,
        props: &ResolvedProperties,
        eff_enc: &crate::encoding::EncodingKind,
        bits: usize,
        outer_consumed_chars: &mut Option<usize>,
    ) -> DFDLResult<usize> {
        let pad_char = desc.pad_char;
        if props.alignment_kind == crate::schema::ir::AlignmentKind::Manual {
            self.check_mandatory_alignment(eff_enc)?;
        }
        if self.reader.available_bits() < bits {
            return Err(self.reader.insufficient_bits_err(bits));
        }
        let s = if let Some(cb) = eff_enc.char_bits() {
            let req_bo = eff_enc.required_bit_order();
            let prev_sub_bo = self.reader.bit_order();
            let switched_bo = req_bo.is_some_and(|bo| bo != prev_sub_bo);
            if let Some(bo) = req_bo.filter(|&bo| bo != prev_sub_bo) {
                self.ensure_bit_order(bo)?;
            }
            let num_chars = bits.checked_div(cb).unwrap_or(0);
            let rem_bits = bits.checked_rem(cb).unwrap_or(0);
            let sub_res: DFDLResult<String> = (|| {
                let mut out = String::new();
                for _ in 0..num_chars {
                    let code = self.reader.read_bits(cb)?;
                    if let Some(ch) = crate::encoding::decode_sub_byte_char_strict(code, eff_enc) {
                        out.push(ch);
                    } else if props.encoding_error_policy_error {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Malformed character data in prefixed length under encodingErrorPolicy='error'",
                        ));
                    } else {
                        out.push(crate::encoding::decode_sub_byte_char(code, eff_enc));
                    }
                }
                if rem_bits > 0 {
                    self.reader.skip_bits(rem_bits)?;
                }
                Ok(out)
            })();
            if switched_bo && self.alignment_bit_position().is_multiple_of(8) {
                self.reader.set_bit_order(prev_sub_bo);
            }
            sub_res?
        } else {
            let is_utf8_chars = desc.length_units == crate::schema::ir::LengthUnits::Characters
                && *eff_enc == crate::encoding::EncodingKind::Utf8;
            let is_utf16_var_chars = desc.length_units == crate::schema::ir::LengthUnits::Characters
                && matches!(
                    eff_enc,
                    crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
                )
                && props.utf16_width() == crate::schema::ir::Utf16Width::Variable;
            let mut bytes = Vec::new();
            if is_utf8_chars {
                let target_chars = bits / 8;
                for _ in 0..target_chars {
                    self.read_utf8_char_bytes(&mut bytes, Some(target_chars))?;
                }
                *outer_consumed_chars = Some(target_chars);
            } else if is_utf16_var_chars {
                let target_chars = bits / 16;
                let is_be = *eff_enc == crate::encoding::EncodingKind::Utf16Be;
                for _ in 0..target_chars {
                    let b0 = self.read_binary_bits(8)? as u8;
                    let b1 = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b0)?;
                    try_push(&mut bytes, b1)?;
                    let u = if is_be {
                        u16::from_be_bytes([b0, b1])
                    } else {
                        u16::from_le_bytes([b0, b1])
                    };
                    if (0xD800..=0xDBFF).contains(&u) {
                        let surr_cp = self.reader.checkpoint();
                        if let (Ok(sb0), Ok(sb1)) =
                            (self.read_binary_bits(8), self.read_binary_bits(8))
                        {
                            let sb0 = sb0 as u8;
                            let sb1 = sb1 as u8;
                            let u1 = if is_be {
                                u16::from_be_bytes([sb0, sb1])
                            } else {
                                u16::from_le_bytes([sb0, sb1])
                            };
                            if (0xDC00..=0xDFFF).contains(&u1) {
                                try_push(&mut bytes, sb0)?;
                                try_push(&mut bytes, sb1)?;
                            } else {
                                let _ = self.reader.rollback(surr_cp);
                            }
                        } else {
                            let _ = self.reader.rollback(surr_cp);
                        }
                    }
                }
                *outer_consumed_chars = Some(target_chars);
            } else {
                let full_bytes = bits / 8;
                let rem_bits = bits % 8;
                for _ in 0..full_bytes {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
                if rem_bits > 0 {
                    self.reader.skip_bits(rem_bits)?;
                }
                let eff_var_enc = *eff_enc == crate::encoding::EncodingKind::Utf8
                    || (matches!(
                        eff_enc,
                        crate::encoding::EncodingKind::Utf16Be
                            | crate::encoding::EncodingKind::Utf16Le
                    ) && props.utf16_width() == crate::schema::ir::Utf16Width::Variable);
                if eff_var_enc && rem_bits == 0 {
                    *outer_consumed_chars = crate::encoding::decode_text_bytes(&bytes, eff_enc)
                        .ok()
                        .map(|d| d.chars().count());
                }
            }
            let decode_slice: &[u8] = if let Some(fb) = desc
                .fill_byte
                .or_else(|| props.fill_byte_defined.then_some(props.fill_byte))
                .filter(|_| desc.text_pad_kind == Some(crate::schema::ir::TextPadKind::None))
            {
                let unit_bytes = crate::encoding::encoding_unit_bits(eff_enc)
                    .div_ceil(8)
                    .max(1);
                let mut end = bytes.len();
                let tail_rem = end.checked_rem(unit_bytes).unwrap_or(0);
                if tail_rem > 0 {
                    let tail = bytes.get(end.saturating_sub(tail_rem)..end).unwrap_or(&[]);
                    if tail.iter().all(|&b| b == fb) {
                        end = end.saturating_sub(tail_rem);
                    }
                }
                while end >= unit_bytes {
                    let chunk = bytes.get(end.saturating_sub(unit_bytes)..end).unwrap_or(&[]);
                    if chunk.iter().all(|&b| b == fb) {
                        end = end.saturating_sub(unit_bytes);
                    } else {
                        break;
                    }
                }
                bytes.get(..end).unwrap_or(&[])
            } else {
                &bytes
            };
            let decoded = crate::encoding::decode_text_bytes(decode_slice, eff_enc).map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Invalid prefixed length encoding: {}", e),
                )
            })?;
            if props.encoding_error_policy_error
                && crate::encoding::has_malformed_input(decode_slice, eff_enc)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Malformed character data in prefixed length under encodingErrorPolicy='error'",
                ));
            }
            decoded
        };
        let trimmed = if desc.text_pad_kind == Some(crate::schema::ir::TextPadKind::None) {
            s.as_str()
        } else {
            let pad_c = pad_char.unwrap_or(' ');
            let just = desc
                .text_number_justification
                .unwrap_or(crate::schema::ir::TextJustification::Right);
            let t = match just {
                crate::schema::ir::TextJustification::Left => s.trim_end_matches(pad_c),
                crate::schema::ir::TextJustification::Center => s.trim_matches(pad_c),
                crate::schema::ir::TextJustification::Right
                | crate::schema::ir::TextJustification::None => s.trim_start_matches(pad_c),
            };
            if t.is_empty() && pad_c == '0' && !s.is_empty() && s.chars().all(|c| c == '0') {
                "0"
            } else {
                t
            }
        };
        let radix = desc.text_standard_base.unwrap_or(10);
        let parsed_v: Option<i64> = if radix == 10 {
            if let Some(ref pat) = desc.text_number_pattern {
                let strict_v = crate::kernel::parser::numbers::parse_strict_int_i64_with_exp(
                    trimmed,
                    Some(pat.as_str()),
                    ".",
                    ",",
                    None,
                    crate::schema::ir::TextTrimKind::None,
                    None,
                    props.ignore_case,
                );
                if strict_v.is_some()
                    || props.text_number_check_policy
                        == crate::schema::ir::TextNumberCheckPolicy::Strict
                {
                    strict_v
                } else {
                    crate::kernel::parser::numbers::normalize_text_number_with_opts(
                        trimmed,
                        Some(pat.as_str()),
                        ".",
                        ",",
                        None,
                        crate::schema::ir::TextTrimKind::None,
                        false,
                        None,
                        props.ignore_case,
                    )
                    .and_then(|(is_neg, norm)| {
                        let int_str = if let Some((ni, nf)) = norm.split_once('.') {
                            if nf.bytes().any(|b| b != b'0') {
                                return None;
                            }
                            ni
                        } else {
                            norm.as_str()
                        };
                        let abs_val = int_str.parse::<u64>().ok()?;
                        if is_neg {
                            let max_neg = (i64::MAX as u64).saturating_add(1);
                            if abs_val > max_neg {
                                None
                            } else if abs_val == max_neg {
                                Some(i64::MIN)
                            } else {
                                (abs_val as i64).checked_neg()
                            }
                        } else if abs_val > i64::MAX as u64 {
                            None
                        } else {
                            Some(abs_val as i64)
                        }
                    })
                }
            } else {
                trimmed.parse::<i64>().ok()
            }
        } else {
            i64::from_str_radix(trimmed, radix).ok()
        };
        match parsed_v {
            Some(v) if v < 0 => Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Runtime Schema Definition Error: Prefixed length result ({v}) must be non-negative"
                ),
            )),
            Some(v) => usize::try_from(v).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::ImplementationLimit,
                    &alloc::format!("Prefixed length result ({v}) exceeds addressable usize range"),
                )
            }),
            None if trimmed.starts_with('-') => Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Runtime Schema Definition Error: Prefixed length result ({trimmed}) must be non-negative"
                ),
            )),
            None => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid text prefix length '{}'", trimmed),
            )),
        }
    }

    fn read_binary_prefix_length(
        &mut self,
        desc: &PrefixLengthDescriptor,
        props: &ResolvedProperties,
        eff_bo: ByteOrder,
        bits: usize,
    ) -> DFDLResult<usize> {
        match desc.binary_number_rep {
            crate::schema::ir::BinaryNumberRep::Packed => {
                let bytes = self.read_exact_prefix_nibble_bytes(bits, 8, 0x00)?;
                let v = crate::util::decode_packed_decimal_with_signs(
                    &bytes,
                    desc.binary_packed_sign_codes
                        .as_deref()
                        .or_else(|| props.binary_packed_sign_codes()),
                )?;
                if v < 0 {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Prefixed length result ({v}) must be non-negative"
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                usize::try_from(v).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        &alloc::format!(
                            "Prefixed length result ({v}) exceeds addressable usize range"
                        ),
                    )
                })
            }
            crate::schema::ir::BinaryNumberRep::Bcd => {
                let bytes = self.read_exact_prefix_nibble_bytes(bits, 4, 0x00)?;
                let mut acc: usize = 0;
                for b in bytes {
                    let hi = (b >> 4) & 0x0F;
                    let lo = b & 0x0F;
                    if hi > 9 || lo > 9 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Invalid BCD nibble in prefix length byte 0x{:02X}",
                                b
                            ),
                        ));
                    }
                    acc = acc
                        .saturating_mul(10)
                        .saturating_add(usize::from(hi))
                        .saturating_mul(10)
                        .saturating_add(usize::from(lo));
                }
                Ok(acc)
            }
            crate::schema::ir::BinaryNumberRep::Ibm4690Packed => {
                let bytes = self.read_exact_prefix_nibble_bytes(bits, 4, 0x0F)?;
                let v = crate::util::decode_ibm4690_packed(&bytes)?;
                if v < 0 {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Prefixed length result ({v}) must be non-negative"
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                usize::try_from(v).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        &alloc::format!(
                            "Prefixed length result ({v}) exceeds addressable usize range"
                        ),
                    )
                })
            }
            crate::schema::ir::BinaryNumberRep::Binary => {
                if self.reader.available_bits() < bits {
                    return Err(self.reader.insufficient_bits_err(bits));
                }
                let clean_type = desc.name.split(':').next_back().unwrap_or(&desc.name);
                let is_signed_prefix = desc.is_signed
                    || matches!(
                        clean_type,
                        "byte" | "short" | "int" | "long" | "integer" | "decimal"
                    );
                if bits <= 64 {
                    let prefix_val = self.read_binary_bits(bits)?;
                    let ordered_u128 = if eff_bo == ByteOrder::LittleEndian
                        && self.reader.bit_order()
                            != crate::io::traits::BitOrder::LeastSignificantBitFirst
                    {
                        u128::from(crate::util::order_integer_bytes(
                            prefix_val,
                            bits,
                            ByteOrder::LittleEndian,
                        ))
                    } else {
                        prefix_val as u128
                    };
                    if is_signed_prefix && bits > 0 {
                        let sign_bit = 1u128 << bits.saturating_sub(1);
                        if (ordered_u128 & sign_bit) != 0 {
                            let shift = 128usize.saturating_sub(bits);
                            let signed_v = ((ordered_u128 << shift) as i128) >> shift;
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: Prefixed length result ({signed_v}) must be non-negative"
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    usize::try_from(ordered_u128).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: Prefixed length exceeds addressable usize range",
                        )
                    })
                } else {
                    let total_bytes = bits.div_ceil(8);
                    if total_bytes > 1024 {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: Binary prefix length bit width exceeds 8192-bit limit",
                        ));
                    }
                    let rem8 = bits % 8;
                    let leading_bits = if rem8 == 0 { 8 } else { rem8 };
                    let remaining_bits = if leading_bits < 8 {
                        bits.saturating_sub(leading_bits)
                    } else {
                        bits
                    };
                    let full_bytes = remaining_bits / 8;
                    let mut raw_bytes = Vec::with_capacity(total_bytes);
                    if eff_bo == ByteOrder::LittleEndian {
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
                    if is_signed_prefix {
                        let first_byte = raw_bytes.first().copied().unwrap_or(0);
                        let sign_mask = 1u8 << leading_bits.saturating_sub(1);
                        if (first_byte & sign_mask) != 0 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Runtime Schema Definition Error: Prefixed length result (negative) must be non-negative",
                            ));
                        }
                    }
                    let mut acc = 0usize;
                    for b in raw_bytes {
                        acc = acc
                            .checked_mul(256)
                            .and_then(|v| v.checked_add(usize::from(b)))
                            .ok_or_else(|| {
                                DFDLError::new_static(
                                    DFDLErrorKind::ImplementationLimit,
                                    "Implementation Limit: Prefixed length exceeds addressable usize range",
                                )
                            })?;
                    }
                    Ok(acc)
                }
            }
        }
    }
}

fn adjust_prefix_includes_length(
    len: usize,
    desc: &PrefixLengthDescriptor,
    props: &ResolvedProperties,
    parent_units: crate::schema::ir::LengthUnits,
    parent_encoding: &crate::encoding::EncodingKind,
    total_consumed_bits: usize,
    total_consumed_chars: Option<usize>,
) -> DFDLResult<usize> {
    let prefix_units = match parent_units {
        crate::schema::ir::LengthUnits::Bits => total_consumed_bits,
        crate::schema::ir::LengthUnits::Bytes => {
            if !total_consumed_bits.is_multiple_of(8) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of 8 bits for dfdl:lengthUnits=\"bytes\" (prefixLengthType '{}')",
                        total_consumed_bits, desc.name
                    ),
                ));
            }
            total_consumed_bits / 8
        }
        crate::schema::ir::LengthUnits::Characters => {
            let parent_is_var_chars = *parent_encoding == crate::encoding::EncodingKind::Utf8
                || (matches!(
                    parent_encoding,
                    crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
                ) && props.utf16_width() == crate::schema::ir::Utf16Width::Variable);
            if parent_is_var_chars {
                if let Some(ch_count) = total_consumed_chars {
                    ch_count
                } else {
                    let cb = crate::encoding::encoding_char_width_bits(parent_encoding);
                    if cb == 0 || !total_consumed_bits.is_multiple_of(cb) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                                total_consumed_bits, cb, desc.name
                            ),
                        ));
                    }
                    total_consumed_bits.checked_div(cb).unwrap_or(0)
                }
            } else {
                let cb = crate::encoding::encoding_char_width_bits(parent_encoding);
                if cb == 0 || !total_consumed_bits.is_multiple_of(cb) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                            total_consumed_bits, cb, desc.name
                        ),
                    ));
                }
                total_consumed_bits.checked_div(cb).unwrap_or(0)
            }
        }
    };
    if len < prefix_units {
        let diff = (len as i64).saturating_sub(prefix_units as i64);
        let msg = alloc::format!(
            "Runtime Schema Definition Error: Prefixed length result ({len}) after dfdl:prefixIncludesPrefixLength adjustment is negative ({diff}), must be non-negative"
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    Ok(len.saturating_sub(prefix_units))
}
