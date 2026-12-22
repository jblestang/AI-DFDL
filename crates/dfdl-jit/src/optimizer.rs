//! Optimization pipeline and intermediate execution planning for DFDL-JIT.
//!
//! # Architecture Role
//!
//! Transforms flattened layout metadata from [`crate::layout::JitRecordLayout`] (or a single
//! `JitBranchLayout`) into an [`OptimizedPlan`] consumed symmetrically by both the Cranelift
//! wire-to-host decoder (`compiler::structure::emit_decode_op`) and host-to-wire encoder
//! (`compiler::structure::emit_encode_op`).
//!
//! # Optimization Passes
//!
//! 1. **Scalar vs. Chunked Transfer Selection**: Byte-aligned 1-, 2-, 4-, and 8-byte numeric
//!    fields and all `Boolean` fields lower to [`OptimizedOp::Scalar`]. `String`, `HexBinary`,
//!    and non-power-of-two byte-aligned fields (e.g., 3- or 5-byte integers) lower to
//!    [`OptimizedOp::ChunkedBytes`] using unaligned 8/4/2/1-byte word transfers.
//! 2. **Bitfield Register Fusion (`JitOptimizationLevel::Aggressive`)**: Consecutive
//!    non-`Boolean` sub-byte bitfields sharing the same [`ByteOrder`] that span at most 64 bits
//!    from the start of the enclosing byte and fit inside `min_wire_bytes` are coalesced into a
//!    single [`OptimizedOp::FusedBitfields`] word load/store.
//! 3. **Bounds-Check Hoisting**: Capturing `min_wire_bytes` and `record_size` on
//!    [`OptimizedPlan`] lets the Cranelift function prologue validate buffer capacities once
//!    rather than before each individual field transfer.
//! 4. **Counted Scalar Array Loops**: Uniform byte-aligned fixed-count scalar arrays satisfying
//!    [`JitArrayMeta::is_loop_eligible`] lower to [`OptimizedOp::ScalarArrayLoop`].
//!
//! # Key Invariants
//!
//! - Widening a fused bitfield group to `word_bytes` (`1`, `2`, `4`, or `8`) never overruns
//!   `min_wire_bytes` (`start_byte + word_bytes <= min_wire_bytes`).
//! - `String` and `HexBinary` fields never undergo endianness swapping, even when their length
//!   is `1`, `2`, `4`, or `8` bytes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing and Alignment)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Fixed-Count Arrays)

use crate::layout::{JitArrayMeta, JitFieldMeta};
use dfdl_core::io::traits::ByteOrder;

/// Optimization level controlling IR planning passes in [`JitOptimizer`].
///
/// Both levels preserve identical DFDL decode/encode semantics and full prologue bounds safety;
/// [`JitOptimizationLevel::Aggressive`] trades per-field simplicity for fewer wire memory
/// accesses when packing or unpacking consecutive sub-byte bitfields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JitOptimizationLevel {
    /// Standard optimizations: unaligned chunked word transfers (`ChunkedBytes`), counted
    /// scalar array loops (`ScalarArrayLoop`), individual `Scalar` operations for every field
    /// (including isolated sub-byte bitfields), and safe runtime prologue bounds checks.
    #[default]
    Standard,
    /// Aggressive optimizations: enables all `Standard` passes plus sub-byte bitfield register
    /// fusion (`FusedBitfields`) across compatible consecutive bitfields and bounds-check
    /// hoisting across validated wire spans.
    Aggressive,
}

/// An optimized execution step emitted by [`JitOptimizer`] and lowered to Cranelift IR.
///
/// Both the decoder and encoder backends match on `OptimizedOp` to emit symmetric wire-to-host
/// and host-to-wire data-movement instructions without re-analyzing schema layout rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizedOp {
    /// A single byte-aligned scalar integer or float (1, 2, 4, or 8 bytes) with endianness swap,
    /// a `Boolean` field, or an unfused sub-byte bitfield emitted individually.
    Scalar(JitFieldMeta),
    /// A chunked multi-byte transfer (e.g. 3, 5, 38 bytes) via unaligned integer words.
    ///
    /// Used for `String` and `HexBinary` fields of any byte length (so bytes are copied verbatim
    /// without endianness swapping) as well as byte-aligned numeric fields whose byte width is
    /// not in `{1, 2, 4, 8}`.
    ChunkedBytes {
        /// 0-based starting byte offset in the wire buffer (`wire_bit_offset / 8`).
        wire_byte_offset: usize,
        /// 0-based starting byte offset in the destination host record buffer (`dst_offset`).
        dst_byte_offset: usize,
        /// Exact total number of bytes to transfer (`wire_bit_length / 8`).
        length: usize,
    },
    /// Fused group of sub-byte bitfields sharing an enclosing word (1, 2, 4, or 8 bytes).
    ///
    /// All bitfields in `fields` (`fields.len() >= 2`) are decoded from a single wire register
    /// load, or bit-packed into a single wire register store, eliminating redundant memory
    /// roundtrips and byte-swaps across adjacent sub-byte elements.
    ///
    /// # Invariants
    /// - `word_bytes` is one of `1`, `2`, `4`, or `8`.
    /// - `start_byte + word_bytes <= min_wire_bytes` so the enclosing word access stays in bounds.
    /// - Every member of `fields` is non-`Boolean`, sub-byte/unaligned, and matches `byte_order`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Numbers)
    FusedBitfields {
        /// 0-based wire byte offset of the first byte enclosing the fused bitfield group.
        start_byte: usize,
        /// Minimal power-of-two size of the enclosing wire word in bytes (`1`, `2`, `4`, or `8`).
        word_bytes: usize,
        /// Shared wire byte order (`BigEndian` or `LittleEndian`) for all fields in the group.
        byte_order: ByteOrder,
        /// Ordered sub-byte bitfields (`len >= 2`) packed inside `[start_byte .. start_byte + word_bytes)`.
        fields: Vec<JitFieldMeta>,
    },
    /// Counted Cranelift loop transferring a uniform byte-aligned fixed-count scalar array.
    ///
    /// Emitted only when [`JitArrayMeta::is_loop_eligible`] returns `true` (`count >= 4`,
    /// byte-aligned start, tightly packed `1`/`2`/`4`/`8`-byte scalar stride, non-slice type).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    ScalarArrayLoop(JitArrayMeta),
}

/// Complete execution plan generated by [`JitOptimizer`] for a flat record or choice branch.
///
/// Bundles the ordered [`OptimizedOp`] sequence with validated buffer dimensions so Cranelift
/// codegen can hoist length checks into the function prologue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptimizedPlan {
    /// Ordered sequence of optimized execution operations (field ops followed by array loops).
    pub ops: Vec<OptimizedOp>,
    /// Minimum wire buffer length in bytes required to safely execute this plan.
    pub min_wire_bytes: usize,
    /// Destination host record buffer size in bytes (typically 8-byte aligned).
    pub record_size: usize,
    /// Optimization level applied while constructing this plan.
    pub opt_level: JitOptimizationLevel,
}

/// Stateless JIT execution-plan optimizer.
///
/// Analyzes flattened [`JitFieldMeta`] and [`JitArrayMeta`] descriptors and emits an
/// [`OptimizedPlan`] tailored to the requested [`JitOptimizationLevel`].
pub struct JitOptimizer;

impl JitOptimizer {
    /// Optimizes a slice of scalar fields (with no loop-eligible arrays) into an [`OptimizedPlan`].
    ///
    /// Delegates directly to [`Self::optimize_fields_and_arrays`] with an empty array slice.
    ///
    /// # Arguments
    /// - `fields`: Flattened schema fields ordered by wire/layout traversal.
    /// - `min_wire_bytes`: Minimum wire buffer length in bytes available after prologue checks.
    /// - `record_size`: Total byte size of the host destination record buffer.
    /// - `opt_level`: [`JitOptimizationLevel`] controlling whether bitfield fusion is enabled.
    ///
    /// # Returns
    /// An [`OptimizedPlan`] containing optimized field operations and buffer metadata.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing and Alignment)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    #[must_use]
    pub fn optimize_fields(
        fields: &[JitFieldMeta],
        min_wire_bytes: usize,
        record_size: usize,
        opt_level: JitOptimizationLevel,
    ) -> OptimizedPlan {
        Self::optimize_fields_and_arrays(fields, &[], min_wire_bytes, record_size, opt_level)
    }

    /// Optimizes both scalar fields and loop-eligible fixed-count scalar arrays into an [`OptimizedPlan`].
    ///
    /// Performs a single left-to-right greedy scan over `fields` to classify each element as
    /// [`OptimizedOp::Scalar`], [`OptimizedOp::ChunkedBytes`], or (under
    /// [`JitOptimizationLevel::Aggressive`]) a coalesced [`OptimizedOp::FusedBitfields`] group,
    /// then appends [`OptimizedOp::ScalarArrayLoop`] for each loop-eligible entry in `arrays`.
    ///
    /// # Arguments
    /// - `fields`: Flattened schema fields in layout order (`wire_bit_offset` and `wire_bit_length`
    ///   in 0-based bits; `dst_offset` and `dst_size` in 0-based bytes).
    /// - `arrays`: Fixed-count scalar array descriptors; loop-ineligible arrays are ignored here
    ///   because their elements are already unrolled in `fields`.
    /// - `min_wire_bytes`: Validated minimum wire byte capacity guaranteed by the prologue.
    ///   Bitfield fusion never widens an enclosing word past this byte bound.
    /// - `record_size`: Destination host record capacity in bytes.
    /// - `opt_level`: [`JitOptimizationLevel`] governing bitfield register fusion.
    ///
    /// # Returns
    /// An [`OptimizedPlan`] ready for Cranelift decoder/encoder IR emission.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Strings)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`xs:hexBinary`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    #[must_use]
    pub fn optimize_fields_and_arrays(
        fields: &[JitFieldMeta],
        arrays: &[JitArrayMeta],
        min_wire_bytes: usize,
        record_size: usize,
        opt_level: JitOptimizationLevel,
    ) -> OptimizedPlan {
        let mut ops = Vec::new();
        let mut idx = 0;

        // Walk `fields` linearly; `idx` advances by 1 for single ops or by `group.len()` on fusion.
        while idx < fields.len() {
            // Bounds-checked fetch avoids panicking indexing while satisfying clippy::indexing_slicing.
            let field = match fields.get(idx) {
                Some(f) => f,
                None => break,
            };

            // A field is byte-aligned iff both its 0-based bit offset and bit length divide by 8.
            let is_byte_aligned =
                field.wire_bit_offset.is_multiple_of(8) && field.wire_bit_length.is_multiple_of(8);

            if is_byte_aligned {
                // Convert bit coordinates to 0-based byte coordinates for word/chunk dispatch.
                let byte_len = field.wire_bit_length / 8;
                let wire_byte_offset = field.wire_bit_offset / 8;

                // Strings and hexBinary are opaque byte sequences that must never be byte-swapped.
                let is_raw_bytes = matches!(
                    field.simple_type,
                    dfdl_core::infoset::value::DfdlSimpleType::String
                        | dfdl_core::infoset::value::DfdlSimpleType::HexBinary
                );
                // Booleans use dedicated truth-representation checks in `Scalar` emission.
                let is_bool =
                    field.simple_type == dfdl_core::infoset::value::DfdlSimpleType::Boolean;
                // Native 1/2/4/8-byte numeric scalars and Booleans lower to `Scalar`; raw byte slices
                // and non-word byte widths (e.g. 3, 5, 6, 7, >8) lower to unaligned `ChunkedBytes`.
                if is_bool || (matches!(byte_len, 1 | 2 | 4 | 8) && !is_raw_bytes) {
                    ops.push(OptimizedOp::Scalar(field.clone()));
                } else {
                    ops.push(OptimizedOp::ChunkedBytes {
                        wire_byte_offset,
                        dst_byte_offset: field.dst_offset,
                        length: byte_len,
                    });
                }
                idx = idx.saturating_add(1);
            } else if opt_level == JitOptimizationLevel::Aggressive
                && field.simple_type != dfdl_core::infoset::value::DfdlSimpleType::Boolean
            {
                // Try to fuse consecutive sub-byte bitfields into a single enclosing word.
                // Anchor the enclosing wire word at the byte containing the first bitfield's MSB.
                let start_byte = field.wire_bit_offset / 8;
                let start_bit = start_byte.saturating_mul(8);
                let byte_order = field.byte_order;
                // Seed `running_max_end_bit` with `field[0]` so out-of-order subsequent fields
                // with a smaller `end_bit` can never shrink the validated span below `field[0]`.
                let mut running_max_end_bit =
                    field.wire_bit_offset.saturating_add(field.wire_bit_length);
                let mut group = vec![field.clone()];
                let mut next_idx = idx.saturating_add(1);

                // Collect consecutive sub-byte bitfields that fit within a word of size <= 8 bytes.
                while next_idx < fields.len() {
                    let next_field = match fields.get(next_idx) {
                        Some(f) => f,
                        None => break,
                    };
                    let next_is_aligned = next_field.wire_bit_offset.is_multiple_of(8)
                        && next_field.wire_bit_length.is_multiple_of(8);

                    // Stop fusion at byte-aligned fields, byte-order changes, Booleans,
                    // or out-of-order fields starting before `start_byte`.
                    if next_is_aligned
                        || next_field.byte_order != byte_order
                        || next_field.simple_type
                            == dfdl_core::infoset::value::DfdlSimpleType::Boolean
                        || next_field.wire_bit_offset < start_bit
                    {
                        break;
                    }

                    // Measure total bit span across the entire group including `field[0]` and `next_field`.
                    let next_end_bit = next_field
                        .wire_bit_offset
                        .saturating_add(next_field.wire_bit_length);
                    let candidate_max_end = running_max_end_bit.max(next_end_bit);
                    let span_bits = candidate_max_end.saturating_sub(start_bit);

                    // Enclosing word must fit in a single 64-bit general-purpose register (<= 64 bits).
                    if span_bits <= 64 {
                        // Round byte span up to the smallest native Cranelift load/store width.
                        let span_bytes = span_bits.div_ceil(8);
                        let candidate_word = if span_bytes <= 1 {
                            1
                        } else if span_bytes <= 2 {
                            2
                        } else if span_bytes <= 4 {
                            4
                        } else {
                            8
                        };

                        // Only fuse if the widened word load/store stays within validated wire bounds.
                        if start_byte.saturating_add(candidate_word) <= min_wire_bytes {
                            running_max_end_bit = candidate_max_end;
                            group.push(next_field.clone());
                            next_idx = next_idx.saturating_add(1);
                            continue;
                        }
                    }
                    break;
                }

                // Emit `FusedBitfields` only when at least 2 bitfields share the enclosing word
                // and the final power-of-two load/store width fits strictly within `min_wire_bytes`.
                if group.len() > 1 {
                    let total_span_bits = running_max_end_bit.saturating_sub(start_bit);
                    let span_bytes = total_span_bits.div_ceil(8);

                    // Select the smallest power-of-two register width covering `span_bytes`.
                    let word_bytes = if span_bytes <= 1 {
                        1
                    } else if span_bytes <= 2 {
                        2
                    } else if span_bytes <= 4 {
                        4
                    } else {
                        8
                    };

                    if total_span_bits <= 64
                        && start_byte.saturating_add(word_bytes) <= min_wire_bytes
                    {
                        ops.push(OptimizedOp::FusedBitfields {
                            start_byte,
                            word_bytes,
                            byte_order,
                            fields: group,
                        });
                    } else {
                        // Fail closed to standalone scalar ops if the widened word would exceed bounds.
                        for f in group {
                            ops.push(OptimizedOp::Scalar(f));
                        }
                    }
                    idx = next_idx;
                } else {
                    // Single non-fusible sub-byte field: emit as standalone `Scalar`.
                    ops.push(OptimizedOp::Scalar(field.clone()));
                    idx = idx.saturating_add(1);
                }
            } else {
                // `Standard` mode or sub-byte `Boolean`: emit directly as standalone `Scalar`.
                ops.push(OptimizedOp::Scalar(field.clone()));
                idx = idx.saturating_add(1);
            }
        }

        // Emit counted loops for eligible fixed-count scalar arrays; ineligible arrays are already
        // represented via their unrolled element descriptors inside `fields`.
        for arr in arrays {
            if arr.is_loop_eligible() {
                ops.push(OptimizedOp::ScalarArrayLoop(arr.clone()));
            }
        }

        // Return the finalized plan alongside prologue validation metadata.
        OptimizedPlan {
            ops,
            min_wire_bytes,
            record_size,
            opt_level,
        }
    }
}

/// Unit tests verifying chunked byte transfer selection and aggressive bitfield fusion.
#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;
    use dfdl_core::infoset::DfdlSimpleType;

    /// Constructs a big-endian unsigned integer [`JitFieldMeta`] fixture for optimizer tests.
    ///
    /// # Arguments
    /// - `name`: Field identifier used in layout diagnostics.
    /// - `bit_off`: 0-based bit offset from the start of the wire record.
    /// - `bit_len`: Field width on the wire in bits.
    /// - `dst_off`: 0-based byte offset in the destination host record buffer.
    /// - `dst_sz`: Destination slot size in bytes.
    ///
    /// # Returns
    /// A populated [`JitFieldMeta`] configured as `DfdlSimpleType::UnsignedInt`.
    fn make_field(
        name: &str,
        bit_off: usize,
        bit_len: usize,
        dst_off: usize,
        dst_sz: usize,
    ) -> JitFieldMeta {
        JitFieldMeta {
            name: name.to_string(),
            simple_type: DfdlSimpleType::UnsignedInt,
            wire_bit_offset: bit_off,
            wire_bit_length: bit_len,
            byte_order: ByteOrder::BigEndian,
            dst_offset: dst_off,
            dst_size: dst_sz,
            is_signed: false,
            is_float: false,
        }
    }

    /// Verifies that a non-word-sized byte-aligned field (5 bytes) lowers to `ChunkedBytes`,
    /// while a subsequent 2-byte aligned field lowers to `Scalar`.
    #[test]
    fn test_optimizer_coalesces_chunked_bytes() {
        // Arrange: 5-byte (40-bit) unsigned field followed immediately by a 2-byte (16-bit) field.
        let fields = vec![
            make_field("fieldA", 0, 40, 0, 5),  // 5 bytes
            make_field("fieldB", 40, 16, 5, 2), // 2 bytes
        ];
        // Act: plan under `Standard` optimization across a 7-byte wire and record footprint.
        let plan = JitOptimizer::optimize_fields(&fields, 7, 7, JitOptimizationLevel::Standard);
        // Assert: 5-byte field uses `ChunkedBytes` and 2-byte field uses `Scalar`.
        assert_eq!(plan.ops.len(), 2);
        assert!(matches!(
            plan.ops[0],
            OptimizedOp::ChunkedBytes { length: 5, .. }
        ));
        assert!(matches!(plan.ops[1], OptimizedOp::Scalar(_)));
    }

    /// Verifies that consecutive sub-byte bitfields packing into byte 0 fuse into a single
    /// 1-byte `FusedBitfields` operation under `JitOptimizationLevel::Aggressive`.
    #[test]
    fn test_optimizer_fuses_consecutive_bitfields() {
        // Arrange: three contiguous big-endian bitfields (2 + 5 + 1 = 8 bits) occupying wire byte 0.
        let fields = vec![
            make_field("f1", 0, 2, 0, 1),
            make_field("f2", 2, 5, 1, 1),
            make_field("f3", 7, 1, 2, 1),
        ];
        // Act: optimize under `Aggressive` mode with 4 wire bytes available.
        let plan = JitOptimizer::optimize_fields(&fields, 4, 3, JitOptimizationLevel::Aggressive);
        // Assert: all three fields coalesce into one 1-byte `FusedBitfields` op at `start_byte = 0`.
        assert_eq!(plan.ops.len(), 1);
        match &plan.ops[0] {
            OptimizedOp::FusedBitfields {
                start_byte,
                word_bytes,
                fields,
                ..
            } => {
                assert_eq!(*start_byte, 0);
                assert_eq!(*word_bytes, 1);
                assert_eq!(fields.len(), 3);
            }
            _ => panic!("Expected FusedBitfields op"),
        }
    }

    /// Regression test for `AUD-004`: unsorted sub-byte fields in a 3-byte wire layout must
    /// never fuse into a 4-byte `FusedBitfields` load/store that reads or writes out of bounds.
    #[test]
    fn test_aud004_unsorted_bitfields_never_widen_past_min_wire_bytes() {
        // Arrange: exact 3-byte counterexample where `f0` spans bits 4..24 (3 bytes, rounded word = 4)
        // and out-of-order `f1` spans bits 0..4 (1 byte).
        let fields = vec![make_field("f0", 4, 20, 0, 4), make_field("f1", 0, 4, 4, 1)];
        // Act: run aggressive optimizer with `min_wire_bytes = 3`.
        let plan = JitOptimizer::optimize_fields(&fields, 3, 8, JitOptimizationLevel::Aggressive);
        // Assert: no `FusedBitfields` op may exceed `min_wire_bytes`.
        for op in &plan.ops {
            if let OptimizedOp::FusedBitfields {
                start_byte,
                word_bytes,
                ..
            } = op
            {
                assert!(
                    start_byte.saturating_add(*word_bytes) <= 3,
                    "FusedBitfields ({start_byte} + {word_bytes}) exceeds min_wire_bytes=3"
                );
            }
        }
    }
}
