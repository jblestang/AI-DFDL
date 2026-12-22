//! Fused fixed-binary ordered sequence unparsing fast path.

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::InfosetNode;

use super::super::SequenceUnparseArgs;
use crate::UnparserEngine;

impl<'a> UnparserEngine<'a> {
    /// Executes the fused Phase B fixed-binary sequence unparser when eligible and all child
    /// infoset values match the compiled steps cleanly.
    ///
    /// Returns `Ok(true)` if all child elements were written into `self.writer` and `self.child_cursor`
    /// advanced, or `Ok(false)` BEFORE any state mutation to hand off cleanly to the general unparser.
    ///
    /// # Eligibility & Execution Strategy
    ///
    /// 1. Requires `!self.force_general_exec`, a compiled `FixedBinarySequencePlan`, no global
    ///    `needs_unparsed_start_bits()` tracking, no active validation on facet-bearing steps,
    ///    matching `writer.bit_order()`, and entry bit position aligned to `fb.required_alignment_bits`.
    /// 2. **Aligned small-buffer path (`all_byte_aligned`, byte-aligned writer, `1..=256` bytes)**:
    ///    validates and encodes every step directly into a local `[u8; 256]` stack buffer, then
    ///    flushes once via `self.writer.write_bytes`. Any mismatch returns `Ok(false)` before
    ///    touching `self.writer` or `self.child_cursor`.
    /// 3. **General two-pass path (unaligned or `> 256` bytes)**: performs a read-only pre-scan of
    ///    every step/repeat against `children` first; only after all values match does the second
    ///    pass encode bits/bytes into `self.writer`.
    ///
    /// # Preconditions & Invariants
    ///
    /// - **Zero-mutation fallback**: Every `Ok(false)` return increments `self.fused_sequence_fallbacks`
    ///   and happens before `self.writer`, `self.child_cursor`, or `*total_element_count` is modified.
    /// - **Small-buffer invariant**: Only entered when `fb.all_byte_aligned` is true, `self.writer`
    ///   is currently byte-aligned, and `1 <= total_bytes <= 256` so every step's byte width is
    ///   `step.bits_per_occ / 8` and fits inside `[u8; 256]`.
    /// - **Two-pass invariant**: For unaligned or `> 256`-byte plans, the read-only pre-scan
    ///   validates every child before incrementing `self.fused_sequence_hits` and emitting to `writer`.
    ///
    /// # Codec Coverage & Telemetry
    ///
    /// - Supports fixed-width binary `Int` (signed and unsigned), `Float32`, `Float64`, `Bool`
    ///   (`trueRep`/`falseRep`), `FixedAsciiString` (exact or padded), and `BinaryBcdCalendar`.
    /// - Increments `self.fused_sequence_hits` once committed, or `self.fused_sequence_fallbacks`
    ///   on every `Ok(false)` handoff to the general ordered unparser.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Enclosing sequence arguments (`term` and `parent_elem`).
    /// * `total_element_count` - Running element counter incremented by the total number of
    ///   flattened occurrences written on success.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant`, `DFDLErrorKind::ImplementationLimit`,
    /// `DFDLErrorKind::SchemaDefinition`, or writer I/O errors if encoding fails after passing the
    /// read-only pre-scan.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit order)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Byte order)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit binary lengths)
    pub(super) fn try_unparse_fixed_binary_sequence(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        total_element_count: &mut usize,
    ) -> DFDLResult<bool> {
        use dfdl_core::infoset::DfdlValue;
        use dfdl_kernel::shared::binary_scalar::{
            encode_aligned_int_slice, encode_bcd_layout, encode_binary_boolean_bits,
            encode_fixed_ascii_padded, encode_ieee_float32_bits, encode_ieee_float64_bits,
            extract_binary_int_raw_u64, needs_byte_swap_unparse,
        };
        use dfdl_sir::semantic::FixedBinaryScalarCodec;

        // Bail out immediately if general execution is forced or no fixed-binary plan exists.
        if self.fused_telemetry.force_general_exec {
            self.fused_telemetry.fallbacks = self.fused_telemetry.fallbacks.saturating_add(1);
            return Ok(false);
        }
        let Some(fb) = self
            .schema
            .sequence_plan(eval_ctx.term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            // No precompiled Phase B fixed-binary plan on this sequence; fall back cleanly.
            self.fused_telemetry.fallbacks = self.fused_telemetry.fallbacks.saturating_add(1);
            return Ok(false);
        };
        // Verify runtime preconditions:
        // - `needs_unparsed_start_bits`: general unparser records per-element bit offsets when needed.
        // - `any_step_has_facets`: active validation requires per-element facet checks.
        // - `bit_order` & `required_alignment_bits`: writer must match the compiled plan's framing.
        if self.schema.needs_unparsed_start_bits()
            || (self.validation_mode != dfdl_core::kernel::ValidationMode::Off
                && fb.any_step_has_facets)
            || self.writer.bit_order() != fb.bit_order
            || !self
                .writer
                .position()
                .0
                .is_multiple_of(fb.required_alignment_bits)
        {
            self.fused_telemetry.fallbacks = self.fused_telemetry.fallbacks.saturating_add(1);
            return Ok(false);
        }

        // Borrow remaining unconsumed children slice from `parent_elem` at `self.child_cursor`.
        let Some(children) = eval_ctx.parent_elem.children.get(self.child_cursor..) else {
            self.fused_telemetry.fallbacks = self.fused_telemetry.fallbacks.saturating_add(1);
            return Ok(false);
        };

        // Single-pass validate+encode into a local stack buffer for aligned sequences <= 256 bytes.
        let total_bytes = fb.total_bits / 8;
        if fb.all_byte_aligned
            && self.writer.is_byte_aligned()
            && total_bytes > 0
            && total_bytes <= 256
        {
            // Encode into a stack-allocated scratch buffer first so any fallback leaves `writer` untouched.
            let mut stack_buf = [0u8; 256];
            let mut off: usize = 0;
            let mut write_idx: usize = 0;
            for step in &fb.steps {
                // `all_byte_aligned` guarantees every step's occurrence width is a multiple of 8 bits.
                let occ_bytes = step.bits_per_occ / 8;
                for _occ in 0..step.repeat_count {
                    // Ensure an infoset child exists at `write_idx` before inspecting its metadata.
                    let Some(InfosetNode::Element(ch)) = children.get(write_idx) else {
                        self.fused_telemetry.fallbacks =
                            self.fused_telemetry.fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    // Require exact element QName match and scalar leaf (no nested children).
                    if ch.name != step.name || !ch.children.is_empty() {
                        self.fused_telemetry.fallbacks =
                            self.fused_telemetry.fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    // Only populated `ElementState::Value` nodes are eligible; nil/missing fall back.
                    let ElementState::Value(ref val) = ch.state else {
                        self.fused_telemetry.fallbacks =
                            self.fused_telemetry.fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    // Fall back if value overflows the step's bit width or lacks required padding.
                    if !fixed_binary_value_fits_codec(&step.codec, val) {
                        self.fused_telemetry.fallbacks =
                            self.fused_telemetry.fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    // Slice exact byte window for this occurrence inside `stack_buf`.
                    let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes)) else {
                        self.fused_telemetry.fallbacks =
                            self.fused_telemetry.fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    // Encode each supported scalar codec directly into the destination byte slice.
                    let encoded = match (step.codec, val) {
                        (FixedBinaryScalarCodec::Int { byte_order, .. }, v) => {
                            // Extract two's-complement bit pattern and write in target byteOrder.
                            let raw_u64 = extract_binary_int_raw_u64(v).unwrap_or(0);
                            encode_aligned_int_slice(dst, raw_u64, byte_order)
                        }
                        (FixedBinaryScalarCodec::Float32 { byte_order }, DfdlValue::Float(f)) => {
                            // Apply endianness swap relative to `fb.bit_order` before copying 4 bytes.
                            let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                            let ordered = encode_ieee_float32_bits(*f, swap);
                            if let Some(arr_dst) = dst.first_chunk_mut::<4>() {
                                *arr_dst = ordered.to_be_bytes();
                                true
                            } else {
                                false
                            }
                        }
                        (FixedBinaryScalarCodec::Float64 { byte_order }, DfdlValue::Double(d)) => {
                            // Apply endianness swap relative to `fb.bit_order` before copying 8 bytes.
                            let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                            let ordered = encode_ieee_float64_bits(*d, swap);
                            if let Some(arr_dst) = dst.first_chunk_mut::<8>() {
                                *arr_dst = ordered.to_be_bytes();
                                true
                            } else {
                                false
                            }
                        }
                        (
                            FixedBinaryScalarCodec::Bool {
                                byte_order,
                                true_rep,
                                false_rep,
                                ..
                            },
                            DfdlValue::Boolean(b),
                        ) => {
                            // Select `true_rep` or `false_rep` bit pattern, then encode as aligned int.
                            let raw_val = encode_binary_boolean_bits(
                                *b,
                                step.bits_per_occ,
                                true_rep,
                                false_rep,
                            );
                            encode_aligned_int_slice(dst, raw_val, byte_order)
                        }
                        // Copy ASCII payload and apply left/right/center padding into `dst`.
                        (
                            FixedBinaryScalarCodec::FixedAsciiString {
                                pad_byte,
                                justification,
                                ..
                            },
                            DfdlValue::String(s),
                        ) => encode_fixed_ascii_padded(dst, s, pad_byte, justification),
                        // Look up compiled BCD nibble layout and pack calendar fields into `dst`.
                        (
                            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. },
                            DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_),
                        ) => self
                            .schema
                            .calendar(calendar_id)
                            .and_then(|cal| cal.bcd_layout.as_ref())
                            .is_some_and(|layout| encode_bcd_layout(layout, val, dst)),
                        // Any codec/value mismatch falls back to the general path cleanly.
                        _ => false,
                    };
                    if !encoded {
                        self.fused_telemetry.fallbacks =
                            self.fused_telemetry.fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    off = off.saturating_add(occ_bytes);
                    write_idx = write_idx.saturating_add(1);
                }
            }
            // Commit the entire stack buffer in one call only after every occurrence encoded cleanly.
            if off == total_bytes {
                self.fused_telemetry.hits = self.fused_telemetry.hits.saturating_add(1);
                self.writer
                    .write_bytes(stack_buf.get(..total_bytes).unwrap_or(&[]))?;
                self.child_cursor = self.child_cursor.saturating_add(write_idx);
                *total_element_count = total_element_count.saturating_add(write_idx);
                return Ok(true);
            }
        }

        // Read-only validation pre-scan for unaligned or >256-byte sequences before mutating `writer`.
        let mut scan_idx: usize = 0;
        for step in &fb.steps {
            for _occ in 0..step.repeat_count {
                // Verify presence, QName, leaf-only shape, `Value` state, and codec fit for each slot.
                let Some(InfosetNode::Element(ch)) = children.get(scan_idx) else {
                    self.fused_telemetry.fallbacks =
                        self.fused_telemetry.fallbacks.saturating_add(1);
                    return Ok(false);
                };
                // Any QName mismatch or nested child node disqualifies the flat scalar fast path.
                if ch.name != step.name || !ch.children.is_empty() {
                    self.fused_telemetry.fallbacks =
                        self.fused_telemetry.fallbacks.saturating_add(1);
                    return Ok(false);
                }
                // Missing, nil, or unpopulated infoset states must use the general unparser.
                let ElementState::Value(ref val) = ch.state else {
                    self.fused_telemetry.fallbacks =
                        self.fused_telemetry.fallbacks.saturating_add(1);
                    return Ok(false);
                };
                // Range/encoding incompatibilities fall back before touching `self.writer`.
                if !fixed_binary_value_fits_codec(&step.codec, val) {
                    self.fused_telemetry.fallbacks =
                        self.fused_telemetry.fallbacks.saturating_add(1);
                    return Ok(false);
                }
                scan_idx = scan_idx.saturating_add(1);
            }
        }

        // Pre-scan succeeded: commit to the fast path and record a fused hit before writing bits.
        self.fused_telemetry.hits = self.fused_telemetry.hits.saturating_add(1);

        // Second pass: all occurrences passed pre-scan; encode directly into `self.writer`.
        let mut write_idx: usize = 0;
        for step in &fb.steps {
            for _occ in 0..step.repeat_count {
                // Re-fetch validated child; missing child or non-Value state violates pre-scan invariant.
                let Some(InfosetNode::Element(ch)) = children.get(write_idx) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Fixed-binary sequence child disappeared after pre-scan",
                    ));
                };
                let ElementState::Value(ref val) = ch.state else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Fixed-binary sequence child value disappeared after pre-scan",
                    ));
                };
                match (step.codec, val) {
                    (
                        FixedBinaryScalarCodec::Int {
                            bits, byte_order, ..
                        },
                        v,
                    ) => {
                        let bits_usize = usize::from(bits);
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let raw_u64 = extract_binary_int_raw_u64(v).unwrap_or(0);
                        // Sub-byte and 8-bit integers bypass byte-swapping and write raw bits.
                        if bits_usize <= 8 {
                            self.writer.write_bits(raw_u64, bits_usize)?;
                        } else {
                            // Multi-byte integers honor `dfdl:byteOrder` relative to `bitOrder`.
                            self.write_ordered_binary_int(raw_u64, bits_usize, swap)?;
                        }
                    }
                    (FixedBinaryScalarCodec::Float32 { byte_order }, DfdlValue::Float(f)) => {
                        // Write 32-bit IEEE-754 float bits in target byte/bit order.
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let ordered = encode_ieee_float32_bits(*f, swap);
                        self.writer.write_bits(u64::from(ordered), 32)?;
                    }
                    (FixedBinaryScalarCodec::Float64 { byte_order }, DfdlValue::Double(d)) => {
                        // Write 64-bit IEEE-754 double bits in target byte/bit order.
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let ordered = encode_ieee_float64_bits(*d, swap);
                        self.writer.write_bits(ordered, 64)?;
                    }
                    (
                        FixedBinaryScalarCodec::Bool {
                            bits,
                            byte_order,
                            true_rep,
                            false_rep,
                        },
                        DfdlValue::Boolean(b),
                    ) => {
                        // Map boolean to `true_rep`/`false_rep` and emit in target byteOrder.
                        let bits_usize = usize::from(bits);
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let raw_val =
                            encode_binary_boolean_bits(*b, bits_usize, true_rep, false_rep);
                        self.write_ordered_binary_int(raw_val, bits_usize, swap)?;
                    }
                    (
                        FixedBinaryScalarCodec::FixedAsciiString {
                            byte_len,
                            pad_byte,
                            justification,
                            ..
                        },
                        DfdlValue::String(s),
                    ) => {
                        // Guard `u64` -> `usize` conversion on 32-bit targets.
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed ASCII field length exceeds addressable usize",
                            ));
                        };
                        // Fast path when exact string length matches `byte_len` (no padding needed).
                        if s.len() == len_usize {
                            self.writer.write_bytes(s.as_bytes())?;
                        } else {
                            // Use a 64-byte stack buffer for short padded strings, heap for larger.
                            let mut stack_buf = [0u8; 64];
                            let mut heap_buf = Vec::new();
                            let dst: &mut [u8] = if let Some(sub) = stack_buf.get_mut(..len_usize) {
                                sub
                            } else {
                                heap_buf.resize(len_usize, 0);
                                heap_buf.as_mut_slice()
                            };
                            // Pre-scan guaranteed valid padding; failure indicates an internal bug.
                            if !encode_fixed_ascii_padded(dst, s, pad_byte, justification) {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::InternalInvariant,
                                    "Fixed-binary ASCII padding rejected after pre-scan",
                                ));
                            }
                            self.writer.write_bytes(dst)?;
                        }
                    }
                    (
                        FixedBinaryScalarCodec::BinaryBcdCalendar { .. },
                        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_),
                    ) => {
                        // Look up compiled term metadata for calendar pattern/timezone properties.
                        let Some(step_term) = self.schema.semantic_term(step.term_id) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Term NodeId missing from compiled schema graph",
                            ));
                        };
                        // Format ISO-8601 string into stack buffer without heap allocation.
                        let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
                        let s = match val {
                            DfdlValue::DateTime(dt) => dt.as_str_in(&mut cal_buf),
                            DfdlValue::Date(d) => d.as_str_in(&mut cal_buf),
                            DfdlValue::Time(t) => t.as_str_in(&mut cal_buf),
                            _ => "",
                        };
                        self.unparse_binary_calendar_val(val, s, step_term)?;
                    }
                    _ => {
                        // Unreachable if `fixed_binary_value_fits_codec` stayed aligned with arms above.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Fixed-binary sequence value variant mismatch after pre-scan",
                        ));
                    }
                }
                // Advance to next validated infoset child occurrence.
                write_idx = write_idx.saturating_add(1);
            }
        }

        // Advance `child_cursor` and `total_element_count` by the exact number of validated items.
        self.child_cursor = self.child_cursor.saturating_add(scan_idx);
        *total_element_count = total_element_count.saturating_add(scan_idx);
        Ok(true)
    }
}

/// Checks whether `val` satisfies the type, bit-width, ASCII, and padding invariants required by
/// `codec` so `try_unparse_fixed_binary_sequence` can encode it without error fallback.
///
/// # Edge Cases
///
/// - **Integer widths `>= 64`**: short-circuit to `true` once the `DfdlSimpleType`/`DfdlValue`
///   variants match because all Rust scalar integer variants here are at most 64 bits wide.
/// - **Sub-64-bit signed integers**: compute `[-2^(bits - 1), 2^(bits - 1) - 1]` via `checked_shl`
///   in `i128` to avoid shift overflow when `bits == 0` or `bits == 63`.
/// - **Fixed ASCII strings**: reject non-ASCII strings, over-long strings, and short strings that
///   lack either `pad_byte` or an active `TextJustification` (`!= None`).
///
/// # Arguments
///
/// * `codec` - Precompiled fixed-binary scalar codec describing target type, width, and padding.
/// * `val` - Runtime `DfdlValue` extracted from the infoset element.
///
/// # Returns
///
/// `true` if `val` fits cleanly within `codec` (two's-complement signed bounds `[-2^(bits-1), 2^(bits-1)-1]`,
/// unsigned bounds `[0, 2^bits - 1]`, matching float/bool variant, valid padded ASCII length, or
/// matching BCD calendar type); `false` otherwise so the caller falls back to the general unparser.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Binary integers)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding and justification)
#[inline]
fn fixed_binary_value_fits_codec(
    codec: &dfdl_sir::semantic::FixedBinaryScalarCodec,
    val: &dfdl_core::infoset::DfdlValue,
) -> bool {
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    use dfdl_sir::semantic::FixedBinaryScalarCodec;
    use dfdl_sir::types::TextJustification;

    match *codec {
        FixedBinaryScalarCodec::Int {
            simple_type, bits, ..
        } => {
            // Check signed two's-complement range `[-2^(bits-1) .. 2^(bits-1) - 1]`.
            let fits_signed = |v: i128| -> bool {
                // Any Rust primitive integer up to `i64` fits in 64+ bits without truncation.
                if bits >= 64 {
                    return true;
                }
                // Compute `2^(bits - 1)` in `i128` safely with `checked_shl`.
                let half = 1i128
                    .checked_shl(u32::from(bits.saturating_sub(1)))
                    .unwrap_or(i128::MAX);
                let min = 0i128.saturating_sub(half);
                let max = half.saturating_sub(1);
                v >= min && v <= max
            };
            // Check unsigned range `[0 .. 2^bits - 1]`.
            let fits_unsigned = |v: u64| -> bool {
                // Any Rust primitive integer up to `u64` fits in 64+ bits without truncation.
                if bits >= 64 {
                    return true;
                }
                // `bits < 64` guarantees `(1u64 << bits)` never overflows.
                v <= (1u64 << u32::from(bits)).saturating_sub(1)
            };
            // Require exact `DfdlSimpleType` <-> `DfdlValue` variant pairing plus bit-width fit.
            match (simple_type, val) {
                // Signed integer types: widen to `i128` for uniform range validation.
                (DfdlSimpleType::Byte, DfdlValue::Byte(v)) => fits_signed(i128::from(*v)),
                (DfdlSimpleType::Short, DfdlValue::Short(v)) => fits_signed(i128::from(*v)),
                (DfdlSimpleType::Int, DfdlValue::Int(v)) => fits_signed(i128::from(*v)),
                (DfdlSimpleType::Long, DfdlValue::Long(v)) => fits_signed(i128::from(*v)),
                // Unsigned integer types: widen to `u64` for uniform bitmask validation.
                (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(v)) => {
                    fits_unsigned(u64::from(*v))
                }
                (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(v)) => {
                    fits_unsigned(u64::from(*v))
                }
                (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(v)) => {
                    fits_unsigned(u64::from(*v))
                }
                (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(v)) => fits_unsigned(*v),
                // Mismatched type/value variant falls back to general unparser error reporting.
                _ => false,
            }
        }
        // Single-value IEEE-754 float/double and binary boolean type checks.
        FixedBinaryScalarCodec::Float32 { .. } => matches!(val, DfdlValue::Float(_)),
        FixedBinaryScalarCodec::Float64 { .. } => matches!(val, DfdlValue::Double(_)),
        FixedBinaryScalarCodec::Bool { .. } => matches!(val, DfdlValue::Boolean(_)),
        // Accept ASCII strings matching `byte_len`, or shorter strings when padding is active.
        FixedBinaryScalarCodec::FixedAsciiString {
            byte_len,
            pad_byte,
            justification,
            ..
        } => matches!(
            val,
            DfdlValue::String(s)
                if s.is_ascii()
                    && usize::try_from(byte_len).ok().is_some_and(|len| {
                        // Exact-length strings need no padding; shorter strings require both
                        // `pad_byte` and a non-`None` `textStringJustification`.
                        s.len() == len
                            || (pad_byte.is_some()
                                && justification != TextJustification::None
                                && s.len() < len)
                    })
        ),
        // Require matching XSD calendar variant (`DateTime`, `Date`, or `Time`) for BCD layouts.
        FixedBinaryScalarCodec::BinaryBcdCalendar { simple_type, .. } => matches!(
            (simple_type, val),
            (DfdlSimpleType::DateTime, DfdlValue::DateTime(_))
                | (DfdlSimpleType::Date, DfdlValue::Date(_))
                | (DfdlSimpleType::Time, DfdlValue::Time(_))
        ),
    }
}
