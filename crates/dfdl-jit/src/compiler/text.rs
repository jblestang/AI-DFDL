//! Chunked byte/text copy Cranelift IR emitter for unaligned byte arrays and strings.

use cranelift::prelude::*;

use super::unaligned_mem_flags;

/// Emits chunked unaligned word transfers between `src` and `dst` buffers.
///
/// Chunks the copy operation into decreasing integer word sizes:
/// - 64-bit (`I64`) words for 8-byte blocks
/// - 32-bit (`I32`) words for 4-byte remainder
/// - 16-bit (`I16`) words for 2-byte remainder
/// - 8-bit (`I8`) byte for any 1-byte remainder
///
/// This avoids serialized 1-byte load/store loops and RAW (read-after-write) pipeline
/// stalls, drastically reducing instruction count and maximizing memory throughput.
pub(super) fn emit_chunked_copy(
    bcx: &mut FunctionBuilder,
    src: Value,
    src_base: i32,
    dst: Value,
    dst_base: i32,
    total_bytes: usize,
) {
    let mut offset = 0i32;
    let mut rem = total_bytes;

    // 1. Copy 8-byte (64-bit) chunks
    while rem >= 8 {
        let val = bcx.ins().load(
            types::I64,
            unaligned_mem_flags(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            unaligned_mem_flags(),
            val,
            dst,
            dst_base.saturating_add(offset),
        );
        offset = offset.saturating_add(8);
        rem = rem.saturating_sub(8);
    }

    // 2. Copy 4-byte (32-bit) chunk
    if rem >= 4 {
        let val = bcx.ins().load(
            types::I32,
            unaligned_mem_flags(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            unaligned_mem_flags(),
            val,
            dst,
            dst_base.saturating_add(offset),
        );
        offset = offset.saturating_add(4);
        rem = rem.saturating_sub(4);
    }

    // 3. Copy 2-byte (16-bit) chunk
    if rem >= 2 {
        let val = bcx.ins().load(
            types::I16,
            unaligned_mem_flags(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            unaligned_mem_flags(),
            val,
            dst,
            dst_base.saturating_add(offset),
        );
        offset = offset.saturating_add(2);
        rem = rem.saturating_sub(2);
    }

    // 4. Copy 1-byte (8-bit) tail
    if rem == 1 {
        let val = bcx.ins().load(
            types::I8,
            unaligned_mem_flags(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            unaligned_mem_flags(),
            val,
            dst,
            dst_base.saturating_add(offset),
        );
    }
}
