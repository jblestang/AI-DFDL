//! Chunked byte/text copy Cranelift IR emitter for unaligned byte arrays and strings.
//!
//! # Architecture Role
//! Invoked by the structural compiler (`super::structure`) whenever an
//! `OptimizedOp::ChunkedBytes` operation copies fixed-length UTF-8/ASCII text
//! fields, opaque byte sequences, or `xs:hexBinary` payloads between the wire
//! buffer and the flat host record buffer during both decoding and encoding.
//!
//! # Key Invariants
//! - **Unaligned safety**: All loads and stores use [`unaligned_mem_flags`]
//!   because host byte slices (`&[u8]` / `&mut [u8]`) only guarantee 1-byte
//!   alignment and DFDL fields may start at arbitrary byte offsets.
//! - **Byte-order preservation**: Each load and matching store operates on raw
//!   register bits of identical integer width (`I64`, `I32`, `I16`, `I8`) with
//!   no byte swapping, preserving exact byte sequence order on any endianness.
//! - **Disjoint buffers**: Callers (`JitDecoder::decode` and
//!   `JitEncoder::encode`) guarantee `src` and `dst` are non-overlapping slices
//!   whose lengths were already validated by the function prologue.
//! - **Overflow safety**: All `i32` load/store immediate offsets and `i64` loop
//!   bounds are checked at compile time and fail cleanly with
//!   [`JitError::CompilationFailed`].
//!
//! # Normative References
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Content and Framing)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types and Textual Representation)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Properties for Strings)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties for Opaque / HexBinary Data)

use cranelift::codegen::ir::BlockArg;
use cranelift::prelude::*;

use crate::error::{JitError, JitResult};

use super::unaligned_mem_flags;

/// Byte-length threshold above which [`emit_chunked_copy`] emits a compact SSA
/// loop instead of unrolling 8-byte word transfers inline.
///
/// At 256 bytes (32 unrolled `I64` load/store pairs), inline unrolling avoids
/// loop-control overhead for typical fixed strings and binary headers while
/// capping emitted machine-code growth for large fixed-length buffers.
const UNROLL_COPY_LIMIT_BYTES: usize = 256;

/// Emits chunked unaligned word transfers between `src` and `dst` buffers.
///
/// Copies `total_bytes` contiguous bytes starting at `(src + src_base)` into
/// `(dst + dst_base)` using decreasing power-of-two integer widths:
/// - For `total_bytes > 256`, a Cranelift SSA loop copies `total_bytes & !7`
///   bytes in 64-bit (`I64`) words, leaving a tail of `0..=7` bytes.
/// - For `total_bytes <= 256` (or the `< 8`-byte loop remainder), unrolled
///   64-bit (`I64`) transfers handle multiples of 8 bytes.
/// - A single 32-bit (`I32`) transfer handles any remaining 4-byte chunk.
/// - A single 16-bit (`I16`) transfer handles any remaining 2-byte chunk.
/// - A single 8-bit (`I8`) transfer handles any final 1-byte tail.
///
/// When `total_bytes == 0`, no Cranelift IR instructions are emitted.
///
/// # Arguments
/// - `bcx`: Active Cranelift [`FunctionBuilder`] positioned at the current block.
/// - `ptr_type`: Target pointer integer type (`I32` or `I64`) matching the ISA.
/// - `src`: Base pointer `Value` of the source byte buffer.
/// - `src_base`: Non-negative static byte displacement within `src`.
/// - `dst`: Base pointer `Value` of the destination byte buffer.
/// - `dst_base`: Non-negative static byte displacement within `dst`.
/// - `total_bytes`: Exact number of bytes to copy (in bytes, not bits).
///
/// # Returns
/// `Ok(())` after appending the copy IR (leaving `bcx` positioned in the
/// continuation/exit block when a loop is emitted).
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if the 8-byte-aligned loop length
/// overflows `i64`, or if any running offset or base-plus-offset displacement
/// overflows Cranelift's signed `i32` memory-instruction immediate range.
///
/// # Normative References
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
pub(super) fn emit_chunked_copy(
    bcx: &mut FunctionBuilder,
    ptr_type: Type,
    src: Value,
    src_base: i32,
    dst: Value,
    dst_base: i32,
    total_bytes: usize,
) -> JitResult<()> {
    // Running byte offset from `src_base` / `dst_base`, and bytes left to emit.
    let mut offset = 0i32;
    let mut rem = total_bytes;

    // Large payloads switch to an 8-byte-strided loop to avoid code bloat.
    if total_bytes > UNROLL_COPY_LIMIT_BYTES {
        // Round down to the largest multiple of 8 bytes handled by the loop.
        let loop_bytes = total_bytes & !7usize;
        // Guard the upper bound before materializing an `iconst` immediate.
        let loop_bytes_i64 = i64::try_from(loop_bytes)
            .map_err(|_| JitError::CompilationFailed("chunked copy length overflows i64".into()))?;
        // Compute effective source start pointer, eliding `iadd(src, 0)` when `src_base == 0`.
        let src_start = if src_base == 0 {
            src
        } else {
            let off = bcx.ins().iconst(ptr_type, i64::from(src_base));
            bcx.ins().iadd(src, off)
        };
        // Compute effective destination start pointer, eliding `iadd(dst, 0)` when `dst_base == 0`.
        let dst_start = if dst_base == 0 {
            dst
        } else {
            let off = bcx.ins().iconst(ptr_type, i64::from(dst_base));
            bcx.ins().iadd(dst, off)
        };

        // Construct SSA loop CFG: `loop_header(idx)` -> `loop_body` -> `loop_header` | `loop_exit`.
        let loop_header = bcx.create_block();
        let loop_body = bcx.create_block();
        let loop_exit = bcx.create_block();
        let idx_param = bcx.append_block_param(loop_header, ptr_type);

        // Initialize the loop byte cursor to 0 and enter `loop_header`.
        let zero = bcx.ins().iconst(ptr_type, 0);
        bcx.ins().jump(loop_header, &[BlockArg::Value(zero)]);

        // Loop condition: continue while `idx_param < loop_bytes` (unsigned).
        bcx.switch_to_block(loop_header);
        let limit_val = bcx.ins().iconst(ptr_type, loop_bytes_i64);
        let cont = bcx
            .ins()
            .icmp(IntCC::UnsignedLessThan, idx_param, limit_val);
        bcx.ins().brif(cont, loop_body, &[], loop_exit, &[]);

        // Loop body: copy one unaligned 64-bit word at `idx_param` and step by 8.
        bcx.switch_to_block(loop_body);
        let cur_src = bcx.ins().iadd(src_start, idx_param);
        let cur_dst = bcx.ins().iadd(dst_start, idx_param);
        let val = bcx
            .ins()
            .load(types::I64, unaligned_mem_flags(), cur_src, 0);
        bcx.ins().store(unaligned_mem_flags(), val, cur_dst, 0);
        let eight = bcx.ins().iconst(ptr_type, 8);
        let next_idx = bcx.ins().iadd(idx_param, eight);
        bcx.ins().jump(loop_header, &[BlockArg::Value(next_idx)]);

        // Resume emission in `loop_exit` with `offset` set to `loop_bytes` and `rem < 8`.
        bcx.switch_to_block(loop_exit);
        offset = i32::try_from(loop_bytes)
            .map_err(|_| JitError::CompilationFailed("chunked copy offset overflows i32".into()))?;
        rem = total_bytes.saturating_sub(loop_bytes);
    }

    // 1. Copy 8-byte (64-bit) chunks for small payloads (skipped when loop ran).
    while rem >= 8 {
        // Guard against signed `i32` displacement overflow on load and store immediates.
        let src_off = src_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy src offset overflow".into())
        })?;
        let dst_off = dst_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy dst offset overflow".into())
        })?;
        let val = bcx
            .ins()
            .load(types::I64, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
        // Advance cursor by 8 bytes after checking `offset + 8` stays within `i32`.
        offset = offset
            .checked_add(8)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy offset overflow".into()))?;
        rem = rem.saturating_sub(8);
    }

    // 2. Copy 4-byte (32-bit) chunk when `4 <= rem <= 7`.
    if rem >= 4 {
        let src_off = src_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy src offset overflow".into())
        })?;
        let dst_off = dst_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy dst offset overflow".into())
        })?;
        let val = bcx
            .ins()
            .load(types::I32, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
        // Advance cursor by 4 bytes so remaining `0..=3` bytes follow immediately.
        offset = offset
            .checked_add(4)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy offset overflow".into()))?;
        rem = rem.saturating_sub(4);
    }

    // 3. Copy 2-byte (16-bit) chunk when `2 <= rem <= 3`.
    if rem >= 2 {
        let src_off = src_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy src offset overflow".into())
        })?;
        let dst_off = dst_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy dst offset overflow".into())
        })?;
        let val = bcx
            .ins()
            .load(types::I16, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
        // Advance cursor by 2 bytes, leaving at most 1 trailing byte.
        offset = offset
            .checked_add(2)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy offset overflow".into()))?;
        rem = rem.saturating_sub(2);
    }

    // 4. Copy 1-byte (8-bit) tail when `total_bytes` is odd (`rem == 1`).
    if rem == 1 {
        let src_off = src_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy src offset overflow".into())
        })?;
        let dst_off = dst_base.checked_add(offset).ok_or_else(|| {
            JitError::CompilationFailed("chunked copy dst offset overflow".into())
        })?;
        // Single-byte unaligned load/store completes the copy.
        let val = bcx
            .ins()
            .load(types::I8, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
    }

    Ok(())
}
