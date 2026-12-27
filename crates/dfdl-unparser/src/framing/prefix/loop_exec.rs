//! Prefixed-length estimation, alignment convergence, and scratch-writer unparsing (`DFDL §12.3.4`).
//!
//! Elements with `dfdl:lengthKind="prefixed"` require emitting a serialized length prefix before
//! their payload, even though the payload length (in bits, bytes, or characters) is often unknown
//! until the payload itself has been unparsed. This module implements both the fast direct-emission
//! path and the general fixed-point scratch-buffer unparser:
//!
//! 1. **Direct fast path**: When semantic `TermAnalysis` proves a constant binary payload bit
//!    width (`exact_payload_bits`), there is no nested prefix or raw stop-byte override, and
//!    `dfdl:lengthUnits` divides the bit width cleanly (`Bits`, or `Bytes` on whole bytes), the
//!    prefix length is written straight to the main `BitWriter` followed immediately by the body.
//! 2. **Iterative fixed-point scratch loop**: Otherwise, `unparse_with_prefix_length_exact`
//!    unparses the payload into a temporary `BitWriter<VecByteSink>` initialized at an estimated
//!    start bit offset and `bitOrder`, measures the serialized payload in `lengthUnits`, probes the
//!    resulting prefix width and post-prefix `bitOrder` on a scratch prefix writer, and repeats
//!    (up to `MAX_PASSES = 4`) until the estimated and actual payload start bit and `bitOrder`
//!    converge.
//!
//! # Architecture & Execution Paths
//!
//! ```text
//! unparse_with_prefix_length_exact(term, is_eff_text, exact_payload_bits, unparse_body)
//!   |
//!   +--[constant binary width, no nested prefix, no raw stop override, Bits or whole Bytes]
//!   |     -> write_prefix_length(val_len) -> unparse_body(self) directly
//!   |
//!   +--[general / text / variable-width / nested prefix]
//!         -> seed (est_start_bit, est_init_bo) via prefixed_content_start_bit()
//!         -> loop pass in 0..4:
//!              1. unparse_body into scratch BitWriter at (est_start_bit, est_init_bo)
//!              2. count_payload_length_units() -> val_len
//!              3. probe write_prefix_length(val_len) + optional align_for_delimiter()
//!                 -> (actual_start_bit, actual_post_pfx_bo)
//!              4. if converged: commit scratch state, emit prefix, write_bit_chunk(), pad tail
//!                 else: rollback VariableMap, update estimates, retry
//! ```
//!
//! # Key Invariants
//!
//! - **Transactional scratch state**: `VariableMap` mutations are checkpointed before each pass and
//!   rolled back on error or non-convergence; `ovc_values`, `unparsed_start_bits`,
//!   `validation_errors`, `warnings`, and `content_length_cache` updates from a scratch pass are
//!   held locally and merged into the parent `UnparserEngine` only after convergence.
//! - **Nested prefix alignment probing**: On pass `0`, a `NotByteAligned` error from a nested
//!   prefix is retried once after rounding the estimated start bit up to the next byte boundary.
//! - **Sub-byte tail padding**: When `dfdl:lengthUnits="bytes"` produces a non-byte-aligned bit
//!   count, trailing fill bits are emitted so the wire stream matches the rounded-up byte count.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — `dfdl:bitOrder` and byte-boundary transitions
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) — `dfdl:byteOrder`
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment (MTA)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Fill byte padding
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthUnits` (`bits`, `bytes`, `characters`)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"` (`dfdl:prefixLengthType`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Unparsing semantics
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — `dfdl:contentLength` and `dfdl:valueLength` functions

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_core::io::VecByteSink;

use crate::{
    is_nested_prefix_alignment_probe_err, suspensions, write_fill_padding, UnparserEngine,
};
use dfdl_sir::semantic::SemanticTerm;

/// Prefix-length estimation, scratch-engine forking, and convergence unparsing helpers.
impl<'a> UnparserEngine<'a> {
    /// Estimates the 0-based bit position immediately after writing `desc`, recursively accounting
    /// for any nested prefix descriptors and Mandatory Text Alignment (MTA).
    ///
    /// Used before unparsing the prefixed payload into a scratch `BitWriter` so that bit-level
    /// alignment and character-encoding alignment inside the payload match the final wire stream.
    ///
    /// # Arguments
    ///
    /// - `pos`: 0-based starting bit offset at which `desc` (or its innermost nested prefix) begins.
    /// - `desc`: Resolved `PrefixLengthDescriptor` describing the prefix simple type.
    /// - `term`: Prefixed `SemanticTerm` providing fallback encoding and `alignmentKind`.
    ///
    /// # Returns
    ///
    /// Estimated 0-based bit offset immediately following `desc`, saturated at `usize::MAX`.
    ///
    /// # Edge Cases
    ///
    /// - When `desc.encoding` is `None`, the parent `term`'s effective encoding is used.
    /// - Under `AlignmentKind::Explicit`, Mandatory Text Alignment is skipped even if `desc.is_text()`.
    /// - Unpadded nested outer text prefixes can shrink down to a single digit character, so their
    ///   estimated width is clamped to at least `1` bit via `.max(1)` after character-width lookup.
    /// - Arithmetic uses `saturating_add`/`saturating_sub` and `checked_rem` so extreme or
    ///   zero-aligned offsets never panic or wrap.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    fn estimate_prefix_end_bit(
        &self,
        mut pos: usize,
        desc: &dfdl_sir::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
    ) -> usize {
        // Recursively advance past any inner (nested) prefix length descriptor first.
        if let Some(ref nested) = desc.nested {
            pos = self.estimate_prefix_end_bit(pos, nested, term);
        }
        // Prefix descriptors inherit the parent term's effective encoding when unspecified.
        let eff_enc = desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref(term));
        // Text prefixes under automatic alignment incur Mandatory Text Alignment before emitting.
        if desc.is_text()
            && term.framing.alignment_kind == dfdl_sir::types::AlignmentKind::Automatic
        {
            let pfx_mta = dfdl_core::encoding::encoding_mandatory_alignment_bits(eff_enc);
            if pfx_mta > 1 {
                let rem = pos.checked_rem(pfx_mta).unwrap_or(0);
                if rem > 0 {
                    // Advance `pos` to the next multiple of `pfx_mta`.
                    pos = pos.saturating_add(pfx_mta.saturating_sub(rem));
                }
            }
        }
        // Determine the bit width contributed by `desc` itself.
        let own_bits = if desc.nested.is_some() && desc.is_text() {
            // Unpadded nested outer text prefixes are at least 1 digit character wide.
            eff_enc
                .char_bits()
                .unwrap_or_else(|| dfdl_core::encoding::encoding_char_width_bits(eff_enc))
                .max(1)
        } else {
            // Non-nested or binary prefixes use the descriptor's compiled bit width for `eff_enc`.
            desc.prefix_bits_for_encoding(eff_enc)
        };
        pos.saturating_add(own_bits)
    }

    /// Computes the estimated 0-based bit offset where a prefixed element's payload begins,
    /// accounting for the prefix length field and optional post-prefix Mandatory Text Alignment.
    ///
    /// This value seeds the initial bit offset of the scratch `BitWriter` so that any alignment
    /// skips inside the payload see the same modulo-alignment phase as in the final output.
    ///
    /// # Arguments
    ///
    /// - `term`: Prefixed `SemanticTerm` whose `prefixLengthType` and `framing` govern the prefix.
    /// - `align_for_simple_text`: When `true` (effective text representation), applies Mandatory
    ///   Text Alignment for `term`'s effective encoding when `alignmentKind` is `Automatic`.
    ///
    /// # Returns
    ///
    /// Estimated 0-based bit offset immediately before the prefixed element's content/delimiter.
    ///
    /// # Edge Cases
    ///
    /// - If `term` has no compiled `prefixLengthType`, the prefix width defaults to `16` bits
    ///   (matching the `xs:unsignedShort` fallback in `write_prefix_length`).
    /// - `align_for_simple_text` is `false` for binary payloads, skipping post-prefix MTA.
    /// - Encodings with `mta_bits <= 1` (such as 8-bit byte encodings like UTF-8/ASCII or bit-level
    ///   encodings) require no additional post-prefix alignment beyond the prefix end bit.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    pub(crate) fn prefixed_content_start_bit(
        &self,
        term: &SemanticTerm,
        align_for_simple_text: bool,
    ) -> usize {
        // Start from the current 0-based bit position in the active output writer.
        let mut pos = self.writer.position().0;
        let desc_opt = self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.prefix_length_type.as_deref());
        // Estimate the end of the prefix (falling back to 16 bits for default `xs:unsignedShort`).
        pos = match desc_opt {
            Some(desc) => self.estimate_prefix_end_bit(pos, desc, term),
            None => pos.saturating_add(16),
        };
        // Apply post-prefix Mandatory Text Alignment when unparsing text content under Automatic mode.
        if align_for_simple_text
            && term.framing.alignment_kind == dfdl_sir::types::AlignmentKind::Automatic
        {
            let mta_bits =
                dfdl_core::encoding::encoding_mandatory_alignment_bits(self.eff_encoding_ref(term));
            if mta_bits > 1 {
                let rem = pos.checked_rem(mta_bits).unwrap_or(0);
                if rem > 0 {
                    // Round up to the next encoding MTA boundary.
                    pos = pos.saturating_add(mta_bits.saturating_sub(rem));
                }
            }
        }
        pos
    }

    /// Pads a sub-byte `dfdl:lengthUnits="bytes"` prefixed element payload up to the advertised
    /// whole-byte boundary using `term`'s effective `dfdl:fillByte`.
    ///
    /// Because `count_payload_length_units` rounds partial-byte payloads upward via `div_ceil(8)`
    /// when `lengthUnits` is `Bytes`, the emitted prefix advertises a whole number of bytes; this
    /// helper emits the remaining `1..=7` fill bits so the physical stream matches the prefix.
    ///
    /// # Arguments
    ///
    /// - `payload_bits`: Exact number of payload bits written for `term`.
    /// - `term`: Prefixed `SemanticTerm` providing `lengthUnits` and effective `fillByte`.
    ///
    /// # Returns
    ///
    /// `Ok(())` when no padding is needed or once the trailing fill bits have been written.
    ///
    /// # Errors
    ///
    /// Propagates errors from evaluating `dfdl:fillByte` or writing fill bits to `self.writer`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — `dfdl:fillByte` padding
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthUnits="bytes"`
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    pub(crate) fn pad_sub_byte_prefixed_tail(
        &mut self,
        payload_bits: usize,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // Only `LengthUnits::Bytes` payloads with a non-zero bit remainder require byte-tail fill.
        if term.framing.length_units == dfdl_sir::types::LengthUnits::Bytes
            && !payload_bits.is_multiple_of(8)
        {
            // Compute the 1..=7 trailing bits needed to finish the partial byte.
            let pad_bits = 8usize.saturating_sub(payload_bits % 8);
            let fill = self.eff_fill_byte_value(term)?;
            write_fill_padding(self.writer, fill, pad_bits)?;
        }
        Ok(())
    }

    /// Forks a scratch `UnparserEngine<'b>` bound to `sub_writer`, inheriting read-only context
    /// without allocating a fresh `VariableMap`.
    ///
    /// Callers that execute speculative or multi-pass unparsing (such as prefix-length probing or
    /// `dfdl:contentLength` measurement) temporarily move `self.active_variable_map` into the
    /// returned scratch engine if needed and collect/commit `ovc_values`, `unparsed_start_bits`,
    /// `validation_errors`, `warnings`, and `content_length_cache` only once the pass succeeds.
    ///
    /// # Arguments
    ///
    /// - `sub_writer`: Scratch `BitWriter<W>` receiving speculative output bits.
    ///
    /// # Returns
    ///
    /// A detached `UnparserEngine<'b>` sharing schema, infoset, and registry references, with fresh
    /// diagnostic/delimiter/counter state and cloned undoable maps.
    ///
    /// # State Isolation
    ///
    /// - `active_variable_map`: initialized to `None` so callers control ownership and rollback.
    /// - `active_delimiters` and `raw_stop_bytes_override`: reset to empty/`None`.
    /// - `validation_errors`, `warnings`, and fused sequence counters: reset so scratch passes do
    ///   not leak duplicate diagnostics or metrics.
    pub(crate) fn fork_scratch<'b, W: ByteSink + 'b>(
        &self,
        sub_writer: &'b mut BitWriter<W>,
    ) -> UnparserEngine<'b>
    where
        'a: 'b,
    {
        UnparserEngine {
            // Read-only schema, document, and registry context shared by reference.
            schema: self.schema,
            writer: sub_writer,
            // Detached variable map: caller transfers ownership if variable mutation is required.
            active_variable_map: None,
            doc: self.doc,
            // Path and occurrence context cloned so relative XPath expressions resolve identically.
            base_path: self.base_path.clone(),
            current_path: self.current_path.clone(),
            path_stack: self.path_stack.clone(),
            current_occurs_index: self.current_occurs_index,
            in_array_context: self.in_array_context,
            suppress_stop_value_side_effects: self.suppress_stop_value_side_effects,
            child_cursor: 0,
            // Fresh delimiter/namespace/override state for the isolated scratch writer.
            active_delimiters: Vec::new(),
            current_namespaces: self.current_namespaces,
            // Clone OVC, start-bit, and length-cache tables so failed passes can be discarded.
            ovc_values: crate::suspensions::UndoMap::from_map(self.ovc_values.clone_map()),
            unparsed_start_bits: self.unparsed_start_bits.clone(),
            raw_stop_bytes_override: None,
            content_length_cache: core::cell::RefCell::new(
                self.content_length_cache.borrow().clone(),
            ),
            current_term_id: self.current_term_id,
            // Propagate engine-global suspension replay ceiling into scratch sub-unparser (`AUD-16`).
            suspension_replay_budget: self.suspension_replay_budget,
            // Preserve validation/trace configuration while isolating per-pass diagnostics.
            validation_mode: self.validation_mode,
            diagnostics: crate::UnparseDiagnostics::default(),
            // Carry dynamic runtime overrides and measurement flags into the scratch pass.
            dynamic_overrides: self.dynamic_overrides.clone(),
            measure_strip: self.measure_strip,
            measuring_length: self.measuring_length,
            sequence_depth: self.sequence_depth,
            debug_trace: self.debug_trace,
            // Isolate warnings, separator suppression, and fused-sequence counters from parent state.
            skip_next_leading_sep: false,
            function_registry: self.function_registry,
            layer_registry: self.layer_registry,
            fused_telemetry: crate::FusedExecTelemetry {
                force_general_exec: self.fused_telemetry.force_general_exec,
                hits: 0,
                fallbacks: 0,
            },
            // Propagate resource limits, nesting depth, and layer base bit offset into scratch pass.
            limits: self.limits,
            current_nesting_depth: self.current_nesting_depth,
            start_bit_base_offset: self.start_bit_base_offset,
        }
    }
}

/// Harvested side effects from a speculative scratch `UnparserEngine` run (`AUD-F01`, `AUD-F02`).
///
/// Centralizing scratch-engine extraction and commit in [`UnparserEngine::harvest_scratch`]
/// and [`UnparserEngine::commit_scratch`] guarantees `active_variable_map`, `ovc_values`,
/// `unparsed_start_bits`, diagnostics, `content_length_cache`, and `suspension_replay_budget`
/// are never silently dropped across call sites.
pub(crate) struct ScratchOutcome {
    /// Updated variable map ownership transferred back from the scratch engine.
    pub(crate) vmap: Option<dfdl_core::expr::variables::VariableMap>,
    /// Resolved `outputValueCalc` entries accumulated during the scratch run.
    pub(crate) ovc: alloc::collections::BTreeMap<String, dfdl_core::infoset::value::DfdlValue>,
    /// Start-bit anchors recorded for `dfdl:contentLength` / `dfdl:valueLength`.
    pub(crate) start_bits: alloc::collections::BTreeMap<String, usize>,
    /// Validation diagnostics emitted during the scratch run.
    pub(crate) val_errors: Vec<DFDLError>,
    /// Count of validation errors dropped due to diagnostic buffer limits.
    pub(crate) val_dropped: usize,
    /// Runtime warnings emitted during the scratch run.
    pub(crate) warnings: Vec<String>,
    /// Updated content-length memoization cache.
    pub(crate) content_length_cache: dfdl_expression::context::ContentLengthCache,
    /// Remaining global suspension replay budget after nested scratch execution.
    pub(crate) suspension_replay_budget: usize,
}

impl<'a> UnparserEngine<'a> {
    /// Drains mutable state and diagnostics from a finished scratch `UnparserEngine`.
    pub(crate) fn harvest_scratch(mut sub: UnparserEngine<'_>) -> ScratchOutcome {
        let vmap = sub.active_variable_map.take();
        let ovc = core::mem::take(&mut sub.ovc_values).into_map();
        let start_bits = core::mem::take(&mut sub.unparsed_start_bits);
        let val_errors = core::mem::take(&mut sub.diagnostics.errors);
        let val_dropped = sub.diagnostics.errors_dropped;
        let warnings = core::mem::take(&mut sub.diagnostics.warnings);
        let content_length_cache = core::mem::take(&mut *sub.content_length_cache.borrow_mut());
        let suspension_replay_budget = sub.suspension_replay_budget;
        drop(sub);
        ScratchOutcome {
            vmap,
            ovc,
            start_bits,
            val_errors,
            val_dropped,
            warnings,
            content_length_cache,
            suspension_replay_budget,
        }
    }

    /// Commits a converged [`ScratchOutcome`] back into `self`, including `suspension_replay_budget`.
    pub(crate) fn commit_scratch(&mut self, mut outcome: ScratchOutcome) {
        self.active_variable_map = outcome.vmap;
        for (k, v) in outcome.ovc {
            if self.ovc_values.get(&k) != Some(&v) {
                self.ovc_values.insert(k, v);
            }
        }
        if self.schema.needs_unparsed_start_bits() {
            for (k, v) in outcome.start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
        }
        self.diagnostics.errors.append(&mut outcome.val_errors);
        self.diagnostics.errors_dropped = self
            .diagnostics
            .errors_dropped
            .saturating_add(outcome.val_dropped);
        self.diagnostics.warnings.append(&mut outcome.warnings);
        *self.content_length_cache.borrow_mut() = outcome.content_length_cache;
        self.suspension_replay_budget = outcome.suspension_replay_budget;
    }

    /// Executes `unparse_body` inside a fixed-point scratch loop (up to `MAX_PASSES = 10`) so
    /// variable-width or nested prefixes and sub-byte post-prefix `bitOrder` shifts converge
    /// cleanly before emitting the prefix length header and replaying the payload bits.
    ///
    /// Thin convenience wrapper around `unparse_with_prefix_length_exact` with
    /// `exact_payload_bits = None`, forcing scratch-buffer measurement and convergence.
    ///
    /// # Arguments
    ///
    /// - `term`: Prefixed `SemanticTerm` (`dfdl:lengthKind="prefixed"`).
    /// - `is_eff_text`: `true` when `term`'s effective representation is `Text` (enabling MTA).
    /// - `unparse_body`: Closure that unparses the element's content/value into the provided engine.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the prefix, payload bits, and any sub-byte tail padding have been written.
    ///
    /// # Errors
    ///
    /// Propagates errors from `unparse_body`, prefix encoding/bounds checks, convergence failure,
    /// or writer I/O.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Unparsing
    pub(crate) fn unparse_with_prefix_length<F>(
        &mut self,
        term: &SemanticTerm,
        is_eff_text: bool,
        unparse_body: F,
    ) -> DFDLResult<()>
    where
        F: FnMut(&mut UnparserEngine<'_>) -> DFDLResult<()>,
    {
        self.unparse_with_prefix_length_exact(term, is_eff_text, None, unparse_body)
    }

    /// Prefix-length unparse driver that bypasses scratch-buffer convergence when semantic
    /// `TermAnalysis` proves an exact constant binary payload bit width (`exact_payload_bits`).
    ///
    /// # Algorithm
    ///
    /// 1. **Direct fast path**: Eligible only when `exact_payload_bits` is `Some`, `!is_eff_text`,
    ///    `raw_stop_bytes_override` is `None`, `term` has no nested prefix, and `lengthUnits` is
    ///    either `Bits` or `Bytes` with a byte-multiple bit width. Writes the prefix directly via
    ///    `write_prefix_length`, records `unparsed_start_bits` if required, and invokes
    ///    `unparse_body(self)` in place.
    /// 2. **Scratch convergence loop (`MAX_PASSES = 4`)**:
    ///    - Snapshots `VariableMap` (`checkpoint`) and `raw_stop_bytes_override`.
    ///    - Unparses `unparse_body` into a fresh `BitWriter<VecByteSink>` initialized at
    ///      `(est_init_bo, eff_bo, est_start_bit)`.
    ///    - On pass `0`, if a nested prefix encounters `NotByteAligned` at an unaligned
    ///      `est_start_bit`, rounds `est_start_bit` up to the next byte boundary and retries.
    ///    - Measures `payload_bits` and converts them to `val_len` in `term.framing.length_units`
    ///      via `count_payload_length_units`.
    ///    - Probes `write_prefix_length` (plus `align_for_delimiter` when `is_eff_text`) on a
    ///      scratch `pfx_writer` starting at `prefix_start_bit` to obtain `actual_start_bit` and
    ///      `actual_post_pfx_bo`.
    ///    - Once `actual_start_bit == est_start_bit && actual_post_pfx_bo == est_init_bo`, commits
    ///      scratch OVC/start-bit/diagnostic/cache state, writes the prefix, replays payload bits
    ///      via `suspensions::write_bit_chunk`, and emits any sub-byte byte-unit tail padding.
    ///    - Otherwise rolls back `VariableMap`, updates estimates, and loops.
    ///
    /// # Arguments
    ///
    /// - `term`: Prefixed `SemanticTerm` (`dfdl:lengthKind="prefixed"`).
    /// - `is_eff_text`: `true` when `term`'s effective representation is `Text`.
    /// - `exact_payload_bits`: Optional compile-time constant bit width from `TermAnalysis`.
    /// - `unparse_body`: Closure that serializes the element's payload (possibly invoked multiple
    ///   times during convergence).
    ///
    /// # Returns
    ///
    /// `Ok(())` once the prefix, payload, and any sub-byte padding are committed to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if convergence does not stabilize within `MAX_PASSES` (4)
    /// iterations, or propagates body, prefix-encoding, alignment, or bitstream errors.
    ///
    /// # Edge Cases & Convergence Termination
    ///
    /// - `MAX_PASSES = 4` accommodates: (pass 0) nested-prefix byte-alignment probe recovery;
    ///   (pass 1) variable-digit text prefix width or MTA shift discovery; (pass 2) stabilization
    ///   if the prefix's own digit count or `bitOrder` transition shifts alignment; and (pass 3)
    ///   final fixed-point confirmation.
    /// - Text elements (`is_eff_text == true`), `LengthUnits::Characters`, nested prefixes, and
    ///   active `raw_stop_bytes_override` always take the scratch path so character counting,
    ///   delimiter alignment, and stop-value overrides are evaluated against the serialized bytes.
    /// - `raw_stop_bytes_override` is restored on every error exit and on convergence failure so
    ///   parent unparsing never observes a leaked `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — `dfdl:bitOrder`
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — `dfdl:contentLength` / `dfdl:valueLength` start-bit tracking
    pub(crate) fn unparse_with_prefix_length_exact<F>(
        &mut self,
        term: &SemanticTerm,
        is_eff_text: bool,
        exact_payload_bits: Option<usize>,
        mut unparse_body: F,
    ) -> DFDLResult<()>
    where
        F: FnMut(&mut UnparserEngine<'_>) -> DFDLResult<()>,
    {
        // Detect whether the prefix simpleType itself carries a nested prefix length descriptor.
        let has_nested_prefix = self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.prefix_length_type.as_deref())
            .is_some_and(|d| d.nested.is_some());
        // Direct fast path: skip scratch buffering when the exact binary payload width is known.
        if let Some(payload_bits) = exact_payload_bits {
            // Fast path excludes text (MTA/character counting), stop-byte overrides, and nested prefixes.
            let can_direct_emit = !is_eff_text
                && self.raw_stop_bytes_override.is_none()
                && !has_nested_prefix
                && match term.framing.length_units {
                    dfdl_sir::types::LengthUnits::Bits => true,
                    // Byte-unit fast path requires whole bytes because sub-byte payloads need tail fill.
                    dfdl_sir::types::LengthUnits::Bytes => payload_bits.is_multiple_of(8),
                    dfdl_sir::types::LengthUnits::Characters => false,
                };
            if can_direct_emit {
                // Convert the constant bit width into the prefix's declared `lengthUnits`.
                let val_len = match term.framing.length_units {
                    dfdl_sir::types::LengthUnits::Bits => payload_bits,
                    dfdl_sir::types::LengthUnits::Bytes => payload_bits.checked_div(8).unwrap_or(0),
                    dfdl_sir::types::LengthUnits::Characters => 0,
                };
                // Emit the prefix header directly before streaming the body into `self.writer`.
                self.write_prefix_length(val_len, term)?;
                // Record payload start bit for downstream `dfdl:contentLength`/`dfdl:valueLength` lookups.
                if self.schema.needs_unparsed_start_bits() {
                    let pfx_key = self.try_current_infoset_path_key()?;
                    // Skip synthetic root/empty keys that do not identify a named element instance.
                    if !pfx_key.is_empty() && pfx_key != "/" {
                        self.unparsed_start_bits.insert(
                            pfx_key,
                            self.writer
                                .position()
                                .0
                                .saturating_add(self.start_bit_base_offset),
                        );
                    }
                }
                // Unparse body directly into `self.writer` and verify bit count matches `payload_bits`.
                let body_start = self.writer.position().0;
                unparse_body(self)?;
                // Verify static TermAnalysis width matches the actual bits written by `unparse_body`
                // with a fallible invariant error instead of panicking in debug builds (`AUD-C04`).
                let actual_bits = self.writer.position().0.saturating_sub(body_start);
                if actual_bits != payload_bits {
                    return Err(DFDLError::internal_invariant_static(
                        "Prefixed direct-emit bit count diverged from constant TermAnalysis width",
                    ));
                }
                return Ok(());
            }
        }

        // Capture initial stream position, estimated payload start, and bit/byte orders for convergence.
        let prefix_start_bit = self.writer.position().0;
        let mut est_start_bit = self.prefixed_content_start_bit(term, is_eff_text);
        let init_bo = self.writer.bit_order();
        let mut est_init_bo = init_bo;
        let eff_bo = self.eff_byte_order(term);
        // Checkpoint variable state and take `raw_stop_bytes_override` so passes can retry cleanly.
        let vmap_cp = self
            .active_variable_map
            .as_ref()
            .map(dfdl_core::expr::variables::VariableMap::checkpoint);
        let raw_stop_snap = self.raw_stop_bytes_override.take();

        // Bound convergence iterations to accommodate up to depth-8 nested prefix chains.
        const MAX_PASSES: usize = 10;
        for pass in 0..MAX_PASSES {
            // Initialize a scratch `BitWriter` at the current estimated payload bit offset and bitOrder.
            let sink = VecByteSink::new();
            let mut sub_writer = dfdl_core::io::bitstream::BitWriter::with_bit_offset(
                sink,
                est_init_bo,
                eff_bo,
                est_start_bit,
            );
            // Fork scratch engine and transfer variable map + raw stop-byte override for this pass.
            let mut sub_unparser = self.fork_scratch(&mut sub_writer);
            sub_unparser.active_variable_map = self.active_variable_map.take();
            sub_unparser.raw_stop_bytes_override = raw_stop_snap.clone();

            if let Err(err) = unparse_body(&mut sub_unparser) {
                // Roll back variable mutations and restore ownership before inspecting the error.
                let mut restored_vm = sub_unparser.active_variable_map.take();
                if let (Some(ref mut vm), Some(cp)) = (&mut restored_vm, vmap_cp) {
                    vm.rollback(cp);
                }
                self.active_variable_map = restored_vm;
                drop(sub_unparser);
                // On pass 0, an unaligned nested-prefix estimate can trigger `NotByteAligned`;
                // round `est_start_bit` up to the next byte boundary and retry.
                if pass == 0
                    && has_nested_prefix
                    && !est_start_bit.is_multiple_of(8)
                    && is_nested_prefix_alignment_probe_err(&err)
                {
                    est_start_bit = est_start_bit.div_ceil(8).saturating_mul(8);
                    continue;
                }
                // Non-recoverable body error: restore override state and propagate.
                self.raw_stop_bytes_override = raw_stop_snap;
                return Err(err);
            }

            // Harvest scratch side effects without committing them to `self` until convergence.
            let mut outcome = Self::harvest_scratch(sub_unparser);

            // Compute exact serialized payload bit count and flush any partial trailing byte.
            let payload_bits = sub_writer.position().0.saturating_sub(est_start_bit);
            let src_bit_order = sub_writer.bit_order();
            if payload_bits > 0 {
                // Flush the scratch writer so any sub-byte tail is materialized in `payload_bytes`.
                if let Err(e) = sub_writer.flush() {
                    if let (Some(ref mut vm), Some(cp)) = (&mut outcome.vmap, vmap_cp) {
                        vm.rollback(cp);
                    }
                    self.active_variable_map = outcome.vmap;
                    self.raw_stop_bytes_override = raw_stop_snap;
                    return Err(e);
                }
            }
            let payload_bytes = sub_writer.into_sink().into_vec();

            // Translate raw payload bits/bytes into `term`'s `lengthUnits` (bits, bytes, or chars).
            let val_len = match self.count_payload_length_units(
                &payload_bytes,
                payload_bits,
                est_start_bit % 8,
                est_init_bo,
                src_bit_order,
                term,
            ) {
                Ok(n) => n,
                Err(e) => {
                    if let (Some(ref mut vm), Some(cp)) = (&mut outcome.vmap, vmap_cp) {
                        vm.rollback(cp);
                    }
                    self.active_variable_map = outcome.vmap;
                    self.raw_stop_bytes_override = raw_stop_snap;
                    return Err(e);
                }
            };

            // Measure the actual prefix end bit and post-prefix bitOrder on a scratch BitWriter
            // so nested/variable-width prefixes and sub-byte prefix bitOrder shifts converge.
            let mut pfx_writer = dfdl_core::io::bitstream::BitWriter::with_bit_offset(
                VecByteSink::new(),
                init_bo,
                eff_bo,
                prefix_start_bit,
            );
            let mut pfx_unparser = self.fork_scratch(&mut pfx_writer);
            pfx_unparser.active_variable_map = outcome.vmap.take();
            let pfx_res = pfx_unparser
                .write_prefix_length(val_len, term)
                .and_then(|()| {
                    // Text payloads also require Mandatory Text Alignment before the payload starts.
                    if is_eff_text {
                        pfx_unparser.align_for_delimiter(term)
                    } else {
                        Ok(())
                    }
                });
            outcome.vmap = pfx_unparser.active_variable_map.take();
            outcome.suspension_replay_budget = pfx_unparser.suspension_replay_budget;
            drop(pfx_unparser);
            if let Err(e) = pfx_res {
                // Roll back variable mutations if prefix encoding or bounds validation failed.
                if let (Some(ref mut vm), Some(cp)) = (&mut outcome.vmap, vmap_cp) {
                    vm.rollback(cp);
                }
                self.active_variable_map = outcome.vmap;
                self.raw_stop_bytes_override = raw_stop_snap;
                return Err(e);
            }
            let actual_start_bit = pfx_writer.position().0;
            let actual_post_pfx_bo = pfx_writer.bit_order();

            // Convergence check: both the payload start bit and initial bitOrder match our estimate.
            if actual_start_bit == est_start_bit && actual_post_pfx_bo == est_init_bo {
                // Commit variable map, OVC cache, start-bit table, diagnostics, cache, and replay budget.
                self.commit_scratch(outcome);

                // Emit the converged prefix length and optional post-prefix MTA to the real writer.
                self.write_prefix_length(val_len, term)?;
                if is_eff_text {
                    self.align_for_delimiter(term)?;
                }
                // Record the true payload start bit for `dfdl:contentLength`/`dfdl:valueLength`.
                if self.schema.needs_unparsed_start_bits() {
                    let pfx_key = self.try_current_infoset_path_key()?;
                    // Ignore empty or root `/` keys; only element paths participate in start-bit tracking.
                    if !pfx_key.is_empty() && pfx_key != "/" {
                        self.unparsed_start_bits.insert(
                            pfx_key,
                            self.writer
                                .position()
                                .0
                                .saturating_add(self.start_bit_base_offset),
                        );
                    }
                }
                // Replay the exact scratch payload bits while preserving `est_init_bo`..`src_bit_order`.
                suspensions::write_bit_chunk(
                    self.writer,
                    &payload_bytes,
                    payload_bits,
                    est_start_bit % 8,
                    est_init_bo,
                    src_bit_order,
                )?;
                // Pad partial-byte `LengthUnits::Bytes` payloads to the advertised byte boundary.
                return self.pad_sub_byte_prefixed_tail(payload_bits, term);
            }

            // Did not converge yet: roll back variable mutations and retry using measured values.
            if let (Some(ref mut vm), Some(cp)) = (&mut outcome.vmap, vmap_cp) {
                vm.rollback(cp);
            }
            self.active_variable_map = outcome.vmap;
            est_start_bit = actual_start_bit;
            est_init_bo = actual_post_pfx_bo;
        }

        // Exhausted `MAX_PASSES` without stabilizing prefix width/alignment; abort unparse.
        self.raw_stop_bytes_override = raw_stop_snap;
        Err(DFDLError::unparse_static(
            dfdl_core::UnparseKind::General,
            "Unparse Error: Nested prefix length alignment failed to converge",
        ))
    }
}
