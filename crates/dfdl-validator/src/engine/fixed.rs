//! Fixed-offset static validator execution engine (`exec_ops`).
//!
//! # Architecture Role
//!
//! Executes statically lowered [`ValidatorOp`] instructions directly over a byte slice
//! with overflow-checked bit bounds and transactional checkpoint/rollback isolation
//! across `TaggedChoice` branches.
//!
//! # Key Invariants
//!
//! - **Monotonic high-water mark**: `*consumed_bits` tracks the furthest verified physical bit
//!   offset across all executed scalar, skip, array, and choice-branch operations.
//! - **Transactional choice rollback**: `TaggedChoice` snapshots both `IndexedValueStore` and
//!   `ValidatorRuntime` issue counters before descending into the matching branch, rolling them
//!   back atomically if the branch fails with a [`ProcessingFailure`].
//! - **Fail-closed opcode dispatch**: cursor-only IPS v2 opcodes are rejected with
//!   [`ProcessingFailureKind::ImplementationLimit`] if ever encountered in a static plan.
//! - **Overflow-safe span checks**: every `base_bit_offset + bit_offset + bit_length` check
//!   guards against `usize` wraparound before comparing against `total_bits`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (Choice Dispatch Key)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::read_dispatch_int_key;
use dfdl_sir::types::NodeId;

use crate::plan::{ChoiceTagSource, ValidatorOp};

use super::scalar::{exec_scalar, map_slot_error_kind, read_bits_u64, ScalarExecCtx};
use super::{ProcessingFailure, ProcessingFailureKind, ValidatorConfig, ValidatorRuntime};

/// Immutable execution context threaded through fixed-offset validator operations.
pub(super) struct FixedExecCtx<'a> {
    /// Active diagnostic severity policy and issue cap.
    pub(super) config: &'a ValidatorConfig,
    /// Full message byte slice.
    pub(super) input: &'a [u8],
    /// Total input length in bits (`input.len() * 8`).
    pub(super) total_bits: usize,
    /// Active 0-based bit origin (non-zero inside fixed array occurrences).
    pub(super) base_bit_offset: usize,
}

/// Executes a slice of compiled `ValidatorOp` instructions relative to `base_bit_offset`.
///
/// Advances `consumed_bits` monotonically to track the furthest verified physical bit cursor.
/// Supports bounds-only field skipping, scalar decoding and constraint checks, fixed-count
/// array loops, and transactionally isolated `TaggedChoice` dispatch.
///
/// # Arguments
/// - `ops`: Sequential validation operations within the current container or choice branch.
/// - `config`: Active severity policy and issue cap.
/// - `rt`: Mutable runtime holding `IndexedValueStore` and diagnostic buffers.
/// - `input`: Full message byte slice.
/// - `total_bits`: Precomputed `input.len().saturating_mul(8)` upper bit bound.
/// - `base_bit_offset`: 0-based bit offset of the current array occurrence or root frame.
/// - `consumed_bits`: High-water mark of verified physical bits updated in place.
///
/// # Returns
/// `Ok(())` when all operations complete without a fatal processing error.
///
/// # Errors
/// Returns `Err(ProcessingFailure)` on buffer truncation (`Truncated`), unresolved or failing
/// choice branches (`NoMatchingChoiceBranch`), invalid `dfdlx:repValues` (`InvalidRepValue`),
/// invalid boolean representation (`InvalidBooleanRep`), or non-ASCII text (`NonAsciiChar`).
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and Optional Elements
pub(super) fn exec_ops(
    ops: &[ValidatorOp],
    ctx: &FixedExecCtx<'_>,
    rt: &mut ValidatorRuntime,
    consumed_bits: &mut usize,
) -> Result<(), ProcessingFailure> {
    let FixedExecCtx {
        config,
        input,
        total_bits,
        base_bit_offset,
    } = *ctx;
    // Execute each compiled instruction sequentially within the active frame/branch.
    for op in ops {
        match op {
            ValidatorOp::SkipCheckedBits {
                term_id,
                bit_offset,
                bit_length,
            } => {
                // Compute absolute bit span using checked addition to catch integer overflow cleanly.
                let abs_start = base_bit_offset.saturating_add(*bit_offset);
                let Some(abs_end) = abs_start.checked_add(*bit_length) else {
                    // Integer overflow in `abs_start + bit_length` means the required span cannot
                    // fit in any addressable buffer, so report `Truncated` at `abs_start`.
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: abs_start,
                        kind: ProcessingFailureKind::Truncated,
                    });
                };
                // Fail with `Truncated` if the skipped field extends past the end of `input`.
                if abs_end > total_bits {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: abs_start,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                // Advance the consumed-bit high-water mark to cover the verified span.
                *consumed_bits = (*consumed_bits).max(abs_end);
            }
            ValidatorOp::CheckScalar(sc) => {
                // Decode, optionally retain, and constraint-check a single scalar field.
                let end = exec_scalar(
                    sc,
                    &ScalarExecCtx {
                        config,
                        input,
                        total_bits,
                        base_bit_offset,
                    },
                    rt,
                )?;
                // Update high-water mark using the scalar's exclusive end bit offset.
                *consumed_bits = (*consumed_bits).max(end);
            }
            ValidatorOp::FixedArrayLoop {
                term_id,
                count,
                start_bit_offset,
                elem_bit_stride,
                elem_op,
            } => {
                // Verify the entire fixed-count array span fits within `input` upfront so a
                // short payload fails deterministically at `arr_start` before partial iteration.
                // Note: `count == 0` is already excluded by `ValidatorPlan` (`count >= 2`), and
                // `saturating_mul`/`saturating_add` safely clamp overflows above `total_bits`.
                // Do not count trailing inter-element alignment padding on the last element.
                let arr_start = base_bit_offset.saturating_add(*start_bit_offset);
                let last_end = arr_start
                    .saturating_add(elem_bit_stride.saturating_mul(count.saturating_sub(1)))
                    .saturating_add(elem_op.bit_length);
                let total_span = last_end.saturating_sub(arr_start);
                if last_end > total_bits {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: arr_start,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                // Execute the element template across each fixed occurrence at `elem_base`.
                // `elem_op.bit_offset` is compiled relative to the start of each occurrence.
                for idx in 0..*count {
                    // Advance occurrence origin by `idx * elem_bit_stride` bits.
                    let elem_base = arr_start.saturating_add(idx.saturating_mul(*elem_bit_stride));
                    let end = exec_scalar(
                        elem_op,
                        &ScalarExecCtx {
                            config,
                            input,
                            total_bits,
                            base_bit_offset: elem_base,
                        },
                        rt,
                    )?;
                    // Record element end bit so partial failure or non-strided tail is visible.
                    *consumed_bits = (*consumed_bits).max(end);
                }
                // Ensure the end of the final element (excluding trailing alignment) is consumed.
                *consumed_bits = (*consumed_bits).max(arr_start.saturating_add(total_span));
            }
            ValidatorOp::TaggedChoice {
                choice_term_id,
                tag_source,
                branches,
            } => {
                // Resolve the integer `choiceDispatchKey` from either a retained prior slot or
                // a bounded lookahead read from the wire.
                let tag_val: i128 = match tag_source {
                    ChoiceTagSource::Slot(slot) => read_dispatch_int_key(&rt.values, *slot)
                        // Treat missing/uninitialized/non-integer slot reads as choice dispatch failure.
                        .ok()
                        .flatten()
                        .ok_or(ProcessingFailure {
                            term_id: *choice_term_id,
                            bit_offset: *consumed_bits,
                            kind: ProcessingFailureKind::NoMatchingChoiceBranch,
                        })?,
                    ChoiceTagSource::LookAheadBits {
                        bit_offset: rel_bit,
                        bit_count,
                        bit_order,
                        ..
                    } => {
                        // Bounds-check the lookahead bit window before reading without advancing
                        // `consumed_bits` (per DFDL `dfdlx:lookAhead` non-consuming semantics).
                        let abs_bit = base_bit_offset.saturating_add(*rel_bit);
                        let bit_len = usize::from(*bit_count);
                        // Guard against `usize` overflow before comparing with `total_bits`.
                        let Some(abs_end) = abs_bit.checked_add(bit_len) else {
                            return Err(ProcessingFailure {
                                term_id: *choice_term_id,
                                bit_offset: abs_bit,
                                kind: ProcessingFailureKind::Truncated,
                            });
                        };
                        if abs_end > total_bits {
                            return Err(ProcessingFailure {
                                term_id: *choice_term_id,
                                bit_offset: abs_bit,
                                kind: ProcessingFailureKind::Truncated,
                            });
                        }
                        // Derive byte order from bit order so unsigned lookahead extraction matches
                        // Daffodil's `MostSignificantBitFirst` / `LeastSignificantBitFirst` layout.
                        let raw_byte_order = match bit_order {
                            BitOrder::MostSignificantBitFirst => ByteOrder::BigEndian,
                            BitOrder::LeastSignificantBitFirst => ByteOrder::LittleEndian,
                        };
                        // Extract unsigned lookahead bits and widen to `i128` for branch matching.
                        let raw =
                            read_bits_u64(input, abs_bit, bit_len, raw_byte_order, *bit_order);
                        i128::from(raw)
                    }
                };

                // Select the first branch whose exact key set or inclusive key ranges match `tag_val`.
                // Preserves schema declaration order when multiple branches could overlap.
                let matched = branches.iter().find(|br| {
                    br.exact_keys.contains(&tag_val)
                        || br
                            .key_ranges
                            .iter()
                            .any(|&(lo, hi)| tag_val >= lo && tag_val <= hi)
                });
                let Some(branch) = matched else {
                    // No `dfdl:choiceBranchKey` matched the evaluated dispatch key.
                    return Err(ProcessingFailure {
                        term_id: *choice_term_id,
                        bit_offset: *consumed_bits,
                        kind: ProcessingFailureKind::NoMatchingChoiceBranch,
                    });
                };

                // Transactional isolation across speculative choice execution: checkpoint both
                // the value-slot store and diagnostic counters so a failing branch leaves no side effects.
                let val_cp = rt.values.checkpoint().map_err(|err| ProcessingFailure {
                    term_id: *choice_term_id,
                    bit_offset: *consumed_bits,
                    kind: map_slot_error_kind(err),
                })?;
                // Snapshot diagnostic slice length and counters before descending into the branch.
                let issues_cp = rt.issues.len();
                let dropped_cp = rt.issues_dropped;
                let err_cnt_cp = rt.error_issue_count;
                let mut branch_consumed = *consumed_bits;
                match exec_ops(&branch.ops, ctx, rt, &mut branch_consumed) {
                    Ok(()) => {
                        // Commit retained slot writes made inside the winning branch.
                        if let Err((err, _)) = rt.values.commit(val_cp) {
                            return Err(ProcessingFailure {
                                term_id: *choice_term_id,
                                bit_offset: *consumed_bits,
                                kind: map_slot_error_kind(err),
                            });
                        }
                        // Advance cursor to cover both executed ops and any trailing branch padding.
                        *consumed_bits = branch_consumed
                            .max(base_bit_offset.saturating_add(branch.end_bit_offset));
                    }
                    Err(err) => {
                        // Roll back slot writes and restore diagnostic counters before propagating failure.
                        // Ensures failed branch attempts never leave stale XSD issues or slot mutations.
                        let _ = rt.values.rollback(val_cp);
                        rt.issues.truncate(issues_cp);
                        rt.issues_dropped = dropped_cp;
                        rt.error_issue_count = err_cnt_cp;
                        return Err(err);
                    }
                }
            }
            // Cursor-only IPS v2 opcodes are unreachable on static plans; fail closed defensively.
            _ => {
                return Err(ProcessingFailure {
                    term_id: NodeId(0),
                    bit_offset: *consumed_bits,
                    kind: ProcessingFailureKind::ImplementationLimit,
                });
            }
        }
    }
    Ok(())
}
