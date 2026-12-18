//! Zero-steady-state-allocation portable fixed-binary validator engine (`PortableValidator`).
//!
//! Validates messages directly against `&[u8]` using a precompiled [`ValidatorPlan`],
//! preallocated [`IndexedValueStore`], configurable XSD diagnostic severity policies
//! ([`ValidatorConfig`]), normative `dfdlx:repType` checks, and bounded [`ValidationIssue`] buffers.

extern crate alloc;
use alloc::vec::Vec;

use crate::io::traits::{BitOrder, ByteOrder};
use crate::kernel::state::{
    read_dispatch_int_key, CompactScalar, IndexedValueStore, SlotError,
};
use crate::schema::types::{BinaryBooleanRep, NodeId};
use crate::schema::semantic::{ValidationCheckKind, ValidationIssue, ValidationSeverity};

use super::plan::{
    ChoiceTagSource, ScalarCheckOp, ScalarConst, ScalarRange, ValidatorOp, ValidatorPlan, WireKind,
};

/// Default upper bound on retained [`ValidationIssue`] items per validated message.
pub const DEFAULT_MAX_VALIDATOR_ISSUES: usize = 64;

/// Diagnostic severity policy and bounds controlling [`PortableValidator`] execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatorConfig {
    /// Severity assigned to `xs:element/@fixed` mismatches.
    pub xsd_fixed_severity: ValidationSeverity,
    /// Severity assigned to `xs:enumeration` mismatches.
    pub xsd_enum_severity: ValidationSeverity,
    /// Severity assigned to numeric range facet mismatches (`min/maxInclusive`, `min/maxExclusive`).
    pub xsd_facet_severity: ValidationSeverity,
    /// Maximum number of retained [`ValidationIssue`] items per message.
    pub max_issues: usize,
    /// When `false`, trailing unconsumed data beyond the plan's layout triggers [`ProcessingFailureKind::LeftoverData`].
    pub allow_trailing_data: bool,
}

impl Default for ValidatorConfig {
    fn default() -> Self {
        Self {
            xsd_fixed_severity: ValidationSeverity::Error,
            xsd_enum_severity: ValidationSeverity::Error,
            xsd_facet_severity: ValidationSeverity::Error,
            max_issues: DEFAULT_MAX_VALIDATOR_ISSUES,
            allow_trailing_data: false,
        }
    }
}

impl ValidatorConfig {
    /// Monitoring profile reporting XSD `fixed` and `enumeration` mismatches as non-fatal
    /// warnings while preserving all normative processing errors (`InvalidRepValue`,
    /// `NoMatchingChoiceBranch`, truncation, leftover data) and numeric range failures.
    #[must_use]
    pub const fn monitoring() -> Self {
        Self {
            xsd_fixed_severity: ValidationSeverity::Warning,
            xsd_enum_severity: ValidationSeverity::Warning,
            xsd_facet_severity: ValidationSeverity::Error,
            max_issues: DEFAULT_MAX_VALIDATOR_ISSUES,
            allow_trailing_data: false,
        }
    }
}

/// Normative processing failure encountered during streaming validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessingFailureKind {
    /// Input buffer ended before required bits could be checked or decoded.
    Truncated,
    /// Input buffer contained trailing bytes past the planned end of message.
    LeftoverData,
    /// No `xs:choice` branch matched the extracted `choiceDispatchKey` tag (or inner branch failed).
    NoMatchingChoiceBranch,
    /// Wire integer failed normative `dfdlx:repType`/`repValues` mapping.
    InvalidRepValue,
    /// Wire integer failed `dfdl:binaryBooleanTrueRep`/`FalseRep`.
    InvalidBooleanRep,
    /// Fixed `US-ASCII` string contained a non-ASCII byte (`> 0x7F`).
    NonAsciiChar,
}

/// Structured processing failure descriptor produced without heap allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessingFailure {
    /// Schema element/choice term identifier where processing failed.
    pub term_id: NodeId,
    /// Exact 0-based bit offset where the failure occurred.
    pub bit_offset: usize,
    /// Classification of the normative processing failure.
    pub kind: ProcessingFailureKind,
}

/// Compact summary returned by [`PortableValidator::validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidationOutcome {
    /// `true` when no processing failure and no [`ValidationSeverity::Error`] issue occurred.
    pub is_valid: bool,
    /// Number of physical stream bits verified/consumed before completion or failure.
    pub consumed_bits: usize,
    /// Optional normative processing error.
    pub processing_error: Option<ProcessingFailure>,
    /// Number of [`ValidationIssue`] items retained in [`PortableValidator::issues`].
    pub issues_count: usize,
    /// Number of additional [`ValidationIssue`] items dropped due to `max_issues`.
    pub issues_dropped: usize,
}

/// Reusable, allocation-free-on-healthy-path fixed-binary validator engine.
#[derive(Debug, Clone)]
pub struct PortableValidator {
    plan: ValidatorPlan,
    config: ValidatorConfig,
    runtime: ValidatorRuntime,
}

#[derive(Debug, Clone)]
struct ValidatorRuntime {
    values: IndexedValueStore,
    issues: Vec<ValidationIssue>,
    issues_dropped: usize,
    error_issue_count: usize,
}

impl ValidatorRuntime {
    fn reset(&mut self) {
        self.values.reset();
        self.issues.clear();
        self.issues_dropped = 0;
        self.error_issue_count = 0;
    }

    fn push_issue(
        &mut self,
        max_issues: usize,
        term_id: NodeId,
        kind: ValidationCheckKind,
        severity: ValidationSeverity,
        byte_pos: Option<usize>,
    ) {
        if matches!(severity, ValidationSeverity::Error) {
            self.error_issue_count = self.error_issue_count.saturating_add(1);
        }
        if self.issues.len() < max_issues {
            self.issues.push(ValidationIssue {
                term_id,
                kind,
                severity,
                byte_pos,
            });
        } else {
            self.issues_dropped = self.issues_dropped.saturating_add(1);
        }
    }
}

impl PortableValidator {
    /// Preallocates slot storage and bounded diagnostic buffers for `plan`.
    #[must_use]
    pub fn new(plan: ValidatorPlan, config: ValidatorConfig) -> Self {
        let slot_cap = plan.slot_count();
        let issue_cap = config.max_issues.min(64);
        Self {
            plan,
            config,
            runtime: ValidatorRuntime {
                values: IndexedValueStore::with_capacity(slot_cap),
                issues: Vec::with_capacity(issue_cap),
                issues_dropped: 0,
                error_issue_count: 0,
            },
        }
    }

    /// Returns the compiled validation plan executed by this validator.
    #[inline]
    #[must_use]
    pub const fn plan(&self) -> &ValidatorPlan {
        &self.plan
    }

    /// Returns the compact [`ValidationIssue`] slice recorded by the most recent `validate` call.
    #[inline]
    #[must_use]
    pub fn issues(&self) -> &[ValidationIssue] {
        &self.runtime.issues
    }

    /// Validates `input` cleanly with zero heap allocations on valid traffic.
    pub fn validate(&mut self, input: &[u8]) -> ValidationOutcome {
        self.runtime.reset();

        let total_bits = input.len().saturating_mul(8);
        let mut consumed_bits = 0usize;
        let res = exec_ops(
            self.plan.ops(),
            &self.config,
            &mut self.runtime,
            input,
            total_bits,
            0,
            &mut consumed_bits,
        );

        if let Err(pf) = res {
            return ValidationOutcome {
                is_valid: false,
                consumed_bits,
                processing_error: Some(pf),
                issues_count: self.runtime.issues.len(),
                issues_dropped: self.runtime.issues_dropped,
            };
        }

        if !self.config.allow_trailing_data && total_bits > consumed_bits {
            return ValidationOutcome {
                is_valid: false,
                consumed_bits,
                processing_error: Some(ProcessingFailure {
                    term_id: self.plan.root_term_id(),
                    bit_offset: consumed_bits,
                    kind: ProcessingFailureKind::LeftoverData,
                }),
                issues_count: self.runtime.issues.len(),
                issues_dropped: self.runtime.issues_dropped,
            };
        }

        ValidationOutcome {
            is_valid: self.runtime.error_issue_count == 0,
            consumed_bits,
            processing_error: None,
            issues_count: self.runtime.issues.len(),
            issues_dropped: self.runtime.issues_dropped,
        }
    }
}

fn exec_ops(
    ops: &[ValidatorOp],
    config: &ValidatorConfig,
    rt: &mut ValidatorRuntime,
    input: &[u8],
    total_bits: usize,
    base_bit_offset: usize,
    consumed_bits: &mut usize,
) -> Result<(), ProcessingFailure> {
    for op in ops {
        match op {
            ValidatorOp::SkipCheckedBits {
                term_id,
                bit_offset,
                bit_length,
            } => {
                let abs_start = base_bit_offset.saturating_add(*bit_offset);
                let Some(abs_end) = abs_start.checked_add(*bit_length) else {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: abs_start,
                        kind: ProcessingFailureKind::Truncated,
                    });
                };
                if abs_end > total_bits {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: abs_start,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                *consumed_bits = (*consumed_bits).max(abs_end);
            }
            ValidatorOp::CheckScalar(sc) => {
                let end = exec_scalar(sc, config, rt, input, total_bits, base_bit_offset)?;
                *consumed_bits = (*consumed_bits).max(end);
            }
            ValidatorOp::FixedArrayLoop {
                term_id,
                count,
                start_bit_offset,
                elem_bit_stride,
                elem_op,
            } => {
                let total_span = count.saturating_mul(*elem_bit_stride);
                let arr_start = base_bit_offset.saturating_add(*start_bit_offset);
                if arr_start.saturating_add(total_span) > total_bits {
                    return Err(ProcessingFailure {
                        term_id: *term_id,
                        bit_offset: arr_start,
                        kind: ProcessingFailureKind::Truncated,
                    });
                }
                for idx in 0..*count {
                    let elem_base = arr_start.saturating_add(idx.saturating_mul(*elem_bit_stride));
                    let end = exec_scalar(elem_op, config, rt, input, total_bits, elem_base)?;
                    *consumed_bits = (*consumed_bits).max(end);
                }
                *consumed_bits = (*consumed_bits).max(arr_start.saturating_add(total_span));
            }
            ValidatorOp::TaggedChoice {
                choice_term_id,
                tag_source,
                branches,
            } => {
                let tag_val: i128 = match tag_source {
                    ChoiceTagSource::Slot(slot) => read_dispatch_int_key(&rt.values, *slot)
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
                        let abs_bit = base_bit_offset.saturating_add(*rel_bit);
                        let bit_len = usize::from(*bit_count);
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
                        let raw_byte_order = match bit_order {
                            BitOrder::MostSignificantBitFirst => ByteOrder::BigEndian,
                            BitOrder::LeastSignificantBitFirst => ByteOrder::LittleEndian,
                        };
                        let raw = read_bits_u64(
                            input,
                            abs_bit,
                            bit_len,
                            raw_byte_order,
                            *bit_order,
                        );
                        i128::from(raw)
                    }
                };

                let matched = branches.iter().find(|br| {
                    br.exact_keys.contains(&tag_val)
                        || br
                            .key_ranges
                            .iter()
                            .any(|&(lo, hi)| tag_val >= lo && tag_val <= hi)
                });
                let Some(branch) = matched else {
                    return Err(ProcessingFailure {
                        term_id: *choice_term_id,
                        bit_offset: *consumed_bits,
                        kind: ProcessingFailureKind::NoMatchingChoiceBranch,
                    });
                };

                // Transactional isolation across speculative choice execution.
                let Ok(val_cp) = rt.values.checkpoint() else {
                    return Err(ProcessingFailure {
                        term_id: *choice_term_id,
                        bit_offset: *consumed_bits,
                        kind: ProcessingFailureKind::NoMatchingChoiceBranch,
                    });
                };
                let issues_cp = rt.issues.len();
                let dropped_cp = rt.issues_dropped;
                let err_cnt_cp = rt.error_issue_count;
                let mut branch_consumed = *consumed_bits;
                match exec_ops(
                    &branch.ops,
                    config,
                    rt,
                    input,
                    total_bits,
                    base_bit_offset,
                    &mut branch_consumed,
                ) {
                    Ok(()) => {
                        if rt.values.commit(val_cp).is_err() {
                            return Err(ProcessingFailure {
                                term_id: *choice_term_id,
                                bit_offset: *consumed_bits,
                                kind: ProcessingFailureKind::NoMatchingChoiceBranch,
                            });
                        }
                        *consumed_bits =
                            branch_consumed.max(base_bit_offset.saturating_add(branch.end_bit_offset));
                    }
                    Err(err) => {
                        let _ = rt.values.rollback(val_cp);
                        rt.issues.truncate(issues_cp);
                        rt.issues_dropped = dropped_cp;
                        rt.error_issue_count = err_cnt_cp;
                        return Err(err);
                    }
                }
            }
        }
    }
    Ok(())
}

fn exec_scalar(
    sc: &ScalarCheckOp,
    config: &ValidatorConfig,
    rt: &mut ValidatorRuntime,
    input: &[u8],
    total_bits: usize,
    base_bit_offset: usize,
) -> Result<usize, ProcessingFailure> {
    let abs_start = base_bit_offset.saturating_add(sc.bit_offset);
    let Some(abs_end) = abs_start.checked_add(sc.bit_length) else {
        return Err(ProcessingFailure {
            term_id: sc.term_id,
            bit_offset: abs_start,
            kind: ProcessingFailureKind::Truncated,
        });
    };
    if abs_end > total_bits {
        return Err(ProcessingFailure {
            term_id: sc.term_id,
            bit_offset: abs_start,
            kind: ProcessingFailureKind::Truncated,
        });
    }

    let byte_pos = Some(abs_start / 8);
    match sc.wire_kind {
        WireKind::Int { signed } => {
            let raw = read_bits_u64(input, abs_start, sc.bit_length, sc.byte_order, sc.bit_order);
            let val_i128 = if signed && sc.bit_length > 0 && sc.bit_length <= 64 {
                let shift = 64usize.saturating_sub(sc.bit_length);
                let signed_i64 = ((raw.wrapping_shl(shift as u32)) as i64) >> shift;
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(rt, sc.term_id, abs_start, slot, CompactScalar::Signed(signed_i64))?;
                }
                i128::from(signed_i64)
            } else {
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(rt, sc.term_id, abs_start, slot, CompactScalar::Unsigned(raw))?;
                }
                i128::from(raw)
            };

            if let Some(ref rep_vals) = sc.rep_values {
                if !rep_vals.contains(&val_i128) {
                    return Err(ProcessingFailure {
                        term_id: sc.term_id,
                        bit_offset: abs_start,
                        kind: ProcessingFailureKind::InvalidRepValue,
                    });
                }
            }
            if let Some(ScalarConst::Int(exp)) = sc.fixed {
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
            if let Some(ref enums) = sc.enumeration {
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
            if let Some(range) = sc.range {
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
            let raw = read_bits_u64(input, abs_start, sc.bit_length, sc.byte_order, sc.bit_order);
            let fval = if matches!(sc.wire_kind, WireKind::Float32) {
                let f = f32::from_bits(raw as u32);
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(rt, sc.term_id, abs_start, slot, CompactScalar::Float32(f))?;
                }
                f64::from(f)
            } else {
                let f = f64::from_bits(raw);
                if let Some(slot) = sc.retain_slot {
                    write_retained_slot(rt, sc.term_id, abs_start, slot, CompactScalar::Float64(f))?;
                }
                f
            };
            if let Some(ScalarConst::Float(exp)) = sc.fixed {
                if fval.to_bits() != exp.to_bits() && (fval - exp).abs() > f64::EPSILON {
                    rt.push_issue(
                        config.max_issues,
                        sc.term_id,
                        ValidationCheckKind::FixedValue,
                        config.xsd_fixed_severity,
                        byte_pos,
                    );
                }
            }
            if let Some(ref enums) = sc.enumeration {
                if !enums
                    .iter()
                    .any(|e| matches!(e, ScalarConst::Float(ev) if ev == &fval))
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
            if let Some(range) = sc.range {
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
            let raw = read_bits_u64(input, abs_start, sc.bit_length, sc.byte_order, sc.bit_order);
            let bval = decode_binary_bool(raw, sc.bit_length, true_rep, false_rep).ok_or(
                ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::InvalidBooleanRep,
                },
            )?;
            if let Some(slot) = sc.retain_slot {
                write_retained_slot(rt, sc.term_id, abs_start, slot, CompactScalar::Bool(bval))?;
            }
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
        }
        WireKind::HexBinary => {
            let byte_start = abs_start / 8;
            let byte_len = sc.bit_length / 8;
            let slice = byte_start
                .checked_add(byte_len)
                .and_then(|end| input.get(byte_start..end))
                .ok_or(ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::Truncated,
                })?;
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
            let byte_start = abs_start / 8;
            let byte_len = sc.bit_length / 8;
            let slice = byte_start
                .checked_add(byte_len)
                .and_then(|end| input.get(byte_start..end))
                .ok_or(ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::Truncated,
                })?;
            if !slice.is_ascii() {
                return Err(ProcessingFailure {
                    term_id: sc.term_id,
                    bit_offset: abs_start,
                    kind: ProcessingFailureKind::NonAsciiChar,
                });
            }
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
            if let Some(ScalarConst::Text(ref exp)) = sc.fixed {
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
            if let Some(ref enums) = sc.enumeration {
                if !enums
                    .iter()
                    .any(|e| matches!(e, ScalarConst::Text(ref ev) if slice == ev.as_slice()))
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
    }
    Ok(abs_end)
}

#[inline]
fn write_retained_slot(
    rt: &mut ValidatorRuntime,
    term_id: NodeId,
    bit_offset: usize,
    slot: crate::kernel::state::ValueSlotId,
    val: CompactScalar,
) -> Result<(), ProcessingFailure> {
    rt.values.write(slot, val).map_err(|err| ProcessingFailure {
        term_id,
        bit_offset,
        kind: match err {
            SlotError::InvalidSlot(_)
            | SlotError::JournalExhausted
            | SlotError::ScopeDepthExhausted
            | SlotError::ScopeSavedExhausted
            | SlotError::TxDepthExhausted
            | SlotError::InvalidCheckpoint
            | SlotError::InvalidScope
            | SlotError::LookupError => ProcessingFailureKind::NoMatchingChoiceBranch,
        },
    })
}

#[inline]
const fn check_i128_range(val: i128, r: ScalarRange) -> bool {
    if let Some(m) = r.min_i128_inc {
        if val < m {
            return false;
        }
    }
    if let Some(m) = r.max_i128_inc {
        if val > m {
            return false;
        }
    }
    if let Some(m) = r.min_i128_exc {
        if val <= m {
            return false;
        }
    }
    if let Some(m) = r.max_i128_exc {
        if val >= m {
            return false;
        }
    }
    true
}

#[inline]
fn check_f64_range(val: f64, r: ScalarRange) -> bool {
    if val.is_nan() {
        return false;
    }
    if let Some(m) = r.min_f64_inc {
        if val < m {
            return false;
        }
    }
    if let Some(m) = r.max_f64_inc {
        if val > m {
            return false;
        }
    }
    if let Some(m) = r.min_f64_exc {
        if val <= m {
            return false;
        }
    }
    if let Some(m) = r.max_f64_exc {
        if val >= m {
            return false;
        }
    }
    true
}

#[inline]
fn decode_binary_bool(
    raw: u64,
    bit_len: usize,
    true_rep: BinaryBooleanRep,
    false_rep: BinaryBooleanRep,
) -> Option<bool> {
    let raw_i128 = i128::from(raw);
    let mask = if bit_len < 64 {
        1u64.wrapping_shl(bit_len as u32).wrapping_sub(1)
    } else {
        u64::MAX
    };
    let matches_rep = |rep: i64| -> bool {
        let masked_rep = (rep as u64) & mask;
        raw == masked_rep || raw_i128 == i128::from(rep)
    };
    match (true_rep, false_rep) {
        (BinaryBooleanRep::Value(tv), BinaryBooleanRep::Value(fv)) => {
            if matches_rep(tv) {
                Some(true)
            } else if matches_rep(fv) {
                Some(false)
            } else {
                None
            }
        }
        (BinaryBooleanRep::Value(tv), BinaryBooleanRep::Empty | BinaryBooleanRep::NotSpecified) => {
            Some(matches_rep(tv))
        }
        (BinaryBooleanRep::Empty | BinaryBooleanRep::NotSpecified, BinaryBooleanRep::Value(fv)) => {
            Some(!matches_rep(fv))
        }
        (
            BinaryBooleanRep::Empty | BinaryBooleanRep::NotSpecified,
            BinaryBooleanRep::Empty | BinaryBooleanRep::NotSpecified,
        ) => Some(raw != 0),
    }
}

/// Reads `bit_len` (`1..=64`) bits safely from `input` using exact byte/bit order.
#[inline]
fn read_bits_u64(
    input: &[u8],
    bit_offset: usize,
    bit_len: usize,
    byte_order: ByteOrder,
    bit_order: BitOrder,
) -> u64 {
    if bit_len == 0 {
        return 0;
    }
    // Fast byte-aligned integer path for standard 8/16/32/64-bit loads.
    if bit_offset.is_multiple_of(8) && matches!(bit_len, 8 | 16 | 32 | 64) {
        let byte_idx = bit_offset / 8;
        match bit_len {
            8 => return u64::from(input.get(byte_idx).copied().unwrap_or(0)),
            16 => {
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
                if let Some(chunk) = byte_idx.checked_add(8).and_then(|e| input.get(byte_idx..e)) {
                    if let Ok(arr) = <[u8; 8]>::try_from(chunk) {
                        return match byte_order {
                            ByteOrder::BigEndian => u64::from_be_bytes(arr),
                            ByteOrder::LittleEndian => u64::from_le_bytes(arr),
                        };
                    }
                }
            }
            _ => {}
        }
    }

    let mut acc = 0u64;
    match bit_order {
        BitOrder::MostSignificantBitFirst => {
            for i in 0..bit_len {
                let pos = bit_offset.saturating_add(i);
                let byte = input.get(pos / 8).copied().unwrap_or(0);
                let shift = 7usize.saturating_sub(pos % 8);
                let bit = (byte >> shift) & 1;
                acc = (acc << 1) | u64::from(bit);
            }
        }
        BitOrder::LeastSignificantBitFirst => {
            let mut bits = [0u8; 8];
            for i in 0..bit_len {
                let pos = bit_offset.saturating_add(i);
                let byte = input.get(pos / 8).copied().unwrap_or(0);
                let bit = (byte >> (pos % 8)) & 1;
                let dst_byte = i / 8;
                let dst_bit = i % 8;
                if let Some(slot) = bits.get_mut(dst_byte) {
                    *slot |= bit << dst_bit;
                }
            }
            acc = match byte_order {
                ByteOrder::LittleEndian => u64::from_le_bytes(bits),
                ByteOrder::BigEndian => {
                    let byte_count = bit_len.div_ceil(8);
                    let mut val = 0u64;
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
