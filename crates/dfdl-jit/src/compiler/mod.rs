//! Cranelift machine code emitter and runtime wrappers for DFDL binary layouts.
//!
//! This module serves as the root of the JIT compiler backend, bridging layout
//! planning (`crate::layout::JitRecordLayout`) with Cranelift code generation
//! and safe Rust runtime execution wrappers.
//!
//! # Architecture
//! - `structure`: Orchestrates Cranelift `JITModule` setup, C-ABI function signatures,
//!   bounds-check prologues, choice-branch jump tables, and optimizer passes.
//! - `binary`: Emits scalar and register-fused bitfield IR for integer, boolean,
//!   and IEEE-754 floating-point wire representations.
//! - `text`: Emits chunked unaligned copy loops and unrolled transfers for byte
//!   arrays, fixed strings, and `xs:hexBinary` fields.
//!
//! # Runtime ABI & Buffer Invariants
//! - Both [`JitDecoder`] and [`JitEncoder`] execute generated functions conforming
//!   to `JitCodecFn`: `extern "C" fn(src_ptr, src_len, dst_ptr, dst_len) -> i64`.
//! - Non-negative return values report the exact number of bytes consumed (decode)
//!   or emitted (encode) on the wire.
//! - Negative return values encode runtime errors: `-1` indicates an undersized
//!   input buffer, `-2` indicates an undersized output buffer, and values at or
//!   below `UNKNOWN_BRANCH_ERR_BASE` (`-1000 - tag`) encode an unmatched choice
//!   wire tag.
//! - Host record buffers (`dst` during decoding, `src` during encoding) are flat,
//!   1-byte-aligned byte slices. Choice layouts reserve `record[0..4]` for a
//!   native-endian `u32` branch discriminant.
//!
//! # Normative References
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (DFDL Infoset and Data Representations)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Fill Byte)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices and Discriminators)

use cranelift::codegen::ir::MachMemFlags;
use cranelift_jit::JITModule;

use crate::error::{JitError, JitResult};
use crate::layout::{JitFieldMeta, JitRecordLayout};
use crate::optimizer::JitOptimizationLevel;

/// Sentinel error base returned by JIT decode/encode on an unknown choice tag or discriminant.
///
/// Generated choice dispatch code encodes an unrecognized wire tag `t` as
/// `UNKNOWN_BRANCH_ERR_BASE - (t as i64)` (clamped/offset below `-1000`), keeping it
/// strictly disjoint from non-negative byte counts as well as `-1` (`BufferTooShort`)
/// and `-2` (`DestinationTooSmall`) so tag values `0`, `1`, and `2` never collide
/// with fixed buffer error codes.
///
/// # Normative References
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Branch Selection)
pub(super) const UNKNOWN_BRANCH_ERR_BASE: i64 = -1000;

/// Returns unaligned Cranelift memory flags for raw byte-slice buffers.
///
/// Rust `&[u8]` and `&mut [u8]` buffers only guarantee 1-byte alignment, and DFDL
/// wire fields may reside at arbitrary byte or bit offsets. Omitting the `aligned`
/// flag ensures Cranelift emits safe unaligned loads and stores without assuming
/// target word alignment.
///
/// # Returns
/// Default `MachMemFlags` with alignment assumptions cleared.
#[inline]
pub(super) fn unaligned_mem_flags() -> MachMemFlags {
    MachMemFlags::new()
}

/// Private module implementing the sealed-trait pattern for [`JitScalar`].
///
/// Prevents downstream crates from implementing [`JitScalar`] for types with
/// restricted bit-pattern validity (such as `bool`, `char`, references, or enums),
/// which would cause undefined behavior in `core::ptr::read_unaligned`.
mod private {
    /// Marker trait restricting `JitScalar` implementations to primitive numeric types.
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

/// Sealed marker trait restricting JIT scalar accessors to primitive integer and
/// IEEE-754 floating-point types without validity-invariant bit-pattern hazards.
///
/// Because [`JitDecoder::get_value`] and [`JitEncoder::set_value`] perform raw
/// unaligned pointer reads and writes against arbitrary host byte buffers, every
/// bit pattern of an implementing type must be valid. Combining `private::Sealed`
/// with `Copy` guarantees soundness across all supported DFDL binary scalar widths
/// (1, 2, 4, and 8 bytes).
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Float)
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

/// C-ABI function pointer signature shared by JIT-compiled record decoders and encoders.
///
/// # Parameters (ABI Order)
/// 1. `src_ptr` (`*const u8`): Non-null pointer to the source buffer (wire bytes on
///    decode, host record bytes on encode).
/// 2. `src_len` (`usize`): Byte length of the source buffer.
/// 3. `dst_ptr` (`*mut u8`): Non-null pointer to the destination buffer (host record
///    bytes on decode, wire bytes on encode).
/// 4. `dst_len` (`usize`): Byte capacity of the destination buffer.
///
/// # Return Value Convention
/// - `>= 0`: Number of wire bytes read (decode) or written (encode).
/// - `-1`: Source buffer is shorter than required (`BufferTooShort`).
/// - `-2`: Destination buffer is smaller than required (`DestinationTooSmall`).
/// - `<= UNKNOWN_BRANCH_ERR_BASE`: Unrecognized choice tag/discriminant encoded as
///   `UNKNOWN_BRANCH_ERR_BASE - tag`.
pub(super) type JitCodecFn = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64;

/// Owns a finalized Cranelift [`JITModule`] and explicitly unmaps its executable pages on drop.
///
/// `cranelift_jit::JITModule` intentionally leaks executable `mmap` allocations in its own
/// `Drop` implementation unless [`JITModule::free_memory`] is called. Encapsulating the module
/// in this private wrapper with zero `&self` accessors ensures both deterministic memory
/// reclamation on drop and sound `Send` + `Sync` sharing of immutable RX code pages.
pub(super) struct OwnedJitMemory(Option<JITModule>);

impl OwnedJitMemory {
    /// Wraps a finalized `JITModule` so its executable pages are reclaimed when dropped.
    pub(super) const fn new(module: JITModule) -> Self {
        Self(Some(module))
    }
}

impl Drop for OwnedJitMemory {
    fn drop(&mut self) {
        if let Some(module) = self.0.take() {
            // SAFETY: `OwnedJitMemory` is held privately inside `JitDecoder`/`JitEncoder`,
            // entry-point function pointers never escape `&self`, and `&mut self` in `Drop`
            // guarantees no concurrent `decode`/`encode` calls remain active.
            unsafe { module.free_memory() };
        }
    }
}

// SAFETY: `JITModule` is `Send`, and `OwnedJitMemory` exposes no `&self` methods touching it.
unsafe impl Send for OwnedJitMemory {}
unsafe impl Sync for OwnedJitMemory {}

/// Compiled JIT decoder executing native Cranelift-generated machine code.
///
/// Owns the backing executable memory pages via [`OwnedJitMemory`], the resolved `JitCodecFn`
/// entry point, the [`JitRecordLayout`] schema metadata used for bounds checks and
/// typed host-buffer field extraction, and a copy of the raw emitted machine code
/// for inspection or benchmarking.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Infoset Extraction)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
pub struct JitDecoder {
    /// Owned Cranelift JIT module; keeps RX code pages alive until drop and unmaps them cleanly.
    pub(super) _memory: OwnedJitMemory,
    /// Function pointer to the compiled native decode entry point in `_memory`.
    pub(super) decode_fn: JitCodecFn,
    /// Schema record layout metadata describing wire offsets, host offsets, arrays, and choice branches.
    pub(super) layout: JitRecordLayout,
    /// Raw emitted native machine code bytes copied from the finalized Cranelift function.
    pub(super) raw_code: Vec<u8>,
}

// Safety: `OwnedJitMemory` is `Send + Sync` (no `&self` accessors to `JITModule`),
// and `decode_fn` operates purely on caller-supplied buffers without shared mutable global state.
unsafe impl Send for JitDecoder {}
unsafe impl Sync for JitDecoder {}

impl JitDecoder {
    /// Decodes a binary wire buffer into a destination host record buffer at native speed.
    ///
    /// Performs upfront Rust-side minimum-length validation before invoking the
    /// generated native machine code via `JitCodecFn`, then translates any
    /// negative ABI return sentinel into a structured [`JitError`].
    ///
    /// # Arguments
    /// - `src`: Input binary wire buffer containing at least `min_wire_bytes` bytes
    ///   (or the selected choice branch's `min_wire_bytes`).
    /// - `dst`: Destination host record buffer of at least `record_size` bytes to
    ///   unpack decoded fields, arrays, and any choice discriminant into.
    ///
    /// # Returns
    /// The number of wire bytes consumed (`0..=src.len()`) on success.
    ///
    /// # Errors
    /// - Returns [`JitError::BufferTooShort`] if `src` is shorter than the layout's
    ///   `min_wire_bytes` or if the JIT prologue detects a branch-specific short read
    ///   (sentinel `-1`).
    /// - Returns [`JitError::DestinationTooSmall`] if `dst` is smaller than
    ///   `record_size` (checked upfront and on sentinel `-2`).
    /// - Returns [`JitError::UnknownBranch`] if the wire discriminator tag does not
    ///   match any compiled choice branch (`ret <= UNKNOWN_BRANCH_ERR_BASE` or
    ///   any other unrecognized negative sentinel).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Infoset Representation)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Dispatch)
    pub fn decode(&self, src: &[u8], dst: &mut [u8]) -> JitResult<usize> {
        // Fast pre-flight check against the global minimum wire length across all branches.
        if src.len() < self.layout.min_wire_bytes {
            return Err(JitError::BufferTooShort {
                expected: self.layout.min_wire_bytes,
                actual: src.len(),
            });
        }
        // Ensure the host record buffer can accommodate the largest choice branch or flat layout.
        if dst.len() < self.layout.record_size {
            return Err(JitError::DestinationTooSmall {
                required: self.layout.record_size,
                actual: dst.len(),
            });
        }

        // Safety: `src` and `dst` are valid non-overlapping byte slices whose lengths satisfy
        // the JIT prologue preconditions, and `decode_fn` adheres to `JitCodecFn`.
        let ret = unsafe { (self.decode_fn)(src.as_ptr(), src.len(), dst.as_mut_ptr(), dst.len()) };

        // Decode the signed 64-bit ABI status code into bytes consumed or a typed error.
        if ret >= 0 {
            Ok(ret as usize)
        } else if ret == -1 {
            // A `-1` from generated code indicates a branch-specific wire shortfall beyond `min_wire_bytes`.
            let expected = self.expected_short_wire_bytes(src);
            Err(JitError::BufferTooShort {
                expected,
                actual: src.len(),
            })
        } else if ret == -2 {
            // Destination capacity fell short of the JIT check.
            Err(JitError::DestinationTooSmall {
                required: self.layout.record_size,
                actual: dst.len(),
            })
        } else if ret <= UNKNOWN_BRANCH_ERR_BASE {
            // Recover the original wire tag encoded as `UNKNOWN_BRANCH_ERR_BASE - tag`.
            Err(JitError::UnknownBranch {
                tag: UNKNOWN_BRANCH_ERR_BASE.saturating_sub(ret) as u64,
            })
        } else {
            // Defensive fallback for any other negative sentinel value.
            Err(JitError::UnknownBranch {
                tag: ret.unsigned_abs(),
            })
        }
    }

    /// Computes the expected wire byte count when the JIT decoder returns `-1` (`BufferTooShort`).
    ///
    /// When a choice layout passes the global `min_wire_bytes` check, a specific
    /// branch may still require more wire bytes than `src` provides. This helper
    /// inspects the discriminator tag byte in `src` (if present) to report the exact
    /// `min_wire_bytes` of the selected branch rather than the global minimum.
    ///
    /// # Arguments
    /// - `src`: Input binary wire buffer that triggered the `-1` short-buffer return.
    ///
    /// # Returns
    /// Expected minimum byte length for error reporting in [`JitError::BufferTooShort`].
    fn expected_short_wire_bytes(&self, src: &[u8]) -> usize {
        if let Some(first_branch) = self.layout.choice_branches.first() {
            // Convert the bit offset of the discriminator tag to its byte index.
            let tag_offset = first_branch.tag_bit_offset / 8;
            if let Some(&tag) = src.get(tag_offset) {
                let tag_u64 = u64::from(tag);
                // If the tag byte matches a known branch, report that branch's wire requirement.
                if let Some(matched) = self
                    .layout
                    .choice_branches
                    .iter()
                    .find(|b| b.tag_value == tag_u64)
                {
                    return matched.min_wire_bytes;
                }
            }
            // Fall back to at least covering the tag byte itself if no branch matched.
            return self.layout.min_wire_bytes.max(tag_offset.saturating_add(1));
        }
        // Flat (non-choice) layouts always require `layout.min_wire_bytes`.
        self.layout.min_wire_bytes
    }

    /// Returns the raw compiled native machine code bytes for the decoder function.
    ///
    /// Useful for disassembly, code-size telemetry, and regression tests.
    #[must_use]
    pub fn machine_code(&self) -> &[u8] {
        &self.raw_code
    }

    /// Returns the required byte size of the destination host record buffer.
    ///
    /// Callers must pass a `dst` slice of at least this many bytes to [`JitDecoder::decode`].
    #[must_use]
    pub const fn record_size(&self) -> usize {
        self.layout.record_size
    }

    /// Returns the minimum wire bytes required from the input buffer.
    ///
    /// For choice layouts, this represents the minimum across all branches; individual
    /// branches may require up to [`JitDecoder::max_wire_bytes`] bytes.
    #[must_use]
    pub const fn min_wire_bytes(&self) -> usize {
        self.layout.min_wire_bytes
    }

    /// Returns the maximum wire byte requirement across all choice branches.
    ///
    /// Equals [`JitDecoder::min_wire_bytes`] for flat (non-choice) records.
    #[must_use]
    pub fn max_wire_bytes(&self) -> usize {
        self.layout.max_wire_bytes()
    }

    /// Returns a reference to the underlying [`JitRecordLayout`].
    #[must_use]
    pub const fn layout(&self) -> &JitRecordLayout {
        &self.layout
    }

    /// Returns the slice of top-level decoded scalar/byte fields and their metadata.
    #[must_use]
    pub fn fields(&self) -> &[JitFieldMeta] {
        &self.layout.fields
    }

    /// Returns the slice of top-level fixed-count scalar arrays and their `JitArrayMeta` descriptors.
    #[must_use]
    pub fn arrays(&self) -> &[crate::layout::JitArrayMeta] {
        &self.layout.arrays
    }

    /// Returns the compiled choice branch `JitBranchLayout` descriptors, or an empty slice for flat records.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
    #[must_use]
    pub fn choice_branches(&self) -> &[crate::layout::JitBranchLayout] {
        &self.layout.choice_branches
    }

    /// Reads the native-endian `u32` choice branch discriminant stored at `dst[0..4]`.
    ///
    /// # Arguments
    /// - `dst`: Decoded host record buffer populated by [`JitDecoder::decode`].
    ///
    /// # Returns
    /// `Some(discriminant)` when the layout contains choice branches and `dst` has
    /// at least 4 bytes; `None` for flat records or truncated buffers.
    #[must_use]
    pub fn get_discriminant(&self, dst: &[u8]) -> Option<u32> {
        // Flat records do not reserve or populate a choice discriminant header.
        if self.layout.choice_branches.is_empty() {
            return None;
        }
        // Read the 4-byte native-endian discriminant slot at `dst[0..4]`.
        let slice = dst.get(..4)?;
        let bytes: [u8; 4] = [
            *slice.first()?,
            *slice.get(1)?,
            *slice.get(2)?,
            *slice.get(3)?,
        ];
        Some(u32::from_ne_bytes(bytes))
    }

    /// Resolves a field's [`JitFieldMeta`] in either top-level fields or the active choice branch.
    ///
    /// Checks common flat fields first, then inspects the decoded discriminant at
    /// `dst[0..4]` to locate the active branch's fields so callers never accidentally
    /// read stale bytes from an inactive branch.
    ///
    /// # Arguments
    /// - `dst`: Decoded host record buffer containing the active discriminant (if any).
    /// - `field_name`: Local element name to search for.
    ///
    /// # Returns
    /// `Some(&JitFieldMeta)` if found in common fields or the currently active branch; `None` otherwise.
    fn find_active_field(&self, dst: &[u8], field_name: &str) -> Option<&JitFieldMeta> {
        // Search shared top-level fields before branching into choice-specific layouts.
        if let Some(f) = self.layout.fields.iter().find(|f| f.name == field_name) {
            return Some(f);
        }
        // Determine which choice branch was selected during decoding.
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
    /// Uses unaligned loads because host byte-slice buffers only guarantee 1-byte alignment,
    /// and restricts `T` to primitive [`JitScalar`] types without invalid bit patterns.
    ///
    /// # Arguments
    /// - `dst`: Decoded host record buffer produced by [`JitDecoder::decode`].
    /// - `field_name`: Local element name of the scalar field to read.
    ///
    /// # Returns
    /// `Some(value)` if the field exists in the active record/branch, `size_of::<T>()`
    /// matches `field.dst_size`, and `dst` covers `[dst_offset..dst_offset + dst_size]`;
    /// otherwise `None`.
    #[must_use]
    pub fn get_value<T: JitScalar>(&self, dst: &[u8], field_name: &str) -> Option<T> {
        let field = self.find_active_field(dst, field_name)?;
        // Reject type mismatches where caller `T` width differs from the compiled host slot width.
        if core::mem::size_of::<T>() != field.dst_size {
            return None;
        }
        // Guard against offset arithmetic overflow and truncated `dst` slices.
        let end = field.dst_offset.checked_add(field.dst_size)?;
        let _ = dst.get(field.dst_offset..end)?;
        // Safety: `end <= dst.len()`, `size_of::<T>() == field.dst_size`, and `T: JitScalar` accepts any bit pattern.
        let ptr = unsafe { dst.as_ptr().add(field.dst_offset).cast::<T>() };
        Some(unsafe { core::ptr::read_unaligned(ptr) })
    }

    /// Retrieves a typed scalar value from a fixed-count decoded array element by name and 0-based index.
    ///
    /// Searches top-level arrays first and falls back to the active choice branch's
    /// arrays based on the discriminant at `dst[0..4]`.
    ///
    /// # Arguments
    /// - `dst`: Decoded host record buffer produced by [`JitDecoder::decode`].
    /// - `array_name`: Local (or dot-prefixed) name of the fixed-count array.
    /// - `index`: Zero-based element index within `0..arr.count`.
    ///
    /// # Returns
    /// `Some(value)` if the array is active, `index < arr.count`, `size_of::<T>()`
    /// matches `arr.dst_elem_stride`, and bounds checks succeed; otherwise `None`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCount`)
    #[must_use]
    pub fn get_array_value<T: JitScalar>(
        &self,
        dst: &[u8],
        array_name: &str,
        index: usize,
    ) -> Option<T> {
        // Locate the array descriptor in top-level arrays or the active choice branch.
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
        // Enforce 0-based element bounds and exact scalar width match.
        if index >= arr.count || core::mem::size_of::<T>() != arr.dst_elem_stride {
            return None;
        }
        // Compute element byte span with overflow protection.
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
    ///
    /// # Arguments
    /// - `dst`: Decoded host record buffer (used to resolve choice-branch arrays via `dst[0..4]`).
    /// - `array_name`: Local (or dot-prefixed) name of the fixed-count array.
    ///
    /// # Returns
    /// `Some(count)` if the array exists in top-level arrays or the active branch; `None` otherwise.
    #[must_use]
    pub fn get_array_len(&self, dst: &[u8], array_name: &str) -> Option<usize> {
        // Check top-level arrays before inspecting choice branches.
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

    /// Retrieves a byte slice (for example, fixed-length string or `xs:hexBinary` payload)
    /// from the decoded destination buffer by field name.
    ///
    /// # Arguments
    /// - `dst`: Decoded host record buffer produced by [`JitDecoder::decode`].
    /// - `field_name`: Local element name of the byte-backed field.
    ///
    /// # Returns
    /// A borrowed subslice `Some(&dst[offset..offset + size])` if the field is active
    /// and within bounds; otherwise `None`.
    #[must_use]
    pub fn get_bytes<'a>(&self, dst: &'a [u8], field_name: &str) -> Option<&'a [u8]> {
        let field = self.find_active_field(dst, field_name)?;
        let end = field.dst_offset.checked_add(field.dst_size)?;
        dst.get(field.dst_offset..end)
    }
}

/// Compiled JIT encoder executing native Cranelift-generated machine code.
///
/// Serializes a populated host record buffer (`src`) into a binary wire buffer
/// (`dst`), pre-filling alignment or skip gaps with `layout.fill_byte` and
/// dispatching choice branches according to the `u32` discriminant at `src[0..4]`.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Unparsing / Data Representation)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `dfdl:fillByte`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
pub struct JitEncoder {
    /// Owned Cranelift JIT module; keeps RX code pages alive until drop and unmaps them cleanly.
    pub(super) _memory: OwnedJitMemory,
    /// Function pointer to the compiled native encode entry point in `_memory`.
    pub(super) encode_fn: JitCodecFn,
    /// Schema record layout metadata describing host offsets, wire offsets, fill byte, and branches.
    pub(super) layout: JitRecordLayout,
    /// Raw emitted native machine code bytes copied from the finalized Cranelift function.
    pub(super) raw_code: Vec<u8>,
}

// Safety: `OwnedJitMemory` is `Send + Sync` (no `&self` accessors to `JITModule`),
// and `encode_fn` operates purely on caller-supplied buffers without shared mutable global state.
unsafe impl Send for JitEncoder {}
unsafe impl Sync for JitEncoder {}

impl JitEncoder {
    /// Encodes a host record buffer into a destination binary wire buffer at native speed.
    ///
    /// Performs upfront Rust-side length validation before invoking `JitCodecFn`
    /// and translates negative ABI sentinels into structured [`JitError`] values.
    ///
    /// # Arguments
    /// - `src`: Input host record buffer of at least `record_size` bytes populated
    ///   with field values (and `src[0..4]` discriminant for choice layouts).
    /// - `dst`: Destination wire buffer of at least `min_wire_bytes` (or the active
    ///   choice branch's `min_wire_bytes`) to receive serialized bytes.
    ///
    /// # Returns
    /// The number of wire bytes written (`0..=dst.len()`) on success.
    ///
    /// # Errors
    /// - Returns [`JitError::BufferTooShort`] if `src` is smaller than `record_size`
    ///   (checked upfront and on sentinel `-1`).
    /// - Returns [`JitError::DestinationTooSmall`] if `dst` is smaller than
    ///   `min_wire_bytes` or the selected branch's wire size (sentinel `-2`).
    /// - Returns [`JitError::UnknownBranch`] if the discriminant at `src[0..4]`
    ///   does not match any compiled choice branch (`ret <= UNKNOWN_BRANCH_ERR_BASE`
    ///   or any other unrecognized negative sentinel).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Infoset Serialization)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Branch Selection)
    pub fn encode(&self, src: &[u8], dst: &mut [u8]) -> JitResult<usize> {
        // Ensure the host record buffer covers the full compiled `record_size`.
        if src.len() < self.layout.record_size {
            return Err(JitError::BufferTooShort {
                expected: self.layout.record_size,
                actual: src.len(),
            });
        }
        // Fast pre-flight check against the global minimum wire length across all branches.
        if dst.len() < self.layout.min_wire_bytes {
            return Err(JitError::DestinationTooSmall {
                required: self.layout.min_wire_bytes,
                actual: dst.len(),
            });
        }

        // Safety: `src` and `dst` are valid non-overlapping byte slices whose lengths satisfy
        // the JIT prologue preconditions, and `encode_fn` adheres to `JitCodecFn`.
        let ret = unsafe { (self.encode_fn)(src.as_ptr(), src.len(), dst.as_mut_ptr(), dst.len()) };

        // Decode the signed 64-bit ABI status code into bytes written or a typed error.
        if ret >= 0 {
            Ok(ret as usize)
        } else if ret == -1 {
            // Host source buffer failed the JIT length check.
            Err(JitError::BufferTooShort {
                expected: self.layout.record_size,
                actual: src.len(),
            })
        } else if ret == -2 {
            // A `-2` from generated code indicates a branch-specific wire capacity shortfall.
            let required = self.required_small_wire_bytes(src);
            Err(JitError::DestinationTooSmall {
                required,
                actual: dst.len(),
            })
        } else if ret <= UNKNOWN_BRANCH_ERR_BASE {
            // Recover the unrecognized discriminant encoded as `UNKNOWN_BRANCH_ERR_BASE - disc`.
            Err(JitError::UnknownBranch {
                tag: UNKNOWN_BRANCH_ERR_BASE.saturating_sub(ret) as u64,
            })
        } else {
            // Defensive fallback for any other negative sentinel value.
            Err(JitError::UnknownBranch {
                tag: ret.unsigned_abs(),
            })
        }
    }

    /// Computes the required wire byte capacity when the JIT encoder returns `-2` (`DestinationTooSmall`).
    ///
    /// Inspects the native-endian `u32` discriminant at `src[0..4]` for choice
    /// layouts so the returned [`JitError::DestinationTooSmall`] reports the exact
    /// byte requirement of the selected branch rather than the global minimum.
    ///
    /// # Arguments
    /// - `src`: Input host record buffer passed to [`JitEncoder::encode`].
    ///
    /// # Returns
    /// Required wire byte capacity for the active branch, or `layout.min_wire_bytes`
    /// if the record has no choices or the discriminant does not match a branch.
    fn required_small_wire_bytes(&self, src: &[u8]) -> usize {
        if !self.layout.choice_branches.is_empty() {
            // Decode the native-endian discriminant header at `src[0..4]`.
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

    /// Resolves a writable [`JitFieldMeta`] slot in the host record buffer by field name.
    ///
    /// Lookup order supports both workflows where callers set the choice discriminant
    /// before populating branch fields and workflows where callers populate fields
    /// before calling [`JitEncoder::set_discriminant`]:
    /// 1. Search common top-level fields.
    /// 2. If `dst[0..4]` holds a valid choice discriminant, search that branch's fields.
    /// 3. Otherwise fall back to scanning all choice branches for the first matching name.
    ///
    /// # Arguments
    /// - `dst`: Host record buffer being populated prior to [`JitEncoder::encode`].
    /// - `field_name`: Local element name to locate.
    ///
    /// # Returns
    /// `Some(&JitFieldMeta)` if a matching field exists; `None` otherwise.
    fn find_writable_field(&self, dst: &[u8], field_name: &str) -> Option<&JitFieldMeta> {
        // Prefer common top-level fields first.
        if let Some(f) = self.layout.fields.iter().find(|f| f.name == field_name) {
            return Some(f);
        }
        // Next, prefer the branch matching the discriminant already written at `dst[0..4]`.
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
        // Fall back across all branches in case `set_value` is called before `set_discriminant`.
        self.layout
            .choice_branches
            .iter()
            .flat_map(|b| &b.fields)
            .find(|f| f.name == field_name)
    }

    /// Writes a typed scalar value into the host record buffer by field name.
    ///
    /// Uses `core::ptr::write_unaligned` because host byte slices only guarantee
    /// 1-byte alignment, and requires `size_of::<T>() == field.dst_size`.
    ///
    /// # Arguments
    /// - `dst`: Mutable host record buffer (at least `record_size` bytes).
    /// - `field_name`: Local element name of the scalar field to populate.
    /// - `val`: Primitive [`JitScalar`] value to write in host byte order.
    ///
    /// # Returns
    /// `true` if the field was found, `size_of::<T>()` matched `field.dst_size`,
    /// and the target range fit within `dst`; `false` otherwise.
    pub fn set_value<T: JitScalar>(&self, dst: &mut [u8], field_name: &str, val: T) -> bool {
        let field = self.find_writable_field(dst, field_name);
        if let Some(field) = field {
            // Reject width mismatches between caller `T` and compiled host slot size.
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

    /// Writes a typed scalar element into a fixed-count host array by array name and 0-based index.
    ///
    /// Resolves the array descriptor using the same three-step order as
    /// `JitEncoder::find_writable_field` (top-level arrays, active discriminant
    /// branch, then any branch fallback) before writing `val` unaligned.
    ///
    /// # Arguments
    /// - `dst`: Mutable host record buffer (at least `record_size` bytes).
    /// - `array_name`: Local (or dot-prefixed) name of the fixed-count array.
    /// - `index`: Zero-based element index within `0..arr.count`.
    /// - `val`: Primitive [`JitScalar`] element value to write in host byte order.
    ///
    /// # Returns
    /// `true` if the array was found, `index < arr.count`, `size_of::<T>()` matched
    /// `arr.dst_elem_stride`, and bounds checks passed; `false` otherwise.
    pub fn set_array_value<T: JitScalar>(
        &self,
        dst: &mut [u8],
        array_name: &str,
        index: usize,
        val: T,
    ) -> bool {
        // 1. Check top-level arrays first.
        let mut found = self.layout.arrays.iter().find(|a| a.name == array_name);
        // 2. If not top-level, check the branch selected by the discriminant at `dst[0..4]`.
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
        // 3. Fall back across all choice branches if discriminant has not been set yet.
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
        // Enforce 0-based element bounds and exact scalar width match.
        if index >= arr.count || core::mem::size_of::<T>() != arr.dst_elem_stride {
            return false;
        }
        // Guard against integer overflow when computing element byte offset.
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

    /// Writes raw bytes (for example, a fixed-length byte array or string) into
    /// the host record buffer by field name.
    ///
    /// # Arguments
    /// - `dst`: Mutable host record buffer (at least `record_size` bytes).
    /// - `field_name`: Local element name of the byte-backed field.
    /// - `bytes`: Exact byte slice whose length must equal `field.dst_size`.
    ///
    /// # Returns
    /// `true` if the field was found, `bytes.len() == field.dst_size`, and the
    /// slice fit within `dst`; `false` otherwise.
    pub fn set_bytes(&self, dst: &mut [u8], field_name: &str, bytes: &[u8]) -> bool {
        let field = self.find_writable_field(dst, field_name);
        if let Some(field) = field {
            // Require an exact byte count match to avoid partial or overflowing copies.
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

    /// Writes the native-endian `u32` choice branch discriminant into `dst[0..4]`.
    ///
    /// Must match one of the compiled `JitBranchLayout::discriminant` values before
    /// calling [`JitEncoder::encode`] on a choice record.
    ///
    /// # Arguments
    /// - `dst`: Mutable host record buffer of at least 4 bytes.
    /// - `discriminant`: Branch discriminant value to encode.
    ///
    /// # Returns
    /// `true` if `dst` has at least 4 bytes and the discriminant was written; `false` otherwise.
    pub fn set_discriminant(&self, dst: &mut [u8], discriminant: u32) -> bool {
        if let Some(target) = dst.get_mut(0..4) {
            target.copy_from_slice(&discriminant.to_ne_bytes());
            true
        } else {
            false
        }
    }

    /// Returns the raw compiled native machine code bytes for the encoder function.
    #[must_use]
    pub fn machine_code(&self) -> &[u8] {
        &self.raw_code
    }

    /// Returns the required byte size of the source host record buffer passed to [`JitEncoder::encode`].
    #[must_use]
    pub const fn record_size(&self) -> usize {
        self.layout.record_size
    }

    /// Returns the minimum wire bytes required for the destination output buffer.
    ///
    /// For choice layouts, this reflects the smallest branch; individual branches
    /// may require up to [`JitEncoder::max_wire_bytes`] bytes.
    #[must_use]
    pub const fn min_wire_bytes(&self) -> usize {
        self.layout.min_wire_bytes
    }

    /// Returns the maximum wire byte requirement across all choice branches.
    #[must_use]
    pub fn max_wire_bytes(&self) -> usize {
        self.layout.max_wire_bytes()
    }

    /// Returns a reference to the underlying [`JitRecordLayout`].
    #[must_use]
    pub const fn layout(&self) -> &JitRecordLayout {
        &self.layout
    }

    /// Returns the slice of top-level scalar/byte fields and their metadata.
    #[must_use]
    pub fn fields(&self) -> &[JitFieldMeta] {
        &self.layout.fields
    }

    /// Returns the slice of top-level fixed-count scalar arrays and their `JitArrayMeta` descriptors.
    #[must_use]
    pub fn arrays(&self) -> &[crate::layout::JitArrayMeta] {
        &self.layout.arrays
    }

    /// Returns the compiled choice branch `JitBranchLayout` descriptors, or an empty slice for flat records.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
    #[must_use]
    pub fn choice_branches(&self) -> &[crate::layout::JitBranchLayout] {
        &self.layout.choice_branches
    }
}

/// Compiles a [`JitRecordLayout`] into an executable [`JitDecoder`] with aggressive optimizations.
///
/// Delegates to [`compile_record_with_options`] with
/// [`JitOptimizationLevel::Aggressive`] enabled, fusing bitfields and scalarizing
/// contiguous wire operations where applicable.
///
/// # Arguments
/// - `layout`: Validated record layout describing wire and host memory offsets.
///
/// # Returns
/// A ready-to-execute [`JitDecoder`] wrapping the compiled native function.
///
/// # Errors
/// Returns [`JitError::UnsupportedSchema`] if layout validation fails, or
/// [`JitError::CompilationFailed`] if Cranelift fails to configure the ISA or
/// emit machine code.
pub fn compile_record(layout: JitRecordLayout) -> JitResult<JitDecoder> {
    compile_record_with_options(layout, JitOptimizationLevel::Aggressive)
}

/// Scalar and register-fused bitfield Cranelift IR emitters.
mod binary;
/// Cranelift JIT function builder orchestration for decoder and encoder records.
mod structure;
/// Chunked unaligned byte/text copy Cranelift IR emitter.
mod text;

pub use structure::{compile_encoder_with_options, compile_record_with_options};

/// Compiles a [`JitRecordLayout`] into an executable [`JitEncoder`] with aggressive optimizations.
///
/// Delegates to [`compile_encoder_with_options`] with
/// [`JitOptimizationLevel::Aggressive`] enabled.
///
/// # Arguments
/// - `layout`: Validated record layout describing host and wire memory offsets.
///
/// # Returns
/// A ready-to-execute [`JitEncoder`] wrapping the compiled native function.
///
/// # Errors
/// Returns [`JitError::UnsupportedSchema`] if layout validation fails, or
/// [`JitError::CompilationFailed`] if Cranelift fails to configure the ISA or
/// emit machine code.
pub fn compile_encoder(layout: JitRecordLayout) -> JitResult<JitEncoder> {
    compile_encoder_with_options(layout, JitOptimizationLevel::Aggressive)
}
