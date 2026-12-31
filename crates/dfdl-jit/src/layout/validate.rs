//! Bounds, alignment, and `Offset32` memory-safety validation for [`JitRecordLayout`].

use super::{
    JitArrayMeta, JitFieldMeta, JitRecordLayout, MAX_JIT_ARRAY_ELEMENTS, MAX_JIT_RECORD_BYTES,
};
use crate::error::{JitError, JitResult};
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::ByteOrder;

impl JitRecordLayout {
    /// Validates all memory-safety and structural invariants on a [`JitRecordLayout`] before JIT codegen.
    ///
    /// Prevents untrusted or manually constructed layouts from triggering out-of-bounds
    /// Cranelift loads/stores, `Offset32` wraparound, discriminant clobbering, or invalid
    /// scalar transfer widths.
    ///
    /// # Invariants Checked
    /// - Global limits: `record_size <= MAX_JIT_RECORD_BYTES` and `min_wire_bytes <= MAX_JIT_RECORD_BYTES`.
    /// - Mode exclusivity: `fields`/`arrays` and `choice_branches` cannot both be non-empty.
    /// - Choice mode: `record_size >= 4`, unique 1-byte tags (`0..=255`), unique `u32`
    ///   discriminants, shared byte-aligned 8-bit `tag_bit_offset`, `i32`-representable tag
    ///   offset, branch `min_wire_bytes` covering the tag byte and `>= self.min_wire_bytes`,
    ///   and all branch fields/arrays starting at `dst_offset >= 4`.
    /// - Flat mode: all fields/arrays validated against `self.min_wire_bytes` and `self.record_size`
    ///   with `min_dst_offset = 0`.
    ///
    /// # Safety & Cranelift Codegen Guarantees
    ///
    /// Although this method is safe Rust, the Cranelift JIT backend emits unchecked raw-pointer
    /// loads and stores relative to the wire and destination buffer base pointers. Passing an
    /// unvalidated [`JitRecordLayout`] can violate memory safety; therefore, every path that
    /// constructs or mutates a layout must pass `validate()` before codegen:
    /// - Every destination offset/end fits in `i32` (`Offset32`) and `[min_dst_offset..record_size]`.
    /// - Every wire byte offset/end fits in `i32` (`Offset32`) and `[0..min_wire_bytes]`.
    /// - No choice branch field or array can write into `[0..4)` (discriminant slot).
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if any layout invariant is violated.
    pub fn validate(&self) -> JitResult<()> {
        // Enforce 16 MiB cap so Cranelift Offset32 address offsets never wrap around,
        // even when byte counts are multiplied by 8 to obtain bit offsets.
        if self.record_size > MAX_JIT_RECORD_BYTES || self.min_wire_bytes > MAX_JIT_RECORD_BYTES {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT layout exceeds maximum {MAX_JIT_RECORD_BYTES}-byte limit"
            )));
        }
        // Reject hybrid layouts that mix flat top-level fields/arrays with choice branches;
        // Cranelift codegen expects either a flat sequence or a discriminated branch table.
        if (!self.fields.is_empty() || !self.arrays.is_empty()) && !self.choice_branches.is_empty()
        {
            return Err(JitError::UnsupportedSchema(
                "JIT layout cannot mix top-level fields/arrays and choice branches".to_string(),
            ));
        }
        if !self.choice_branches.is_empty() {
            // Choice mode writes the matched u32 discriminant into destination bytes [0..4),
            // so the record buffer must be at least 4 bytes wide.
            if self.record_size < 4 {
                return Err(JitError::UnsupportedSchema(
                    "JIT choice layout requires record_size >= 4 for discriminant".to_string(),
                ));
            }
            // Track seen tags and discriminants to enforce bijective branch dispatch.
            let mut seen_tags: Vec<u64> = Vec::new();
            let mut seen_discs: Vec<u32> = Vec::new();
            let mut expected_tag_bit_offset: Option<usize> = None;

            for branch in &self.choice_branches {
                // JIT branch dispatch loads a single wire byte (0..=255) as the tag.
                if branch.tag_value > 255 {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT choice tag {} exceeds single-byte range",
                        branch.tag_value
                    )));
                }
                // Tag values must be unique across branches so dispatch is unambiguous.
                if seen_tags.contains(&branch.tag_value) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "duplicate JIT choice tag {}",
                        branch.tag_value
                    )));
                }
                seen_tags.push(branch.tag_value);

                // Discriminants must be unique so decoded records unambiguously identify their branch.
                if seen_discs.contains(&branch.discriminant) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "duplicate JIT choice discriminant {}",
                        branch.discriminant
                    )));
                }
                seen_discs.push(branch.discriminant);

                // Require an 8-bit, byte-aligned tag offset for single-byte load emission.
                if branch.tag_bit_length != 8 || !branch.tag_bit_offset.is_multiple_of(8) {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice tag must be 8 bits and byte-aligned".to_string(),
                    ));
                }
                // All branches must inspect the exact same wire bit offset for the tag,
                // allowing a single wire load before the dispatch switch.
                match expected_tag_bit_offset {
                    Some(prev) if prev != branch.tag_bit_offset => {
                        return Err(JitError::UnsupportedSchema(
                            "JIT choice branches must share the same tag_bit_offset".to_string(),
                        ));
                    }
                    None => expected_tag_bit_offset = Some(branch.tag_bit_offset),
                    Some(_) => {}
                }

                // Ensure the tag byte offset fits in Cranelift's signed 32-bit Offset32.
                let tag_byte_offset = branch.tag_bit_offset / 8;
                if i32::try_from(tag_byte_offset).is_err() {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice tag offset overflows i32".to_string(),
                    ));
                }
                // Branch minimum wire length must stay within MAX_JIT_RECORD_BYTES and cover
                // at least the discriminator tag byte at `[tag_byte_offset .. tag_byte_offset + 1)`.
                if branch.min_wire_bytes > MAX_JIT_RECORD_BYTES
                    || branch.min_wire_bytes < tag_byte_offset.saturating_add(1)
                {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice branch min_wire_bytes must cover its tag byte and stay within limits"
                            .to_string(),
                    ));
                }
                // Record-level min_wire_bytes is the minimum over all branches and cannot
                // exceed any individual branch's minimum wire byte requirement.
                if self.min_wire_bytes > branch.min_wire_bytes {
                    return Err(JitError::UnsupportedSchema(
                        "JIT layout min_wire_bytes exceeds branch min_wire_bytes".to_string(),
                    ));
                }

                // Validate all branch fields and arrays with min_dst_offset = 4 so no
                // branch write can clobber the [0..4) discriminant header.
                for field in &branch.fields {
                    Self::validate_field(field, branch.min_wire_bytes, self.record_size, 4)?;
                }
                for arr in &branch.arrays {
                    Self::validate_array(arr, branch.min_wire_bytes, self.record_size, 4)?;
                }
            }
        } else {
            // Flat sequence mode: validate fields and arrays with min_dst_offset = 0
            // (manually constructed flat layouts are permitted to use offset 0..4).
            for field in &self.fields {
                Self::validate_field(field, self.min_wire_bytes, self.record_size, 0)?;
            }
            for arr in &self.arrays {
                Self::validate_array(arr, self.min_wire_bytes, self.record_size, 0)?;
            }
        }
        Ok(())
    }

    /// Validates wire and destination buffer bounds for a [`JitArrayMeta`] descriptor.
    ///
    /// Ensures non-zero counts and strides, checks for arithmetic overflow when computing total
    /// destination bytes and wire bits, verifies `dst_base_offset >= min_dst_offset`, and
    /// guarantees Cranelift `i32` (`Offset32`) compatibility for base offsets and byte spans.
    ///
    /// # Invariants Checked
    /// - `1 <= arr.count <= MAX_JIT_ARRAY_ELEMENTS`
    /// - `arr.dst_elem_stride > 0` and `arr.wire_bit_stride > 0`
    /// - `arr.dst_base_offset >= min_dst_offset` and `arr.dst_base_offset + total_dst <= record_size`
    /// - `arr.wire_bit_offset + total_bits <= min_wire_bytes * 8`
    /// - `arr.dst_base_offset`, `total_dst`, and `arr.wire_bit_offset / 8` fit in `i32`
    ///
    /// # Arguments
    /// - `arr`: Array metadata descriptor to validate.
    /// - `min_wire_bytes`: Wire buffer size (in bytes) guaranteed available for the enclosing record/branch.
    /// - `record_size`: Total destination record buffer size (in bytes).
    /// - `min_dst_offset`: Minimum permitted destination byte offset (`4` for choice branches, `0` for flat records).
    ///
    /// # Returns
    /// `Ok(())` if all array wire and destination spans are in bounds and `i32`-addressable.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if counts, strides, offsets, or computed spans are
    /// invalid, overflow, or exceed `min_wire_bytes` / `record_size`.
    fn validate_array(
        arr: &JitArrayMeta,
        min_wire_bytes: usize,
        record_size: usize,
        min_dst_offset: usize,
    ) -> JitResult<()> {
        // Require a non-empty occurrence count within the JIT scalar array ceiling.
        if arr.count == 0 || arr.count > MAX_JIT_ARRAY_ELEMENTS {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' invalid element count {}",
                arr.name, arr.count
            )));
        }
        // Zero strides would alias elements onto the same wire bits or destination bytes.
        if arr.dst_elem_stride == 0 || arr.wire_bit_stride == 0 {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' must have non-zero wire/dst strides",
                arr.name
            )));
        }
        // Reject `SimpleType` mismatches against destination stride on manually constructed layouts (`AUD-M13`).
        let stride_ok = match arr.simple_type {
            DfdlSimpleType::Boolean | DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => {
                arr.dst_elem_stride == 1
            }
            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => arr.dst_elem_stride == 2,
            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt | DfdlSimpleType::Float => {
                arr.dst_elem_stride == 4
            }
            DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong | DfdlSimpleType::Double => {
                arr.dst_elem_stride == 8
            }
            _ => true,
        };
        if !stride_ok {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst_elem_stride {} incompatible with simple_type {:?}",
                arr.name, arr.dst_elem_stride, arr.simple_type
            )));
        }
        // Protect the 4-byte discriminant header in choice layouts.
        if arr.dst_base_offset < min_dst_offset {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst_base_offset {} overlaps reserved header",
                arr.name, arr.dst_base_offset
            )));
        }
        // Compute destination span `[dst_base_offset .. dst_end)` with checked arithmetic
        // so malformed manually constructed arrays cannot wrap around `usize`.
        let total_dst = arr.count.checked_mul(arr.dst_elem_stride).ok_or_else(|| {
            JitError::UnsupportedSchema("JIT array dst size overflow".to_string())
        })?;
        let dst_end = arr
            .dst_base_offset
            .checked_add(total_dst)
            .ok_or_else(|| JitError::UnsupportedSchema("JIT array dst end overflow".to_string()))?;
        // Verify destination span fits inside record_size and Cranelift i32 Offset32 displacements.
        if dst_end > record_size
            || i32::try_from(arr.dst_base_offset).is_err()
            || i32::try_from(total_dst).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst range [{}..{}) exceeds record_size {}",
                arr.name, arr.dst_base_offset, dst_end, record_size
            )));
        }
        // Compute wire bit span `[wire_bit_offset .. bit_end)` and verify against wire_bits_limit;
        // every element access (including element `count - 1`) must remain in bounds.
        let total_bits = arr.count.checked_mul(arr.wire_bit_stride).ok_or_else(|| {
            JitError::UnsupportedSchema("JIT array bit length overflow".to_string())
        })?;
        let bit_end = arr.wire_bit_offset.checked_add(total_bits).ok_or_else(|| {
            JitError::UnsupportedSchema("JIT array wire bit end overflow".to_string())
        })?;
        let wire_bits_limit = min_wire_bytes
            .checked_mul(8)
            .ok_or_else(|| JitError::UnsupportedSchema("wire bit limit overflow".to_string()))?;
        // Ensure starting wire byte index fits in i32 for Cranelift base+offset addressing.
        let start_byte = arr.wire_bit_offset / 8;
        if bit_end > wire_bits_limit || i32::try_from(start_byte).is_err() {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' wire bit range [{}..{}) exceeds min_wire_bytes {} ({} bits)",
                arr.name, arr.wire_bit_offset, bit_end, min_wire_bytes, wire_bits_limit
            )));
        }
        Ok(())
    }

    /// Validates wire bounds, destination bounds, alignment, and type-specific width rules for
    /// a single [`JitFieldMeta`] descriptor.
    ///
    /// Enforces:
    /// - Destination range `[dst_offset .. dst_offset + dst_size)` within `[min_dst_offset .. record_size]`
    ///   and representable as `i32`.
    /// - Wire bit range `[wire_bit_offset .. wire_bit_offset + wire_bit_length)` within
    ///   `wire_bytes * 8` bits, with byte offset representable as `i32`.
    /// - Per-`DfdlSimpleType` constraints:
    ///   - `Boolean`: `dst_size == 1`, non-float, `1..=64` wire bits; byte-aligned widths in
    ///     `{8, 16, 32, 64}`; sub-byte widths must be `BigEndian` with `(bit_off % 8) + len <= 64`.
    ///   - Integers (`Byte`..`UnsignedLong`): `dst_size` matching natural width (`1 | 2 | 4 | 8`),
    ///     non-float, `1..=max_bits`; byte-aligned widths must equal `max_bits`; sub-byte widths
    ///     must be `BigEndian` with `(bit_off % 8) + len <= 64`.
    ///   - `Float` / `Double`: byte-aligned 32-bit (`dst_size == 4`) / 64-bit (`dst_size == 8`).
    ///   - `String` / `HexBinary`: byte-aligned, `dst_size == wire_bit_length / 8`, unsigned, non-float.
    ///
    /// # Arguments
    /// - `field`: Field metadata descriptor to validate.
    /// - `wire_bytes`: Available wire bytes for the enclosing record or choice branch.
    /// - `record_size`: Total destination record buffer size in bytes.
    /// - `min_dst_offset`: Minimum permitted destination byte offset (`4` for choice branches, `0` for flat records).
    ///
    /// # Returns
    /// `Ok(())` if all bounds, alignment, and type-width checks pass.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if any bounds, alignment, width, or type invariant fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
    fn validate_field(
        field: &JitFieldMeta,
        wire_bytes: usize,
        record_size: usize,
        min_dst_offset: usize,
    ) -> JitResult<()> {
        // Ensure destination slot does not overlap reserved choice discriminant bytes.
        if field.dst_offset < min_dst_offset {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' dst_offset {} below minimum {}",
                field.name, field.dst_offset, min_dst_offset
            )));
        }
        // Check destination range for usize overflow and Cranelift i32 Offset32 compatibility;
        // both start and end offsets must fit in i32 for base+offset memory operands.
        let Some(end_dst) = field.dst_offset.checked_add(field.dst_size) else {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' destination range overflows",
                field.name
            )));
        };
        if end_dst > record_size
            || i32::try_from(field.dst_offset).is_err()
            || i32::try_from(end_dst).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' destination range [{}..{}) out of bounds for record_size {}",
                field.name, field.dst_offset, end_dst, record_size
            )));
        }

        // Check wire bit range for overflow and verify ceil(end_bit / 8) <= wire_bytes.
        // Using `div_ceil(8)` ensures partial trailing bytes are counted toward wire_bytes.
        let Some(end_bit) = field.wire_bit_offset.checked_add(field.wire_bit_length) else {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' wire bit range overflows",
                field.name
            )));
        };
        // Round end_bit up to the enclosing byte boundary via `div_ceil(8)`.
        let end_wire_byte = end_bit.div_ceil(8);
        // Ensure wire byte accesses fit within wire_bytes and Cranelift's signed i32 offset range.
        if end_wire_byte > wire_bytes
            || i32::try_from(field.wire_bit_offset / 8).is_err()
            || i32::try_from(wire_bytes).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' wire range [{}..{}) bits out of bounds for {} wire bytes",
                field.name, field.wire_bit_offset, end_bit, wire_bytes
            )));
        }

        // Byte-aligned fields have both an 8-bit aligned start offset and an 8-bit multiple width;
        // any field failing either check is treated as a sub-byte big-endian bitfield.
        let is_byte_aligned =
            field.wire_bit_offset.is_multiple_of(8) && field.wire_bit_length.is_multiple_of(8);

        // Validate storage size, wire bit width, and endianness per DFDL simple type.
        match field.simple_type {
            DfdlSimpleType::Boolean => {
                // Booleans always materialize as 1 byte (0 or 1) in the destination buffer,
                // never as a multi-byte integer or floating-point value.
                if field.dst_size != 1 || field.is_float {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT boolean field '{}' invalid dst storage",
                        field.name
                    )));
                }
                // Wire bit width for binary boolean must be within 1..=64 bits.
                if field.wire_bit_length == 0 || field.wire_bit_length > 64 {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT boolean field '{}' bit length {} out of range",
                        field.name, field.wire_bit_length
                    )));
                }
                if is_byte_aligned {
                    // Byte-aligned booleans must match native Cranelift load widths (1, 2, 4, 8 bytes);
                    // odd byte counts like 24-bit booleans are not emitted as byte-aligned loads.
                    if !matches!(field.wire_bit_length, 8 | 16 | 32 | 64) {
                        return Err(JitError::UnsupportedSchema(format!(
                            "JIT byte-aligned boolean field '{}' invalid width {}",
                            field.name, field.wire_bit_length
                        )));
                    }
                } else if (field.wire_bit_offset % 8).saturating_add(field.wire_bit_length) > 64
                    || field.byte_order != ByteOrder::BigEndian
                {
                    // Sub-byte bitfield extraction loads a single u64 window in big-endian order
                    // starting at `wire_bit_offset / 8`; spans crossing past 64 bits are unsupported.
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT sub-byte boolean field '{}' unsupported span or byte order",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::Short
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::Int
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::Long
            | DfdlSimpleType::UnsignedLong => {
                // Map each DFDL binary integer simple type to its fixed C-ABI destination size.
                let expected_dst_size = match field.simple_type {
                    DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 1,
                    DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 2,
                    DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 4,
                    DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 8,
                    _ => 0,
                };
                // Verify destination slot matches natural width and is not tagged as float.
                if field.dst_size != expected_dst_size || field.is_float {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT integer field '{}' dst_size {} != expected {}",
                        field.name, field.dst_size, expected_dst_size
                    )));
                }
                // Wire bit width must be at least 1 bit and cannot exceed destination integer capacity.
                let max_bits = expected_dst_size.saturating_mul(8);
                if field.wire_bit_length == 0 || field.wire_bit_length > max_bits {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT integer field '{}' wire_bit_length {} out of range 1..={}",
                        field.name, field.wire_bit_length, max_bits
                    )));
                }
                if is_byte_aligned {
                    // Byte-aligned integers must occupy the full natural byte width (no 24-bit etc. yet).
                    if field.wire_bit_length != max_bits {
                        return Err(JitError::UnsupportedSchema(format!(
                            "JIT byte-aligned integer field '{}' width {} != {}",
                            field.name, field.wire_bit_length, max_bits
                        )));
                    }
                } else if (field.wire_bit_offset % 8).saturating_add(field.wire_bit_length) > 64
                    || field.byte_order != ByteOrder::BigEndian
                {
                    // Sub-byte integers require BigEndian MSBF and must fit inside an aligned 64-bit window.
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT sub-byte integer field '{}' unsupported span or byte order",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Float => {
                // IEEE-754 single precision: strictly 32-bit, byte-aligned, stored in 4 bytes.
                if field.dst_size != 4
                    || field.wire_bit_length != 32
                    || !field.wire_bit_offset.is_multiple_of(8)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT float field '{}' requires 32-bit byte-aligned layout",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Double => {
                // IEEE-754 double precision: strictly 64-bit, byte-aligned, stored in 8 bytes.
                if field.dst_size != 8
                    || field.wire_bit_length != 64
                    || !field.wire_bit_offset.is_multiple_of(8)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT double field '{}' requires 64-bit byte-aligned layout",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::String | DfdlSimpleType::HexBinary => {
                // Fixed-length raw strings and hexBinary require exact byte-copy semantics
                // with unsigned, non-float metadata and 1:1 wire-to-destination byte width.
                if !is_byte_aligned
                    || field.dst_size != field.wire_bit_length / 8
                    || field.is_float
                    || field.is_signed
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT raw/string field '{}' must be byte-aligned with dst_size == wire_bit_length / 8",
                        field.name
                    )));
                }
            }
            _ => {
                // Decimal, BigInteger, Date/Time, and other complex simple types are rejected.
                return Err(JitError::UnsupportedSchema(format!(
                    "JIT field '{}' uses unsupported simple type {:?}",
                    field.name, field.simple_type
                )));
            }
        }

        Ok(())
    }

}
