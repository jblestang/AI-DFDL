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

use dfdl_core::kernel::state::IndexedValueStore;
use dfdl_core::pattern::RegexScratch;
use dfdl_sir::semantic::{ValidationCheckKind, ValidationIssue, ValidationSeverity};
use dfdl_sir::types::NodeId;

use crate::plan::ValidatorPlan;

/// Cursor-relative IPS v2 bytecode execution engine.
mod cursor;
/// Fixed-offset static validator execution engine with transactional choice rollback.
mod fixed;
/// Scalar wire decoding, slot retention, and XSD facet/fixed verification helpers.
mod scalar;

use cursor::{exec_cursor_ops, CursorExecCtx};
use fixed::{exec_ops, FixedExecCtx};

/// Default hard cap on dynamic array occurrences (`occursCount` / `parsed` loops) to prevent DoS.
pub const DEFAULT_MAX_DYNAMIC_OCCURS: usize = 65_536;

/// Default hard cap on dynamic explicit-length frames or payloads in bits (64 MiB).
pub const DEFAULT_MAX_DYNAMIC_BITS: usize = 64 * 1024 * 1024 * 8;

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
    /// Constant initiator / magic-byte sequence did not match wire bytes (`MatchConstBytes`).
    DelimiterMismatch,
    /// Strict packed BCD calendar nibble or range violation (`CheckBcdCalendar`).
    InvalidBcdCalendar,
    /// Dynamic `length` or `occursCount` expression failed, overflowed, or yielded a negative value.
    InvalidLength,
    /// Non-recoverable `dfdl:assert` (`failureType="processingError"`) evaluated to `false`.
    AssertionFailed,
    /// Manual alignment requirement (`alignmentKind="manual"`) was violated at the current cursor.
    AlignmentError,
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
    /// Hard cap on dynamic array occurrences (`occursCount` / `parsed` loops) against DoS.
    max_dynamic_occurs: usize,
    /// Hard cap on dynamic explicit-length frames or payloads in bits against DoS.
    max_dynamic_bits: usize,
    /// Preallocated mutable scratchpad reset at the start of each `validate` invocation.
    runtime: ValidatorRuntime,
}

/// Preallocated per-validator mutable scratchpad holding retained slot values and diagnostics.
///
/// Isolated from `PortableValidator` so execution helpers (`exec_ops`, `exec_scalar`) can
/// borrow `plan`/`config` immutably while mutating runtime state and performing transactional
/// checkpoint/rollback on `TaggedChoice` branches.
#[derive(Debug, Clone)]
pub(super) struct ValidatorRuntime {
    /// Dense slot store retaining prior scalar values referenced by `choiceDispatchKey` or IPS v2 exprs.
    pub(super) values: IndexedValueStore,
    /// Bounded diagnostic buffer populated up to `ValidatorConfig::max_issues`.
    pub(super) issues: Vec<ValidationIssue>,
    /// Count of diagnostic issues omitted after `issues` reached `max_issues`.
    pub(super) issues_dropped: usize,
    /// Total count of `ValidationSeverity::Error` issues observed, including dropped ones.
    pub(super) error_issue_count: usize,
    /// Reusable regex VM scratch buffer keeping `xs:pattern` checks zero-alloc in steady state.
    pub(super) regex_scratch: RegexScratch,
}

impl ValidatorRuntime {
    /// Clears all per-message state while preserving preallocated `values` and `issues` capacity.
    ///
    /// Must be called at the start of every `PortableValidator::validate` invocation so slot
    /// values, diagnostics, dropped-issue counters, and error counts from earlier messages
    /// cannot leak into subsequent validations.
    pub(super) fn reset(&mut self) {
        // Reset slot entries and undo journal without deallocating backing storage.
        self.values.reset();
        // Clear retained diagnostics while keeping the `Vec` buffer capacity intact.
        self.issues.clear();
        // Reset overflow and error counters for the incoming message.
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
    pub(super) fn push_issue(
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
            max_dynamic_occurs: DEFAULT_MAX_DYNAMIC_OCCURS,
            max_dynamic_bits: DEFAULT_MAX_DYNAMIC_BITS,
            runtime: ValidatorRuntime {
                values: IndexedValueStore::with_capacity(slot_cap),
                issues: Vec::with_capacity(issue_cap),
                issues_dropped: 0,
                error_issue_count: 0,
                regex_scratch: RegexScratch::new(),
            },
        }
    }

    /// Overrides the anti-DoS cap on dynamic array occurrences (`occursCount` / `parsed` loops).
    #[inline]
    #[must_use]
    pub const fn with_max_dynamic_occurs(mut self, cap: usize) -> Self {
        self.max_dynamic_occurs = cap;
        self
    }

    /// Overrides the anti-DoS cap on dynamic explicit-length frames or payloads in bits.
    #[inline]
    #[must_use]
    pub const fn with_max_dynamic_bits(mut self, bits: usize) -> Self {
        self.max_dynamic_bits = bits;
        self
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
        // Clear retained slots, diagnostics, and counters from any prior message.
        self.runtime.reset();

        // Convert byte length to total available bits, saturating on hypothetical >usize::MAX/8 slices.
        let total_bits = input.len().saturating_mul(8);
        // Track the furthest physical bit verified across all operations starting from bit 0.
        let mut consumed_bits = 0usize;
        // Dispatch either the untouched static fast path or the cursor-relative IPS v2 path.
        let res = if self.plan.is_cursor_plan() {
            let ctx = CursorExecCtx {
                config: &self.config,
                input,
                max_dynamic_occurs: self.max_dynamic_occurs,
                max_dynamic_bits: self.max_dynamic_bits,
            };
            exec_cursor_ops(
                self.plan.ops(),
                &ctx,
                &mut self.runtime,
                total_bits,
                &mut consumed_bits,
            )
        } else {
            let fctx = FixedExecCtx {
                config: &self.config,
                input,
                total_bits,
                base_bit_offset: 0,
            };
            exec_ops(
                self.plan.ops(),
                &fctx,
                &mut self.runtime,
                &mut consumed_bits,
            )
        };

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

        // Validation succeeds only when all emitted ops (including framing/skip ops covering
        // every bit up to the exit cursor, `AUD-C01`) succeed and zero error-severity XSD
        // diagnostics were raised.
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
