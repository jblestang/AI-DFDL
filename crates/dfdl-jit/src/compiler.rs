//! Cranelift machine code emitter for DFDL binary layouts.
//!
//! Generates native machine code for decoding (wire to host record) and encoding
//! (host record to wire) structured binary messages at near-native throughput.

use cranelift::codegen::ir::MachMemFlags;
use cranelift::prelude::*;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::error::{JitError, JitResult};
use crate::layout::{JitFieldMeta, JitRecordLayout};
use crate::optimizer::{JitOptimizationLevel, JitOptimizer, OptimizedOp};
use dfdl_core::io::traits::ByteOrder;

/// Compiled JIT decoder executing native machine code.
pub struct JitDecoder {
    /// Cranelift JIT module managing executable memory.
    _module: JITModule,
    /// Function pointer to the compiled native decode function.
    decode_fn: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64,
    /// Schema record layout metadata.
    layout: JitRecordLayout,
    /// Raw emitted native machine code bytes.
    raw_code: Vec<u8>,
}

// Safety: The JIT-compiled machine code is immutable and self-contained in allocated executable memory.
unsafe impl Send for JitDecoder {}
unsafe impl Sync for JitDecoder {}

impl JitDecoder {
    /// Decodes a binary wire buffer into a destination record buffer at native speed.
    ///
    /// # Parameters
    /// - `src`: Input binary wire buffer.
    /// - `dst`: Destination host record buffer to unpack into.
    ///
    /// # Errors
    /// Returns [`JitError::BufferTooShort`] if input slice is smaller than `min_wire_bytes`.
    /// Returns [`JitError::DestinationTooSmall`] if output slice is smaller than `record_size`.
    pub fn decode(&self, src: &[u8], dst: &mut [u8]) -> JitResult<usize> {
        if src.len() < self.layout.min_wire_bytes {
            return Err(JitError::BufferTooShort {
                expected: self.layout.min_wire_bytes,
                actual: src.len(),
            });
        }
        if dst.len() < self.layout.record_size {
            return Err(JitError::DestinationTooSmall {
                required: self.layout.record_size,
                actual: dst.len(),
            });
        }

        let ret = unsafe {
            (self.decode_fn)(
                src.as_ptr(),
                src.len(),
                dst.as_mut_ptr(),
                dst.len(),
            )
        };

        if ret >= 0 {
            Ok(ret as usize)
        } else if ret == -1 {
            Err(JitError::BufferTooShort {
                expected: self.layout.min_wire_bytes,
                actual: src.len(),
            })
        } else if ret == -2 {
            Err(JitError::DestinationTooSmall {
                required: self.layout.record_size,
                actual: dst.len(),
            })
        } else {
            Err(JitError::UnknownBranch {
                tag: ret.unsigned_abs(),
            })
        }
    }

    /// Returns the raw compiled machine code bytes.
    #[must_use]
    pub fn machine_code(&self) -> &[u8] {
        &self.raw_code
    }

    /// Returns the required byte size of the destination output buffer.
    #[must_use]
    pub const fn record_size(&self) -> usize {
        self.layout.record_size
    }

    /// Returns the minimum wire bytes required from the input buffer.
    #[must_use]
    pub const fn min_wire_bytes(&self) -> usize {
        self.layout.min_wire_bytes
    }

    /// Returns the maximum wire bytes across all branches.
    #[must_use]
    pub fn max_wire_bytes(&self) -> usize {
        self.layout.max_wire_bytes()
    }

    /// Returns the list of parsed fields and their metadata.
    #[must_use]
    pub fn fields(&self) -> &[JitFieldMeta] {
        &self.layout.fields
    }

    /// Returns the choice branches if the record layout contains a choice.
    #[must_use]
    pub fn choice_branches(&self) -> &[crate::layout::JitBranchLayout] {
        &self.layout.choice_branches
    }

    /// Returns the choice branch discriminant stored at `dst[0..4]`.
    #[must_use]
    pub fn get_discriminant(&self, dst: &[u8]) -> Option<u32> {
        if self.layout.choice_branches.is_empty() {
            return None;
        }
        let slice = dst.get(..4)?;
        let bytes: [u8; 4] = [
            *slice.first()?,
            *slice.get(1)?,
            *slice.get(2)?,
            *slice.get(3)?,
        ];
        Some(u32::from_ne_bytes(bytes))
    }

    /// Retrieves a typed scalar value from the decoded destination buffer by field name.
    #[must_use]
    pub fn get_value<T: Copy>(&self, dst: &[u8], field_name: &str) -> Option<T> {
        let field = self
            .layout
            .fields
            .iter()
            .chain(self.layout.choice_branches.iter().flat_map(|b| &b.fields))
            .find(|f| f.name == field_name)?;
        if core::mem::size_of::<T>() != field.dst_size {
            return None;
        }
        let end = field.dst_offset.checked_add(field.dst_size)?;
        let _ = dst.get(field.dst_offset..end)?;
        let ptr = unsafe { dst.as_ptr().add(field.dst_offset).cast::<T>() };
        Some(unsafe { *ptr })
    }

    /// Retrieves a byte slice (e.g. string or raw byte array) from the decoded destination buffer.
    #[must_use]
    pub fn get_bytes<'a>(&self, dst: &'a [u8], field_name: &str) -> Option<&'a [u8]> {
        let field = self
            .layout
            .fields
            .iter()
            .chain(self.layout.choice_branches.iter().flat_map(|b| &b.fields))
            .find(|f| f.name == field_name)?;
        let end = field.dst_offset.checked_add(field.dst_size)?;
        dst.get(field.dst_offset..end)
    }
}

/// Compiled JIT encoder executing native machine code.
pub struct JitEncoder {
    /// Cranelift JIT module managing executable memory.
    _module: JITModule,
    /// Function pointer to the compiled native encode function.
    encode_fn: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64,
    /// Schema record layout metadata.
    layout: JitRecordLayout,
    /// Raw emitted native machine code bytes.
    raw_code: Vec<u8>,
}

// Safety: The JIT-compiled machine code is immutable and self-contained in allocated executable memory.
unsafe impl Send for JitEncoder {}
unsafe impl Sync for JitEncoder {}

impl JitEncoder {
    /// Encodes a host record buffer into a destination binary wire buffer at native speed.
    ///
    /// # Parameters
    /// - `src`: Input host record buffer populated with message data.
    /// - `dst`: Destination wire buffer to write the serialized binary into.
    ///
    /// # Errors
    /// Returns [`JitError::BufferTooShort`] if input slice is smaller than `record_size`.
    /// Returns [`JitError::DestinationTooSmall`] if output slice is smaller than `min_wire_bytes`.
    pub fn encode(&self, src: &[u8], dst: &mut [u8]) -> JitResult<usize> {
        if src.len() < self.layout.record_size {
            return Err(JitError::BufferTooShort {
                expected: self.layout.record_size,
                actual: src.len(),
            });
        }
        if dst.len() < self.layout.min_wire_bytes {
            return Err(JitError::DestinationTooSmall {
                required: self.layout.min_wire_bytes,
                actual: dst.len(),
            });
        }

        let ret = unsafe {
            (self.encode_fn)(
                src.as_ptr(),
                src.len(),
                dst.as_mut_ptr(),
                dst.len(),
            )
        };

        if ret >= 0 {
            Ok(ret as usize)
        } else if ret == -1 {
            Err(JitError::BufferTooShort {
                expected: self.layout.record_size,
                actual: src.len(),
            })
        } else if ret == -2 {
            Err(JitError::DestinationTooSmall {
                required: self.layout.min_wire_bytes,
                actual: dst.len(),
            })
        } else {
            Err(JitError::UnknownBranch {
                tag: ret.unsigned_abs(),
            })
        }
    }

    /// Sets a typed scalar value into the host record buffer by field name.
    ///
    /// Returns `true` if field was found and value was successfully set.
    pub fn set_value<T: Copy>(&self, dst: &mut [u8], field_name: &str, val: T) -> bool {
        let field = self
            .layout
            .fields
            .iter()
            .chain(self.layout.choice_branches.iter().flat_map(|b| &b.fields))
            .find(|f| f.name == field_name);
        if let Some(field) = field {
            if core::mem::size_of::<T>() != field.dst_size {
                return false;
            }
            if let Some(end) = field.dst_offset.checked_add(field.dst_size) {
                if dst.len() >= end {
                    let ptr = unsafe { dst.as_mut_ptr().add(field.dst_offset).cast::<T>() };
                    unsafe { *ptr = val };
                    return true;
                }
            }
        }
        false
    }

    /// Sets raw bytes (e.g. fixed byte array or string) into the host record buffer by field name.
    ///
    /// Returns `true` if field was found and bytes were successfully copied.
    pub fn set_bytes(&self, dst: &mut [u8], field_name: &str, bytes: &[u8]) -> bool {
        let field = self
            .layout
            .fields
            .iter()
            .chain(self.layout.choice_branches.iter().flat_map(|b| &b.fields))
            .find(|f| f.name == field_name);
        if let Some(field) = field {
            if bytes.len() != field.dst_size {
                return false;
            }
            if let Some(end) = field.dst_offset.checked_add(field.dst_size) {
                if let Some(slice) = dst.get_mut(field.dst_offset..end) {
                    slice.copy_from_slice(bytes);
                    return true;
                }
            }
        }
        false
    }

    /// Sets the choice branch discriminant at `dst[0..4]`.
    pub fn set_discriminant(&self, dst: &mut [u8], discriminant: u32) -> bool {
        if let Some(target) = dst.get_mut(0..4) {
            target.copy_from_slice(&discriminant.to_ne_bytes());
            true
        } else {
            false
        }
    }

    /// Returns the raw compiled machine code bytes.
    #[must_use]
    pub fn machine_code(&self) -> &[u8] {
        &self.raw_code
    }

    /// Returns the required byte size of the source host record buffer.
    #[must_use]
    pub const fn record_size(&self) -> usize {
        self.layout.record_size
    }

    /// Returns the minimum wire bytes required for the destination output buffer.
    #[must_use]
    pub const fn min_wire_bytes(&self) -> usize {
        self.layout.min_wire_bytes
    }

    /// Returns the maximum wire bytes across all branches.
    #[must_use]
    pub fn max_wire_bytes(&self) -> usize {
        self.layout.max_wire_bytes()
    }

    /// Returns the list of fields and their metadata.
    #[must_use]
    pub fn fields(&self) -> &[JitFieldMeta] {
        &self.layout.fields
    }

    /// Returns the choice branches if the record layout contains a choice.
    #[must_use]
    pub fn choice_branches(&self) -> &[crate::layout::JitBranchLayout] {
        &self.layout.choice_branches
    }
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitDecoder`] with aggressive optimizations.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_record(layout: JitRecordLayout) -> JitResult<JitDecoder> {
    compile_record_with_options(layout, JitOptimizationLevel::Aggressive)
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitDecoder`] with specified optimization level.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_record_with_options(
    layout: JitRecordLayout,
    opt_level: JitOptimizationLevel,
) -> JitResult<JitDecoder> {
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

    // Signature: fn(src: *const u8, src_len: usize, dst: *mut u8, dst_len: usize) -> i64
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I64));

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
            let min_src = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
            let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
            bcx.ins().brif(is_short, fail_short_block, &[], check_dst_block, &[]);

            bcx.switch_to_block(check_dst_block);
            let min_dst = bcx.ins().iconst(types::I64, layout.record_size as i64);
            let is_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, min_dst);
            bcx.ins().brif(is_small, fail_small_block, &[], decode_body_block, &[]);
        }

        bcx.switch_to_block(decode_body_block);
        if !layout.choice_branches.is_empty() {
            let tag_offset = match layout.choice_branches.first() {
                Some(b) => (b.tag_bit_offset / 8) as i32,
                None => 0,
            };
            let tag = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, tag_offset);

            let fail_tag_block = bcx.create_block();
            let mut next_check_block = bcx.create_block();
            bcx.ins().jump(next_check_block, &[]);

            for branch in &layout.choice_branches {
                bcx.switch_to_block(next_check_block);
                let branch_body = bcx.create_block();
                let after_branch = bcx.create_block();

                let tag_target = bcx.ins().iconst(types::I8, branch.tag_value as i64);
                let matches = bcx.ins().icmp(IntCC::Equal, tag, tag_target);
                bcx.ins().brif(matches, branch_body, &[], after_branch, &[]);

                bcx.switch_to_block(branch_body);

                // Store discriminant tag at dst[0..4]
                let disc = bcx.ins().iconst(types::I32, branch.discriminant as i64);
                bcx.ins().store(MachMemFlags::trusted(), disc, dst, 0);

                let plan = JitOptimizer::optimize_fields(
                    &branch.fields,
                    branch.min_wire_bytes,
                    layout.record_size,
                    opt_level,
                );
                for op in &plan.ops {
                    emit_decode_op(&mut bcx, src, dst, op);
                }
                let branch_consumed = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
                bcx.ins().return_(&[branch_consumed]);

                next_check_block = after_branch;
            }

            bcx.switch_to_block(next_check_block);
            bcx.ins().jump(fail_tag_block, &[]);

            bcx.switch_to_block(fail_tag_block);
            let tag_ext = bcx.ins().uextend(types::I64, tag);
            let tag_err = bcx.ins().ineg(tag_ext);
            bcx.ins().return_(&[tag_err]);
        } else {
            // Decode flat fields via optimizer plan
            let plan = JitOptimizer::optimize_fields(
                &layout.fields,
                layout.min_wire_bytes,
                layout.record_size,
                opt_level,
            );
            for op in &plan.ops {
                emit_decode_op(&mut bcx, src, dst, op);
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
    let decode_fn: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64 =
        unsafe { core::mem::transmute(code) };

    Ok(JitDecoder {
        _module: module,
        decode_fn,
        layout,
        raw_code,
    })
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitEncoder`] with aggressive optimizations.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_encoder(layout: JitRecordLayout) -> JitResult<JitEncoder> {
    compile_encoder_with_options(layout, JitOptimizationLevel::Aggressive)
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitEncoder`] with specified optimization level.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_encoder_with_options(
    layout: JitRecordLayout,
    opt_level: JitOptimizationLevel,
) -> JitResult<JitEncoder> {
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

    // Signature: fn(src: *const u8, src_len: usize, dst: *mut u8, dst_len: usize) -> i64
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I64));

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
            let min_src = bcx.ins().iconst(types::I64, layout.record_size as i64);
            let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
            bcx.ins().brif(is_short, fail_short_block, &[], check_dst_block, &[]);

            bcx.switch_to_block(check_dst_block);
            let min_dst = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
            let is_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, min_dst);
            bcx.ins().brif(is_small, fail_small_block, &[], encode_body_block, &[]);
        }

        bcx.switch_to_block(encode_body_block);
        if !layout.choice_branches.is_empty() {
            // Read discriminant from src[0..4]
            let disc = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, 0);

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
                let branch_min_dst = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
                let is_branch_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, branch_min_dst);
                let branch_encode_block = bcx.create_block();
                bcx.ins().brif(is_branch_small, fail_small_block, &[], branch_encode_block, &[]);

                bcx.switch_to_block(branch_encode_block);

                // Store tag byte to wire buffer dst
                let tag_offset = (branch.tag_bit_offset / 8) as i32;
                let tag_val = bcx.ins().iconst(types::I8, branch.tag_value as i64);
                bcx.ins().store(MachMemFlags::trusted(), tag_val, dst, tag_offset);

                let plan = JitOptimizer::optimize_fields(
                    &branch.fields,
                    branch.min_wire_bytes,
                    layout.record_size,
                    opt_level,
                );
                for op in &plan.ops {
                    emit_encode_op(&mut bcx, src, dst, op);
                }
                let branch_consumed = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
                bcx.ins().return_(&[branch_consumed]);

                next_check_block = after_branch;
            }

            bcx.switch_to_block(next_check_block);
            bcx.ins().jump(fail_tag_block, &[]);

            bcx.switch_to_block(fail_tag_block);
            let err_branch = bcx.ins().iconst(types::I64, -3);
            bcx.ins().return_(&[err_branch]);
        } else {
            // Encode flat fields via optimizer plan
            let plan = JitOptimizer::optimize_fields(
                &layout.fields,
                layout.min_wire_bytes,
                layout.record_size,
                opt_level,
            );
            for op in &plan.ops {
                emit_encode_op(&mut bcx, src, dst, op);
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
    let encode_fn: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64 =
        unsafe { core::mem::transmute(code) };

    Ok(JitEncoder {
        _module: module,
        encode_fn,
        layout,
        raw_code,
    })
}

/// Dispatches execution of an optimized decoding operation.
///
/// Handles scalar fields with endian conversion, chunked unaligned word copies,
/// or register-fused sub-byte bitfield groups according to the compiled plan.
fn emit_decode_op(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    op: &OptimizedOp,
) {
    match op {
        OptimizedOp::Scalar(field) => {
            emit_decode_field(bcx, src, dst, field);
        }
        OptimizedOp::ChunkedBytes {
            wire_byte_offset,
            dst_byte_offset,
            length,
        } => {
            emit_chunked_copy(
                bcx,
                src,
                *wire_byte_offset as i32,
                dst,
                *dst_byte_offset as i32,
                *length,
            );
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
            );
        }
    }
}

/// Dispatches execution of an optimized encoding operation.
///
/// Translates memory fields into the wire buffer by routing to scalar encoders,
/// chunked block copies, or fused bitfield register updates.
fn emit_encode_op(
    bcx: &mut FunctionBuilder,
    src: Value,
    dst: Value,
    op: &OptimizedOp,
) {
    match op {
        OptimizedOp::Scalar(field) => {
            emit_encode_field(bcx, src, dst, field);
        }
        OptimizedOp::ChunkedBytes {
            wire_byte_offset,
            dst_byte_offset,
            length,
        } => {
            emit_chunked_copy(
                bcx,
                src,
                *dst_byte_offset as i32,
                dst,
                *wire_byte_offset as i32,
                *length,
            );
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
            );
        }
    }
}

/// Emits fused sub-byte bitfield extraction from a single register load.
///
/// Loads the enclosing word (1, 2, 4, or 8 bytes) from the wire buffer into a CPU
/// register exactly once, applies endianness correction if necessary, and extracts
/// each constituent bitfield entirely within registers before storing each host field.
///
/// Eliminates redundant memory loads and register spills for consecutive bitfields.
fn emit_decode_fused_bitfields(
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
            let byte = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, start_offset);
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
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
                    }
                }
            }
        }
        2 => {
            let mut word = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, start_offset);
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
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
                    }
                }
            }
        }
        4 => {
            let mut word = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, start_offset);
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
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
                    }
                }
            }
        }
        _ => {
            let mut word = bcx.ins().load(types::I64, MachMemFlags::trusted(), src, start_offset);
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
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    2 => {
                        let v = bcx.ins().ireduce(types::I16, masked);
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    4 => {
                        let v = bcx.ins().ireduce(types::I32, masked);
                        bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                    }
                    _ => {
                        bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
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
fn emit_encode_fused_bitfields(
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
            let existing = bcx.ins().load(types::I8, MachMemFlags::trusted(), dst, start_offset);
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
                        let v = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    _ => bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset),
                };

                let mask_val = bcx.ins().iconst(types::I32, mask as i64);
                let masked = bcx.ins().band(raw_val, mask_val);
                let shift_val = bcx.ins().iconst(types::I32, shift as i64);
                let shifted = bcx.ins().ishl(masked, shift_val);
                acc = bcx.ins().bor(acc, shifted);
            }

            let final_b = bcx.ins().ireduce(types::I8, acc);
            bcx.ins().store(MachMemFlags::trusted(), final_b, dst, start_offset);
        }
        2 => {
            let mut existing = bcx.ins().load(types::I16, MachMemFlags::trusted(), dst, start_offset);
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
                        let v = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    _ => bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset),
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
            bcx.ins().store(MachMemFlags::trusted(), final_w, dst, start_offset);
        }
        4 => {
            let mut existing = bcx.ins().load(types::I32, MachMemFlags::trusted(), dst, start_offset);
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
                        let v = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I32, v)
                    }
                    _ => bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset),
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
            bcx.ins().store(MachMemFlags::trusted(), acc, dst, start_offset);
        }
        _ => {
            let mut existing = bcx.ins().load(types::I64, MachMemFlags::trusted(), dst, start_offset);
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
                        let v = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I64, v)
                    }
                    2 => {
                        let v = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I64, v)
                    }
                    4 => {
                        let v = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset);
                        bcx.ins().uextend(types::I64, v)
                    }
                    _ => bcx.ins().load(types::I64, MachMemFlags::trusted(), src, src_offset),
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
            bcx.ins().store(MachMemFlags::trusted(), acc, dst, start_offset);
        }
    }
}

fn emit_decode_field(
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
                let val = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, byte_offset);
                bcx.ins().store(MachMemFlags::trusted(), val, dst, dst_offset);
            }
            2 => {
                let mut val = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, dst_offset);
            }
            4 => {
                let mut val = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, dst_offset);
            }
            8 => {
                let mut val = bcx.ins().load(types::I64, MachMemFlags::trusted(), src, byte_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, dst_offset);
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
            let byte = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, start_byte);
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
                    bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                }
                2 => {
                    let v = bcx.ins().ireduce(types::I16, masked);
                    bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                }
                _ => {
                    bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
                }
            }
        } else if bit_in_byte.saturating_add(wire_bit_length as u32) <= 16 {
            let mut word = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, start_byte);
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
                    bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                }
                2 => {
                    let v = bcx.ins().ireduce(types::I16, masked);
                    bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                }
                _ => {
                    bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
                }
            }
        } else if wire_bit_length <= 32 {
            // Load 32-bit word enclosing the bitfield
            let mut word = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, start_byte);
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
                    bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                }
                2 => {
                    let v = bcx.ins().ireduce(types::I16, masked);
                    bcx.ins().store(MachMemFlags::trusted(), v, dst, dst_offset);
                }
                _ => {
                    bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
                }
            }
        } else {
            // 64-bit enclosing word
            let mut word = bcx.ins().load(types::I64, MachMemFlags::trusted(), src, start_byte);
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
            bcx.ins().store(MachMemFlags::trusted(), masked, dst, dst_offset);
        }
    }
}

fn emit_encode_field(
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
                let val = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                bcx.ins().store(MachMemFlags::trusted(), val, dst, byte_offset);
            }
            2 => {
                let mut val = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, byte_offset);
            }
            4 => {
                let mut val = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, byte_offset);
            }
            8 => {
                let mut val = bcx.ins().load(types::I64, MachMemFlags::trusted(), src, src_offset);
                if needs_bswap {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, byte_offset);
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
            let existing = bcx.ins().load(types::I8, MachMemFlags::trusted(), dst, start_byte);
            let ext_existing = bcx.ins().uextend(types::I32, existing);
            let shift = 8u32.saturating_sub(bit_in_byte.saturating_add(wire_bit_length as u32));
            let mask = (1u32 << wire_bit_length).saturating_sub(1);
            let clear_mask = (!(mask << shift)) & 0xFF;
            let clear_val = bcx.ins().iconst(types::I32, clear_mask as i64);
            let cleared = bcx.ins().band(ext_existing, clear_val);

            let raw_val = match field.dst_size {
                1 => {
                    let v = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                2 => {
                    let v = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                _ => bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset),
            };

            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let combined = bcx.ins().bor(cleared, shifted);
            let final_b = bcx.ins().ireduce(types::I8, combined);
            bcx.ins().store(MachMemFlags::trusted(), final_b, dst, start_byte);
        } else if bit_in_byte.saturating_add(wire_bit_length as u32) <= 16 {
            let mut existing = bcx.ins().load(types::I16, MachMemFlags::trusted(), dst, start_byte);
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
                    let v = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                2 => {
                    let v = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                _ => bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset),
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
            bcx.ins().store(MachMemFlags::trusted(), final_w, dst, start_byte);
        } else if wire_bit_length <= 32 {
            let mut existing = bcx.ins().load(types::I32, MachMemFlags::trusted(), dst, start_byte);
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
                    let v = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                2 => {
                    let v = bcx.ins().load(types::I16, MachMemFlags::trusted(), src, src_offset);
                    bcx.ins().uextend(types::I32, v)
                }
                _ => bcx.ins().load(types::I32, MachMemFlags::trusted(), src, src_offset),
            };

            let mask_val = bcx.ins().iconst(types::I32, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I32, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins().store(MachMemFlags::trusted(), combined, dst, start_byte);
        } else {
            let mut existing = bcx.ins().load(types::I64, MachMemFlags::trusted(), dst, start_byte);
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

            let raw_val = bcx.ins().load(types::I64, MachMemFlags::trusted(), src, src_offset);
            let mask_val = bcx.ins().iconst(types::I64, mask as i64);
            let masked = bcx.ins().band(raw_val, mask_val);
            let shift_val = bcx.ins().iconst(types::I64, shift as i64);
            let shifted = bcx.ins().ishl(masked, shift_val);
            let mut combined = bcx.ins().bor(cleared, shifted);
            if needs_bswap {
                combined = bcx.ins().bswap(combined);
            }
            bcx.ins().store(MachMemFlags::trusted(), combined, dst, start_byte);
        }
    }
}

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
fn emit_chunked_copy(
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
            MachMemFlags::trusted(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            MachMemFlags::trusted(),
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
            MachMemFlags::trusted(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            MachMemFlags::trusted(),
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
            MachMemFlags::trusted(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            MachMemFlags::trusted(),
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
            MachMemFlags::trusted(),
            src,
            src_base.saturating_add(offset),
        );
        bcx.ins().store(
            MachMemFlags::trusted(),
            val,
            dst,
            dst_base.saturating_add(offset),
        );
    }
}
