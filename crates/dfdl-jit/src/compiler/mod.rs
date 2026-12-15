//! Cranelift machine code emitter for DFDL binary layouts.
//!
//! Generates native machine code for decoding (wire to host record) and encoding
//! (host record to wire) structured binary messages at near-native throughput.
//!
//! Normative reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168).

use cranelift::codegen::ir::MachMemFlags;
use cranelift_jit::JITModule;

use crate::error::{JitError, JitResult};
use crate::layout::{JitFieldMeta, JitRecordLayout};
use crate::optimizer::JitOptimizationLevel;

/// Sentinel error base returned by JIT decode/encode on unknown choice tag or discriminant.
/// Offset below `-1` (`BufferTooShort`) and `-2` (`DestinationTooSmall`) so tag `0`/`1`/`2` never collide.
pub(super) const UNKNOWN_BRANCH_ERR_BASE: i64 = -1000;

/// Unaligned Cranelift memory flags for raw byte slice buffers.
#[inline]
pub(super) fn unaligned_mem_flags() -> MachMemFlags {
    MachMemFlags::new()
}

mod private {
    pub trait Sealed {}
    impl Sealed for u8 {}
    impl Sealed for i8 {}
    impl Sealed for u16 {}
    impl Sealed for i16 {}
    impl Sealed for u32 {}
    impl Sealed for i32 {}
    impl Sealed for u64 {}
    impl Sealed for i64 {}
    impl Sealed for f32 {}
    impl Sealed for f64 {}
}

/// Sealed trait restricting JIT scalar accessors to primitive integer and float types
/// without validity-invariant bit-pattern hazards.
pub trait JitScalar: private::Sealed + Copy {}
impl JitScalar for u8 {}
impl JitScalar for i8 {}
impl JitScalar for u16 {}
impl JitScalar for i16 {}
impl JitScalar for u32 {}
impl JitScalar for i32 {}
impl JitScalar for u64 {}
impl JitScalar for i64 {}
impl JitScalar for f32 {}
impl JitScalar for f64 {}

/// Function pointer ABI shared by JIT-compiled record decoders and encoders.
pub(super) type JitCodecFn = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64;

/// Compiled JIT decoder executing native machine code.
pub struct JitDecoder {
    /// Cranelift JIT module managing executable memory.
    pub(super) _module: JITModule,
    /// Function pointer to the compiled native decode function.
    pub(super) decode_fn: JitCodecFn,
    /// Schema record layout metadata.
    pub(super) layout: JitRecordLayout,
    /// Raw emitted native machine code bytes.
    pub(super) raw_code: Vec<u8>,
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
            let expected = self.expected_short_wire_bytes(src);
            Err(JitError::BufferTooShort {
                expected,
                actual: src.len(),
            })
        } else if ret == -2 {
            Err(JitError::DestinationTooSmall {
                required: self.layout.record_size,
                actual: dst.len(),
            })
        } else if ret <= UNKNOWN_BRANCH_ERR_BASE {
            Err(JitError::UnknownBranch {
                tag: UNKNOWN_BRANCH_ERR_BASE.saturating_sub(ret) as u64,
            })
        } else {
            Err(JitError::UnknownBranch {
                tag: ret.unsigned_abs(),
            })
        }
    }

    fn expected_short_wire_bytes(&self, src: &[u8]) -> usize {
        if let Some(first_branch) = self.layout.choice_branches.first() {
            let tag_offset = first_branch.tag_bit_offset / 8;
            if let Some(&tag) = src.get(tag_offset) {
                let tag_u64 = u64::from(tag);
                if let Some(matched) = self
                    .layout
                    .choice_branches
                    .iter()
                    .find(|b| b.tag_value == tag_u64)
                {
                    return matched.min_wire_bytes;
                }
            }
            return self
                .layout
                .min_wire_bytes
                .max(tag_offset.saturating_add(1));
        }
        self.layout.min_wire_bytes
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

    /// Returns the underlying [`JitRecordLayout`].
    #[must_use]
    pub const fn layout(&self) -> &JitRecordLayout {
        &self.layout
    }

    /// Returns the list of parsed fields and their metadata.
    #[must_use]
    pub fn fields(&self) -> &[JitFieldMeta] {
        &self.layout.fields
    }

    /// Returns the list of fixed-count arrays and their metadata.
    #[must_use]
    pub fn arrays(&self) -> &[crate::layout::JitArrayMeta] {
        &self.layout.arrays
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

    fn find_active_field(&self, dst: &[u8], field_name: &str) -> Option<&JitFieldMeta> {
        if let Some(f) = self.layout.fields.iter().find(|f| f.name == field_name) {
            return Some(f);
        }
        let disc = self.get_discriminant(dst)?;
        let branch = self
            .layout
            .choice_branches
            .iter()
            .find(|b| b.discriminant == disc)?;
        branch.fields.iter().find(|f| f.name == field_name)
    }

    /// Retrieves a typed scalar value from the decoded destination buffer by field name.
    ///
    /// Uses unaligned loads because host byte slice buffers only guarantee 1-byte alignment,
    /// and restricts `T` to primitive [`JitScalar`] types without invalid bit patterns.
    #[must_use]
    pub fn get_value<T: JitScalar>(&self, dst: &[u8], field_name: &str) -> Option<T> {
        let field = self.find_active_field(dst, field_name)?;
        if core::mem::size_of::<T>() != field.dst_size {
            return None;
        }
        let end = field.dst_offset.checked_add(field.dst_size)?;
        let _ = dst.get(field.dst_offset..end)?;
        // Safety: `end <= dst.len()`, `size_of::<T>() == field.dst_size`, and `T: JitScalar` accepts any bit pattern.
        let ptr = unsafe { dst.as_ptr().add(field.dst_offset).cast::<T>() };
        Some(unsafe { core::ptr::read_unaligned(ptr) })
    }

    /// Retrieves a typed scalar value from a fixed-count decoded array element by name and index.
    #[must_use]
    pub fn get_array_value<T: JitScalar>(
        &self,
        dst: &[u8],
        array_name: &str,
        index: usize,
    ) -> Option<T> {
        let arr = if let Some(a) = self.layout.arrays.iter().find(|a| a.name == array_name) {
            a
        } else {
            let disc = self.get_discriminant(dst)?;
            let branch = self
                .layout
                .choice_branches
                .iter()
                .find(|b| b.discriminant == disc)?;
            branch.arrays.iter().find(|a| a.name == array_name)?
        };
        if index >= arr.count || core::mem::size_of::<T>() != arr.dst_elem_stride {
            return None;
        }
        let off = arr
            .dst_base_offset
            .checked_add(index.checked_mul(arr.dst_elem_stride)?)?;
        let end = off.checked_add(arr.dst_elem_stride)?;
        let _ = dst.get(off..end)?;
        // Safety: `end <= dst.len()`, `size_of::<T>() == arr.dst_elem_stride`, and `T: JitScalar` accepts any bit pattern.
        let ptr = unsafe { dst.as_ptr().add(off).cast::<T>() };
        Some(unsafe { core::ptr::read_unaligned(ptr) })
    }

    /// Retrieves the fixed element count of a decoded array by name.
    #[must_use]
    pub fn get_array_len(&self, dst: &[u8], array_name: &str) -> Option<usize> {
        if let Some(a) = self.layout.arrays.iter().find(|a| a.name == array_name) {
            return Some(a.count);
        }
        let disc = self.get_discriminant(dst)?;
        let branch = self
            .layout
            .choice_branches
            .iter()
            .find(|b| b.discriminant == disc)?;
        branch
            .arrays
            .iter()
            .find(|a| a.name == array_name)
            .map(|a| a.count)
    }

    /// Retrieves a byte slice (e.g. string or raw byte array) from the decoded destination buffer.
    #[must_use]
    pub fn get_bytes<'a>(&self, dst: &'a [u8], field_name: &str) -> Option<&'a [u8]> {
        let field = self.find_active_field(dst, field_name)?;
        let end = field.dst_offset.checked_add(field.dst_size)?;
        dst.get(field.dst_offset..end)
    }
}

/// Compiled JIT encoder executing native machine code.
pub struct JitEncoder {
    /// Cranelift JIT module managing executable memory.
    pub(super) _module: JITModule,
    /// Function pointer to the compiled native encode function.
    pub(super) encode_fn: JitCodecFn,
    /// Schema record layout metadata.
    pub(super) layout: JitRecordLayout,
    /// Raw emitted native machine code bytes.
    pub(super) raw_code: Vec<u8>,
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
            let required = self.required_small_wire_bytes(src);
            Err(JitError::DestinationTooSmall {
                required,
                actual: dst.len(),
            })
        } else if ret <= UNKNOWN_BRANCH_ERR_BASE {
            Err(JitError::UnknownBranch {
                tag: UNKNOWN_BRANCH_ERR_BASE.saturating_sub(ret) as u64,
            })
        } else {
            Err(JitError::UnknownBranch {
                tag: ret.unsigned_abs(),
            })
        }
    }

    fn required_small_wire_bytes(&self, src: &[u8]) -> usize {
        if !self.layout.choice_branches.is_empty() {
            if let Some(slice) = src.get(..4) {
                if let (Some(&b0), Some(&b1), Some(&b2), Some(&b3)) =
                    (slice.first(), slice.get(1), slice.get(2), slice.get(3))
                {
                    let disc = u32::from_ne_bytes([b0, b1, b2, b3]);
                    if let Some(matched) = self
                        .layout
                        .choice_branches
                        .iter()
                        .find(|b| b.discriminant == disc)
                    {
                        return matched.min_wire_bytes;
                    }
                }
            }
        }
        self.layout.min_wire_bytes
    }

    fn find_writable_field(&self, dst: &[u8], field_name: &str) -> Option<&JitFieldMeta> {
        if let Some(f) = self.layout.fields.iter().find(|f| f.name == field_name) {
            return Some(f);
        }
        if !self.layout.choice_branches.is_empty() {
            if let Some(slice) = dst.get(..4) {
                if let (Some(&b0), Some(&b1), Some(&b2), Some(&b3)) =
                    (slice.first(), slice.get(1), slice.get(2), slice.get(3))
                {
                    let disc = u32::from_ne_bytes([b0, b1, b2, b3]);
                    if let Some(branch) = self
                        .layout
                        .choice_branches
                        .iter()
                        .find(|b| b.discriminant == disc)
                    {
                        if let Some(f) = branch.fields.iter().find(|f| f.name == field_name) {
                            return Some(f);
                        }
                    }
                }
            }
        }
        self.layout
            .choice_branches
            .iter()
            .flat_map(|b| &b.fields)
            .find(|f| f.name == field_name)
    }

    /// Sets a typed scalar value into the host record buffer by field name.
    ///
    /// Returns `true` if field was found and value was successfully written.
    pub fn set_value<T: JitScalar>(&self, dst: &mut [u8], field_name: &str, val: T) -> bool {
        let field = self.find_writable_field(dst, field_name);
        if let Some(field) = field {
            if core::mem::size_of::<T>() != field.dst_size {
                return false;
            }
            if let Some(end) = field.dst_offset.checked_add(field.dst_size) {
                if dst.len() >= end {
                    // Safety: `end <= dst.len()`, `size_of::<T>() == field.dst_size`, and `write_unaligned` handles arbitrary alignment.
                    let ptr = unsafe { dst.as_mut_ptr().add(field.dst_offset).cast::<T>() };
                    unsafe { core::ptr::write_unaligned(ptr, val) };
                    return true;
                }
            }
        }
        false
    }

    /// Sets a typed scalar element into a fixed-count host array by array name and index.
    pub fn set_array_value<T: JitScalar>(
        &self,
        dst: &mut [u8],
        array_name: &str,
        index: usize,
        val: T,
    ) -> bool {
        let mut found = self.layout.arrays.iter().find(|a| a.name == array_name);
        if found.is_none() && !self.layout.choice_branches.is_empty() {
            if let Some(slice) = dst.get(..4) {
                if let (Some(&b0), Some(&b1), Some(&b2), Some(&b3)) =
                    (slice.first(), slice.get(1), slice.get(2), slice.get(3))
                {
                    let disc = u32::from_ne_bytes([b0, b1, b2, b3]);
                    if let Some(branch) = self
                        .layout
                        .choice_branches
                        .iter()
                        .find(|b| b.discriminant == disc)
                    {
                        found = branch.arrays.iter().find(|a| a.name == array_name);
                    }
                }
            }
        }
        if found.is_none() {
            found = self
                .layout
                .choice_branches
                .iter()
                .flat_map(|b| &b.arrays)
                .find(|a| a.name == array_name);
        }
        let Some(arr) = found else {
            return false;
        };
        if index >= arr.count || core::mem::size_of::<T>() != arr.dst_elem_stride {
            return false;
        }
        let Some(stride_off) = index.checked_mul(arr.dst_elem_stride) else {
            return false;
        };
        let Some(off) = arr.dst_base_offset.checked_add(stride_off) else {
            return false;
        };
        let Some(end) = off.checked_add(arr.dst_elem_stride) else {
            return false;
        };
        if dst.len() < end {
            return false;
        }
        // Safety: `end <= dst.len()`, `size_of::<T>() == arr.dst_elem_stride`, and `write_unaligned` handles alignment.
        let ptr = unsafe { dst.as_mut_ptr().add(off).cast::<T>() };
        unsafe { core::ptr::write_unaligned(ptr, val) };
        true
    }

    /// Sets raw bytes (e.g. fixed byte array or string) into the host record buffer by field name.
    ///
    /// Returns `true` if field was found and bytes were successfully copied.
    pub fn set_bytes(&self, dst: &mut [u8], field_name: &str, bytes: &[u8]) -> bool {
        let field = self.find_writable_field(dst, field_name);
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

    /// Returns the underlying [`JitRecordLayout`].
    #[must_use]
    pub const fn layout(&self) -> &JitRecordLayout {
        &self.layout
    }

    /// Returns the list of fields and their metadata.
    #[must_use]
    pub fn fields(&self) -> &[JitFieldMeta] {
        &self.layout.fields
    }

    /// Returns the list of fixed-count arrays and their metadata.
    #[must_use]
    pub fn arrays(&self) -> &[crate::layout::JitArrayMeta] {
        &self.layout.arrays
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


mod binary;
mod structure;
mod text;

pub use structure::{compile_encoder_with_options, compile_record_with_options};

/// Compiles a [`JitRecordLayout`] into an executable [`JitEncoder`] with aggressive optimizations.
///
/// # Errors
/// Returns [`JitError::CompilationFailed`] if Cranelift fails to generate machine code.
pub fn compile_encoder(layout: JitRecordLayout) -> JitResult<JitEncoder> {
    compile_encoder_with_options(layout, JitOptimizationLevel::Aggressive)
}
