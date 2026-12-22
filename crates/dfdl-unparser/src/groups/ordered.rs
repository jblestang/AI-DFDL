//! Ordered sequence group unparsing, separator emission, suppression policies, and suspension integration.
//!
//! # Architecture Role
//!
//! This module implements unparsing for DFDL `<xs:sequence>` groups whose
//! `dfdl:sequenceKind` is `"ordered"` (and acts as the entry-point dispatcher in
//! `unparse_sequence_body` / `unparse_sequence_members` that hands off `"unordered"`
//! sequences to the unordered unparser and eligible static binary layouts to the
//! fused Phase B fixed-binary fast path).
//!
//! # Execution Paths
//!
//! 1. **Fixed-binary fast path (`try_unparse_fixed_binary_sequence`)**: When an
//!    unseparated ordered sequence has a precompiled `FixedBinarySequencePlan`, no
//!    facets requiring validation, matching bitstream `bitOrder`, and sufficient
//!    entry alignment, all child scalar values are pre-validated and encoded either
//!    into a 256-byte stack buffer (single `write_bytes` call) or in a validated
//!    two-pass bit-level loop without mutating `BitWriter` on fallback.
//! 2. **General ordered traversal (`unparse_sequence_members`)**: Iterates each
//!    compiled `SequenceMemberPlan` in schema declaration order, resolves dynamic
//!    `dfdl:separator` expressions inside the sequence's own `dfdl:occursIndex()`
//!    scope, computes trailing-output lookahead flags, handles absent and
//!    non-represented (`dfdl:inputValueCalc`) members, validates occurrence bounds,
//!    synthesizes missing required/hidden/default occurrences, emits omitted-slot
//!    separators, and captures forward-referencing `dfdl:outputValueCalc` tails into
//!    `DeferredSegment` records for multi-pass suspension resolution.
//!
//! # Key Invariants
//!
//! - **Zero-mutation fallback**: `try_unparse_fixed_binary_sequence` must never
//!   mutate `self.writer` or `self.child_cursor` if any child fails pre-checks.
//! - **Scoped `occursIndex()`**: Evaluating a sequence separator or writing a
//!   separator delimiter temporarily switches `current_occurs_index` and
//!   `in_array_context` to the enclosing sequence's own occurrence context, then
//!   restores the member's context.
//! - **Checkpointed rollback on suspension or suppression**: Every separator write
//!   and element unparse captures a `BitWriter` checkpoint so an OVC suspension or
//!   a zero-bit suppressed optional empty occurrence cleanly rewinds any tentative
//!   separator bytes.
//! - **Member-order cursor progression**: Each `SequenceMemberPlan` consumes a
//!   contiguous slice `[c_start..c_end)` from `parent_elem.children` starting at
//!   `self.child_cursor`, bounded by `sibling_name_cap` when consecutive schema
//!   members share an element QName.
//!
//! # Suspension & Tail-Capture Model
//!
//! Whenever a forward-referencing `dfdl:outputValueCalc` expression (or dynamic
//! `dfdl:separator`) cannot yet resolve, the ordered unparser rolls back the
//! suspended term's partial side effects and captures the remaining tail of the
//! sequence via `suspend_ovc_and_capture_tail` using one of three `TailCaptureOrigin`
//! modes:
//!
//! - **Leading separator (`write_leading_prefix_infix = true`)**: The dynamic
//!   `Prefix` or `Infix` separator suspended; the deferred segment emits the
//!   separator once resolved, and the captured tail starts with `skip_next_leading_sep`
//!   so the element body executes without duplicating the separator.
//! - **Element or group body (`write_leading_prefix_infix = false`,
//!   `write_only_postfix = false`)**: The element or nested group suspended; `pre_sep_cp`
//!   is retained so replay can roll back a preceding `Prefix`/`Infix` separator if
//!   the resolved item emits 0 bits and suppression applies.
//! - **Trailing postfix (`write_only_postfix = true`)**: The element or absent slot
//!   succeeded synchronously and only its trailing dynamic `Postfix` separator
//!   suspended into a deferred segment.
//!
//! # Separator Suppression Interaction
//!
//! Separator emission follows the four-state `separator_obligation` matrix
//! (`Absent`, `NonRepresented`, `RepresentedEmpty`, `RepresentedNonEmpty`) across
//! `Never`, `AnyEmpty`, `TrailingEmpty`, and `TrailingEmptyStrict`, accounting for
//! intra-array lookahead (`rest_empty`), sequence-level lookahead
//! (`SubsequentOutputFlags`), and `dfdl:occursStopValue` trailing sentinels.
//!
//! # Separator Position Semantics
//!
//! - **`Prefix`**: Emits a separator before every non-suppressed occurrence/slot.
//! - **`Infix`**: Emits a separator before an occurrence/slot only when
//!   `*total_element_count > 0` (at least one prior separated slot was emitted).
//! - **`Postfix`**: Emits a separator immediately after every non-suppressed
//!   occurrence/slot.
//!
//! # Module Collaborators
//!
//! - `groups::emptiness`: Computes `SubsequentOutputFlags`, `is_empty_infoset_element`,
//!   `find_child_elements_range_capped`, and `skip_term_children`.
//! - `groups::suspension_replay`: Implements `suspend_ovc_and_capture_tail` and
//!   multi-pass `resolve_suspensions`.
//! - `groups::unordered`: Handles `dfdl:sequenceKind="unordered"` sequences.
//! - `shared::binary_scalar`: Encodes integers, IEEE-754 floats, booleans, padded ASCII
//!   strings, and BCD calendar fields for the fixed-binary fast path.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default values and missing elements)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit order)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Byte order)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory text alignment)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Binary integers)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding and justification)
//! - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence groups and separators)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Ordered sequences)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separatorPosition`)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`dfdl:separatorSuppressionPolicy`)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered sequences)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and optional elements)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward-referencing expressions and suspensions)

extern crate alloc;
use alloc::borrow::Cow;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
use dfdl_core::schema::semantic::{
    separator_obligation, DefaultSynthesisKind, DelimiterKind, EffectFlags,
    OccurrencePlan, OccurrenceReprState, SemanticTerm, SeparatorContext, SequenceMemberPlan,
    SequencePlan,
};
use dfdl_core::schema::types::{
    LengthKind, LengthUnits, NodeId, OccursCountKind, Representation, SeparatorPosition,
    SeparatorSuppressionPolicy, SequenceKind,
};

use super::{
    is_suspendable_ovc_error, MissingOccurrenceRequest, MissingSynthSuspCtx,
    OrderedTailContinuation, ReplayMode, SequenceUnparseArgs, TailCaptureOrigin,
};
use crate::{suspensions, UnparserEngine};

/// Shared per-member execution context threaded through ordered-sequence helpers so helper
/// signatures remain compact without suppressing `clippy::too_many_arguments`.
///
/// Constructed once per `SequenceMemberPlan` iteration inside `unparse_sequence_members`
/// and passed by shared reference into non-represented, absent-member, and trailing-synthesis
/// helpers.
///
/// # Invariants
///
/// - `eval_ctx` always carries the already-resolved (or intentionally deferred dynamic) sequence
///   separator and the enclosing sequence's own `occursIndex` scope.
/// - `has_subsequent_output` is `true` whenever `separator_policy == Never` or a later sibling
///   member can emit non-empty physical bits.
struct OrderedMemberCtx<'m> {
    /// Immutable sequence evaluation arguments (term, plan, parent infoset node, resolved
    /// separator string, separator position, and enclosing sequence `occursIndex` state).
    eval_ctx: &'m SequenceUnparseArgs<'m>,
    /// 0-based index of this member within `SequencePlan::members`.
    m_idx: usize,
    /// Schema `NodeId` identifying the sequence member (element, nested group, or group ref).
    member_id: NodeId,
    /// Precompiled plan metadata for this member when invoked directly from the member loop;
    /// `None` when reconstructed inside `unparse_sequence_member_children` for trailing synthesis.
    member_plan: Option<&'m SequenceMemberPlan>,
    /// Precompiled occurrence bounds and default-synthesis plan if `member_id` is an element;
    /// `None` for model-group members.
    occ_plan: Option<&'m OccurrencePlan>,
    /// `true` if any subsequent sibling in the sequence can emit physical output under the active
    /// `separatorSuppressionPolicy`, preventing `trailingEmpty`/`trailingEmptyStrict` suppression.
    has_subsequent_output: bool,
    /// `true` when the sequence's `dfdl:separator` is a runtime expression (`DelimiterKind::Dynamic`)
    /// whose evaluation may suspend on forward-referencing `dfdl:outputValueCalc` values.
    sep_is_dyn: bool,
}

/// Per-occurrence execution state passed among `unparse_sequence_member_children` helpers.
///
/// Bundles the active infoset slice bounds, 0-based loop offset, 1-based `dfdl:occursIndex()`,
/// separator suppression lookahead, and the saved parent `occursIndex` state to restore after
/// processing or suspending the current occurrence.
///
/// # Invariants
///
/// - `prev_idx` and `prev_arr` must be restored into `self.current_occurs_index` and
///   `self.in_array_context` immediately after each occurrence finishes, suspends, or fails.
/// - `occurs_idx` is `Some(idx + 1)` whenever `slice_info.is_array` is `true`, and `None` for
///   scalar elements so `dfdl:occursIndex()` falls back to the enclosing array if any.
struct ChildOccCtx<'c> {
    /// Enclosing sequence arguments including pre-resolved separator text and sequence scope.
    eval_ctx: &'c SequenceUnparseArgs<'c>,
    /// Slice bounds `[c_start..c_end)` and continuation offset within `parent_elem.children`.
    slice_info: suspensions::RemainingMemberSlice,
    /// 0-based index of the owning member in `SequencePlan::members`.
    m_idx: usize,
    /// 0-based occurrence index within `children_slice` (`0..children_count`).
    idx: usize,
    /// 1-based `dfdl:occursIndex()` predicate active while unparsing this occurrence (`Some(idx + 1)`
    /// when `is_array` is true, or `None` for scalar elements).
    occurs_idx: Option<usize>,
    /// `true` if either a later sibling member or a subsequent non-empty occurrence of this same
    /// member will emit physical output.
    child_has_subsequent: bool,
    /// `true` when the enclosing sequence uses a dynamic separator expression.
    sep_is_dyn: bool,
    /// `true` when static analysis indicates this member (or a descendant) can suspend on an OVC
    /// forward reference.
    can_suspend: bool,
    /// Saved `self.current_occurs_index` from before entering this occurrence's scope, restored on
    /// completion or error.
    prev_idx: usize,
    /// Saved `self.in_array_context` from before entering this occurrence's scope, restored on
    /// completion or error.
    prev_arr: bool,
}

impl<'a> UnparserEngine<'a> {
    /// Unparses ordered sequence members starting at `start_m_idx` until completion or suspension.
    ///
    /// Serves both the initial top-level pass (`start_m_idx == 0`) from `unparse_sequence_body`
    /// and tail-capture / suspension-replay passes resuming partway through `seq.members`.
    ///
    /// # Lookahead & Complexity
    ///
    /// - `compute_subsequent_output_flags` is invoked at most once per `unparse_sequence_members`
    ///   entry (and skipped entirely when unseparated or when `separator_policy == Never`), giving
    ///   each member constant-time trailing-output queries (`subsequent_flags.get(rel_idx)`).
    /// - `find_child_elements_range_capped` advances monotonically with `self.child_cursor`, so
    ///   present child slices are visited once in linear order across the sequence.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Sequence execution arguments (`term`, `seq`, `parent_elem`, separator metadata,
    ///   and enclosing `occursIndex` state).
    /// * `start_m_idx` - 0-based member index in `ctx.seq.members` from which to start or resume.
    /// * `total_element_count` - Running count of separated sequence slots already emitted (used to
    ///   suppress the leading `Infix` separator before the first emitted slot and track element
    ///   counts across suspension boundaries).
    /// * `out_segments` - Output vector receiving any captured `DeferredSegment` entries when an
    ///   OVC or dynamic-separator forward reference suspends execution.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all members from `start_m_idx` onward have been unparsed synchronously or the
    /// remaining tail has been captured into `out_segments`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` on schema definition errors (e.g., invalid dynamic separator syntax),
    /// unparse bounds errors (`maxOccurs` exceeded or missing required non-defaultable element),
    /// writer I/O failures, or non-suspendable expression/unparse errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Ordered sequences)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator suppression policies)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered sequence dispatch)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(crate) fn unparse_sequence_members(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        start_m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        // Resolve static or dynamic separator once in the enclosing sequence's own occursIndex scope.
        let (resolved_sep, sep_is_evaluated) =
            self.resolve_sequence_separator_for_unparse(ctx, start_m_idx)?;
        let eval_ctx = SequenceUnparseArgs {
            sep_opt: resolved_sep.as_deref(),
            sep_is_evaluated,
            ..*ctx
        };

        // On initial entry (start_m_idx == 0), dispatch unordered sequences or the unseparated
        // fixed-binary fast path before entering the general ordered member loop.
        if start_m_idx == 0 && eval_ctx.seq.kind == SequenceKind::Unordered {
            return self.unparse_unordered_sequence_members(&eval_ctx, total_element_count);
        }
        if start_m_idx == 0
            && eval_ctx.sep_opt.is_none()
            && self.try_unparse_fixed_binary_sequence(&eval_ctx, total_element_count)?
        {
            return Ok(());
        }

        // Slice remaining members from the resume index; an out-of-range start index is a no-op.
        let Some(member_slice) = eval_ctx.seq.members.get(start_m_idx..) else {
            return Ok(());
        };
        let sep_is_dyn = matches!(eval_ctx.seq.separator, DelimiterKind::Dynamic);
        let sep_policy = eval_ctx.seq.separator_policy;
        // Precompute whether each remaining member has subsequent non-empty physical output when
        // separator suppression is active; `Never` never suppresses so lookahead is skipped.
        let needs_trailing_check =
            eval_ctx.sep_opt.is_some() && sep_policy != SeparatorSuppressionPolicy::Never;
        let subsequent_flags = if needs_trailing_check {
            self.compute_subsequent_output_flags(
                eval_ctx.parent_elem,
                member_slice,
                self.child_cursor,
                sep_policy,
            )
        } else {
            super::emptiness::SubsequentOutputFlags::empty()
        };

        for (rel_idx, member_plan) in member_slice.iter().enumerate() {
            // Translate slice-relative offset into the absolute `SequencePlan::members` index.
            let m_idx = start_m_idx.saturating_add(rel_idx);
            let member_id = member_plan.member_id;
            let member_plan = Some(member_plan);
            let occ_plan = self.schema.occurrence_plan(member_id);
            // When suppression is disabled (`Never`), treat every member as having subsequent
            // output so trailing suppression checks never fire.
            let has_subsequent_output = if needs_trailing_check {
                subsequent_flags.get(rel_idx)
            } else {
                true
            };
            // Locate the contiguous run of matching infoset children for this member starting at
            // `self.child_cursor`, capped when a later sibling shares the same element QName so
            // greedy QName matching does not consume a subsequent sibling's occurrences.
            let sibling_cap = member_plan.and_then(|mp| mp.sibling_name_cap);
            let (c_start, c_end) = self.find_child_elements_range_capped(
                eval_ctx.parent_elem,
                member_id,
                sibling_cap,
            );
            let children_count = c_end.saturating_sub(c_start);
            // Package per-member metadata so helper methods share one immutable view.
            let member = OrderedMemberCtx {
                eval_ctx: &eval_ctx,
                m_idx,
                member_id,
                member_plan,
                occ_plan,
                has_subsequent_output,
                sep_is_dyn,
            };

            // Non-represented members (`dfdl:inputValueCalc` or zero-representation groups) emit no
            // bitstream bytes or separators and bypass normal absence/bounds handling.
            let is_non_repr_ivc = member_plan.is_some_and(|mp| mp.is_non_repr_ivc);
            if is_non_repr_ivc {
                // Early return means a child or group suspended and captured the remaining tail.
                if self.unparse_non_repr_sequence_member(
                    &member,
                    c_start,
                    c_end,
                    total_element_count,
                    out_segments,
                )? {
                    return Ok(());
                }
                continue;
            }

            // Members with zero matching infoset nodes follow absent-member rules (stopValue,
            // omitted implicit separator slots, default synthesis, or empty-group execution).
            if children_count == 0 {
                // Early return means absent-member handling (or a dynamic separator) suspended.
                if self.unparse_absent_sequence_member(
                    &member,
                    total_element_count,
                    out_segments,
                )? {
                    return Ok(());
                }
                continue;
            }

            // Validate `minOccurs`/`maxOccurs` rules for present occurrences before emitting bits.
            self.validate_present_element_bounds(member_id, eval_ctx.parent_elem, children_count)?;
            // Treat multiple present infoset children as an array even if schema fallback lacks
            // an `OccurrencePlan`, ensuring 1-based `occursIndex()` predicates remain consistent.
            let is_array = children_count > 1 || occ_plan.is_some_and(|occ| occ.is_array);
            // Default `minOccurs` to 1 when `occ_plan` is absent (non-element terms cannot reach here).
            let min_occurs = occ_plan.map_or(1, |occ| occ.min_occurs);
            // Unparse the contiguous `[c_start..c_end)` infoset slice starting at relative offset 0.
            self.unparse_sequence_member_children(
                &eval_ctx,
                suspensions::RemainingMemberSlice {
                    member_id,
                    c_start,
                    // Start at the first element in `[c_start..c_end)`.
                    next_child_idx: 0,
                    c_end,
                    // Controls 1-based `occursIndex` binding inside the occurrence loop.
                    is_array,
                    // Used at the end of the slice for trailing `minOccurs` synthesis.
                    min_occurs,
                    has_subsequent_output,
                },
                m_idx,
                total_element_count,
                out_segments,
            )?;
            // Tail capture inside `unparse_sequence_member_children` already unparsed the rest of
            // the sequence into `out_segments`, so stop the synchronous loop immediately.
            if !out_segments.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Evaluates dynamic sequence `dfdl:separator` expressions once in the sequence's own
    /// `occursIndex` scope, returning `(resolved_separator, sep_is_evaluated)`.
    ///
    /// # Caching & Deferral Behavior
    ///
    /// - If `ctx.sep_is_evaluated` is already `true` (e.g., during tail replay after resolution),
    ///   returns `ctx.sep_opt` immediately without re-parsing or re-evaluating expressions.
    /// - Static delimiters borrow directly from the compiled `StaticDelimiter` table.
    /// - Dynamic delimiters prefer the precompiled SIR AST (`ExprOrigin::DynamicProperty("separator")`)
    ///   and otherwise fall back to `PropertySyntax::parse` on `ctx.sep_opt`.
    /// - Empty static or evaluated separator strings normalize to `None` so downstream code treats
    ///   the sequence as unseparated.
    /// - If evaluating a dynamic separator fails with a suspendable OVC error while members
    ///   remain (`start_m_idx < ctx.seq.members.len()`), returns the un-evaluated raw expression
    ///   with `sep_is_evaluated = false` so the first member/separator write site can suspend and
    ///   capture the tail cleanly.
    ///
    /// # Precedence Order
    ///
    /// 1. Pre-evaluated separator cache (`ctx.sep_is_evaluated == true`).
    /// 2. Static delimiter lookup (`DelimiterKind::Static(sd_id)`).
    /// 3. Precompiled SIR AST (`ExprOrigin::DynamicProperty("separator")`).
    /// 4. Runtime `PropertySyntax::parse` fallback on `ctx.sep_opt`.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Enclosing sequence context holding `term`, `sep_opt`, and `sep_is_evaluated`.
    /// * `start_m_idx` - 0-based resume member index used to guard deferred dynamic evaluation.
    ///
    /// # Returns
    ///
    /// `(Some(sep), true)` when a non-empty separator is ready, `(None, true)` when the static or
    /// evaluated separator is empty, or `(raw_opt, false)` when evaluation was deferred to the
    /// write site.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` on invalid separator expression syntax, unterminated `{ ... }` delimiters,
    /// invalid DFDL entities in the evaluated string, or non-suspendable expression errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and entities)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separator`)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
    fn resolve_sequence_separator_for_unparse<'s>(
        &mut self,
        ctx: &SequenceUnparseArgs<'s>,
        start_m_idx: usize,
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)>
    where
        'a: 's,
    {
        // Fast path: caller (e.g., suspension replay) already evaluated `sep_opt`.
        if ctx.sep_is_evaluated {
            return Ok((ctx.sep_opt.map(Cow::Borrowed), true));
        }
        match ctx.term.framing.separator {
            DelimiterKind::Static(sd_id) => {
                // Static separator: borrow raw text from compiled schema table; empty means none.
                let sep = self
                    .schema
                    .static_delim(sd_id)
                    .map(|sd| sd.raw.as_ref())
                    .filter(|s| !s.is_empty());
                Ok((sep.map(Cow::Borrowed), true))
            }
            DelimiterKind::Dynamic => {
                // Prefer precompiled SIR AST when available to avoid re-parsing expression text.
                if let Some(sir_ast) = self.schema.term_expr_ast(
                    ctx.term.id,
                    dfdl_core::schema::semantic::ExprOrigin::DynamicProperty("separator"),
                ) {
                    return self.eval_dynamic_separator_ast(ctx, sir_ast, start_m_idx);
                }
                // Fallback when no SIR AST exists: inspect raw `sep_opt` as expression vs. literal.
                match ctx.sep_opt {
                    Some(raw_sep) => match dfdl_core::expr::PropertySyntax::parse(raw_sep) {
                        dfdl_core::expr::PropertySyntax::Expression(inner) => {
                            // Preserve existing SDEs and retryable suspension errors; wrap generic
                            // parser errors as SchemaDefinition diagnostics with raw property text.
                            let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                                if e.kind == DFDLErrorKind::SchemaDefinition
                                    || e.is_suspension_retryable()
                                {
                                    e
                                } else {
                                    DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!(
                                            "Schema Definition Error: Invalid separator expression '{}': {}",
                                            raw_sep, e
                                        ),
                                    )
                                }
                            })?;
                            self.eval_dynamic_separator_ast(ctx, &ast, start_m_idx)
                        }
                        dfdl_core::expr::PropertySyntax::Literal(lit) => {
                            // Escaped literal `{{...}}` or plain text: treat empty string as None.
                            Ok((Some(Cow::Borrowed(lit)).filter(|s| !s.is_empty()), true))
                        }
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                            // Unclosed `{` in `dfdl:separator` is always a Schema Definition Error.
                            Err(dfdl_core::expr::PropertySyntax::unterminated_error(unterminated))
                        }
                    },
                    // No raw separator text recorded despite Dynamic kind: treat as unseparated.
                    None => Ok((None, false)),
                }
            }
            DelimiterKind::None => match ctx.sep_opt {
                // Even when `framing.separator` is `None`, callers may supply an override `sep_opt`
                // (e.g., via test harnesses or synthetic sequence wrappers).
                Some(raw_sep) => {
                    // Check SIR AST first in case dynamic property metadata was attached separately.
                    if let Some(sir_ast) = self.schema.term_expr_ast(
                        ctx.term.id,
                        dfdl_core::schema::semantic::ExprOrigin::DynamicProperty("separator"),
                    ) {
                        self.eval_dynamic_separator_ast(ctx, sir_ast, start_m_idx)
                    } else {
                        // Parse override separator string for `{ ... }` expression vs literal text.
                        match dfdl_core::expr::PropertySyntax::parse(raw_sep) {
                            dfdl_core::expr::PropertySyntax::Expression(inner) => {
                                // Normalize expression parse failures into SchemaDefinition errors.
                                let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                                    if e.kind == DFDLErrorKind::SchemaDefinition
                                        || e.is_suspension_retryable()
                                    {
                                        e
                                    } else {
                                        DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!(
                                                "Schema Definition Error: Invalid separator expression '{}': {}",
                                                raw_sep, e
                                            ),
                                        )
                                    }
                                })?;
                                self.eval_dynamic_separator_ast(ctx, &ast, start_m_idx)
                            }
                            dfdl_core::expr::PropertySyntax::Literal(lit) => {
                                // Empty literal collapses to `None` so no separator overhead is paid.
                                Ok((Some(Cow::Borrowed(lit)).filter(|s| !s.is_empty()), true))
                            }
                            dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                                // Propagate unterminated-expression SDE diagnostics verbatim.
                                Err(dfdl_core::expr::PropertySyntax::unterminated_error(unterminated))
                            }
                        }
                    }
                }
                // Neither framing nor caller supplied a separator: remain unseparated.
                None => Ok((None, false)),
            },
        }
    }

    /// Evaluates a compiled separator AST inside `ctx`'s sequence `occursIndex` scope.
    ///
    /// Restores the caller's `current_occurs_index` and `in_array_context` immediately after
    /// evaluation so any sibling member or expression state remains uncorrupted.
    ///
    /// # Scoping Invariant
    ///
    /// `self.current_occurs_index` and `self.in_array_context` are switched to `ctx.seq_occurs_index`
    /// and `ctx.seq_in_array_context` before `try_make_expr_context_opt` so relative XPath context
    /// and `dfdl:occursIndex()` reflect the sequence itself rather than any inner member array, and
    /// are unconditionally restored before evaluating the `match eval_res` arms.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Enclosing sequence context providing `seq_occurs_index`, `seq_in_array_context`,
    ///   and fallback `sep_opt`.
    /// * `ast` - Compiled DFDL expression AST for `dfdl:separator`.
    /// * `start_m_idx` - 0-based member resume index; when `< ctx.seq.members.len()`, suspendable
    ///   OVC errors defer evaluation to the separator emission checkpoint.
    ///
    /// # Returns
    ///
    /// `(Some(Cow::Owned(s)), true)` for a non-empty evaluated separator, `(None, true)` when the
    /// expression evaluates to `""`, or `(raw_opt, false)` when suspended on an OVC dependency.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if building the expression context fails, entity validation on the
    /// evaluated separator fails, or evaluation fails with a non-suspendable error (or with no
    /// remaining members to suspend against).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property entity validation)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    fn eval_dynamic_separator_ast<'s>(
        &mut self,
        ctx: &SequenceUnparseArgs<'s>,
        ast: &dfdl_core::expr::ExprAst,
        start_m_idx: usize,
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)>
    where
        'a: 's,
    {
        // Switch temporarily into the enclosing sequence's own `dfdl:occursIndex()` scope.
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        self.current_occurs_index = ctx.seq_occurs_index;
        self.in_array_context = ctx.seq_in_array_context;
        // Request full current infoset path only when the compiled AST accesses relative paths.
        let eval_res = {
            let mut expr_ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            dfdl_expression::eval_expr(ast, &mut expr_ctx)
        };
        // Always restore the prior array context before inspecting or propagating `eval_res`.
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        match eval_res {
            Ok(val) => {
                // Coerce scalar result to string before validating entity escapes (e.g., `%NL;`).
                let evaluated = crate::value_into_string(val);
                // Validate DFDL character entities produced by the dynamic expression (DFDL §6.3).
                dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    "separator",
                    &evaluated,
                )?;
                // Normalize empty string to `None` so downstream loops skip separator emission.
                let opt = if evaluated.is_empty() {
                    None
                } else {
                    Some(Cow::Owned(evaluated))
                };
                Ok((opt, true))
            }
            // If an OVC forward reference is not yet ready and at least one member remains, leave
            // `sep_is_evaluated = false` so the separator write site captures the suspension.
            Err(e) if is_suspendable_ovc_error(&e) && start_m_idx < ctx.seq.members.len() => Ok((
                ctx.sep_opt.filter(|s| !s.is_empty()).map(Cow::Borrowed),
                false,
            )),
            Err(e) => Err(e),
        }
    }

    /// Unparses a non-represented member (`inputValueCalc` or zero-representation group),
    /// returning `Ok(true)` if an OVC dependency caused suspension of the remaining sequence tail.
    ///
    /// # Behavior & Suspension Semantics
    ///
    /// Non-represented members emit no physical delimiters or bitstream bytes, so they never
    /// advance `total_element_count` or write sequence separators. However, they may execute
    /// `dfdl:setVariable` / `dfdl:newVariableInstance` statements or unparse child elements whose
    /// expressions reference forward `dfdl:outputValueCalc` values:
    /// - **Non-element members** (nested sequences/choices with no representation): invoke
    ///   `unparse_term`. On a suspendable OVC error, roll back, advance `self.child_cursor` past
    ///   the group's infoset subtree via `skip_term_children`, and capture the tail with
    ///   `parent_child_cursor: start_child_cursor`.
    /// - **Element members** (`dfdl:inputValueCalc` or zero-rep elements): iterate `[c_start..c_end)`
    ///   with 1-based `occursIndex` when array-typed, suspending with `RemainingMemberSlice`
    ///   starting at `idx + 1` and `min_occurs: 0`.
    ///
    /// # Arguments
    ///
    /// * `member` - Context for the current non-represented member.
    /// * `c_start` - Inclusive start index in `parent_elem.children` for matching element nodes.
    /// * `c_end` - Exclusive end index in `parent_elem.children` for matching element nodes.
    /// * `total_element_count` - Running emitted-slot counter forwarded to tail capture.
    /// * `out_segments` - Suspension segment accumulator populated if this member suspends.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if execution suspended and captured the remaining tail into `out_segments`, or
    /// `Ok(false)` if all occurrences completed synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable unparse errors or checkpoint/rollback failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Non-represented members never emit separators)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    fn unparse_non_repr_sequence_member(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        c_start: usize,
        c_end: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Resolve suspension eligibility from precomputed member plan, falling back to schema query.
        let can_suspend = member.member_plan.map_or_else(
            || self.schema.term_can_suspend_refined(member.member_id),
            |mp| mp.can_suspend,
        );
        let children_count = c_end.saturating_sub(c_start);
        // Non-element members (nested model groups or group refs without representation) run
        // via `unparse_term` and advance `child_cursor` across their subtree on suspension.
        if self
            .schema
            .semantic_term(member.member_id)
            .is_some_and(|m| !m.is_element())
        {
            // Snapshot cursor and writer/variable state before running the non-represented group.
            let start_child_cursor = self.child_cursor;
            let cp = self.checkpoint_for_suspension();
            if let Err(err) = self.unparse_term(member.member_id, member.eval_ctx.parent_elem) {
                if can_suspend && is_suspendable_ovc_error(&err) {
                    // Roll back partial variable/writer side effects (`is_sep = false`).
                    self.rollback_for_suspension(&cp, false)?;
                    // Advance `child_cursor` past any children belonging to this suspended group so
                    // speculative tail capture starts cleanly at the next sibling member.
                    self.child_cursor = self.skip_term_children(
                        member.member_id,
                        member.eval_ctx.parent_elem,
                        start_child_cursor,
                    );
                    // Record `parent_child_cursor: start_child_cursor` so replay re-enters the
                    // group at the exact same child offset.
                    self.suspend_ovc_and_capture_tail(
                        member.eval_ctx,
                        TailCaptureOrigin {
                            m_idx: member.m_idx,
                            member_id: member.member_id,
                            writer_cp: cp.writer_cp,
                            pre_sep_cp: None,
                            write_leading_prefix_infix: false,
                            write_only_postfix: false,
                            occurs_index: None,
                            child_elem: None,
                            parent_child_cursor: start_child_cursor,
                            leading_postfix_has_subsequent: member.has_subsequent_output,
                        },
                        OrderedTailContinuation {
                            remaining_member_children: None,
                            remaining_synth: None,
                            remaining_omitted_slots: None,
                        },
                        total_element_count,
                        out_segments,
                    )?;
                    return Ok(true);
                }
                return Err(err);
            }
            return Ok(false);
        }

        // Element member with `dfdl:inputValueCalc` or zero representation: iterate any matching
        // infoset elements in `[c_start..c_end)` with 1-based `occursIndex` when array-typed.
        let is_arr_ivc = children_count > 1 || member.occ_plan.is_some_and(|occ| occ.is_array);
        if let Some(children_slice) = member.eval_ctx.parent_elem.children.get(c_start..c_end) {
            for (idx, child_node) in children_slice.iter().enumerate() {
                let InfosetNode::Element(ref child_elem) = child_node;
                // Save enclosing sequence/array `occursIndex` before binding this occurrence.
                let prev_idx = self.current_occurs_index;
                let prev_arr = self.in_array_context;
                // Bind 1-based `occursIndex` for array IVC items so expressions resolve predicates.
                let occurs_idx = if is_arr_ivc {
                    let oi = idx.saturating_add(1);
                    self.current_occurs_index = oi;
                    self.in_array_context = true;
                    Some(oi)
                } else {
                    None
                };
                // Snapshot before running this element occurrence in case an OVC suspends.
                let cp = self.checkpoint_for_suspension();
                let elem_res =
                    self.unparse_element_with_index(member.member_id, child_elem, occurs_idx);
                // Restore enclosing occursIndex before inspecting errors or moving to next item.
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&cp, false)?;
                        // Resume remaining infoset occurrences at `idx + 1` once this element resolves;
                        // `min_occurs: 0` suppresses trailing default synthesis for IVC arrays.
                        let rem = suspensions::RemainingMemberSlice {
                            member_id: member.member_id,
                            c_start,
                            next_child_idx: idx.saturating_add(1),
                            c_end,
                            is_array: is_arr_ivc,
                            min_occurs: 0,
                            has_subsequent_output: member.has_subsequent_output,
                        };
                        // Clone `child_elem` into the origin so replay unparses this exact node.
                        self.suspend_ovc_and_capture_tail(
                            member.eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                // Rewind writer checkpoint to before this IVC occurrence.
                                writer_cp: cp.writer_cp,
                                // Non-represented elements never emit a preceding separator.
                                pre_sep_cp: None,
                                write_leading_prefix_infix: false,
                                write_only_postfix: false,
                                occurs_index: occurs_idx,
                                child_elem: Some(child_elem.clone()),
                                parent_child_cursor: self.child_cursor,
                                leading_postfix_has_subsequent: member.has_subsequent_output,
                            },
                            OrderedTailContinuation {
                                // Continue remaining `[idx + 1 .. c_end)` IVC occurrences in tail.
                                remaining_member_children: Some(rem),
                                remaining_synth: None,
                                remaining_omitted_slots: None,
                            },
                            total_element_count,
                            out_segments,
                        )?;
                        return Ok(true);
                    }
                    return Err(err);
                }
            }
        }
        Ok(false)
    }

    /// Handles a member with zero matching infoset children (`stopValue`, `parsed`, suppressed
    /// optional empty slots, multi-occurrence default synthesis, or empty-group execution).
    /// Returns `Ok(true)` if suspended and tail capture completed.
    ///
    /// Evaluates absence semantics in the following precedence order:
    /// 1. `stopValue` arrays emit their `dfdl:occursStopValue` sentinel (after recording any
    ///    `minOccurs` validation error).
    /// 2. Non-hidden `parsed` arrays (without OVC) and optional `expression` arrays emit nothing
    ///    when zero infoset occurrences are present.
    /// 3. Optional (`minOccurs == 0`) elements consult `separator_obligation(Absent, ...)` to
    ///    either suppress cleanly or emit omitted positional implicit separator slots.
    /// 4. Multi-occurrence required or hidden elements attempt array synthesis via
    ///    `try_synthesize_absent_member_occurrences`.
    /// 5. Any remaining absent member (e.g., scalar default/nil/OVC element or nested sequence/
    ///    choice group) runs `unparse_term` wrapped in separator framing, rolling back the leading
    ///    separator if zero bits are written and suppression applies.
    ///
    /// # Separator Suppression & Suspension Details
    ///
    /// - Under `TrailingEmpty` and `TrailingEmptyStrict`, an absent optional member only suppresses
    ///   when `!member.has_subsequent_output`; non-trailing absent `Implicit` arrays still emit
    ///   omitted positional separator slots up to `maxOccurs`.
    /// - In the fallback `unparse_term` path, `can_suppress_empty_member` exempts `Expression` and
    ///   `Fixed` elements (required counts) and `is_empty_statement_sequence` groups (which keep a
    ///   positional separator slot under `Never` and non-trailing positions).
    /// - Three distinct suspension origins can occur here: leading dynamic `Prefix`/`Infix`
    ///   separator (`write_leading_prefix_infix: true`), `unparse_term` body (`pre_sep_cp: Some`),
    ///   and trailing dynamic `Postfix` separator (`write_only_postfix: true`).
    ///
    /// # Policy Precedence
    ///
    /// 1. `StopValue`: emits `dfdl:occursStopValue` regardless of `minOccurs`.
    /// 2. `Parsed` (visible, no OVC) & optional `Expression` (visible): emit nothing.
    /// 3. Optional (`minOccurs == 0`) elements: suppress when `separator_obligation` suppresses
    ///    (and trailing under `TrailingEmpty*`), else emit omitted implicit separator slots.
    /// 4. Multi-occurrence / separated implicit arrays: `try_synthesize_absent_member_occurrences`.
    /// 5. Scalar defaults, hidden OVC items, and nested model groups: `unparse_term` + framing.
    ///
    /// # Arguments
    ///
    /// * `member` - Context for the sequence member with zero matching infoset children.
    /// * `total_element_count` - Running emitted-slot counter updated if output or separators emit.
    /// * `out_segments` - Suspension segment accumulator populated on OVC/separator suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if execution suspended and captured the remaining tail into `out_segments`;
    /// `Ok(false)` if the absent member finished synchronously (suppressed or emitted).
    ///
    /// # Errors
    ///
    /// Propagates validation/unparse errors (e.g., missing required element without default,
    /// dynamic separator evaluation error, or `BitWriter` rollback failure).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Defaulting and missing elements)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy` for absent occurrences)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    fn unparse_absent_sequence_member(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Unpack enclosing sequence separator framing before inspecting member absence rules.
        let eval_ctx = member.eval_ctx;
        let sep_opt = eval_ctx.sep_opt;
        let sep_pos = eval_ctx.sep_pos;
        let sep_policy = eval_ctx.seq.separator_policy;

        if let Some(m_term) = self.schema.semantic_term(member.member_id) {
            // Element members apply `occursCountKind` and optional-suppression rules before group fallback.
            if m_term.is_element() {
                let min_occurs = m_term.min_occurs();
                let ock = member
                    .occ_plan
                    .map_or(OccursCountKind::Implicit, |occ| occ.occurs_count_kind);
                let has_ovc = m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                // `stopValue` arrays always terminate with their stop-value sentinel even at 0 items.
                if ock == OccursCountKind::StopValue {
                    // Record soft validation diagnostic if `minOccurs > 0` was violated.
                    if min_occurs > 0 {
                        self.record_min_occurs_validation(m_term, 0);
                    }
                    // Emit `dfdl:occursStopValue` (and its separator framing) as the sole marker.
                    return self.emit_stop_value_if_needed(
                        eval_ctx,
                        member.m_idx,
                        member.member_id,
                        total_element_count,
                        Some(out_segments),
                    );
                }
                // Non-hidden `parsed` arrays without OVC emit zero occurrences and no separators.
                if ock == OccursCountKind::Parsed && !m_term.framing.is_hidden && !has_ovc {
                    // Record validation diagnostic when `minOccurs > 0`, but emit no physical data.
                    if min_occurs > 0 {
                        self.record_min_occurs_validation(m_term, 0);
                    }
                    return Ok(false);
                }
                // Optional non-hidden `expression` arrays (`occursCount` == 0) emit nothing.
                if ock == OccursCountKind::Expression
                    && !m_term.framing.is_hidden
                    && min_occurs == 0
                {
                    return Ok(false);
                }
                // Optional elements (`minOccurs == 0`) with no OVC (or non-hidden) either suppress
                // completely or emit omitted implicit separator slots depending on policy.
                let is_optional_empty_elem =
                    min_occurs == 0 && (!m_term.framing.is_hidden || !has_ovc);
                if is_optional_empty_elem {
                    // Construct absent-occurrence context for `separator_obligation`.
                    let sep_ctx = SeparatorContext {
                        is_required: false,
                        is_trailing: !member.has_subsequent_output,
                        is_non_nil_complex_empty: false,
                    };
                    // Under `TrailingEmpty*`, non-trailing optional absent elements must not suppress
                    // their positional separator slots even if `separator_obligation` alone checked
                    // `Absent`.
                    let suppress = separator_obligation(
                        OccurrenceReprState::Absent,
                        sep_ctx,
                        sep_policy,
                        sep_pos,
                    )
                    .is_suppress()
                        && (!matches!(
                            sep_policy,
                            SeparatorSuppressionPolicy::TrailingEmpty
                                | SeparatorSuppressionPolicy::TrailingEmptyStrict
                        ) || !member.has_subsequent_output);
                    // Only skip `unparse_term` early when separated and suppressed; unseparated
                    // optional elements may still have statements or fallbacks to check.
                    if suppress && sep_opt.is_some() {
                        return Ok(false);
                    }
                    if !suppress {
                        let mut did_susp = false;
                        // Emit `[0..maxOccurs)` positional separators for absent implicit arrays.
                        if self.emit_omitted_implicit_slots(
                            eval_ctx,
                            member.member_id,
                            0,
                            member.has_subsequent_output,
                            total_element_count,
                            Some((member.m_idx, out_segments, &mut did_susp)),
                        )? {
                            return Ok(did_susp);
                        }
                    }
                }
            }
        }

        // Synthesize multi-occurrence defaults/hidden/nil/OVC/complex slots if eligible.
        if let Some(did_susp) =
            self.try_synthesize_absent_member_occurrences(member, total_element_count, out_segments)?
        {
            return Ok(did_susp);
        }

        // Fallback path for scalar absent elements (default/nil/OVC/required error) and nested
        // model groups: emit leading Prefix/Infix separator, run `unparse_term`, and decide
        // whether to suppress or finalize Postfix.
        let can_suspend = member.member_plan.map_or_else(
            || self.schema.term_can_suspend_refined(member.member_id),
            |mp| mp.can_suspend,
        );
        // Save pre-separator cursor and writer checkpoint for rollback or suspension capture.
        let start_child_cursor = self.child_cursor;
        let cp = self.checkpoint_for_suspension();
        let pre_sep_cp = cp.writer_cp;
        if let Some(sep) = sep_opt {
            // Prefix always precedes an occurrence; Infix only precedes occurrences after the 1st.
            if sep_pos == SeparatorPosition::Prefix
                || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
            {
                // Skip once if tail replay already resolved this leading separator in `seg0`.
                let skipped = if self.skip_next_leading_sep {
                    self.skip_next_leading_sep = false;
                    None
                } else {
                    self.write_sequence_separator(eval_ctx, sep).err()
                };
                if let Some(err) = skipped {
                    // Dynamic separator expression depended on an unresolved forward OVC value.
                    if member.sep_is_dyn && is_suspendable_ovc_error(&err) {
                        // Roll back any partial separator bytes/variables (`is_sep = true`).
                        self.rollback_for_suspension(&cp, true)?;
                        // Defer only the leading separator; the tail replays this member body next.
                        self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                // Point writer checkpoint before the rolled-back separator.
                                writer_cp: pre_sep_cp,
                                pre_sep_cp: None,
                                // Deferred segment writes only the Prefix/Infix separator; tail runs member.
                                write_leading_prefix_infix: true,
                                write_only_postfix: false,
                                occurs_index: None,
                                child_elem: None,
                                // Tail resumes this absent/group member at `start_child_cursor`.
                                parent_child_cursor: start_child_cursor,
                                leading_postfix_has_subsequent: member.has_subsequent_output,
                            },
                            OrderedTailContinuation {
                                // No intra-member slice exists when `children_count == 0`.
                                remaining_member_children: None,
                                remaining_synth: None,
                                remaining_omitted_slots: None,
                            },
                            total_element_count,
                            out_segments,
                        )?;
                        return Ok(true);
                    }
                    return Err(err);
                }
            }
        }
        // Snapshot post-separator bit position to measure how many bits `unparse_term` writes.
        let writer_cp = self.writer.checkpoint();
        let start_pos = writer_cp.bit_position.0;
        let term_res = self.unparse_term(member.member_id, eval_ctx.parent_elem);
        if let Err(err) = term_res {
            if can_suspend && is_suspendable_ovc_error(&err) {
                // Roll back tentative leading separator and partial term side effects (`is_sep = false`).
                self.rollback_for_suspension(&cp, false)?;
                let is_non_elem = self
                    .schema
                    .semantic_term(member.member_id)
                    .is_some_and(|t| !t.is_element());
                if is_non_elem {
                    // Skip any children belonging to the suspended nested group before capturing tail.
                    self.child_cursor = self.skip_term_children(
                        member.member_id,
                        eval_ctx.parent_elem,
                        start_child_cursor,
                    );
                }
                // Pass `pre_sep_cp` so suspension replay can suppress the separator on 0-bit output.
                self.suspend_ovc_and_capture_tail(
                    eval_ctx,
                    TailCaptureOrigin {
                        m_idx: member.m_idx,
                        member_id: member.member_id,
                        // Rewind writer to post-separator checkpoint when deferred term resolves.
                        writer_cp,
                        // Allow replay to roll back the leading separator if 0 bits are emitted.
                        pre_sep_cp: Some(pre_sep_cp),
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: None,
                        child_elem: None,
                        // Replay re-enters the suspended term at `start_child_cursor`.
                        parent_child_cursor: start_child_cursor,
                        leading_postfix_has_subsequent: member.has_subsequent_output,
                    },
                    OrderedTailContinuation {
                        remaining_member_children: None,
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                )?;
                return Ok(true);
            }
            return Err(err);
        }

        // Check whether zero bits were emitted and the absent member is eligible for separator
        // suppression; bare statement-only sequences keep their slot unless otherwise suppressed.
        let bits_written = self.writer.position().0.saturating_sub(start_pos);
        let can_suppress_empty_member = match self.schema.semantic_term(member.member_id) {
            Some(m_term) if m_term.is_element() => {
                // `Expression` and `Fixed` occurrences are required counts and never suppress.
                member.occ_plan.or_else(|| m_term.occurrence()).map_or(
                    m_term.min_occurs() == 0,
                    |occ| {
                        // Only optional (`min_occurs == 0`) non-Expression/non-Fixed elements suppress.
                        occ.min_occurs == 0
                            && !matches!(
                                occ.occurs_count_kind,
                                OccursCountKind::Expression | OccursCountKind::Fixed
                            )
                    },
                )
            }
            // Empty statement sequences (`xs:sequence` holding only assertions/setVariable) keep
            // their positional separator slot per DFDL empty-group rules unless non-statement.
            _ => !member.member_plan.is_some_and(|mp| mp.is_empty_statement_sequence),
        };
        let suppress_empty_member = sep_opt.is_some()
            && bits_written == 0
            && can_suppress_empty_member
            && separator_obligation(
                OccurrenceReprState::Absent,
                SeparatorContext {
                    is_required: false,
                    is_trailing: !member.has_subsequent_output,
                    is_non_nil_complex_empty: false,
                },
                sep_policy,
                sep_pos,
            )
            .is_suppress()
            && (!matches!(
                sep_policy,
                SeparatorSuppressionPolicy::TrailingEmpty
                    | SeparatorSuppressionPolicy::TrailingEmptyStrict
            ) || !member.has_subsequent_output);
        if suppress_empty_member {
            // Rewind any Prefix/Infix separator written optimistically before `unparse_term`.
            self.writer.rollback(pre_sep_cp)?;
            return Ok(false);
        }
        // Emit trailing Postfix separator when applicable, suspending if dynamic evaluation needs OVC.
        if let Some(sep) = sep_opt {
            if sep_pos == SeparatorPosition::Postfix {
                let post_cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                    if member.sep_is_dyn && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&post_cp, true)?;
                        // Member body is committed; defer only the trailing Postfix separator.
                        self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                writer_cp: post_cp.writer_cp,
                                pre_sep_cp: None,
                                write_leading_prefix_infix: false,
                                write_only_postfix: true,
                                occurs_index: None,
                                child_elem: None,
                                parent_child_cursor: self.child_cursor,
                                leading_postfix_has_subsequent: member.has_subsequent_output,
                            },
                            OrderedTailContinuation {
                                remaining_member_children: None,
                                remaining_synth: None,
                                remaining_omitted_slots: None,
                            },
                            total_element_count,
                            out_segments,
                        )?;
                        return Ok(true);
                    }
                    return Err(err);
                }
            }
        }
        // Count this absent member as an emitted separated slot so subsequent Infix items separate.
        *total_element_count = total_element_count.saturating_add(1);
        Ok(false)
    }

    /// Synthesizes multi-occurrence absent defaults/hidden/nil/OVC/complex arrays so per-occurrence
    /// separators are emitted between every synthesized slot (§14.2, §16).
    ///
    /// # Eligibility Rules & Precedence
    ///
    /// - Returns `Ok(None)` immediately for non-element members, terms without an `OccurrencePlan`,
    ///   or non-hidden `Parsed` / `Expression` occurrences (which never synthesize absent defaults).
    /// - **Hidden members (`dfdl:hiddenGroupRef`)**: materialize `min_occurs.max(1)` when
    ///   `HAS_OUTPUT_VALUE_CALC` is present, or `min_occurs` otherwise, provided either `target_cnt > 1`
    ///   or `target_cnt == 1` for a separated `Implicit` array (so omitted slots up to `maxOccurs`
    ///   still emit afterward). Hidden simple elements lacking OVC, nil, or default/fixed raise a
    ///   fatal unparse error.
    /// - **Visible members**: qualify when `min_occurs > 1` or (`min_occurs == 1` for a separated
    ///   `Implicit` array), selecting `ElementState` in DFDL §9.4.2 order: OVC -> `Nil` -> default/fixed
    ///   -> empty complex element (`None`).
    /// - After `emit_missing_element_occurrences` finishes `[0..synth_count)`, invokes
    ///   `emit_omitted_implicit_slots` starting at `synth_count` to emit any remaining positional
    ///   separators up to `maxOccurs`.
    ///
    /// # Why Single-Element Separated Implicit Arrays Enter Here
    ///
    /// Even when `minOccurs == 1` (or `target_cnt == 1` for hidden OVC), a separated
    /// `occursCountKind="implicit"` array may have `maxOccurs > 1`. Entering synthesis emits the
    /// single required occurrence first (`synth_count == 1`) and then hands off to
    /// `emit_omitted_implicit_slots` for `[1..maxOccurs)`.
    ///
    /// # Arguments
    ///
    /// * `member` - Context for the absent sequence member being evaluated.
    /// * `total_element_count` - Running separated-slot counter updated by synthesized items and
    ///   omitted slots.
    /// * `out_segments` - Suspension segment accumulator forwarded to synthesis and omitted-slot
    ///   helpers.
    ///
    /// # Returns
    ///
    /// `Ok(None)` when this member does not qualify for multi-occurrence synthesis (handing off to
    /// the scalar/group fallback in `unparse_absent_sequence_member`), `Ok(Some(true))` if
    /// synthesis or omitted-slot emission suspended and captured the tail, or `Ok(Some(false))` if
    /// all synthesized occurrences and omitted slots completed synchronously.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a required hidden simple element has neither an
    /// `outputValueCalc`, nil-default, nor default/fixed value; propagates synthesis or
    /// omitted-slot errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default value synthesis)
    /// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators across array occurrences)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Occurrences and arrays)
    fn try_synthesize_absent_member_occurrences(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<Option<bool>> {
        let eval_ctx = member.eval_ctx;
        let sep_opt = eval_ctx.sep_opt;
        // Only element terms with an occurrence plan participate in multi-occurrence synthesis.
        let Some(m_term) = self.schema.semantic_term(member.member_id) else {
            return Ok(None);
        };
        // Prefer the precomputed `OccurrencePlan` from `OrderedMemberCtx`, falling back to `m_term`.
        let Some(occ) = member.occ_plan.or_else(|| m_term.occurrence()) else {
            return Ok(None);
        };
        let ock = occ.occurs_count_kind;
        // Non-hidden `parsed` and `expression` members never synthesize absent occurrences here.
        if !m_term.framing.is_hidden
            && matches!(ock, OccursCountKind::Parsed | OccursCountKind::Expression)
        {
            return Ok(None);
        }
        // Extract lower bound, array flag, default synthesis strategy, and OVC marker.
        let min_occurs = occ.min_occurs;
        let is_arr = occ.is_array;
        let eff_def = m_term.effective_default_value();
        let default_synth = occ.default_synthesis;
        let has_ovc = m_term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
        // Determine synthesis count, hidden flag, and ElementState according to DFDL §9.4.2
        // precedence (OVC > nil-default > default/fixed value > empty complex element).
        let synth_spec = if m_term.framing.is_hidden {
            // Hidden OVC elements always materialize at least 1 occurrence so the calculation runs.
            let target_cnt = if has_ovc { min_occurs.max(1) } else { min_occurs };
            // Enter synthesis for multi-occurrence hidden items, or 1-occurrence implicit arrays
            // in separated sequences so omitted slots up to `maxOccurs` are emitted afterward.
            if target_cnt > 1
                || (target_cnt == 1
                    && is_arr
                    && ock == OccursCountKind::Implicit
                    && sep_opt.is_some())
            {
                // Prefer default value if provided alongside OVC; otherwise mark `NoValue` so OVC runs.
                let state = if has_ovc {
                    eff_def
                        .map(|dv| ElementState::Value(dv.clone()))
                        .or(Some(ElementState::NoValue))
                } else if default_synth == DefaultSynthesisKind::Nil
                    || (m_term.is_nillable() && occ.use_nil_for_default)
                {
                    // Synthesize `xsi:nil="true"` when `dfdl:useNilForDefault="yes"`.
                    Some(ElementState::Nil)
                } else {
                    // Synthesize scalar default/fixed value, or `None` for hidden complex groups.
                    eff_def.map(|dv| ElementState::Value(dv.clone()))
                };
                Some((target_cnt, is_arr, true, state))
            } else {
                None
            }
        } else if min_occurs > 1
            || (min_occurs == 1
                && is_arr
                && ock == OccursCountKind::Implicit
                && sep_opt.is_some())
        {
            // Visible required multi-occurrence (or 1-element separated implicit array) synthesis.
            if has_ovc {
                // Seed with default if present; otherwise `NoValue` triggers OVC expression eval.
                let state = eff_def
                    .map(|dv| ElementState::Value(dv.clone()))
                    .or(Some(ElementState::NoValue));
                Some((min_occurs, is_arr, false, state))
            } else if default_synth == DefaultSynthesisKind::Nil
                || (m_term.is_nillable() && occ.use_nil_for_default)
            {
                // Synthesize nilled occurrence per `dfdl:useNilForDefault`.
                Some((min_occurs, is_arr, false, Some(ElementState::Nil)))
            } else if let Some(dv) = eff_def {
                // Synthesize literal/evaluated default or fixed value.
                Some((min_occurs, is_arr, false, Some(ElementState::Value(dv.clone()))))
            } else if self.element_can_default_complex(m_term) {
                // Complex elements with all-defaultable/optional children synthesize with `None`.
                Some((min_occurs, is_arr, false, None))
            } else {
                // No default mechanism available: hand off to fallback error/group path.
                None
            }
        } else {
            // Single scalar required element (`min_occurs == 1 && !is_arr`) uses `unparse_term`.
            None
        };

        let Some((synth_count, synth_is_array, synth_hidden, synth_state_opt)) = synth_spec else {
            return Ok(None);
        };
        // Hidden simple elements must supply a default/fixed/nil/OVC value; otherwise unparsing fails.
        if synth_hidden && synth_state_opt.is_none() && m_term.simple_type().is_some() {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Required hidden simple element '{}' has no value and no default",
                    m_term.name.local_name
                ),
            ));
        }
        // Emit synthesized occurrences `[0..synth_count)`; stop immediately if an item suspended.
        // Passing `MissingSynthSuspCtx::Ordered` lets `emit_missing_element_occurrences` capture
        // both the remaining `[occ + 1..synth_count)` synthesis range and the rest of the sequence.
        if self.emit_missing_element_occurrences(
            eval_ctx,
            MissingOccurrenceRequest {
                member_id: member.member_id,
                elem_name: &m_term.name,
                // Absent member starts synthesizing from 0-based occurrence index 0.
                start_occ: 0,
                // Synthesize up to `synth_count` exclusive.
                end_occ: synth_count,
                is_array: synth_is_array,
                is_hidden: synth_hidden,
                synth_state_opt,
            },
            total_element_count,
            Some(MissingSynthSuspCtx::Ordered {
                eval_args: eval_ctx,
                m_idx: member.m_idx,
                has_subsequent_output: member.has_subsequent_output,
                out_segs: out_segments,
            }),
        )? {
            return Ok(Some(true));
        }
        // Emit any remaining omitted implicit positional separator slots `[synth_count..maxOccurs)`.
        // `did_susp` is set to `true` if a dynamic separator expression suspended mid-slot-loop.
        let mut did_susp = false;
        let _ = self.emit_omitted_implicit_slots(
            eval_ctx,
            member.member_id,
            synth_count,
            member.has_subsequent_output,
            total_element_count,
            Some((member.m_idx, out_segments, &mut did_susp)),
        )?;
        Ok(Some(did_susp))
    }

    /// Validates `minOccurs`/`maxOccurs` bounds and missing-required-element conditions when
    /// one or more infoset children are present for `member_id`.
    ///
    /// For `Parsed` and `StopValue` occurrence kinds, out-of-bounds counts are recorded as
    /// recoverable validation errors (when `validation_mode != Off`) rather than fatal unparse
    /// errors. For `Expression`, bounds are likewise recorded as validation errors. For `Fixed`
    /// and `Implicit`, exceeding `maxOccurs` or falling below `minOccurs` without default/nil/
    /// complex/OVC synthesis capability raises a fatal `DFDLErrorKind::Unparse`.
    ///
    /// # Bounds Policy Matrix
    ///
    /// - **`Parsed` / `StopValue`**: always delegate to `record_bounds_validation` (soft validation
    ///   diagnostics only when `validation_mode != Off`).
    /// - **`Expression`**: delegates to `record_bounds_validation`; never raises a fatal unparse
    ///   bounds error here.
    /// - **`Fixed` / `Implicit`**: `children_count > maxOccurs` raises a fatal `DFDLErrorKind::Unparse`
    ///   immediately; `children_count < minOccurs` is permitted if a synthesis path exists
    ///   (default/fixed value, nil default, defaultable complex type, or OVC), and otherwise fails
    ///   with a Daffodil-aligned diagnostic referencing the unexpected element at `self.child_cursor`
    ///   or premature parent end.
    ///
    /// # Arguments
    ///
    /// * `member_id` - Schema `NodeId` of the sequence member element.
    /// * `parent_elem` - Enclosing complex infoset element used in diagnostic messages and
    ///   unexpected-element lookup at `self.child_cursor`.
    /// * `children_count` - Number of contiguous matching infoset occurrences found (`>= 1`).
    ///
    /// # Returns
    ///
    /// `Ok(())` when bounds are satisfied or errors are recorded as validation diagnostics.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if `children_count` exceeds `maxOccurs` (non-`Expression`/
    /// non-`Parsed`/non-`StopValue`) or falls short of `minOccurs` with no synthesis fallback.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Required missing elements)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` and `minOccurs`/`maxOccurs` enforcement)
    fn validate_present_element_bounds(
        &mut self,
        member_id: NodeId,
        parent_elem: &InfosetElement,
        children_count: usize,
    ) -> DFDLResult<()> {
        // Non-element or missing semantic terms have no XSD `minOccurs`/`maxOccurs` facets.
        let Some(member_term) = self.schema.semantic_term(member_id) else {
            return Ok(());
        };
        let Some(occ) = member_term.occurrence() else {
            return Ok(());
        };
        let ock = occ.occurs_count_kind;
        // `Parsed` and `StopValue` arrays validate bounds softly against validation mode only.
        if matches!(ock, OccursCountKind::Parsed | OccursCountKind::StopValue) {
            self.record_bounds_validation(member_term, children_count);
            return Ok(());
        }
        let min_occurs = occ.min_occurs;
        let is_expr_ock = ock == OccursCountKind::Expression;
        if is_expr_ock {
            // `Expression` occurrences are governed by `dfdl:occursCount`; check XSD facets softly.
            self.record_bounds_validation(member_term, children_count);
        } else if let Some(max) = occ.max_occurs {
            // Static `Fixed`/`Implicit` upper bound check: excess infoset items are an unparse error.
            if children_count > max {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Expected array end event for '{}' (or expected element end for '{}'), received element start event for '{}' (found {} occurrences exceeding maxOccurs {})",
                        member_term.name.local_name,
                        parent_elem.name.clark_notation(),
                        member_term.name.clark_notation(),
                        children_count,
                        max
                    ),
                ));
            }
        }
        // Lower bound check: fail only when `children_count < min_occurs` and no synthesis path exists.
        // When any synthesis path is available (`eff_def`, nil default, complex default, or OVC),
        // `synthesize_trailing_missing_occurrences` will materialize `[children_count..min_occurs)`.
        let eff_def = member_term.effective_default_value();
        let can_use_nil_default = occ.default_synthesis == DefaultSynthesisKind::Nil;
        let can_def_complex = self.element_can_default_complex(member_term);
        let has_ovc = member_term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
        // Only fail when `Implicit`/`Fixed` has too few items and no synthesis fallback applies.
        if !is_expr_ock
            && children_count < min_occurs
            && eff_def.is_none()
            && !can_use_nil_default
            && !can_def_complex
            && !has_ovc
        {
            // Inspect next unconsumed infoset node at `child_cursor` to distinguish an out-of-order
            // sibling element from premature parent/array termination.
            let unexp = parent_elem.children.get(self.child_cursor).map(|node| match node {
                InfosetNode::Element(e) => e.name.clark_notation(),
            });
            let needed = min_occurs.saturating_sub(children_count);
            // Format Daffodil-compatible diagnostic distinguishing unexpected sibling vs early end.
            let msg = if let Some(found) = unexp {
                alloc::format!(
                    "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                    member_term.name.clark_notation(),
                    needed,
                    found
                )
            } else {
                alloc::format!(
                    "Unparse Error: Expected element start event '{}' (Expected {} additional), received array end event / received element end event for '{}' (but found {} occurrences, at least {} required)",
                    member_term.name.clark_notation(),
                    needed,
                    parent_elem.name.clark_notation(),
                    children_count,
                    min_occurs
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        }
        Ok(())
    }

    /// Records a validation error when `validation_mode` is enabled and `count < term.min_occurs()`.
    ///
    /// Uses bounded `dfdl_core::util::try_push` so excessive validation diagnostics never cause an
    /// unbounded memory allocation in `no_std` / capped error buffers.
    ///
    /// # Arguments
    ///
    /// * `term` - Element term whose `minOccurs` constraint is checked.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`minOccurs` validation)
    #[inline]
    fn record_min_occurs_validation(&mut self, term: &SemanticTerm, count: usize) {
        let min_occurs = term.min_occurs();
        // Only emit diagnostics when validation is active (`Limited` or `Full`).
        if self.validation_mode != dfdl_core::kernel::ValidationMode::Off && count < min_occurs {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                term.name.local_name, count, min_occurs
            );
            // Ignore push overflow if validation diagnostic capacity is saturated.
            let _ = dfdl_core::util::try_push(
                &mut self.validation_errors,
                DFDLError::new(DFDLErrorKind::Validation, &msg),
            );
        }
    }

    /// Records validation errors when `validation_mode` is enabled and `count` violates
    /// `term.min_occurs()` or `term.max_occurs()`.
    ///
    /// Checks `minOccurs` first via `record_min_occurs_validation`, then checks `maxOccurs` when
    /// the element is bounded (`Some(max)`). Errors are appended non-fatally to `self.validation_errors`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element term whose `minOccurs` and `maxOccurs` facets are checked.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`minOccurs`/`maxOccurs` validation)
    #[inline]
    fn record_bounds_validation(&mut self, term: &SemanticTerm, count: usize) {
        // Skip both lower- and upper-bound checks immediately when validation is turned off.
        if self.validation_mode == dfdl_core::kernel::ValidationMode::Off {
            return;
        }
        self.record_min_occurs_validation(term, count);
        // Unbounded elements (`max_occurs() == None`) have no upper-bound validation constraint.
        if let Some(max) = term.max_occurs() {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    term.name.local_name, count, max
                );
                // Ignore push overflow if validation diagnostic capacity is saturated.
                let _ = dfdl_core::util::try_push(
                    &mut self.validation_errors,
                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                );
            }
        }
    }

    /// Returns the current infoset path used as the base anchor when creating `SuspendedOvc` records.
    ///
    /// # Returns
    ///
    /// An `InfosetPath` representing the active stack of element names and occurrence indices
    /// from the document root down to the enclosing parent element.
    ///
    /// # Errors
    ///
    /// Propagates path-construction errors from `try_current_infoset_path` (e.g., allocation or
    /// depth limits).
    pub(super) fn current_ovc_base_path(&self) -> DFDLResult<dfdl_core::types::InfosetPath> {
        self.try_current_infoset_path()
    }

    /// Unparses a contiguous slice of infoset occurrences `[next_child_idx..c_end)` for one member,
    /// suspending cleanly on forward-referencing infoset-present `dfdl:outputValueCalc` elements.
    ///
    /// For each occurrence in `slice_info`:
    /// - Sets 1-based `dfdl:occursIndex()` (`Some(idx + 1)`) when `is_array` is true.
    /// - Dispatches non-represented (`inputValueCalc` or zero-representation) children without
    ///   emitting separators.
    /// - Evaluates pre-unparse separator suppression for optional empty occurrences (`suppress_sep`),
    ///   running suppressed side effects (`setVariable`/`newVariableInstance`) if suppressed.
    /// - Emits leading `Prefix`/`Infix` separators, unparses the element, checks post-unparse
    ///   `separator_obligation` (rolling back `pre_sep_cp` if 0 bits were emitted and suppression
    ///   applies), and emits trailing `Postfix` separators.
    /// - After all present infoset children complete synchronously, invokes
    ///   `synthesize_trailing_missing_occurrences` for any remaining `minOccurs` defaults, omitted
    ///   implicit slots, or `stopValue` sentinel.
    ///
    /// # Separator Lifecycle & Suspension Invariants
    ///
    /// - **Two-phase suppression**: Statically empty optional occurrences (`suppress_sep == true`)
    ///   skip leading separator and framing completely, running only `run_suppressed_member_child_side_effects`.
    ///   Non-statically-empty optional occurrences that unparse to `0` physical bits (`bits_written == 0`)
    ///   roll back their tentative leading separator to `pre_sep_cp` if `separator_obligation` suppresses.
    /// - **Element vs. leading-separator suspension**: When `unparse_element_with_index` suspends,
    ///   `TailCaptureOrigin` records `pre_sep_cp: Some(pre_sep_cp)` and `child_elem: Some(...)`, with
    ///   `RemainingMemberSlice::next_child_idx = idx + 1`. When a dynamic `Prefix`/`Infix` separator
    ///   suspends instead, `write_member_child_leading_sep` sets `write_leading_prefix_infix: true`
    ///   and keeps `next_child_idx = idx` so the tail executes the element itself.
    /// - **Trailing Lookahead**: `is_trailing_slot` combines sequence-level lookahead
    ///   (`has_subsequent_output`), `stopValue` trailing sentinel presence (`is_stop_value`), and
    ///   intra-array lookahead (`rest_empty`) so only truly trailing empty slots suppress under
    ///   `TrailingEmpty` and `TrailingEmptyStrict`.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Enclosing sequence arguments including resolved separator and `occursIndex`.
    /// * `slice_info` - Contiguous range `[c_start..c_end)` and resume offset `next_child_idx` in
    ///   `eval_ctx.parent_elem.children`.
    /// * `m_idx` - 0-based index of the owning member in `eval_ctx.seq.members`.
    /// * `total_element_count` - Running count of separated slots already emitted in this sequence.
    /// * `out_segments` - Suspension segment accumulator populated if any occurrence or separator
    ///   suspends and captures the sequence tail.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all occurrences (and any trailing synthesis/omitted/stop-value items) finish
    /// synchronously or the remaining tail is captured into `out_segments`.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable unparse errors, writer failures, or rollback errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separatorPosition`)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`dfdl:separatorSuppressionPolicy`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn unparse_sequence_member_children(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        slice_info: suspensions::RemainingMemberSlice,
        m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        // Unpack slice bounds and sequence-level separator policy once before iterating occurrences.
        let sep_opt = eval_ctx.sep_opt;
        let sep_pos = eval_ctx.sep_pos;
        let sep_policy = eval_ctx.seq.separator_policy;
        let member_id = slice_info.member_id;
        let c_start = slice_info.c_start;
        let c_end = slice_info.c_end;
        let is_array = slice_info.is_array;
        let min_occurs = slice_info.min_occurs;
        let has_subsequent_output = slice_info.has_subsequent_output;
        // Total number of present infoset elements matched for this member.
        let children_count = c_end.saturating_sub(c_start);
        // Dynamic separators require suspension checkpoints around every separator write site.
        let sep_is_dyn = matches!(eval_ctx.seq.separator, DelimiterKind::Dynamic);
        // Query refined suspension analysis to skip checkpoint overhead on non-suspending terms.
        let can_suspend = self.schema.term_can_suspend_refined(member_id);
        let occ_plan = self.schema.occurrence_plan(member_id);
        // Default `occursCountKind` to `Implicit` if no compiled `OccurrencePlan` is present.
        let ock = occ_plan.map_or(OccursCountKind::Implicit, |occ| occ.occurs_count_kind);
        let is_stop_value = ock == OccursCountKind::StopValue;
        // A `stopValue` sentinel always emits trailing content after the last element occurrence,
        // preventing occurrences in this array from being treated as trailing-empty.
        let has_following_output_or_stop = has_subsequent_output || is_stop_value;
        // `Expression` and `Fixed` counts are required slots and cannot be suppressed as empty.
        let ock_is_expr_or_fixed =
            matches!(ock, OccursCountKind::Expression | OccursCountKind::Fixed);
        // Identify elements without physical representation (`inputValueCalc` or zero-repr) so the
        // loop delegates directly to `unparse_member_child_non_repr`.
        let is_non_repr_ivc = self.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || (m.is_element() && !self.schema.term_has_representation(member_id))
        });

        // Borrow the contiguous element range `[c_start..c_end)` from `parent_elem.children`.
        if let Some(children_slice) = eval_ctx.parent_elem.children.get(c_start..c_end) {
            // Skip occurrences already emitted prior to an intra-array suspension.
            for (idx, child_node) in children_slice
                .iter()
                .enumerate()
                .skip(slice_info.next_child_idx)
            {
                let InfosetNode::Element(ref child_elem) = child_node;
                let prev_idx = self.current_occurs_index;
                let prev_arr = self.in_array_context;
                // Establish 1-based `dfdl:occursIndex()` for array occurrences; scalars inherit
                // their enclosing sequence context untouched.
                let occurs_idx = if is_array {
                    let oi = idx.saturating_add(1);
                    self.current_occurs_index = oi;
                    self.in_array_context = true;
                    Some(oi)
                } else {
                    None
                };
                // Package per-occurrence state for non-rep, suppression, leading-sep, and postfix helpers.
                let child_ctx = ChildOccCtx {
                    eval_ctx,
                    slice_info,
                    m_idx,
                    idx,
                    occurs_idx,
                    // Seeded with member-level lookahead; refined below with intra-array `rest_empty`.
                    child_has_subsequent: has_subsequent_output,
                    sep_is_dyn,
                    can_suspend,
                    prev_idx,
                    prev_arr,
                };
                // Non-represented elements never write separators or increment `total_element_count`.
                if is_non_repr_ivc {
                    let suspended = self.unparse_member_child_non_repr(
                        &child_ctx,
                        child_elem,
                        total_element_count,
                        out_segments,
                    )?;
                    if suspended {
                        return Ok(());
                    }
                    continue;
                }

                // Required slots (`Expression`/`Fixed`, or within `minOccurs`) cannot suppress their
                // separator under `AnyEmpty` or `TrailingEmpty*` (except postfix non-nil complex).
                let is_required = ock_is_expr_or_fixed
                    || if is_array { idx < min_occurs } else { min_occurs >= 1 };
                // Look ahead within the remaining elements of this same array to decide trailingness.
                let rest_empty = children_slice.get(idx.saturating_add(1)..).is_none_or(|rem| {
                    rem.iter().all(|node| match node {
                        InfosetNode::Element(ref c) => self.is_empty_infoset_element(c, member_id),
                    })
                });
                // Current slot is trailing iff neither subsequent siblings nor later items emit data.
                let is_trailing_slot = !has_following_output_or_stop && rest_empty;
                // Pre-check suppression when an optional infoset node is statically known empty so
                // neither separator nor element framing is written before side effects run.
                let suppress_sep = if sep_opt.is_some() && !is_required {
                    if self.is_empty_infoset_element(child_elem, member_id) {
                        // Treat statically empty optional infoset nodes as `RepresentedEmpty` upfront.
                        let pre_ctx = SeparatorContext {
                            is_required: false,
                            is_trailing: is_trailing_slot,
                            is_non_nil_complex_empty: false,
                        };
                        separator_obligation(
                            OccurrenceReprState::RepresentedEmpty,
                            pre_ctx,
                            sep_policy,
                            sep_pos,
                        )
                        .is_suppress()
                    } else {
                        false
                    }
                } else {
                    false
                };
                // Refine `child_has_subsequent` with intra-array lookahead so suspended postfix
                // separators know whether later occurrences in this array emit non-empty bits.
                let child_ctx = ChildOccCtx {
                    child_has_subsequent: has_subsequent_output || !rest_empty,
                    ..child_ctx
                };
                if suppress_sep {
                    // Run assertions/variable statements even when separator and content suppress.
                    let suspended = self.run_suppressed_member_child_side_effects(
                        &child_ctx,
                        child_elem,
                        total_element_count,
                        out_segments,
                    )?;
                    if suspended {
                        return Ok(());
                    }
                    continue;
                }

                // Capture checkpoint before any leading Prefix/Infix separator so both suspension
                // and post-unparse zero-bit suppression can rewind cleanly.
                let cp = self.checkpoint_for_suspension();
                let pre_sep_cp = cp.writer_cp;
                if let Some(sep) = sep_opt {
                    // Emit leading separator for `Prefix` always, or `Infix` after at least one slot.
                    if (sep_pos == SeparatorPosition::Prefix
                        || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0))
                        && self.write_member_child_leading_sep(
                            &child_ctx,
                            sep,
                            &cp,
                            total_element_count,
                            out_segments,
                        )?
                    {
                        return Ok(());
                    }
                }
                // Snapshot post-separator position to measure physical bits emitted by this element.
                let writer_cp = self.writer.checkpoint();
                let start_pos = writer_cp.bit_position.0;
                let elem_res = self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                // Always restore parent occursIndex immediately after element unparsing.
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        // Roll back writer/variable mutations while keeping `pre_sep_cp` for replay.
                        self.rollback_for_suspension(&cp, false)?;
                        // Remaining slice starts at `idx + 1`; occurrence `idx` is carried in `origin`.
                        let rem = suspensions::RemainingMemberSlice {
                            next_child_idx: idx.saturating_add(1),
                            ..slice_info
                        };
                        return self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx,
                                member_id,
                                // Rewind writer to post-separator checkpoint when element resolves.
                                writer_cp,
                                // Preserve pre-separator checkpoint to roll back if element writes 0 bits.
                                pre_sep_cp: Some(pre_sep_cp),
                                write_leading_prefix_infix: false,
                                write_only_postfix: false,
                                occurs_index: occurs_idx,
                                child_elem: Some(child_elem.clone()),
                                // Element occurrences do not advance parent `child_cursor` directly.
                                parent_child_cursor: 0,
                                leading_postfix_has_subsequent: child_ctx.child_has_subsequent,
                            },
                            OrderedTailContinuation {
                                remaining_member_children: Some(rem),
                                remaining_synth: None,
                                remaining_omitted_slots: None,
                            },
                            total_element_count,
                            out_segments,
                        );
                    }
                    return Err(err);
                }

                // Evaluate post-unparse separator obligation using actual bits written into `writer`.
                let bits_written = self.writer.position().0.saturating_sub(start_pos);
                let repr_state = if bits_written > 0 {
                    OccurrenceReprState::RepresentedNonEmpty
                } else {
                    OccurrenceReprState::RepresentedEmpty
                };
                if let Some(sep) = sep_opt {
                    // Check `is_non_nil_complex_empty` so `AnyEmpty` + `Postfix` suppresses trailing
                    // separators on empty non-nil complex elements even when `is_required` is true.
                    let post_ctx = SeparatorContext {
                        is_required,
                        is_trailing: is_trailing_slot,
                        // Only query `is_non_nil_complex_element` when `bits_written == 0` to avoid
                        // extra schema/infoset checks on non-empty occurrences.
                        is_non_nil_complex_empty: bits_written == 0
                            && self.is_non_nil_complex_element(child_elem, member_id),
                    };
                    // Prefix/Infix separators were written speculatively; roll back if suppressed.
                    if matches!(sep_pos, SeparatorPosition::Prefix | SeparatorPosition::Infix)
                        && separator_obligation(repr_state, post_ctx, sep_policy, sep_pos)
                            .is_suppress()
                    {
                        // Element produced 0 bits and policy suppresses its leading separator.
                        self.writer.rollback(pre_sep_cp)?;
                        // Skip `*total_element_count += 1` so subsequent Infix items do not emit
                        // an extra separator for this suppressed empty occurrence.
                        continue;
                    }
                    // Postfix separators are emitted only after confirming non-suppression.
                    if sep_pos == SeparatorPosition::Postfix
                        && !separator_obligation(
                            repr_state,
                            post_ctx,
                            sep_policy,
                            SeparatorPosition::Postfix,
                        )
                        .is_suppress()
                        && self.write_member_child_postfix_sep(
                            &child_ctx,
                            sep,
                            total_element_count,
                            out_segments,
                        )?
                    {
                        // Postfix separator evaluation suspended and captured the remaining tail.
                        return Ok(());
                    }
                }
                // Count this occurrence as emitted so subsequent Infix items receive separators.
                *total_element_count = total_element_count.saturating_add(1);
            }

            // All present occurrences completed without suspension; synthesize any trailing missing
            // `minOccurs` items, omitted implicit slots, and/or `stopValue` sentinel.
            // `member_plan` is `None` here because trailing synthesis only needs `occ_plan` and
            // `has_subsequent_output` from the owning member.
            let trailing = OrderedMemberCtx {
                eval_ctx,
                m_idx,
                member_id,
                member_plan: None,
                occ_plan,
                has_subsequent_output,
                sep_is_dyn,
            };
            self.synthesize_trailing_missing_occurrences(
                &trailing,
                children_count,
                min_occurs,
                is_array,
                total_element_count,
                out_segments,
            )?;
        }
        Ok(())
    }

    /// Unparses one non-represented element occurrence (`inputValueCalc` or zero representation)
    /// inside `unparse_sequence_member_children`, capturing a tail suspension on OVC dependency.
    ///
    /// Restores `self.current_occurs_index` and `self.in_array_context` from `ctx` regardless of
    /// whether the element succeeds, suspends, or errors.
    ///
    /// # Invariants
    ///
    /// - Never advances `*total_element_count` (non-represented items do not occupy separated slots).
    /// - Sets `pre_sep_cp: None` because no separator was emitted prior to this child.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution state carrying member id, slice bounds, and saved scope.
    /// * `child_elem` - Concrete infoset node for the current occurrence.
    /// * `total_element_count` - Running emitted-slot counter forwarded to tail capture.
    /// * `out_segments` - Output vector receiving deferred segments on OVC suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if the occurrence suspended and captured the tail, or `Ok(false)` if it
    /// completed synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable unparse or rollback errors.
    fn unparse_member_child_non_repr(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        child_elem: &InfosetElement,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Snapshot writer/variable state before unparsing the non-represented element.
        let cp = self.checkpoint_for_suspension();
        let elem_res =
            self.unparse_element_with_index(ctx.slice_info.member_id, child_elem, ctx.occurs_idx);
        // Restore enclosing sequence/array `occursIndex` state before checking errors.
        self.current_occurs_index = ctx.prev_idx;
        self.in_array_context = ctx.prev_arr;
        if let Err(err) = elem_res {
            if ctx.can_suspend && is_suspendable_ovc_error(&err) {
                // Roll back partial variable/writer state; no separator was written (`pre_sep_cp: None`).
                self.rollback_for_suspension(&cp, false)?;
                // Advance slice continuation to `ctx.idx + 1`; `ctx.idx` is stored in `origin`.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind writer to before this non-represented occurrence.
                        writer_cp: cp.writer_cp,
                        pre_sep_cp: None,
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        // Replay re-evaluates this specific non-represented infoset node.
                        child_elem: Some(child_elem.clone()),
                        // Array element occurrences advance via `RemainingMemberSlice`, not cursor.
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.slice_info.has_subsequent_output,
                    },
                    OrderedTailContinuation {
                        // Continue remaining `[idx + 1 .. c_end)` occurrences once resolved.
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                )?;
                return Ok(true);
            }
            // Non-suspendable or non-OVC error propagates directly to caller.
            return Err(err);
        }
        Ok(false)
    }

    /// Executes DFDL statements and side effects for an optional empty element occurrence whose
    /// representation and separator were suppressed by `separatorSuppressionPolicy`.
    ///
    /// Restores `self.current_occurs_index` and `self.in_array_context` immediately after
    /// `run_suppressed_element_side_effects`, and suspends cleanly into `out_segments` if a
    /// suppressed statement (e.g., `setVariable`) depends on an unresolved forward OVC value.
    ///
    /// # Behavior & Suspension Semantics
    ///
    /// - Runs `run_suppressed_element_side_effects` inside a suspension checkpoint so variable
    ///   assignments and assertions still execute for optional empty items.
    /// - Restores `self.current_occurs_index` and `self.in_array_context` immediately afterward.
    /// - If a suppressed statement suspends on an OVC forward reference, rolls back to `susp_cp`
    ///   and captures a tail with `pre_sep_cp: Some(susp_cp.writer_cp)` and `child_elem: Some(...)`.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution state carrying member id, slice bounds, and saved scope.
    /// * `child_elem` - Empty infoset element whose side effects are evaluated.
    /// * `total_element_count` - Running emitted-slot counter (not incremented for suppressed items).
    /// * `out_segments` - Output vector receiving deferred segments if side effects suspend.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if side effects suspended and captured the remaining tail, or `Ok(false)` if
    /// they completed synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable statement/expression errors or rollback failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    fn run_suppressed_member_child_side_effects(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        child_elem: &InfosetElement,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let susp_cp = self.checkpoint_for_suspension();
        // Evaluate statements/variables attached to the suppressed element without emitting bits.
        let side_res = self.run_suppressed_element_side_effects(
            ctx.slice_info.member_id,
            child_elem,
            ctx.occurs_idx,
        );
        self.current_occurs_index = ctx.prev_idx;
        self.in_array_context = ctx.prev_arr;
        if let Err(err) = side_res {
            if ctx.can_suspend && is_suspendable_ovc_error(&err) {
                self.rollback_for_suspension(&susp_cp, false)?;
                // Advance `next_child_idx` past `ctx.idx`; `child_elem` is replayed by the segment.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                // Set `pre_sep_cp: Some(susp_cp.writer_cp)` so replay recognizes the element itself
                // (whose resolved bits will remain 0 and suppress) rather than a separator.
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind writer to checkpoint before the suppressed occurrence ran.
                        writer_cp: susp_cp.writer_cp,
                        pre_sep_cp: Some(susp_cp.writer_cp),
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        // Replay this empty element's side effects when OVC resolves.
                        child_elem: Some(child_elem.clone()),
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.child_has_subsequent,
                    },
                    OrderedTailContinuation {
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                )?;
                return Ok(true);
            }
            return Err(err);
        }
        Ok(false)
    }

    /// Emits a leading `Prefix` or `Infix` separator before a member child occurrence, handling
    /// `skip_next_leading_sep` (when replaying after a suspended leading separator) and dynamic
    /// separator suspension.
    ///
    /// When a dynamic separator expression suspends on an OVC forward reference, sets
    /// `write_leading_prefix_infix = true` and `next_child_idx = ctx.idx` (retrying the current
    /// element itself at the start of the captured tail with `skip_next_leading_sep = true`), and
    /// restores `ctx.prev_idx` / `ctx.prev_arr` before returning.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution context.
    /// * `sep` - Raw or pre-evaluated separator string to emit.
    /// * `cp` - Checkpoint taken immediately before writing this leading separator.
    /// * `total_element_count` - Running separated-slot counter forwarded to tail capture.
    /// * `out_segments` - Output vector receiving deferred segments on dynamic separator suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if dynamic separator evaluation suspended and captured the tail, or `Ok(false)`
    /// if the separator was written (or skipped via `skip_next_leading_sep`).
    ///
    /// # Errors
    ///
    /// Restores `ctx.prev_idx`/`ctx.prev_arr` and propagates any non-suspendable delimiter or
    /// rollback error.
    fn write_member_child_leading_sep(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        sep: &str,
        cp: &suspensions::UnparseCheckpoint,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Consume one-shot skip flag set when a previously suspended leading separator starts a tail.
        let skipped = if self.skip_next_leading_sep {
            self.skip_next_leading_sep = false;
            None
        } else {
            self.write_sequence_separator(ctx.eval_ctx, sep).err()
        };
        if let Some(err) = skipped {
            if ctx.sep_is_dyn && is_suspendable_ovc_error(&err) {
                // Roll back partial delimiter bytes/variables (`is_sep = true`).
                self.rollback_for_suspension(cp, true)?;
                // Keep `next_child_idx = ctx.idx` so the captured tail executes this element body.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx,
                    ..ctx.slice_info
                };
                let susp_res = self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind target before the failed leading separator write.
                        writer_cp: cp.writer_cp,
                        pre_sep_cp: None,
                        // Deferred segment emits ONLY the Prefix/Infix separator once resolved.
                        write_leading_prefix_infix: true,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        // No element node yet: the tail starts by unparsing `ctx.idx`.
                        child_elem: None,
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.child_has_subsequent,
                    },
                    OrderedTailContinuation {
                        // Tail begins at `ctx.idx` with `skip_next_leading_sep = true`.
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                );
                // Restore enclosing array context regardless of whether tail capture succeeded.
                self.current_occurs_index = ctx.prev_idx;
                self.in_array_context = ctx.prev_arr;
                susp_res?;
                return Ok(true);
            }
            // Restore enclosing array context before propagating non-suspendable separator errors.
            self.current_occurs_index = ctx.prev_idx;
            self.in_array_context = ctx.prev_arr;
            return Err(err);
        }
        // Leading separator succeeded synchronously (or was skipped cleanly).
        Ok(false)
    }

    /// Emits a trailing `Postfix` separator after a member child occurrence has succeeded,
    /// suspending if a dynamic separator expression references an unresolved OVC value.
    ///
    /// Sets `write_only_postfix = true` and advances `next_child_idx = ctx.idx + 1` in
    /// `RemainingMemberSlice` because the element body itself has already been written.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution context.
    /// * `sep` - Raw or pre-evaluated separator string to emit.
    /// * `total_element_count` - Running separated-slot counter forwarded to tail capture.
    /// * `out_segments` - Output vector receiving deferred segments on dynamic separator suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if dynamic separator evaluation suspended and captured the tail, or `Ok(false)`
    /// if the postfix separator wrote synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable delimiter or rollback errors.
    fn write_member_child_postfix_sep(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        sep: &str,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Snapshot before writing the trailing Postfix separator in case dynamic eval suspends.
        let post_cp = self.checkpoint_for_suspension();
        if let Err(err) = self.write_sequence_separator(ctx.eval_ctx, sep) {
            if ctx.sep_is_dyn && is_suspendable_ovc_error(&err) {
                // Roll back partial separator bytes/variables (`is_sep = true`) to `post_cp`.
                self.rollback_for_suspension(&post_cp, true)?;
                // Element `ctx.idx` is already written; resume remaining array items at `ctx.idx + 1`.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind writer to post-element checkpoint immediately before Postfix.
                        writer_cp: post_cp.writer_cp,
                        pre_sep_cp: None,
                        write_leading_prefix_infix: false,
                        // Deferred segment emits ONLY the trailing Postfix separator.
                        write_only_postfix: true,
                        occurs_index: ctx.occurs_idx,
                        child_elem: None,
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.child_has_subsequent,
                    },
                    OrderedTailContinuation {
                        // Tail continues with `[ctx.idx + 1 .. c_end)` after the deferred Postfix.
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                )?;
                return Ok(true);
            }
            // Non-suspendable or static-separator write failure propagates immediately.
            return Err(err);
        }
        // Postfix separator wrote synchronously.
        Ok(false)
    }

    /// Synthesizes trailing missing `minOccurs` occurrences, omitted implicit separator slots,
    /// and any `dfdl:occursStopValue` sentinel after present infoset occurrences finish.
    ///
    /// Runs at the end of `unparse_sequence_member_children` once `[0..c_end)` infoset elements
    /// have completed without suspending. Stops early if `emit_missing_element_occurrences` or
    /// `emit_omitted_implicit_slots` suspends and captures the sequence tail.
    ///
    /// # Pipeline Order
    ///
    /// 1. When `children_count < min_occurs` and `occursCountKind` is `Implicit` or `Fixed`,
    ///    synthesizes `[children_count..min_occurs)` using DFDL §9.4.2 fallback priority (`OVC` ->
    ///    `Nil` -> `default`/`fixed` -> empty complex).
    /// 2. Advances `effective_present` to `min_occurs` when missing occurrences were synthesized, then
    ///    calls `emit_omitted_implicit_slots` for `[effective_present..maxOccurs)`.
    /// 3. Finally calls `emit_stop_value_if_needed` to write any trailing `dfdl:occursStopValue`.
    ///
    /// # Arguments
    ///
    /// * `member` - Reconstructed member context for trailing synthesis.
    /// * `children_count` - Number of infoset occurrences already unparsed (`[0..children_count)`).
    /// * `min_occurs` - Schema `minOccurs` lower bound for this member.
    /// * `is_array` - `true` when the member is treated as an array for 1-based `occursIndex`.
    /// * `total_element_count` - Running separated-slot counter updated by synthesized/omitted slots.
    /// * `out_segments` - Suspension segment accumulator populated if trailing synthesis suspends.
    ///
    /// # Returns
    ///
    /// `Ok(())` once trailing synthesis, omitted-slot separators, and stop-value emission complete
    /// or capture a suspension tail.
    ///
    /// # Errors
    ///
    /// Propagates errors from missing-occurrence synthesis, omitted-slot emission, or stop-value
    /// emission.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Defaulting missing occurrences)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Omitted implicit separator slots)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` and `occursStopValue`)
    fn synthesize_trailing_missing_occurrences(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        children_count: usize,
        min_occurs: usize,
        is_array: bool,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        // Synthesize `[children_count..min_occurs)` when `occursCountKind` supports defaults/OVC.
        let effective_present = if children_count < min_occurs {
            if let Some(m_term) = self.schema.semantic_term(member.member_id) {
                if let Some(occ) = member.occ_plan.or_else(|| m_term.occurrence()) {
                    let ock = occ.occurs_count_kind;
                    // Only `Implicit` and `Fixed` synthesize trailing missing `minOccurs` slots.
                    if !matches!(
                        ock,
                        OccursCountKind::Parsed
                            | OccursCountKind::StopValue
                            | OccursCountKind::Expression
                    ) {
                        let eff_def = m_term.effective_default_value();
                        let has_ovc = m_term
                            .analysis
                            .local_effects
                            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                        // Choose `ElementState` following DFDL §9.4.2 precedence: OVC > nil > default > complex.
                        let synth_opt = if has_ovc {
                            // Prefer default value when present; otherwise `NoValue` triggers OVC eval.
                            Some(Some(
                                eff_def
                                    .map(|dv| ElementState::Value(dv.clone()))
                                    .unwrap_or(ElementState::NoValue),
                            ))
                        } else if m_term.is_nillable() && occ.use_nil_for_default {
                            // Synthesize `xsi:nil="true"` when `dfdl:useNilForDefault="yes"`.
                            Some(Some(ElementState::Nil))
                        } else if let Some(dv) = eff_def {
                            // Synthesize literal/evaluated default or fixed value.
                            Some(Some(ElementState::Value(dv.clone())))
                        } else if self.element_can_default_complex(m_term) {
                            // Complex elements without scalar state synthesize children recursively (`None`).
                            Some(None)
                        } else {
                            None
                        };
                        if let Some(synth_state_opt) = synth_opt {
                            // Emit synthesized occurrences `[children_count..min_occurs)`; stop if suspended.
                            if self.emit_missing_element_occurrences(
                                member.eval_ctx,
                                MissingOccurrenceRequest {
                                    member_id: member.member_id,
                                    elem_name: &m_term.name,
                                    // Resume synthesizing immediately after the present infoset children.
                                    start_occ: children_count,
                                    // Synthesize up to `min_occurs` exclusive.
                                    end_occ: min_occurs,
                                    // Preserve 1-based `occursIndex` binding when `is_array` is true.
                                    is_array,
                                    is_hidden: m_term.framing.is_hidden,
                                    synth_state_opt,
                                },
                                total_element_count,
                                Some(MissingSynthSuspCtx::Ordered {
                                    eval_args: member.eval_ctx,
                                    m_idx: member.m_idx,
                                    has_subsequent_output: member.has_subsequent_output,
                                    out_segs: out_segments,
                                }),
                            )? {
                                // Tail capture inside missing-occurrence synthesis consumed the rest
                                // of this member (including omitted slots and stopValue).
                                return Ok(());
                            }
                            // Omitted implicit slots now start after the synthesized `min_occurs`.
                            min_occurs
                        } else {
                            // No synthesis fallback applied: keep `children_count` for omitted slots.
                            children_count
                        }
                    } else {
                        // `Parsed`/`StopValue`/`Expression` do not pad up to `minOccurs`.
                        children_count
                    }
                } else {
                    children_count
                }
            } else {
                children_count
            }
        } else {
            // `children_count >= min_occurs`: no trailing synthesis needed.
            children_count
        };
        // Emit separators for any remaining omitted implicit positional slots up to `maxOccurs`.
        let mut did_susp = false;
        let _ = self.emit_omitted_implicit_slots(
            member.eval_ctx,
            member.member_id,
            effective_present,
            member.has_subsequent_output,
            total_element_count,
            Some((member.m_idx, out_segments, &mut did_susp)),
        )?;
        // If omitted-slot emission suspended, tail capture already handled the stop value too.
        if did_susp {
            return Ok(());
        }
        // Emit `dfdl:occursStopValue` sentinel if this member uses `occursCountKind="stopValue"`.
        let _ = self.emit_stop_value_if_needed(
            member.eval_ctx,
            member.m_idx,
            member.member_id,
            total_element_count,
            Some(out_segments),
        )?;
        Ok(())
    }

    /// Pre-checks static fixed-width binary members of an ordered unseparated sequence so
    /// invalid `dfdl:bitOrder` transitions off a byte boundary report an SDE before data validation (§11.3, §11.4).
    ///
    /// Simulates the static bit-position cursor across leading contiguous scalar, binary,
    /// `explicit`-length, non-nillable, non-delimited members starting from `self.writer.position()`
    /// and `self.writer.bit_order()`. Whenever a member switches `dfdl:bitOrder`, invokes
    /// `check_bit_order_byte_boundary(known_bit_pos)` so unaligned bit-order transitions fail early
    /// with a `SchemaDefinition` error even before checking infoset child values. Stops simulating
    /// as soon as a member has dynamic/non-scalar/delimited/complex/OVC/IVC framing.
    ///
    /// # Eligibility & Scope
    ///
    /// - Skips unordered sequences, separated sequences, and sequences with fewer than 2 members.
    /// - Stops simulating at the first member that is complex, non-explicit length, optional/array
    ///   (`minOccurs != 1` or `maxOccurs != Some(1)`), nillable, text-represented, delimited, or
    ///   calculated (`inputValueCalc` / `outputValueCalc`).
    /// - Tracks `saved_member_bit_order` around each member so byte-aligned members restore the
    ///   enclosing `bitOrder` when their trailing boundary is byte-aligned.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic term of the enclosing `<xs:sequence>`.
    /// * `seq` - Compiled `SequencePlan` for the sequence.
    ///
    /// # Returns
    ///
    /// `Ok(())` if the sequence does not qualify or all simulated `bitOrder` transitions align on
    /// 8-bit byte boundaries.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` via `check_bit_order_byte_boundary` if a
    /// static member switches `dfdl:bitOrder` while `known_bit_pos % 8 != 0`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder` byte-boundary rule)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:byteOrder`)
    pub(super) fn precheck_sequence_bit_order_boundaries(
        &self,
        term: &SemanticTerm,
        seq: &SequencePlan,
    ) -> DFDLResult<()> {
        // Only ordered unseparated sequences with at least two members can transition mid-sequence.
        if seq.members.len() < 2
            || seq.kind != SequenceKind::Ordered
            || !term.framing.separator.is_none()
        {
            return Ok(());
        }
        // Start simulated position and bitOrder from the live `BitWriter` cursor at sequence entry.
        let mut known_bit_pos = self.writer.position().0;
        let mut known_bit_order = self.writer.bit_order();
        for member in &seq.members {
            let mid = member.member_id;
            let Some(mterm) = self.schema.semantic_term(mid) else {
                break;
            };
            // Stop simulating once a complex element, group, or non-explicit length is encountered.
            if mterm.simple_type().is_none() {
                break;
            }
            // Non-explicit lengths (delimited, prefixed, pattern) depend on runtime data/delimiters.
            let Some(explicit_len) = mterm.framing.explicit_length else {
                break;
            };
            // Only strictly scalar, non-nillable, binary, un-delimited, non-calculated fields
            // have statically predictable bit widths. Once a variable/optional/delimited field is
            // reached, static bit-position tracking cannot predict subsequent alignment reliably.
            if mterm.min_occurs() != 1
                || mterm.max_occurs() != Some(1)
                || mterm.is_nillable()
                || mterm.framing.representation != Representation::Binary
                || mterm.framing.length_kind != LengthKind::Explicit
                || mterm
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || mterm
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                || !mterm.framing.initiator.is_none()
                || !mterm.framing.terminator.is_none()
            {
                break;
            }
            let framing = &mterm.framing;
            // Remember the outer/previous bitOrder so byte-aligned members revert after trailingSkip.
            let saved_member_bit_order = known_bit_order;
            // If already byte-aligned before leading skips, adopt member's bit order immediately.
            if framing.bit_order != known_bit_order && known_bit_pos.is_multiple_of(8) {
                known_bit_order = framing.bit_order;
            }
            // Advance past leadingSkip and alignment fill before checking the element's bitOrder.
            known_bit_pos = known_bit_pos.saturating_add(framing.leading_skip_bits);
            known_bit_pos =
                known_bit_pos.saturating_add(framing.alignment_pad_bits(known_bit_pos));
            // Any bitOrder transition at a non-byte boundary triggers an SDE per DFDL §11.3.
            if framing.bit_order != known_bit_order {
                // Delegates to shared DFDL §11.3 byte-boundary check; updates `known_bit_order` on pass.
                dfdl_core::kernel::shared::framing::check_bit_order_byte_boundary(known_bit_pos)?;
                known_bit_order = framing.bit_order;
            }
            // Convert `explicit_length` into bits according to `dfdl:lengthUnits`.
            let len_bits = match framing.length_units {
                // Bit-length binary items add `explicit_len` directly in bits.
                LengthUnits::Bits => explicit_len,
                // Byte/character fixed-width binary items scale by 8 bits per unit.
                LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
            };
            // Advance past the payload width and trailingSkip before evaluating the next member.
            known_bit_pos = known_bit_pos
                .saturating_add(len_bits)
                .saturating_add(framing.trailing_skip_bits);
            // Restore prior enclosing bit order if this member ends cleanly on a byte boundary.
            if known_bit_order != saved_member_bit_order && known_bit_pos.is_multiple_of(8) {
                known_bit_order = saved_member_bit_order;
            }
        }
        Ok(())
    }

    /// Emits the sequence body (delimiter scopes, member traversal, and OVC suspension resolution).
    ///
    /// Attempts the Phase B fixed-binary fast path immediately when `!self.force_general_exec`
    /// and `seq.fixed_binary.is_some()`. Otherwise runs `precheck_sequence_bit_order_boundaries`,
    /// pushes the sequence's `separator` and `terminator` onto `self.active_delimiters`, invokes
    /// `unparse_sequence_members` from member `0`, and—if any `DeferredSegment` entries were
    /// captured—drives multi-pass `resolve_suspensions(ReplayMode::Ordered, ...)` before popping
    /// `sequence_depth` and restoring `active_delimiters`.
    ///
    /// # Lifecycle & Cleanup Invariants
    ///
    /// - Increments `self.sequence_depth` and saves `self.active_delimiters.len()` before pushing
    ///   `separator` and `terminator` delimiters, then unconditionally decrements `sequence_depth`
    ///   and truncates `active_delimiters` after the inner closure completes or errors.
    /// - When `collected_segments` is non-empty after `unparse_sequence_members`, passes
    ///   `init_max_replays = collected_segments.len().max(MAX_SUSPENSION_PASSES)` to
    ///   `resolve_suspensions(ReplayMode::Ordered, ...)`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic term of the `<xs:sequence>` (or resolved group ref target).
    /// * `seq` - Precompiled `SequencePlan` describing members, separators, and fast-path plans.
    /// * `parent_elem` - Complex infoset element whose child sequence is being unparsed.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the entire sequence body and all deferred OVC suspensions resolve.
    ///
    /// # Errors
    ///
    /// Propagates bit-order boundary SDEs, delimiter push errors, member unparse errors, and
    /// unresolvable or cyclic suspension errors from `resolve_suspensions`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
    /// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence delimiters)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspension resolution)
    pub(crate) fn unparse_sequence_body(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        // Attempt the fused Phase B fixed-binary fast path before paying delimiter-scope setup.
        if !self.force_general_exec && seq.fixed_binary.is_some() {
            // Fixed-binary plans are always unseparated (`sep_opt: None`) and snapshot the enclosing
            // sequence's `occursIndex` state for API uniformity.
            let seq_args = SequenceUnparseArgs {
                term,
                seq,
                parent_elem,
                sep_opt: None,
                sep_pos: seq.separator_position,
                seq_occurs_index: self.current_occurs_index,
                seq_in_array_context: self.in_array_context,
                sep_is_evaluated: false,
            };
            let mut total_element_count: usize = 0;
            if self.try_unparse_fixed_binary_sequence(&seq_args, &mut total_element_count)? {
                return Ok(());
            }
        }
        // Validate static bitOrder transitions across leading fixed binary scalars up front.
        self.precheck_sequence_bit_order_boundaries(term, seq)?;
        // Snapshot active-delimiter stack depth and increment nesting depth before entering body.
        let saved_delims_len = self.active_delimiters.len();
        self.sequence_depth = self.sequence_depth.saturating_add(1);
        // Execute inside an immediately invoked closure so `sequence_depth` and `active_delimiters`
        // are always restored even when an inner call returns `Err`.
        let seq_res = (|| -> DFDLResult<()> {
            // Push sequence-level separator and terminator delimiters onto the active stack for
            // escape-scheme and delimiter-scanning awareness inside nested text elements.
            self.push_term_active_delimiters(
                "separator",
                term.framing.separator,
                term,
                true,
            )?;
            self.push_term_active_delimiters(
                "terminator",
                term.framing.terminator,
                term,
                true,
            )?;
            // Extract raw static or dynamic separator text (empty strings collapse to `None`).
            let sep_opt = match term.framing.separator {
                // Static separator: borrow directly from `StaticDelimiter` table if non-empty.
                DelimiterKind::Static(sd_id) => self
                    .schema
                    .static_delim(sd_id)
                    .map(|sd| sd.raw.as_ref())
                    .filter(|s| !s.is_empty()),
                // Dynamic separator: pass raw expression text for deferred evaluation inside members.
                DelimiterKind::Dynamic => self
                    .schema
                    .term_property_introspection(term.id)
                    .and_then(|pi| pi.separator_dyn_raw.as_deref())
                    .filter(|s| !s.is_empty()),
                // Unseparated sequence.
                DelimiterKind::None => None,
            };
            let sep_pos = seq.separator_position;
            let mut total_element_count: usize = 0;

            let mut collected_segments: Vec<suspensions::DeferredSegment> = Vec::new();
            // Capture the sequence's own `occursIndex` state so dynamic separators inside array
            // sequences evaluate against the sequence's enclosing array rather than child items.
            let seq_args = SequenceUnparseArgs {
                term,
                seq,
                parent_elem,
                sep_opt,
                sep_pos,
                seq_occurs_index: self.current_occurs_index,
                seq_in_array_context: self.in_array_context,
                // Raw `sep_opt` has not been evaluated yet; `unparse_sequence_members` evaluates it.
                sep_is_evaluated: false,
            };
            // Run ordered traversal starting at member index 0.
            self.unparse_sequence_members(
                &seq_args,
                0,
                &mut total_element_count,
                &mut collected_segments,
            )?;
            // If any member or dynamic separator suspended, replay deferred segments iteratively,
            // allowing at least `MAX_SUSPENSION_PASSES` or `collected_segments.len()` passes.
            if !collected_segments.is_empty() {
                let init_max_replays =
                    collected_segments.len().max(suspensions::MAX_SUSPENSION_PASSES);
                // Replay in `ReplayMode::Ordered` until all segments emit or detect a cycle.
                self.resolve_suspensions(ReplayMode::Ordered,
                    &seq_args,
                    &collected_segments,
                    0,
                    init_max_replays,
                )?;
            }
            Ok(())
        })();
        // Always unwind sequence depth and pop delimiters pushed by this sequence, even on `Err`.
        self.sequence_depth = self.sequence_depth.saturating_sub(1);
        self.active_delimiters.truncate(saved_delims_len);
        seq_res
    }

    /// Emits separators for omitted positional array slots up to `maxOccurs` when
    /// `separatorSuppressionPolicy` is `never` or non-trailing under `trailingEmpty*`.
    ///
    /// Applies only to represented `OccursCountKind::Implicit` elements with a bounded
    /// `maxOccurs`. Single-slot absent elements (`present_count == 0 && max == 1`) are skipped
    /// here because `unparse_absent_sequence_member` runs `unparse_term` directly on them. Each
    /// slot in `[present_count..max)` emits a separator according to `sep_pos` (`Prefix`,
    /// `Postfix`, or `Infix` when `*total_element_count > 0`) and increments `*total_element_count`.
    ///
    /// # Invariants & Edge Cases
    ///
    /// - Single-slot absent elements (`present_count == 0 && max == 1`) return `Ok(false)` so the
    ///   caller's `unparse_term` fallback preserves empty/default handling.
    /// - Unbounded arrays (`maxOccurs == None`) and non-`Implicit` arrays return `Ok(false)`.
    /// - On dynamic separator suspension at `slot`, consumes `susp_ctx` via `.take()`, rolls back
    ///   the failed separator write, and records `remaining_omitted_slots: Some((member_id, slot + 1, has_subsequent_output))`.
    ///
    /// # Suspension Details
    ///
    /// - When `sep_pos == SeparatorPosition::Postfix`, `write_only_postfix` is `true` and
    ///   `write_leading_prefix_infix` is `false`.
    /// - When `sep_pos` is `Prefix` or `Infix`, `write_leading_prefix_infix` is `true` and
    ///   `write_only_postfix` is `false`.
    /// - `leading_postfix_has_subsequent` carries `has_subsequent_output` so postfix suppression
    ///   during replay knows whether trailing empty rules allow suppression.
    ///
    /// # Arguments
    ///
    /// * `seq_args` - Enclosing sequence arguments holding `sep_opt`, `sep_pos`, and `seq`.
    /// * `member_id` - Schema `NodeId` of the array element whose omitted slots are emitted.
    /// * `present_count` - 0-based count of already-present or synthesized occurrences.
    /// * `has_subsequent_output` - `true` when non-empty output follows this member in the
    ///   sequence, preventing `TrailingEmpty`/`TrailingEmptyStrict` suppression.
    /// * `total_element_count` - Running separated-slot counter incremented per emitted slot.
    /// * `susp_ctx` - Optional `(m_idx, out_segments, &mut did_susp)` used to capture a tail
    ///   suspension if a dynamic separator expression suspends mid-loop.
    ///
    /// # Returns
    ///
    /// When `did_susp` is triggered, sets `*did_susp = true` and returns `Ok(true)`. Otherwise
    /// returns `Ok(present_count < max)` indicating whether any omitted slots were processed, or
    /// `Ok(false)` when ineligible or suppressed.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable separator write or checkpoint rollback errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separatorPosition`)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy="never"` and `trailingEmpty*`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="implicit"`)
    pub(super) fn emit_omitted_implicit_slots(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        member_id: NodeId,
        present_count: usize,
        has_subsequent_output: bool,
        total_element_count: &mut usize,
        mut susp_ctx: Option<(usize, &mut Vec<suspensions::DeferredSegment>, &mut bool)>,
    ) -> DFDLResult<bool> {
        let sep_pos = seq_args.sep_pos;
        // Unseparated sequences never emit omitted positional separator slots.
        let Some(sep) = seq_args.sep_opt else {
            return Ok(false);
        };
        let seq_policy = seq_args.seq.separator_policy;
        // Emit omitted slots when `separator_obligation(Absent, ...)` requires them, or when
        // `TrailingEmpty*` is active and subsequent non-empty output follows this member.
        let emit_omitted = !separator_obligation(
            OccurrenceReprState::Absent,
            SeparatorContext {
                // Omitted slots are optional placeholders (`is_required: false`).
                is_required: false,
                is_trailing: !has_subsequent_output,
                is_non_nil_complex_empty: false,
            },
            seq_policy,
            sep_pos,
        )
        .is_suppress()
            || (matches!(
                seq_policy,
                SeparatorSuppressionPolicy::TrailingEmpty
                    | SeparatorSuppressionPolicy::TrailingEmptyStrict
            ) && has_subsequent_output);
        if !emit_omitted {
            return Ok(false);
        }
        // Only represented elements with `occursCountKind="implicit"` and finite `maxOccurs` qualify.
        let Some(m_term) = self.schema.semantic_term(member_id) else {
            return Ok(false);
        };
        // Non-element groups and non-represented (`inputValueCalc`) elements never pad omitted slots.
        if !m_term.is_element() || !self.schema.term_has_representation(member_id) {
            return Ok(false);
        }
        let Some(occ) = m_term.occurrence() else {
            return Ok(false);
        };
        // `Fixed`, `Parsed`, `StopValue`, and `Expression` never emit omitted implicit placeholders.
        if occ.occurs_count_kind != OccursCountKind::Implicit {
            return Ok(false);
        }
        // Unbounded arrays (`maxOccurs="unbounded"`) have no finite upper slot boundary to pad.
        let Some(max) = occ.max_occurs else {
            return Ok(false);
        };
        if present_count < max && present_count == 0 && max == 1 {
            // Single-slot absent elements keep their existing `unparse_term` empty handling.
            return Ok(false);
        }
        let sep_is_dyn = matches!(seq_args.seq.separator, DelimiterKind::Dynamic);
        // Emit one separator per omitted positional slot `[present_count..max)`.
        for slot in present_count..max {
            // `Prefix` and `Postfix` emit for every slot; `Infix` emits once a prior slot exists.
            if sep_pos == SeparatorPosition::Prefix
                || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
                || sep_pos == SeparatorPosition::Postfix
            {
                let cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                    if sep_is_dyn && is_suspendable_ovc_error(&err) {
                        // Consume `susp_ctx` once and capture a tail continuing at `slot + 1`.
                        if let Some((m_idx, out_segs, did_susp)) = susp_ctx.take() {
                            // Roll back any partial separator side effects (`is_sep = true`).
                            self.rollback_for_suspension(&cp, true)?;
                            let is_postfix = sep_pos == SeparatorPosition::Postfix;
                            // Resume remaining omitted slots at `slot + 1` after this deferred sep.
                            let rem_slots =
                                Some((member_id, slot.saturating_add(1), has_subsequent_output));
                            // Configure `write_leading_prefix_infix` / `write_only_postfix` according
                            // to the sequence's `separatorPosition` so replay writes the right role.
                            self.suspend_ovc_and_capture_tail(
seq_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    // Rewind writer to checkpoint before the suspended omitted-slot separator.
    writer_cp: cp.writer_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: !is_postfix,
    write_only_postfix: is_postfix,
    occurs_index: None,
    // Omitted slots have no infoset element node.
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: None,
    // Continue `[slot + 1 .. max)` after the deferred separator resolves.
    remaining_omitted_slots: rem_slots,
},
total_element_count,
out_segs,)?;
                            *did_susp = true;
                            return Ok(true);
                        }
                    }
                    return Err(err);
                }
            }
            // Count every omitted slot so subsequent Infix items emit separating delimiters.
            *total_element_count = total_element_count.saturating_add(1);
        }
        // Return `true` when at least one omitted slot was iterated (`present_count < max`).
        Ok(present_count < max)
    }

    /// Writes a delimiter after aligning to mandatory text alignment (§12.1.2).
    ///
    /// Empty delimiter strings are treated as a no-op. When `pre_evaluated` is `true`, uses the
    /// first whitespace-separated delimiter alternative directly without expression parsing;
    /// otherwise evaluates `delim` via `eval_first_delimiter_alt` before writing with mandatory
    /// text alignment (`write_delimiter_first_alt_with_mta`).
    ///
    /// # Alternatives & Alignment
    ///
    /// - Per DFDL §6.3, a delimiter property may list multiple whitespace-separated alternatives
    ///   for parsing; unparsing always emits the first alternative (`first_delimiter_alternative`).
    /// - `write_delimiter_first_alt_with_mta` aligns the writer to mandatory text alignment (`MTA`)
    ///   before encoding the delimiter characters in `term`'s resolved character encoding.
    ///
    /// # Arguments
    ///
    /// * `delim` - Raw or pre-evaluated delimiter string (possibly space-separated alternatives).
    /// * `term` - Semantic term owning the delimiter encoding and alignment properties.
    /// * `pre_evaluated` - `true` when `delim` was already evaluated (`P1-15`) and must not be
    ///   re-interpreted as `{ ... }` expression syntax.
    ///
    /// # Returns
    ///
    /// `Ok(())` on empty delimiter or successful alignment + write.
    ///
    /// # Errors
    ///
    /// Propagates expression evaluation, entity decoding, alignment, or writer errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Delimiter alternatives and entities)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory text alignment)
    pub(super) fn write_delimiter_with_mta(
        &mut self,
        delim: &str,
        term: &SemanticTerm,
        pre_evaluated: bool,
    ) -> DFDLResult<()> {
        // Empty delimiter strings produce no alignment padding and no output bytes.
        if delim.is_empty() {
            return Ok(());
        }
        // DFDL allows whitespace-separated delimiter alternatives; unparsing always emits the first.
        let first_alt = if pre_evaluated {
            alloc::borrow::Cow::Borrowed(
                dfdl_core::kernel::shared::delimiters::first_delimiter_alternative(delim),
            )
        } else {
            self.eval_first_delimiter_alt(delim, term)?
        };
        // Align to mandatory text alignment (`MTA`) and emit `first_alt` in `term`'s encoding.
        self.write_delimiter_first_alt_with_mta(&first_alt, term, true)
    }

    /// Writes a sequence separator inside the sequence's own `dfdl:occursIndex()` context (`P1-43`).
    ///
    /// Temporarily switches `self.current_occurs_index` and `self.in_array_context` to
    /// `seq_args.seq_occurs_index` / `seq_args.seq_in_array_context` before calling
    /// `write_delimiter_with_mta`, then restores the caller's values.
    ///
    /// # Scoping (`P1-43`)
    ///
    /// Preserves and restores `self.current_occurs_index` and `self.in_array_context` around
    /// `write_delimiter_with_mta` so dynamic delimiter expressions inside an array sequence see
    /// the sequence's own occurrence context rather than the current child element's index.
    ///
    /// # Arguments
    ///
    /// * `seq_args` - Enclosing sequence arguments supplying `term`, `sep_is_evaluated`, and
    ///   sequence `occursIndex` state.
    /// * `sep` - Raw or pre-evaluated separator string to emit.
    ///
    /// # Returns
    ///
    /// `Ok(())` if the separator was emitted (or empty).
    ///
    /// # Errors
    ///
    /// Propagates delimiter evaluation, alignment, or writer errors after restoring context.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separator`)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()` scoping)
    pub(super) fn write_sequence_separator(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        sep: &str,
    ) -> DFDLResult<()> {
        // Temporarily switch into the sequence's own `occursIndex` scope (`P1-43`).
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        self.current_occurs_index = seq_args.seq_occurs_index;
        self.in_array_context = seq_args.seq_in_array_context;
        let res = self.write_delimiter_with_mta(sep, seq_args.term, seq_args.sep_is_evaluated);
        // Always restore the member's `occursIndex` scope before returning.
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        res
    }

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
    fn try_unparse_fixed_binary_sequence(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        total_element_count: &mut usize,
    ) -> DFDLResult<bool> {
        use dfdl_core::infoset::DfdlValue;
        use dfdl_core::kernel::shared::binary_scalar::{
            encode_aligned_int_slice, encode_bcd_layout, encode_binary_boolean_bits,
            encode_fixed_ascii_padded, encode_ieee_float32_bits, encode_ieee_float64_bits,
            extract_binary_int_raw_u64, needs_byte_swap_unparse,
        };
        use dfdl_core::schema::semantic::FixedBinaryScalarCodec;

        // Bail out immediately if general execution is forced or no fixed-binary plan exists.
        if self.force_general_exec {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }
        let Some(fb) = self
            .schema
            .sequence_plan(eval_ctx.term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            // No precompiled Phase B fixed-binary plan on this sequence; fall back cleanly.
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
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
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }

        // Borrow remaining unconsumed children slice from `parent_elem` at `self.child_cursor`.
        let Some(children) = eval_ctx.parent_elem.children.get(self.child_cursor..) else {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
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
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    // Require exact element QName match and scalar leaf (no nested children).
                    if ch.name != step.name || !ch.children.is_empty() {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    // Only populated `ElementState::Value` nodes are eligible; nil/missing fall back.
                    let ElementState::Value(ref val) = ch.state else {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    // Fall back if value overflows the step's bit width or lacks required padding.
                    if !fixed_binary_value_fits_codec(&step.codec, val) {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    // Slice exact byte window for this occurrence inside `stack_buf`.
                    let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes)) else {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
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
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    off = off.saturating_add(occ_bytes);
                    write_idx = write_idx.saturating_add(1);
                }
            }
            // Commit the entire stack buffer in one call only after every occurrence encoded cleanly.
            if off == total_bytes {
                self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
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
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                };
                // Any QName mismatch or nested child node disqualifies the flat scalar fast path.
                if ch.name != step.name || !ch.children.is_empty() {
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                }
                // Missing, nil, or unpopulated infoset states must use the general unparser.
                let ElementState::Value(ref val) = ch.state else {
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                };
                // Range/encoding incompatibilities fall back before touching `self.writer`.
                if !fixed_binary_value_fits_codec(&step.codec, val) {
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                }
                scan_idx = scan_idx.saturating_add(1);
            }
        }

        // Pre-scan succeeded: commit to the fast path and record a fused hit before writing bits.
        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);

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
    codec: &dfdl_core::schema::semantic::FixedBinaryScalarCodec,
    val: &dfdl_core::infoset::DfdlValue,
) -> bool {
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    use dfdl_core::schema::semantic::FixedBinaryScalarCodec;
    use dfdl_core::schema::types::TextJustification;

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
                let half = 1i128.checked_shl(u32::from(bits.saturating_sub(1))).unwrap_or(i128::MAX);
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
