//! Chunked byte/text copy Cranelift IR emitter for unaligned byte arrays and strings.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165).

use cranelift::codegen::ir::BlockArg;
use cranelift::prelude::*;

use crate::error::{JitError, JitResult};

use super::unaligned_mem_flags;

/// Threshold above which [`emit_chunked_copy`] emits a compact loop instead of unrolling.
const UNROLL_COPY_LIMIT_BYTES: usize = 256;

/// Emits chunked unaligned word transfers between `src` and `dst` buffers.
///
/// Chunks the copy operation into decreasing integer word sizes:
/// - 64-bit (`I64`) words via a Cranelift loop when `total_bytes > 256`, or unrolled when smaller
/// - 32-bit (`I32`) words for 4-byte remainder
/// - 16-bit (`I16`) words for 2-byte remainder
/// - 8-bit (`I8`) byte for any 1-byte remainder
pub(super) fn emit_chunked_copy(
    bcx: &mut FunctionBuilder,
    ptr_type: Type,
    src: Value,
    src_base: i32,
    dst: Value,
    dst_base: i32,
    total_bytes: usize,
) -> JitResult<()> {
    let mut offset = 0i32;
    let mut rem = total_bytes;

    if total_bytes > UNROLL_COPY_LIMIT_BYTES {
        let loop_bytes = total_bytes & !7usize;
        let loop_bytes_i64 = i64::try_from(loop_bytes)
            .map_err(|_| JitError::CompilationFailed("chunked copy length overflows i64".into()))?;
        let src_start = if src_base == 0 {
            src
        } else {
            let off = bcx.ins().iconst(ptr_type, i64::from(src_base));
            bcx.ins().iadd(src, off)
        };
        let dst_start = if dst_base == 0 {
            dst
        } else {
            let off = bcx.ins().iconst(ptr_type, i64::from(dst_base));
            bcx.ins().iadd(dst, off)
        };

        let loop_header = bcx.create_block();
        let loop_body = bcx.create_block();
        let loop_exit = bcx.create_block();
        let idx_param = bcx.append_block_param(loop_header, ptr_type);

        let zero = bcx.ins().iconst(ptr_type, 0);
        bcx.ins().jump(loop_header, &[BlockArg::Value(zero)]);

        bcx.switch_to_block(loop_header);
        let limit_val = bcx.ins().iconst(ptr_type, loop_bytes_i64);
        let cont = bcx.ins().icmp(IntCC::UnsignedLessThan, idx_param, limit_val);
        bcx.ins().brif(cont, loop_body, &[], loop_exit, &[]);

        bcx.switch_to_block(loop_body);
        let cur_src = bcx.ins().iadd(src_start, idx_param);
        let cur_dst = bcx.ins().iadd(dst_start, idx_param);
        let val = bcx.ins().load(types::I64, unaligned_mem_flags(), cur_src, 0);
        bcx.ins().store(unaligned_mem_flags(), val, cur_dst, 0);
        let eight = bcx.ins().iconst(ptr_type, 8);
        let next_idx = bcx.ins().iadd(idx_param, eight);
        bcx.ins().jump(loop_header, &[BlockArg::Value(next_idx)]);

        bcx.switch_to_block(loop_exit);
        offset = i32::try_from(loop_bytes)
            .map_err(|_| JitError::CompilationFailed("chunked copy offset overflows i32".into()))?;
        rem = total_bytes.saturating_sub(loop_bytes);
    }

    // 1. Copy 8-byte (64-bit) chunks for small payloads
    while rem >= 8 {
        let src_off = src_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy src offset overflow".into()))?;
        let dst_off = dst_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy dst offset overflow".into()))?;
        let val = bcx.ins().load(types::I64, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
        offset = offset
            .checked_add(8)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy offset overflow".into()))?;
        rem = rem.saturating_sub(8);
    }

    // 2. Copy 4-byte (32-bit) chunk
    if rem >= 4 {
        let src_off = src_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy src offset overflow".into()))?;
        let dst_off = dst_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy dst offset overflow".into()))?;
        let val = bcx.ins().load(types::I32, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
        offset = offset
            .checked_add(4)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy offset overflow".into()))?;
        rem = rem.saturating_sub(4);
    }

    // 3. Copy 2-byte (16-bit) chunk
    if rem >= 2 {
        let src_off = src_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy src offset overflow".into()))?;
        let dst_off = dst_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy dst offset overflow".into()))?;
        let val = bcx.ins().load(types::I16, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
        offset = offset
            .checked_add(2)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy offset overflow".into()))?;
        rem = rem.saturating_sub(2);
    }

    // 4. Copy 1-byte (8-bit) tail
    if rem == 1 {
        let src_off = src_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy src offset overflow".into()))?;
        let dst_off = dst_base
            .checked_add(offset)
            .ok_or_else(|| JitError::CompilationFailed("chunked copy dst offset overflow".into()))?;
        let val = bcx.ins().load(types::I8, unaligned_mem_flags(), src, src_off);
        bcx.ins().store(unaligned_mem_flags(), val, dst, dst_off);
    }

    Ok(())
}
