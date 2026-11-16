//! Cranelift machine code emitter for DFDL binary layouts.

use cranelift::codegen::ir::MachMemFlags;
use cranelift::prelude::*;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::error::{JitError, JitResult};
use crate::layout::{JitFieldMeta, JitRecordLayout};
use dfdl_core::io::traits::ByteOrder;

/// Compiled JIT decoder executing native machine code.
pub struct JitDecoder {
    /// Cranelift JIT module managing executable memory.
    _module: JITModule,
    /// Function pointer to the compiled native decode function.
    decode_fn: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64,
    /// Schema record layout metadata.
    layout: JitRecordLayout,
}

// Safety: The JIT-compiled machine code is immutable and self-contained in allocated executable memory.
unsafe impl Send for JitDecoder {}
unsafe impl Sync for JitDecoder {}

impl JitDecoder {
    /// Decodes a binary wire buffer into a destination record buffer at native speed.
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

/// Compiles a [`JitRecordLayout`] into an executable [`JitDecoder`].
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_record(layout: JitRecordLayout) -> JitResult<JitDecoder> {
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
        let min_src = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
        let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
        bcx.ins().brif(is_short, fail_short_block, &[], check_dst_block, &[]);

        bcx.switch_to_block(check_dst_block);
        let min_dst = bcx.ins().iconst(types::I64, layout.record_size as i64);
        let is_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, min_dst);
        bcx.ins().brif(is_small, fail_small_block, &[], decode_body_block, &[]);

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

                for field in &branch.fields {
                    emit_decode_field(&mut bcx, src, dst, field);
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
            // 2. Decode flat fields
            for field in &layout.fields {
                emit_decode_field(&mut bcx, src, dst, field);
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
    })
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
                if field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little") {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, dst_offset);
            }
            4 => {
                let mut val = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, byte_offset);
                if field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little") {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, dst_offset);
            }
            8 => {
                let mut val = bcx.ins().load(types::I64, MachMemFlags::trusted(), src, byte_offset);
                if field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little") {
                    val = bcx.ins().bswap(val);
                }
                bcx.ins().store(MachMemFlags::trusted(), val, dst, dst_offset);
            }
            other => {
                // Fixed byte array / string copy (up to 32 bytes)
                for i in 0..other {
                    let b = bcx.ins().load(
                        types::I8,
                        MachMemFlags::trusted(),
                        src,
                        byte_offset.saturating_add(i as i32),
                    );
                    bcx.ins().store(
                        MachMemFlags::trusted(),
                        b,
                        dst,
                        dst_offset.saturating_add(i as i32),
                    );
                }
            }
        }
    } else {
        // Sub-byte bitfield extraction
        let start_byte = (wire_bit_offset / 8) as i32;
        let bit_in_byte = (wire_bit_offset % 8) as u32;
        let dst_offset = field.dst_offset as i32;

        if wire_bit_length <= 32 {
            // Load 32-bit word enclosing the bitfield
            let mut word = bcx.ins().load(types::I32, MachMemFlags::trusted(), src, start_byte);
            if field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little") {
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
            if field.byte_order == ByteOrder::BigEndian && cfg!(target_endian = "little") {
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
