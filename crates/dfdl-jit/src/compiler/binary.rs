//! Scalar and register-fused bitfield Cranelift IR emitters.
//!
//! Normative reference: [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172), [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178).

use cranelift::prelude::*;

use crate::error::{JitError, JitResult};
use crate::layout::{JitArrayMeta, JitFieldMeta};
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::ByteOrder;

use super::text::emit_chunked_copy;
use super::unaligned_mem_flags;

#[inline]
fn offset_i32(offset: usize, label: &str) -> JitResult<i32> {
    i32::try_from(offset)
        .map_err(|_| JitError::CompilationFailed(format!("JIT {label} offset {offset} overflows i32")))
}

/// Sign-extends an extracted `wire_bit_length`-wide value within `reg_type` when `field.is_signed`.
fn sign_extend_if_signed(
    bcx: &mut FunctionBuilder,
    val: Value,
    field: &JitFieldMeta,
    reg_type: types::Type,
) -> Value {
    let reg_bits = reg_type.bits() as usize;
    if field.is_signed && field.wire_bit_length < reg_bits {
        let shift = reg_bits.saturating_sub(field.wire_bit_length) as i64;
        let shift_val = bcx.ins().iconst(reg_type, shift);
        let shl = bcx.ins().ishl(val, shift_val);
        bcx.ins().sshr(shl, shift_val)
    } else {
        val
    }
}

/// Converts any non-zero value of `reg_type` to `types::I8` `1`, or `0` -> `0`.
fn nonzero_to_bool_i8(bcx: &mut FunctionBuilder, val: Value, reg_type: types::Type) -> Value {
    let zero = bcx.ins().iconst(reg_type, 0);
    let cmp = bcx.ins().icmp(IntCC::NotEqual, val, zero);
    let one = bcx.ins().iconst(types::I8, 1);
    let zero_b = bcx.ins().iconst(types::I8, 0);
    bcx.ins().select(cmp, one, zero_b)
}

/// Stores an extracted scalar value (`val` of type `val_type`) into `dst + field.dst_offset`
/// honoring `field.simple_type` (for 1-byte `Boolean`) and strictly checking `field.dst_size`.
fn store_decoded_scalar(
    bcx: &mut FunctionBuilder,
    dst: Value,
    field: &JitFieldMeta,
    val: Value,
    val_type: types::Type,
) -> JitResult<()> {
    let dst_offset = offset_i32(field.dst_offset, "dst")?;
    if field.simple_type == DfdlSimpleType::Boolean {
        if field.dst_size != 1 {
            return Err(JitError::CompilationFailed(format!(
                "invalid boolean dst_size {} for '{}'",
                field.dst_size, field.name
            )));
        }
        let b = nonzero_to_bool_i8(bcx, val, val_type);
        bcx.ins().store(unaligned_mem_flags(), b, dst, dst_offset);
        return Ok(());
    }
    let val_bits = val_type.bits();
    let out = match field.dst_size {
        1 => {
            if val_bits > 8 {
                bcx.ins().ireduce(types::I8, val)
            } else {
                val
            }
        }
        2 => {
            if val_bits > 16 {
                bcx.ins().ireduce(types::I16, val)
            } else if val_bits < 16 {
                if field.is_signed {
                    bcx.ins().sextend(types::I16, val)
                } else {
                    bcx.ins().uextend(types::I16, val)
                }
            } else {
                val
            }
        }
        4 => {
            if val_bits > 32 {
                bcx.ins().ireduce(types::I32, val)
            } else if val_bits < 32 {
                if field.is_signed {
                    bcx.ins().sextend(types::I32, val)
                } else {
                    bcx.ins().uextend(types::I32, val)
                }
            } else {
                val
            }
        }
        8 => {
            if val_bits < 64 {
                if field.is_signed {
                    bcx.ins().sextend(types::I64, val)
                } else {
                    bcx.ins().uextend(types::I64, val)
                }
            } else {
                val
            }
        }
        other => {
            return Err(JitError::CompilationFailed(format!(
                "unsupported scalar dst_size {other} for field '{}'",
                field.name
            )));
        }
    };
    bcx.ins().store(unaligned_mem_flags(), out, dst, dst_offset);
    Ok(())
}

/// Loads a host scalar from `src + field.dst_offset` and extends or reduces it to `target_type`,
/// normalizing `Boolean` values to `0` or `1` and strictly enforcing `dst_size ∈ {1, 2, 4, 8}`.
fn load_encoded_scalar(
    bcx: &mut FunctionBuilder,
    src: Value,
    field: &JitFieldMeta,
    target_type: types::Type,
) -> JitResult<Value> {
    let src_offset = offset_i32(field.dst_offset, "src")?;
    if field.simple_type == DfdlSimpleType::Boolean {
        if field.dst_size != 1 {
            return Err(JitError::CompilationFailed(format!(
                "invalid boolean dst_size {} for '{}'",
                field.dst_size, field.name
            )));
        }
        let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
        let b = nonzero_to_bool_i8(bcx, v, types::I8);
        return Ok(if target_type == types::I8 {
            b
        } else {
            bcx.ins().uextend(target_type, b)
        });
    }
    let raw = match field.dst_size {
        1 => {
            let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I8 {
                v
            } else {
                bcx.ins().uextend(target_type, v)
            }
        }
        2 => {
            let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I16 {
                v
            } else if target_type.bits() < 16 {
                bcx.ins().ireduce(target_type, v)
            } else {
                bcx.ins().uextend(target_type, v)
            }
        }
        4 => {
            let v = bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I32 {
                v
            } else if target_type.bits() < 32 {
                bcx.ins().ireduce(target_type, v)
            } else {
                bcx.ins().uextend(target_type, v)
            }
        }
        8 => {
            let v = bcx.ins().load(types::I64, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I64 {
                v
            } else {
                bcx.ins().ireduce(target_type, v)
            }
        }
        other => {
            return Err(JitError::CompilationFailed(format!(
                "unsupported scalar dst_size {other} for field '{}'",
                field.name
            )));
        }
    };
    Ok(raw)
}

/// Emits fused sub-byte bitfield extraction from a single register load.
///
/// Loads the enclosing word (1, 2, 4, or 8 bytes) from the wire buffer into a CPU
/// register exactly once, applies endianness correction if necessary, and extracts
/// each constituent bitfield entirely within registers before storing each host field.
///
/// Eliminates redundant memory loads and register spills for consecutive bitfields.
pub(super) fn emit_decode_fused_bitfields(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    start_byte: usize,
    word_bytes: usize,
    byte_order: ByteOrder,
    fields: &[JitFieldMeta],
) -> JitResult<()> {
    let needs_bswap = (byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));
    let start_offset = offset_i32(start_byte, "fused wire")?;

    match word_bytes {
        1 => {
            let byte = bcx.ins().load(types::I8, unaligned_mem_flags(), src, start_offset);
            let ext = bcx.ins().uextend(types::I32, byte);
            for field in fields {
                let bit_in_byte = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 8u32.saturating_sub(bit_in_byte.saturating_add(field.wire_bit_length as u32));
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ushr(ext, shift_val);
                let mask = (1u32 << field.wire_bit_length).saturating_sub(1);
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(shifted, mask_val);
                let val = sign_extend_if_signed(bcx, masked, field, types::I32);
                store_decoded_scalar(bcx, dst, field, val, types::I32)?;
            }
        }
        2 => {
            let mut word = bcx.ins().load(types::I16, unaligned_mem_flags(), src, start_offset);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            let ext = bcx.ins().uextend(types::I32, word);
            for field in fields {
                let bit_in_word = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 16u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ushr(ext, shift_val);
                let mask = (1u32 << field.wire_bit_length).saturating_sub(1);
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(shifted, mask_val);
                let val = sign_extend_if_signed(bcx, masked, field, types::I32);
                store_decoded_scalar(bcx, dst, field, val, types::I32)?;
            }
        }
        4 => {
            let mut word = bcx.ins().load(types::I32, unaligned_mem_flags(), src, start_offset);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            for field in fields {
                let bit_in_word = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 32u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ushr(word, shift_val);
                let mask = (1u64 << field.wire_bit_length).saturating_sub(1) as u32;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(shifted, mask_val);
                let val = sign_extend_if_signed(bcx, masked, field, types::I32);
                store_decoded_scalar(bcx, dst, field, val, types::I32)?;
            }
        }
        8 => {
            let mut word = bcx.ins().load(types::I64, unaligned_mem_flags(), src, start_offset);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            for field in fields {
                let bit_in_word = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 64u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let shift_val = bcx.ins().iconst(types::I64, shift as i64);
                let shifted = bcx.ins().ushr(word, shift_val);
                let mask = if field.wire_bit_length == 64 {
                    u64::MAX
                } else {
                    (1u64 << field.wire_bit_length).saturating_sub(1)
                };
                let mask_val = bcx.ins().iconst(types::I64, mask as i64);
                let masked = bcx.ins().band(shifted, mask_val);
                let val = sign_extend_if_signed(bcx, masked, field, types::I64);
                store_decoded_scalar(bcx, dst, field, val, types::I64)?;
            }
        }
        other => {
            return Err(JitError::CompilationFailed(format!(
                "invalid fused bitfield word size {other}"
            )));
        }
    }
    Ok(())
}

/// Emits fused sub-byte bitfield insertion into a single register accumulator.
///
/// Loads the existing word from the wire destination buffer into a register,
/// clears and inserts each bitfield value in registers, and commits the final word
/// back to the wire buffer with a single store instruction.
///
/// Eliminates read-after-write hazards and redundant memory cycles during serialization.
pub(super) fn emit_encode_fused_bitfields(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    start_byte: usize,
    word_bytes: usize,
    byte_order: ByteOrder,
    fields: &[JitFieldMeta],
) -> JitResult<()> {
    let needs_bswap = (byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));
    let start_offset = offset_i32(start_byte, "fused wire")?;

    match word_bytes {
        1 => {
            let existing = bcx.ins().load(types::I8, unaligned_mem_flags(), dst, start_offset);
            let mut acc = bcx.ins().uextend(types::I32, existing);

            for field in fields {
                let bit_in_byte = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 8u32.saturating_sub(bit_in_byte.saturating_add(field.wire_bit_length as u32));
                let mask = (1u32 << field.wire_bit_length).saturating_sub(1);
                let clear_mask = (!(mask << shift)) & 0xFF;
                let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            let final_b = bcx.ins().ireduce(types::I8, acc);
            bcx.ins().store(unaligned_mem_flags(), final_b, dst, start_offset);
        }
        2 => {
            let mut existing = bcx.ins().load(types::I16, unaligned_mem_flags(), dst, start_offset);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let mut acc = bcx.ins().uextend(types::I32, existing);

            for field in fields {
                let bit_in_word = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 16u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let mask = (1u32 << field.wire_bit_length).saturating_sub(1);
                let clear_mask = (!(mask << shift)) & 0xFFFF;
                let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            let mut final_w = bcx.ins().ireduce(types::I16, acc);
            if needs_bswap {
                final_w = bcx.ins().bswap(final_w);
            }
            bcx.ins().store(unaligned_mem_flags(), final_w, dst, start_offset);
        }
        4 => {
            let mut existing = bcx.ins().load(types::I32, unaligned_mem_flags(), dst, start_offset);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let mut acc = existing;

            for field in fields {
                let bit_in_word = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 32u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let mask = (1u64 << field.wire_bit_length).saturating_sub(1) as u32;
                let clear_mask = !(mask << shift);
                let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            if needs_bswap {
                acc = bcx.ins().bswap(acc);
            }
            bcx.ins().store(unaligned_mem_flags(), acc, dst, start_offset);
        }
        8 => {
            let mut existing = bcx.ins().load(types::I64, unaligned_mem_flags(), dst, start_offset);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let mut acc = existing;

            for field in fields {
                let bit_in_word = (field.wire_bit_offset.saturating_sub(start_byte.saturating_mul(8))) as u32;
                let shift = 64u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let mask = if field.wire_bit_length == 64 {
                    u64::MAX
                } else {
                    (1u64 << field.wire_bit_length).saturating_sub(1)
                };
                let clear_mask = !(mask << shift);
                let clear_val = bcx.ins().iconst(types::I64, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                let raw_val = load_encoded_scalar(bcx, src, field, types::I64)?;
                let mask_val = bcx.ins().iconst(types::I64, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I64, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            if needs_bswap {
                acc = bcx.ins().bswap(acc);
            }
            bcx.ins().store(unaligned_mem_flags(), acc, dst, start_offset);
        }
        other => {
            return Err(JitError::CompilationFailed(format!(
                "invalid fused bitfield word size {other}"
            )));
        }
    }
    Ok(())
}

pub(super) fn emit_decode_field(
    bcx: &mut FunctionBuilder,
    ptr_type: types::Type,
    src: Value,
    dst: Value,
    field: &JitFieldMeta,
    min_wire_bytes: usize,
) -> JitResult<()> {
    let wire_bit_offset = field.wire_bit_offset;
    let wire_bit_length = field.wire_bit_length;
    let is_byte_aligned = wire_bit_offset.is_multiple_of(8) && wire_bit_length.is_multiple_of(8);
    let needs_bswap = (field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (field.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    if is_byte_aligned {
        let byte_offset = offset_i32(wire_bit_offset / 8, "wire")?;
        let byte_len = wire_bit_length / 8;
        let dst_offset = offset_i32(field.dst_offset, "dst")?;

        match byte_len {
            1 => {
                let val = bcx.ins().load(types::I8, unaligned_mem_flags(), src, byte_offset);
                store_decoded_scalar(bcx, dst, field, val, types::I8)?;
            }
            2 => {
                let mut val = bcx.ins().load(types::I16, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                store_decoded_scalar(bcx, dst, field, val, types::I16)?;
            }
            4 => {
                let mut val = bcx.ins().load(types::I32, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                store_decoded_scalar(bcx, dst, field, val, types::I32)?;
            }
            8 => {
                let mut val = bcx.ins().load(types::I64, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                store_decoded_scalar(bcx, dst, field, val, types::I64)?;
            }
            other => {
                // Chunked multi-byte transfer (64-bit, 32-bit, 16-bit, 8-bit unaligned words)
                emit_chunked_copy(bcx, ptr_type, src, byte_offset, dst, dst_offset, other)?;
            }
        }
    } else {
        // Sub-byte bitfield extraction bounded by `min_wire_bytes`.
        let start_byte_usize = wire_bit_offset / 8;
        let start_byte = offset_i32(start_byte_usize, "wire")?;
        let bit_in_byte = (wire_bit_offset % 8) as u32;
        let span_bits = bit_in_byte.saturating_add(wire_bit_length as u32);
        let span_bytes = span_bits.div_ceil(8) as usize;
        let avail_bytes = min_wire_bytes.saturating_sub(start_byte_usize);

        if span_bits <= 8 && avail_bytes >= 1 {
            let byte = bcx.ins().load(types::I8, unaligned_mem_flags(), src, start_byte);
            let ext = bcx.ins().uextend(types::I32, byte);
            let shift = 8u32.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(ext, shift_val);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I32);
            store_decoded_scalar(bcx, dst, field, val, types::I32)?;
        } else if span_bits <= 16 && avail_bytes >= 2 {
            let mut word = bcx.ins().load(types::I16, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            let ext = bcx.ins().uextend(types::I32, word);
            let shift = 16u32.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(ext, shift_val);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I32);
            store_decoded_scalar(bcx, dst, field, val, types::I32)?;
        } else if span_bits <= 32 && avail_bytes >= 4 {
            // Load 32-bit word enclosing the bitfield
            let mut word = bcx.ins().load(types::I32, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            let shift = 32u32.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(word, shift_val);
            let mask = (1u64 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I32);
            store_decoded_scalar(bcx, dst, field, val, types::I32)?;
        } else if avail_bytes >= 8 {
            // 64-bit enclosing word
            let mut word = bcx.ins().load(types::I64, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            let shift = 64u32.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ushr(word, shift_val);
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I64);
            store_decoded_scalar(bcx, dst, field, val, types::I64)?;
        } else {
            // Byte-by-byte fallback for exact-length buffers where loading a full word would read past `min_wire_bytes`.
            let eight = bcx.ins().iconst(types::I64, 8);
            let mut acc = bcx.ins().iconst(types::I64, 0);
            for i in 0..span_bytes {
                let byte_off = start_byte
                    .checked_add(offset_i32(i, "bitfield span")?)
                    .ok_or_else(|| JitError::CompilationFailed("bitfield offset overflow".into()))?;
                let b = bcx.ins().load(types::I8, unaligned_mem_flags(), src, byte_off);
                let b64 = bcx.ins().uextend(types::I64, b);
                let shl = bcx.ins().ishl(acc, eight);
                acc = bcx.ins().bor(shl, b64);
            }
            let total_bits = (span_bytes as u32).saturating_mul(8);
            let shift = total_bits.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ushr(acc, shift_val);
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I64);
            store_decoded_scalar(bcx, dst, field, val, types::I64)?;
        }
    }
    Ok(())
}

pub(super) fn emit_encode_field(
    bcx: &mut FunctionBuilder,
    ptr_type: types::Type,
    src: Value,
    dst: Value,
    field: &JitFieldMeta,
    min_wire_bytes: usize,
) -> JitResult<()> {
    let wire_bit_offset = field.wire_bit_offset;
    let wire_bit_length = field.wire_bit_length;
    let is_byte_aligned = wire_bit_offset.is_multiple_of(8) && wire_bit_length.is_multiple_of(8);
    let needs_bswap = (field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (field.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    if is_byte_aligned {
        let byte_offset = offset_i32(wire_bit_offset / 8, "wire")?;
        let byte_len = wire_bit_length / 8;
        let src_offset = offset_i32(field.dst_offset, "src")?;

        match byte_len {
            1 => {
                let val = load_encoded_scalar(bcx, src, field, types::I8)?;
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            2 => {
                let mut val = load_encoded_scalar(bcx, src, field, types::I16)?;
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            4 => {
                let mut val = load_encoded_scalar(bcx, src, field, types::I32)?;
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            8 => {
                let mut val = load_encoded_scalar(bcx, src, field, types::I64)?;
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            other => {
                // Chunked multi-byte transfer (64-bit, 32-bit, 16-bit, 8-bit unaligned words)
                emit_chunked_copy(bcx, ptr_type, src, src_offset, dst, byte_offset, other)?;
            }
        }
    } else {
        // Sub-byte bitfield insertion bounded by `min_wire_bytes`.
        let start_byte_usize = wire_bit_offset / 8;
        let start_byte = offset_i32(start_byte_usize, "wire")?;
        let bit_in_byte = (wire_bit_offset % 8) as u32;
        let span_bits = bit_in_byte.saturating_add(wire_bit_length as u32);
        let span_bytes = span_bits.div_ceil(8) as usize;
        let avail_bytes = min_wire_bytes.saturating_sub(start_byte_usize);

        if span_bits <= 8 && avail_bytes >= 1 {
            let existing = bcx.ins().load(types::I8, unaligned_mem_flags(), dst, start_byte);
            let ext_existing = bcx.ins().uextend(types::I32, existing);
            let shift = 8u32.saturating_sub(span_bits);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let clear_mask = (!(mask << shift)) & 0xFF;
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(ext_existing, clear_val);

            let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let combined = bcx.ins().bor(cleared, shifted);
            let final_b = bcx.ins().ireduce(types::I8, combined);
            bcx.ins().store(unaligned_mem_flags(), final_b, dst, start_byte);
        } else if span_bits <= 16 && avail_bytes >= 2 {
            let mut existing = bcx.ins().load(types::I16, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let ext_existing = bcx.ins().uextend(types::I32, existing);
            let shift = 16u32.saturating_sub(span_bits);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let clear_mask = (!(mask << shift)) & 0xFFFF;
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(ext_existing, clear_val);

            let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let combined = bcx.ins().bor(cleared, shifted);
            let mut final_w = bcx.ins().ireduce(types::I16, combined);
            if needs_bswap {
                final_w = bcx.ins().bswap(final_w);
            }
            bcx.ins().store(unaligned_mem_flags(), final_w, dst, start_byte);
        } else if span_bits <= 32 && avail_bytes >= 4 {
            let mut existing = bcx.ins().load(types::I32, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let shift = 32u32.saturating_sub(span_bits);
            let mask = (1u64 << wire_bit_length).saturating_sub(1) as u32;
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins().store(unaligned_mem_flags(), combined, dst, start_byte);
        } else if avail_bytes >= 8 {
            let mut existing = bcx.ins().load(types::I64, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let shift = 64u32.saturating_sub(span_bits);
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I64, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            let raw_val = load_encoded_scalar(bcx, src, field, types::I64)?;
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins().store(unaligned_mem_flags(), combined, dst, start_byte);
        } else {
            let eight = bcx.ins().iconst(types::I64, 8);
            let mut existing = bcx.ins().iconst(types::I64, 0);
            for i in 0..span_bytes {
                let byte_off = start_byte
                    .checked_add(offset_i32(i, "bitfield span")?)
                    .ok_or_else(|| JitError::CompilationFailed("bitfield offset overflow".into()))?;
                let b = bcx.ins().load(types::I8, unaligned_mem_flags(), dst, byte_off);
                let b64 = bcx.ins().uextend(types::I64, b);
                let shl = bcx.ins().ishl(existing, eight);
                existing = bcx.ins().bor(shl, b64);
            }
            let total_bits = (span_bytes as u32).saturating_mul(8);
            let shift = total_bits.saturating_sub(span_bits);
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I64, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            let raw_val = load_encoded_scalar(bcx, src, field, types::I64)?;
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let combined = bcx.ins().bor(cleared, shifted);
            for i in 0..span_bytes {
                let byte_shift = span_bytes
                    .saturating_sub(1)
                    .saturating_sub(i)
                    .saturating_mul(8) as i64;
                let bs_val = bcx.ins().iconst(types::I64, byte_shift);
                let byte_u64 = bcx.ins().ushr(combined, bs_val);
                let byte_u8 = bcx.ins().ireduce(types::I8, byte_u64);
                let byte_off = start_byte
                    .checked_add(offset_i32(i, "bitfield span")?)
                    .ok_or_else(|| JitError::CompilationFailed("bitfield offset overflow".into()))?;
                bcx.ins().store(unaligned_mem_flags(), byte_u8, dst, byte_off);
            }
        }
    }
    Ok(())
}

/// Emits a counted Cranelift loop decoding `arr.count` uniform byte-aligned scalars from `src` to `dst`.
pub(super) fn emit_decode_array_loop(
    bcx: &mut FunctionBuilder,
    ptr_type: types::Type,
    src: Value,
    dst: Value,
    arr: &JitArrayMeta,
) -> JitResult<()> {
    let stride = arr.dst_elem_stride;
    if !arr.is_loop_eligible() {
        return Err(JitError::CompilationFailed(format!(
            "array '{}' does not meet loop invariants",
            arr.name
        )));
    }
    let wire_base = arr.wire_bit_offset / 8;
    let total_bytes = arr
        .count
        .checked_mul(stride)
        .ok_or_else(|| JitError::CompilationFailed("array byte size overflow".into()))?;
    let total_i64 = i64::try_from(total_bytes)
        .map_err(|_| JitError::CompilationFailed("array byte size overflows i64".into()))?;
    let wire_base_i64 = i64::try_from(wire_base)
        .map_err(|_| JitError::CompilationFailed("wire base overflows i64".into()))?;
    let dst_base_i64 = i64::try_from(arr.dst_base_offset)
        .map_err(|_| JitError::CompilationFailed("dst base overflows i64".into()))?;

    let wire_ptr = bcx.ins().iadd_imm_s(src, wire_base_i64);
    let dst_ptr = bcx.ins().iadd_imm_s(dst, dst_base_i64);
    let zero = bcx.ins().iconst(ptr_type, 0);
    let limit = bcx.ins().iconst(ptr_type, total_i64);
    let needs_bswap = (arr.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (arr.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    let loop_hdr = bcx.create_block();
    let loop_body = bcx.create_block();
    let loop_exit = bcx.create_block();
    bcx.append_block_param(loop_hdr, ptr_type);
    bcx.ins().jump(loop_hdr, &[zero.into()]);

    bcx.switch_to_block(loop_hdr);
    let byte_off = bcx
        .block_params(loop_hdr)
        .first()
        .copied()
        .ok_or_else(|| JitError::CompilationFailed("missing loop induction param".into()))?;
    let has_more = bcx.ins().icmp(IntCC::UnsignedLessThan, byte_off, limit);
    bcx.ins().brif(has_more, loop_body, &[], loop_exit, &[]);

    bcx.switch_to_block(loop_body);
    let w_elem = bcx.ins().iadd(wire_ptr, byte_off);
    let d_elem = bcx.ins().iadd(dst_ptr, byte_off);
    match stride {
        1 => {
            let mut val = bcx.ins().load(types::I8, unaligned_mem_flags(), w_elem, 0);
            if arr.simple_type == DfdlSimpleType::Boolean {
                val = nonzero_to_bool_i8(bcx, val, types::I8);
            }
            bcx.ins().store(unaligned_mem_flags(), val, d_elem, 0);
        }
        2 => {
            let mut val = bcx.ins().load(types::I16, unaligned_mem_flags(), w_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, d_elem, 0);
        }
        4 => {
            let mut val = bcx.ins().load(types::I32, unaligned_mem_flags(), w_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, d_elem, 0);
        }
        8 => {
            let mut val = bcx.ins().load(types::I64, unaligned_mem_flags(), w_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, d_elem, 0);
        }
        other => {
            return Err(JitError::CompilationFailed(format!(
                "unsupported array element stride {other}"
            )));
        }
    }
    let next_off = bcx.ins().iadd_imm_s(byte_off, stride as i64);
    bcx.ins().jump(loop_hdr, &[next_off.into()]);

    bcx.switch_to_block(loop_exit);
    Ok(())
}

/// Emits a counted Cranelift loop encoding `arr.count` uniform scalars from `src` to `dst`.
pub(super) fn emit_encode_array_loop(
    bcx: &mut FunctionBuilder,
    ptr_type: types::Type,
    src: Value,
    dst: Value,
    arr: &JitArrayMeta,
) -> JitResult<()> {
    let stride = arr.dst_elem_stride;
    if !arr.is_loop_eligible() {
        return Err(JitError::CompilationFailed(format!(
            "array '{}' does not meet loop invariants",
            arr.name
        )));
    }
    let wire_base = arr.wire_bit_offset / 8;
    let total_bytes = arr
        .count
        .checked_mul(stride)
        .ok_or_else(|| JitError::CompilationFailed("array byte size overflow".into()))?;
    let total_i64 = i64::try_from(total_bytes)
        .map_err(|_| JitError::CompilationFailed("array byte size overflows i64".into()))?;
    let wire_base_i64 = i64::try_from(wire_base)
        .map_err(|_| JitError::CompilationFailed("wire base overflows i64".into()))?;
    let src_base_i64 = i64::try_from(arr.dst_base_offset)
        .map_err(|_| JitError::CompilationFailed("src base overflows i64".into()))?;

    let src_ptr = bcx.ins().iadd_imm_s(src, src_base_i64);
    let wire_ptr = bcx.ins().iadd_imm_s(dst, wire_base_i64);
    let zero = bcx.ins().iconst(ptr_type, 0);
    let limit = bcx.ins().iconst(ptr_type, total_i64);
    let needs_bswap = (arr.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (arr.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    let loop_hdr = bcx.create_block();
    let loop_body = bcx.create_block();
    let loop_exit = bcx.create_block();
    bcx.append_block_param(loop_hdr, ptr_type);
    bcx.ins().jump(loop_hdr, &[zero.into()]);

    bcx.switch_to_block(loop_hdr);
    let byte_off = bcx
        .block_params(loop_hdr)
        .first()
        .copied()
        .ok_or_else(|| JitError::CompilationFailed("missing loop induction param".into()))?;
    let has_more = bcx.ins().icmp(IntCC::UnsignedLessThan, byte_off, limit);
    bcx.ins().brif(has_more, loop_body, &[], loop_exit, &[]);

    bcx.switch_to_block(loop_body);
    let s_elem = bcx.ins().iadd(src_ptr, byte_off);
    let w_elem = bcx.ins().iadd(wire_ptr, byte_off);
    match stride {
        1 => {
            let mut val = bcx.ins().load(types::I8, unaligned_mem_flags(), s_elem, 0);
            if arr.simple_type == DfdlSimpleType::Boolean {
                val = nonzero_to_bool_i8(bcx, val, types::I8);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        2 => {
            let mut val = bcx.ins().load(types::I16, unaligned_mem_flags(), s_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        4 => {
            let mut val = bcx.ins().load(types::I32, unaligned_mem_flags(), s_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        8 => {
            let mut val = bcx.ins().load(types::I64, unaligned_mem_flags(), s_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        other => {
            return Err(JitError::CompilationFailed(format!(
                "unsupported array element stride {other}"
            )));
        }
    }
    let next_off = bcx.ins().iadd_imm_s(byte_off, stride as i64);
    bcx.ins().jump(loop_hdr, &[next_off.into()]);

    bcx.switch_to_block(loop_exit);
    Ok(())
}
