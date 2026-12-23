//! Cranelift JIT function builder orchestration for decoder and encoder records.
//!
//! This module lowers a validated [`JitRecordLayout`] into native machine code using
//! Cranelift's SSA `FunctionBuilder` and `JITModule`. Both decoders (wire bytes -> host
//! record) and encoders (host record -> wire bytes) share a uniform C-ABI entry signature:
//!
//! ```text
//! extern "C" fn(src: *const u8, src_len: usize, dst: *mut u8, dst_len: usize) -> i64
//! ```
//!
//! # Architecture & Key Invariants
//!
//! - **Pointer-width parity**: `ensure_ptr_width_parity` guarantees `usize::BITS` equals
//!   the Cranelift target pointer width before building IR or transmuting function pointers.
//! - **Bounds & error sentinel convention**:
//!   - Non-negative return values (`>= 0`) report the exact number of wire bytes consumed
//!     (decoder) or written (encoder).
//!   - `-1` signals that the input buffer (`src`) is shorter than required (`BufferTooShort`).
//!   - `-2` signals that the output buffer (`dst`) is smaller than required (`DestinationTooSmall`).
//!   - Values `<= UNKNOWN_BRANCH_ERR_BASE` (`-1000 - tag_or_disc`) report an unrecognized
//!     choice tag (decoder) or choice discriminant (encoder) without colliding with `-1`/`-2`.
//! - **Aggressive optimization hoisting**: Under `JitOptimizationLevel::Aggressive`, top-level
//!   fixed length checks are elided because safe Rust entry points (`JitDecoder::decode` and
//!   `JitEncoder::encode`) already validate `layout.min_wire_bytes` and `layout.record_size`.
//!   Per-branch length guards inside `<xs:choice>` paths remain enforced at runtime because
//!   individual branches may exceed the top-level minimum wire length.
//! - **Choice dispatch**: Decoders emit a Cranelift `br_table` jump table when there are more
//!   than 4 branches with dense byte tags (`max_tag <= 255` and `span <= 64`), and fall back
//!   to a linear comparison chain otherwise.
//! - **Wire fill initialization**: Encoders pre-fill the target wire buffer with
//!   `layout.fill_byte` prior to writing branch tags and fields so alignment gaps and skipped
//!   regions carry deterministic DFDL `dfdl:fillByte` values.
//!
//! # Control-Flow Graph Overview
//!
//! Both `compile_record_with_options` (decoder) and `compile_encoder_with_options` (encoder)
//! lower into the following SSA block topology:
//!
//! ```text
//! entry_block
//!   |-- (Aggressive) -------------------> body_block
//!   |-- (Standard: src_len < min) ------> fail_short_block  (returns -1)
//!   '-- (Standard: ok) --> check_dst_block
//!                             |-- (dst_len < min) --------> fail_small_block (returns -2)
//!                             '-- (ok) -------------------> body_block
//!                                                             |-- (choice) --> tag/disc dispatch
//!                                                             |                 |-- match -> branch_body -> return branch_bytes
//!                                                             |                 '-- miss  -> fail_tag_block (returns -1000 - id)
//!                                                             '-- (flat) ----> success_block (returns layout.min_wire_bytes)
//! ```
//!
//! # Normative References
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, alignment, and `fillByte`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Simple-type binary representations)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Fixed-count arrays)

use cranelift::codegen::ir::{BlockArg, JumpTableData};
use cranelift::prelude::*;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::error::{JitError, JitResult};
use crate::layout::JitRecordLayout;
use crate::optimizer::{JitOptimizationLevel, JitOptimizer, OptimizedOp};

use super::binary::{
    emit_decode_field, emit_decode_fused_bitfields, emit_encode_field, emit_encode_fused_bitfields,
    FusedBitfieldGroup,
};
use super::text::emit_chunked_copy;
use super::{unaligned_mem_flags, JitCodecFn, JitDecoder, JitEncoder, UNKNOWN_BRANCH_ERR_BASE};

/// Builds the Cranelift ABI signature for `extern "C" fn(*const u8, usize, *mut u8, usize) -> i64`
/// matching `ptr_type` for both pointer arguments and `usize` length parameters.
///
/// Both pointers (`src`, `dst`) and slice lengths (`src_len`, `dst_len`) share `ptr_type`
/// because Rust guarantees `usize` matches the target pointer width (checked explicitly by
/// `ensure_ptr_width_parity`). The `i64` return slot carries either a non-negative byte count
/// or a negative error sentinel (`-1`, `-2`, or `UNKNOWN_BRANCH_ERR_BASE - id`).
///
/// # Arguments
/// - `ptr_type`: Cranelift IR integer type representing the target pointer width (`I32` or `I64`).
/// - `call_conv`: Target C-compatible calling convention obtained from the Cranelift ISA.
///
/// # Returns
/// A Cranelift [`Signature`] with four `ptr_type` parameters and one `I64` return value.
pub(super) fn build_codec_signature_for_ptr(
    ptr_type: Type,
    call_conv: cranelift::codegen::isa::CallConv,
) -> Signature {
    // Create an empty signature configured for the target calling convention.
    let mut sig = Signature::new(call_conv);
    // Param 0: `src: *const u8` (input wire buffer for decode, host record for encode).
    sig.params.push(AbiParam::new(ptr_type));
    // Param 1: `src_len: usize` (available bytes in `src`).
    sig.params.push(AbiParam::new(ptr_type));
    // Param 2: `dst: *mut u8` (output host record for decode, wire buffer for encode).
    sig.params.push(AbiParam::new(ptr_type));
    // Param 3: `dst_len: usize` (capacity in bytes of `dst`).
    sig.params.push(AbiParam::new(ptr_type));
    // Return value: signed 64-bit byte count (>= 0) or negative sentinel error code (< 0).
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// Verifies that the host `usize` bit width matches the JIT target's pointer type width.
///
/// This invariant is required for two reasons:
/// 1. `build_codec_signature_for_ptr` passes `usize` slice lengths as `ptr_type` IR values.
/// 2. The finalized code pointer is transmuted to `JitCodecFn` using host C-ABI `usize` args.
///
/// # Arguments
/// - `ptr_type`: Cranelift pointer type reported by `JITModule::target_config()`.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if `usize::BITS != ptr_type.bits()`.
fn ensure_ptr_width_parity(ptr_type: Type) -> JitResult<()> {
    // Reject any host/JIT bit-width mismatch before generating IR or transmuting function pointers.
    // Prevents silent truncation or ABI corruption if compiled for mismatched pointer targets.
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
/// Validates the layout, configures a native Cranelift `JITModule` tuned for speed, and emits
/// an SSA function implementing either a flat sequence decode or a tagged `<xs:choice>` decode.
///
/// # Arguments
/// - `layout`: Validated record layout specifying wire bit offsets, byte orders, destination byte
///   offsets (0-based, with `dst[0..4]` reserved for the choice discriminant when choices exist),
///   fixed-count arrays, and optional choice branches.
/// - `opt_level`: Controls whether top-level length checks are hoisted and whether consecutive
///   sub-byte bitfields are fused into enclosing word loads (`JitOptimizationLevel::Aggressive`).
///
/// # Returns
/// A [`JitDecoder`] owning the finalized Cranelift [`JITModule`], native function pointer,
/// layout metadata, and raw emitted machine code bytes.
///
/// # Errors
/// Returns [`JitError::UnsupportedSchema`] / layout validation errors from `layout.validate()`,
/// or [`JitError::CompilationFailed`] if Cranelift ISA creation, IR lowering, offset conversion
/// to `i32`, or machine-code finalization fails.
///
/// # Normative References
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Arrays)
pub fn compile_record_with_options(
    layout: JitRecordLayout,
    opt_level: JitOptimizationLevel,
) -> JitResult<JitDecoder> {
    // Validate offset bounds, sizes, and branch invariants prior to Cranelift IR emission.
    // Guarantees all field/branch spans fit within `MAX_JIT_RECORD_BYTES` (16 MiB).
    layout.validate()?;

    // Configure Cranelift target flags:
    // - `use_colocated_libcalls = false`: JIT symbols reside in separate memory from libc/libm.
    // - `is_pic = false`: emit direct absolute calls/addresses for in-process JIT execution.
    // - `opt_level = speed`: enable Cranelift's full instruction-selection and RA optimizations.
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

    // Probe the host CPU/OS ISA and finalize the TargetIsa with our compilation flags.
    let isa_builder =
        cranelift_native::builder().map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    // Construct the JIT module, per-function compilation context, and reusable builder state.
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();
    let mut func_ctx = FunctionBuilderContext::new();

    // Verify host `usize` width matches the JIT pointer type before building the C-ABI signature.
    let ptr_type = module.target_config().pointer_type();
    ensure_ptr_width_parity(ptr_type)?;

    // Signature: fn(src: *const u8, src_len: usize, dst: *mut u8, dst_len: usize) -> i64
    let sig = build_codec_signature_for_ptr(ptr_type, module.isa().default_call_conv());

    // Declare the local JIT symbol named after the schema root element (`dfdl_jit_decode_<root>`).
    let func_name = format!("dfdl_jit_decode_{}", layout.root_name);
    let func_id = module
        .declare_function(&func_name, Linkage::Local, &sig)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    ctx.func.signature = sig;

    {
        // Allocate the structured control-flow blocks for prologue validation, decoding, and exits:
        // - `entry_block`: validates `src_len` against `layout.min_wire_bytes` (or skips in Aggressive).
        // - `check_dst_block`: validates `dst_len` against `layout.record_size`.
        // - `decode_body_block`: performs choice dispatch or flat field/array decoding.
        // - `fail_short_block` / `fail_small_block`: return `-1` / `-2` sentinel error codes.
        // - `success_block`: returns `layout.min_wire_bytes` for non-choice records.
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
        let entry_block = bcx.create_block();
        let check_dst_block = bcx.create_block();
        let decode_body_block = bcx.create_block();
        let fail_short_block = bcx.create_block();
        let fail_small_block = bcx.create_block();
        let success_block = bcx.create_block();

        // Populate entry block parameters corresponding to `(src, src_len, dst, dst_len)`.
        bcx.switch_to_block(entry_block);
        bcx.append_block_params_for_function_params(entry_block);

        // Extract SSA values for all four ABI parameters defensively:
        // - `src`: base pointer to wire bytes (`*const u8`)
        // - `src_len`: wire byte length (`usize`)
        // - `dst`: base pointer to host record buffer (`*mut u8`)
        // - `dst_len`: host record capacity in bytes (`usize`)
        let params = bcx.block_params(entry_block);
        // Defensive match prevents indexing panics if ABI signature construction changes.
        let src = match params.first() {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing src param".to_string())),
        };
        let src_len = match params.get(1) {
            Some(&p) => p,
            None => {
                return Err(JitError::CompilationFailed(
                    "missing src_len param".to_string(),
                ))
            }
        };
        let dst = match params.get(2) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing dst param".to_string())),
        };
        let dst_len = match params.get(3) {
            Some(&p) => p,
            None => {
                return Err(JitError::CompilationFailed(
                    "missing dst_len param".to_string(),
                ))
            }
        };

        // 1. Length checks
        if opt_level == JitOptimizationLevel::Aggressive {
            // Hoist entry checks: safe Rust wrapper (JitDecoder::decode) already checks slice lengths
            bcx.ins().jump(decode_body_block, &[]);
        } else {
            // Standard mode: verify `src_len >= layout.min_wire_bytes` before checking `dst_len`.
            let min_src = bcx.ins().iconst(ptr_type, layout.min_wire_bytes as i64);
            let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
            bcx.ins()
                .brif(is_short, fail_short_block, &[], check_dst_block, &[]);

            // Verify `dst_len >= layout.record_size` so host record stores cannot overrun `dst`.
            bcx.switch_to_block(check_dst_block);
            let min_dst = bcx.ins().iconst(ptr_type, layout.record_size as i64);
            let is_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, min_dst);
            bcx.ins()
                .brif(is_small, fail_small_block, &[], decode_body_block, &[]);
        }

        bcx.switch_to_block(decode_body_block);
        if !layout.choice_branches.is_empty() {
            // Choice record: all branches share the same byte-aligned discriminator tag offset.
            // Convert the 0-based bit offset to a Cranelift signed 32-bit byte offset.
            let tag_byte_offset = layout
                .choice_branches
                .first()
                .map_or(0usize, |b| b.tag_bit_offset / 8);
            let tag_offset = i32::try_from(tag_byte_offset)
                .map_err(|_| JitError::CompilationFailed("tag offset overflows i32".into()))?;
            // Always verify the tag byte itself is within `src_len` before loading it, even in
            // Aggressive mode (a short buffer or tag located past `min_wire_bytes` must not OOB-read).
            let load_tag_block = bcx.create_block();
            let need_tag = bcx
                .ins()
                .iconst(ptr_type, i64::from(tag_offset).saturating_add(1));
            let is_tag_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, need_tag);
            bcx.ins()
                .brif(is_tag_short, fail_short_block, &[], load_tag_block, &[]);

            // Load the 1-byte choice discriminator tag from `src[tag_offset]` via unaligned access.
            bcx.switch_to_block(load_tag_block);
            let tag = bcx
                .ins()
                .load(types::I8, unaligned_mem_flags(), src, tag_offset);

            // Pre-allocate the unknown-tag trap block and one target basic block per branch
            // so both jump-table and linear-chain dispatchers can reference every branch target.
            let fail_tag_block = bcx.create_block();
            let mut branch_blocks = Vec::with_capacity(layout.choice_branches.len());
            for _ in &layout.choice_branches {
                branch_blocks.push(bcx.create_block());
            }

            // Compute tag value range `[min_tag, max_tag]` to decide between a jump table and linear chain.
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
            // Emit an O(1) `br_table` only for >4 branches with compact 1-byte tags (span <= 64),
            // keeping the jump table at most 65 entries (~520 bytes of pointers) in `.rodata`.
            let use_jump_table = layout.choice_branches.len() > 4 && max_tag <= 255 && span <= 64;

            if use_jump_table {
                // Zero-extend `tag` to 32 bits and subtract `min_tag`. Using an unsigned
                // `UnsignedGreaterThan` comparison against `span` catches both `tag < min_tag`
                // (via modular wraparound to a large unsigned value) and `tag > max_tag` in one check.
                let tag_u32 = bcx.ins().uextend(types::I32, tag);
                let min_val = bcx.ins().iconst(types::I32, min_tag as i64);
                let idx = bcx.ins().isub(tag_u32, min_val);
                let span_val = bcx.ins().iconst(types::I32, span as i64);
                let out_of_range = bcx.ins().icmp(IntCC::UnsignedGreaterThan, idx, span_val);
                let dispatch_block = bcx.create_block();
                bcx.ins()
                    .brif(out_of_range, fail_tag_block, &[], dispatch_block, &[]);

                // Populate jump table slots defaulting any gaps in `[min_tag..=max_tag]` to `fail_tag_block`.
                // Pre-filling with `fail_call` ensures sparse tag holes inside the `[min_tag..=max_tag]`
                // interval safely reject unknown tag values rather than jumping to an arbitrary branch.
                bcx.switch_to_block(dispatch_block);
                let fail_call = bcx.func.dfg.block_call(fail_tag_block, &[]);
                let mut targets = vec![fail_call; (span as usize).saturating_add(1)];
                for (branch, &b_block) in layout.choice_branches.iter().zip(&branch_blocks) {
                    // Map tag value into 0-based jump table slot `tag_value - min_tag`.
                    let slot = (branch.tag_value.saturating_sub(min_tag)) as usize;
                    let b_call = bcx.func.dfg.block_call(b_block, &[]);
                    if let Some(entry) = targets.get_mut(slot) {
                        *entry = b_call;
                    }
                }
                // Register the jump table with Cranelift DFG and emit the indexed indirect branch.
                let jt = bcx.create_jump_table(JumpTableData::new(fail_call, &targets));
                bcx.ins().br_table(idx, jt);
            } else {
                // Linear comparison chain for small branch counts (<= 4) or sparse/wide tag sets.
                let mut next_check_block = bcx.create_block();
                bcx.ins().jump(next_check_block, &[]);

                for (branch, &branch_body) in layout.choice_branches.iter().zip(&branch_blocks) {
                    // Emit `if tag == branch.tag_value { goto branch_body } else { goto after_branch }`.
                    bcx.switch_to_block(next_check_block);
                    let after_branch = bcx.create_block();
                    let tag_target = bcx.ins().iconst(types::I8, branch.tag_value as i64);
                    let matches = bcx.ins().icmp(IntCC::Equal, tag, tag_target);
                    bcx.ins().brif(matches, branch_body, &[], after_branch, &[]);
                    next_check_block = after_branch;
                }

                // Fallthrough after all branch checks fails with unknown tag.
                bcx.switch_to_block(next_check_block);
                bcx.ins().jump(fail_tag_block, &[]);
            }

            // Emit the decode body for each choice branch.
            for (branch, &branch_body) in layout.choice_branches.iter().zip(&branch_blocks) {
                bcx.switch_to_block(branch_body);

                // Verify full wire length required by this specific branch before reading branch fields.
                // Even in Aggressive mode, the wrapper only validated `layout.min_wire_bytes` (the
                // shortest branch), so longer branches must still check `src_len >= branch.min_wire_bytes`.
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

                // Store 32-bit native-endian discriminant tag at dst[0..4] so `JitDecoder::get_discriminant`
                // and `find_active_field` can identify which `<xs:choice>` branch was decoded.
                let disc = bcx.ins().iconst(types::I32, branch.discriminant as i64);
                bcx.ins().store(unaligned_mem_flags(), disc, dst, 0);

                // Build and lower the branch-specific optimization plan (coalescing, bitfield fusion, array loops).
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
                // Return exact wire bytes consumed by this branch.
                let branch_consumed = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
                bcx.ins().return_(&[branch_consumed]);
            }

            // Encode unknown tag error as `UNKNOWN_BRANCH_ERR_BASE - u64::from(tag)` so wrapper recovers `tag`.
            bcx.switch_to_block(fail_tag_block);
            let tag_ext = bcx.ins().uextend(types::I64, tag);
            let err_base = bcx.ins().iconst(types::I64, UNKNOWN_BRANCH_ERR_BASE);
            let tag_err = bcx.ins().isub(err_base, tag_ext);
            bcx.ins().return_(&[tag_err]);
        } else {
            // Flat sequence (no `<xs:choice>`): optimize and emit all top-level fields and arrays.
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

            // Transfer control to `success_block` to return `layout.min_wire_bytes`.
            bcx.ins().jump(success_block, &[]);
        }

        // Fail short block: return `-1` sentinel (`JitError::BufferTooShort`).
        // The `JitDecoder::decode` wrapper converts `-1` into `BufferTooShort` with the
        // branch-specific expected byte length via `expected_short_wire_bytes(src)`.
        bcx.switch_to_block(fail_short_block);
        let err_short = bcx.ins().iconst(types::I64, -1);
        bcx.ins().return_(&[err_short]);

        // Fail small block: return `-2` sentinel (`JitError::DestinationTooSmall`).
        // Signals that `dst_len < layout.record_size` so host writes were aborted safely.
        bcx.switch_to_block(fail_small_block);
        let err_small = bcx.ins().iconst(types::I64, -2);
        bcx.ins().return_(&[err_small]);

        // Success block: return `layout.min_wire_bytes` as total wire bytes consumed.
        // Only reached by flat sequences; choice branches return directly per branch.
        bcx.switch_to_block(success_block);
        let bytes_consumed = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
        bcx.ins().return_(&[bytes_consumed]);

        // Seal all CFG blocks once every predecessor edge has been emitted, resolving SSA
        // block parameters/phis before Cranelift legalization and register allocation (`finalize`).
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    // Emit machine code into the JIT module and capture raw bytes for diagnostics/inspection.
    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    // Copy finalized code buffer before `clear_context` resets `ctx.compiled_code`.
    let raw_code = ctx
        .compiled_code()
        .map(|c| c.code_buffer().to_vec())
        .unwrap_or_default();
    module.clear_context(&mut ctx);
    // Apply relocations and mark JIT memory executable (RX).
    module
        .finalize_definitions()
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    // Resolve the executable entry-point address and transmute to the C-ABI function pointer.
    let code = module.get_finalized_function(func_id);
    // SAFETY: `ensure_ptr_width_parity` verified `usize::BITS == ptr_type.bits()`, and `sig`
    // matches `JitCodecFn` (`(*const u8, usize, *mut u8, usize) -> i64`) in C calling convention.
    let decode_fn = unsafe { core::mem::transmute::<*const u8, JitCodecFn>(code) };

    // Package the module (keeping executable pages alive and reclaiming them on drop).
    Ok(JitDecoder {
        _memory: super::OwnedJitMemory::new(module),
        decode_fn,
        layout,
        raw_code,
    })
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitEncoder`] with specified optimization level.
///
/// Validates the layout, configures a native Cranelift `JITModule`, and emits an SSA function
/// that serializes a host record (`src`) into a binary wire buffer (`dst`). Unlike the decoder,
/// the encoder pre-fills the target wire span with `layout.fill_byte` before writing fields or
/// choice tags so alignment gaps and unused bit regions match `dfdl:fillByte`.
///
/// # Arguments
/// - `layout`: Validated record layout specifying host record offsets (`src`), wire bit offsets
///   (`dst`), byte orders, fill byte, fixed-count arrays, and optional choice branches.
/// - `opt_level`: Controls whether top-level buffer checks are hoisted (`JitOptimizationLevel::Aggressive`)
///   and whether sub-byte bitfield encodes are fused into word-sized register updates.
///
/// # Returns
/// A [`JitEncoder`] owning the finalized Cranelift [`JITModule`], native function pointer,
/// layout metadata, and raw emitted machine code bytes.
///
/// # Errors
/// Returns [`JitError::UnsupportedSchema`] / layout validation errors from `layout.validate()`,
/// or [`JitError::CompilationFailed`] if Cranelift ISA creation, IR lowering, `i32` offset
/// conversion, or machine-code finalization fails.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing and `dfdl:fillByte`)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Arrays)
pub fn compile_encoder_with_options(
    layout: JitRecordLayout,
    opt_level: JitOptimizationLevel,
) -> JitResult<JitEncoder> {
    // Validate layout invariants (16 MiB cap, branch offsets, fill-byte rules) before emitting IR.
    // Prevents Cranelift `Offset32` overflow and malformed choice/array layouts downstream.
    layout.validate()?;

    // Configure Cranelift ISA flags:
    // - `use_colocated_libcalls = false`: JIT code lives in dynamic pages separate from libc.
    // - `is_pic = false`: direct addressing avoids GOT/PLT indirection overhead.
    // - `opt_level = speed`: optimize emitted encoder loops and bitfield shifts for speed.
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

    // Detect host CPU features and build the Cranelift target ISA.
    let isa_builder =
        cranelift_native::builder().map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    // Create the JIT module, function context, and reusable IR builder context.
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();
    let mut func_ctx = FunctionBuilderContext::new();

    // Ensure host `usize` width matches the Cranelift pointer width before building ABI params.
    let ptr_type = module.target_config().pointer_type();
    ensure_ptr_width_parity(ptr_type)?;

    // Signature: fn(src: *const u8, src_len: usize, dst: *mut u8, dst_len: usize) -> i64
    let sig = build_codec_signature_for_ptr(ptr_type, module.isa().default_call_conv());

    // Declare the local encoder symbol named after the schema root element (`dfdl_jit_encode_<root>`).
    let func_name = format!("dfdl_jit_encode_{}", layout.root_name);
    let func_id = module
        .declare_function(&func_name, Linkage::Local, &sig)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    ctx.func.signature = sig;

    {
        // Build the CFG skeleton for entry guards, body emission, and sentinel exit blocks:
        // - `entry_block`: checks `src_len >= layout.record_size` (or jumps in Aggressive mode).
        // - `check_dst_block`: checks `dst_len >= layout.min_wire_bytes`.
        // - `encode_body_block`: fills wire bytes and emits choice or flat encode ops.
        // - `fail_short_block` / `fail_small_block`: return `-1` / `-2` error sentinels.
        // - `success_block`: returns `layout.min_wire_bytes` written for flat records.
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
        let entry_block = bcx.create_block();
        let check_dst_block = bcx.create_block();
        let encode_body_block = bcx.create_block();
        let fail_short_block = bcx.create_block();
        let fail_small_block = bcx.create_block();
        let success_block = bcx.create_block();

        // Bind entry block parameters to `(src, src_len, dst, dst_len)`.
        bcx.switch_to_block(entry_block);
        bcx.append_block_params_for_function_params(entry_block);

        // Extract SSA values for all four ABI parameters defensively:
        // - `src`: base pointer to host record (`*const u8`)
        // - `src_len`: host record byte length (`usize`)
        // - `dst`: base pointer to output wire buffer (`*mut u8`)
        // - `dst_len`: wire buffer capacity in bytes (`usize`)
        let params = bcx.block_params(entry_block);
        // Defensive match prevents indexing panics if ABI signature construction changes.
        let src = match params.first() {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing src param".to_string())),
        };
        let src_len = match params.get(1) {
            Some(&p) => p,
            None => {
                return Err(JitError::CompilationFailed(
                    "missing src_len param".to_string(),
                ))
            }
        };
        let dst = match params.get(2) {
            Some(&p) => p,
            None => return Err(JitError::CompilationFailed("missing dst param".to_string())),
        };
        let dst_len = match params.get(3) {
            Some(&p) => p,
            None => {
                return Err(JitError::CompilationFailed(
                    "missing dst_len param".to_string(),
                ))
            }
        };

        // 1. Length checks
        if opt_level == JitOptimizationLevel::Aggressive {
            // Hoist entry checks: safe Rust wrapper (JitEncoder::encode) already checks slice lengths
            bcx.ins().jump(encode_body_block, &[]);
        } else {
            // Standard mode: verify host record `src_len >= layout.record_size` before reading `src`.
            let min_src = bcx.ins().iconst(ptr_type, layout.record_size as i64);
            let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
            bcx.ins()
                .brif(is_short, fail_short_block, &[], check_dst_block, &[]);

            // Verify wire output capacity `dst_len >= layout.min_wire_bytes` before writing `dst`.
            bcx.switch_to_block(check_dst_block);
            let min_dst = bcx.ins().iconst(ptr_type, layout.min_wire_bytes as i64);
            let is_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, min_dst);
            bcx.ins()
                .brif(is_small, fail_small_block, &[], encode_body_block, &[]);
        }

        bcx.switch_to_block(encode_body_block);
        if !layout.choice_branches.is_empty() {
            // Read the 32-bit native-endian discriminant from `src[0..4]` (written by caller/decoder).
            let disc = bcx.ins().load(types::I32, unaligned_mem_flags(), src, 0);

            // Dispatch via linear discriminant comparisons; discriminants are arbitrary `u32` IDs
            // rather than dense 1-byte wire tags, so a byte-indexed jump table is not used here.
            let fail_tag_block = bcx.create_block();
            let mut next_check_block = bcx.create_block();
            bcx.ins().jump(next_check_block, &[]);

            for branch in &layout.choice_branches {
                bcx.switch_to_block(next_check_block);
                let branch_body = bcx.create_block();
                let after_branch = bcx.create_block();

                // Compare loaded discriminant against this branch's compile-time discriminant ID.
                let disc_target = bcx.ins().iconst(types::I32, branch.discriminant as i64);
                let matches = bcx.ins().icmp(IntCC::Equal, disc, disc_target);
                bcx.ins().brif(matches, branch_body, &[], after_branch, &[]);

                bcx.switch_to_block(branch_body);

                // Check destination buffer capacity for this specific branch (`dst_len >= branch.min_wire_bytes`).
                // Required even under Aggressive optimization because the wrapper only guarantees `layout.min_wire_bytes`.
                let branch_min_dst = bcx.ins().iconst(ptr_type, branch.min_wire_bytes as i64);
                let is_branch_small =
                    bcx.ins()
                        .icmp(IntCC::UnsignedLessThan, dst_len, branch_min_dst);
                let branch_encode_block = bcx.create_block();
                bcx.ins().brif(
                    is_branch_small,
                    fail_small_block,
                    &[],
                    branch_encode_block,
                    &[],
                );

                bcx.switch_to_block(branch_encode_block);

                // Pre-fill wire buffer bytes with schema `fillByte` before writing tag or fields
                // so alignment gaps, skipped bits, and unused trailing regions have deterministic octets.
                emit_fill_wire_bytes(
                    &mut bcx,
                    ptr_type,
                    dst,
                    branch.min_wire_bytes,
                    layout.fill_byte,
                )?;

                // Build and lower the branch-specific encode plan into `dst`.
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
                // Only write the static 1-byte initiator/tag when no branch field overlaps
                // `tag_bit_offset` (`AUD-C05`): for `lookAhead(0, 8)` choices, the host field
                // value at byte 0 is authoritative and must match `branch.tag_value`.
                let tag_byte = branch.tag_bit_offset / 8;
                let field_overlaps_tag = branch.fields.iter().any(|f| {
                    let fs = f.wire_bit_offset / 8;
                    let fe = f
                        .wire_bit_offset
                        .saturating_add(f.wire_bit_length)
                        .saturating_add(7)
                        / 8;
                    tag_byte >= fs && tag_byte < fe
                });
                if !field_overlaps_tag {
                    let tag_offset = i32::try_from(tag_byte).map_err(|_| {
                        JitError::CompilationFailed("tag offset overflows i32".into())
                    })?;
                    let tag_val = bcx.ins().iconst(types::I8, branch.tag_value as i64);
                    bcx.ins()
                        .store(unaligned_mem_flags(), tag_val, dst, tag_offset);
                }
                // Return exact wire bytes serialized for this branch.
                let branch_consumed = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
                bcx.ins().return_(&[branch_consumed]);

                next_check_block = after_branch;
            }

            // No discriminant matched: branch to unknown-discriminant error block.
            bcx.switch_to_block(next_check_block);
            bcx.ins().jump(fail_tag_block, &[]);

            // Encode unknown discriminant error as `UNKNOWN_BRANCH_ERR_BASE - u64::from(disc)`.
            bcx.switch_to_block(fail_tag_block);
            let disc_ext = bcx.ins().uextend(types::I64, disc);
            let err_base = bcx.ins().iconst(types::I64, UNKNOWN_BRANCH_ERR_BASE);
            let err_branch = bcx.ins().isub(err_base, disc_ext);
            bcx.ins().return_(&[err_branch]);
        } else {
            // Flat sequence: pre-fill `dst[0..layout.min_wire_bytes]` with `layout.fill_byte`
            // prior to emitting field/array writes so any framing gaps are initialized.
            emit_fill_wire_bytes(
                &mut bcx,
                ptr_type,
                dst,
                layout.min_wire_bytes,
                layout.fill_byte,
            )?;
            // Encode flat fields & arrays via optimizer plan.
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
            // Jump to `success_block` to return `layout.min_wire_bytes`.
            bcx.ins().jump(success_block, &[]);
        }

        // Fail short block: return `-1` sentinel (`JitError::BufferTooShort`).
        // Signals that the input host record slice `src` is shorter than `layout.record_size`.
        bcx.switch_to_block(fail_short_block);
        let err_short = bcx.ins().iconst(types::I64, -1);
        bcx.ins().return_(&[err_short]);

        // Fail small block: return `-2` sentinel (`JitError::DestinationTooSmall`).
        // Signals that the wire destination slice `dst` lacks capacity for the record/branch.
        bcx.switch_to_block(fail_small_block);
        let err_small = bcx.ins().iconst(types::I64, -2);
        bcx.ins().return_(&[err_small]);

        // Success block: return `layout.min_wire_bytes` as total wire bytes written.
        // Only reached by flat sequences; choice branches return their own `branch.min_wire_bytes`.
        bcx.switch_to_block(success_block);
        let bytes_consumed = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
        bcx.ins().return_(&[bytes_consumed]);

        // Seal all CFG blocks after all branch edges exist, then legalize and allocate registers.
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    // Materialize native machine code in the JIT module and retain raw bytes for inspection.
    module
        .define_function(func_id, &mut ctx)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    // Snapshot emitted machine bytes before clearing the compilation context.
    let raw_code = ctx
        .compiled_code()
        .map(|c| c.code_buffer().to_vec())
        .unwrap_or_default();
    module.clear_context(&mut ctx);
    // Finalize relocations and mark generated code memory executable.
    module
        .finalize_definitions()
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

    // Obtain finalized entry pointer and transmute to the validated C-ABI `JitCodecFn`.
    let code = module.get_finalized_function(func_id);
    // SAFETY: `ensure_ptr_width_parity` verified `usize::BITS == ptr_type.bits()`, and `sig`
    // matches `JitCodecFn` (`(*const u8, usize, *mut u8, usize) -> i64`) in C calling convention.
    let encode_fn = unsafe { core::mem::transmute::<*const u8, JitCodecFn>(code) };

    // Return the `JitEncoder` owning the finalized `JITModule` and reclaiming its pages on drop.
    Ok(JitEncoder {
        _memory: super::OwnedJitMemory::new(module),
        encode_fn,
        layout,
        raw_code,
    })
}

/// Initializes `dst[0..wire_bytes]` with repeated `fill_byte` prior to JIT field encoding.
///
/// Uses 8-byte unaligned word stores for the bulk prefix and 1-byte stores for the trailing
/// `wire_bytes % 8` remainder. For `wire_bytes > 256`, emits a compact Cranelift counted loop
/// instead of unrolling so large records do not bloat IR size or register pressure.
///
/// # Arguments
/// - `bcx`: Active Cranelift [`FunctionBuilder`] positioned in the current basic block.
/// - `ptr_type`: Target pointer IR type (`I32` or `I64`) used for loop byte offsets.
/// - `dst`: Base pointer value of the destination wire buffer (`dst_len >= wire_bytes` assumed).
/// - `wire_bytes`: Total number of bytes in `dst` to initialize (0-based span `[0..wire_bytes]`).
/// - `fill_byte`: Schema `dfdl:fillByte` octet replicated across every byte of the span.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if `wire_bytes` or any unrolled byte offset overflows
/// `i64` or Cranelift's signed `i32` immediate offset (`Offset32`).
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`dfdl:fillByte` framing)
fn emit_fill_wire_bytes(
    bcx: &mut FunctionBuilder<'_>,
    ptr_type: Type,
    dst: Value,
    wire_bytes: usize,
    fill_byte: u8,
) -> JitResult<()> {
    // Track the current 0-based byte cursor across the 8-byte bulk pass and 1-byte tail pass.
    let mut offset = 0usize;
    // Replicate `fill_byte` across all 8 lanes of an `i64` constant in native endianness;
    // `from_ne_bytes` guarantees identical byte patterns in memory regardless of CPU endianness.
    let fill_word = i64::from_ne_bytes([fill_byte; 8]);
    // Skip materializing the 64-bit immediate when fewer than 8 bytes need filling.
    let fill_word_val = if wire_bytes >= 8 {
        Some(bcx.ins().iconst(types::I64, fill_word))
    } else {
        None
    };

    if wire_bytes > 256 {
        // Round down to the largest multiple of 8 bytes (`wire_bytes & !7`) for the word loop.
        // Any remaining 0..7 bytes are handled sequentially by the scalar tail pass below.
        let loop_bytes = wire_bytes & !7usize;
        let loop_bytes_i64 = i64::try_from(loop_bytes)
            .map_err(|_| JitError::CompilationFailed("fill length overflows i64".into()))?;
        // Three-block counted loop CFG: header (phi + bounds check) -> body -> header | exit.
        let loop_header = bcx.create_block();
        let loop_body = bcx.create_block();
        let loop_exit = bcx.create_block();
        // SSA induction variable holding the current 0-based byte offset into `dst`.
        let idx_param = bcx.append_block_param(loop_header, ptr_type);

        // Initialize the loop induction offset to `0` on entry.
        let zero = bcx.ins().iconst(ptr_type, 0);
        bcx.ins().jump(loop_header, &[BlockArg::Value(zero)]);

        // Loop condition: continue while `idx_param < loop_bytes`.
        bcx.switch_to_block(loop_header);
        let limit_val = bcx.ins().iconst(ptr_type, loop_bytes_i64);
        let cont = bcx
            .ins()
            .icmp(IntCC::UnsignedLessThan, idx_param, limit_val);
        bcx.ins().brif(cont, loop_body, &[], loop_exit, &[]);

        // Loop body: write one unaligned 8-byte fill word at `dst + idx_param` with constant
        // offset `0` (avoiding `Offset32` limits on dynamic offsets) and advance by 8 bytes.
        bcx.switch_to_block(loop_body);
        if let Some(word_val) = fill_word_val {
            let cur_dst = bcx.ins().iadd(dst, idx_param);
            bcx.ins().store(unaligned_mem_flags(), word_val, cur_dst, 0);
        }
        // Increment loop induction variable by 8 bytes and branch back to `loop_header`.
        let eight = bcx.ins().iconst(ptr_type, 8);
        let next_idx = bcx.ins().iadd(idx_param, eight);
        bcx.ins().jump(loop_header, &[BlockArg::Value(next_idx)]);

        // Resume sequential emission after the loop with `offset = loop_bytes`.
        bcx.switch_to_block(loop_exit);
        offset = loop_bytes;
    } else {
        // Small wire spans (<= 256 bytes): unroll 8-byte stores directly with constant `i32` offsets.
        while offset.saturating_add(8) <= wire_bytes {
            if let Some(word_val) = fill_word_val {
                // Guard against exceeding Cranelift's signed 32-bit `Offset32` immediate range.
                let off_i32 = i32::try_from(offset)
                    .map_err(|_| JitError::CompilationFailed("fill offset overflows i32".into()))?;
                bcx.ins()
                    .store(unaligned_mem_flags(), word_val, dst, off_i32);
            }
            offset = offset.saturating_add(8);
        }
    }

    // Emit up to 7 individual 1-byte stores for the remaining `wire_bytes % 8` tail.
    if offset < wire_bytes {
        let byte_val = bcx.ins().iconst(types::I8, i64::from(fill_byte));
        while offset < wire_bytes {
            // Convert each tail byte cursor to `i32` for Cranelift `store` offset encoding.
            let off_i32 = i32::try_from(offset)
                .map_err(|_| JitError::CompilationFailed("fill offset overflows i32".into()))?;
            bcx.ins()
                .store(unaligned_mem_flags(), byte_val, dst, off_i32);
            offset = offset.saturating_add(1);
        }
    }
    Ok(())
}

/// Dispatches execution of an optimized decoding operation.
///
/// Lowers a single [`OptimizedOp`] into Cranelift IR that reads from the wire buffer `src` and
/// writes into the host record buffer `dst`:
/// - `OptimizedOp::Scalar`: single scalar integer, float, or boolean field with endian conversion.
/// - `OptimizedOp::ChunkedBytes`: multi-byte raw copy (`String`, `HexBinary`, or odd-length field)
///   copied in unaligned word chunks from `src[wire_off..]` to `dst[dst_off..]`.
/// - `OptimizedOp::FusedBitfields`: consecutive sub-byte bitfields extracted from one word load.
/// - `OptimizedOp::ScalarArrayLoop`: counted loop decoding a uniform byte-aligned scalar array.
///
/// # Arguments
/// - `bcx`: Active Cranelift [`FunctionBuilder`].
/// - `ptr_type`: Target pointer IR type (`I32` or `I64`).
/// - `src`: Base pointer value of the input wire buffer.
/// - `dst`: Base pointer value of the output host record buffer.
/// - `op`: Optimization step produced by [`JitOptimizer`].
/// - `min_wire_bytes`: Wire span in bytes guaranteed available in `src` for this record/branch.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if a byte offset overflows `i32` or a sub-emitter fails.
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary simple types)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Arrays)
fn emit_decode_op(
    bcx: &mut FunctionBuilder,
    ptr_type: Type,
    src: Value,
    dst: Value,
    op: &OptimizedOp,
    min_wire_bytes: usize,
) -> JitResult<()> {
    match op {
        // Scalar integer, float, or boolean field decoded from wire `src` to host `dst`.
        OptimizedOp::Scalar(field) => {
            // `min_wire_bytes` lets the scalar decoder elide redundant per-field bounds checks.
            emit_decode_field(bcx, ptr_type, src, dst, field, min_wire_bytes)?;
        }
        // Contiguous byte sequence (`String`/`HexBinary`/non-word length): `src[wire_off] -> dst[dst_off]`.
        OptimizedOp::ChunkedBytes {
            wire_byte_offset,
            dst_byte_offset,
            length,
        } => {
            // Convert both 0-based byte offsets into Cranelift `i32` (`Offset32`) bounds.
            let wire_off = i32::try_from(*wire_byte_offset)
                .map_err(|_| JitError::CompilationFailed("wire offset overflows i32".into()))?;
            let dst_off = i32::try_from(*dst_byte_offset)
                .map_err(|_| JitError::CompilationFailed("dst offset overflows i32".into()))?;
            // Copy `length` bytes using 8/4/2/1-byte unaligned loads and stores.
            emit_chunked_copy(bcx, ptr_type, src, wire_off, dst, dst_off, *length)?;
        }
        // Fused sub-byte bitfield group loaded once from `start_byte` and unpacked into `dst`.
        OptimizedOp::FusedBitfields {
            start_byte,
            word_bytes,
            byte_order,
            fields,
        } => {
            // Unpack all bitfields within `[start_byte .. start_byte + word_bytes]` from a single word load.
            let group = FusedBitfieldGroup {
                start_byte: *start_byte,
                word_bytes: *word_bytes,
                byte_order: *byte_order,
                fields,
                min_wire_bytes,
            };
            emit_decode_fused_bitfields(bcx, src, dst, &group)?;
        }
        // Fixed-count byte-aligned scalar array decoded via a counted Cranelift loop.
        OptimizedOp::ScalarArrayLoop(arr) => {
            // Emits an indexed loop decoding `arr.count` uniform elements without IR unrolling.
            super::binary::emit_decode_array_loop(bcx, ptr_type, src, dst, arr)?;
        }
    }
    Ok(())
}

/// Dispatches execution of an optimized encoding operation.
///
/// Lowers a single [`OptimizedOp`] into Cranelift IR that reads from the host record buffer `src`
/// and writes into the binary wire buffer `dst`:
/// - `OptimizedOp::Scalar`: single scalar integer, float, or boolean field with endian conversion.
/// - `OptimizedOp::ChunkedBytes`: multi-byte raw copy from `src[dst_off..]` (host record slot)
///   to `dst[wire_off..]` (wire buffer slot). Note the reversed source/destination offsets relative
///   to `emit_decode_op`.
/// - `OptimizedOp::FusedBitfields`: consecutive sub-byte bitfields packed into a single word store.
/// - `OptimizedOp::ScalarArrayLoop`: counted loop encoding a uniform byte-aligned scalar array.
///
/// # Arguments
/// - `bcx`: Active Cranelift [`FunctionBuilder`].
/// - `ptr_type`: Target pointer IR type (`I32` or `I64`).
/// - `src`: Base pointer value of the input host record buffer.
/// - `dst`: Base pointer value of the output wire buffer.
/// - `op`: Optimization step produced by [`JitOptimizer`].
/// - `min_wire_bytes`: Wire span in bytes guaranteed available in `dst` for this record/branch.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if a byte offset overflows `i32` or a sub-emitter fails.
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary simple types)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Arrays)
fn emit_encode_op(
    bcx: &mut FunctionBuilder,
    ptr_type: Type,
    src: Value,
    dst: Value,
    op: &OptimizedOp,
    min_wire_bytes: usize,
) -> JitResult<()> {
    match op {
        // Scalar integer, float, or boolean field encoded from host `src` to wire `dst`.
        OptimizedOp::Scalar(field) => {
            // `min_wire_bytes` establishes the validated wire span available for scalar stores.
            emit_encode_field(bcx, ptr_type, src, dst, field, min_wire_bytes)?;
        }
        // Contiguous byte sequence: copy from host slot `src[dst_off]` to wire slot `dst[wire_off]`.
        OptimizedOp::ChunkedBytes {
            wire_byte_offset,
            dst_byte_offset,
            length,
        } => {
            // Convert both 0-based byte offsets into Cranelift `i32` (`Offset32`) bounds.
            let wire_off = i32::try_from(*wire_byte_offset)
                .map_err(|_| JitError::CompilationFailed("wire offset overflows i32".into()))?;
            let dst_off = i32::try_from(*dst_byte_offset)
                .map_err(|_| JitError::CompilationFailed("dst offset overflows i32".into()))?;
            // Source is host record (`src + dst_off`) and destination is wire buffer (`dst + wire_off`).
            emit_chunked_copy(bcx, ptr_type, src, dst_off, dst, wire_off, *length)?;
        }
        // Fused sub-byte bitfield group packed in registers and stored once to `dst[start_byte..]`.
        OptimizedOp::FusedBitfields {
            start_byte,
            word_bytes,
            byte_order,
            fields,
        } => {
            // Combine all sub-byte bitfields into one register word and store at `dst[start_byte]`.
            let group = FusedBitfieldGroup {
                start_byte: *start_byte,
                word_bytes: *word_bytes,
                byte_order: *byte_order,
                fields,
                min_wire_bytes,
            };
            emit_encode_fused_bitfields(bcx, src, dst, &group)?;
        }
        // Fixed-count byte-aligned scalar array encoded via a counted Cranelift loop.
        OptimizedOp::ScalarArrayLoop(arr) => {
            // Emits an indexed loop encoding `arr.count` uniform elements from `src` to `dst`.
            super::binary::emit_encode_array_loop(bcx, ptr_type, src, dst, arr)?;
        }
    }
    Ok(())
}

/// Unit tests for JIT structure signature construction and ABI invariants.
///
/// Exercises `build_codec_signature_for_ptr` across supported target pointer widths.
#[cfg(test)]
mod tests {
    use super::*;
    use cranelift::codegen::isa::CallConv;

    /// Verifies that `build_codec_signature_for_ptr` encodes all four ABI arguments (`src`,
    /// `src_len`, `dst`, `dst_len`) with `ptr_ty` (matching both 32-bit and 64-bit pointer widths)
    /// and configures a single `I64` status/byte-count return value.
    #[test]
    fn test_codec_signature_uses_pointer_width_for_usize_len_params() {
        // Arrange: exercise both 32-bit (`I32`) and 64-bit (`I64`) target pointer widths.
        for ptr_ty in [types::I32, types::I64] {
            // Act: construct the SystemV C-ABI signature for `ptr_ty`.
            let sig = build_codec_signature_for_ptr(ptr_ty, CallConv::SystemV);
            // Assert: all 4 parameters (`*const u8`, `usize`, `*mut u8`, `usize`) match `ptr_ty`.
            assert_eq!(sig.params.len(), 4);
            for param in &sig.params {
                assert_eq!(param.value_type, ptr_ty);
            }
            // Assert: exactly 1 return value of type `I64` carries byte count or error sentinel.
            assert_eq!(sig.returns.len(), 1);
            assert_eq!(sig.returns.first().map(|r| r.value_type), Some(types::I64));
        }
    }
}
