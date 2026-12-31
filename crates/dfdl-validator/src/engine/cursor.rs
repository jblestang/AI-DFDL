//! Cursor-relative IPS v2 bytecode execution engine (`exec_cursor_ops`).
//!
//! # Architecture Role
//!
//! Executes cursor-relative [`ValidatorOp`] sequences produced by
//! [`ValidatorPlan::compile_protocol_inspector`] directly over `&[u8]` without allocating an
//! infoset tree. Unlike the static fixed-offset engine ([`super::fixed`]), every instruction
//! advances or checks a mutable `cursor` bounded strictly by an enclosing `frame_end`.
//!
//! # Execution Guarantees
//!
//! - **Anti-DoS resource bounds**: dynamic explicit lengths (`eval_dynamic_bits`) and dynamic
//!   array iteration counts (`DynamicArrayLoop`, `ParsedPatternArrayLoop`) are clamped against
//!   [`CursorExecCtx::max_dynamic_bits`] and [`CursorExecCtx::max_dynamic_occurs`], failing
//!   deterministically with [`ProcessingFailureKind::ImplementationLimit`] when exceeded.
//! - **Strict frame isolation**: `DynamicBoundedFrame` computes a sub-frame boundary
//!   `sub_end = cursor + len_bits <= frame_end`, executes its inner body strictly within
//!   `[cursor .. sub_end]`, and advances the outer cursor to `sub_end` upon success.
//! - **Transactional rollback**: `CursorTaggedChoice` checkpoints both `IndexedValueStore`
//!   and diagnostic counters before entering the chosen branch; any fatal branch failure rolls
//!   back all speculative slot writes and recorded XSD issues cleanly.
//! - **Checked arithmetic**: every offset, length multiplication, and loop stride uses checked
//!   or saturating arithmetic so malformed payloads cannot panic or wrap around `usize`.
//! - **Zero steady-state heap allocation**: all temporary state resides on the Rust stack or
//!   within preallocated `ValidatorRuntime` buffers (`values`, `issues`, `regex_scratch`).
//!
//! # Supported Opcodes
//!
//! - `AlignCursor`: aligns `cursor` up to `alignment_bits`, rejecting misaligned manual boundaries.
//! - `SkipRelativeBits`: advances `cursor` by a fixed bit span within `frame_end`.
//! - `DynamicSkip`: evaluates a `SlotExpr` length in `unit_bits` and advances `cursor`.
//! - `CheckStaticBytes`: matches an exact byte-aligned literal prefix (e.g. `dfdl:initiator`).
//! - `CheckRelativeScalar`: invokes [`exec_scalar`] relative to the current cursor.
//! - `CheckBcdCalendar`: validates strict packed BCD calendar bytes via `dfdl-kernel`.
//! - `CheckSlotExpr`: evaluates a pure boolean `SlotExpr` predicate (DFDL assertion).
//! - `DynamicBoundedFrame`: executes nested ops inside an explicit dynamically sized sub-frame.
//! - `DynamicArrayLoop` / `ParsedPatternArrayLoop`: iterates bounded dynamic arrays.
//! - `CursorTaggedChoice`: dispatches on a retained slot or bounded lookahead bit window.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Processing Errors)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Element Length Properties)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (Choice Dispatch Key)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::read_dispatch_int_key;
use dfdl_kernel::shared::binary_scalar::decode_bcd_layout_arena_strict_with_reference_year;
use dfdl_sir::semantic::{ValidationCheckKind, ValidationSeverity};
use dfdl_sir::types::NodeId;

use crate::expr::SlotExpr;
use crate::plan::{ChoiceTagSource, ValidatorOp};

use super::scalar::{exec_scalar, map_slot_error_kind, read_bits_u64, ScalarExecCtx};
use super::{ProcessingFailure, ProcessingFailureKind, ValidatorConfig, ValidatorRuntime};

/// Immutable execution context threaded through cursor-relative IPS v2 operations.
pub(super) struct CursorExecCtx<'a> {
    /// Active severity policy and issue cap.
    pub(super) config: &'a ValidatorConfig,
    /// Full message byte slice.
    pub(super) input: &'a [u8],
    /// Anti-DoS upper bound on dynamic array occurrences.
    pub(super) max_dynamic_occurs: usize,
    /// Anti-DoS upper bound on dynamic explicit-length frames/payloads in bits.
    pub(super) max_dynamic_bits: usize,
}

/// Evaluates an integer `SlotExpr` as a physical bit count for cursor-relative operations.
///
/// # Arguments
/// - `term_id`: Owning schema term identifier used in failure diagnostics.
/// - `cursor`: Current 0-based bit offset reported on failure.
/// - `len_expr`: Precompiled bytecode expression producing a length in `unit_bits`.
/// - `unit_bits`: Bit multiplier (`1` for bits, `8` for bytes/ASCII chars).
/// - `ctx`: Execution context supplying the anti-DoS `max_dynamic_bits` ceiling.
/// - `rt`: Validator runtime owning the active `IndexedValueStore`.
///
/// # Errors
/// - [`ProcessingFailureKind::InvalidLength`] if evaluation fails, returns a negative value,
///   or overflows `usize`.
/// - [`ProcessingFailureKind::ImplementationLimit`] if the resulting bit count exceeds
///   `ctx.max_dynamic_bits`.
fn eval_dynamic_bits(
    term_id: NodeId,
    cursor: usize,
    len_expr: &SlotExpr,
    unit_bits: usize,
    ctx: &CursorExecCtx<'_>,
    rt: &ValidatorRuntime,
) -> Result<usize, ProcessingFailure> {
    let Some(raw) = len_expr.eval_int(&rt.values) else {
        return Err(ProcessingFailure {
            term_id,
            bit_offset: cursor,
            kind: ProcessingFailureKind::InvalidLength,
        });
    };
    if raw < 0 {
        return Err(ProcessingFailure {
            term_id,
            bit_offset: cursor,
            kind: ProcessingFailureKind::InvalidLength,
        });
    }
    let units = usize::try_from(raw).map_err(|_| ProcessingFailure {
        term_id,
        bit_offset: cursor,
        kind: ProcessingFailureKind::InvalidLength,
    })?;
    let bits = units.checked_mul(unit_bits).ok_or(ProcessingFailure {
        term_id,
        bit_offset: cursor,
        kind: ProcessingFailureKind::InvalidLength,
    })?;
    if bits > ctx.max_dynamic_bits {
        return Err(ProcessingFailure {
            term_id,
            bit_offset: cursor,
            kind: ProcessingFailureKind::ImplementationLimit,
        });
    }
    Ok(bits)
}

/// Resolves a `ChoiceTagSource` integer dispatch key relative to the active cursor and `frame_end`.
///
/// Supports both retained-slot keys (`ChoiceTagSource::Slot`) and bounded lookahead bit
/// windows (`ChoiceTagSource::LookAheadBits`), deriving byte order from the configured bit
/// order for lookahead reads without advancing `cursor`.
///
/// # Errors
/// - [`ProcessingFailureKind::NoMatchingChoiceBranch`] when a referenced slot is missing,
///   uninitialized, or non-integer.
/// - [`ProcessingFailureKind::Truncated`] when a lookahead window overflows `usize` or extends
///   past `frame_end`.
fn resolve_cursor_tag(
    choice_term_id: NodeId,
    tag_source: &ChoiceTagSource,
    cursor: usize,
    frame_end: usize,
    input: &[u8],
    rt: &ValidatorRuntime,
) -> Result<i128, ProcessingFailure> {
    match tag_source {
        ChoiceTagSource::Slot(slot) => read_dispatch_int_key(&rt.values, *slot)
            .ok()
            .flatten()
            .ok_or(ProcessingFailure {
                term_id: choice_term_id,
                bit_offset: cursor,
                kind: ProcessingFailureKind::NoMatchingChoiceBranch,
            }),
        ChoiceTagSource::LookAheadBits {
            bit_offset: rel_bit,
            bit_count,
            bit_order,
            ..
        } => {
            let abs_bit = cursor.saturating_add(*rel_bit);
            let bit_len = usize::from(*bit_count);
            let Some(abs_end) = abs_bit.checked_add(bit_len) else {
                return Err(ProcessingFailure {
                    term_id: choice_term_id,
                    bit_offset: abs_bit,
                    kind: ProcessingFailureKind::Truncated,
                });
            };
            if abs_end > frame_end {
                return Err(ProcessingFailure {
                    term_id: choice_term_id,
                    bit_offset: abs_bit,
                    kind: ProcessingFailureKind::Truncated,
                });
            }
            let raw_byte_order = match bit_order {
                BitOrder::MostSignificantBitFirst => ByteOrder::BigEndian,
                BitOrder::LeastSignificantBitFirst => ByteOrder::LittleEndian,
            };
            Ok(i128::from(read_bits_u64(
                input,
                abs_bit,
                bit_len,
                raw_byte_order,
                *bit_order,
            )))
        }
    }
}

/// Executes cursor-relative IPS v2 operations strictly within `[cursor .. frame_end]`.
///
/// Advances `*cursor` monotonically as alignment padding, relative/dynamic skips, literal
/// prefixes, scalars, BCD calendars, bounded sub-frames, dynamic arrays, and choice branches
/// complete. Every nested frame and choice branch preserves strict bounds containment and
/// transactional rollback semantics.
///
/// # Arguments
/// - `ops`: Compiled cursor-mode instruction sequence to execute.
/// - `ctx`: Shared input slice, severity policy, and anti-DoS resource ceilings.
/// - `rt`: Mutable validator runtime holding retained slots, diagnostics, and regex scratch.
/// - `frame_end`: Exclusive upper bit boundary of the active frame or full buffer.
/// - `cursor`: Mutable 0-based bit position advanced across consumed wire bits.
///
/// # Errors
/// Returns [`ProcessingFailure`] on truncation, misaligned manual boundaries, failed literal
/// prefixes, invalid BCD calendars, failed `SlotExpr` assertions, unmatched choice branches,
/// invalid dynamic lengths, or exceeded dynamic caps.
pub(super) fn exec_cursor_ops(
    ops: &[ValidatorOp],
    ctx: &CursorExecCtx<'_>,
    rt: &mut ValidatorRuntime,
    frame_end: usize,
    cursor: &mut usize,
) -> Result<(), ProcessingFailure> {
    for op in ops {
        match op {
            ValidatorOp::AlignCursor {
                term_id,
                alignment_bits,
                manual,
            } => {
                if *alignment_bits > 1 {
                    let rem = cursor.checked_rem(*alignment_bits).unwrap_or(0);
                    if rem != 0 {
                        if *manual {
                            return Err(ProcessingFailure {
                                term_id: *term_id,
                                bit_offset: *cursor,
                                kind: ProcessingFailureKind::AlignmentError,
                            });
                        }
                        let pad = alignment_bits.saturating_sub(rem);
                        let next = cursor.checked_add(pad).ok_or(ProcessingFailure {
                            term_id: *term_id,
                            bit_offset: *cursor,
                            kind: ProcessingFailureKind::Truncated,
                        })?;
                        if next > frame_end {
                            return Err(ProcessingFailure {
                                term_id: *term_id,
                                bit_offset: *cursor,
                                kind: ProcessingFailureKind::Truncated,
                            });
                        }
                        *cursor = next;
                    }
                }
            }
            ValidatorOp::MatchConstBytes { term_id, expected } => {
                if !cursor.is_multiple_of(8) {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::AlignmentError,
                    });
                }
                let byte_pos = *cursor / 8;
                let byte_len = expected.len();
                let bit_len = byte_len.checked_mul(8).ok_or(ProcessingFailure {
                    term_id: *term_id,
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::Truncated,
                })?;
                let end_bits = cursor.checked_add(bit_len).ok_or(ProcessingFailure {
                    term_id: *term_id,
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::Truncated,
                })?;
                if end_bits > frame_end {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                let slice = byte_pos
                    .checked_add(byte_len)
                    .and_then(|end| ctx.input.get(byte_pos..end))
                    .ok_or(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    })?;
                if slice != expected.as_slice() {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::DelimiterMismatch,
                    });
                }
                *cursor = end_bits;
            }
            ValidatorOp::SkipRelativeBits {
                term_id,
                bit_length,
            } => {
                let end = cursor.checked_add(*bit_length).ok_or(ProcessingFailure {
                    term_id: *term_id,
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::Truncated,
                })?;
                if end > frame_end {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                *cursor = end;
            }
            ValidatorOp::CheckRelativeScalar(sc) => {
                let end = exec_scalar(
                    sc,
                    &ScalarExecCtx {
                        config: ctx.config,
                        input: ctx.input,
                        total_bits: frame_end,
                        base_bit_offset: *cursor,
                    },
                    rt,
                )?;
                *cursor = end;
            }
            ValidatorOp::CheckBcdCalendar { term_id, layout } => {
                if !cursor.is_multiple_of(8) {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::AlignmentError,
                    });
                }
                let byte_pos = *cursor / 8;
                let byte_len = usize::from(layout.byte_len);
                let bit_len = byte_len.saturating_mul(8);
                let end_bits = cursor.checked_add(bit_len).ok_or(ProcessingFailure {
                    term_id: *term_id,
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::Truncated,
                })?;
                if end_bits > frame_end {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                let slice = byte_pos
                    .checked_add(byte_len)
                    .and_then(|end| ctx.input.get(byte_pos..end))
                    .ok_or(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    })?;
                if decode_bcd_layout_arena_strict_with_reference_year(layout, slice, None).is_err()
                {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::InvalidBcdCalendar,
                    });
                }
                *cursor = end_bits;
            }
            ValidatorOp::DynamicSkip {
                term_id,
                len_expr,
                unit_bits,
                is_ascii,
                error_on_non_ascii,
            } => {
                let bits = eval_dynamic_bits(*term_id, *cursor, len_expr, *unit_bits, ctx, rt)?;
                let end_bits = cursor.checked_add(bits).ok_or(ProcessingFailure {
                    term_id: *term_id,
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::Truncated,
                })?;
                if end_bits > frame_end {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                if *is_ascii {
                    if !cursor.is_multiple_of(8) || !bits.is_multiple_of(8) {
                        return Err(ProcessingFailure {
                            term_id: *term_id,
                            bit_offset: *cursor,
                            kind: ProcessingFailureKind::AlignmentError,
                        });
                    }
                    if *error_on_non_ascii {
                        let byte_pos = *cursor / 8;
                        let byte_len = bits / 8;
                        let slice = byte_pos
                            .checked_add(byte_len)
                            .and_then(|end| ctx.input.get(byte_pos..end))
                            .ok_or(ProcessingFailure {
                                term_id: *term_id,
                                bit_offset: *cursor,
                                kind: ProcessingFailureKind::Truncated,
                            })?;
                        if !slice.is_ascii() {
                            return Err(ProcessingFailure {
                                term_id: *term_id,
                                bit_offset: *cursor,
                                kind: ProcessingFailureKind::NonAsciiChar,
                            });
                        }
                    }
                }
                *cursor = end_bits;
            }
            ValidatorOp::ExplicitLengthFrame {
                term_id,
                fixed_bits,
                len_expr,
                unit_bits,
                body,
            } => {
                let frame_bits = if let Some(fb) = fixed_bits {
                    *fb
                } else if let Some(ref expr) = len_expr {
                    eval_dynamic_bits(*term_id, *cursor, expr, *unit_bits, ctx, rt)?
                } else {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::InvalidLength,
                    });
                };
                let sub_end = cursor.checked_add(frame_bits).ok_or(ProcessingFailure {
                    term_id: *term_id,
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::Truncated,
                })?;
                if sub_end > frame_end {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                let mut inner_cursor = *cursor;
                exec_cursor_ops(body, ctx, rt, sub_end, &mut inner_cursor)?;
                // DFDL §12.3: explicit-length frame consumes its declared span including fill bytes.
                *cursor = sub_end;
            }
            ValidatorOp::DynamicArrayLoop {
                term_id,
                count_expr,
                min_occurs,
                max_occurs,
                body,
            } => {
                let Some(raw) = count_expr.eval_int(&rt.values) else {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::InvalidLength,
                    });
                };
                if raw < 0 {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::InvalidLength,
                    });
                }
                let count = usize::try_from(raw).map_err(|_| ProcessingFailure {
                    term_id: *term_id,
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::InvalidLength,
                })?;
                if count > ctx.max_dynamic_occurs {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::ImplementationLimit,
                    });
                }
                if count < *min_occurs || max_occurs.is_some_and(|m| count > m) {
                    rt.push_issue(
                        ctx.config.max_issues,
                        *term_id,
                        ValidationCheckKind::Facet,
                        ctx.config.xsd_facet_severity,
                        Some(*cursor / 8),
                    );
                }
                for _ in 0..count {
                    exec_cursor_ops(body, ctx, rt, frame_end, cursor)?;
                }
            }
            ValidatorOp::ParsedArrayLoop {
                term_id,
                min_occurs,
                max_occurs,
                dot_discriminator,
                body,
            } => {
                let hard_cap = max_occurs
                    .unwrap_or(ctx.max_dynamic_occurs)
                    .min(ctx.max_dynamic_occurs);
                let mut occ_count = 0usize;
                while occ_count < hard_cap {
                    if *cursor >= frame_end {
                        break;
                    }
                    let saved_cursor = *cursor;
                    let val_cp = rt.values.checkpoint().map_err(|err| ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: map_slot_error_kind(err),
                    })?;
                    let issues_cp = rt.issues.len();
                    let dropped_cp = rt.issues_dropped;
                    let err_cnt_cp = rt.error_issue_count;
                    match exec_cursor_ops(body, ctx, rt, frame_end, cursor) {
                        Ok(()) => {
                            if let Err((err, _)) = rt.values.commit(val_cp) {
                                return Err(ProcessingFailure {
                                    term_id: *term_id,
                                    bit_offset: *cursor,
                                    kind: map_slot_error_kind(err),
                                });
                            }
                            if *cursor == saved_cursor {
                                // Zero-progress guard prevents infinite loops on empty bodies.
                                break;
                            }
                            occ_count = occ_count.saturating_add(1);
                        }
                        Err(pf) => {
                            let _ = rt.values.rollback(val_cp);
                            rt.issues.truncate(issues_cp);
                            rt.issues_dropped = dropped_cp;
                            rt.error_issue_count = err_cnt_cp;
                            *cursor = saved_cursor;
                            // Under `testPattern="."` discriminator, any remaining byte commits
                            // the occurrence so failure aborts instead of terminating the array.
                            if *dot_discriminator || occ_count < *min_occurs {
                                return Err(pf);
                            }
                            break;
                        }
                    }
                }
                if occ_count < *min_occurs {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                if *cursor < frame_end
                    && occ_count >= ctx.max_dynamic_occurs
                    && max_occurs.is_none_or(|m| occ_count < m)
                {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::ImplementationLimit,
                    });
                }
            }
            ValidatorOp::CheckPredicate {
                term_id,
                expr,
                recoverable,
            } => {
                if expr.eval_bool(&rt.values) != Some(true) {
                    if *recoverable {
                        rt.push_issue(
                            ctx.config.max_issues,
                            *term_id,
                            ValidationCheckKind::Facet,
                            ValidationSeverity::Error,
                            Some(*cursor / 8),
                        );
                    } else {
                        return Err(ProcessingFailure {
                            term_id: *term_id,
                            bit_offset: *cursor,
                            kind: ProcessingFailureKind::AssertionFailed,
                        });
                    }
                }
            }
            ValidatorOp::CursorTaggedChoice {
                choice_term_id,
                tag_source,
                branches,
            } => {
                let tag_val = resolve_cursor_tag(
                    *choice_term_id,
                    tag_source,
                    *cursor,
                    frame_end,
                    ctx.input,
                    rt,
                )?;
                let Some(branch) = branches.iter().find(|br| {
                    br.exact_keys.contains(&tag_val)
                        || br
                            .key_ranges
                            .iter()
                            .any(|&(lo, hi)| tag_val >= lo && tag_val <= hi)
                }) else {
                    return Err(ProcessingFailure {
                        term_id: *choice_term_id,
                        bit_offset: *cursor,
                        kind: ProcessingFailureKind::NoMatchingChoiceBranch,
                    });
                };
                let saved_cursor = *cursor;
                let val_cp = rt.values.checkpoint().map_err(|err| ProcessingFailure {
                    term_id: *choice_term_id,
                    bit_offset: *cursor,
                    kind: map_slot_error_kind(err),
                })?;
                let issues_cp = rt.issues.len();
                let dropped_cp = rt.issues_dropped;
                let err_cnt_cp = rt.error_issue_count;
                match exec_cursor_ops(&branch.ops, ctx, rt, frame_end, cursor) {
                    Ok(()) => {
                        if let Err((err, _)) = rt.values.commit(val_cp) {
                            return Err(ProcessingFailure {
                                term_id: *choice_term_id,
                                bit_offset: *cursor,
                                kind: map_slot_error_kind(err),
                            });
                        }
                    }
                    Err(err) => {
                        let _ = rt.values.rollback(val_cp);
                        rt.issues.truncate(issues_cp);
                        rt.issues_dropped = dropped_cp;
                        rt.error_issue_count = err_cnt_cp;
                        *cursor = saved_cursor;
                        return Err(err);
                    }
                }
            }
            // Static-only ops are unreachable on cursor plans; fail closed defensively.
            _ => {
                return Err(ProcessingFailure {
                    term_id: NodeId(0),
                    bit_offset: *cursor,
                    kind: ProcessingFailureKind::ImplementationLimit,
                });
            }
        }
    }
    Ok(())
}

