//! Unordered sequence group unparsing with member occurrence grouping and separator suppression.
//!
//! # Purpose and Architecture
//!
//! This module implements unparsing for DFDL unordered sequences (`dfdl:sequenceKind="unordered"`),
//! operating as a sibling to the ordered sequence unparser in `kernel::unparser::groups::ordered`.
//! Rather than iterating schema members in declaration order, an unordered sequence consumes
//! child elements from the infoset in document order, matching each child by QName against
//! visible (`!is_hidden`) element members of the sequence.
//!
//! # Processing Phases
//!
//! 1. **Infoset child consumption**: Consumes contiguous matching children from
//!    `parent_elem.children[self.child_cursor..]` in infoset order, tracking per-member counts in
//!    `counts` and stopping cleanly when an element does not match any visible sequence member
//!    (allowing enclosing sequences to consume outer siblings).
//! 2. **Separator handling and empty suppression**: Evaluates `dfdl:separatorPosition` (`Prefix`,
//!    `Infix`, `Postfix`) and `dfdl:separatorSuppressionPolicy` (`Never`, `AnyEmpty`,
//!    `TrailingEmpty`, `TrailingEmptyStrict`) using both static occurrence requirements and
//!    two-phase lookahead (`unordered_has_subsequent_output`).
//! 3. **Missing-occurrence synthesis and bounds enforcement**: After all matching children are
//!    consumed, walks remaining schema members to synthesize missing required occurrences (via
//!    `outputValueCalc`, `useNilForDefault`, default values, or defaultable complex types) and
//!    enforce `minOccurs` / `maxOccurs` according to `dfdl:occursCountKind`.
//! 4. **Forward-reference suspension and replay**: Whenever an element, hidden/suppressed side
//!    effect, or dynamic separator raises a suspendable `outputValueCalc` forward-reference error,
//!    the engine rolls back to a checkpoint, captures a `TailCaptureOrigin` and
//!    `UnorderedTailContinuation`, and later resolves deferred segments in fixed-point passes via
//!    `UnparserEngine::resolve_suspensions` (`ReplayMode::Unordered`).
//!
//! # Key Invariants
//!
//! - `counts.len() == eval_ctx.seq.members.len()`, indexed by schema member order.
//! - Non-represented members (`HAS_INPUT_VALUE_CALC` or `!term_has_representation`) never emit
//!   physical separators and never increment `total_element_count`.
//! - `self.current_occurs_index` and `self.in_array_context` are always saved and restored around
//!   every member unparse or suppressed side-effect call, including across suspension paths.
//! - In an unordered sequence, `is_trailing` cannot be inferred from schema member position alone
//!   because infoset elements arrive in arbitrary order and additional occurrences may still be
//!   synthesized in Phase 2; `unordered_has_subsequent_output` therefore simulates both remaining
//!   infoset children and remaining synthesizable schema members on each element evaluation.
//! - `skip_next_leading_sep` bridges retroactive separator suppression across adjacent items:
//!   when a leading element suppresses its own separator after initially deferring or rolling back,
//!   the next emitted item absorbs that suppression by skipping one leading separator.
//! - `rollback_for_suspension(&cp, sep_failed)` distinguishes element suspensions (`sep_failed = false`,
//!   which restore the writer and variable state back to `cp` while retaining `pre_sep_cp` for
//!   retroactive 0-bit separator rollback) from dynamic separator suspensions (`sep_failed = true`,
//!   which additionally reset delimiter/separator state so replay re-evaluates the separator).
//!
//! - Phase 2 synthesized elements bind `current_occurs_index` / `in_array_context` only around
//!   `unparse_element_with_index`, whereas Phase 1 binds array context across the element's
//!   leading separator as well so dynamic separators in Phase 1 observe the element's `occursIndex()`.
//!
//! # Suspension Origin & Continuation Contract
//!
//! Forward-reference suspensions can occur at seven distinct points (`4` in Phase 1 child
//! consumption, `3` in Phase 2 missing-occurrence synthesis). Note that `parent_child_cursor` is
//! recorded after advancing `self.child_cursor` (except when a Phase 1 leading dynamic separator
//! rewinds `self.child_cursor` so replay re-consumes the child), and `RemainingSynthSlice` is
//! always `None` in Phase 1 while covering remaining `[occ..target_min)` or `[occ + 1..target_min)`
//! slots in Phase 2. Each site configures `TailCaptureOrigin` and `UnorderedTailContinuation` to
//! guarantee idempotent fixed-point replay:
//!
//! - **Phase 1 non-represented child**: `pre_sep_cp = None`, `child_elem = Some(child)`,
//!   `run_child_loop = true`, `start_missing_m_idx = 0`.
//! - **Phase 1 suppressed-empty side effects**: `writer_cp = pre_sep_cp`,
//!   `pre_sep_cp = Some(pre_sep_cp)`, `child_elem = Some(child)`, `run_child_loop = true`.
//! - **Phase 1 leading `Prefix`/`Infix` dynamic separator**: rewinds `child_cursor` and
//!   `counts[idx]`, rolls back with `sep_failed = true`, and sets
//!   `write_leading_prefix_infix = true`, `child_elem = None`, `run_child_loop = true` so replay
//!   re-emits the separator and re-consumes the child.
//! - **Phase 1 element unparse**: `writer_cp` marks the post-separator start bit,
//!   `pre_sep_cp = Some(pre_sep_cp)`, `child_elem = Some(child)`, `run_child_loop = true`.
//! - **Phase 1 `Postfix` dynamic separator**: `writer_cp = post_cp.writer_cp`,
//!   `write_only_postfix = true`, `child_elem = None`, `run_child_loop = true` (element bytes
//!   are already committed).
//! - **Phase 2 leading separator / element / `Postfix` separator**: all set
//!   `run_child_loop = false`, `unordered_missing_m_idx = Some(idx)`, and
//!   `start_missing_m_idx = idx + 1`, with `RemainingSynthSlice` starting at `occ` (if the
//!   leading separator suspended) or `occ + 1` (if the element or postfix separator suspended).
//!
//! # Execution Flow
//!
//! ```text
//! unparse_unordered_sequence_members
//!   ├── Phase 1 (run_child_loop = true): consume parent_elem.children[child_cursor..]
//!   │     ├── QName does not match any visible member ──▶ break (outer sibling boundary)
//!   │     ├── non-represented (inputValueCalc / 0-repr) ─▶ unparse without separator/count
//!   │     ├── suppress_empty == true ────────────────────▶ run_suppressed_element_side_effects
//!   │     └── represented child ──▶ [Prefix/Infix sep] ──▶ unparse_element_with_index
//!   │                               ├── 0 bits & suppress ─▶ rollback(pre_sep_cp)
//!   │                               └── emitted ───────────▶ [Postfix sep] ──▶ total_element_count += 1
//!   ├── Phase 2 (members[start_missing_m_idx..]): missing occurrences & bounds
//!   │     ├── Implicit / Fixed: synthesize [cnt..target_min) via OVC / Nil / default / complex
//!   │     ├── Expression: error if cnt == 0 < target_min; validate min/max if ValidationMode != Off
//!   │     └── Parsed / StopValue: validate min/max only if ValidationMode != Off
//!   └── resolve_suspensions(ReplayMode::Unordered) if !segments.is_empty()
//! ```
//!
//! # `occursCountKind` & Missing-Occurrence Matrix
//!
//! - `OccursCountKind::Implicit` / `Fixed`: Synthesizes missing occurrences `[cnt..target_min)`
//!   when `outputValueCalc`, `useNilForDefault`, effective default, or defaultable complex type is
//!   available; returns `DFDLErrorKind::Unparse` if un-synthesizable required items are missing or
//!   if `cnt > maxOccurs`.
//! - `OccursCountKind::Expression`: Never synthesizes from `0`; fails with
//!   `DFDLErrorKind::Unparse` if `cnt == 0 && target_min > 0`, and records validation errors for
//!   `cnt < minOccurs` or `cnt > maxOccurs` when `validation_mode != ValidationMode::Off`.
//! - `OccursCountKind::Parsed` / `StopValue`: Never synthesizes missing items and never fails
//!   unparsing on count mismatches; records `DFDLErrorKind::Validation` diagnostics when active.
//! - Hidden `outputValueCalc` elements: `target_min` is promoted to `min_occ.max(1)` so hidden
//!   calculated fields always materialize at least one serialized value.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Sequence Groups)
//! - [DFDL 1.0 §14.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570190) (Unordered Sequences)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparsing Suspensions)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
use dfdl_sir::semantic::{DelimiterKind, EffectFlags};
use dfdl_sir::types::{OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy};

use super::{
    is_suspendable_ovc_error, ReplayMode, SequenceUnparseArgs, TailCaptureOrigin,
    UnorderedTailContinuation,
};
use crate::{suspensions, UnparserEngine};

/// Mutable execution state shared across Phase 1 and Phase 2 of unordered sequence unparsing.
struct UnorderedRunState<'b> {
    /// Observed occurrence count per schema member index.
    counts: &'b mut [usize],
    /// Total physically emitted element count driving `Infix` separator placement.
    total_element_count: &'b mut usize,
    /// Deferred tail segments captured when an OVC or dynamic separator suspends.
    out_segs: &'b mut Vec<suspensions::DeferredSegment>,
    /// Whether the enclosing sequence's separator is a dynamic expression.
    sep_is_dyn: bool,
}

impl<'a> UnparserEngine<'a> {
    /// Unparses all children and missing required occurrences of an unordered sequence group.
    ///
    /// Processes infoset children in document order starting at `self.child_cursor`, breaks cleanly
    /// upon encountering a sibling belonging to an enclosing group, synthesizes any missing
    /// defaulted/nillable/calculated occurrences, and resolves any deferred forward-reference
    /// suspensions captured during the pass.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Sequence metadata, parent infoset element, and pre-resolved separator state.
    /// * `total_element_count` - Running count of physically emitted occurrences in this sequence,
    ///   used to determine whether `Infix` separators are required. Incremented for each emitted
    ///   non-suppressed element or synthesized occurrence.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all unordered sequence members and deferred suspension segments complete.
    ///
    /// # Behavior Notes
    ///
    /// - Initializes `counts` with one `0usize` slot per schema member so out-of-order infoset
    ///   occurrences aggregate by member index across the entire sequence span.
    /// - Passes `total_element_count` by mutable reference rather than starting from `0` locally
    ///   so caller-provided sequence separator state is preserved across nested contexts.
    /// - Caps replay passes via `segments.len().max(suspensions::MAX_SUSPENSION_PASSES)` so large
    ///   unordered sequences with many independent forward references still have enough passes to
    ///   reach a fixed point without prematurely hitting `MAX_SUSPENSION_PASSES`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`DFDLErrorKind::Unparse` or propagated evaluation/writer errors) if a
    /// required member lacks occurrences and cannot be synthesized, an occurrence count exceeds
    /// `maxOccurs` (outside `OccursCountKind::Expression`/`Parsed`/`StopValue`), an unparse
    /// operation fails non-suspendably, or suspension fixed-point resolution fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Sequence Groups)
    /// - [DFDL 1.0 §14.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570190) (Unordered Sequences)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn unparse_unordered_sequence_members(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        total_element_count: &mut usize,
    ) -> DFDLResult<()> {
        // Track observed infoset occurrences per schema member slot (0-based member index).
        // Using a positional `Vec<usize>` parallel to `eval_ctx.seq.members` avoids hashing QNames
        // repeatedly while supporting arbitrary interleaving of member occurrences in the infoset.
        let mut counts = alloc::vec![0usize; eval_ctx.seq.members.len()];
        // Collect deferred tail segments created when an OVC or dynamic separator suspends.
        let mut segments = Vec::new();
        // Run the full child-consumption loop followed by missing-occurrence synthesis from member 0.
        // Any suspension inside Phase 1 or Phase 2 unwinds immediately after capturing the remaining
        // unordered tail into `segments`, leaving `resolve_suspensions` to drive completion.
        self.unparse_unordered_sequence_members_with_counts(
            eval_ctx,
            &mut counts,
            total_element_count,
            &mut segments,
            true,
            0,
        )?;
        // Resolve any captured tail segments via bounded fixed-point replay in unordered mode.
        // Passing pass index `0` and `segments.len().max(MAX_SUSPENSION_PASSES)` ensures every
        // captured tail has at least one pass budget per independent deferred segment.
        if !segments.is_empty() {
            let init_max_replays = segments.len().max(suspensions::MAX_SUSPENSION_PASSES);
            // Decrement the live engine-global suspension replay ceiling directly (`AUD-16`).
            self.resolve_suspensions(
                ReplayMode::Unordered,
                eval_ctx,
                &segments,
                0,
                init_max_replays,
            )?;
        }
        // All contiguous unordered children, synthesized defaults, and deferred tails are complete.
        Ok(())
    }

    /// Simulates remaining infoset children and synthesizable missing occurrences in an unordered
    /// sequence to determine whether any subsequent non-empty or separator-requiring output exists.
    ///
    /// Used to evaluate `is_trailing` for `SeparatorSuppressionPolicy::TrailingEmpty` and
    /// `SeparatorSuppressionPolicy::TrailingEmptyStrict`, as well as `leading_postfix_has_subsequent`
    /// when capturing suspension continuations.
    ///
    /// # Algorithm Details
    ///
    /// - **Phase 1 (remaining infoset children)**: Iterates `parent_elem.children` from
    ///   `self.child_cursor`, matching visible element members (`!is_hidden && is_element()`),
    ///   updating a cloned `sim_counts` vector, and stopping at the first non-matching sibling
    ///   (which terminates this unordered sequence's child span). Skips `inputValueCalc` and
    ///   non-represented terms, and returns `true` as soon as a child is non-suppressible
    ///   (`SeparatorSuppressionPolicy::Never`), required (`Expression`/`Fixed` or within
    ///   `minOccurs`), or non-empty (`!is_empty_infoset_element`).
    /// - **Phase 2 (synthesizable missing occurrences)**: Inspects every element member using
    ///   `sim_counts`. Excludes `Parsed`, `StopValue`, and `Expression` count kinds (which never
    ///   synthesize missing items), promotes `target_min` to at least `1` when hidden with
    ///   `outputValueCalc`, and returns `true` if `cnt < target_min` with a usable source
    ///   (`useNilForDefault`, effective default, `outputValueCalc`, or defaultable complex type).
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Active unordered sequence unparse context.
    /// * `counts` - Current per-member occurrence counts accumulated prior to the lookahead point.
    ///
    /// # Returns
    ///
    /// `true` if at least one subsequent infoset child or synthesizable missing occurrence would
    /// produce physical output or require a separator (under `SeparatorSuppressionPolicy::Never` or
    /// because it is required); `false` if all remaining slots are absent or suppressibly empty.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy`)
    /// - [DFDL 1.0 §14.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570190) (Unordered Sequences)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Defaulting Missing Occurrences)
    pub(super) fn unordered_has_subsequent_output(
        &self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        counts: &[usize],
    ) -> bool {
        // Trailing lookahead depends only on remaining members/children and suppression policy,
        // so `sep_opt`, `sep_pos`, and sequence-level separator evaluation flags are ignored.
        let SequenceUnparseArgs {
            term,
            seq,
            parent_elem,
            sep_opt: _,
            sep_pos: _,
            seq_occurs_index: _,
            seq_in_array_context: _,
            sep_is_evaluated: _,
        } = *eval_ctx;
        // Under `SeparatorSuppressionPolicy::Never`, even empty optional elements emit separators.
        let suppressible = seq.separator_policy != SeparatorSuppressionPolicy::Never;
        // Clone counts so simulated child consumption informs missing-occurrence synthesis below.
        let mut sim_counts = counts.to_vec();
        // Phase 1: Scan remaining unconsumed children in infoset document order.
        for c_node in parent_elem.children.get(self.child_cursor..).unwrap_or(&[]) {
            let InfosetNode::Element(ref c_elem) = c_node;
            // Match child QName against visible element members of this unordered sequence.
            // Uses the same visibility and `(namespace, local_name)` matching rules as Phase 1
            // of `unparse_unordered_sequence_members_with_counts` so lookahead stops at the exact
            // same outer-group boundary.
            let matched = seq.members.iter().enumerate().find(|&(_, m)| {
                let Some(m_term) = self.schema.semantic_term(m.member_id) else {
                    return false;
                };
                // Hidden groups/elements and non-element terms cannot match infoset children.
                if m_term.framing.is_hidden || !m_term.is_element() {
                    return false;
                }
                // Require matching optional namespace URI and exact local name.
                match (&m_term.name.namespace, &c_elem.name.namespace) {
                    (Some(m_ns), Some(c_ns)) => {
                        m_ns == c_ns && m_term.name.local_name == c_elem.name.local_name
                    }
                    (None, None) => m_term.name.local_name == c_elem.name.local_name,
                    _ => false,
                }
            });
            // Stop at the first non-matching child: it belongs to an enclosing group/sequence.
            let Some((m_idx, matched_member)) = matched else {
                break;
            };
            let m_id = matched_member.member_id;
            let Some(m_term) = self.schema.semantic_term(m_id) else {
                continue;
            };
            // Record the simulated occurrence so Phase 2 knows whether minOccurs is already met.
            // `sim_counts` must be updated even for non-represented items so Phase 2 does not
            // mistake an observed `inputValueCalc` / 0-repr occurrence for a missing element.
            let new_cnt = sim_counts
                .get(m_idx)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            if let Some(slot) = sim_counts.get_mut(m_idx) {
                *slot = new_cnt;
            }
            // Non-represented items (`inputValueCalc` or zero-representation terms) emit no output
            // and never carry separators, so they cannot satisfy subsequent-output lookahead.
            if m_term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.schema.term_has_representation(m_id)
            {
                continue;
            }
            let max_occ = m_term.max_occurs();
            let min_occ = if m_term.is_element() {
                m_term.min_occurs()
            } else {
                1
            };
            // Arrays are elements whose maxOccurs is unbounded (`None`) or strictly greater than 1.
            // Optional scalars (`minOccurs=0, maxOccurs=1`) stay non-array (`min_occ >= 1` check).
            let is_arr =
                m_term.is_element() && (max_occ.is_none() || max_occ.is_some_and(|m| m > 1));
            // `Expression` and `Fixed` occurrences are always required; otherwise check `minOccurs`.
            // Note that for arrays, occurrences beyond `min_occ` (`new_cnt > min_occ`) are optional.
            let c_req = matches!(
                m_term.occurrence().map(|o| o.occurs_count_kind),
                Some(OccursCountKind::Expression | OccursCountKind::Fixed)
            ) || if is_arr {
                new_cnt <= min_occ
            } else {
                min_occ >= 1
            };
            // Any non-suppressible, required, or physically non-empty child guarantees subsequent output
            // (and thus forces preceding `TrailingEmpty`/`TrailingEmptyStrict` items to keep separators).
            if !suppressible || c_req || !self.is_empty_infoset_element(c_elem, m_id) {
                return true;
            }
        }
        // `term` is unused in lookahead; acknowledge destructuring cleanly.
        let _ = term;
        // Phase 2: Check whether any member still has missing required occurrences that can be synthesized.
        for (m_idx, member) in seq.members.iter().enumerate() {
            let m_id = member.member_id;
            let Some(m_term) = self.schema.semantic_term(m_id) else {
                continue;
            };
            // Skip non-elements, `inputValueCalc` elements, and non-represented members because
            // none of them synthesize physical bitstream bytes or separators in Phase 2.
            if !m_term.is_element()
                || m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.schema.term_has_representation(m_id)
            {
                continue;
            }
            // Members without occurrence metadata cannot have missing occurrences synthesized.
            let Some(occ) = m_term.occurrence() else {
                continue;
            };
            // Compare simulated count (initial `counts` + Phase 1 remaining children) against `target_min`.
            let cnt = sim_counts.get(m_idx).copied().unwrap_or(0);
            let can_use_nil_default = m_term.is_nillable() && occ.use_nil_for_default;
            let eff_def = m_term.effective_default_value();
            let has_ovc = m_term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
            let can_def_complex = self.element_can_default_complex(m_term);
            let min_occ = occ.min_occurs;
            // Hidden elements carrying `outputValueCalc` must synthesize at least 1 occurrence.
            let target_min = if m_term.framing.is_hidden && has_ovc {
                min_occ.max(1)
            } else {
                min_occ
            };
            // Missing occurrences are synthesized only for fixed/implicit count kinds when a
            // default, nil-for-default, OVC, or defaultable complex template is available.
            // `Parsed`, `StopValue`, and `Expression` never synthesize missing occurrences here.
            if !matches!(
                occ.occurs_count_kind,
                OccursCountKind::Parsed | OccursCountKind::StopValue | OccursCountKind::Expression
            ) && cnt < target_min
                && (can_use_nil_default || eff_def.is_some() || has_ovc || can_def_complex)
            {
                return true;
            }
        }
        // Neither remaining infoset children nor synthesizable Phase 2 members will emit output.
        false
    }

    /// Core unordered sequence execution loop supporting both initial pass and suspension replay.
    ///
    /// When `run_child_loop` is `true`, consumes infoset children matching visible sequence
    /// members starting at `self.child_cursor`, emitting separators (with empty-element suppression)
    /// and unparsing each element. Afterward—or immediately when `run_child_loop` is `false`
    /// during continuation replay—iterates `seq.members[start_missing_m_idx..]` to synthesize any
    /// missing required occurrences and enforce `minOccurs`/`maxOccurs` rules.
    ///
    /// # Suspension and Occurrence-Count Semantics
    ///
    /// - Suspensions roll back uncommitted side effects via `rollback_for_suspension` and hand off
    ///   to `suspend_unordered_tail`, preserving `pre_sep_cp` whenever an already-written leading
    ///   separator may still need retroactive suppression if the suspended element yields `0` bits.
    /// - `OccursCountKind::Implicit` and `Fixed` synthesize missing occurrences in `[cnt..target_min)`
    ///   when a default/nil/OVC/complex-default source exists, fail with `DFDLErrorKind::Unparse`
    ///   when un-synthesizable required items are missing, and fail with `DFDLErrorKind::Unparse`
    ///   if `cnt > maxOccurs`.
    /// - `OccursCountKind::Expression` fails with `DFDLErrorKind::Unparse` if `cnt == 0` when
    ///   `target_min > 0` (since expression arrays cannot synthesize from zero), and records
    ///   `minOccurs`/`maxOccurs` mismatches as `DFDLErrorKind::Validation` diagnostics when
    ///   validation is active.
    /// - `OccursCountKind::Parsed` and `StopValue` never synthesize missing occurrences and report
    ///   `minOccurs`/`maxOccurs` violations solely as validation diagnostics when validation is active.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Sequence descriptor, parent infoset element, and separator configuration.
    /// * `counts` - Mutable per-member occurrence counts (`counts.len() == seq.members.len()`).
    /// * `total_element_count` - Mutable count of non-suppressed occurrences emitted so far,
    ///   controlling `SeparatorPosition::Infix` emission.
    /// * `out_segs` - Output sink receiving any `DeferredSegment` captured on suspension.
    /// * `run_child_loop` - `true` on initial entry or tail continuations that still have unconsumed
    ///   children to check; `false` when resuming directly in the missing-occurrence synthesis loop.
    /// * `start_missing_m_idx` - 0-based index into `eval_ctx.seq.members` from which to start
    ///   missing-occurrence synthesis and occurrence-count validation.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the remaining unordered sequence body either completes synchronously or
    /// captures its remaining continuation into `out_segs` via `suspend_unordered_tail`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`DFDLErrorKind::Unparse` or propagated evaluation/I/O errors) on
    /// non-suspendable element/separator failures, missing required non-synthesizable occurrences,
    /// or `maxOccurs` violations on non-`Expression`/`Parsed`/`StopValue` members. Validation
    /// failures under `Expression`, `Parsed`, or `StopValue` are recorded in
    /// `self.validation_errors` instead when `self.validation_mode != ValidationMode::Off`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570190) (Unordered Sequences)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`separatorPosition`)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy`)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Defaulting and Occurrence Checks)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` / `outputValueCalc`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn unparse_unordered_sequence_members_with_counts(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        counts: &mut [usize],
        total_element_count: &mut usize,
        out_segs: &mut Vec<suspensions::DeferredSegment>,
        run_child_loop: bool,
        start_missing_m_idx: usize,
    ) -> DFDLResult<()> {
        // Destructure `SequenceUnparseArgs` for local access:
        // - `term`: enclosing sequence `SemanticTerm` (inspected for dynamic separator kind).
        // - `seq`: `SequencePlan` providing ordered `members` slice and `separator_policy`.
        // - `parent_elem`: parent `InfosetElement` owning the child list indexed by `self.child_cursor`.
        // - `sep_opt` / `sep_pos`: resolved separator template and `Prefix`/`Infix`/`Postfix` mode.
        // - Sequence-level `occursIndex()` / `sep_is_evaluated` flags are forwarded inside `eval_ctx`
        //   when calling `write_sequence_separator`.
        let mut state = UnorderedRunState {
            counts,
            total_element_count,
            out_segs,
            // Dynamic separators are re-evaluated per occurrence and may suspend on OVC forward refs.
            sep_is_dyn: matches!(eval_ctx.term.framing.separator, DelimiterKind::Dynamic),
        };
        // Phase 1: Consume matching infoset children in document order unless resuming directly
        // into missing-occurrence synthesis (`run_child_loop == false`).
        if run_child_loop && self.unparse_unordered_phase1_children(eval_ctx, &mut state)? {
            return Ok(());
        }
        // Phase 2: Enforce minOccurs/maxOccurs constraints and synthesize missing occurrences (§14.3, §16.1).
        self.unparse_unordered_phase2_missing_members(eval_ctx, &mut state, start_missing_m_idx)
    }

    /// Phase 1 of unordered sequence unparsing: consumes contiguous infoset children matching
    /// visible sequence members in document order.
    ///
    /// Returns `Ok(true)` if execution suspended into a deferred tail segment (caller must
    /// skip Phase 2), or `Ok(false)` when Phase 1 completes normally.
    fn unparse_unordered_phase1_children(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        state: &mut UnorderedRunState<'_>,
    ) -> DFDLResult<bool> {
        let SequenceUnparseArgs {
            term: _,
            seq,
            parent_elem,
            sep_opt,
            sep_pos,
            seq_occurs_index: _,
            seq_in_array_context: _,
            sep_is_evaluated: _,
        } = *eval_ctx;
        let counts: &mut [usize] = state.counts;
        let total_element_count: &mut usize = state.total_element_count;
        let out_segs: &mut Vec<suspensions::DeferredSegment> = state.out_segs;
        let sep_is_dyn = state.sep_is_dyn;
        {
            // Walk contiguous children in `parent_elem.children[self.child_cursor..]`.
            // Note `InfosetNode` currently only has the `Element` variant, matched irrefutably here.
            while let Some(InfosetNode::Element(ref child_elem)) =
                parent_elem.children.get(self.child_cursor)
            {
                // Match the next infoset element by QName against visible element members.
                let matched = seq.members.iter().enumerate().find(|&(_, m)| {
                    let Some(m_term) = self.schema.semantic_term(m.member_id) else {
                        return false;
                    };
                    // Hidden members are never populated from infoset children; non-elements are
                    // disallowed as direct members of an unordered sequence (§14.3.3).
                    if m_term.framing.is_hidden || !m_term.is_element() {
                        return false;
                    }
                    // Compare optional namespace URI and exact local name (namespace mismatch -> false).
                    match (&m_term.name.namespace, &child_elem.name.namespace) {
                        (Some(m_ns), Some(c_ns)) => {
                            m_ns == c_ns && m_term.name.local_name == child_elem.name.local_name
                        }
                        (None, None) => m_term.name.local_name == child_elem.name.local_name,
                        _ => false,
                    }
                });
                let Some((idx, matched_member)) = matched else {
                    // Stop so enclosing sequences can consume following siblings; parent end check
                    // still rejects truly unconsumed trailing elements.
                    break;
                };
                let member_id = matched_member.member_id;
                let member_term = self.schema.semantic_term(member_id);
                // Determine array cardinality and `minOccurs` to drive `dfdl:occursIndex()` and
                // required-vs-optional separator suppression checks. Optional scalars (`maxOccurs=1`)
                // are not considered arrays for `occursIndex()`.
                let is_array = member_term.is_some_and(|m_term| {
                    m_term.is_element()
                        && (m_term.max_occurs().is_none()
                            || m_term.max_occurs().is_some_and(|m| m > 1))
                });
                let min_occurs = member_term
                    .filter(|m_term| m_term.is_element())
                    .map_or(1, |m_term| m_term.min_occurs());

                // Advance this member's observed occurrence count and the parent child cursor
                // before evaluating element expressions so `occursIndex()` reflects 1-based count.
                // If a dynamic leading separator suspends below, both mutations are explicitly rewound.
                let new_count = counts.get(idx).copied().unwrap_or(0).saturating_add(1);
                if let Some(slot) = counts.get_mut(idx) {
                    *slot = new_count;
                }
                self.child_cursor = self.child_cursor.saturating_add(1);

                // Preserve enclosing `occursIndex()` / array-context state and bind the member's
                // 1-based index when unparsing an array element; scalars preserve enclosing context.
                let prev_idx = self.current_occurs_index;
                let prev_arr = self.in_array_context;
                let occ_idx = if is_array {
                    self.current_occurs_index = new_count;
                    self.in_array_context = true;
                    Some(new_count)
                } else {
                    None
                };
                // Elements with `dfdl:inputValueCalc` or zero physical representation have no
                // bitstream presence and must not emit separators or bump `total_element_count`.
                let is_non_repr = member_term.is_some_and(|m| {
                    m.analysis
                        .local_effects
                        .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                        || !self.schema.term_has_representation(member_id)
                });
                if is_non_repr {
                    // Snapshot engine and writer state in case a nested expression suspends on OVC.
                    // `term_can_suspend_refined` gates whether an OVC error captures a tail vs fails.
                    let can_susp_nr = self.schema.term_can_suspend_refined(member_id);
                    let cp = self.checkpoint_for_suspension();
                    let r = self.unparse_element_with_index(member_id, child_elem, occ_idx);
                    // Always restore enclosing array context immediately after the unparse call,
                    // before inspecting `r` so neither error propagation nor suspension leaks state.
                    self.current_occurs_index = prev_idx;
                    self.in_array_context = prev_arr;
                    if let Err(err) = r {
                        if can_susp_nr && is_suspendable_ovc_error(&err) {
                            // Roll back writer/variable side effects (`sep_failed = false`) and capture
                            // the remaining unordered tail starting from this non-represented child.
                            self.rollback_for_suspension(&cp, false)?;
                            // Compute trailing lookahead after this child for any deferred postfix logic.
                            let has_subseq = self.unordered_has_subsequent_output(eval_ctx, counts);
                            // Delegate remaining children and missing-member synthesis to tail capture.
                            return self
                                .suspend_unordered_tail(
                                    eval_ctx,
                                    TailCaptureOrigin {
                                        // Member schema slot index and node ID for the suspended non-represented element.
                                        m_idx: idx,
                                        member_id,
                                        // Start bit checkpoint before the suspended element (no separator exists here).
                                        writer_cp: cp.writer_cp,
                                        pre_sep_cp: None,
                                        // Replay starts directly with the element rather than a leading or postfix separator.
                                        write_leading_prefix_infix: false,
                                        write_only_postfix: false,
                                        // Preserve 1-based array index and cloned child element for deferred evaluation.
                                        occurs_index: occ_idx,
                                        child_elem: Some(child_elem.clone()),
                                        // `child_cursor` already points past this child so tail capture resumes at the next sibling.
                                        parent_child_cursor: self.child_cursor,
                                        leading_postfix_has_subsequent: has_subseq,
                                    },
                                    UnorderedTailContinuation {
                                        // Carry accumulated occurrence counts into tail capture and Phase 2 synthesis.
                                        counts,
                                        remaining_synth: None,
                                        unordered_missing_m_idx: None,
                                        // Remaining infoset children may still exist after this suspended non-represented item.
                                        run_child_loop: true,
                                        start_missing_m_idx: 0,
                                    },
                                    total_element_count,
                                    out_segs,
                                )
                                .map(|()| true);
                        }
                        // Non-suspendable errors on non-represented elements propagate immediately.
                        return Err(err);
                    }
                    // Continue without touching separators or `total_element_count`.
                    // Note `counts[idx]` was already incremented above so Phase 2 sees this occurrence.
                    continue;
                }

                // Compute whether this occurrence is required under DFDL §14.2.3 separator rules:
                // `Expression`/`Fixed` occurrences are always required; otherwise occurrences within
                // `1..=min_occurs` (or `min_occurs >= 1` for scalars) are required.
                let is_required = member_term.is_some_and(|m_term| {
                    matches!(
                        m_term.occurrence().map(|o| o.occurs_count_kind),
                        Some(OccursCountKind::Expression | OccursCountKind::Fixed)
                    )
                }) || if is_array {
                    new_count <= min_occurs
                } else {
                    min_occurs >= 1
                };
                // Look ahead over remaining children and missing members to determine trailing status.
                // `is_non_nil_complex_empty` starts `false`; runtime 0-bit complex emptiness is handled
                // post-unparse once `bits_written` is observed.
                let has_subseq = self.unordered_has_subsequent_output(eval_ctx, counts);
                let sep_ctx = dfdl_sir::semantic::SeparatorContext {
                    is_required,
                    is_trailing: !has_subseq,
                    is_non_nil_complex_empty: false,
                };
                // Check upfront whether an optional empty element should suppress both its separator
                // and physical framing under the sequence's `separatorSuppressionPolicy`.
                // When `sep_opt` is `None`, separator suppression does not apply and the element unparses.
                let suppress_empty = sep_opt.is_some()
                    && !is_required
                    && self.is_empty_infoset_element(child_elem, member_id)
                    && dfdl_sir::semantic::separator_obligation(
                        dfdl_sir::semantic::OccurrenceReprState::RepresentedEmpty,
                        sep_ctx,
                        seq.separator_policy,
                        eval_ctx.sep_pos,
                    )
                    .is_suppress();
                // Capture pre-separator checkpoint before running side effects or writing separators.
                // `pre_sep_cp` marks the exact bitstream position prior to any leading separator.
                let can_suspend = self.schema.term_can_suspend_refined(member_id);
                let cp = self.checkpoint_for_suspension();
                let pre_sep_cp = cp.writer_cp;
                if suppress_empty {
                    // Even when physically suppressed, run non-outputting side effects (e.g. setVariable).
                    let side_res =
                        self.run_suppressed_element_side_effects(member_id, child_elem, occ_idx);
                    // Restore enclosing array context regardless of outcome.
                    self.current_occurs_index = prev_idx;
                    self.in_array_context = prev_arr;
                    if let Err(err) = side_res {
                        if can_suspend && is_suspendable_ovc_error(&err) {
                            // Roll back side effects and suspend so replay re-evaluates the element's
                            // suppressed side effects and continues with subsequent children.
                            self.rollback_for_suspension(&cp, false)?;
                            // Capture continuation with `pre_sep_cp` preserved for empty-suppression replay.
                            return self
                                .suspend_unordered_tail(
                                    eval_ctx,
                                    TailCaptureOrigin {
                                        // Member schema slot index and node ID for the suppressed empty element.
                                        m_idx: idx,
                                        member_id,
                                        // Both `writer_cp` and `pre_sep_cp` equal the pre-separator checkpoint since no separator was written.
                                        writer_cp: pre_sep_cp,
                                        pre_sep_cp: Some(pre_sep_cp),
                                        write_leading_prefix_infix: false,
                                        write_only_postfix: false,
                                        // Preserve 1-based array index and cloned element so replay re-runs side effects.
                                        occurs_index: occ_idx,
                                        child_elem: Some(child_elem.clone()),
                                        // `child_cursor` already points past this child for subsequent tail capture.
                                        parent_child_cursor: self.child_cursor,
                                        leading_postfix_has_subsequent: has_subseq,
                                    },
                                    UnorderedTailContinuation {
                                        // Carry counts (including this suppressed occurrence) into the continuation.
                                        counts,
                                        remaining_synth: None,
                                        unordered_missing_m_idx: None,
                                        // Continue scanning remaining infoset children in the captured tail.
                                        run_child_loop: true,
                                        start_missing_m_idx: 0,
                                    },
                                    total_element_count,
                                    out_segs,
                                )
                                .map(|()| true);
                        }
                        // Non-suspendable upfront side-effect errors fail immediately without tail capture.
                        return Err(err);
                    }
                    // Suppressed empty occurrences emit no separator and do not increment `total_element_count`.
                    continue;
                }
                // Emit leading `Prefix` separator (always) or `Infix` separator (after >= 1 emitted item).
                if let Some(sep) = sep_opt {
                    if sep_pos == dfdl_sir::types::SeparatorPosition::Prefix
                        || (sep_pos == dfdl_sir::types::SeparatorPosition::Infix
                            && *total_element_count > 0)
                    {
                        // Honor `skip_next_leading_sep` when a previously suppressed leading segment
                        // deferred its separator suppression to the next emitted element.
                        let skipped = if self.skip_next_leading_sep {
                            self.skip_next_leading_sep = false;
                            None
                        } else {
                            self.write_sequence_separator(eval_ctx, sep).err()
                        };
                        if let Some(err) = skipped {
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                // Dynamic separator suspended: revert array context, child cursor, and
                                // occurrence count so replay re-enters cleanly at this child's separator.
                                // Failing to rewind `child_cursor` and `counts[idx]` would skip or double-count
                                // this child when `run_child_loop` resumes from `parent_child_cursor`.
                                self.current_occurs_index = prev_idx;
                                self.in_array_context = prev_arr;
                                self.child_cursor = self.child_cursor.saturating_sub(1);
                                if let Some(c) = counts.get_mut(idx) {
                                    *c = new_count.saturating_sub(1);
                                }
                                // Pass `sep_failed = true` so writer/delimiter state resets before separator.
                                self.rollback_for_suspension(&cp, true)?;
                                // Capture tail with `write_leading_prefix_infix: true` and `child_elem: None`
                                // because the cursor was rewound and the child will be re-consumed on replay.
                                return self
                                    .suspend_unordered_tail(
                                        eval_ctx,
                                        TailCaptureOrigin {
                                            // Member schema slot index and node ID whose leading dynamic separator suspended.
                                            m_idx: idx,
                                            member_id,
                                            // Writer checkpoint before the failed separator (`pre_sep_cp` is None because nothing precedes it).
                                            writer_cp: pre_sep_cp,
                                            pre_sep_cp: None,
                                            // Signal replay to emit the leading Prefix/Infix separator first.
                                            write_leading_prefix_infix: true,
                                            write_only_postfix: false,
                                            occurs_index: occ_idx,
                                            // `None` because `child_cursor` and `counts[idx]` were rewound to re-consume this child.
                                            child_elem: None,
                                            parent_child_cursor: self.child_cursor,
                                            leading_postfix_has_subsequent: has_subseq,
                                        },
                                        UnorderedTailContinuation {
                                            // Counts exclude the rewound child so replay re-increments on re-entry.
                                            counts,
                                            remaining_synth: None,
                                            unordered_missing_m_idx: None,
                                            // Tail loop starts by re-consuming this child after the deferred separator resolves.
                                            run_child_loop: true,
                                            start_missing_m_idx: 0,
                                        },
                                        total_element_count,
                                        out_segs,
                                    )
                                    .map(|()| true);
                            }
                            // Non-suspendable separator failure: restore array context and propagate error.
                            self.current_occurs_index = prev_idx;
                            self.in_array_context = prev_arr;
                            return Err(err);
                        }
                    }
                }
                // Record writer bit offset after any leading separator to measure bits written by element.
                // `writer_cp` anchors the element start in case the element itself suspends on OVC.
                let writer_cp = self.writer.checkpoint();
                let start_pos = writer_cp.bit_position.0;
                // Unparse the matched element occurrence with its 1-based array index (if array).
                let elem_res = self.unparse_element_with_index(member_id, child_elem, occ_idx);
                // Restore enclosing array context immediately after unparsing the child element.
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        // Element suspended on an OVC forward reference: roll back to `cp` (preserving
                        // `pre_sep_cp` so replay can retroactively suppress the separator if 0 bits result).
                        // Note `sep_failed = false` because the leading separator succeeded and only the
                        // element body deferred.
                        self.rollback_for_suspension(&cp, false)?;
                        // Capture the suspended element and remaining unordered tail.
                        return self
                            .suspend_unordered_tail(
                                eval_ctx,
                                TailCaptureOrigin {
                                    // Member schema slot index and node ID for the suspended element.
                                    m_idx: idx,
                                    member_id,
                                    // Post-separator checkpoint where the element's bitstream starts; `pre_sep_cp` allows
                                    // rolling back the leading separator if replay produces 0 suppressible bits.
                                    writer_cp,
                                    pre_sep_cp: Some(pre_sep_cp),
                                    write_leading_prefix_infix: false,
                                    write_only_postfix: false,
                                    // Preserve 1-based array index and cloned child element for deferred replay.
                                    occurs_index: occ_idx,
                                    child_elem: Some(child_elem.clone()),
                                    // Cursor already points to the next child after this suspended element.
                                    parent_child_cursor: self.child_cursor,
                                    leading_postfix_has_subsequent: has_subseq,
                                },
                                UnorderedTailContinuation {
                                    // Counts include this suspended element; tail continues scanning subsequent children.
                                    counts,
                                    remaining_synth: None,
                                    unordered_missing_m_idx: None,
                                    run_child_loop: true,
                                    start_missing_m_idx: 0,
                                },
                                total_element_count,
                                out_segs,
                            )
                            .map(|()| true);
                    }
                    // Non-suspendable element unparse error: propagate immediately without tail capture.
                    return Err(err);
                }
                // Compute actual bitstream width written by the element to handle runtime empty outcomes
                // (e.g., an empty complex type or zero-length representation discovered during unparse).
                // Upfront `suppress_empty` only catches static infoset emptiness; complex elements whose
                // own children all suppress at runtime still reach this path with `bits_written == 0`.
                let bits_written = self.writer.position().0.saturating_sub(start_pos);
                // Decide whether a leading `Prefix`/`Infix` separator must be rolled back on 0-bit output.
                let suppress_prefix_infix = bits_written == 0
                    && match seq.separator_policy {
                        // `Never`: always keep the separator even for 0-bit elements.
                        SeparatorSuppressionPolicy::Never => false,
                        // `AnyEmpty`: suppress whenever the occurrence is optional (`!is_required`).
                        SeparatorSuppressionPolicy::AnyEmpty => !is_required,
                        // `TrailingEmpty` / `TrailingEmptyStrict`: suppress only when optional and
                        // no subsequent non-empty or required output exists in the sequence.
                        SeparatorSuppressionPolicy::TrailingEmpty
                        | SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                            !is_required && !self.unordered_has_subsequent_output(eval_ctx, counts)
                        }
                    };
                // Decide whether a trailing `Postfix` separator should be omitted on 0-bit output;
                // under `AnyEmpty`, non-nil complex empty elements also suppress postfix separators (§14.2.3).
                let suppress_postfix = bits_written == 0
                    && match seq.separator_policy {
                        // `Never`: always emit the trailing postfix separator.
                        SeparatorSuppressionPolicy::Never => false,
                        // `AnyEmpty`: suppress for optional empty items or non-nil complex empty elements.
                        SeparatorSuppressionPolicy::AnyEmpty => {
                            !is_required || self.is_non_nil_complex_element(child_elem, member_id)
                        }
                        // `TrailingEmpty` / `TrailingEmptyStrict`: suppress only for trailing optional slots.
                        SeparatorSuppressionPolicy::TrailingEmpty
                        | SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                            !is_required && !self.unordered_has_subsequent_output(eval_ctx, counts)
                        }
                    };
                // Finalize separator handling after element unparse.
                if let Some(sep) = sep_opt {
                    // If `Prefix`/`Infix` separator was emitted optimistically for a 0-bit suppressed
                    // element, roll back the writer to `pre_sep_cp` and skip incrementing `total_element_count`.
                    // Continuing here ensures a 0-bit suppressed element does not trigger `Infix` separators
                    // on subsequent occurrences.
                    if matches!(
                        sep_pos,
                        SeparatorPosition::Prefix | SeparatorPosition::Infix
                    ) && suppress_prefix_infix
                    {
                        self.writer.rollback(pre_sep_cp)?;
                        continue;
                    }
                    // Emit `Postfix` separator when required by policy.
                    if sep_pos == SeparatorPosition::Postfix && !suppress_postfix {
                        // Checkpoint immediately after the committed element bytes so a dynamic postfix
                        // failure only rolls back the failed separator and never re-unparses the element.
                        let post_cp = self.checkpoint_for_suspension();
                        if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                // Dynamic postfix separator suspended after the element bytes were written:
                                // roll back to `post_cp` and mark `write_only_postfix: true` so replay emits
                                // only the postfix separator and then continues with remaining children.
                                self.rollback_for_suspension(&post_cp, true)?;
                                // Capture postfix-only suspension origin for this child.
                                return self
                                    .suspend_unordered_tail(
                                        eval_ctx,
                                        TailCaptureOrigin {
                                            // Member schema slot index and node ID whose trailing Postfix separator suspended.
                                            m_idx: idx,
                                            member_id,
                                            // Checkpoint immediately after the element bytes and before the failed Postfix separator.
                                            writer_cp: post_cp.writer_cp,
                                            pre_sep_cp: None,
                                            // Replay emits only the Postfix separator (`child_elem: None` since element is committed).
                                            write_leading_prefix_infix: false,
                                            write_only_postfix: true,
                                            occurs_index: occ_idx,
                                            child_elem: None,
                                            // Cursor already points past this child for subsequent tail capture.
                                            parent_child_cursor: self.child_cursor,
                                            leading_postfix_has_subsequent: has_subseq,
                                        },
                                        UnorderedTailContinuation {
                                            // Counts include this element; tail continues scanning remaining children.
                                            counts,
                                            remaining_synth: None,
                                            unordered_missing_m_idx: None,
                                            run_child_loop: true,
                                            start_missing_m_idx: 0,
                                        },
                                        total_element_count,
                                        out_segs,
                                    )
                                    .map(|()| true);
                            }
                            // Non-suspendable postfix separator failure: propagate error immediately.
                            return Err(err);
                        }
                    }
                }
                // Count this element as physically emitted for subsequent `Infix` separator decisions.
                *total_element_count = total_element_count.saturating_add(1);
            }
        }

        Ok(false)
    }

    /// Phase 2 of unordered sequence unparsing: enforces `minOccurs`/`maxOccurs` constraints
    /// and synthesizes missing default, nil, OVC, or defaultable-complex occurrences (§14.3, §16.1).
    ///
    /// `start_missing_m_idx` allows suspension continuations to resume directly at the member
    /// immediately after the suspended member without re-validating earlier members.
    fn unparse_unordered_phase2_missing_members(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        state: &mut UnorderedRunState<'_>,
        start_missing_m_idx: usize,
    ) -> DFDLResult<()> {
        let SequenceUnparseArgs {
            term: _,
            seq,
            parent_elem: _,
            sep_opt,
            sep_pos,
            seq_occurs_index: _,
            seq_in_array_context: _,
            sep_is_evaluated: _,
        } = *eval_ctx;
        let counts: &mut [usize] = state.counts;
        let total_element_count: &mut usize = state.total_element_count;
        let out_segs: &mut Vec<suspensions::DeferredSegment> = state.out_segs;
        let sep_is_dyn = state.sep_is_dyn;
        for (idx, member) in seq.members.iter().enumerate().skip(start_missing_m_idx) {
            let member_id = member.member_id;
            let Some(m_term) = self.schema.semantic_term(member_id) else {
                continue;
            };
            // Skip non-element members and `inputValueCalc` elements (not unparsed via missing-occurrence synthesis).
            if !m_term.is_element()
                || m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
            {
                continue;
            }
            // Members without occurrence metadata (e.g. non-occurrence terms) are skipped.
            let Some(occ) = m_term.occurrence() else {
                continue;
            };
            // Gather observed count and defaulting/OVC capabilities for this member.
            let cnt = counts.get(idx).copied().unwrap_or(0);
            let can_use_nil_default = m_term.is_nillable() && occ.use_nil_for_default;
            let eff_def = m_term.effective_default_value();
            let has_ovc = m_term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
            let can_def_complex = self.element_can_default_complex(m_term);
            let min_occ = m_term.min_occurs();
            let max_occ = m_term.max_occurs();
            let m_hidden = m_term.framing.is_hidden;
            let ock = m_term
                .occurrence()
                .map_or(OccursCountKind::Implicit, |o| o.occurs_count_kind);
            // Hidden elements with `outputValueCalc` must emit at least one occurrence even if `minOccurs == 0`
            // because hidden groups (§14.5) have no infoset input and exist to write calculated values.
            let target_min = if m_hidden && has_ovc {
                min_occ.max(1)
            } else {
                min_occ
            };
            // `Implicit`, `Fixed`, and `Expression` count kinds enforce strict unparse constraints.
            if !matches!(ock, OccursCountKind::Parsed | OccursCountKind::StopValue) {
                // Ignore `occursCountKind="expression"` on scalar `1..1` elements so a file-level
                // `<dfdl:format occursCountKind="expression"/>` cannot exempt required scalars.
                let is_scalar = m_term.occurrence().is_none_or(|o| o.is_scalar);
                let is_expr_ock = ock == OccursCountKind::Expression && !is_scalar;
                // Fail immediately if required occurrences are missing and cannot be synthesized.
                // Per `P1-32` / `UnparseArrayExpressionConstant.tdml::exprReqAbsentArray_01` parity
                // with `lib.rs:2154`, `OccursCountKind::Expression` fails with `Unparse` when
                // `cnt == 0 && target_min > 0`, while treating `0 < cnt < target_min` and
                // `cnt > maxOccurs` as validation-only (`AUD-F15`).
                if (is_expr_ock && cnt == 0 && target_min > 0)
                    || (cnt < target_min
                        && !is_expr_ock
                        && eff_def.is_none()
                        && !can_use_nil_default
                        && !has_ovc
                        && !can_def_complex)
                {
                    let msg = alloc::format!(
                        "Unparse Error: Required unordered element '{}' (minOccurs={}) has only {} occurrence(s)",
                        m_term.name.clark_notation(), min_occ, cnt
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::MinOccursViolation,
                        &msg,
                    ));
                }
                // Synthesize missing occurrences in `[cnt..target_min)` for non-expression count kinds.
                // `OccursCountKind::Expression` never synthesizes missing occurrences even when `0 < cnt < target_min`.
                if cnt < target_min && !is_expr_ock {
                    // Priority order for synthesized infoset node state:
                    // 1) OVC (seeded with default value if any, else `NoValue`),
                    // 2) `useNilForDefault` (`Nil`),
                    // 3) schema default value (`Value`),
                    // 4) defaultable complex type (`None` -> empty complex `InfosetElement`).
                    let synth_opt = if has_ovc {
                        Some(Some(
                            eff_def
                                .map(|dv| ElementState::Value(dv.clone()))
                                .unwrap_or(ElementState::NoValue),
                        ))
                    } else if can_use_nil_default {
                        Some(Some(ElementState::Nil))
                    } else if let Some(dv) = eff_def {
                        Some(Some(ElementState::Value(dv.clone())))
                    } else if can_def_complex {
                        Some(None)
                    } else {
                        None
                    };
                    if let Some(state_opt) = synth_opt {
                        // Match Phase 1 array definition (`maxOccurs` unbounded or > 1).
                        let is_arr = max_occ.is_none() || max_occ.is_some_and(|m| m > 1);
                        let can_suspend = self.schema.term_can_suspend_refined(member_id);
                        // Emit each missing occurrence in 0-based slot `occ` (`[cnt..target_min)`).
                        for occ in cnt..target_min {
                            // Snapshot writer/variable state before optional leading separator and synthesis.
                            let cp = self.checkpoint_for_suspension();
                            // Construct a synthetic infoset element (recording hidden defaults for expressions).
                            let dummy = match state_opt {
                                Some(ref state) => {
                                    if let ElementState::Value(ref def_val) = state {
                                        if m_hidden {
                                            // Persist synthesized hidden default so downstream expressions can read it.
                                            // Uses 0-based `occ` slot index when `is_arr` is true.
                                            self.record_synth_hidden_value(
                                                &m_term.name,
                                                occ,
                                                is_arr,
                                                def_val,
                                            )?;
                                        }
                                    }
                                    // Build a simple `InfosetElement` holding the resolved default/nil/OVC state.
                                    let elem =
                                        InfosetElement::simple(m_term.name.clone(), state.clone());
                                    // Propagate hidden flag so expressions/diagnostics respect hidden-group origin.
                                    if m_hidden {
                                        elem.with_hidden(true)
                                    } else {
                                        elem
                                    }
                                }
                                None => {
                                    // Build an empty complex `InfosetElement` for defaultable complex members.
                                    let elem = InfosetElement::complex(m_term.name.clone());
                                    // Mark synthetic complex element hidden when synthesized from a hidden group.
                                    if m_hidden {
                                        elem.with_hidden(true)
                                    } else {
                                        elem
                                    }
                                }
                            };
                            // Save enclosing `occursIndex()` state and compute 1-based array index if array.
                            let prev_idx = self.current_occurs_index;
                            let prev_arr = self.in_array_context;
                            let occ_idx = if is_arr {
                                Some(occ.saturating_add(1))
                            } else {
                                None
                            };
                            // Determine whether further synthesized occurrences or members will actually
                            // produce output (`AUD-013`), matching the synthesis loop conditions above.
                            let missing_has_subseq = occ.saturating_add(1) < target_min
                                || seq
                                    .members
                                    .iter()
                                    .enumerate()
                                    .skip(idx.saturating_add(1))
                                    .any(|(j, next_member)| {
                                        let Some(nt) =
                                            self.schema.semantic_term(next_member.member_id)
                                        else {
                                            return false;
                                        };
                                        // Non-element terms and `inputValueCalc` elements never emit wire bytes.
                                        if !nt.is_element()
                                            || nt
                                                .analysis
                                                .local_effects
                                                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                                        {
                                            return false;
                                        }
                                        // Unbounded or missing occurrence plans cannot synthesize default output.
                                        let Some(nocc) = nt.occurrence() else {
                                            return false;
                                        };
                                        let ncnt = counts.get(j).copied().unwrap_or(0);
                                        let nhas_ovc = nt
                                            .analysis
                                            .local_effects
                                            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                                        // Hidden OVC elements always materialize at least one wire occurrence.
                                        let ntarget = if nt.framing.is_hidden && nhas_ovc {
                                            nt.min_occurs().max(1)
                                        } else {
                                            nt.min_occurs()
                                        };
                                        // Present occurrences already satisfy `ntarget`; nothing remains to synthesize.
                                        if ncnt >= ntarget {
                                            return false;
                                        }
                                        let nock = nocc.occurs_count_kind;
                                        // Per DFDL 1.0 §16.1, parsed/stopValue/expression occurrences are never defaulted.
                                        if matches!(
                                            nock,
                                            OccursCountKind::Parsed
                                                | OccursCountKind::StopValue
                                                | OccursCountKind::Expression
                                        ) {
                                            return false;
                                        }
                                        // Only emit a separator ahead of a member that can actually produce bytes.
                                        nhas_ovc
                                            || (nt.is_nillable() && nocc.use_nil_for_default)
                                            || nt.effective_default_value().is_some()
                                            || self.element_can_default_complex(nt)
                                    });
                            let pre_sep_cp = cp.writer_cp;
                            // Emit leading `Prefix` or `Infix` separator before the synthesized occurrence.
                            if let Some(sep) = sep_opt {
                                if sep_pos == SeparatorPosition::Prefix
                                    || (sep_pos == SeparatorPosition::Infix
                                        && *total_element_count > 0)
                                {
                                    // Consume pending leading-separator skip flag if set by a prior suppression.
                                    let skipped = if self.skip_next_leading_sep {
                                        self.skip_next_leading_sep = false;
                                        None
                                    } else {
                                        self.write_sequence_separator(eval_ctx, sep).err()
                                    };
                                    if let Some(err) = skipped {
                                        if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                            // Dynamic separator suspended: roll back to `cp` (`sep_failed = true`)
                                            // and save `RemainingSynthSlice` starting at `occ` (inclusive) so
                                            // replay re-emits this occurrence's separator, element, and remaining slots.
                                            self.rollback_for_suspension(&cp, true)?;
                                            let rem_synth =
                                                Some(suspensions::RemainingSynthSlice {
                                                    // Schema node and QName of the synthesized member.
                                                    member_id,
                                                    elem_name: m_term.name.clone(),
                                                    // Start at `occ` (inclusive) because this occurrence failed at its leading separator.
                                                    next_occ: occ,
                                                    end_occ: target_min,
                                                    // Preserve array/hidden flags and synthesized `ElementState` template.
                                                    is_array: is_arr,
                                                    is_hidden: m_hidden,
                                                    synth_state_opt: state_opt.clone(),
                                                    // Suppression lookahead for subsequent slots is evaluated during replay.
                                                    has_subsequent_output: false,
                                                });
                                            // Suspend with `run_child_loop: false` and resume remaining members at `idx + 1`.
                                            return self.suspend_unordered_tail(
                                                eval_ctx,
                                                TailCaptureOrigin {
                                                    // Member schema slot index and node ID for the synthesized occurrence whose separator suspended.
                                                    m_idx: idx,
                                                    member_id,
                                                    // Pre-separator checkpoint; leading Prefix/Infix separator will be emitted first on replay.
                                                    writer_cp: pre_sep_cp,
                                                    pre_sep_cp: None,
                                                    write_leading_prefix_infix: true,
                                                    write_only_postfix: false,
                                                    occurs_index: occ_idx,
                                                    // `None` because `rem_synth` already captures `occ..target_min` starting at this slot.
                                                    child_elem: None,
                                                    parent_child_cursor: self.child_cursor,
                                                    leading_postfix_has_subsequent:
                                                        missing_has_subseq,
                                                },
                                                UnorderedTailContinuation {
                                                    counts,
                                                    // Remaining synthesized slices (`occ..target_min`) for member `idx`.
                                                    remaining_synth: rem_synth,
                                                    unordered_missing_m_idx: Some(idx),
                                                    // Child consumption already completed; resume directly at Phase 2 member `idx + 1`.
                                                    run_child_loop: false,
                                                    start_missing_m_idx: idx.saturating_add(1),
                                                },
                                                total_element_count,
                                                out_segs,
                                            );
                                        }
                                        // Non-suspendable leading separator error in Phase 2: propagate failure.
                                        return Err(err);
                                    }
                                }
                            }
                            // Checkpoint writer after leading separator, then bind array context and unparse.
                            // Unlike Phase 1, array context here is bound only for the element unparse call
                            // (leading static/dynamic separators in Phase 2 run under enclosing array context).
                            let writer_cp = self.writer.checkpoint();
                            if let Some(oi) = occ_idx {
                                self.current_occurs_index = oi;
                                self.in_array_context = true;
                            }
                            let m_res = self.unparse_element_with_index(member_id, &dummy, occ_idx);
                            // Restore enclosing array context immediately after unparse completes or fails.
                            self.current_occurs_index = prev_idx;
                            self.in_array_context = prev_arr;
                            if let Err(err) = m_res {
                                if can_suspend && is_suspendable_ovc_error(&err) {
                                    // Synthesized element suspended on OVC: roll back to `cp` and schedule
                                    // `dummy` for replay, with `RemainingSynthSlice` covering `occ + 1..target_min`.
                                    // `sep_failed = false` keeps `pre_sep_cp` available for separator suppression.
                                    self.rollback_for_suspension(&cp, false)?;
                                    // Only allocate a `RemainingSynthSlice` when additional slots `[occ + 1..target_min)` remain.
                                    let rem_synth =
                                        (occ.saturating_add(1) < target_min).then(|| {
                                            suspensions::RemainingSynthSlice {
                                                // Schema node and QName of the synthesized member.
                                                member_id,
                                                elem_name: m_term.name.clone(),
                                                // Start at `occ + 1` because `dummy` itself is passed in `TailCaptureOrigin.child_elem`.
                                                next_occ: occ.saturating_add(1),
                                                end_occ: target_min,
                                                // Preserve array/hidden metadata and synthesized `ElementState` template.
                                                is_array: is_arr,
                                                is_hidden: m_hidden,
                                                synth_state_opt: state_opt.clone(),
                                                // Subsequent-output check is deferred until replay expands remaining slots.
                                                has_subsequent_output: false,
                                            }
                                        });
                                    // Capture suspended synthesized occurrence and subsequent member tail.
                                    return self.suspend_unordered_tail(
                                        eval_ctx,
                                        TailCaptureOrigin {
                                            // Member schema slot index and node ID for the suspended synthesized element.
                                            m_idx: idx,
                                            member_id,
                                            // Post-separator checkpoint where the synthesized element's output starts.
                                            writer_cp,
                                            pre_sep_cp: Some(pre_sep_cp),
                                            write_leading_prefix_infix: false,
                                            write_only_postfix: false,
                                            occurs_index: occ_idx,
                                            // Synthesized `dummy` infoset element to re-unparse once OVC dependencies resolve.
                                            child_elem: Some(dummy),
                                            parent_child_cursor: self.child_cursor,
                                            leading_postfix_has_subsequent: missing_has_subseq,
                                        },
                                        UnorderedTailContinuation {
                                            counts,
                                            // Remaining synthesized slices (`occ + 1..target_min`) after `dummy` finishes.
                                            remaining_synth: rem_synth,
                                            unordered_missing_m_idx: Some(idx),
                                            // Child consumption already completed; resume Phase 2 at member `idx + 1`.
                                            run_child_loop: false,
                                            start_missing_m_idx: idx.saturating_add(1),
                                        },
                                        total_element_count,
                                        out_segs,
                                    );
                                }
                                // Non-suspendable synthesized element error: propagate failure.
                                return Err(err);
                            }
                            // Emit trailing `Postfix` separator after the synthesized element.
                            if let Some(sep) = sep_opt {
                                if sep_pos == SeparatorPosition::Postfix {
                                    // Checkpoint immediately after the synthesized element bytes so a
                                    // suspended dynamic postfix separator only defers the separator itself.
                                    let post_cp = self.checkpoint_for_suspension();
                                    if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                                        if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                            // Dynamic postfix separator suspended after synthesized element:
                                            // roll back to `post_cp` and schedule `write_only_postfix: true`
                                            // plus `RemainingSynthSlice` starting at `occ + 1`.
                                            self.rollback_for_suspension(&post_cp, true)?;
                                            // Capture remaining slots `[occ + 1..target_min)` if any remain.
                                            let rem_synth = (occ.saturating_add(1) < target_min)
                                                .then(|| {
                                                    suspensions::RemainingSynthSlice {
                                                        // Schema node and QName of the synthesized member.
                                                        member_id,
                                                        elem_name: m_term.name.clone(),
                                                        // Start at `occ + 1` because slot `occ` only awaits its Postfix separator.
                                                        next_occ: occ.saturating_add(1),
                                                        end_occ: target_min,
                                                        // Preserve array/hidden metadata and synthesized `ElementState` template.
                                                        is_array: is_arr,
                                                        is_hidden: m_hidden,
                                                        synth_state_opt: state_opt.clone(),
                                                        // Subsequent-output check is deferred until replay expands remaining slots.
                                                        has_subsequent_output: false,
                                                    }
                                                });
                                            // Capture postfix-only tail for this synthesized occurrence.
                                            return self.suspend_unordered_tail(
                                                eval_ctx,
                                                TailCaptureOrigin {
                                                    // Member schema slot index and node ID whose synthesized Postfix separator suspended.
                                                    m_idx: idx,
                                                    member_id,
                                                    // Post-element checkpoint immediately before the failed Postfix separator.
                                                    writer_cp: post_cp.writer_cp,
                                                    pre_sep_cp: None,
                                                    // Replay writes only the Postfix separator; synthesized element bytes are committed.
                                                    write_leading_prefix_infix: false,
                                                    write_only_postfix: true,
                                                    occurs_index: occ_idx,
                                                    child_elem: None,
                                                    parent_child_cursor: self.child_cursor,
                                                    leading_postfix_has_subsequent:
                                                        missing_has_subseq,
                                                },
                                                UnorderedTailContinuation {
                                                    counts,
                                                    // Remaining synthesized slices (`occ + 1..target_min`) for member `idx`.
                                                    remaining_synth: rem_synth,
                                                    unordered_missing_m_idx: Some(idx),
                                                    // Child consumption already completed; resume Phase 2 at member `idx + 1`.
                                                    run_child_loop: false,
                                                    start_missing_m_idx: idx.saturating_add(1),
                                                },
                                                total_element_count,
                                                out_segs,
                                            );
                                        }
                                        // Non-suspendable Phase 2 postfix separator error: propagate failure.
                                        return Err(err);
                                    }
                                }
                            }
                            // Count each synthesized occurrence toward `Infix` separator tracking.
                            // Synthesized required occurrences are always treated as physically emitted.
                            *total_element_count = total_element_count.saturating_add(1);
                        }
                    }
                }
                // Post-synthesis occurrence-count checks:
                // - For `OccursCountKind::Expression`, min/max bounds are validation diagnostics only.
                // - For `Implicit`/`Fixed`, exceeding `maxOccurs` is a fatal unparse error.
                // Note: `cnt` reflects observed infoset occurrences before synthesis; missing
                // occurrences for `Implicit`/`Fixed` were already synthesized up to `target_min`.
                if is_expr_ock {
                    if self.validation_mode != dfdl_core::kernel::ValidationMode::Off {
                        // Record non-fatal validation error if fewer occurrences than `minOccurs` exist.
                        if cnt < m_term.min_occurs() {
                            let msg = alloc::format!(
                                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                                m_term.name.local_name, cnt, m_term.min_occurs()
                            );
                            // Bounded push ignores capacity overflow in `validation_errors`.
                            let _ = dfdl_core::util::try_push(
                                &mut self.diagnostics.errors,
                                DFDLError::validation(dfdl_core::ValidationKind::MinOccurs, &msg),
                            );
                        }
                        // Record non-fatal validation error if count exceeds finite `maxOccurs`.
                        if let Some(max) = m_term.max_occurs() {
                            if cnt > max {
                                let msg = alloc::format!(
                                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                                    m_term.name.local_name, cnt, max
                                );
                                // Bounded push ignores capacity overflow in `validation_errors`.
                                let _ = dfdl_core::util::try_push(
                                    &mut self.diagnostics.errors,
                                    DFDLError::validation(
                                        dfdl_core::ValidationKind::MinOccurs,
                                        &msg,
                                    ),
                                );
                            }
                        }
                    }
                } else if let Some(max) = m_term.max_occurs() {
                    // For `Implicit` / `Fixed` members, exceeding `maxOccurs` is a fatal unparse error.
                    // Unbounded members (`max_occurs() == None`) never trigger this branch.
                    if cnt > max {
                        let msg =
                            alloc::format!(
                            "Unparse Error: Element '{}' occurrence count {} exceeds maxOccurs {}",
                            m_term.name.clark_notation(), cnt, max
                        );
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::ValueOutOfRange,
                            &msg,
                        ));
                    }
                }
            } else if self.validation_mode != dfdl_core::kernel::ValidationMode::Off {
                // For `OccursCountKind::Parsed` / `StopValue`, `minOccurs`/`maxOccurs` mismatches
                // are non-fatal validation errors when validation is enabled (§16).
                if cnt < m_term.min_occurs() {
                    // Report lower-bound `minOccurs` violation under `Parsed` / `StopValue`.
                    let msg =
                        alloc::format!(
                        "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                        m_term.name.local_name, cnt, m_term.min_occurs()
                    );
                    // Bounded push ignores capacity overflow in `validation_errors`.
                    let _ = dfdl_core::util::try_push(
                        &mut self.diagnostics.errors,
                        DFDLError::validation(dfdl_core::ValidationKind::MinOccurs, &msg),
                    );
                }
                if let Some(max) = m_term.max_occurs() {
                    // Report upper-bound `maxOccurs` violation under `Parsed` / `StopValue`.
                    if cnt > max {
                        let msg = alloc::format!(
                            "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                            m_term.name.local_name, cnt, max
                        );
                        // Bounded push ignores capacity overflow in `validation_errors`.
                        let _ = dfdl_core::util::try_push(
                            &mut self.diagnostics.errors,
                            DFDLError::validation(dfdl_core::ValidationKind::MinOccurs, &msg),
                        );
                    }
                }
            }
        }
        // All remaining unordered sequence members have been synthesized and validated; any
        // deferred forward-reference continuations were already returned via `suspend_unordered_tail`.
        Ok(())
    }
}
