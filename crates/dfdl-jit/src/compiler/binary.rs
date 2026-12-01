//! Scalar and register-fused bitfield Cranelift IR emitters.

use cranelift::prelude::*;

use crate::layout::JitFieldMeta;
use dfdl_core::io::traits::ByteOrder;

use super::text::emit_chunked_copy;
use super::unaligned_mem_flags;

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
) {
    let needs_bswap = (byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));
    let start_offset = start_byte as i32;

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
                let dst_offset = field.dst_offset as i32;
                match field.dst_size {
                    1 => {
                        let v = bcx.ins().ireduce(types::I8, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
                    }
                }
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
                let dst_offset = field.dst_offset as i32;
                match field.dst_size {
                    1 => {
                        let v = bcx.ins().ireduce(types::I8, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
                    }
                }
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
                let dst_offset = field.dst_offset as i32;
                match field.dst_size {
                    1 => {
                        let v = bcx.ins().ireduce(types::I8, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
                    }
                }
            }
        }
        _ => {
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
                let dst_offset = field.dst_offset as i32;
                match field.dst_size {
                    1 => {
                        let v = bcx.ins().ireduce(types::I8, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    4 => {
                        let v = bcx.ins().ireduce(types::I32, masked);
                        bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
                    }
                }
            }
        }
    }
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
) {
    let needs_bswap = (byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));
    let start_offset = start_byte as i32;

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

                let src_offset = field.dst_offset as i32;
                let raw_val = match field.dst_size {
                    1 => {
                        let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    _ => bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset),
                };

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

                let src_offset = field.dst_offset as i32;
                let raw_val = match field.dst_size {
                    1 => {
                        let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    _ => bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset),
                };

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

                let src_offset = field.dst_offset as i32;
                let raw_val = match field.dst_size {
                    1 => {
                        let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    _ => bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset),
                };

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
        _ => {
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

                let src_offset = field.dst_offset as i32;
                let raw_val = match field.dst_size {
                    1 => {
                        let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I64, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I64, v)
                    }
                    4 => {
                        let v = bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset);
                        bcx.ins().uextend(types::I64, v)
                    }
                    _ => bcx.ins().load(types::I64, unaligned_mem_flags(), src, src_offset),
                };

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
    }
}

pub(super) fn emit_decode_field(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    field: &JitFieldMeta,
) {
    let wire_bit_offset = field.wire_bit_offset;
    let wire_bit_length = field.wire_bit_length;
    let is_byte_aligned = wire_bit_offset.is_multiple_of(8) && wire_bit_length.is_multiple_of(8);
    let needs_bswap = (field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (field.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    if is_byte_aligned {
        let byte_offset = (wire_bit_offset / 8) as i32;
        let byte_len = wire_bit_length / 8;
        let dst_offset = field.dst_offset as i32;

        match byte_len {
            1 => {
                let val = bcx.ins().load(types::I8, unaligned_mem_flags(), src, byte_offset);
                bcx.ins().store(unaligned_mem_flags(), val, dst, dst_offset);
            }
            2 => {
                let mut val = bcx.ins().load(types::I16, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, dst_offset);
            }
            4 => {
                let mut val = bcx.ins().load(types::I32, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, dst_offset);
            }
            8 => {
                let mut val = bcx.ins().load(types::I64, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, dst_offset);
            }
            other => {
                // Chunked multi-byte transfer (64-bit, 32-bit, 16-bit, 8-bit unaligned words)
                emit_chunked_copy(bcx, src, byte_offset, dst, dst_offset, other);
            }
        }
    } else {
        // Sub-byte bitfield extraction
        let start_byte = (wire_bit_offset / 8) as i32;
        let bit_in_byte = (wire_bit_offset % 8) as u32;
        let dst_offset = field.dst_offset as i32;

        if bit_in_byte.saturating_add(wire_bit_length as u32) <= 8 {
            let byte = bcx.ins().load(types::I8, unaligned_mem_flags(), src, start_byte);
            let ext = bcx.ins().uextend(types::I32, byte);
            let shift = 8u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(ext, shift_val);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);

            match field.dst_size {
                1 => {
                    let v = bcx.ins().ireduce(types::I8, masked);
                    bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                }
                2 => {
                    let v = bcx.ins().ireduce(types::I16, masked);
                    bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                }
                _ => {
                    bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
                }
            }
        } else if bit_in_byte.saturating_add(wire_bit_length as u32) <= 16 {
            let mut word = bcx.ins().load(types::I16, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            let ext = bcx.ins().uextend(types::I32, word);
            let shift = 16u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(ext, shift_val);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);

            match field.dst_size {
                1 => {
                    let v = bcx.ins().ireduce(types::I8, masked);
                    bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                }
                2 => {
                    let v = bcx.ins().ireduce(types::I16, masked);
                    bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                }
                _ => {
                    bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
                }
            }
        } else if wire_bit_length <= 32 {
            // Load 32-bit word enclosing the bitfield
            let mut word = bcx.ins().load(types::I32, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            let shift = 32u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(word, shift_val);
            let mask = (1u64 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);

            match field.dst_size {
                1 => {
                    let v = bcx.ins().ireduce(types::I8, masked);
                    bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                }
                2 => {
                    let v = bcx.ins().ireduce(types::I16, masked);
                    bcx.ins().store(unaligned_mem_flags(), v, dst, dst_offset);
                }
                _ => {
                    bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
                }
            }
        } else {
            // 64-bit enclosing word
            let mut word = bcx.ins().load(types::I64, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            let shift = 64u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ushr(word, shift_val);
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            bcx.ins().store(unaligned_mem_flags(), masked, dst, dst_offset);
        }
    }
}

pub(super) fn emit_encode_field(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    field: &JitFieldMeta,
) {
    let wire_bit_offset = field.wire_bit_offset;
    let wire_bit_length = field.wire_bit_length;
    let is_byte_aligned = wire_bit_offset.is_multiple_of(8) && wire_bit_length.is_multiple_of(8);
    let needs_bswap = (field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (field.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    if is_byte_aligned {
        let byte_offset = (wire_bit_offset / 8) as i32;
        let byte_len = wire_bit_length / 8;
        let src_offset = field.dst_offset as i32;

        match byte_len {
            1 => {
                let val = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            2 => {
                let mut val = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            4 => {
                let mut val = bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            8 => {
                let mut val = bcx.ins().load(types::I64, unaligned_mem_flags(), src, src_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            other => {
                // Chunked multi-byte transfer (64-bit, 32-bit, 16-bit, 8-bit unaligned words)
                emit_chunked_copy(bcx, src, src_offset, dst, byte_offset, other);
            }
        }
    } else {
        // Sub-byte bitfield insertion
        let start_byte = (wire_bit_offset / 8) as i32;
        let bit_in_byte = (wire_bit_offset % 8) as u32;
        let src_offset = field.dst_offset as i32;

        if bit_in_byte.saturating_add(wire_bit_length as u32) <= 8 {
            let existing = bcx.ins().load(types::I8, unaligned_mem_flags(), dst, start_byte);
            let ext_existing = bcx.ins().uextend(types::I32, existing);
            let shift = 8u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let clear_mask = (!(mask << shift)) & 0xFF;
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(ext_existing, clear_val);

            let raw_val = match field.dst_size {
                1 => {
                    let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                2 => {
                    let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                _ => bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset),
            };

            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let combined = bcx.ins().bor(cleared, shifted);
            let final_b = bcx.ins().ireduce(types::I8, combined);
            bcx.ins().store(unaligned_mem_flags(), final_b, dst, start_byte);
        } else if bit_in_byte.saturating_add(wire_bit_length as u32) <= 16 {
            let mut existing = bcx.ins().load(types::I16, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let ext_existing = bcx.ins().uextend(types::I32, existing);
            let shift = 16u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let clear_mask = (!(mask << shift)) & 0xFFFF;
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(ext_existing, clear_val);

            let raw_val = match field.dst_size {
                1 => {
                    let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                2 => {
                    let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                _ => bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset),
            };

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
        } else if wire_bit_length <= 32 {
            let mut existing = bcx.ins().load(types::I32, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let shift = 32u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let mask = (1u64 << wire_bit_length).saturating_sub(1) as u32;
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            let raw_val = match field.dst_size {
                1 => {
                    let v = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                2 => {
                    let v = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                _ => bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_offset),
            };

            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins().store(unaligned_mem_flags(), combined, dst, start_byte);
        } else {
            let mut existing = bcx.ins().load(types::I64, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let shift = 64u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I64, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            let raw_val = bcx.ins().load(types::I64, unaligned_mem_flags(), src, src_offset);
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins().store(unaligned_mem_flags(), combined, dst, start_byte);
        }
    }
}
