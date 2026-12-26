//! Zero-steady-state-allocation portable fixed-binary validator engine (`PortableValidator`).
//!
//! Validates messages directly against `&[u8]` using a precompiled `ValidatorPlan`,
//! preallocated `IndexedValueStore`, configurable XSD diagnostic severity policies
//! (`ValidatorConfig`), normative `dfdlx:repType` checks, and bounded `ValidationIssue` buffers.
//!
//! # Architecture Role
//!
//! `PortableValidator` is the runtime execution half of the portable fixed-binary validation
//! backend. Upstream, `ValidatorPlan` lowers a validated Semantic IR schema (under
//! `BackendProfile::PortableBinaryValidator`) into a flat, branch-structured sequence of
//! `ValidatorOp` instructions with statically resolved bit offsets and dense `ValueSlotId`
//! retention slots. At runtime, `PortableValidator::validate` executes those instructions
//! directly over the input byte slice without constructing an infoset tree or allocating heap
//! memory on healthy messages.
//!
//! # Execution Model
//!
//! ```text
//! PortableValidator::validate(input)
//!   ├── ValidatorRuntime::reset()
//!   ├── exec_ops(plan.ops(), base = 0)
//!   │     ├── SkipCheckedBits  ──► verify [abs_start, abs_end) <= total_bits
//!   │     ├── CheckScalar      ──► exec_scalar(...) ──► decode + retain slot + XSD checks
//!   │     ├── FixedArrayLoop   ──► bounds-check total span, loop count * elem_bit_stride
//!   │     └── TaggedChoice     ──► resolve Slot / LookAheadBits tag ──► match branch
//!   │                               └── checkpoint(values, issues) -> exec_ops -> commit/rollback
//!   └── trailing-data gate     ──► Err(LeftoverData) when !allow_trailing_data && total_bits > consumed_bits
//! ```
//!
//! # Key Invariants
//!
//! - **Zero steady-state heap allocation**: `IndexedValueStore` and the `ValidationIssue`
//!   buffer are preallocated in `PortableValidator::new`; `ValidatorRuntime::reset` clears state
//!   in place between messages without freeing capacity.
//! - **Bit-accurate cursor and bounds safety**: All offsets and spans are tracked in 0-based
//!   bits using `checked_add` and `saturating_add` so malformed lengths or `usize` overflows
//!   deterministically yield `ProcessingFailureKind::Truncated` instead of panicking.
//! - **Monotonic high-water cursor**: `consumed_bits` tracks the furthest physical bit offset
//!   verified across all executed operations, including fixed array strides and branch padding
//!   (`ChoiceBranchOps::end_bit_offset`), ensuring `LeftoverData` checks reflect exact framing.
//! - **Normative vs. XSD diagnostic split**: Physical decode, framing, choice dispatch,
//!   `dfdlx:repValues`, boolean representation, and `US-ASCII` failures immediately abort as
//!   `ProcessingFailure`, whereas XSD `fixed`, `enumeration`, and numeric range facet mismatches
//!   record severity-configurable `ValidationIssue` entries and continue validating.
//! - **Transactional choice isolation**: Speculative `TaggedChoice` branch execution checkpoints
//!   both `IndexedValueStore` and `ValidatorRuntime` issue counters, rolling them back atomically
//!   if the selected branch fails.
//! - **Byte-order and bit-order fidelity**: Standard byte-aligned 8/16/32/64-bit integers use
//!   direct endian slice loads, while unaligned or sub-byte/odd-width fields fall back to
//!   exact `MostSignificantBitFirst` or `LeastSignificantBitFirst` bit-by-bit extraction.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — Simple Types
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) — Errors and Validation
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Byte Order and Bit Order
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Element Length Properties
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — String and Character Properties
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Binary Numbers
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary Booleans
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and Optional Elements
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Constraining Facets

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::{
    read_dispatch_int_key, CompactScalar, IndexedValueStore, SlotError,
};
use dfdl_sir::semantic::{ValidationCheckKind, ValidationIssue, ValidationSeverity};
use dfdl_sir::types::{BinaryBooleanRep, NodeId};

use super::plan::{
    ChoiceTagSource, ScalarCheckOp, ScalarConst, ScalarRange, ValidatorOp, ValidatorPlan, WireKind,
};

/// Default upper bound on retained `ValidationIssue` items per validated message.
///
/// Caps the diagnostic buffer size used by `ValidatorConfig::default` and
/// `ValidatorConfig::monitoring`, and serves as the upper preallocation cap in
/// `PortableValidator::new` (`config.max_issues.min(64)`) so pathological inputs with many
/// facet violations cannot cause unbounded heap growth.
pub const DEFAULT_MAX_VALIDATOR_ISSUES: usize = 64;

/// Diagnostic severity policy and bounds controlling `PortableValidator` execution.
///
/// Controls how XSD schema constraints (`fixed`, `enumeration`, and numeric range facets) are
/// classified, how many `ValidationIssue` records are retained per message, and whether trailing
/// unconsumed bytes after the planned root layout are rejected.
///
/// # Normative References
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Processing Errors
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) — Validation Errors
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Fundamental and Constraining Facets
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatorConfig {
    /// Severity assigned to `xs:element/@fixed` value mismatches (`ValidationCheckKind::FixedValue`).
    ///
    /// When set to `ValidationSeverity::Error`, any mismatch marks `ValidationOutcome::is_valid`
    /// as `false` without aborting validation of subsequent fields.
    pub xsd_fixed_severity: ValidationSeverity,
    /// Severity assigned to `xs:enumeration` membership mismatches (`ValidationCheckKind::Facet`).
    ///
    /// Evaluated after physical decoding succeeds for integer, float, hexBinary, and ASCII
    /// string scalars.
    pub xsd_enum_severity: ValidationSeverity,
    /// Severity assigned to numeric range facet mismatches (`min/maxInclusive`, `min/maxExclusive`).
    ///
    /// Applies to integer and IEEE 754 floating-point scalars (including `NaN` values, which
    /// fail all numeric range checks).
    pub xsd_facet_severity: ValidationSeverity,
    /// Maximum number of retained `ValidationIssue` items per message.
    ///
    /// Issues beyond this cap are counted in `ValidationOutcome::issues_dropped` rather than
    /// pushed to the issue buffer. Error-severity issues still increment the internal error count
    /// so `ValidationOutcome::is_valid` remains accurate even when `max_issues == 0`.
    pub max_issues: usize,
    /// Controls whether trailing data beyond the validated layout is permitted.
    ///
    /// When `false`, if `total_bits > consumed_bits` after all plan operations succeed,
    /// `PortableValidator::validate` fails with `ProcessingFailureKind::LeftoverData`.
    pub allow_trailing_data: bool,
}

impl Default for ValidatorConfig {
    /// Returns the strict default validation configuration.
    ///
    /// Marks all XSD `fixed`, `enumeration`, and numeric range facet violations as
    /// `ValidationSeverity::Error`, retains up to `DEFAULT_MAX_VALIDATOR_ISSUES` diagnostics,
    /// and rejects trailing unconsumed input bits (`allow_trailing_data: false`).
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
    ///
    /// Useful in passive telemetry or gradual schema rollout where enum/fixed drift should be
    /// observed via `PortableValidator::issues` without rejecting structurally valid frames.
    /// Numeric range facets (`xsd_facet_severity`) remain `Error` so out-of-bounds physical
    /// quantities still fail `ValidationOutcome::is_valid`.
    ///
    /// # Returns
    /// A `ValidatorConfig` with `Warning` severity for `fixed`/`enumeration`, `Error` severity
    /// for numeric range facets, `DEFAULT_MAX_VALIDATOR_ISSUES` cap, and strict trailing-data
    /// rejection (`allow_trailing_data: false`).
    #[must_use]
    pub const fn monitoring() -> Self {
        // Keep range facets and framing strict while downgrading fixed/enum drift to warnings.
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
///
/// Unlike XSD validation diagnostics (`ValidationIssue`), processing failures represent invalid
/// physical framing, unsupported wire representations, or unresolved DFDL points of uncertainty
/// and immediately terminate `PortableValidator::validate` with `is_valid = false`.
///
/// # Normative References
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Processing Errors
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessingFailureKind {
    /// Input buffer ended (or bit-offset arithmetic overflowed `usize`) before required bits
    /// could be bounds-checked or decoded.
    ///
    /// Raised by `SkipCheckedBits`, `FixedArrayLoop`, `LookAheadBits`, and scalar decoders
    /// when `abs_end > total_bits` or when `abs_start + bit_length` overflows `usize`.
    /// `ProcessingFailure::bit_offset` records the start bit offset of the failing term.
    Truncated,
    /// Input buffer contained trailing bits/bytes past the planned end of the message when
    /// `ValidatorConfig::allow_trailing_data` is `false`.
    ///
    /// Raised in `PortableValidator::validate` after all plan operations succeed if
    /// `total_bits > consumed_bits`, with `term_id` set to `plan.root_term_id()` and
    /// `bit_offset` set to `consumed_bits`.
    LeftoverData,
    /// No `xs:choice` branch matched the extracted `choiceDispatchKey` tag, the dispatch slot
    /// was missing/unreadable, slot retention capacity overflowed, or the chosen branch failed.
    ///
    /// When a matched branch fails internally due to truncation or another normative error, that
    /// inner `ProcessingFailure` is propagated after rolling back the branch transaction.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Dispatch Key
    NoMatchingChoiceBranch,
    /// Wire integer failed normative `dfdlx:repType` / `dfdlx:repValues` code-set validation.
    ///
    /// Checked after integer sign-extension and slot retention; unlike XSD `enumeration`
    /// facets, `repValues` failures are always fatal processing errors regardless of
    /// `ValidatorConfig::xsd_enum_severity`.
    InvalidRepValue,
    /// Wire integer matched neither `dfdl:binaryBooleanTrueRep` nor `dfdl:binaryBooleanFalseRep`
    /// when both are explicitly specified as integer values.
    ///
    /// Raised in `exec_scalar` for `WireKind::Bool` when `decode_binary_bool` returns `None`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary Booleans
    InvalidBooleanRep,
    /// Fixed-length `US-ASCII` string contained at least one non-ASCII byte (`> 0x7F`).
    ///
    /// Enforced strictly per `slice.is_ascii()` before any slot retention or XSD facet checks.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — String and Character Properties
    NonAsciiChar,
    /// Preallocated runtime capacity limit was exhausted (e.g., `tx_depth`, undo journal, or scope stack).
    ///
    /// Raised instead of misclassifying resource-limit exhaustion as `NoMatchingChoiceBranch` (`AUD-F08`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Implementation-Defined Limits
    ImplementationLimit,
}

/// Structured processing failure descriptor produced without heap allocation.
///
/// Captures the exact schema term and 0-based bit position where a fatal DFDL processing error
/// occurred during `PortableValidator::validate`. Because it is `Copy`, it travels through
/// `Result<(), ProcessingFailure>` return paths with zero allocation overhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessingFailure {
    /// Schema element, choice, or root term `NodeId` where processing failed.
    ///
    /// Set to `ValidatorPlan::root_term_id()` for `LeftoverData`, the choice `NodeId` for
    /// `NoMatchingChoiceBranch`, or the failing element `NodeId` for scalar/array errors.
    pub term_id: NodeId,
    /// Exact 0-based bit offset from the start of the input slice where the failure occurred.
    ///
    /// For `Truncated`, points to the start bit of the unreadable field or array; for
    /// `LeftoverData`, points to `consumed_bits` where unconsumed trailing data begins.
    pub bit_offset: usize,
    /// Classification of the normative processing failure.
    pub kind: ProcessingFailureKind,
}

/// Compact summary returned by `PortableValidator::validate`.
///
/// Reports overall validity, physical stream consumption in bits, any fatal processing failure,
/// and counts of retained vs. dropped XSD `ValidationIssue` records. Detailed per-issue records
/// remain accessible via `PortableValidator::issues` until the next `validate` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidationOutcome {
    /// `true` when no `processing_error` occurred and `error_issue_count == 0`.
    ///
    /// Warning- or info-severity `ValidationIssue` entries do not clear `is_valid`.
    pub is_valid: bool,
    /// High-water mark of physical stream bits verified/consumed before completion or failure.
    ///
    /// Measured in bits from the start of the input buffer (`0..=input.len() * 8`).
    pub consumed_bits: usize,
    /// Optional normative processing error that aborted validation.
    ///
    /// Always `Some(...)` when validation stops early due to truncation, leftover data,
    /// choice dispatch failure, invalid `dfdlx:repValues`, invalid boolean rep, or non-ASCII text.
    pub processing_error: Option<ProcessingFailure>,
    /// Number of `ValidationIssue` items retained in `PortableValidator::issues`.
    ///
    /// Bounded above by `ValidatorConfig::max_issues`.
    pub issues_count: usize,
    /// Number of additional `ValidationIssue` items dropped because `issues.len() >= max_issues`.
    ///
    /// A nonzero value indicates diagnostic truncation while `is_valid` still reflects all errors.
    pub issues_dropped: usize,
}

/// Reusable, allocation-free-on-healthy-path fixed-binary validator engine.
///
/// Executes a precompiled `ValidatorPlan` against raw byte slices using a persistent
/// `ValidatorRuntime` scratchpad so repeated `validate` calls incur zero heap allocations
/// on conforming payloads. Cloning a `PortableValidator` duplicates the compiled plan and
/// creates an independent `IndexedValueStore` scratchpad for parallel worker reuse.
#[derive(Debug, Clone)]
pub struct PortableValidator {
    /// Precompiled sequence of fixed-layout validation operations and slot metadata.
    plan: ValidatorPlan,
    /// Diagnostic severity and trailing-data policy governing validation execution.
    config: ValidatorConfig,
    /// Preallocated mutable scratchpad reset at the start of each `validate` invocation.
    runtime: ValidatorRuntime,
}

/// Preallocated per-validator mutable scratchpad holding retained slot values and diagnostics.
///
/// Isolated from `PortableValidator` so execution helpers (`exec_ops`, `exec_scalar`) can
/// borrow `plan`/`config` immutably while mutating runtime state and performing transactional
/// checkpoint/rollback on `TaggedChoice` branches.
#[derive(Debug, Clone)]
pub(crate) struct ValidatorRuntime {
    /// Dense slot store retaining prior scalar values referenced by `choiceDispatchKey`.
    pub(crate) values: IndexedValueStore,
    /// Bounded diagnostic buffer populated up to `ValidatorConfig::max_issues`.
    pub(crate) issues: Vec<ValidationIssue>,
    /// Count of diagnostic issues omitted after `issues` reached `max_issues`.
    pub(crate) issues_dropped: usize,
    /// Total count of `ValidationSeverity::Error` issues observed, including dropped ones.
    pub(crate) error_issue_count: usize,
}

impl ValidatorRuntime {
    /// Clears all per-message state while preserving preallocated `values` and `issues` capacity.
    ///
    /// Skips `values.reset()` when `has_slots == false` and skips `issues.clear()` when empty
    /// to eliminate unnecessary zeroing on clean exact-length telemetry streams.
    #[inline]
    pub(crate) fn reset_fast(&mut self, has_slots: bool) {
        if has_slots {
            self.values.reset();
        }
        if !self.issues.is_empty() {
            self.issues.clear();
        }
        self.issues_dropped = 0;
        self.error_issue_count = 0;
    }

    /// Records a validation diagnostic, honoring `max_issues` while always tracking error counts.
    ///
    /// # Arguments
    /// - `max_issues`: Maximum number of `ValidationIssue` records to retain in `self.issues`.
    /// - `term_id`: Owning schema node identifier (`NodeId`) for the failing constraint.
    /// - `kind`: Classification of the XSD check (`FixedValue` or `Facet`).
    /// - `severity`: Configured diagnostic severity from `ValidatorConfig`.
    /// - `byte_pos`: Optional 0-based byte offset (`abs_start / 8`) of the field.
    pub(crate) fn push_issue(
        &mut self,
        max_issues: usize,
        term_id: NodeId,
        kind: ValidationCheckKind,
        severity: ValidationSeverity,
        byte_pos: Option<usize>,
    ) {
        // Always track error-severity count even if the issue buffer is full or `max_issues == 0`,
        // ensuring `ValidationOutcome::is_valid` never reports a false positive.
        if matches!(severity, ValidationSeverity::Error) {
            self.error_issue_count = self.error_issue_count.saturating_add(1);
        }
        // Retain the structured diagnostic only while capacity remains under `max_issues`.
        if self.issues.len() < max_issues {
            self.issues.push(ValidationIssue {
                term_id,
                kind,
                severity,
                byte_pos,
            });
        } else {
            // Track dropped diagnostics so callers can detect truncated diagnostic output.
            self.issues_dropped = self.issues_dropped.saturating_add(1);
        }
    }
}

impl PortableValidator {
    /// Preallocates slot storage and bounded diagnostic buffers for `plan`.
    ///
    /// # Arguments
    /// - `plan`: Compiled `ValidatorPlan` describing the schema layout and slot count.
    /// - `config`: Severity, issue-cap, and trailing-data policy for all subsequent validations.
    ///
    /// # Returns
    /// A ready-to-use `PortableValidator` with `IndexedValueStore` sized to `plan.slot_count()`
    /// and issue buffer preallocated to `config.max_issues.min(64)`.
    #[must_use]
    pub fn new(plan: ValidatorPlan, config: ValidatorConfig) -> Self {
        let slot_cap = plan.slot_count();
        // Cap initial `Vec` preallocation at 64 entries to avoid huge upfront allocations if a
        // caller configures an arbitrarily large `max_issues`.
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
    ///
    /// # Returns
    /// Shared reference to the immutable `ValidatorPlan` passed to `PortableValidator::new`.
    #[inline]
    #[must_use]
    pub const fn plan(&self) -> &ValidatorPlan {
        &self.plan
    }

    /// Returns the compact `ValidationIssue` slice recorded by the most recent `validate` call.
    ///
    /// # Returns
    /// Slice of retained `ValidationIssue` items (at most `ValidatorConfig::max_issues`),
    /// cleared on the next call to `PortableValidator::validate`.
    #[inline]
    #[must_use]
    pub fn issues(&self) -> &[ValidationIssue] {
        &self.runtime.issues
    }

    /// Validates `input` cleanly with zero heap allocations on valid traffic.
    ///
    /// Resets internal runtime state, executes all top-level `ValidatorOp` instructions against
    /// `input`, optionally enforces trailing-data exhaustion, and returns a `ValidationOutcome`
    /// summarizing validity, consumed bit length, processing errors, and retained issues.
    ///
    /// # Arguments
    /// - `input`: Raw physical message bytes to validate from bit offset `0`.
    ///
    /// # Returns
    /// A `ValidationOutcome`. `is_valid` is `true` iff no `ProcessingFailure` occurred and zero
    /// `ValidationSeverity::Error` issues were recorded.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) — Errors and Validation
    pub fn validate(&mut self, input: &[u8]) -> ValidationOutcome {
        // Fast exact-length bytecode VM path for choice-free byte-aligned layouts.
        let bc = self.plan.bytecode();
        if let Some(exact_bytes) = bc.exact_bytes {
            if input.len() < exact_bytes {
                // Delegate short payloads coldly to `exec_ops` so `Truncated` pinpoints the
                // exact first failing element and bit offset.
                return self.validate_fallback_exec_ops(input);
            }
            let Some(exact_slice) = input.get(..exact_bytes) else {
                return self.validate_fallback_exec_ops(input);
            };
            self.runtime.reset_fast(self.plan.slot_count() > 0);
            if let Err(pf) = crate::bytecode_vm::exec_bytecode_exact(
                bc,
                &self.plan,
                &self.config,
                &mut self.runtime,
                exact_slice,
            ) {
                return ValidationOutcome {
                    is_valid: false,
                    consumed_bits: 0,
                    processing_error: Some(pf),
                    issues_count: self.runtime.issues.len(),
                    issues_dropped: self.runtime.issues_dropped,
                };
            }
            let consumed_bits = exact_bytes.saturating_mul(8);
            if !self.config.allow_trailing_data && input.len() > exact_bytes {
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
            return ValidationOutcome {
                is_valid: self.runtime.error_issue_count == 0,
                consumed_bits,
                processing_error: None,
                issues_count: self.runtime.issues.len(),
                issues_dropped: self.runtime.issues_dropped,
            };
        }
        self.validate_fallback_exec_ops(input)
    }

    /// Reference `exec_ops` validator execution used for choice plans, sub-byte layouts,
    /// and short-payload exact-field `Truncated` reporting.
    #[inline(never)]
    pub(crate) fn validate_fallback_exec_ops(&mut self, input: &[u8]) -> ValidationOutcome {
        // Clear retained slots, diagnostics, and counters from any prior message.
        self.runtime.reset_fast(self.plan.slot_count() > 0);

        // Convert byte length to total available bits, saturating on hypothetical >usize::MAX/8 slices.
        let total_bits = input.len().saturating_mul(8);
        // Track the furthest physical bit verified across all operations starting from bit 0.
        let mut consumed_bits = 0usize;
        // Execute the compiled plan starting at root bit offset 0.
        let res = exec_ops(
            self.plan.ops(),
            &self.config,
            &mut self.runtime,
            input,
            total_bits,
            0,
            &mut consumed_bits,
        );

        // Abort immediately on normative processing errors (truncation, choice miss, bad rep, non-ASCII).
        if let Err(pf) = res {
            // Preserve any XSD issues recorded prior to the fatal processing failure.
            return ValidationOutcome {
                is_valid: false,
                consumed_bits,
                processing_error: Some(pf),
                issues_count: self.runtime.issues.len(),
                issues_dropped: self.runtime.issues_dropped,
            };
        }

        // Enforce minimum wire bit length even when an empty root sequence emits zero ops (`AUD-M11`).
        let min_bits = self.plan.min_wire_bits();
        if self.plan.ops().is_empty() && min_bits > 0 {
            if total_bits < min_bits {
                return ValidationOutcome {
                    is_valid: false,
                    consumed_bits: 0,
                    processing_error: Some(ProcessingFailure {
                        term_id: self.plan.root_term_id(),
                        bit_offset: 0,
                        kind: ProcessingFailureKind::Truncated,
                    }),
                    issues_count: self.runtime.issues.len(),
                    issues_dropped: self.runtime.issues_dropped,
                };
            }
            consumed_bits = min_bits;
        }

        // Enforce complete input consumption unless trailing bytes are explicitly allowed.
        if !self.config.allow_trailing_data && total_bits > consumed_bits {
            // Report leftover unconsumed data anchored at `root_term_id` and `consumed_bits`.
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

        // Validation succeeds only when zero error-severity XSD diagnostics were raised.
        // Warnings/info issues leave `is_valid = true` while still populating `issues()`.
        ValidationOutcome {
            is_valid: self.runtime.error_issue_count == 0,
            consumed_bits,
            processing_error: None,
            issues_count: self.runtime.issues.len(),
            issues_dropped: self.runtime.issues_dropped,
        }
    }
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
pub(crate) fn exec_ops(
    ops: &[ValidatorOp],
    config: &ValidatorConfig,
    rt: &mut ValidatorRuntime,
    input: &[u8],
    total_bits: usize,
    base_bit_offset: usize,
    consumed_bits: &mut usize,
) -> Result<(), ProcessingFailure> {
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
                let end = exec_scalar(sc, config, rt, input, total_bits, base_bit_offset)?;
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
                    let end = exec_scalar(elem_op, config, rt, input, total_bits, elem_base)?;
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
        }
    }
    Ok(())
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
fn exec_scalar(
    sc: &ScalarCheckOp,
    config: &ValidatorConfig,
    rt: &mut ValidatorRuntime,
    input: &[u8],
    total_bits: usize,
    base_bit_offset: usize,
) -> Result<usize, ProcessingFailure> {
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

    // Diagnostic byte position rounds down to the containing 0-based byte index.
    let byte_pos = Some(abs_start / 8);
    match sc.wire_kind {
        WireKind::Int { signed } => {
            // Read up to 64 wire bits in configured byte/bit order.
            let raw = read_bits_u64(input, abs_start, sc.bit_length, sc.byte_order, sc.bit_order);
            // Sign-extend narrow (1..=64 bit) signed two's-complement values via left/arithmetic-right shift.
            let val_i128 = if signed && sc.bit_length > 0 && sc.bit_length <= 64 {
                // Shift the sign bit into bit 63, then arithmetic-shift right to sign-extend to `i64`.
                let shift = 64usize.saturating_sub(sc.bit_length);
                let signed_i64 = ((raw.wrapping_shl(shift as u32)) as i64) >> shift;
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
            // Check exact ASCII byte equality for `xs:element/@fixed`.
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
            // Check `xs:enumeration` membership against precompiled ASCII byte slices.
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
const fn map_slot_error_kind(err: SlotError) -> ProcessingFailureKind {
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
pub(crate) fn write_retained_slot(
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
pub(crate) fn check_f64_range(val: f64, r: ScalarRange) -> bool {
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
fn read_bits_u64(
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
    if bit_offset.is_multiple_of(8) && matches!(bit_len, 8 | 16 | 32 | 64) {
        let byte_idx = bit_offset / 8;
        let byte_len = bit_len / 8;
        if let Some(val) = byte_idx
            .checked_add(byte_len)
            .and_then(|end| input.get(byte_idx..end))
            .and_then(|slice| dfdl_core::util::decode_aligned_raw_u64(slice, byte_order))
        {
            return val;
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
