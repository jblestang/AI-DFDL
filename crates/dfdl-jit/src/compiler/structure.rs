//! Cranelift JIT function builder orchestration for decoder and encoder records.
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193), [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199).

use cranelift::codegen::ir::{BlockArg, JumpTableData};
use cranelift::prelude::*;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::error::{JitError, JitResult};
use crate::layout::JitRecordLayout;
use crate::optimizer::{JitOptimizationLevel, JitOptimizer, OptimizedOp};

use super::binary::{emit_decode_field, emit_decode_fused_bitfields, emit_encode_field, emit_encode_fused_bitfields};
use super::text::emit_chunked_copy;
use super::{
    unaligned_mem_flags, JitCodecFn, JitDecoder, JitEncoder, UNKNOWN_BRANCH_ERR_BASE,
};

/// Builds the Cranelift ABI signature for `extern "C" fn(*const u8, usize, *mut u8, usize) -> i64`
/// matching `ptr_type` for both pointer arguments and `usize` length parameters.
pub(super) fn build_codec_signature_for_ptr(
    ptr_type: Type,
    call_conv: cranelift::codegen::isa::CallConv,
) -> Signature {
    let mut sig = Signature::new(call_conv);
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(ptr_type));
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

fn ensure_ptr_width_parity(ptr_type: Type) -> JitResult<()> {
    if usize::BITS != ptr_type.bits() {
        return Err(JitError::CompilationFailed(format!(
            "host usize width ({}) does not match JIT pointer width ({})",
            usize::BITS,
            ptr_type.bits()
        )));
    }
    Ok(())
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitDecoder`] with specified optimization level.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_record_with_options(
    layout: JitRecordLayout,
    opt_level: JitOptimizationLevel,
) -> JitResult<JitDecoder> {
    layout.validate()?;

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    let isa_builder = cranelift_native::builder()
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();
    let mut func_ctx = FunctionBuilderContext::new();

    let ptr_type = module.target_config().pointer_type();
    ensure_ptr_width_parity(ptr_type)?;

    // Signature: fn(src: *const u8, src_len: usize, dst: *mut u8, dst_len: usize) -> i64
    let sig = build_codec_signature_for_ptr(ptr_type, module.isa().default_call_conv());

    let func_name = format!("dfdl_jit_decode_{}", layout.root_name);
    let func_id = module
        .declare_function(&func_name, Linkage::Local, &sig)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    ctx.func.signature = sig;

    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
        let entry_block = bcx.create_block();
        let check_dst_block = bcx.create_block();
        let decode_body_block = bcx.create_block();
        let fail_short_block = bcx.create_block();
        let fail_small_block = bcx.create_block();
        let success_block = bcx.create_block();

        bcx.switch_to_block(entry_block);
        bcx.append_block_params_for_function_params(entry_block);

        let params = bcx.block_params(entry_block);
        let src = match params.first() {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing src param".to_string())),
        };
        let src_len = match params.get(1) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing src_len param".to_string())),
        };
        let dst = match params.get(2) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing dst param".to_string())),
        };
        let dst_len = match params.get(3) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing dst_len param".to_string())),
        };

        // 1. Length checks
        if opt_level == JitOptimizationLevel::Aggressive {
            // Hoist entry checks: safe Rust wrapper (JitDecoder::decode) already checks slice lengths
            bcx.ins().jump(decode_body_block, &[]);
        } else {
            let min_src = bcx.ins().iconst(ptr_type, layout.min_wire_bytes as i64);
            let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
            bcx.ins().brif(is_short, fail_short_block, &[], check_dst_block, &[]);

            bcx.switch_to_block(check_dst_block);
            let min_dst = bcx.ins().iconst(ptr_type, layout.record_size as i64);
            let is_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, min_dst);
            bcx.ins().brif(is_small, fail_small_block, &[], decode_body_block, &[]);
        }

        bcx.switch_to_block(decode_body_block);
        if !layout.choice_branches.is_empty() {
            let tag_byte_offset = layout
                .choice_branches
                .first()
                .map_or(0usize, |b| b.tag_bit_offset / 8);
            let tag_offset = i32::try_from(tag_byte_offset)
                .map_err(|_| JitError::CompilationFailed("tag offset overflows i32".into()))?;
            // Always verify the tag byte itself is within `src_len` before loading it.
            let load_tag_block = bcx.create_block();
            let need_tag = bcx.ins().iconst(ptr_type, i64::from(tag_offset).saturating_add(1));
            let is_tag_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, need_tag);
            bcx.ins()
                .brif(is_tag_short, fail_short_block, &[], load_tag_block, &[]);

            bcx.switch_to_block(load_tag_block);
            let tag = bcx.ins().load(types::I8, unaligned_mem_flags(), src, tag_offset);

            let fail_tag_block = bcx.create_block();
            let mut branch_blocks = Vec::with_capacity(layout.choice_branches.len());
            for _ in &layout.choice_branches {
                branch_blocks.push(bcx.create_block());
            }

            let min_tag = layout
                .choice_branches
                .iter()
                .map(|b| b.tag_value)
                .min()
                .unwrap_or(0);
            let max_tag = layout
                .choice_branches
                .iter()
                .map(|b| b.tag_value)
                .max()
                .unwrap_or(0);
            let span = max_tag.saturating_sub(min_tag);
            let use_jump_table =
                layout.choice_branches.len() > 4 && max_tag <= 255 && span <= 64;

            if use_jump_table {
                let tag_u32 = bcx.ins().uextend(types::I32, tag);
                let min_val = bcx.ins().iconst(types::I32, min_tag as i64);
                let idx = bcx.ins().isub(tag_u32, min_val);
                let span_val = bcx.ins().iconst(types::I32, span as i64);
                let out_of_range = bcx.ins().icmp(IntCC::UnsignedGreaterThan, idx, span_val);
                let dispatch_block = bcx.create_block();
                bcx.ins()
                    .brif(out_of_range, fail_tag_block, &[], dispatch_block, &[]);

                bcx.switch_to_block(dispatch_block);
                let fail_call = bcx.func.dfg.block_call(fail_tag_block, &[]);
                let mut targets = vec![fail_call; (span as usize).saturating_add(1)];
                for (branch, &b_block) in layout.choice_branches.iter().zip(&branch_blocks) {
                    let slot = (branch.tag_value.saturating_sub(min_tag)) as usize;
                    let b_call = bcx.func.dfg.block_call(b_block, &[]);
                    if let Some(entry) = targets.get_mut(slot) {
                        *entry = b_call;
                    }
                }
                let jt = bcx.create_jump_table(JumpTableData::new(fail_call, &targets));
                bcx.ins().br_table(idx, jt);
            } else {
                let mut next_check_block = bcx.create_block();
                bcx.ins().jump(next_check_block, &[]);

                for (branch, &branch_body) in layout.choice_branches.iter().zip(&branch_blocks) {
                    bcx.switch_to_block(next_check_block);
                    let after_branch = bcx.create_block();
                    let tag_target = bcx.ins().iconst(types::I8, branch.tag_value as i64);
                    let matches = bcx.ins().icmp(IntCC::Equal, tag, tag_target);
                    bcx.ins()
                        .brif(matches, branch_body, &[], after_branch, &[]);
                    next_check_block = after_branch;
                }

                bcx.switch_to_block(next_check_block);
                bcx.ins().jump(fail_tag_block, &[]);
            }

            for (branch, &branch_body) in layout.choice_branches.iter().zip(&branch_blocks) {
                bcx.switch_to_block(branch_body);

                // Verify full wire length required by this specific branch before reading branch fields.
                let branch_decode_block = bcx.create_block();
                let branch_min_src = bcx.ins().iconst(ptr_type, branch.min_wire_bytes as i64);
                let is_branch_short =
                    bcx.ins()
                        .icmp(IntCC::UnsignedLessThan, src_len, branch_min_src);
                bcx.ins().brif(
                    is_branch_short,
                    fail_short_block,
                    &[],
                    branch_decode_block,
                    &[],
                );

                bcx.switch_to_block(branch_decode_block);

                // Store discriminant tag at dst[0..4]
                let disc = bcx.ins().iconst(types::I32, branch.discriminant as i64);
                bcx.ins().store(unaligned_mem_flags(), disc, dst, 0);

                let plan = JitOptimizer::optimize_fields_and_arrays(
                    &branch.fields,
                    &branch.arrays,
                    branch.min_wire_bytes,
                    layout.record_size,
                    opt_level,
                );
                for op in &plan.ops {
                    emit_decode_op(&mut bcx, ptr_type, src, dst, op, branch.min_wire_bytes)?;
                }
                let branch_consumed = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
                bcx.ins().return_(&[branch_consumed]);
            }

            bcx.switch_to_block(fail_tag_block);
            let tag_ext = bcx.ins().uextend(types::I64, tag);
            let err_base = bcx.ins().iconst(types::I64, UNKNOWN_BRANCH_ERR_BASE);
            let tag_err = bcx.ins().isub(err_base, tag_ext);
            bcx.ins().return_(&[tag_err]);
        } else {
            // Decode flat fields & arrays via optimizer plan
            let plan = JitOptimizer::optimize_fields_and_arrays(
                &layout.fields,
                &layout.arrays,
                layout.min_wire_bytes,
                layout.record_size,
                opt_level,
            );
            for op in &plan.ops {
                emit_decode_op(&mut bcx, ptr_type, src, dst, op, layout.min_wire_bytes)?;
            }

            // Jump to success
            bcx.ins().jump(success_block, &[]);
        }

        // Fail short block
        bcx.switch_to_block(fail_short_block);
        let err_short = bcx.ins().iconst(types::I64, -1);
        bcx.ins().return_(&[err_short]);

        // Fail small block
        bcx.switch_to_block(fail_small_block);
        let err_small = bcx.ins().iconst(types::I64, -2);
        bcx.ins().return_(&[err_small]);

        // Success block
        bcx.switch_to_block(success_block);
        let bytes_consumed = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
        bcx.ins().return_(&[bytes_consumed]);

        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let raw_code = ctx
        .compiled_code()
        .map(|c| c.code_buffer().to_vec())
        .unwrap_or_default();
    module.clear_context(&mut ctx);
    module
        .finalize_definitions()
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    let code = module.get_finalized_function(func_id);
    // SAFETY: `ensure_ptr_width_parity` verified `usize::BITS == ptr_type.bits()`, and `sig`
    // matches `JitCodecFn` (`(*const u8, usize, *mut u8, usize) -> i64`) in C calling convention.
    let decode_fn = unsafe { core::mem::transmute::<*const u8, JitCodecFn>(code) };

    Ok(JitDecoder {
        _module: module,
        decode_fn,
        layout,
        raw_code,
    })
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitEncoder`] with specified optimization level.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_encoder_with_options(
    layout: JitRecordLayout,
    opt_level: JitOptimizationLevel,
) -> JitResult<JitEncoder> {
    layout.validate()?;

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    let isa_builder = cranelift_native::builder()
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();
    let mut func_ctx = FunctionBuilderContext::new();

    let ptr_type = module.target_config().pointer_type();
    ensure_ptr_width_parity(ptr_type)?;

    // Signature: fn(src: *const u8, src_len: usize, dst: *mut u8, dst_len: usize) -> i64
    let sig = build_codec_signature_for_ptr(ptr_type, module.isa().default_call_conv());

    let func_name = format!("dfdl_jit_encode_{}", layout.root_name);
    let func_id = module
        .declare_function(&func_name, Linkage::Local, &sig)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    ctx.func.signature = sig;

    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
        let entry_block = bcx.create_block();
        let check_dst_block = bcx.create_block();
        let encode_body_block = bcx.create_block();
        let fail_short_block = bcx.create_block();
        let fail_small_block = bcx.create_block();
        let success_block = bcx.create_block();

        bcx.switch_to_block(entry_block);
        bcx.append_block_params_for_function_params(entry_block);

        let params = bcx.block_params(entry_block);
        let src = match params.first() {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing src param".to_string())),
        };
        let src_len = match params.get(1) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing src_len param".to_string())),
        };
        let dst = match params.get(2) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing dst param".to_string())),
        };
        let dst_len = match params.get(3) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing dst_len param".to_string())),
        };

        // 1. Length checks
        if opt_level == JitOptimizationLevel::Aggressive {
            // Hoist entry checks: safe Rust wrapper (JitEncoder::encode) already checks slice lengths
            bcx.ins().jump(encode_body_block, &[]);
        } else {
            let min_src = bcx.ins().iconst(ptr_type, layout.record_size as i64);
            let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
            bcx.ins().brif(is_short, fail_short_block, &[], check_dst_block, &[]);

            bcx.switch_to_block(check_dst_block);
            let min_dst = bcx.ins().iconst(ptr_type, layout.min_wire_bytes as i64);
            let is_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, min_dst);
            bcx.ins().brif(is_small, fail_small_block, &[], encode_body_block, &[]);
        }

        bcx.switch_to_block(encode_body_block);
        if !layout.choice_branches.is_empty() {
            // Read discriminant from src[0..4]
            let disc = bcx.ins().load(types::I32, unaligned_mem_flags(), src, 0);

            let fail_tag_block = bcx.create_block();
            let mut next_check_block = bcx.create_block();
            bcx.ins().jump(next_check_block, &[]);

            for branch in &layout.choice_branches {
                bcx.switch_to_block(next_check_block);
                let branch_body = bcx.create_block();
                let after_branch = bcx.create_block();

                let disc_target = bcx.ins().iconst(types::I32, branch.discriminant as i64);
                let matches = bcx.ins().icmp(IntCC::Equal, disc, disc_target);
                bcx.ins().brif(matches, branch_body, &[], after_branch, &[]);

                bcx.switch_to_block(branch_body);

                // Check destination buffer capacity for this specific branch
                let branch_min_dst = bcx.ins().iconst(ptr_type, branch.min_wire_bytes as i64);
                let is_branch_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, branch_min_dst);
                let branch_encode_block = bcx.create_block();
                bcx.ins().brif(is_branch_small, fail_small_block, &[], branch_encode_block, &[]);

                bcx.switch_to_block(branch_encode_block);

                // Pre-fill wire buffer bytes with schema fillByte before encoding branch tag/fields.
                emit_fill_wire_bytes(&mut bcx, ptr_type, dst, branch.min_wire_bytes, layout.fill_byte)?;

                // Store tag byte to wire buffer dst
                let tag_offset = i32::try_from(branch.tag_bit_offset / 8)
                    .map_err(|_| JitError::CompilationFailed("tag offset overflows i32".into()))?;
                let tag_val = bcx.ins().iconst(types::I8, branch.tag_value as i64);
                bcx.ins().store(unaligned_mem_flags(), tag_val, dst, tag_offset);

                let plan = JitOptimizer::optimize_fields_and_arrays(
                    &branch.fields,
                    &branch.arrays,
                    branch.min_wire_bytes,
                    layout.record_size,
                    opt_level,
                );
                for op in &plan.ops {
                    emit_encode_op(&mut bcx, ptr_type, src, dst, op, branch.min_wire_bytes)?;
                }
                let branch_consumed = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
                bcx.ins().return_(&[branch_consumed]);

                next_check_block = after_branch;
            }

            bcx.switch_to_block(next_check_block);
            bcx.ins().jump(fail_tag_block, &[]);

            bcx.switch_to_block(fail_tag_block);
            let disc_ext = bcx.ins().uextend(types::I64, disc);
            let err_base = bcx.ins().iconst(types::I64, UNKNOWN_BRANCH_ERR_BASE);
            let err_branch = bcx.ins().isub(err_base, disc_ext);
            bcx.ins().return_(&[err_branch]);
        } else {
            // Pre-fill wire buffer bytes with schema fillByte before encoding flat fields.
            emit_fill_wire_bytes(&mut bcx, ptr_type, dst, layout.min_wire_bytes, layout.fill_byte)?;
            // Encode flat fields & arrays via optimizer plan
            let plan = JitOptimizer::optimize_fields_and_arrays(
                &layout.fields,
                &layout.arrays,
                layout.min_wire_bytes,
                layout.record_size,
                opt_level,
            );
            for op in &plan.ops {
                emit_encode_op(&mut bcx, ptr_type, src, dst, op, layout.min_wire_bytes)?;
            }
            bcx.ins().jump(success_block, &[]);
        }

        // Fail short block
        bcx.switch_to_block(fail_short_block);
        let err_short = bcx.ins().iconst(types::I64, -1);
        bcx.ins().return_(&[err_short]);

        // Fail small block
        bcx.switch_to_block(fail_small_block);
        let err_small = bcx.ins().iconst(types::I64, -2);
        bcx.ins().return_(&[err_small]);

        // Success block
        bcx.switch_to_block(success_block);
        let bytes_consumed = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
        bcx.ins().return_(&[bytes_consumed]);

        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let raw_code = ctx
        .compiled_code()
        .map(|c| c.code_buffer().to_vec())
        .unwrap_or_default();
    module.clear_context(&mut ctx);
    module
        .finalize_definitions()
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    let code = module.get_finalized_function(func_id);
    // SAFETY: `ensure_ptr_width_parity` verified `usize::BITS == ptr_type.bits()`, and `sig`
    // matches `JitCodecFn` (`(*const u8, usize, *mut u8, usize) -> i64`) in C calling convention.
    let encode_fn = unsafe { core::mem::transmute::<*const u8, JitCodecFn>(code) };

    Ok(JitEncoder {
        _module: module,
        encode_fn,
        layout,
        raw_code,
    })
}

/// Initializes `dst[0..wire_bytes]` with repeated `fill_byte` prior to JIT field encoding.
/// Uses a compact loop for `wire_bytes > 256` to avoid unbounded Cranelift IR unrolling.
fn emit_fill_wire_bytes(
    bcx: &mut FunctionBuilder<'_>,
    ptr_type: Type,
    dst: Value,
    wire_bytes: usize,
    fill_byte: u8,
) -> JitResult<()> {
    let mut offset = 0usize;
    let fill_word = i64::from_ne_bytes([fill_byte; 8]);
    let fill_word_val = if wire_bytes >= 8 {
        Some(bcx.ins().iconst(types::I64, fill_word))
    } else {
        None
    };

    if wire_bytes > 256 {
        let loop_bytes = wire_bytes & !7usize;
        let loop_bytes_i64 = i64::try_from(loop_bytes)
            .map_err(|_| JitError::CompilationFailed("fill length overflows i64".into()))?;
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
        if let Some(word_val) = fill_word_val {
            let cur_dst = bcx.ins().iadd(dst, idx_param);
            bcx.ins().store(unaligned_mem_flags(), word_val, cur_dst, 0);
        }
        let eight = bcx.ins().iconst(ptr_type, 8);
        let next_idx = bcx.ins().iadd(idx_param, eight);
        bcx.ins().jump(loop_header, &[BlockArg::Value(next_idx)]);

        bcx.switch_to_block(loop_exit);
        offset = loop_bytes;
    } else {
        while offset.saturating_add(8) <= wire_bytes {
            if let Some(word_val) = fill_word_val {
                let off_i32 = i32::try_from(offset)
                    .map_err(|_| JitError::CompilationFailed("fill offset overflows i32".into()))?;
                bcx.ins().store(unaligned_mem_flags(), word_val, dst, off_i32);
            }
            offset = offset.saturating_add(8);
        }
    }

    if offset < wire_bytes {
        let byte_val = bcx.ins().iconst(types::I8, i64::from(fill_byte));
        while offset < wire_bytes {
            let off_i32 = i32::try_from(offset)
                .map_err(|_| JitError::CompilationFailed("fill offset overflows i32".into()))?;
            bcx.ins().store(unaligned_mem_flags(), byte_val, dst, off_i32);
            offset = offset.saturating_add(1);
        }
    }
    Ok(())
}

/// Dispatches execution of an optimized decoding operation.
///
/// Handles scalar fields with endian conversion, chunked unaligned word copies,
/// or register-fused sub-byte bitfield groups according to the compiled plan.
fn emit_decode_op(
    bcx: &mut FunctionBuilder,
    ptr_type: Type,
    src: Value,
    dst: Value,
    op: &OptimizedOp,
    min_wire_bytes: usize,
) -> JitResult<()> {
    match op {
        OptimizedOp::Scalar(field) => {
            emit_decode_field(bcx, ptr_type, src, dst, field, min_wire_bytes)?;
        }
        OptimizedOp::ChunkedBytes {
            wire_byte_offset,
            dst_byte_offset,
            length,
        } => {
            let wire_off = i32::try_from(*wire_byte_offset)
                .map_err(|_| JitError::CompilationFailed("wire offset overflows i32".into()))?;
            let dst_off = i32::try_from(*dst_byte_offset)
                .map_err(|_| JitError::CompilationFailed("dst offset overflows i32".into()))?;
            emit_chunked_copy(bcx, ptr_type, src, wire_off, dst, dst_off, *length)?;
        }
        OptimizedOp::FusedBitfields {
            start_byte,
            word_bytes,
            byte_order,
            fields,
        } => {
            emit_decode_fused_bitfields(
                bcx,
                src,
                dst,
                *start_byte,
                *word_bytes,
                *byte_order,
                fields,
            )?;
        }
        OptimizedOp::ScalarArrayLoop(arr) => {
            super::binary::emit_decode_array_loop(bcx, ptr_type, src, dst, arr)?;
        }
    }
    Ok(())
}

/// Dispatches execution of an optimized encoding operation.
///
/// Translates memory fields into the wire buffer by routing to scalar encoders,
/// chunked block copies, or fused bitfield register updates.
fn emit_encode_op(
    bcx: &mut FunctionBuilder,
    ptr_type: Type,
    src: Value,
    dst: Value,
    op: &OptimizedOp,
    min_wire_bytes: usize,
) -> JitResult<()> {
    match op {
        OptimizedOp::Scalar(field) => {
            emit_encode_field(bcx, ptr_type, src, dst, field, min_wire_bytes)?;
        }
        OptimizedOp::ChunkedBytes {
            wire_byte_offset,
            dst_byte_offset,
            length,
        } => {
            let wire_off = i32::try_from(*wire_byte_offset)
                .map_err(|_| JitError::CompilationFailed("wire offset overflows i32".into()))?;
            let dst_off = i32::try_from(*dst_byte_offset)
                .map_err(|_| JitError::CompilationFailed("dst offset overflows i32".into()))?;
            emit_chunked_copy(bcx, ptr_type, src, dst_off, dst, wire_off, *length)?;
        }
        OptimizedOp::FusedBitfields {
            start_byte,
            word_bytes,
            byte_order,
            fields,
        } => {
            emit_encode_fused_bitfields(
                bcx,
                src,
                dst,
                *start_byte,
                *word_bytes,
                *byte_order,
                fields,
            )?;
        }
        OptimizedOp::ScalarArrayLoop(arr) => {
            super::binary::emit_encode_array_loop(bcx, ptr_type, src, dst, arr)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift::codegen::isa::CallConv;

    #[test]
    fn test_codec_signature_uses_pointer_width_for_usize_len_params() {
        for ptr_ty in [types::I32, types::I64] {
            let sig = build_codec_signature_for_ptr(ptr_ty, CallConv::SystemV);
            assert_eq!(sig.params.len(), 4);
            for param in &sig.params {
                assert_eq!(param.value_type, ptr_ty);
            }
            assert_eq!(sig.returns.len(), 1);
            assert_eq!(sig.returns.first().map(|r| r.value_type), Some(types::I64));
        }
    }
}
