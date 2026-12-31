//! Scalar wire decoding, slot retention, and XSD facet/fixed verification helpers.
//!
//! # Architecture Role
//!
//! Provides the leaf decoding kernel (`exec_scalar`) invoked by both the static fixed-offset
//! engine ([`super::fixed`]) and the cursor-relative IPS v2 engine ([`super::cursor`]), plus
//! shared bit-extraction, range-checking, boolean-representation, and slot-write primitives.
//!
//! # Key Invariants
//!
//! - **Normative vs. XSD diagnostic separation**: truncation, invalid `dfdlx:repValues`,
//!   invalid boolean representations, and non-ASCII bytes in `AsciiString` abort immediately as
//!   [`ProcessingFailure`]; XSD `fixed`, `enumeration`, `pattern`, and range violations emit
//!   severity-configurable `ValidationIssue` diagnostics and continue validating.
//! - **Exact endian & bit-order fidelity**: byte-aligned 8/16/32/64-bit integer reads use
//!   direct endian array loads, while unaligned or odd-width fields fall back to exact
//!   MSB-first / LSB-first bit-by-bit extraction in [`read_bits_u64`].
//! - **NaN-safe floating-point facets**: [`check_f64_range`] explicitly rejects IEEE 754 `NaN`
//!   so ordered XSD range facets never pass silently due to unordered comparisons.
//! - **No silent masking of boolean reps**: [`decode_binary_bool`] rejects explicit
//!   `trueRep`/`falseRep` constants that fall outside the field's bit width.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Byte Order and Bit Order)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Numbers)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets)

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::{CompactScalar, SlotError};
use dfdl_kernel::shared::binary_scalar::trim_fixed_ascii_slice;
use dfdl_sir::semantic::ValidationCheckKind;
use dfdl_sir::types::{BinaryBooleanRep, NodeId};

use crate::plan::{ScalarCheckOp, ScalarConst, ScalarRange, WireKind};

use super::{ProcessingFailure, ProcessingFailureKind, ValidatorConfig, ValidatorRuntime};

/// Immutable wire and policy context passed to [`exec_scalar`].
pub(super) struct ScalarExecCtx<'a> {
    /// Active diagnostic severity policy and issue cap.
    pub(super) config: &'a ValidatorConfig,
    /// Full message byte slice.
    pub(super) input: &'a [u8],
    /// Upper bound bit offset (total buffer bits or active frame end).
    pub(super) total_bits: usize,
    /// Active 0-based origin added to `sc.bit_offset`.
    pub(super) base_bit_offset: usize,
}

/// Validates and optionally retains a single scalar field described by `sc`.
///
/// Checks bit bounds against `total_bits`, extracts the physical representation according to
/// `sc.wire_kind`, writes to `sc.retain_slot` if required by downstream expressions, enforces
/// normative representation rules (`dfdlx:repValues`, binary boolean reps, 7-bit `US-ASCII`),
/// and records configurable XSD `fixed`, `enumeration`, and numeric range facet issues.
///
/// # Arguments
/// - `sc`: Compiled scalar check plan containing relative bit offset, width, endianness, and facets.
/// - `config`: Diagnostic severity and issue-retention configuration.
/// - `rt`: Mutable validator runtime storing retained slots and recorded issues.
/// - `input`: Full message byte slice.
/// - `total_bits`: Total length of `input` in bits (`input.len().saturating_mul(8)`).
/// - `base_bit_offset`: 0-based base bit offset added to `sc.bit_offset` (nonzero inside array loops).
///
/// # Returns
/// `Ok(abs_end)`, the exclusive 0-based end bit offset (`base_bit_offset + sc.bit_offset + sc.bit_length`).
///
/// # Errors
/// Returns `Err(ProcessingFailure)` with:
/// - `Truncated` when the scalar span overflows `usize` or exceeds `total_bits`.
/// - `InvalidRepValue` when an integer's wire value is absent from `sc.rep_values`.
/// - `InvalidBooleanRep` when a boolean matches neither configured integer rep.
/// - `NonAsciiChar` when an `AsciiString` contains a byte `> 0x7F`.
/// - `NoMatchingChoiceBranch` if retaining a slot overflows `IndexedValueStore` limits.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — Simple Types
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Binary Numbers
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary Booleans
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Constraining Facets
pub(super) fn exec_scalar(
    sc: &ScalarCheckOp,
    ctx: &ScalarExecCtx<'_>,
    rt: &mut ValidatorRuntime,
) -> Result<usize, ProcessingFailure> {
    let ScalarExecCtx {
        config,
        input,
        total_bits,
        base_bit_offset,
    } = *ctx;
    // Resolve absolute bit span [abs_start, abs_end) and reject overflow or buffer truncation.
    let abs_start = base_bit_offset.saturating_add(sc.bit_offset);
    let Some(abs_end) = abs_start.checked_add(sc.bit_length) else {
        // Overflow on `abs_start + sc.bit_length` indicates an unaddressable span -> `Truncated`.
        return Err(ProcessingFailure {
            term_id: sc.term_id,
            bit_offset: abs_start,
            kind: ProcessingFailureKind::Truncated,
        });
    };
    if abs_end > total_bits {
        // Input slice ended before the full `sc.bit_length` width was available.
        return Err(ProcessingFailure {
            term_id: sc.term_id,
            bit_offset: abs_start,
            kind: ProcessingFailureKind::Truncated,
        });
    }

    let err_cnt_before = rt.error_issue_count;
    // Diagnostic byte position rounds down to the containing 0-based byte index.
    let byte_pos = Some(abs_start / 8);
    match sc.wire_kind {
        WireKind::Int { signed } => {
            // Read up to 64 wire bits in configured byte/bit order.
            let raw = read_bits_u64(input, abs_start, sc.bit_length, sc.byte_order, sc.bit_order);
            // Sign-extend narrow (2..=63 bit) signed two's-complement values via left/arithmetic-right
            // shift; 1-bit signed values are not sign-extended (`1` -> `+1`) while remaining
            // `CompactScalar::Signed`, matching `dfdl_kernel::shared::binary_scalar::sign_extend` (`AUD-H08`).
            let val_i128 = if signed {
                let signed_i64 = if sc.bit_length > 1 && sc.bit_length < 64 {
                    // Shift the sign bit into bit 63, then arithmetic-shift right to sign-extend to `i64`.
                    let shift = 64usize.saturating_sub(sc.bit_length);
                    ((raw.wrapping_shl(shift as u32)) as i64) >> shift
                } else {
                    raw as i64
                };
                // Retain decoded signed integer if referenced by a downstream `choiceDispatchKey`.
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(
                        rt,
                        sc.term_id,
                        abs_start,
                        slot,
                        CompactScalar::Signed(signed_i64),
                    )?;
                }
                i128::from(signed_i64)
            } else {
                // Unsigned integer (or zero-width degenerate case): retain raw `u64` and widen to `i128`.
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(
                        rt,
                        sc.term_id,
                        abs_start,
                        slot,
                        CompactScalar::Unsigned(raw),
                    )?;
                }
                i128::from(raw)
            };

            // Normative `dfdlx:repType`/`repValues` check runs before XSD facets and fails
            // immediately as a fatal `ProcessingFailure::InvalidRepValue`.
            if let Some(ref rep_vals) = sc.rep_values {
                if !rep_vals.contains(&val_i128) {
                    return Err(ProcessingFailure {
                        term_id: sc.term_id,
                        bit_offset: abs_start,
                        kind: ProcessingFailureKind::InvalidRepValue,
                    });
                }
            }
            // Check optional `xs:element/@fixed` integer equality.
            if let Some(ScalarConst::Int(exp)) = sc.fixed {
                // Record a configurable `FixedValue` diagnostic and continue checking remaining facets.
                if val_i128 != exp {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::FixedValue,
                        config.xsd_fixed_severity,
                        byte_pos,
                    );
                }
            }
            // Check optional `xs:enumeration` membership across integer constants.
            if let Some(ref enums) = sc.enumeration {
                // Emit a `Facet` issue if no `ScalarConst::Int` candidate equals `val_i128`.
                if !enums
                    .iter()
                    .any(|e| matches!(e, ScalarConst::Int(ev) if *ev == val_i128))
                {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_enum_severity,
                        byte_pos,
                    );
                }
            }
            // Check optional `min/maxInclusive` and `min/maxExclusive` integer bounds.
            if let Some(range) = sc.range {
                // Emit a `Facet` issue with `xsd_facet_severity` when `val_i128` falls outside bounds.
                if !check_i128_range(val_i128, range) {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_facet_severity,
                        byte_pos,
                    );
                }
            }
        }
        WireKind::Float32 | WireKind::Float64 => {
            // Reinterpret raw IEEE 754 bit patterns as `f32` or `f64` and widen to `f64` for facet checks.
            let raw = read_bits_u64(input, abs_start, sc.bit_length, sc.byte_order, sc.bit_order);
            let fval = if matches!(sc.wire_kind, WireKind::Float32) {
                // Low 32 bits hold the IEEE 754 single-precision bit pattern from `read_bits_u64`.
                let f = f32::from_bits(raw as u32);
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(
                        rt,
                        sc.term_id,
                        abs_start,
                        slot,
                        CompactScalar::Float32(f),
                    )?;
                }
                // Widen losslessly to `f64` so all downstream float facet checks share one code path.
                f64::from(f)
            } else {
                // Full 64 bits hold the IEEE 754 double-precision bit pattern.
                let f = f64::from_bits(raw);
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(
                        rt,
                        sc.term_id,
                        abs_start,
                        slot,
                        CompactScalar::Float64(f),
                    )?;
                }
                f
            };
            // Check `fixed` using exact IEEE 754 equality + NaN==NaN matching
            // `dfdl_values_logically_equal` (`AUD-02`).
            if let Some(ScalarConst::Float(exp)) = sc.fixed {
                let matches_fixed = fval == exp || (fval.is_nan() && exp.is_nan());
                if !matches_fixed {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::FixedValue,
                        config.xsd_fixed_severity,
                        byte_pos,
                    );
                }
            }
            // Check `xs:enumeration` membership using IEEE 754 equality + NaN==NaN matching
            // `dfdl_values_logically_equal` (`AUD-02`).
            if let Some(ref enums) = sc.enumeration {
                if !enums.iter().any(|e| {
                    matches!(
                        e,
                        ScalarConst::Float(ev)
                            if *ev == fval || (ev.is_nan() && fval.is_nan())
                    )
                }) {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_enum_severity,
                        byte_pos,
                    );
                }
            }
            // Check numeric range bounds (rejects `NaN` and out-of-range finite/infinite values).
            if let Some(range) = sc.range {
                // Emit a `Facet` issue if `fval` is `NaN` or violates any active range bound.
                if !check_f64_range(fval, range) {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_facet_severity,
                        byte_pos,
                    );
                }
            }
        }
        WireKind::Bool {
            true_rep,
            false_rep,
        } => {
            // Decode raw integer bits against `dfdl:binaryBooleanTrueRep` and `FalseRep`.
            let raw = read_bits_u64(input, abs_start, sc.bit_length, sc.byte_order, sc.bit_order);
            let bval = decode_binary_bool(raw, sc.bit_length, true_rep, false_rep).ok_or(
                // Unrecognized wire value when both explicit true/false reps are configured.
                ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::InvalidBooleanRep,
                },
            )?;
            // Retain decoded boolean if needed by downstream expressions.
            if let Some(slot) = sc.retain_slot {
                write_retained_slot(rt, sc.term_id, abs_start, slot, CompactScalar::Bool(bval))?;
            }
            // Check optional `xs:element/@fixed` boolean value.
            if let Some(ScalarConst::Bool(exp)) = sc.fixed {
                if bval != exp {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::FixedValue,
                        config.xsd_fixed_severity,
                        byte_pos,
                    );
                }
            }
            // Check optional `xs:enumeration` boolean facet membership (`VAL-6`).
            if let Some(ref enums) = sc.enumeration {
                if !enums
                    .iter()
                    .any(|e| matches!(e, ScalarConst::Bool(ev) if *ev == bval))
                {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_enum_severity,
                        byte_pos,
                    );
                }
            }
        }
        WireKind::HexBinary => {
            // `HexBinary` fields are byte-aligned; slice directly from `input` without copying.
            let byte_start = abs_start / 8;
            let byte_len = sc.bit_length / 8;
            // Re-verify byte slice bounds using `checked_add` to prevent arithmetic wrap-around.
            let slice = byte_start
                .checked_add(byte_len)
                .and_then(|end| input.get(byte_start..end))
                .ok_or(ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::Truncated,
                })?;
            // Store zero-copy byte range handle `[byte_start..byte_start + byte_len]` if retained.
            if let Some(slot) = sc.retain_slot {
                write_retained_slot(
                    rt,
                    sc.term_id,
                    abs_start,
                    slot,
                    CompactScalar::ByteRange {
                        start: byte_start,
                        len: byte_len,
                    },
                )?;
            }
            // Check exact byte equality for `xs:element/@fixed`.
            if let Some(ScalarConst::Bytes(ref exp)) = sc.fixed {
                if slice != exp.as_slice() {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::FixedValue,
                        config.xsd_fixed_severity,
                        byte_pos,
                    );
                }
            }
            // Check `xs:enumeration` membership against precompiled byte slices.
            if let Some(ref enums) = sc.enumeration {
                if !enums
                    .iter()
                    .any(|e| matches!(e, ScalarConst::Bytes(ref ev) if slice == ev.as_slice()))
                {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_enum_severity,
                        byte_pos,
                    );
                }
            }
        }
        WireKind::AsciiString => {
            // `AsciiString` fields are byte-aligned fixed-length strings; slice without allocation.
            let byte_start = abs_start / 8;
            let byte_len = sc.bit_length / 8;
            // Re-verify byte slice bounds using `checked_add` before checking ASCII validity.
            let slice = byte_start
                .checked_add(byte_len)
                .and_then(|end| input.get(byte_start..end))
                .ok_or(ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::Truncated,
                })?;
            // Enforce strict 7-bit US-ASCII (`0x00..=0x7F`) only under `encodingErrorPolicy="error"` (`VAL-5`).
            // Under `replace`, bytes `>= 0x80` are tolerated without raising `NonAsciiChar`.
            if sc.error_on_non_ascii && !slice.is_ascii() {
                return Err(ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::NonAsciiChar,
                });
            }
            // Store zero-copy byte range handle if retained.
            if let Some(slot) = sc.retain_slot {
                write_retained_slot(
                    rt,
                    sc.term_id,
                    abs_start,
                    slot,
                    CompactScalar::ByteRange {
                        start: byte_start,
                        len: byte_len,
                    },
                )?;
            }
            // Optional IPS v2 ASCII pad trimming (`textTrimKind="padChar"`).
            let check_slice = if let Some(ref tc) = sc.text_constraints {
                trim_fixed_ascii_slice(slice, tc.trim_pad_byte, tc.justification)
            } else {
                slice
            };
            // Check exact ASCII byte equality for `xs:element/@fixed`.
            if let Some(ScalarConst::Text(ref exp)) = sc.fixed {
                if check_slice != exp.as_slice() {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::FixedValue,
                        config.xsd_fixed_severity,
                        byte_pos,
                    );
                }
            }
            // Check `xs:enumeration` membership against precompiled ASCII byte slices.
            if let Some(ref enums) = sc.enumeration {
                if !enums
                    .iter()
                    .any(|e| matches!(e, ScalarConst::Text(ref ev) if check_slice == ev.as_slice()))
                {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_enum_severity,
                        byte_pos,
                    );
                }
            }
            // Optional IPS v2 XSD string length & precompiled regex facet checks.
            if let Some(ref tc) = sc.text_constraints {
                let len = check_slice.len();
                let len_ok = tc.exact_length.is_none_or(|e| len == e)
                    && tc.min_length.is_none_or(|m| len >= m)
                    && tc.max_length.is_none_or(|m| len <= m);
                if !len_ok {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_facet_severity,
                        byte_pos,
                    );
                } else if !tc.patterns.is_empty() {
                    if let Ok(text) = core::str::from_utf8(check_slice) {
                        for pat in &tc.patterns {
                            match pat.try_is_full_match_with_scratch(text, &mut rt.regex_scratch) {
                                Ok(true) => {}
                                Ok(false) => {
                                    rt.push_issue(
                                        config.max_issues,
                                        sc.term_id,
                                        ValidationCheckKind::Facet,
                                        config.xsd_facet_severity,
                                        byte_pos,
                                    );
                                    break;
                                }
                                Err(_) => {
                                    return Err(ProcessingFailure {
                                        term_id: sc.term_id,
                                        bit_offset: abs_start,
                                        kind: ProcessingFailureKind::ImplementationLimit,
                                    });
                                }
                            }
                        }
                    } else if sc.error_on_non_ascii {
                        return Err(ProcessingFailure {
                            term_id: sc.term_id,
                            bit_offset: abs_start,
                            kind: ProcessingFailureKind::NonAsciiChar,
                        });
                    } else {
                        rt.push_issue(
                            config.max_issues,
                            sc.term_id,
                            ValidationCheckKind::Facet,
                            config.xsd_facet_severity,
                            byte_pos,
                        );
                    }
                }
            }
        }
    }
    // Escalate facet mismatches when `<dfdl:assert>{ dfdl:checkConstraints(.) }</dfdl:assert>`
    // with `failureType="processingError"` is attached to this scalar.
    if sc.fatal_facets && rt.error_issue_count > err_cnt_before {
        return Err(ProcessingFailure {
            term_id: sc.term_id,
            bit_offset: abs_start,
            kind: ProcessingFailureKind::AssertionFailed,
        });
    }
    // Return exclusive end bit offset so caller can advance `consumed_bits`.
    Ok(abs_end)
}

/// Writes a decoded scalar into `rt.values` and maps any `SlotError` into `ProcessingFailure`.
///
/// # Arguments
/// - `rt`: Mutable validator runtime owning `IndexedValueStore`.
/// - `term_id`: Schema element `NodeId` associated with the write.
/// - `bit_offset`: 0-based start bit offset of the scalar being retained.
/// - `slot`: Compiler-assigned dense `ValueSlotId`.
/// - `val`: Compact typed scalar representation to store.
///
/// # Returns
/// `Ok(())` on successful write (and undo-journal entry if inside a checkpointed choice).
///
/// # Errors
/// Returns `Err(ProcessingFailure)` with `ProcessingFailureKind::NoMatchingChoiceBranch` if
/// the bounded slot store or speculative undo journal is exhausted or invalid.
/// Maps a [`SlotError`] to [`ProcessingFailureKind`], distinguishing resource-limit
/// exhaustion from dispatch/lookup errors (`AUD-F08`).
#[inline]
pub(super) const fn map_slot_error_kind(err: SlotError) -> ProcessingFailureKind {
    match err {
        SlotError::JournalExhausted
        | SlotError::ScopeDepthExhausted
        | SlotError::ScopeSavedExhausted
        | SlotError::TxDepthExhausted => ProcessingFailureKind::ImplementationLimit,
        SlotError::InvalidSlot(_)
        | SlotError::InvalidCheckpoint
        | SlotError::InvalidScope
        | SlotError::LookupError => ProcessingFailureKind::NoMatchingChoiceBranch,
    }
}

#[inline]
fn write_retained_slot(
    rt: &mut ValidatorRuntime,
    term_id: NodeId,
    bit_offset: usize,
    slot: dfdl_core::kernel::state::ValueSlotId,
    val: CompactScalar,
) -> Result<(), ProcessingFailure> {
    rt.values.write(slot, val).map_err(|err| ProcessingFailure {
        term_id,
        bit_offset,
        kind: map_slot_error_kind(err),
    })
}

/// Evaluates XSD inclusive and exclusive integer range facets against `val`.
///
/// Checks each active `Option<i128>` bound independently so open-ended intervals (such as
/// `minInclusive` without `maxInclusive`) and combined inclusive/exclusive bounds work uniformly.
///
/// # Arguments
/// - `val`: Decoded signed or unsigned integer promoted to `i128`.
/// - `r`: Precompiled `ScalarRange` holding optional `min/maxInclusive` and `min/maxExclusive`.
///
/// # Returns
/// `true` if `val` satisfies every active integer bound in `r`, `false` otherwise.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `minInclusive`, `maxInclusive`, `minExclusive`, `maxExclusive`
#[inline]
const fn check_i128_range(val: i128, r: ScalarRange) -> bool {
    // Reject values strictly below `xs:minInclusive`.
    if let Some(m) = r.min_i128_inc {
        if val < m {
            return false;
        }
    }
    // Reject values strictly above `xs:maxInclusive`.
    if let Some(m) = r.max_i128_inc {
        if val > m {
            return false;
        }
    }
    // Reject values less than or equal to `xs:minExclusive`.
    if let Some(m) = r.min_i128_exc {
        if val <= m {
            return false;
        }
    }
    // Reject values greater than or equal to `xs:maxExclusive`.
    if let Some(m) = r.max_i128_exc {
        if val >= m {
            return false;
        }
    }
    // All configured integer bounds satisfied.
    true
}

/// Evaluates XSD inclusive and exclusive floating-point range facets against `val`.
///
/// Explicitly rejects `NaN` because IEEE 754 `NaN` fails all ordering comparisons under XSD
/// ordered facet semantics (whereas Rust `<` / `>` alone would evaluate to `false` and pass).
///
/// # Arguments
/// - `val`: Decoded `f32` (widened) or `f64` value.
/// - `r`: Precompiled `ScalarRange` holding optional `f64` bounds.
///
/// # Returns
/// `true` if `val` is not `NaN` and satisfies every active float bound in `r`, `false` otherwise.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `minInclusive`, `maxInclusive`, `minExclusive`, `maxExclusive`
#[inline]
fn check_f64_range(val: f64, r: ScalarRange) -> bool {
    // Reject `NaN` explicitly because `<` and `>` comparisons with `NaN` return `false`.
    if val.is_nan() {
        return false;
    }
    // Reject values strictly below `xs:minInclusive`.
    if let Some(m) = r.min_f64_inc {
        if val < m {
            return false;
        }
    }
    // Reject values strictly above `xs:maxInclusive`.
    if let Some(m) = r.max_f64_inc {
        if val > m {
            return false;
        }
    }
    // Reject values less than or equal to `xs:minExclusive`.
    if let Some(m) = r.min_f64_exc {
        if val <= m {
            return false;
        }
    }
    // Reject values greater than or equal to `xs:maxExclusive`.
    if let Some(m) = r.max_f64_exc {
        if val >= m {
            return false;
        }
    }
    // Value is non-NaN and within all configured floating-point bounds.
    true
}

/// Decodes an unsigned `bit_len`-wide wire integer into a `bool` using DFDL boolean reps.
///
/// Compares `raw` against `true_rep` and `false_rep`, masking negative or wide `i64`
/// representation constants to `bit_len` bits so bit-width-truncated signed reps match
/// unsigned extracted bits.
///
/// # Arguments
/// - `raw`: Zero-extended wire integer extracted across `bit_len` bits.
/// - `bit_len`: Wire bit width (`1..=64`).
/// - `true_rep`: Configured `dfdl:binaryBooleanTrueRep`.
/// - `false_rep`: Configured `dfdl:binaryBooleanFalseRep`.
///
/// # Returns
/// - `Some(true)` or `Some(false)` when `raw` matches the active DFDL boolean representation rules.
/// - `None` when both reps are explicit integers and `raw` matches neither (caller raises
///   `ProcessingFailureKind::InvalidBooleanRep`).
///
/// # Normative References
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Properties Specific to Boolean with Binary Representation
#[inline]
fn decode_binary_bool(
    raw: u64,
    bit_len: usize,
    true_rep: BinaryBooleanRep,
    false_rep: BinaryBooleanRep,
) -> Option<bool> {
    // Reject explicit reps outside the valid `bit_len` range instead of silently masking (`VAL-6`).
    let validate_rep = |rep: BinaryBooleanRep| -> Option<Option<u64>> {
        match rep {
            BinaryBooleanRep::Value(v) => {
                let u = u64::try_from(v).ok()?;
                if bit_len < 64 && u >= (1u64 << bit_len) {
                    return None;
                }
                Some(Some(u))
            }
            BinaryBooleanRep::Empty | BinaryBooleanRep::NotSpecified => Some(None),
        }
    };
    let t_opt = validate_rep(true_rep)?;
    let f_opt = validate_rep(false_rep)?;
    // Delegate boolean rep matching directly to the shared normative kernel helper.
    dfdl_core::util::decode_binary_boolean_bits(raw, bit_len, ByteOrder::BigEndian, t_opt, f_opt)
        .ok()
}

/// Reads `bit_len` (`0..=64`) bits safely from `input` using exact byte and bit order.
///
/// Uses direct endian array loads (`from_be_bytes` / `from_le_bytes`) for byte-aligned 8-, 16-,
/// 32-, and 64-bit fields, and falls back to bit-by-bit extraction for unaligned offsets or
/// non-byte-multiple widths. Out-of-range byte reads default to `0` (callers must verify
/// `[bit_offset..bit_offset + bit_len]` against `total_bits` beforehand).
///
/// # Arguments
/// - `input`: Source physical byte slice.
/// - `bit_offset`: 0-based starting bit offset in `input`.
/// - `bit_len`: Number of bits to read (`0..=64`).
/// - `byte_order`: Wire byte ordering (`BigEndian` or `LittleEndian`).
/// - `bit_order`: Intra-byte bit ordering (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
///
/// # Returns
/// Right-aligned, zero-extended `u64` containing the extracted `bit_len` bits (or `0` when `bit_len == 0`).
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Byte Order and Bit Order
#[inline]
pub(super) fn read_bits_u64(
    input: &[u8],
    bit_offset: usize,
    bit_len: usize,
    byte_order: ByteOrder,
    bit_order: BitOrder,
) -> u64 {
    // Zero-width fields carry no physical bits and evaluate to 0.
    if bit_len == 0 {
        return 0;
    }
    // Fast byte-aligned integer path for standard 8/16/32/64-bit loads.
    // Falls through to the bit-by-bit path if `input` is unexpectedly shorter than the chunk.
    if bit_offset.is_multiple_of(8) && matches!(bit_len, 8 | 16 | 32 | 64) {
        let byte_idx = bit_offset / 8;
        match bit_len {
            // Single-byte read is endian-agnostic.
            8 => return u64::from(input.get(byte_idx).copied().unwrap_or(0)),
            16 => {
                // Decode 2-byte aligned integer using target byte order.
                if let Some(chunk) = byte_idx.checked_add(2).and_then(|e| input.get(byte_idx..e)) {
                    if let Ok(arr) = <[u8; 2]>::try_from(chunk) {
                        return u64::from(match byte_order {
                            ByteOrder::BigEndian => u16::from_be_bytes(arr),
                            ByteOrder::LittleEndian => u16::from_le_bytes(arr),
                        });
                    }
                }
            }
            32 => {
                // Decode 4-byte aligned integer using target byte order.
                if let Some(chunk) = byte_idx.checked_add(4).and_then(|e| input.get(byte_idx..e)) {
                    if let Ok(arr) = <[u8; 4]>::try_from(chunk) {
                        return u64::from(match byte_order {
                            ByteOrder::BigEndian => u32::from_be_bytes(arr),
                            ByteOrder::LittleEndian => u32::from_le_bytes(arr),
                        });
                    }
                }
            }
            64 => {
                // Decode 8-byte aligned integer using target byte order.
                if let Some(chunk) = byte_idx.checked_add(8).and_then(|e| input.get(byte_idx..e)) {
                    if let Ok(arr) = <[u8; 8]>::try_from(chunk) {
                        return match byte_order {
                            ByteOrder::BigEndian => u64::from_be_bytes(arr),
                            ByteOrder::LittleEndian => u64::from_le_bytes(arr),
                        };
                    }
                }
            }
            // Required for exhaustiveness over `usize`; unreachable due to `matches!` guard above.
            _ => {}
        }
    }

    // General bit-level extraction path for unaligned offsets or non-standard bit widths.
    let mut acc = 0u64;
    match bit_order {
        BitOrder::MostSignificantBitFirst => {
            // MSB-first shifts each bit from most-significant (`7 - (pos % 8)`) into `acc`.
            for i in 0..bit_len {
                // Absolute bit index in `input` and byte/bit coordinates within that byte.
                let pos = bit_offset.saturating_add(i);
                let byte = input.get(pos / 8).copied().unwrap_or(0);
                // Bit 0 in MSB-first numbering corresponds to bit mask `(1 << 7)`.
                let shift = 7usize.saturating_sub(pos % 8);
                let bit = (byte >> shift) & 1;
                // Shift accumulated result left to append the next lower-significance bit.
                acc = (acc << 1) | u64::from(bit);
            }
            // Apply wire byte ordering for 24/40/48/56-bit and unaligned MSBF integers (`VAL-3`).
            acc = dfdl_core::util::order_integer_bytes(acc, bit_len, byte_order);
        }
        BitOrder::LeastSignificantBitFirst => {
            // Collect LSB-first bits into a temporary 8-byte little-endian staging buffer.
            let mut bits = [0u8; 8];
            for i in 0..bit_len {
                // Extract bit `pos % 8` starting from the least-significant bit of the wire byte.
                let pos = bit_offset.saturating_add(i);
                let byte = input.get(pos / 8).copied().unwrap_or(0);
                let bit = (byte >> (pos % 8)) & 1;
                // Place extracted bit `i` into byte `i / 8` at bit position `i % 8`.
                let dst_byte = i / 8;
                let dst_bit = i % 8;
                if let Some(slot) = bits.get_mut(dst_byte) {
                    *slot |= bit << dst_bit;
                }
            }
            // Reassemble the staged bytes according to the field's `ByteOrder`.
            acc = match byte_order {
                // Little-endian LSB-first already matches native little-endian byte order.
                ByteOrder::LittleEndian => u64::from_le_bytes(bits),
                ByteOrder::BigEndian => {
                    // For BigEndian LSB-first, reverse the populated byte prefix into `val`.
                    let byte_count = bit_len.div_ceil(8);
                    let mut val = 0u64;
                    // Only iterate the `byte_count` staged bytes that actually received bits.
                    if let Some(slice) = bits.get(..byte_count) {
                        for &b in slice.iter().rev() {
                            val = (val << 8) | u64::from(b);
                        }
                    }
                    val
                }
            };
        }
    }
    acc
}
