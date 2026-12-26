//! Scalar, register-fused bitfield, and counted array-loop Cranelift IR emitters.
//!
//! # Architecture Role
//!
//! This module implements the binary data-plane code generation backend for `crates/dfdl-jit`.
//! It is invoked by `compiler::structure` when lowering planned `OptimizedOp` items into
//! Cranelift SSA IR for both:
//! - **Decoding**: unpacking wire bytes (`src`) into a flat host record buffer (`dst`).
//! - **Encoding**: packing host record fields (`src`) back into wire bytes (`dst`).
//!
//! ## Emitter Surface
//!
//! - Scalar & bitfield emitters: `emit_decode_field` and `emit_encode_field`.
//! - Register-fused bitfield window emitters: `emit_decode_fused_bitfields` and
//!   `emit_encode_fused_bitfields`.
//! - Counted uniform array-loop emitters: `emit_decode_array_loop` and
//!   `emit_encode_array_loop`.
//!
//! ## Bitfield Register Mapping
//!
//! After optional `bswap` converts a `W`-bit wire word into host integer significance order
//! (`bit W-1` = MSB, `bit 0` = LSB), a field at relative bit offset `bit_in_word` with width
//! `len = wire_bit_length` occupies `[W - bit_in_word - len .. W - bit_in_word)`:
//!
//! ```text
//! MSB (bit W-1)                                    LSB (bit 0)
//! +---------------+------------------+-----------------------+
//! | leading bits  |   target field   |    trailing bits      |
//! | (bit_in_word) |  (len = width)   | (shift = W - b - len) |
//! +---------------+------------------+-----------------------+
//! ```
//!
//! Decoding shifts right by `shift` and masks with `(1 << len) - 1`; encoding clears the
//! target lane with `!(mask << shift)` and ORs `(val & mask) << shift` into the accumulator.
//!
//! # Key Invariants
//!
//! - **Unaligned memory access**: Both wire buffers and packed host record structs may lie at
//!   arbitrary byte alignments, so every load and store uses `unaligned_mem_flags`.
//! - **Bounded `i32` displacements**: Cranelift memory instructions take signed 32-bit
//!   immediate offsets. All byte offsets are validated with `offset_i32` (upheld upstream
//!   by `MAX_JIT_RECORD_BYTES`) before IR emission to prevent silent wraparound.
//! - **Bit numbering & endianness**: `wire_bit_offset` is 0-based MSB-first within the wire
//!   stream. Multi-byte integer words are byte-swapped (`bswap`) when the schema `byteOrder`
//!   differs from the host CPU endianness, and sub-byte bitfields are shifted and masked in
//!   host register order.
//! - **Safe sub-byte windowing**: Unaligned bitfield emitters check `min_wire_bytes` so word
//!   loads and read-modify-write stores never cross the end of an exact-sized buffer.
//! - **Canonical booleans**: `DfdlSimpleType::Boolean` occupies 1 host byte (`dst_size == 1`);
//!   decoding normalizes any non-zero representation to `1u8`, and encoding serializes non-zero
//!   as all-1-bits (`!0 & mask`) per DFDL 1.0 §13.10 (`binaryBooleanTrueRep=""`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Length and alignment)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integer representation and `byteOrder`)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary floating-point representation)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary boolean representation)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Opaque binary / `xs:hexBinary`)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and fixed occurrence counts)

use cranelift::prelude::*;

use crate::error::{JitError, JitResult};
use crate::layout::{JitArrayMeta, JitFieldMeta};
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::ByteOrder;

use super::text::emit_chunked_copy;
use super::unaligned_mem_flags;

/// Converts a `usize` byte offset into a signed 32-bit Cranelift immediate displacement.
///
/// Cranelift's `load` and `store` instructions accept a signed `i32` offset relative to
/// the base pointer. Validating here ensures large layouts fail cleanly during JIT
/// compilation rather than wrapping negatively at codegen time.
///
/// # Arguments
///
/// - `offset`: Zero-based byte offset from a wire or record base pointer.
/// - `label`: Human-readable buffer role (e.g., `"wire"`, `"dst"`, `"src"`) for diagnostics.
///
/// # Returns
///
/// The offset narrowed to `i32` when `offset <= i32::MAX as usize`.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if `offset` overflows `i32::MAX`.
///
/// # Examples
///
/// ```text
/// offset_i32(1024, "wire") -> Ok(1024)
/// offset_i32(usize::MAX, "wire") -> Err(CompilationFailed)
/// ```
#[inline]
fn offset_i32(offset: usize, label: &str) -> JitResult<i32> {
    // Reject offsets exceeding `i32::MAX` so Cranelift immediate displacements never wrap.
    i32::try_from(offset).map_err(|_| {
        JitError::CompilationFailed(format!("JIT {label} offset {offset} overflows i32"))
    })
}

/// Sign-extends an extracted `wire_bit_length`-wide integer within `reg_type` when `field.is_signed`.
///
/// Sub-byte and non-power-of-two bitfields arrive zero-padded in the lower bits of `reg_type`.
/// When the DFDL simple type is signed two's complement, the bit at index `wire_bit_length - 1`
/// must be replicated across all higher bits of `reg_type`.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder` positioned at the current IR block.
/// - `val`: Right-aligned, zero-masked integer SSA value of Cranelift type `reg_type`.
/// - `field`: Field metadata providing `is_signed` and `wire_bit_length` (in bits).
/// - `reg_type`: Enclosing Cranelift integer register type (typically `types::I32` or `types::I64`).
///
/// # Returns
///
/// A `Value` of type `reg_type`, arithmetically sign-extended if `field.is_signed` and
/// `field.wire_bit_length < reg_type.bits()`, or `val` unchanged otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Two's complement signed binary integers)
fn sign_extend_if_signed(
    bcx: &mut FunctionBuilder,
    val: Value,
    field: &JitFieldMeta,
    reg_type: types::Type,
) -> Value {
    let reg_bits = reg_type.bits() as usize;
    // Only 2..(reg_bits-1) signed bitfields require sign-bit propagation; 1-bit signed values
    // are not sign-extended (`1` -> `+1`), matching `dfdl_kernel::shared::binary_scalar::sign_extend` (`AUD-H08`).
    if field.is_signed && field.wire_bit_length > 1 && field.wire_bit_length < reg_bits {
        // Shift the MSB of the `wire_bit_length`-bit field to the register sign bit, then
        // arithmetic-shift back down so `sshr` replicates the sign bit across the gap.
        let shift = reg_bits.saturating_sub(field.wire_bit_length) as i64;
        let shift_val = bcx.ins().iconst(reg_type, shift);
        let shl = bcx.ins().ishl(val, shift_val);
        bcx.ins().sshr(shl, shift_val)
    } else {
        // Unsigned fields and full-register-width signed fields already carry valid upper bits.
        val
    }
}

/// Converts any non-zero integer value of `reg_type` to `types::I8` `1`, or `0` to `0`.
///
/// Implements branchless boolean normalization using `icmp(IntCC::NotEqual)` + `select`,
/// guaranteeing that any non-zero binary boolean bit pattern on the wire or in host memory
/// maps to canonical Rust `bool` byte `1u8`.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`.
/// - `val`: Input SSA value of integer type `reg_type`.
/// - `reg_type`: Cranelift integer type of `val` (e.g., `types::I8`, `types::I32`, `types::I64`).
///
/// # Returns
///
/// A `types::I8` SSA value equal to `1` when `val != 0`, or `0` when `val == 0`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary boolean true/false representations)
fn nonzero_to_bool_i8(bcx: &mut FunctionBuilder, val: Value, reg_type: types::Type) -> Value {
    let zero = bcx.ins().iconst(reg_type, 0);
    // Compare against zero and select canonical `1` or `0` without introducing control-flow branches.
    let cmp = bcx.ins().icmp(IntCC::NotEqual, val, zero);
    let one = bcx.ins().iconst(types::I8, 1);
    let zero_b = bcx.ins().iconst(types::I8, 0);
    bcx.ins().select(cmp, one, zero_b)
}

/// Stores an extracted scalar `val` (of type `val_type`) into `dst + field.dst_offset`.
///
/// Adapts the register width `val_type` to the host record slot width `field.dst_size` using
/// `ireduce` (when narrowing), `sextend` (when widening a signed integer), or `uextend` (when
/// widening an unsigned integer or float bit-pattern). `DfdlSimpleType::Boolean` fields are
/// strictly required to have `dst_size == 1` and are normalized to `0`/`1`.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`.
/// - `dst`: Base pointer `Value` to the destination host record buffer.
/// - `field`: Target field metadata specifying `dst_offset`, `dst_size`, `simple_type`, and `is_signed`.
/// - `val`: Decoded scalar `Value` already adjusted for endianness and sign extension.
/// - `val_type`: Cranelift IR type of `val` (`I8`, `I16`, `I32`, or `I64`).
///
/// # Returns
///
/// `Ok(())` after emitting the unaligned store to `dst + field.dst_offset`.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if:
/// - `field.dst_offset` overflows `i32`.
/// - A `Boolean` field has `field.dst_size != 1`.
/// - `field.dst_size` is not one of `{1, 2, 4, 8}`.
///
/// # Width Adaptation
///
/// Byte-aligned callers supply `val_type` matching the wire byte width (`I8`, `I16`, `I32`,
/// or `I64`), whereas sub-byte bitfield callers extract into `I32` or `I64`. This helper
/// bridges any mismatch between `val_type` and `field.dst_size` in host integer semantics.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Scalar integer bit widths and signedness)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean normalization)
fn store_decoded_scalar(
    bcx: &mut FunctionBuilder,
    dst: Value,
    field: &JitFieldMeta,
    val: Value,
    val_type: types::Type,
) -> JitResult<()> {
    let dst_offset = offset_i32(field.dst_offset, "dst")?;
    // Booleans always occupy 1 byte in the host layout and must hold strictly 0 or 1.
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
    // Match host destination slot width in bytes and resize `val` from `val_bits` to match.
    let out = match field.dst_size {
        1 => {
            // Narrow wider register extractions (e.g. `I32` from bitfield masking) down to 1 byte.
            if val_bits > 8 {
                bcx.ins().ireduce(types::I8, val)
            } else {
                val
            }
        }
        2 => {
            // Bitfield extraction passes `I32`/`I64`; narrow to 16-bit host slot when wider.
            if val_bits > 16 {
                bcx.ins().ireduce(types::I16, val)
            } else if val_bits < 16 {
                // Preserve sign when widening an 8-bit decoded value into a 16-bit host slot.
                if field.is_signed {
                    bcx.ins().sextend(types::I16, val)
                } else {
                    bcx.ins().uextend(types::I16, val)
                }
            } else {
                // Exact 16-bit match (`I16 -> I16`): store directly without resizing.
                val
            }
        }
        4 => {
            // Reduce 64-bit register extractions (e.g. unaligned >32-bit bitfield fallback) to I32.
            if val_bits > 32 {
                bcx.ins().ireduce(types::I32, val)
            } else if val_bits < 32 {
                // Widen 8-bit or 16-bit decoded values into a 32-bit host slot with sign awareness.
                if field.is_signed {
                    bcx.ins().sextend(types::I32, val)
                } else {
                    bcx.ins().uextend(types::I32, val)
                }
            } else {
                // Exact 32-bit match (`I32 -> I32`, including IEEE-754 f32 bit patterns).
                val
            }
        }
        8 => {
            if val_bits < 64 {
                // Widen sub-64-bit values to fill an 8-byte host slot.
                if field.is_signed {
                    bcx.ins().sextend(types::I64, val)
                } else {
                    bcx.ins().uextend(types::I64, val)
                }
            } else {
                // Exact 64-bit match (`I64 -> I64`, including IEEE-754 f64 bit patterns).
                val
            }
        }
        other => {
            // Reject unsupported scalar sizes; multi-byte opaque types use `emit_chunked_copy`.
            return Err(JitError::CompilationFailed(format!(
                "unsupported scalar dst_size {other} for field '{}'",
                field.name
            )));
        }
    };
    // Emit an unaligned store because host record structs may pack fields without padding.
    bcx.ins().store(unaligned_mem_flags(), out, dst, dst_offset);
    Ok(())
}

/// Converts any non-zero integer value of `src_type` to all-1-bits (`-1`, i.e. `!0 & mask`)
/// of `target_type`, or `0` to `0`.
///
/// Matches DFDL 1.0 §13.10 and `encode_binary_boolean_bits` when `binaryBooleanTrueRep=""`
/// and `binaryBooleanFalseRep="0"`. Sub-byte emitters mask the returned value to `bits`.
fn nonzero_to_all_ones(
    bcx: &mut FunctionBuilder,
    val: Value,
    src_type: types::Type,
    target_type: types::Type,
) -> Value {
    let zero_src = bcx.ins().iconst(src_type, 0);
    let cmp = bcx.ins().icmp(IntCC::NotEqual, val, zero_src);
    let all_ones = bcx.ins().iconst(target_type, -1);
    let zero_dst = bcx.ins().iconst(target_type, 0);
    bcx.ins().select(cmp, all_ones, zero_dst)
}

/// Loads a host scalar from `src + field.dst_offset` and converts it to `target_type`.
///
/// Used by both bitfield and byte-aligned encoding paths to read a host record field of width
/// `field.dst_size` (`1`, `2`, `4`, or `8` bytes) and normalize it to `target_type` in host
/// byte order. `DfdlSimpleType::Boolean` fields are validated to `dst_size == 1` and normalized
/// to `0` or all-1-bits (`!0 & mask`).
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`.
/// - `src`: Base pointer `Value` to the source host record buffer.
/// - `field`: Field metadata specifying `dst_offset`, `dst_size`, and `simple_type`.
/// - `target_type`: Desired Cranelift IR type (`I8`, `I16`, `I32`, or `I64`) for encoding.
///
/// # Returns
///
/// A `Value` of Cranelift type `target_type` holding the loaded scalar bits. Narrower sources
/// are zero-extended (`uextend`); wider sources are truncated (`ireduce`) to `target_type`.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if:
/// - `field.dst_offset` overflows `i32`.
/// - A `Boolean` field has `field.dst_size != 1`.
/// - `field.dst_size` is not one of `{1, 2, 4, 8}`.
///
/// # Width Adaptation
///
/// Bitfield callers request `I32` or `I64` and immediately apply a `wire_bit_length` bitmask,
/// so widening with `uextend` is safe even for signed fields (sign bits above `wire_bit_length`
/// are masked away before insertion). Byte-aligned callers request the exact wire type.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Integer bit-width serialization)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean serialization normalization)
fn load_encoded_scalar(
    bcx: &mut FunctionBuilder,
    src: Value,
    field: &JitFieldMeta,
    target_type: types::Type,
) -> JitResult<Value> {
    let src_offset = offset_i32(field.dst_offset, "src")?;
    // Encode host booleans as `0` or all-1s (`!0 & mask`) per DFDL §13.10 (`JIT-3`).
    if field.simple_type == DfdlSimpleType::Boolean {
        if field.dst_size != 1 {
            return Err(JitError::CompilationFailed(format!(
                "invalid boolean dst_size {} for '{}'",
                field.dst_size, field.name
            )));
        }
        let v = bcx
            .ins()
            .load(types::I8, unaligned_mem_flags(), src, src_offset);
        return Ok(nonzero_to_all_ones(bcx, v, types::I8, target_type));
    }
    // Load according to host slot size and adapt to `target_type` (callers mask bitfields as needed).
    let raw = match field.dst_size {
        1 => {
            let v = bcx
                .ins()
                .load(types::I8, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I8 {
                v
            } else {
                // Zero-extend keeps high bits clean prior to masking or bit-shifting.
                bcx.ins().uextend(target_type, v)
            }
        }
        2 => {
            // Load 16-bit host slot; bitfield callers mask to `wire_bit_length`, so `uextend` suffices.
            let v = bcx
                .ins()
                .load(types::I16, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I16 {
                v
            } else if target_type.bits() < 16 {
                // Narrow when packing a 16-bit host field into an 8-bit wire slot.
                bcx.ins().ireduce(target_type, v)
            } else {
                bcx.ins().uextend(target_type, v)
            }
        }
        4 => {
            // Load 32-bit host slot (int32, uint32, or f32 raw bits) and adapt to `target_type`.
            let v = bcx
                .ins()
                .load(types::I32, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I32 {
                v
            } else if target_type.bits() < 32 {
                // Narrow 32-bit host integers when encoding smaller wire representations.
                bcx.ins().ireduce(target_type, v)
            } else {
                bcx.ins().uextend(target_type, v)
            }
        }
        8 => {
            let v = bcx
                .ins()
                .load(types::I64, unaligned_mem_flags(), src, src_offset);
            if target_type == types::I64 {
                v
            } else {
                // Narrow 64-bit host values when packing into a smaller bitfield/wire slot.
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

/// Validated fused sub-byte bitfield group descriptor passed to decode/encode emitters.
pub(super) struct FusedBitfieldGroup<'a> {
    pub(super) start_byte: usize,
    pub(super) word_bytes: usize,
    pub(super) byte_order: ByteOrder,
    pub(super) fields: &'a [JitFieldMeta],
    pub(super) min_wire_bytes: usize,
}

/// Defense-in-depth bounds check ensuring a fused bitfield window and every member field
/// remain strictly within `[0..min_wire_bytes]` and `[start_byte * 8 .. (start_byte + word_bytes) * 8]`.
fn validate_fused_bitfield_bounds(group: &FusedBitfieldGroup<'_>) -> JitResult<()> {
    let end_byte = group
        .start_byte
        .checked_add(group.word_bytes)
        .ok_or_else(|| {
            JitError::CompilationFailed("fused bitfield wire span overflows usize".into())
        })?;
    if end_byte > group.min_wire_bytes {
        return Err(JitError::CompilationFailed(format!(
            "fused bitfield window [{}..{end_byte}] exceeds min_wire_bytes ({})",
            group.start_byte, group.min_wire_bytes
        )));
    }
    let window_start_bit = group.start_byte.checked_mul(8).ok_or_else(|| {
        JitError::CompilationFailed("fused bitfield start bit overflows usize".into())
    })?;
    let window_end_bit = end_byte.checked_mul(8).ok_or_else(|| {
        JitError::CompilationFailed("fused bitfield end bit overflows usize".into())
    })?;
    for field in group.fields {
        let field_end_bit = field
            .wire_bit_offset
            .checked_add(field.wire_bit_length)
            .ok_or_else(|| {
                JitError::CompilationFailed("fused bitfield member end bit overflows usize".into())
            })?;
        if field.wire_bit_offset < window_start_bit || field_end_bit > window_end_bit {
            return Err(JitError::CompilationFailed(format!(
                "fused bitfield member '{}' [{}, {}) escapes window [{window_start_bit}, {window_end_bit})",
                field.name, field.wire_bit_offset, field_end_bit
            )));
        }
    }
    Ok(())
}

/// Emits fused sub-byte bitfield extraction from a single register load.
///
/// Loads the enclosing word (`1`, `2`, `4`, or `8` bytes starting at `start_byte`) from
/// the wire buffer `src` into a CPU register exactly once, applies `bswap` if `byte_order`
/// differs from the target host endianness, and extracts each constituent bitfield in
/// `fields` purely in registers before storing each decoded scalar to `dst`.
///
/// Eliminates redundant memory loads and register spills for consecutive bitfields.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`.
/// - `src`: Base pointer `Value` to the incoming wire buffer.
/// - `dst`: Base pointer `Value` to the destination host record buffer.
/// - `start_byte`: Zero-based wire byte offset where the fused word begins.
/// - `word_bytes`: Enclosing word width in bytes; must be `1`, `2`, `4`, or `8`.
/// - `byte_order`: Wire byte order governing multi-byte word interpretation.
/// - `fields`: Slice of bitfield metadata entries all contained within `[start_byte .. start_byte + word_bytes)`.
///
/// # Returns
///
/// `Ok(())` after emitting the fused word load and per-field register extraction stores.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if `start_byte` overflows `i32`, `word_bytes` is
/// not in `{1, 2, 4, 8}`, or any field fails validation in `store_decoded_scalar`.
///
/// # Preconditions
///
/// Every entry in `fields` must have `wire_bit_offset >= start_byte * 8` and
/// `(wire_bit_offset - start_byte * 8) + wire_bit_length <= word_bytes * 8`, with
/// `word_bytes` matching the enclosing load width (`1`, `2`, `4`, or `8`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit-level length and alignment)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bitfield extraction and `byteOrder`)
pub(super) fn emit_decode_fused_bitfields(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    group: &FusedBitfieldGroup<'_>,
) -> JitResult<()> {
    validate_fused_bitfield_bounds(group)?;
    let FusedBitfieldGroup {
        start_byte,
        word_bytes,
        byte_order,
        fields,
        ..
    } = *group;
    // Byte-swap multi-byte wire words whenever wire endianness opposes host endianness.
    let needs_bswap = (byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));
    let start_offset = offset_i32(start_byte, "fused wire")?;

    match word_bytes {
        1 => {
            // Single-byte window: no bswap needed; widen to I32 for uniform shift/mask arithmetic.
            let byte = bcx
                .ins()
                .load(types::I8, unaligned_mem_flags(), src, start_offset);
            let ext = bcx.ins().uextend(types::I32, byte);
            for field in fields {
                // Convert stream bit offset to 0-based MSB-first offset within this byte, then
                // compute right-shift to align the field's LSB with bit 0.
                let bit_in_byte = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    8u32.saturating_sub(bit_in_byte.saturating_add(field.wire_bit_length as u32));
                // Right-shift away trailing bits, mask to `wire_bit_length`, sign-extend, and store.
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
            // Two-byte window: normalize word endianness once, then extract all member fields in I32.
            let mut word = bcx
                .ins()
                .load(types::I16, unaligned_mem_flags(), src, start_offset);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            // Zero-extend to I32 because Cranelift shift/mask ops on sub-32 registers widen anyway.
            let ext = bcx.ins().uextend(types::I32, word);
            for field in fields {
                // Right-shift count places the target field's LSB at bit 0 of the 16-bit window.
                let bit_in_word = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    16u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ushr(ext, shift_val);
                // Isolate the `wire_bit_length` low bits and sign-extend if the DFDL type is signed.
                let mask = (1u32 << field.wire_bit_length).saturating_sub(1);
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(shifted, mask_val);
                let val = sign_extend_if_signed(bcx, masked, field, types::I32);
                store_decoded_scalar(bcx, dst, field, val, types::I32)?;
            }
        }
        4 => {
            // Four-byte window: native 32-bit register load + optional bswap covers up to 32-bit fields.
            let mut word = bcx
                .ins()
                .load(types::I32, unaligned_mem_flags(), src, start_offset);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            for field in fields {
                // Compute MSB-first bit offset within the 32-bit word and right-shift to bit 0.
                let bit_in_word = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    32u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ushr(word, shift_val);
                // Compute mask in u64 first so `wire_bit_length == 32` does not overflow u32 shift.
                let mask = (1u64 << field.wire_bit_length).saturating_sub(1) as u32;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(shifted, mask_val);
                // Propagate the sign bit when signed, then narrow/widen into `field.dst_size`.
                let val = sign_extend_if_signed(bcx, masked, field, types::I32);
                store_decoded_scalar(bcx, dst, field, val, types::I32)?;
            }
        }
        8 => {
            // Eight-byte window: native 64-bit register load + optional bswap covers up to 64-bit fields.
            let mut word = bcx
                .ins()
                .load(types::I64, unaligned_mem_flags(), src, start_offset);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            for field in fields {
                // Compute MSB-first bit offset within the 64-bit word and shift field to bit 0.
                let bit_in_word = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    64u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let shift_val = bcx.ins().iconst(types::I64, shift as i64);
                let shifted = bcx.ins().ushr(word, shift_val);
                // Guard against `1u64 << 64` shift overflow for full-width 64-bit fields.
                let mask = if field.wire_bit_length == 64 {
                    u64::MAX
                } else {
                    (1u64 << field.wire_bit_length).saturating_sub(1)
                };
                // Mask off upper bits, sign-extend in I64 if signed, and store into host record.
                let mask_val = bcx.ins().iconst(types::I64, mask as i64);
                let masked = bcx.ins().band(shifted, mask_val);
                let val = sign_extend_if_signed(bcx, masked, field, types::I64);
                store_decoded_scalar(bcx, dst, field, val, types::I64)?;
            }
        }
        other => {
            // Only power-of-two machine word widths {1, 2, 4, 8} are valid fused windows.
            return Err(JitError::CompilationFailed(format!(
                "invalid fused bitfield word size {other}"
            )));
        }
    }
    Ok(())
}

/// Emits fused sub-byte bitfield insertion into a single register accumulator.
///
/// Loads the existing word (`1`, `2`, `4`, or `8` bytes at `start_byte`) from the wire
/// destination buffer `dst` into a register, byte-swaps if `byte_order` differs from host
/// endianness, clears and inserts each bitfield from `src` in registers, byte-swaps back,
/// and commits the final word to `dst` with a single store instruction.
///
/// Eliminates read-after-write hazards and redundant memory cycles during serialization.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`.
/// - `src`: Base pointer `Value` to the source host record buffer.
/// - `dst`: Base pointer `Value` to the destination wire buffer.
/// - `start_byte`: Zero-based wire byte offset where the fused word begins.
/// - `word_bytes`: Enclosing word width in bytes; must be `1`, `2`, `4`, or `8`.
/// - `byte_order`: Wire byte order governing multi-byte word serialization.
/// - `fields`: Slice of bitfield metadata entries packed inside `[start_byte .. start_byte + word_bytes)`.
///
/// # Returns
///
/// `Ok(())` after emitting the fused read-modify-write sequence.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if `start_byte` overflows `i32`, `word_bytes` is
/// not in `{1, 2, 4, 8}`, or any field fails `load_encoded_scalar` validation.
///
/// # Preconditions & Read-Modify-Write Semantics
///
/// The destination buffer must contain at least `start_byte + word_bytes` writable bytes.
/// Unowned bits within the enclosing word (such as DFDL alignment fill or sibling fields
/// outside this fused group) are preserved via the initial load and per-field `clear_mask`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit-level length and alignment)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bitfield packing and `byteOrder`)
pub(super) fn emit_encode_fused_bitfields(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    group: &FusedBitfieldGroup<'_>,
) -> JitResult<()> {
    validate_fused_bitfield_bounds(group)?;
    let FusedBitfieldGroup {
        start_byte,
        word_bytes,
        byte_order,
        fields,
        ..
    } = *group;
    // Byte-swap on load and again before store when wire endianness differs from host.
    let needs_bswap = (byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));
    let start_offset = offset_i32(start_byte, "fused wire")?;

    match word_bytes {
        1 => {
            // Load pre-existing wire byte to preserve any unowned/padding bits outside `fields`.
            let existing = bcx
                .ins()
                .load(types::I8, unaligned_mem_flags(), dst, start_offset);
            let mut acc = bcx.ins().uextend(types::I32, existing);

            for field in fields {
                // Compute 0-based MSB-first position inside the byte and clear its lane in `acc`.
                let bit_in_byte = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    8u32.saturating_sub(bit_in_byte.saturating_add(field.wire_bit_length as u32));
                let mask = (1u32 << field.wire_bit_length).saturating_sub(1);
                // Restrict inverted clear mask to low 8 bits so upper I32 lanes remain clear.
                let clear_mask = (!(mask << shift)) & 0xFF;
                let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                // Load host scalar, clamp to field bit width, position at `shift`, and merge.
                let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            // Commit the accumulated byte back to `dst` in one store.
            let final_b = bcx.ins().ireduce(types::I8, acc);
            bcx.ins()
                .store(unaligned_mem_flags(), final_b, dst, start_offset);
        }
        2 => {
            // Load existing 16-bit wire word and normalize to host bit-order before patching fields.
            let mut existing = bcx
                .ins()
                .load(types::I16, unaligned_mem_flags(), dst, start_offset);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let mut acc = bcx.ins().uextend(types::I32, existing);

            for field in fields {
                // Zero out the target bit-lane in `acc` before inserting the new field value.
                let bit_in_word = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    16u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                let mask = (1u32 << field.wire_bit_length).saturating_sub(1);
                // Restrict clear mask to the 16-bit window.
                let clear_mask = (!(mask << shift)) & 0xFFFF;
                let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                // Load host value, clamp to `wire_bit_length` bits, shift into lane, and OR into `acc`.
                let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            // Narrow back to I16, restore wire endianness if needed, and store once.
            let mut final_w = bcx.ins().ireduce(types::I16, acc);
            if needs_bswap {
                final_w = bcx.ins().bswap(final_w);
            }
            bcx.ins()
                .store(unaligned_mem_flags(), final_w, dst, start_offset);
        }
        4 => {
            // Load existing 32-bit wire word and normalize endianness prior to register accumulation.
            let mut existing = bcx
                .ins()
                .load(types::I32, unaligned_mem_flags(), dst, start_offset);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let mut acc = existing;

            for field in fields {
                // Compute lane shift within the 32-bit accumulator and clear previous bits in that lane.
                let bit_in_word = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    32u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                // Build mask in u64 so 32-bit fields do not overflow shift.
                let mask = (1u64 << field.wire_bit_length).saturating_sub(1) as u32;
                let clear_mask = !(mask << shift);
                let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                // Clamp host scalar to `mask`, align to `shift`, and splice into `acc`.
                let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            // Restore wire byte order and write the completed 32-bit word to `dst`.
            if needs_bswap {
                acc = bcx.ins().bswap(acc);
            }
            bcx.ins()
                .store(unaligned_mem_flags(), acc, dst, start_offset);
        }
        8 => {
            // Load existing 64-bit wire word and normalize endianness prior to register accumulation.
            let mut existing = bcx
                .ins()
                .load(types::I64, unaligned_mem_flags(), dst, start_offset);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            let mut acc = existing;

            for field in fields {
                // Compute lane shift within the 64-bit accumulator and clear target lane.
                let bit_in_word = (field
                    .wire_bit_offset
                    .saturating_sub(start_byte.saturating_mul(8)))
                    as u32;
                let shift =
                    64u32.saturating_sub(bit_in_word.saturating_add(field.wire_bit_length as u32));
                // Guard against shift overflow for full 64-bit fields.
                let mask = if field.wire_bit_length == 64 {
                    u64::MAX
                } else {
                    (1u64 << field.wire_bit_length).saturating_sub(1)
                };
                let clear_mask = !(mask << shift);
                let clear_val = bcx.ins().iconst(types::I64, clear_mask as i64);
                acc = bcx.ins().band(acc, clear_val);

                // Clamp host scalar to `mask`, shift left to `shift`, and OR into `acc`.
                let raw_val = load_encoded_scalar(bcx, src, field, types::I64)?;
                let mask_val = bcx.ins().iconst(types::I64, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I64, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            // Restore wire byte order and write the completed 64-bit word to `dst`.
            if needs_bswap {
                acc = bcx.ins().bswap(acc);
            }
            bcx.ins()
                .store(unaligned_mem_flags(), acc, dst, start_offset);
        }
        other => {
            // Reject unsupported fused window widths; optimizer only emits 1/2/4/8-byte windows.
            return Err(JitError::CompilationFailed(format!(
                "invalid fused bitfield word size {other}"
            )));
        }
    }
    Ok(())
}

/// Emits Cranelift IR to decode a single binary scalar or opaque field from wire `src` to host `dst`.
///
/// Dispatches between two paths based on bit alignment and bit width:
/// - **Byte-aligned path** (`wire_bit_offset % 8 == 0 && wire_bit_length % 8 == 0`):
///   Emits direct `I8`/`I16`/`I32`/`I64` unaligned loads with endianness correction (`bswap`)
///   for standard scalar widths (`1`, `2`, `4`, `8` bytes), or delegates arbitrary multi-byte
///   opaque/hexBinary lengths to [`emit_chunked_copy`].
/// - **Sub-byte / unaligned bitfield path**:
///   Selects the narrowest enclosing word (`1`, `2`, `4`, or `8` bytes) that covers `span_bits`
///   and fits within `min_wire_bytes - start_byte_usize`, avoiding out-of-bounds over-reads on
///   exact-length buffers. When no wide word fits safely inside `min_wire_bytes`, falls back
///   to a byte-by-byte big-endian shift-and-OR loop over `span_bytes`.
///
/// # Bitfield Windowing Safety
///
/// Even when a bitfield fits in 16 or 32 bits (`span_bits <= 32`), loading a 4-byte machine
/// word from `start_byte` is illegal if `start_byte + 4 > min_wire_bytes` (for example, a
/// 24-bit unaligned field at the end of a 3-byte record). Guarding each tier with `avail_bytes`
/// ensures the JIT never issues a memory read past the caller-validated slice length.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`.
/// - `ptr_type`: Target pointer-sized Cranelift integer type (`I32` or `I64`) forwarded to [`emit_chunked_copy`].
/// - `src`: Base pointer `Value` to the incoming wire buffer.
/// - `dst`: Base pointer `Value` to the destination host record buffer.
/// - `field`: Metadata describing wire bit offset/length, byte order, signedness, and host layout.
/// - `min_wire_bytes`: Verified minimum readable length of `src` in bytes.
///
/// # Returns
///
/// `Ok(())` after emitting the decode IR for `field`.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if any wire/destination offset overflows `i32`,
/// bitfield span addition overflows `i32`, or `store_decoded_scalar` / `emit_chunked_copy` fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and bit-level positioning)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integers and `byteOrder`)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary IEEE-754 floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Opaque binary / `xs:hexBinary`)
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
    // Fast-path byte-aligned scalars and multi-byte blobs when both offset and length are whole bytes.
    let is_byte_aligned = wire_bit_offset.is_multiple_of(8) && wire_bit_length.is_multiple_of(8);
    // Byte-swap multi-byte integers/floats whenever schema byteOrder differs from host endianness.
    let needs_bswap = (field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (field.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    if is_byte_aligned {
        // Convert bit-granular metadata into verified byte displacements.
        let byte_offset = offset_i32(wire_bit_offset / 8, "wire")?;
        let byte_len = wire_bit_length / 8;
        let dst_offset = offset_i32(field.dst_offset, "dst")?;

        match byte_len {
            1 => {
                // 1-byte scalar: endianness-invariant load directly into `store_decoded_scalar`.
                let val = bcx
                    .ins()
                    .load(types::I8, unaligned_mem_flags(), src, byte_offset);
                store_decoded_scalar(bcx, dst, field, val, types::I8)?;
            }
            2 => {
                // 2-byte scalar: load I16, byte-swap when wire order differs from host, then store.
                let mut val = bcx
                    .ins()
                    .load(types::I16, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                store_decoded_scalar(bcx, dst, field, val, types::I16)?;
            }
            4 => {
                // 4-byte scalar (int32 / uint32 / float32): load I32, normalize byte order, store.
                let mut val = bcx
                    .ins()
                    .load(types::I32, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                store_decoded_scalar(bcx, dst, field, val, types::I32)?;
            }
            8 => {
                // 8-byte scalar (int64 / uint64 / float64): load I64, normalize byte order, store.
                let mut val = bcx
                    .ins()
                    .load(types::I64, unaligned_mem_flags(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                store_decoded_scalar(bcx, dst, field, val, types::I64)?;
            }
            other => {
                // Arbitrary-length byte-aligned blobs (e.g. `xs:hexBinary` or fixed opaque bytes):
                // Chunked multi-byte transfer (64-bit, 32-bit, 16-bit, 8-bit unaligned words)
                emit_chunked_copy(bcx, ptr_type, src, byte_offset, dst, dst_offset, other)?;
            }
        }
    } else {
        // Sub-byte bitfield extraction bounded by `min_wire_bytes`.
        let start_byte_usize = wire_bit_offset / 8;
        let start_byte = offset_i32(start_byte_usize, "wire")?;
        // Bit index `[0..7]` from the MSB of `start_byte`, and total bits spanned from `start_byte`.
        let bit_in_byte = (wire_bit_offset % 8) as u32;
        let span_bits = bit_in_byte.saturating_add(wire_bit_length as u32);
        let span_bytes = span_bits.div_ceil(8) as usize;
        // Remaining bytes guaranteed readable in `src` starting at `start_byte_usize`.
        let avail_bytes = min_wire_bytes.saturating_sub(start_byte_usize);

        if span_bits <= 8 && avail_bytes >= 1 {
            // Bitfield resides completely within a single wire byte.
            let byte = bcx
                .ins()
                .load(types::I8, unaligned_mem_flags(), src, start_byte);
            let ext = bcx.ins().uextend(types::I32, byte);
            // Right-shift away trailing bits, mask to `wire_bit_length`, and sign-extend if signed.
            let shift = 8u32.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(ext, shift_val);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I32);
            store_decoded_scalar(bcx, dst, field, val, types::I32)?;
        } else if span_bits <= 16 && avail_bytes >= 2 {
            // Bitfield spans at most 2 bytes and `src` has >= 2 bytes available from `start_byte`.
            let mut word = bcx
                .ins()
                .load(types::I16, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            // Widen to I32 for shift/mask, then right-align and sign-extend to `field.dst_size`.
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
            let mut word = bcx
                .ins()
                .load(types::I32, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            // Right-shift away trailing bits inside the 32-bit window.
            let shift = 32u32.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ushr(word, shift_val);
            // Compute mask in u64 so 32-bit fields avoid u32 shift overflow.
            let mask = (1u64 << wire_bit_length).saturating_sub(1);
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            // Sign-extend if signed before writing to `dst + field.dst_offset`.
            let val = sign_extend_if_signed(bcx, masked, field, types::I32);
            store_decoded_scalar(bcx, dst, field, val, types::I32)?;
        } else if avail_bytes >= 8 {
            // 64-bit enclosing word
            let mut word = bcx
                .ins()
                .load(types::I64, unaligned_mem_flags(), src, start_byte);
            if needs_bswap {
                word = bcx.ins().bswap(word);
            }
            // Right-shift away trailing bits inside the 64-bit window.
            let shift = 64u32.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ushr(word, shift_val);
            // Guard against `1u64 << 64` when extracting a full 64-bit unaligned scalar.
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            // Mask upper bits, sign-extend in I64 when signed, and store into host record.
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I64);
            store_decoded_scalar(bcx, dst, field, val, types::I64)?;
        } else {
            // Byte-by-byte fallback for exact-length buffers where loading a full word would read past `min_wire_bytes`.
            let eight = bcx.ins().iconst(types::I64, 8);
            let mut acc = bcx.ins().iconst(types::I64, 0);
            // Assemble `span_bytes` in big-endian order by shifting `acc` left 8 bits per byte.
            for i in 0..span_bytes {
                // Guard against signed `i32` displacement overflow when stepping across `span_bytes`.
                let byte_off = start_byte
                    .checked_add(offset_i32(i, "bitfield span")?)
                    .ok_or_else(|| {
                        JitError::CompilationFailed("bitfield offset overflow".into())
                    })?;
                let b = bcx
                    .ins()
                    .load(types::I8, unaligned_mem_flags(), src, byte_off);
                let b64 = bcx.ins().uextend(types::I64, b);
                let shl = bcx.ins().ishl(acc, eight);
                acc = bcx.ins().bor(shl, b64);
            }
            // Shift down by unused trailing bits in the last loaded byte, then mask and sign-extend.
            let total_bits = (span_bytes as u32).saturating_mul(8);
            let shift = total_bits.saturating_sub(span_bits);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ushr(acc, shift_val);
            // Guard `1u64 << 64` for 64-bit unaligned fields near buffer end.
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            // Mask, sign-extend in I64, and commit to host destination slot.
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(shifted, mask_val);
            let val = sign_extend_if_signed(bcx, masked, field, types::I64);
            store_decoded_scalar(bcx, dst, field, val, types::I64)?;
        }
    }
    Ok(())
}

/// Emits Cranelift IR to encode a single binary scalar or opaque field from host `src` to wire `dst`.
///
/// Mirrors [`emit_decode_field`] in reverse:
/// - **Byte-aligned path** (`wire_bit_offset % 8 == 0 && wire_bit_length % 8 == 0`):
///   Loads `1`, `2`, `4`, or `8` bytes via `load_encoded_scalar`, applies `bswap` if wire
///   `byte_order` differs from host endianness, and stores to `dst + byte_offset`; arbitrary
///   multi-byte blobs use [`emit_chunked_copy`].
/// - **Sub-byte / unaligned bitfield path**:
///   Performs a bounded read-modify-write on the smallest safe enclosing word (`1`, `2`, `4`,
///   or `8` bytes) within `min_wire_bytes`, or falls back to byte-by-byte big-endian
///   read-modify-write over `span_bytes` when near the end of an exact-sized wire buffer.
///
/// # Bitfield Windowing Safety
///
/// Just like [`emit_decode_field`], sub-byte read-modify-write tiers verify `avail_bytes`
/// before issuing a 2-, 4-, or 8-byte load/store so trailing bitfields in exact-sized output
/// buffers fall back to byte-exact big-endian patching instead of touching out-of-bounds bytes.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`.
/// - `ptr_type`: Target pointer-sized Cranelift integer type (`I32` or `I64`).
/// - `src`: Base pointer `Value` to the source host record buffer.
/// - `dst`: Base pointer `Value` to the destination wire buffer.
/// - `field`: Metadata describing host slot offset/size and wire bit offset/length/endianness.
/// - `min_wire_bytes`: Verified minimum writable length of `dst` in bytes.
///
/// # Returns
///
/// `Ok(())` after emitting the encode IR for `field`.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if any offset overflows `i32`, `load_encoded_scalar`
/// rejects `field.dst_size`, or `emit_chunked_copy` fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and bit-level positioning)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integers and `byteOrder`)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary IEEE-754 floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Opaque binary / `xs:hexBinary`)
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
    // Byte-aligned fields bypass read-modify-write bit patching.
    let is_byte_aligned = wire_bit_offset.is_multiple_of(8) && wire_bit_length.is_multiple_of(8);
    // Byte-swap multi-byte scalars whenever schema byteOrder opposes host CPU endianness.
    let needs_bswap = (field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (field.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    if is_byte_aligned {
        // Compute validated byte offsets for host source and wire destination.
        let byte_offset = offset_i32(wire_bit_offset / 8, "wire")?;
        let byte_len = wire_bit_length / 8;
        let src_offset = offset_i32(field.dst_offset, "src")?;

        match byte_len {
            1 => {
                // 1-byte scalar: load/normalize from host slot and write straight to wire.
                let val = load_encoded_scalar(bcx, src, field, types::I8)?;
                bcx.ins()
                    .store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            2 => {
                // 2-byte scalar: load I16, byte-swap to target wire endianness if required, store.
                let mut val = load_encoded_scalar(bcx, src, field, types::I16)?;
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins()
                    .store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            4 => {
                // 4-byte scalar: load I32, byte-swap to target wire endianness if required, store.
                let mut val = load_encoded_scalar(bcx, src, field, types::I32)?;
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins()
                    .store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            8 => {
                // 8-byte scalar: load I64, byte-swap to target wire endianness if required, store.
                let mut val = load_encoded_scalar(bcx, src, field, types::I64)?;
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins()
                    .store(unaligned_mem_flags(), val, dst, byte_offset);
            }
            other => {
                // Arbitrary-length byte-aligned blobs copy straight from `src + src_offset` to `dst + byte_offset`:
                // Chunked multi-byte transfer (64-bit, 32-bit, 16-bit, 8-bit unaligned words)
                emit_chunked_copy(bcx, ptr_type, src, src_offset, dst, byte_offset, other)?;
            }
        }
    } else {
        // Sub-byte bitfield insertion bounded by `min_wire_bytes`.
        let start_byte_usize = wire_bit_offset / 8;
        let start_byte = offset_i32(start_byte_usize, "wire")?;
        // Bit index `[0..7]` from the MSB of `start_byte`, and total bit span from `start_byte`.
        let bit_in_byte = (wire_bit_offset % 8) as u32;
        let span_bits = bit_in_byte.saturating_add(wire_bit_length as u32);
        let span_bytes = span_bits.div_ceil(8) as usize;
        // Remaining writable bytes in `dst` from `start_byte_usize`.
        let avail_bytes = min_wire_bytes.saturating_sub(start_byte_usize);

        if span_bits <= 8 && avail_bytes >= 1 {
            // Single-byte read-modify-write: preserve sibling bits in the same byte.
            let existing = bcx
                .ins()
                .load(types::I8, unaligned_mem_flags(), dst, start_byte);
            let ext_existing = bcx.ins().uextend(types::I32, existing);
            // Clear only `[shift .. shift + wire_bit_length)` inside the low byte.
            let shift = 8u32.saturating_sub(span_bits);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let clear_mask = (!(mask << shift)) & 0xFF;
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(ext_existing, clear_val);

            // Mask and shift the host value into `[shift .. shift + wire_bit_length)` and store.
            let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let combined = bcx.ins().bor(cleared, shifted);
            let final_b = bcx.ins().ireduce(types::I8, combined);
            bcx.ins()
                .store(unaligned_mem_flags(), final_b, dst, start_byte);
        } else if span_bits <= 16 && avail_bytes >= 2 {
            // 16-bit enclosing read-modify-write with endianness normalization around patching.
            let mut existing = bcx
                .ins()
                .load(types::I16, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            // Clear the field's bit-lane within the 16-bit window.
            let ext_existing = bcx.ins().uextend(types::I32, existing);
            let shift = 16u32.saturating_sub(span_bits);
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let clear_mask = (!(mask << shift)) & 0xFFFF;
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(ext_existing, clear_val);

            // Splice host value into the cleared lane, restore wire endianness, and store.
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
            bcx.ins()
                .store(unaligned_mem_flags(), final_w, dst, start_byte);
        } else if span_bits <= 32 && avail_bytes >= 4 {
            // 32-bit enclosing read-modify-write.
            let mut existing = bcx
                .ins()
                .load(types::I32, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            // Compute 32-bit lane clear mask using u64 intermediate to prevent shift overflow.
            let shift = 32u32.saturating_sub(span_bits);
            let mask = (1u64 << wire_bit_length).saturating_sub(1) as u32;
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            // Splice masked/shifted host scalar into 32-bit word and re-apply `bswap` if needed.
            let raw_val = load_encoded_scalar(bcx, src, field, types::I32)?;
            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins()
                .store(unaligned_mem_flags(), combined, dst, start_byte);
        } else if avail_bytes >= 8 {
            // 64-bit enclosing read-modify-write when at least 8 bytes remain in `dst`.
            let mut existing = bcx
                .ins()
                .load(types::I64, unaligned_mem_flags(), dst, start_byte);
            if needs_bswap {
                existing = bcx.ins().bswap(existing);
            }
            // Compute lane shift and mask (special-casing 64-bit width to avoid shift overflow).
            let shift = 64u32.saturating_sub(span_bits);
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I64, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            // Splice host value into 64-bit word, restore wire byte order, and commit store.
            let raw_val = load_encoded_scalar(bcx, src, field, types::I64)?;
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins()
                .store(unaligned_mem_flags(), combined, dst, start_byte);
        } else {
            // Byte-by-byte fallback near the end of an exact-sized wire buffer: read `span_bytes`
            // big-endian into `I64`, patch the target bits, then store each byte MSB-first.
            let eight = bcx.ins().iconst(types::I64, 8);
            let mut existing = bcx.ins().iconst(types::I64, 0);
            for i in 0..span_bytes {
                // Step byte-by-byte within `[start_byte .. start_byte + span_bytes)` without overrunning `dst`.
                let byte_off = start_byte
                    .checked_add(offset_i32(i, "bitfield span")?)
                    .ok_or_else(|| {
                        JitError::CompilationFailed("bitfield offset overflow".into())
                    })?;
                let b = bcx
                    .ins()
                    .load(types::I8, unaligned_mem_flags(), dst, byte_off);
                let b64 = bcx.ins().uextend(types::I64, b);
                let shl = bcx.ins().ishl(existing, eight);
                existing = bcx.ins().bor(shl, b64);
            }
            // Clear target bit slice while preserving leading bits in byte 0 and trailing bits in last byte.
            let total_bits = (span_bytes as u32).saturating_mul(8);
            let shift = total_bits.saturating_sub(span_bits);
            // Guard `1u64 << 64` for 64-bit unaligned fields near the end of `dst`.
            let mask = if wire_bit_length == 64 {
                u64::MAX
            } else {
                (1u64 << wire_bit_length).saturating_sub(1)
            };
            let clear_mask = !(mask << shift);
            let clear_val = bcx.ins().iconst(types::I64, clear_mask as i64);
            let cleared = bcx.ins().band(existing, clear_val);

            // Splice host field bits into the accumulator.
            let raw_val = load_encoded_scalar(bcx, src, field, types::I64)?;
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let combined = bcx.ins().bor(cleared, shifted);
            // Write back bytes from most-significant (`i = 0`) to least-significant (`span_bytes - 1`).
            for i in 0..span_bytes {
                // Byte `i` sits at bit shift `(span_bytes - 1 - i) * 8` in `combined`.
                let byte_shift = span_bytes
                    .saturating_sub(1)
                    .saturating_sub(i)
                    .saturating_mul(8) as i64;
                let bs_val = bcx.ins().iconst(types::I64, byte_shift);
                let byte_u64 = bcx.ins().ushr(combined, bs_val);
                let byte_u8 = bcx.ins().ireduce(types::I8, byte_u64);
                let byte_off = start_byte
                    .checked_add(offset_i32(i, "bitfield span")?)
                    .ok_or_else(|| {
                        JitError::CompilationFailed("bitfield offset overflow".into())
                    })?;
                bcx.ins()
                    .store(unaligned_mem_flags(), byte_u8, dst, byte_off);
            }
        }
    }
    Ok(())
}

/// Emits a counted Cranelift loop decoding `arr.count` uniform byte-aligned scalars from `src` to `dst`.
///
/// Builds a three-block CFG loop (`loop_hdr` -> `loop_body` -> `loop_hdr`, exiting to `loop_exit`)
/// parameterized by a byte offset induction variable `byte_off` in `[0, arr.count * stride)`.
/// Using a compact loop instead of unrolling avoids IR/machine-code bloat for large fixed arrays.
///
/// # Control-Flow Graph
///
/// ```text
/// [entry] --(byte_off = 0)--> [loop_hdr(byte_off)]
///                                |            |
///         byte_off < total_bytes |            | else
///                                v            v
///                           [loop_body]   [loop_exit]
///                                |
///         --(byte_off + stride)--+
/// ```
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`; upon return, `bcx` is positioned at `loop_exit`.
/// - `ptr_type`: Target pointer-sized integer type (`I32` or `I64`) used for the induction offset.
/// - `src`: Base pointer `Value` to the wire input buffer.
/// - `dst`: Base pointer `Value` to the destination host record buffer.
/// - `arr`: Array metadata; must satisfy `arr.is_loop_eligible()` (`count >= 4`, byte-aligned base,
///   contiguous `wire_bit_stride == dst_elem_stride * 8`, stride in `{1, 2, 4, 8}`, scalar type).
///
/// # Returns
///
/// `Ok(())` with `bcx` switched to `loop_exit`.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if `arr` fails `is_loop_eligible()`, total byte size or
/// base offsets overflow `i64`, block parameter creation fails, or `dst_elem_stride` is unsupported.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integer element encoding and `byteOrder`)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean element normalization)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Fixed-occurrence arrays)
pub(super) fn emit_decode_array_loop(
    bcx: &mut FunctionBuilder,
    ptr_type: types::Type,
    src: Value,
    dst: Value,
    arr: &JitArrayMeta,
) -> JitResult<()> {
    let stride = arr.dst_elem_stride;
    // Enforce contiguous byte-aligned layout invariants before emitting pointer arithmetic.
    if !arr.is_loop_eligible() {
        return Err(JitError::CompilationFailed(format!(
            "array '{}' does not meet loop invariants",
            arr.name
        )));
    }
    // `is_loop_eligible()` guarantees `wire_bit_offset % 8 == 0` and `wire_bit_stride == stride * 8`.
    // Precompute checked byte base displacements and total loop byte span.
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

    // Compute element-0 base pointers and loop trip limit in bytes.
    let wire_ptr = bcx.ins().iadd_imm_s(src, wire_base_i64);
    let dst_ptr = bcx.ins().iadd_imm_s(dst, dst_base_i64);
    let zero = bcx.ins().iconst(ptr_type, 0);
    let limit = bcx.ins().iconst(ptr_type, total_i64);
    // Determine once at compile time whether every multi-byte element needs endianness reversal.
    let needs_bswap = (arr.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (arr.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    // Create CFG loop blocks and seed the header with initial byte offset 0.
    let loop_hdr = bcx.create_block();
    let loop_body = bcx.create_block();
    let loop_exit = bcx.create_block();
    bcx.append_block_param(loop_hdr, ptr_type);
    bcx.ins().jump(loop_hdr, &[zero.into()]);

    // Header: check `byte_off < total_bytes` (unsigned) and branch to body or exit.
    bcx.switch_to_block(loop_hdr);
    let byte_off = bcx
        .block_params(loop_hdr)
        .first()
        .copied()
        .ok_or_else(|| JitError::CompilationFailed("missing loop induction param".into()))?;
    // Unsigned comparison safely handles any pointer-width positive offset up to `total_bytes`.
    let has_more = bcx.ins().icmp(IntCC::UnsignedLessThan, byte_off, limit);
    bcx.ins().brif(has_more, loop_body, &[], loop_exit, &[]);

    // Body: decode one element at `(wire_ptr + byte_off) -> (dst_ptr + byte_off)`.
    bcx.switch_to_block(loop_body);
    let w_elem = bcx.ins().iadd(wire_ptr, byte_off);
    let d_elem = bcx.ins().iadd(dst_ptr, byte_off);
    match stride {
        1 => {
            // 1-byte elements: normalize booleans to 0/1; copy byte integers directly.
            // (Host booleans always have `dst_elem_stride == 1`, so wider strides skip this check.)
            let mut val = bcx.ins().load(types::I8, unaligned_mem_flags(), w_elem, 0);
            if arr.simple_type == DfdlSimpleType::Boolean {
                val = nonzero_to_bool_i8(bcx, val, types::I8);
            }
            bcx.ins().store(unaligned_mem_flags(), val, d_elem, 0);
        }
        2 => {
            // 2-byte elements: load I16 and byte-swap if wire endianness differs from host.
            let mut val = bcx.ins().load(types::I16, unaligned_mem_flags(), w_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, d_elem, 0);
        }
        4 => {
            // 4-byte elements: load I32 and byte-swap if wire endianness differs from host.
            let mut val = bcx.ins().load(types::I32, unaligned_mem_flags(), w_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, d_elem, 0);
        }
        8 => {
            // 8-byte elements: load I64 and byte-swap if wire endianness differs from host.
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
    // Advance byte induction offset by `stride` and loop back to header.
    let next_off = bcx.ins().iadd_imm_s(byte_off, stride as i64);
    bcx.ins().jump(loop_hdr, &[next_off.into()]);

    // Leave builder positioned at `loop_exit` for subsequent record fields.
    bcx.switch_to_block(loop_exit);
    Ok(())
}

/// Emits a counted Cranelift loop encoding `arr.count` uniform byte-aligned scalars from `src` to `dst`.
///
/// Symmetric counterpart to [`emit_decode_array_loop`]: iterates `byte_off` across
/// `[0, arr.count * stride)`, loads each host scalar from `src + arr.dst_base_offset + byte_off`,
/// applies boolean normalization (for `stride == 1` booleans) or `bswap` (for multi-byte
/// elements whose wire `byte_order` opposes host endianness), and writes to `dst + wire_base + byte_off`.
///
/// # Control-Flow Graph
///
/// Uses the same three-block SSA loop (`loop_hdr` -> `loop_body` -> `loop_hdr`, exiting to
/// `loop_exit`) with `byte_off` incrementing by `arr.dst_elem_stride` per iteration.
///
/// # Arguments
///
/// - `bcx`: Active Cranelift `FunctionBuilder`; positioned at `loop_exit` on success.
/// - `ptr_type`: Target pointer-sized integer type (`I32` or `I64`) for loop induction.
/// - `src`: Base pointer `Value` to the source host record buffer.
/// - `dst`: Base pointer `Value` to the destination wire buffer.
/// - `arr`: Array metadata satisfying `arr.is_loop_eligible()`.
///
/// # Returns
///
/// `Ok(())` with `bcx` switched to `loop_exit`.
///
/// # Errors
///
/// Returns `JitError::CompilationFailed` if `arr` fails `is_loop_eligible()`, byte size or base
/// offset conversions overflow `i64`, block parameter lookup fails, or `stride` is not in `{1, 2, 4, 8}`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integer element serialization and `byteOrder`)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean element normalization)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Fixed-occurrence arrays)
pub(super) fn emit_encode_array_loop(
    bcx: &mut FunctionBuilder,
    ptr_type: types::Type,
    src: Value,
    dst: Value,
    arr: &JitArrayMeta,
) -> JitResult<()> {
    let stride = arr.dst_elem_stride;
    // Enforce contiguous byte-aligned layout invariants before emitting loop arithmetic.
    if !arr.is_loop_eligible() {
        return Err(JitError::CompilationFailed(format!(
            "array '{}' does not meet loop invariants",
            arr.name
        )));
    }
    // `is_loop_eligible()` guarantees `wire_bit_offset % 8 == 0` and `wire_bit_stride == stride * 8`.
    // Precompute checked byte base displacements and total loop byte span.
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

    // Compute element-0 base pointers for host source and wire destination, plus loop bound.
    let src_ptr = bcx.ins().iadd_imm_s(src, src_base_i64);
    let wire_ptr = bcx.ins().iadd_imm_s(dst, wire_base_i64);
    let zero = bcx.ins().iconst(ptr_type, 0);
    let limit = bcx.ins().iconst(ptr_type, total_i64);
    // Determine once at compile time whether multi-byte elements require byte-order swap.
    let needs_bswap = (arr.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little"))
        || (arr.byte_order == ByteOrder::LittleEndian && cfg!(target_endian = "big"));

    // Create CFG loop blocks and jump into the header with byte offset 0.
    let loop_hdr = bcx.create_block();
    let loop_body = bcx.create_block();
    let loop_exit = bcx.create_block();
    bcx.append_block_param(loop_hdr, ptr_type);
    bcx.ins().jump(loop_hdr, &[zero.into()]);

    // Header: continue while `byte_off < total_bytes` (unsigned).
    bcx.switch_to_block(loop_hdr);
    let byte_off = bcx
        .block_params(loop_hdr)
        .first()
        .copied()
        .ok_or_else(|| JitError::CompilationFailed("missing loop induction param".into()))?;
    // Unsigned comparison safely handles any pointer-width positive offset up to `total_bytes`.
    let has_more = bcx.ins().icmp(IntCC::UnsignedLessThan, byte_off, limit);
    bcx.ins().brif(has_more, loop_body, &[], loop_exit, &[]);

    // Body: encode one element at `(src_ptr + byte_off) -> (wire_ptr + byte_off)`.
    bcx.switch_to_block(loop_body);
    let s_elem = bcx.ins().iadd(src_ptr, byte_off);
    let w_elem = bcx.ins().iadd(wire_ptr, byte_off);
    match stride {
        1 => {
            // 1-byte elements: encode non-zero host booleans as `0xFF` (`!0`) per §13.10 (`JIT-3`).
            let mut val = bcx.ins().load(types::I8, unaligned_mem_flags(), s_elem, 0);
            if arr.simple_type == DfdlSimpleType::Boolean {
                val = nonzero_to_all_ones(bcx, val, types::I8, types::I8);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        2 => {
            // 2-byte elements: load I16 and byte-swap to target wire endianness if needed.
            let mut val = bcx.ins().load(types::I16, unaligned_mem_flags(), s_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        4 => {
            // 4-byte elements: load I32 and byte-swap to target wire endianness if needed.
            let mut val = bcx.ins().load(types::I32, unaligned_mem_flags(), s_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        8 => {
            // 8-byte elements: load I64 and byte-swap to target wire endianness if needed.
            let mut val = bcx.ins().load(types::I64, unaligned_mem_flags(), s_elem, 0);
            if needs_bswap {
                val = bcx.ins().bswap(val);
            }
            bcx.ins().store(unaligned_mem_flags(), val, w_elem, 0);
        }
        other => {
            // `is_loop_eligible()` permits only machine scalar strides `{1, 2, 4, 8}`.
            return Err(JitError::CompilationFailed(format!(
                "unsupported array element stride {other}"
            )));
        }
    }
    // Advance byte induction offset by `stride` and repeat.
    let next_off = bcx.ins().iadd_imm_s(byte_off, stride as i64);
    bcx.ins().jump(loop_hdr, &[next_off.into()]);

    // Position builder at `loop_exit` for subsequent code emission.
    bcx.switch_to_block(loop_exit);
    Ok(())
}
