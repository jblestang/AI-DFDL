//! `xs:sequence` model group framing, delimiters, and ordered/unordered member loops.
//!
//! This module implements the Semantic IR (SIR) sequence parser on `ParserEngine`:
//!
//! 1. **Framing and statement hooks** (`parse_sequence_term`, `parse_sequence_body`):
//!    parses optional `dfdl:initiator`, evaluates and pushes in-scope `dfdl:separator`
//!    and `dfdl:terminator` delimiters, dispatches layered or direct member execution,
//!    applies trailing separator suppression/consumption policies, matches
//!    `dfdl:terminator` (respecting document-final omission), applies trailing skip
//!    alignment, and evaluates sequence-level discriminators and asserts.
//! 2. **Ordered and unordered member execution** (`parse_sequence_members`,
//!    `parse_non_element_sequence_member`): iterates lowered `SequencePlan` members,
//!    tracks represented slots and trailing empty separator budgets across element
//!    arrays and nested model groups, and disambiguates shared outer delimiters.
//! 3. **Fused fixed-binary fast path** (`try_parse_fixed_binary_sequence`): decodes
//!    eligible unseparated, fixed-width binary sequences either via a zero-vtable
//!    contiguous byte-slice loop or a bit-level fallback loop without per-member
//!    framing overhead.
//!
//! # Framing and Delimiter Lifecycle
//!
//! ```text
//! parse_sequence_term
//!  └─ parse_sequence_body
//!      ├─ 1. parse_sequence_initiator         (MTA + initiator + initiatedContent PoU)
//!      ├─ 2. evaluate_and_push_sequence_delimiters
//!      │      ├─ push separator -> in_scope_delimiters
//!      │      └─ push terminator -> in_scope_terminators + in_scope_delimiters
//!      ├─ 3. layer transform OR parse_sequence_members -> trailing_empty_slots budget
//!      ├─ 4. apply_sequence_trailing_separator_policy (while own delims are in scope)
//!      ├─ 5. pop terminator, then pop separator (LIFO)
//!      ├─ 6. parse_sequence_terminator        (unless document-final omission applies)
//!      └─ 7. apply_term_trailing_skip         (only on Ok)
//!  └─ evaluate_discriminator / evaluate_asserts (including §9.5 on-error discriminator)
//! ```
//!
//! # Separator Suppression Policy Semantics
//!
//! - `Never`: every positional member slot requires its separator; empty/zero-bit members
//!   still require separators in the bitstream.
//! - `TrailingEmpty`: trailing separators corresponding to omitted trailing optional or
//!   empty members may be omitted, or if present, are consumed up to `trailing_empty_slots`.
//! - `TrailingEmptyStrict`: trailing empty members must not have trailing separators before
//!   group end; finding trailing separators raises a `Parse` error.
//! - `AnyEmpty`: any zero-bit/empty member may omit its separator anywhere in the sequence,
//!   and empty non-element groups without matched separators do not claim a positional slot.
//!
//! # Key Invariants
//!
//! - **Delimiter stack order**: a sequence pushes its separator before its terminator
//!   onto `in_scope_delimiters` and pops both before parsing its own terminator so
//!   the sequence terminator is never matched as an inner delimiter.
//! - **Enclosing sibling tracking**: `has_following_enclosing_sibling` is scoped
//!   per member and restored on exit or error so inner sequences know whether an
//!   enclosing delimiter follows.
//! - **Trailing-slot accounting**: `parse_sequence_members` returns `Ok(Some(k))` for
//!   a bounded trailing empty-slot budget `k`, or `Ok(None)` when an unbounded optional
//!   array or trailing empty model group makes the trailing separator count unbounded.
//! - **No-mutation fast-path fallback**: `try_parse_fixed_binary_sequence` validates
//!   all preconditions before reading bits or mutating `InfosetBuilder`.
//!
//! # Unordered Sequences and Layer Transforms
//!
//! - When `SequencePlan::kind == SequenceKind::Unordered`, `parse_sequence_members`
//!   delegates directly to `parse_unordered_sequence` (see `unordered.rs`), returning
//!   `Ok(None)` because unordered sequences manage separator slots per iteration.
//! - When the sequence carries a Daffodil `dfdlx:layer` extension (`extended_framing`),
//!   `parse_sequence_body` delegates member parsing to `parse_layered_sequence_body`
//!   while still owning the outer initiator, delimiter scope, trailing separator policy,
//!   terminator, and trailing skip.
//!
//! # Fused Fixed-Binary Sequence Fast Path
//!
//! Unseparated ordered sequences whose members are all fixed-width binary scalars or
//! fixed-count arrays compile a `FixedBinaryPlan`. When bit order, alignment, and
//! remaining bitstream length satisfy the plan's preconditions, `try_parse_fixed_binary_sequence`
//! decodes the entire sequence without per-member framing/checkpoint overhead—using either
//! a contiguous byte-slice loop (`peek_bytes`) or a bit-level fallback loop.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Asserts)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminators)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Leading and Trailing Skip)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Kind)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

// Use `alloc::borrow::Cow` so static delimiters borrow directly from the compiled schema (`no_std` safe).
extern crate alloc;
use alloc::borrow::Cow;

/// Evaluated `(separator, terminator)` delimiter pair for a sequence framing scope.
///
/// Static schema delimiters are borrowed (`Cow::Borrowed`) to avoid heap allocation,
/// while runtime-evaluated DFDL expressions produce owned strings (`Cow::Owned`).
type SequenceDelimiterPair<'a> = (Option<Cow<'a, str>>, Option<Cow<'a, str>>);

// Parser engine, error/result types, infoset builder, element separator context, and SIR schema types.
use super::super::ParserEngine;
use crate::element;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::InfosetBuilder;
use dfdl_sir::semantic::{DelimiterKind, SemanticTerm, SemanticTermKind, SequencePlan};
use dfdl_sir::types::{
    AlignmentKind, LengthUnits, NodeId, OccursCountKind, SeparatorPosition,
    SeparatorSuppressionPolicy, SequenceKind,
};

/// Read-only separator state passed when parsing a non-element sequence member
/// (nested sequence, choice, or group reference).
///
/// Bundling these fields avoids excessive parameter counts and keeps infix/prefix/postfix
/// slot accounting consistent with element members.
///
/// # Invariants
///
/// - `total_element_count` tracks non-empty represented occurrences across both element and
///   non-element members so infix separator gating remains uniform across mixed sequences.
/// - `represented_members_seen` counts prior slots including empty non-hidden model groups
///   per [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185).
struct SeqNonElemSepCtx<'a> {
    /// Evaluated sequence separator string, or `None` for unseparated sequences.
    sep_opt: Option<&'a str>,
    /// Positional placement of separators (`Prefix`, `Infix`, or `Postfix`).
    sep_pos: SeparatorPosition,
    /// Suppression policy governing omitted separators for zero-length members.
    sep_policy: SeparatorSuppressionPolicy,
    /// Whether this model-group member participates in a separator slot in the enclosing sequence.
    group_has_sep_slot: bool,
    /// Whether the member has a physical representation (false for pure hidden groups without representation).
    has_rep: bool,
    /// Cumulative logical element/group occurrences parsed in the sequence before this member.
    total_element_count: usize,
    /// Number of prior sequence members that occupied a represented separator slot (0-based index).
    represented_members_seen: usize,
}

/// Mutable per-member outcome returned by `parse_non_element_sequence_member`.
///
/// Captures whether the nested model group consumed bits, whether its slot separator
/// matched, and the updated running count of represented occurrences.
///
/// # Field Coupling
///
/// - `member_consumed_zero_bits` is `true` only when the reader's bit position after parsing
///   the child model group equals its pre-parse checkpoint (excluding any matched separator).
/// - `group_sep_matched` records whether either a leading (`Prefix`/`Infix`) or trailing
///   (`Postfix`) separator was matched for this slot, which determines slot representation
///   under `SeparatorSuppressionPolicy::AnyEmpty`.
struct SeqNonElemOutcome {
    /// `true` if the non-element member consumed 0 bits from the bitstream reader.
    member_consumed_zero_bits: bool,
    /// `true` if a prefix, infix, or postfix separator was matched for this group member.
    group_sep_matched: bool,
    /// Updated cumulative count of non-empty represented occurrences in the enclosing sequence.
    total_element_count: usize,
}

impl<'a> ParserEngine<'a> {
    /// Parses a `SemanticTermKind::Sequence` term including framing, layers, delimiters, members, and trailing skips.
    ///
    /// Executes the sequence body via `parse_sequence_body` and then evaluates sequence-level
    /// `dfdl:discriminator` and `dfdl:assert` statements according to DFDL evaluation order.
    /// On a non-fatal parse failure inside the sequence body, an expression discriminator is
    /// still evaluated against the partial infoset so enclosing points of uncertainty can be resolved.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `xs:sequence` model group.
    /// * `seq` - Compiled `SequencePlan` specifying kind, separator policy, and child members.
    /// * `builder` - Target `InfosetBuilder` receiving parsed child nodes.
    /// * `parent_initiated_content` - `true` when the enclosing sequence/choice sets `dfdl:initiatedContent='yes'`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when the sequence body and any attached statements succeed.
    ///
    /// # Errors
    ///
    /// Propagates framing, delimiter, member parse, assert, or discriminator errors as `DFDLError`.
    /// If the sequence body fails non-fatally and a discriminator raises a fatal error, that fatal
    /// error takes precedence; otherwise the original body error is returned.
    ///
    /// # Implementation Notes
    ///
    /// Sequence-level pattern asserts, expression asserts, and expression discriminators pass
    /// `None` as the simple-value argument because model groups carry no scalar value; XPath
    /// expressions evaluate against the sequence's child infoset nodes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    pub(crate) fn parse_sequence_term(
        &mut self,
        term: &'a SemanticTerm,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        // Parse framing, delimiters, and members before evaluating sequence-level statements.
        // Group-level discriminators and asserts observe the infoset built by the sequence body.
        let seq_res = self.parse_sequence_body(term, seq, builder, parent_initiated_content);
        // Fetch compiled statement flags (`dfdl:discriminator` / `dfdl:assert`) attached to this sequence.
        let stmt_plan = self.schema.statement_plan(term.id);
        let has_expr_disc = stmt_plan.is_some_and(|sp| sp.has_expr_discriminator);
        let has_asserts = stmt_plan.is_some_and(|sp| sp.has_pattern_asserts || sp.has_expr_asserts);
        if seq_res.is_ok() {
            // DFDL §9.5.1: Evaluate expression discriminator before expression asserts so a true
            // discriminator locks in the current PoU branch even if an assert subsequently fails.
            if has_expr_disc {
                self.evaluate_discriminator(term, None, builder)?;
            }
            // Evaluate pattern and expression asserts against the completed sequence infoset.
            if has_asserts {
                self.evaluate_asserts(term, None, builder)?;
            }
        } else if let Err(ref orig_err) = seq_res {
            // Fatal errors (e.g., internal invariant or fatal expression error) bypass PoU discrimination.
            if !orig_err.is_fatal() && has_expr_disc {
                // DFDL §9.5.2: A sequence expression discriminator still evaluates on a failed
                // sequence body against the partial infoset to discriminate enclosing PoUs.
                // Only propagate a fatal error from the discriminator; a normal false/non-fatal
                // discriminator result lets the original `seq_res` failure surface.
                if let Err(disc_err) = self.evaluate_discriminator(term, None, builder) {
                    if disc_err.is_fatal() {
                        return Err(disc_err);
                    }
                }
            }
        }
        // Discard the trailing empty separator budget; callers only need unit completion here.
        seq_res.map(|_| ())
    }

    /// Parses the full framed body of a sequence: initiator, in-scope delimiters,
    /// layered or direct members, trailing separator policy, terminator, and trailing skip.
    ///
    /// # Framing Order and Scope Discipline
    ///
    /// 1. Matches `dfdl:initiator` before activating sequence-internal delimiters.
    /// 2. Evaluates `dfdl:separator` and `dfdl:terminator` and pushes them onto the parser's
    ///    in-scope delimiter stacks, recording `outer_delims_len` as the boundary of enclosing
    ///    delimiters.
    /// 3. Executes either a Daffodil layer transform (`parse_layered_sequence_body`) or direct
    ///    member iteration (`parse_sequence_members`).
    /// 4. Applies trailing separator suppression/consumption while own delimiters are still in scope.
    /// 5. Pops terminator and separator in LIFO order, then matches `dfdl:terminator` unless
    ///    document-final terminator omission applies.
    /// 6. Applies trailing skip alignment on success.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `xs:sequence`.
    /// * `seq` - Lowered `SequencePlan` for this sequence.
    /// * `builder` - Target `InfosetBuilder`.
    /// * `parent_initiated_content` - Whether an enclosing group requires this sequence to have an initiator.
    ///
    /// # Returns
    ///
    /// Returns `Ok(Some(n))` or `Ok(None)` conveying the trailing empty separator allowance
    /// computed by `parse_sequence_members` (or `None` for layered/unordered sequences).
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` if initiator matching, delimiter evaluation, layer/member parsing,
    /// trailing separator suppression, terminator matching, or trailing skip alignment fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn parse_sequence_body(
        &mut self,
        term: &'a SemanticTerm,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<Option<usize>> {
        // Match the sequence's own initiator before pushing its internal delimiters into scope.
        // Note: leading skip/alignment for the sequence term was already handled by the caller.
        self.parse_sequence_initiator(term, builder, parent_initiated_content)?;
        let (eval_sep, eval_term) = self.evaluate_and_push_sequence_delimiters(term, builder)?;
        let sep_opt = eval_sep.as_deref();
        // Record the stack depth of enclosing delimiters before this sequence's separator/terminator
        // so `apply_sequence_trailing_separator_policy` can inspect `in_scope_delimiters[..outer_delims_len]`.
        let outer_delims_len = self
            .delim_scope
            .in_scope_delimiters
            .len()
            .saturating_sub(usize::from(eval_sep.is_some()))
            .saturating_sub(usize::from(eval_term.is_some()));
        let sep_pos = seq.separator_position;

        // Dispatch either to the Daffodil layer transform pipeline or direct bitstream member parsing.
        // Layers wrap/transform the underlying bitstream while keeping outer framing intact.
        let layer_opt = term
            .extended_framing(self.schema)
            .and_then(|fe| fe.layer.as_deref());
        let mut inner_seq_res = if let Some(layer_name) = layer_opt {
            self.parse_layered_sequence_body(term, seq, builder, layer_name, sep_opt)
        } else {
            self.parse_sequence_members(term, seq, builder, sep_opt, sep_pos, outer_delims_len)
        };

        // Enforce or consume trailing separators while the sequence's delimiters are still active,
        // so group-end lookahead sees both the sequence's separator and terminator.
        if let Some(ref sep) = eval_sep {
            self.apply_sequence_trailing_separator_policy(
                seq.separator_policy,
                sep,
                sep_pos,
                eval_term.as_deref(),
                outer_delims_len,
                &mut inner_seq_res,
            );
        }
        // Pop terminator first (LIFO order relative to push) so it does not shadow itself
        // during `parse_sequence_terminator`, and restore outer delimiter visibility on both Ok and Err.
        if eval_term.is_some() {
            let _ = self.delim_scope.in_scope_terminators.pop();
            let _ = self.delim_scope.in_scope_delimiters.pop();
        }
        // Pop separator after terminator to restore exact pre-sequence `in_scope_delimiters` depth.
        if eval_sep.is_some() {
            let _ = self.delim_scope.in_scope_delimiters.pop();
        }
        // Match the sequence terminator unless document-final terminator omission applies
        // (e.g., EOF reached on an optional final terminator per DFDL §12.2).
        if let Some(ref t) = eval_term {
            if inner_seq_res.is_ok() && !self.can_omit_document_final_terminator_sir(term) {
                if let Err(e) = self.parse_sequence_terminator(term, t) {
                    inner_seq_res = Err(e);
                }
            }
        }
        // Propagate any member/trailing-separator/terminator error before advancing past trailing skip.
        let seq_val = inner_seq_res?;
        // Per DFDL §12.1.3, trailing skip alignment bytes follow the sequence's closing terminator.
        self.apply_term_trailing_skip(term)?;
        Ok(seq_val)
    }

    /// Evaluates and matches `dfdl:initiator` for a sequence, enforcing `dfdl:initiatedContent`
    /// constraints and mandatory text alignment.
    ///
    /// Static delimiters are read directly from `Schema::delimiter_static` without heap
    /// allocation, whereas DFDL expression-valued initiators are evaluated against the current
    /// `InfosetBuilder` context. Under `dfdl:initiatedContent='yes'`, any initiator that is
    /// omitted or whose whitespace-separated token list includes `%ES;` is rejected as a
    /// schema definition error because it cannot unambiguously discriminate the branch.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `xs:sequence`.
    /// * `builder` - Infoset builder used as expression evaluation context for dynamic initiators.
    /// * `parent_initiated_content` - `true` when the enclosing group requires a non-empty initiator.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` if no initiator is defined or if the initiator matched in the bitstream.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition` if `parent_initiated_content` is `true` and the initiator
    ///   is undefined or can match the empty string (`%ES;`).
    /// - `DFDLErrorKind::Parse` if mandatory text alignment or literal delimiter matching fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    fn parse_sequence_initiator(
        &mut self,
        term: &'a SemanticTerm,
        builder: &InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        // Resolve static delimiter metadata first; fall back to runtime XPath evaluation if dynamic.
        let (eval_init, init_is_empty) = match self.schema.delimiter_static(term.framing.initiator)
        {
            Some(sd) => {
                // Initiated content cannot discriminate branches with an empty-matching initiator.
                if parent_initiated_content && sd.can_match_empty {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::RuntimeSde,
                        "Runtime Schema Definition Error: Sequence initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                }
                if sd.raw.is_empty() {
                    // Empty string initiator means no initiator framing is present on this sequence.
                    (None, true)
                } else {
                    // `sd.is_empty` is true only when every alternative in the list is `%ES;`.
                    (
                        Some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref())),
                        sd.is_empty,
                    )
                }
            }
            None if !term.framing.initiator.is_none() => {
                // Dynamic DFDL expression initiator: evaluate and check every whitespace-separated alternative.
                let evaluated = self.evaluate_delim_sir_cow(term, "initiator", None, builder)?;
                // Under `initiatedContent='yes'`, even one `%ES;` alternative in a delimiter list is invalid.
                let is_empty_init = evaluated.is_empty()
                    || evaluated
                        .split_whitespace()
                        .any(Self::delim_token_matches_empty);
                if parent_initiated_content && is_empty_init {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                        "Runtime Schema Definition Error: Sequence initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                }
                if evaluated.is_empty() {
                    // Treat empty runtime evaluation identically to an omitted initiator.
                    (None, true)
                } else {
                    // Track whether all tokens are `%ES;` so MTA alignment can be skipped up front.
                    let only_empty = Self::is_empty_only_delimiter(&evaluated);
                    (Some(evaluated), only_empty)
                }
            }
            None if parent_initiated_content => {
                // Enclosing dfdl:initiatedContent='yes' requires an explicit non-empty initiator.
                // Distinguish a runtime-empty evaluated property from a missing static definition.
                let msg = if term.framing.initiator_defined {
                    "Runtime Schema Definition Error: Sequence initiator evaluated to empty under dfdl:initiatedContent='yes'"
                } else {
                    "Schema Definition Error: Sequence under dfdl:initiatedContent='yes' must define dfdl:initiator"
                };
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::RuntimeSde, msg));
            }
            // No initiator defined and parent does not require initiated content.
            None => (None, true),
        };
        if let Some(ref init) = eval_init {
            // Checkpoint before MTA so alignment padding is rolled back if `%ES;` matches 0 bits.
            let pre_mta_cp = self.reader.checkpoint();
            if !init_is_empty {
                // Per DFDL §12.1.2, non-empty text delimiters require character-encoding alignment.
                let enc = self.eff_encoding_sir(term);
                self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
            }
            // Capture post-MTA bit position to detect whether `match_literal_delimiter` consumed 0 bits.
            let post_mta_pos = self.reader.position().0;
            self.match_literal_delimiter(init)?;
            // Roll back any alignment padding if the matched initiator alternative consumed 0 bits
            // (e.g., mixed list `START %ES;` where `%ES;` matched).
            if !init_is_empty && self.reader.position().0 == post_mta_pos {
                let _ = self.reader.rollback(pre_mta_cp);
            }
            // Resolve any enclosing PoU discriminator state associated with initiatedContent
            // (`is_element=false` because this term is a model group rather than an element).
            self.on_initiator_matched(false, parent_initiated_content);
        }
        Ok(())
    }

    /// Evaluates `dfdl:separator` and `dfdl:terminator` for a sequence and pushes any non-empty
    /// delimiters onto the parser's in-scope delimiter stacks.
    ///
    /// # Delimiter Stack Invariant
    ///
    /// Separator is pushed first onto `in_scope_delimiters`, followed by terminator (which is
    /// pushed onto both `in_scope_terminators` and `in_scope_delimiters`). Callers must pop in
    /// reverse (LIFO) order before matching the sequence's own terminator so the terminator does
    /// not shadow itself during lookahead.
    ///
    /// # Empty Separator vs. Empty Terminator Semantics
    ///
    /// - `dfdl:separator`: per DFDL §14.2.2, if defined on the sequence it must evaluate to a
    ///   non-empty, non-whitespace-only string (`SchemaDefinition` error otherwise).
    /// - `dfdl:terminator`: an empty string evaluation disables terminator framing (`None`).
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `xs:sequence`.
    /// * `builder` - Infoset builder used when evaluating dynamic delimiter expressions.
    ///
    /// # Returns
    ///
    /// Returns `Ok((eval_sep, eval_term))` containing the evaluated separator and terminator strings
    /// (empty terminators are normalized to `None`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `dfdl:separator` is present on the sequence
    /// but evaluates to empty or whitespace-only, or propagates expression evaluation errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    fn evaluate_and_push_sequence_delimiters(
        &mut self,
        term: &'a SemanticTerm,
        builder: &InfosetBuilder,
    ) -> DFDLResult<SequenceDelimiterPair<'a>> {
        // Evaluate dfdl:separator; per DFDL §14.2.2 a defined separator must not be empty/whitespace-only
        // (literal space separators must be written using DFDL character entities such as `%SP;` or `%WSP;`).
        let eval_sep = match self.schema.delimiter_static(term.framing.separator) {
            Some(sd) => {
                // Static separator composed solely of DFDL whitespace list separators is illegal.
                if sd.is_whitespace_only {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                        "Schema Definition Error: Property separator cannot be empty string (Non-empty string required)",
                    ));
                }
                Some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref()))
            }
            // Unseparated sequence (`DelimiterKind::None`): no separator delimiter to evaluate or push.
            None if matches!(term.framing.separator, DelimiterKind::None) => None,
            None => {
                // Dynamic separator expression: validate non-empty after trimming list-separating whitespace.
                let evaluated = self.evaluate_delim_sir_cow(term, "separator", None, builder)?;
                if evaluated.trim().is_empty() {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                        "Schema Definition Error: Property separator cannot be empty string (Non-empty string required)",
                    ));
                }
                Some(evaluated)
            }
        };
        // Evaluate dfdl:terminator; an empty terminator string means no terminating delimiter is active.
        let eval_term = match self.schema.delimiter_static(term.framing.terminator) {
            Some(sd) => {
                (!sd.raw.is_empty()).then_some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref()))
            }
            None if term.framing.terminator.is_none() => None,
            None => {
                // Dynamic terminator expression: empty string evaluates to `None` (no active terminator).
                let evaluated = self.evaluate_delim_sir_cow(term, "terminator", None, builder)?;
                if evaluated.is_empty() {
                    None
                } else {
                    Some(evaluated)
                }
            }
        };
        // Push separator before terminator using the sequence's effective encoding and `ignoreCase`
        // setting so inner delimited members scan against the complete active delimiter set.
        let mut pushed_sep = false;
        if let Some(ref sep) = eval_sep {
            let seq_enc = self.eff_encoding_sir(term);
            self.push_in_scope_delimiter(
                sep.clone().into_owned(),
                term.framing.ignore_case,
                seq_enc,
            )?;
            pushed_sep = !sep.is_empty();
        }
        // Push terminator to both the terminator stack (for precedence/lookahead) and delimiter stack.
        // Roll back the separator pushed above if reserving terminator/delimiter capacity fails.
        if let Some(ref t) = eval_term {
            let seq_enc = self.eff_encoding_sir(term);
            if let Err(err) = self.push_in_scope_terminator_and_delimiter(
                t.clone().into_owned(),
                term.framing.ignore_case,
                seq_enc,
            ) {
                if pushed_sep {
                    self.delim_scope.in_scope_delimiters.pop();
                }
                return Err(err);
            }
        }
        Ok((eval_sep, eval_term))
    }

    /// Enforces `trailingEmptyStrict` or consumes excess separators under `trailingEmpty`
    /// after all sequence members have been parsed.
    ///
    /// # Disambiguation With Enclosing Scopes
    ///
    /// When an inner sequence has no `dfdl:terminator`, uses `Prefix` or `Infix` separator
    /// positioning, has a following sibling in an enclosing group (`has_following_enclosing_sibling`),
    /// and shares the exact separator text with an outer delimiter in `in_scope_delimiters`
    /// (`[0..outer_delims_len]`), any separator immediately following the inner sequence belongs
    /// to the outer group and is left unconsumed.
    ///
    /// # Arguments
    ///
    /// * `separator_policy` - Active `dfdl:separatorSuppressionPolicy` on the sequence.
    /// * `sep` - Evaluated non-empty separator pattern string.
    /// * `sep_pos` - Sequence `dfdl:separatorPosition` (`Prefix`, `Infix`, or `Postfix`).
    /// * `eval_term` - Sequence's own evaluated terminator, if any.
    /// * `outer_delims_len` - Slice prefix length of `in_scope_delimiters` belonging to enclosing scopes.
    /// * `inner_seq_res` - Mutable result from `parse_sequence_members`; carries `Option<usize>`
    ///   trailing empty separator allowance and is updated to `Err` on `trailingEmptyStrict` violation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    fn apply_sequence_trailing_separator_policy(
        &mut self,
        separator_policy: SeparatorSuppressionPolicy,
        sep: &str,
        sep_pos: SeparatorPosition,
        eval_term: Option<&str>,
        outer_delims_len: usize,
        inner_seq_res: &mut DFDLResult<Option<usize>>,
    ) {
        // When unterminated and non-postfix, an identical outer delimiter belongs to the enclosing
        // sibling/parent rather than being a suppressed trailing separator of this inner sequence
        // (e.g., an inner `(a, b)` infix group inside an outer `,`-separated sequence).
        let outer_shares_sep = self.has_following_enclosing_sibling
            && sep_pos != SeparatorPosition::Postfix
            && eval_term.is_none()
            && self
                .delim_scope
                .in_scope_delimiters
                .get(..outer_delims_len)
                .is_some_and(|ds| ds.iter().any(|d| d.text == sep));
        // Under trailingEmptyStrict, any remaining separator run before group end is a parse error.
        // (`AnyEmpty` allows arbitrary omitted/present empty slots and `Never` already matched every slot.)
        if separator_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
            && !outer_shares_sep
            && inner_seq_res.is_ok()
        {
            match self.peek_one_or_more_separators_to_group_end(sep) {
                Ok(true) => {
                    *inner_seq_res = Err(DFDLError::parse_static(dfdl_core::ParseKind::SeparatorMismatch,
                        "Parse Error: Trailing separators found with trailingEmptyStrict separatorSuppressionPolicy",
                    ));
                }
                Ok(false) => {}
                Err(e) => {
                    *inner_seq_res = Err(e);
                    return;
                }
            }
        }
        // Under trailingEmpty, greedily consume trailing separators up to the bounded empty-slot budget
        // (`None` permits unbounded trailing separators from an unbounded optional array or empty group).
        if !sep.is_empty()
            && separator_policy == SeparatorSuppressionPolicy::TrailingEmpty
            && !outer_shares_sep
            && inner_seq_res.is_ok()
        {
            let has_trailing = match self.peek_one_or_more_separators_to_group_end(sep) {
                Ok(b) => b,
                Err(e) => {
                    *inner_seq_res = Err(e);
                    return;
                }
            };
            if !has_trailing {
                return;
            }
            // Extract `Option<usize>` budget without altering `inner_seq_res` (`Ok(Some(n))` or `Ok(None)`).
            let mut remaining_seps = inner_seq_res.as_ref().ok().copied().flatten();
            while !self.reader.is_eof() {
                // Stop once the static/dynamic empty-slot budget reaches 0 so outer delimiters remain unconsumed.
                if remaining_seps == Some(0) {
                    break;
                }
                // Stop immediately if the sequence's own terminator begins here.
                if let Some(t) = eval_term {
                    if self.peek_literal_delimiter(t) {
                        break;
                    }
                }
                if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                    // Never consume zero-length `%ES;` matches (prevents infinite loop) or a
                    // separator shadowed by a longer in-scope terminator (DFDL §12.2 longest match).
                    if sep_len == 0 || self.is_in_scope_terminator_longer(sep_len) {
                        break;
                    }
                    // Consume the trailing separator and decrement the remaining empty-slot budget if bounded.
                    if let Err(e) = self.match_literal_delimiter(sep) {
                        if e.is_fatal() {
                            *inner_seq_res = Err(e);
                            return;
                        }
                        // Break on non-fatal mismatch to prevent infinite loop when cursor stalls (`AUD-M04`).
                        break;
                    }
                    if let Some(ref mut rem) = remaining_seps {
                        *rem = rem.saturating_sub(1);
                    }
                } else {
                    // No more matching trailing separators at the current bitstream offset.
                    break;
                }
            }
        }
    }

    /// Aligns for mandatory text alignment and matches the sequence's `dfdl:terminator`.
    ///
    /// When the terminator pattern can only match empty (`%ES;`), mandatory text alignment and
    /// bit-order verification are bypassed. For mixed or non-empty patterns, automatic alignment
    /// advances to the encoding's character boundary before matching, and any alignment padding
    /// is rolled back if the matched delimiter alternative consumed 0 bits.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `xs:sequence`.
    /// * `terminator` - Non-empty evaluated terminator pattern string.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` once the terminator has been consumed from the bitstream.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if mandatory alignment, bit-order verification, or
    /// literal terminator matching fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    fn parse_sequence_terminator(
        &mut self,
        term: &SemanticTerm,
        terminator: &str,
    ) -> DFDLResult<()> {
        let term_is_empty = Self::is_empty_only_delimiter(terminator);
        let pre_mta_cp = self.reader.checkpoint();
        // Skip MTA and bit-order enforcement when the terminator can only match empty (`%ES;`).
        if !term_is_empty {
            let enc = self.eff_encoding_sir(term);
            // Automatic alignment advances to the encoding's mandatory text boundary before
            // checking bit order; manual alignment verifies the stream is already aligned after.
            if term.framing.alignment_kind == AlignmentKind::Automatic {
                self.align_mandatory_text(&enc)?;
            }
            self.ensure_bit_order(term.framing.bit_order)?;
            if term.framing.alignment_kind == AlignmentKind::Manual {
                self.check_mandatory_alignment(&enc)?;
            }
        }
        let post_mta_pos = self.reader.position().0;
        self.match_own_terminator(terminator)?;
        // Roll back MTA alignment bits if the matched terminator alternative was zero-length (`%ES;`).
        if !term_is_empty && self.reader.position().0 == post_mta_pos {
            let _ = self.reader.rollback(pre_mta_cp);
        }
        Ok(())
    }

    /// Parses all child members of a sequence in ordered or unordered mode, tracking separator
    /// positions, represented slots, and trailing empty-separator allowances.
    ///
    /// # Ordered Execution Overview
    ///
    /// 1. Fast-paths `SequenceKind::Unordered` to `parse_unordered_sequence`.
    /// 2. Attempts the Phase B fused fixed-binary decoder when `sep_opt.is_none()`.
    /// 3. Iterates `seq.members` in schema order, scoping `has_following_enclosing_sibling` and
    ///    temporarily removing any trailing infix separator from `in_scope_delimiters` on the
    ///    final scalar member when `drop_trailing_infix_sep` holds.
    /// 4. Dispatches elements via `parse_element_with_separators` and model groups via
    ///    `parse_non_element_sequence_member`, updating `represented_members_seen`,
    ///    `total_element_count`, and the running `trailing_empty_slots` budget.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic sequence term.
    /// * `seq` - Lowered sequence plan containing ordered child members.
    /// * `builder` - Target infoset builder receiving parsed events.
    /// * `sep_opt` - Evaluated separator string, if defined on the sequence.
    /// * `sep_pos` - Positional mode for separator parsing (`Prefix`, `Infix`, or `Postfix`).
    /// * `outer_delims_len` - Number of delimiter entries in `in_scope_delimiters` belonging
    ///   to enclosing scopes (passed through to unordered sequence execution).
    ///
    /// # Returns
    ///
    /// On success, returns `Ok(max_trailing_empty_seps)` where `Some(n)` bounds
    /// remaining trailing separators permitted under `trailingEmpty` (or `None`
    /// if an unbounded trailing optional array/group was present), or a `DFDLError`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if a compiled member `NodeId` is missing from
    /// the schema graph, or propagates member parsing and separator errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    pub(crate) fn parse_sequence_members(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: SeparatorPosition,
        outer_delims_len: usize,
    ) -> DFDLResult<Option<usize>> {
        // Delegate unordered sequences to the permutation/occurrence loop; trailing empty budget is N/A.
        if seq.kind == SequenceKind::Unordered {
            self.parse_unordered_sequence(
                term,
                seq,
                builder,
                crate::element::UnorderedSeqSepOpts {
                    sep_opt,
                    sep_pos,
                    sep_policy: seq.separator_policy,
                    outer_delims_len,
                },
            )?;
            return Ok(None);
        }
        // Delegate ordered sequences with `dfdl:floating="yes"` elements to the floating parser (GFD.240 §14.4).
        if seq.has_floating_members {
            self.parse_floating_sequence(
                term,
                seq,
                builder,
                crate::element::UnorderedSeqSepOpts {
                    sep_opt,
                    sep_pos,
                    sep_policy: seq.separator_policy,
                    outer_delims_len,
                },
            )?;
            return Ok(None);
        }
        // Attempt the Phase B fused fixed-binary sequence decoder when no separator is present.
        // Fixed-binary sequences have fixed non-zero occurrence counts and never leave trailing empty slots.
        if sep_opt.is_none() && self.try_parse_fixed_binary_sequence(term, builder)? {
            return Ok(Some(0));
        }
        // Pre-reserve infoset child slots to minimize reallocations for wide sequences (capped at 64).
        builder.reserve_current_children(seq.members.len().min(64));
        let seq_initiated_content = seq.initiated_content;
        // Total non-empty represented occurrences parsed so far across all sequence members.
        let mut total_element_count: usize = 0;
        // Number of sequence members that claimed a positional separator slot (0-based for next member).
        let mut represented_members_seen: usize = 0;
        // Maximum trailing suppressed separators still permitted after the last non-empty member.
        // Starts at `Some(0)` and updates after each represented member's tail consumption.
        let mut trailing_empty_slots: Option<usize> = Some(0);
        let sep_policy = seq.separator_policy;
        // Save caller's sibling context so we can restore it cleanly after looping or on early error.
        let prev_following_sibling = self.has_following_enclosing_sibling;
        for mp in &seq.members {
            let member_id = mp.member_id;
            // Resolve the child `SemanticTerm`; missing IDs indicate a compiler/SIR lowering bug.
            let member_term = self.schema.semantic_term(member_id).ok_or_else(|| {
                DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Sequence member NodeId missing from compiled schema graph",
                )
            })?;
            // Precomputed per-member representation and separator-slot flags from sequence lowering:
            // - `has_rep`: true unless hidden/non-represented without physical bitstream presence.
            // - `is_empty_non_hidden_seq`: empty non-hidden group still reserves a positional slot.
            // - `group_has_sep_slot`: non-element member participates in sequence separator framing.
            // - `has_following_rep_in_seq`: at least one subsequent member in this sequence has representation.
            // - `drop_trailing_infix_sep`: whether to hide the sequence separator on the final scalar member.
            let has_rep = mp.has_representation;
            let is_empty_non_hidden_seq = mp.is_empty_non_hidden_seq;
            let group_has_sep_slot = mp.group_has_sep_slot;
            let has_following_rep_in_seq = mp.has_following_rep_in_seq;
            let drop_trailing_infix_sep = mp.drop_trailing_infix_sep;
            let is_last_member = !has_following_rep_in_seq;
            // Inform nested groups/elements whether any represented sibling follows either here or in an outer group.
            let member_has_following_rep = prev_following_sibling || has_following_rep_in_seq;
            self.has_following_enclosing_sibling = member_has_following_rep;
            let mut removed_sep_entry = None;
            // Daffodil TDML parity (Facets.tdml::scalarElementsExtra): 1-member infix sequence
            // keeps `,` in scope for its scalar member; >1-member removes it for the final scalar
            // so the trailing delimiter is not treated as an in-scope delimiter of the last field.
            if seq.members.len() > 1
                && has_rep
                && is_last_member
                && drop_trailing_infix_sep
                && sep_pos == SeparatorPosition::Infix
            {
                if let Some(sep) = sep_opt {
                    // Remove the innermost matching separator entry and keep it to push back below.
                    if let Some(pos) = self
                        .delim_scope
                        .in_scope_delimiters
                        .iter()
                        .rposition(|d| d.text == sep)
                    {
                        removed_sep_entry = Some(self.delim_scope.in_scope_delimiters.remove(pos));
                    }
                }
            }

            // Initialize per-member loop outcome flags prior to element vs. model-group dispatch:
            // - `element_produced_slot`: element claimed a positional separator slot in the sequence.
            // - `elem_slots_processed`: total physical slots consumed (parsed + suppressed + stopValue).
            // - `member_consumed_zero_bits`: true iff reader bit position did not advance during the member.
            // - `group_sep_matched`: true iff a non-element member consumed a leading or postfix separator.
            let mut element_produced_slot = false;
            let mut elem_slots_processed: usize = 0;
            let mut member_consumed_zero_bits = false;
            let mut group_sep_matched = false;
            // Snapshot absolute bit position before member parsing to detect zero-bit representations.
            let pre_member_bit_pos = self.reader.position().0;
            let member_res = match &member_term.kind {
                SemanticTermKind::SimpleElement { occurrence, .. }
                | SemanticTermKind::ComplexElement { occurrence, .. } => {
                    // Element members handle per-occurrence separators and array bounds inside `parse_element_with_separators`.
                    // Pass sequence alignment, bit order, running occurrence total, and 0-based slot index.
                    self.parse_element_with_separators(
                        member_term,
                        builder,
                        element::SeparatorParseContext {
                            sep_opt,
                            sep_pos,
                            sep_policy,
                            seq_alignment_kind: term.framing.alignment_kind,
                            seq_bit_order: term.framing.bit_order,
                            total_element_count,
                            member_idx: represented_members_seen,
                            is_last_member,
                            parent_initiated_content: seq_initiated_content,
                        },
                    )
                    .map(|(occurrences_parsed, slots_processed)| {
                        // Record total physical slots processed (including suppressed/stop slots) and zero-bit status.
                        elem_slots_processed = slots_processed;
                        member_consumed_zero_bits = self.reader.position().0 == pre_member_bit_pos;
                        // A stopValue array always consumes a physical stop-token slot even with 0 logical items,
                        // and non-anyEmpty implicit elements reserve a positional slot even when absent/empty.
                        element_produced_slot = occurrences_parsed > 0
                            || occurrence.occurs_count_kind == OccursCountKind::StopValue
                            || (sep_policy != SeparatorSuppressionPolicy::AnyEmpty
                                && occurrence.occurs_count_kind == OccursCountKind::Implicit);
                        // Accumulate parsed logical element occurrences only for represented members.
                        if has_rep {
                            total_element_count =
                                total_element_count.saturating_add(occurrences_parsed);
                        }
                    })
                }
                _ => {
                    // Model-group members (nested sequence, choice, or group-ref) use explicit pre/post slot separator checks.
                    let mut outcome = SeqNonElemOutcome {
                        member_consumed_zero_bits,
                        group_sep_matched,
                        total_element_count,
                    };
                    let r = self.parse_non_element_sequence_member(
                        term,
                        seq_initiated_content,
                        member_id,
                        builder,
                        &SeqNonElemSepCtx {
                            sep_opt,
                            sep_pos,
                            sep_policy,
                            group_has_sep_slot,
                            has_rep,
                            total_element_count,
                            represented_members_seen,
                        },
                        &mut outcome,
                    );
                    // Copy updated group-member flags back into the loop state.
                    member_consumed_zero_bits = outcome.member_consumed_zero_bits;
                    group_sep_matched = outcome.group_sep_matched;
                    total_element_count = outcome.total_element_count;
                    r
                }
            };

            // Always restore temporarily popped trailing infix separator before propagating `member_res`.
            // Note: `try_push` pushes back onto `in_scope_delimiters` at the same relative depth.
            if let Some(entry) = removed_sep_entry {
                let _ = dfdl_core::util::try_push(&mut self.delim_scope.in_scope_delimiters, entry);
            }
            if member_res.is_err() {
                // Restore enclosing sibling state before unwinding via `?`.
                self.has_following_enclosing_sibling = prev_following_sibling;
            }
            member_res?;

            // Determine whether this member occupies a positional separator slot for subsequent infix members:
            // - Elements: only if represented and `element_produced_slot` (parsed >0, stopValue, or non-anyEmpty implicit).
            // - Non-elements under `anyEmpty`: excluded if 0 bits consumed, no separator matched, and not an empty non-hidden seq.
            // - Other non-elements: represented or non-hidden empty model groups claim a positional slot (DFDL §14.2).
            let count_as_represented = if member_term.is_element() {
                has_rep && element_produced_slot
            } else if sep_policy == SeparatorSuppressionPolicy::AnyEmpty
                && member_consumed_zero_bits
                && !group_sep_matched
                && !is_empty_non_hidden_seq
            {
                // Under `anyEmpty`, a zero-bit group with no matched separator leaves no slot trace.
                false
            } else {
                // DFDL §14.2: a non-hidden empty model group still reserves a positional separator slot.
                has_rep || is_empty_non_hidden_seq
            };
            if count_as_represented {
                represented_members_seen = represented_members_seen.saturating_add(1);
            }
            // Update the trailing empty separator allowance across consecutive zero-bit tail members.
            // Any member that consumes >0 bits resets the allowance to its own unused optional slots;
            // consecutive zero-bit members accumulate so trailing suppressed slots sum cleanly.
            if has_rep {
                match &member_term.kind {
                    SemanticTermKind::SimpleElement { occurrence, .. }
                    | SemanticTermKind::ComplexElement { occurrence, .. } => {
                        // Compute remaining optional/suppressed slots for this element's upper bound.
                        let tail_slots = match occurrence.max_occurs {
                            None => match occurrence.occurs_count_kind {
                                // Fixed/expression counts know their exact occurrence count at runtime.
                                OccursCountKind::Fixed | OccursCountKind::Expression => Some(0),
                                // Unbounded parsed/implicit/stopValue arrays allow unbounded trailing empty slots.
                                _ => None,
                            },
                            // Bounded array/optional element: remaining slots below `max_occurs`.
                            Some(max) => Some(max.saturating_sub(elem_slots_processed)),
                        };
                        if !member_consumed_zero_bits {
                            // Member consumed input, so earlier empty slots are no longer trailing.
                            trailing_empty_slots = tail_slots;
                        } else {
                            // Member consumed 0 bits, so its tail slots add onto the running trailing budget.
                            // `None` propagates whenever either term permits unbounded trailing empty slots.
                            trailing_empty_slots = match (trailing_empty_slots, tail_slots) {
                                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                                _ => None,
                            };
                        }
                    }
                    _ => {
                        // Non-empty model group resets trailing empty slots; empty group makes tail unbounded
                        // because nested group members may themselves absorb arbitrary trailing separators.
                        if !member_consumed_zero_bits {
                            trailing_empty_slots = Some(0);
                        } else {
                            trailing_empty_slots = None;
                        }
                    }
                }
            }
        }
        self.has_following_enclosing_sibling = prev_following_sibling;
        // An infix sequence with 0 parsed elements has at most N-1 separators for N empty slots
        // because infix separators appear only *between* adjacent slots.
        let max_trailing_seps = if sep_pos == SeparatorPosition::Infix && total_element_count == 0 {
            trailing_empty_slots.map(|k| k.saturating_sub(1))
        } else {
            trailing_empty_slots
        };
        Ok(max_trailing_seps)
    }

    /// Parses a non-element sequence member (nested sequence, choice, or group reference)
    /// together with its enclosing prefix, infix, or postfix separator slot.
    ///
    /// # Four-Phase Execution
    ///
    /// 1. **Leading separator** (`Prefix` or `Infix` after a prior slot): aligns mandatory text,
    ///    checks longest-match terminator precedence, and consumes the separator if present (or
    ///    fails immediately under `SeparatorSuppressionPolicy::Never`).
    /// 2. **Speculative member parse**: checkpoints reader, builder, and scope stacks, then
    ///    parses the child term. On error, only scope stacks are rolled back so enclosing
    ///    `§9.5` on-error discriminators can still inspect the partial infoset.
    /// 3. **Suppression invariant checks**: under `TrailingEmptyStrict`, rejects a matched
    ///    leading separator on a zero-bit, zero-infoset member at group end; under suppression
    ///    policies, rolls back and fails if a suppressed leading separator was followed by a
    ///    non-zero-bit member.
    /// 4. **Trailing separator** (`Postfix`): enforces mandatory vs. optional trailing separator
    ///    consumption and increments `total_element_count` when the represented group consumed bits.
    ///
    /// # Arguments
    ///
    /// * `term` - Enclosing `xs:sequence` semantic term (provides encoding, alignment, and bit order).
    /// * `seq_initiated_content` - `true` if the enclosing sequence sets `dfdl:initiatedContent='yes'`.
    /// * `member_id` - `NodeId` of the non-element child term to parse.
    /// * `builder` - Target `InfosetBuilder`.
    /// * `sep_ctx` - Read-only separator context for this member slot.
    /// * `outcome` - Mutable outcome populated with zero-bit status, matched separator flag, and count.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when the child group and any required separator succeed.
    ///
    /// # Errors
    ///
    /// - Propagates child group parse errors (after rolling back delimiter/variable scope stacks
    ///   while keeping partial infoset intact for enclosing §9.5 on-error discriminators).
    /// - Returns `DFDLErrorKind::Parse` on missing required separators, longer in-scope terminators,
    ///   or empty group members with trailing separators under `trailingEmptyStrict`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186)
    fn parse_non_element_sequence_member(
        &mut self,
        term: &SemanticTerm,
        seq_initiated_content: bool,
        member_id: NodeId,
        builder: &mut InfosetBuilder,
        sep_ctx: &SeqNonElemSepCtx<'_>,
        outcome: &mut SeqNonElemOutcome,
    ) -> DFDLResult<()> {
        let member_consumed_zero_bits = &mut outcome.member_consumed_zero_bits;
        let group_sep_matched = &mut outcome.group_sep_matched;
        let total_element_count = &mut outcome.total_element_count;
        let mut sep_matched = false;
        // Phase 1: Match leading separator when `group_has_sep_slot` applies in Prefix or non-first Infix mode.
        // In Infix mode, only members after at least one represented element or group slot need a leading separator.
        if sep_ctx.group_has_sep_slot {
            if let Some(sep) = sep_ctx.sep_opt {
                if sep_ctx.sep_pos == SeparatorPosition::Prefix
                    || (sep_ctx.sep_pos == SeparatorPosition::Infix
                        && (sep_ctx.total_element_count > 0
                            || sep_ctx.represented_members_seen > 0))
                {
                    // Checkpoint reader prior to MTA alignment so failed/suppressed separators leave no side effect.
                    let pre_sep_mta_cp = self.reader.checkpoint();
                    let sep_is_empty = Self::is_empty_only_delimiter(sep);
                    let mut mta_blocked = false;
                    // Enforce or check mandatory text alignment before matching non-empty separators.
                    if !sep_is_empty {
                        let seq_enc = self.eff_encoding_sir(term);
                        if term.framing.alignment_kind == AlignmentKind::Automatic {
                            // Automatic alignment advances the reader to the separator's character boundary.
                            self.align_mandatory_text(&seq_enc)?;
                        } else if let Err(e) = self.check_mandatory_alignment(&seq_enc) {
                            // Under suppression policies or `%ES;` alternatives, defer failure to member check;
                            // under `Never` without `%ES;`, manual misalignment fails immediately.
                            if sep.split_whitespace().any(Self::delim_token_matches_empty)
                                || sep_ctx.sep_policy != SeparatorSuppressionPolicy::Never
                            {
                                mta_blocked = true;
                            } else {
                                return Err(e);
                            }
                        }
                    }
                    // Longer enclosing/own terminators take precedence over shorter separators (DFDL §12.2).
                    let longer_term_blocks_sep = if !mta_blocked {
                        self.peek_delimiter_match_length(sep)
                            .is_some_and(|sep_len| self.is_in_scope_terminator_longer(sep_len))
                    } else {
                        false
                    };
                    if mta_blocked && sep.split_whitespace().any(Self::delim_token_matches_empty) {
                        // Manual alignment failed, so match `%ES;` at the pre-MTA position without consuming bits.
                        let _ = self.reader.rollback(pre_sep_mta_cp);
                        sep_matched = true;
                        *group_sep_matched = true;
                    } else if !mta_blocked
                        && !longer_term_blocks_sep
                        && self.peek_literal_delimiter(sep)
                    {
                        // Verify bit order before consuming a non-empty text separator.
                        if !sep_is_empty {
                            self.ensure_bit_order(term.framing.bit_order)?;
                        }
                        let post_mta_pos = self.reader.position().0;
                        self.match_literal_delimiter(sep).map_err(|e| {
                            // Never downgrade fatal errors (e.g. `ImplementationLimit`, `SchemaDefinition`).
                            if e.is_fatal() {
                                return e;
                            }
                            DFDLError::parse(
                                dfdl_core::ParseKind::DelimiterMismatch,
                                &alloc::format!("seq prefix/infix sep failed: {}", e),
                            )
                        })?;
                        // Undo MTA alignment if a zero-length separator token (`%ES;`) matched.
                        if !sep_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_sep_mta_cp);
                        }
                        sep_matched = true;
                        *group_sep_matched = true;
                    } else if sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never {
                        // Under `never`, a missing or terminator-blocked separator is immediately fatal to this sequence.
                        if longer_term_blocks_sep {
                            return Err(DFDLError::parse_static(dfdl_core::ParseKind::SeparatorMismatch,
                                "Delimiter mismatch: in-scope terminator matches longer than separator",
                            ));
                        }
                        // Render `%SP;` as a literal space in user-facing diagnostic text.
                        let disp_sep = if sep == "%SP;" { " " } else { sep };
                        return Err(DFDLError::parse(dfdl_core::ParseKind::SeparatorMismatch,
                            &alloc::format!(
                                "Parse Error: Separator '{}' not found (seq prefix/infix sep failed: [Parse]: Delimiter mismatch in bitstream: delimiter='{}'; Schema context: sequence)",
                                disp_sep, sep
                            ),
                        )
                        .with_schema_context());
                    } else {
                        // Suppressed separator: roll back any MTA skip before speculatively parsing the member.
                        let _ = self.reader.rollback(pre_sep_mta_cp);
                    }
                }
            }
        }

        // Phase 2: Tentatively parse the non-element member (e.g. child sequence, choice, or group-ref).
        // Per DFDL v1.0 §14.2.3, if a separator is omitted under a suppression policy
        // (such as trailingEmpty or anyEmpty), the omitted separator is only valid if the
        // component evaluates to an empty representation (consumes zero bits).
        let pre_cp = self.checkpoint_state(builder);
        // Only propagate `parent_initiated_content` when this group member has representation.
        let res = self.parse_term_with_initiated_parent(
            member_id,
            builder,
            seq_initiated_content && sep_ctx.has_rep,
        );
        if let Err(e) = res {
            // P1-7: Preserve partial infoset/variables for enclosing §9.5.2 on-error
            // discriminators; enclosing Choice / Element / Unordered callers restore checkpoints.
            self.rollback_scope_stacks(&pre_cp);
            return Err(e);
        }

        // Compare post-member reader bit position against `pre_cp` to detect empty representation.
        let post_term_cp = self.reader.checkpoint();
        let member_consumed_zero = post_term_cp.bit_position == pre_cp.reader_cp.bit_position;
        *member_consumed_zero_bits = member_consumed_zero;
        // Phase 3a: Under `trailingEmptyStrict`, reject a matched prefix/infix separator followed by a
        // zero-bit, zero-infoset group member when only separators remain until group end.
        // Note: if the member appended infoset nodes (e.g., an empty-rep default/computed element),
        // `builder.checkpoint() != pre_cp.builder_cp` permits the trailing separator.
        if sep_matched
            && member_consumed_zero
            && builder.checkpoint() == pre_cp.builder_cp
            && sep_ctx.sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
            && (self.reader.is_eof()
                || match sep_ctx.sep_opt {
                    Some(s) => self.peek_only_separators_to_group_end(s)?,
                    None => false,
                })
        {
            // Roll back the matched separator and any scope changes before reporting the strict parse error.
            self.rollback_state(builder, &pre_cp)?;
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::SeparatorMismatch,
                "Parse Error: Trailing separator found with empty group member under trailingEmptyStrict separatorSuppressionPolicy",
            ));
        }
        // Phase 3b: If prefix/infix separator was suppressed/absent, the member must have consumed 0 bits;
        // consuming >0 bits without a required leading separator rolls back and fails the sequence.
        if !sep_matched
            && !member_consumed_zero
            && sep_ctx.sep_opt.is_some_and(|s| !s.is_empty())
            && (sep_ctx.sep_pos == SeparatorPosition::Prefix
                || (sep_ctx.sep_pos == SeparatorPosition::Infix
                    && (sep_ctx.total_element_count > 0 || sep_ctx.represented_members_seen > 0)))
        {
            // Undo the child group's reader/infoset mutations before raising the missing-separator error.
            self.rollback_state(builder, &pre_cp)?;
            let sep_str = sep_ctx.sep_opt.unwrap_or_default();
            let disp_sep = if sep_str == "%SP;" { " " } else { sep_str };
            return Err(DFDLError::parse(dfdl_core::ParseKind::SeparatorMismatch,
                &alloc::format!(
                    "Parse Error: Separator '{}' not found (seq prefix/infix sep failed: [Parse]: Delimiter mismatch in bitstream: delimiter='{}'; Schema context: sequence)",
                    disp_sep, sep_str
                ),
            )
            .with_schema_context());
        }

        // Phase 4: Match trailing postfix separator (if configured) and update represented occurrence count.
        if sep_ctx.group_has_sep_slot {
            if let Some(sep) = sep_ctx.sep_opt {
                // Postfix separator is mandatory when the member is non-empty, policy is `never`,
                // or non-trailing content follows before group end under trailing-empty policies.
                let must_have_postfix_sep = !member_consumed_zero
                    || sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
                    || (matches!(
                        sep_ctx.sep_policy,
                        SeparatorSuppressionPolicy::TrailingEmpty
                            | SeparatorSuppressionPolicy::TrailingEmptyStrict
                    ) && !(self.reader.is_eof()
                        || self.peek_only_separators_to_group_end(sep)?));
                // Enter postfix matching only for non-empty-only separators when mandatory or optionally present.
                if sep_ctx.sep_pos == SeparatorPosition::Postfix
                    && !Self::is_empty_only_delimiter(sep)
                    && (must_have_postfix_sep
                        || (!(sep_ctx.sep_policy
                            == SeparatorSuppressionPolicy::TrailingEmptyStrict
                            && self.peek_one_or_more_separators_to_group_end(sep)?)
                            && {
                                // Optionally consume a postfix separator on an empty member when present and allowed;
                                // skip under `trailingEmptyStrict` when trailing separators run to group end so the
                                // sequence-level trailing policy flags the strict violation instead of swallowing it.
                                let pre_post_mta_cp = self.reader.checkpoint();
                                let seq_enc = self.eff_encoding_sir(term);
                                // Check whether mandatory text alignment succeeds before peeking for `sep`.
                                let mta_ok =
                                    if term.framing.alignment_kind == AlignmentKind::Automatic {
                                        self.align_mandatory_text(&seq_enc)?;
                                        true
                                    } else {
                                        self.check_mandatory_alignment(&seq_enc).is_ok()
                                    };
                                // Do not treat `sep` as present if a longer active terminator wins at this offset.
                                let sep_not_blocked = !self
                                    .peek_delimiter_match_length(sep)
                                    .is_some_and(|l| self.is_in_scope_terminator_longer(l));
                                if mta_ok && sep_not_blocked && self.peek_literal_delimiter(sep) {
                                    true
                                } else {
                                    // Roll back any automatic MTA advance when the optional postfix separator is absent.
                                    let _ = self.reader.rollback(pre_post_mta_cp);
                                    false
                                }
                            }))
                {
                    // Checkpoint prior to MTA alignment so empty-alternative (`%ES;`) matches leave no padding.
                    let pre_mta_cp = self.reader.checkpoint();
                    let mut skip_match_empty = false;
                    let seq_enc = self.eff_encoding_sir(term);
                    // Align text encoding and verify bit order prior to matching the postfix separator.
                    if term.framing.alignment_kind == AlignmentKind::Automatic {
                        self.align_mandatory_text(&seq_enc)?;
                    }
                    self.ensure_bit_order(term.framing.bit_order)?;
                    if term.framing.alignment_kind == AlignmentKind::Manual {
                        if let Err(e) = self.check_mandatory_alignment(&seq_enc) {
                            // Allow `%ES;` fallback when manual alignment check fails.
                            if sep.split_whitespace().any(Self::delim_token_matches_empty) {
                                let _ = self.reader.rollback(pre_mta_cp);
                                skip_match_empty = true;
                            } else {
                                // Manual alignment failed and separator has no `%ES;` alternative.
                                return Err(e);
                            }
                        }
                    }
                    if !skip_match_empty {
                        // Enforce DFDL §12.2 longest-delimiter rule against active terminators.
                        if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                            if self.is_in_scope_terminator_longer(sep_len) {
                                return Err(DFDLError::parse_static(dfdl_core::ParseKind::SeparatorMismatch,
                                    "Delimiter mismatch: in-scope terminator matches longer than separator",
                                ));
                            }
                        }
                        let post_mta_pos = self.reader.position().0;
                        // Consume the postfix separator and attach schema context on mismatch.
                        self.match_literal_delimiter(sep).map_err(|e| {
                            // Never downgrade fatal errors (e.g. `ImplementationLimit`, `SchemaDefinition`).
                            if e.is_fatal() {
                                return e;
                            }
                            DFDLError::parse(
                                dfdl_core::ParseKind::DelimiterMismatch,
                                &alloc::format!("seq postfix sep failed: {}", e),
                            )
                        })?;
                        // Roll back MTA alignment bits if the matched postfix separator consumed 0 bits.
                        if self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                    }
                    // Record that this group slot matched its postfix separator.
                    *group_sep_matched = true;
                }
            }
            // Only non-zero-bit represented group members increment `total_element_count`.
            if sep_ctx.has_rep && !member_consumed_zero {
                *total_element_count = total_element_count.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Executes the fused Phase B fixed-binary sequence parser when eligible, or returns `Ok(false)`
    /// (with no reader or infoset mutation) to hand off to general member-by-member execution.
    ///
    /// # Eligibility Preconditions
    ///
    /// All of the following must hold before any bitstream or infoset mutation occurs:
    /// - `self.force_general_exec` is `false`.
    /// - The sequence's `SequencePlan` carries a compiled `FixedBinaryPlan` (`fb`).
    /// - The reader's active bit order equals `fb.bit_order`.
    /// - `self.alignment_bit_position()` is an exact multiple of `fb.required_alignment_bits`.
    /// - At least `fb.total_bits` remain unread in `self.reader`.
    ///
    /// # Execution Tiers
    ///
    /// 1. **Aligned slice fast path**: when `fb.all_byte_aligned` holds, the reader is byte-aligned,
    ///    no dynamic calendar overrides (`calendar_language` / `calendar_time_zone`) are active,
    ///    every BCD step has a compiled `bcd_layout` with `Strict` check policy, and
    ///    `reader.peek_bytes(total_bytes)` returns the full contiguous payload, all occurrences
    ///    are decoded directly from `&[u8]` slices with a single `skip_bits` advance at the end.
    /// 2. **Bit-level fallback path**: decodes each step occurrence sequentially via `read_bits`,
    ///    `read_bytes`, or `parse_binary_calendar` (handling unaligned fields, fragmented readers,
    ///    and lenient/overridden calendars).
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `xs:sequence`.
    /// * `builder` - Target `InfosetBuilder` receiving decoded simple values and `(start_bit, bit_len)` locations.
    ///
    /// # Returns
    ///
    /// - `Ok(true)` if the entire sequence was decoded and pushed into `builder` and the reader
    ///   advanced by `fb.total_bits`.
    /// - `Ok(false)` if any eligibility precondition fails (or `force_general_exec` is set),
    ///   leaving the reader and `builder` untouched and incrementing `fused_sequence_fallbacks`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if decoding a boolean/ASCII/BCD occurrence fails, if a compiled
    /// `SemanticTerm` invariant is violated, or if `builder` rejects a value push. In the
    /// aligned-slice path, bytes decoded up to the failing occurrence are skipped on the reader
    /// before returning the error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
    pub(crate) fn try_parse_fixed_binary_sequence(
        &mut self,
        term: &SemanticTerm,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<bool> {
        // Shared low-level binary scalar decoders used by both aligned-slice and bit-level paths.
        use dfdl_core::infoset::DfdlValue;
        use dfdl_kernel::shared::binary_scalar::{
            decode_aligned_int_slice, decode_aligned_raw_u64,
            decode_bcd_layout_strict_with_reference_year, decode_binary_boolean_bits,
            decode_binary_standard_int_bits, decode_fixed_ascii_bytes_trimmed,
            effective_int_byte_order_parse, reorder_float32_bits_parse, reorder_float64_bits_parse,
        };
        use dfdl_sir::semantic::FixedBinaryScalarCodec;

        // Respect diagnostic/testing override forcing the general SIR execution path.
        if self.force_general_exec {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }
        // Look up the precompiled Phase B fixed-binary plan on this sequence term.
        // Sequences with separators, variable lengths, expressions, or nested groups have `None`.
        let Some(fb) = self
            .schema
            .sequence_plan(term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        };
        // Verify bit order, alignment modulus, and total remaining bits before mutating any state.
        // If fewer than `fb.total_bits` remain, hand off so general parsing produces contextual EOF diagnostics.
        if self.reader.bit_order() != fb.bit_order
            || !self
                .alignment_bit_position()
                .is_multiple_of(fb.required_alignment_bits)
            || self.reader.available_bits() < fb.total_bits
        {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }

        // Only evaluate XSD facet checks when validation is enabled (`ValidationMode != Off`).
        let validate = self.validation_mode != crate::ValidationMode::Off;
        // Check eligibility for the zero-vtable contiguous byte-slice decoder:
        // 1. Every step in the plan must start and end on a byte boundary (`all_byte_aligned`).
        // 2. The reader cursor must currently be byte-aligned.
        // 3. No runtime calendar overrides (language/timezone) can alter calendar parsing.
        // 4. Any BCD calendar step must have a compiled `bcd_layout` and `Strict` check policy.
        let can_use_aligned_slice = fb.all_byte_aligned
            && self.reader.is_byte_aligned()
            && self.dynamic_overrides.calendar_language.is_none()
            && self.dynamic_overrides.calendar_time_zone.is_none()
            && fb.steps.iter().all(|s| match s.codec {
                FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => {
                    self.schema.calendar(calendar_id).is_some_and(|c| {
                        // Non-strict or layout-less BCD calendars fall back to `parse_binary_calendar`.
                        c.bcd_layout.is_some()
                            && c.check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                    })
                }
                // Integers, IEEE floats, booleans, and fixed ASCII strings all support slice decoding.
                _ => true,
            });

        // Fall back to the general path if any fixed-array step exceeds configured occurrence limits
        // so identical `ImplementationLimit` diagnostics are raised on both paths.
        let max_occ_bound = self.schema.max_occurs_bounds();
        if fb.steps.iter().any(|s| {
            let count = s.repeat_count as usize;
            max_occ_bound.is_some_and(|b| count > b) || !self.limits.check_array_occurrences(count)
        }) {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }

        // Count successful entry into the fused fixed-binary path for telemetry/diagnostics.
        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
        // Pre-reserve child vector capacity across all expanded step repeat counts (bounded at 256).
        // `repeat_count` is 1 for scalars and `occursCount` for fixed arrays.
        let total_occs = fb
            .steps
            .iter()
            .map(|s| s.repeat_count as usize)
            .fold(0usize, usize::saturating_add);
        builder.reserve_current_children(total_occs.min(256));
        // Propagate hidden-group visibility to every simple element pushed by the fused path.
        let is_hidden = self.in_hidden_group;

        // Zero-vtable slice fast path when byte-aligned and total wire bytes are contiguous in the reader buffer.
        if can_use_aligned_slice {
            // Safe integer division: `fb.all_byte_aligned` guarantees `fb.total_bits` is a multiple of 8.
            let total_bytes = fb.total_bits / 8;
            // Only enter the slice loop if `peek_bytes` yields the entire contiguous sequence payload;
            // chunked/streaming readers returning fewer bytes fall through to the bit-level loop below.
            if let Some(wire) = self
                .reader
                .peek_bytes(total_bytes)
                .filter(|w| w.len() == total_bytes)
            {
                // Capture the starting bit offset before advancing through `wire`.
                let base_bit = self.reader.position().0;
                // Byte offset consumed within `wire`; advanced even on partial decode failure for accurate cursor sync.
                let mut off: usize = 0;
                // Deferred error captured inside `'aligned_steps` so `skip_bits(off * 8)` still commits
                // consumed bytes before returning `Err`.
                let mut slice_err: Option<DFDLError> = None;

                'aligned_steps: for step in &fb.steps {
                    // Byte width per occurrence; guaranteed exact by `fb.all_byte_aligned`.
                    let occ_bytes = step.bits_per_occ / 8;
                    // Resolve the `SemanticTerm` once per step when validation is enabled and facets exist.
                    let step_term = if validate && step.has_facets {
                        match self.schema.semantic_term(step.term_id) {
                            Some(t) => Some(t),
                            None => {
                                // Missing compiled term violates SIR construction invariants.
                                slice_err = Some(DFDLError::internal_invariant_static("Internal Semantic IR invariant violation: missing SemanticTerm for validation step",
                                ));
                                break 'aligned_steps;
                            }
                        }
                    } else {
                        // Validation disabled or no facets attached to this step.
                        None
                    };
                    // Decode each repeated occurrence (`repeat_count == 1` for scalars, `N` for fixed arrays).
                    for _occ_idx in 0..step.repeat_count {
                        // Record absolute bit start offset for infoset location metadata.
                        let start_bit = base_bit.saturating_add(off.saturating_mul(8));
                        // Extract the exact `occ_bytes` window for this scalar or array element.
                        let Some(occ_slice) = wire.get(off..off.saturating_add(occ_bytes)) else {
                            // Unreachable when `total_bytes` matches the sum of `step.repeat_count * occ_bytes`.
                            slice_err = Some(DFDLError::internal_invariant_static(
                                "Fixed-binary aligned wire slice out of bounds",
                            ));
                            break 'aligned_steps;
                        };
                        let value = match step.codec {
                            FixedBinaryScalarCodec::Int {
                                simple_type,
                                byte_order,
                                ..
                            } => {
                                // Decode signed/unsigned fixed-width integer directly from the aligned slice.
                                // A `None` return indicates compiler/plan width inconsistency (`InternalInvariant`).
                                let Some(v) =
                                    decode_aligned_int_slice(occ_slice, simple_type, byte_order)
                                else {
                                    slice_err = Some(DFDLError::internal_invariant_static(
                                        "Fixed-binary aligned integer slice width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                v
                            }
                            FixedBinaryScalarCodec::Float32 { byte_order } => {
                                // Decode IEEE 754 single-precision binary float (4 bytes) in configured byte order.
                                let Ok(arr): Result<[u8; 4], _> = occ_slice.try_into() else {
                                    // Compiled `Float32` step must have `bits_per_occ == 32` (4 bytes).
                                    slice_err = Some(DFDLError::internal_invariant_static(
                                        "Fixed-binary aligned Float32 slice width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                // Convert wire bytes into IEEE 754 `f32` according to DFDL byte order.
                                let f = match byte_order {
                                    dfdl_core::io::ByteOrder::BigEndian => f32::from_be_bytes(arr),
                                    dfdl_core::io::ByteOrder::LittleEndian => {
                                        f32::from_le_bytes(arr)
                                    }
                                };
                                DfdlValue::Float(f)
                            }
                            FixedBinaryScalarCodec::Float64 { byte_order } => {
                                // Decode IEEE 754 double-precision binary float (8 bytes) in configured byte order.
                                let Ok(arr): Result<[u8; 8], _> = occ_slice.try_into() else {
                                    // Compiled `Float64` step must have `bits_per_occ == 64` (8 bytes).
                                    slice_err = Some(DFDLError::internal_invariant_static(
                                        "Fixed-binary aligned Float64 slice width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                // Convert wire bytes into IEEE 754 `f64` according to DFDL byte order.
                                let d = match byte_order {
                                    dfdl_core::io::ByteOrder::BigEndian => f64::from_be_bytes(arr),
                                    dfdl_core::io::ByteOrder::LittleEndian => {
                                        f64::from_le_bytes(arr)
                                    }
                                };
                                DfdlValue::Double(d)
                            }
                            FixedBinaryScalarCodec::Bool {
                                byte_order,
                                true_rep,
                                false_rep,
                                ..
                            } => {
                                // Normalize aligned boolean bytes into a big-endian `u64` before rep matching
                                // (`decode_aligned_raw_u64` already handled `byte_order` swapping).
                                let Some(raw_u64) = decode_aligned_raw_u64(occ_slice, byte_order)
                                else {
                                    // Width > 8 bytes violates the precompiled binary boolean representation invariant.
                                    slice_err = Some(DFDLError::internal_invariant_static(
                                        "Fixed-binary aligned boolean slice width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                // Match normalized value against `dfdl:binaryBooleanTrueRep`/`FalseRep`.
                                match decode_binary_boolean_bits(
                                    raw_u64,
                                    step.bits_per_occ,
                                    dfdl_core::io::ByteOrder::BigEndian,
                                    true_rep,
                                    false_rep,
                                ) {
                                    Ok(b) => DfdlValue::Boolean(b),
                                    Err(e) => {
                                        // Advance `off` past the invalid boolean field before aborting the loop.
                                        off = off.saturating_add(occ_bytes);
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                            FixedBinaryScalarCodec::FixedAsciiString {
                                replace_invalid,
                                trim_pad_byte,
                                justification,
                                ..
                            } => {
                                // Decode fixed-length ASCII field with optional pad trimming and replacement char.
                                match decode_fixed_ascii_bytes_trimmed(
                                    occ_slice,
                                    replace_invalid,
                                    trim_pad_byte,
                                    justification,
                                ) {
                                    Ok(s) => DfdlValue::String(s),
                                    Err(e) => {
                                        // Advance `off` past the failing ASCII field for consistent error offset reporting.
                                        off = off.saturating_add(occ_bytes);
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => {
                                // Decode strict BCD calendar fields directly from the compiled BCD layout.
                                let Some(layout) = self
                                    .schema
                                    .calendar(calendar_id)
                                    .and_then(|cal| cal.bcd_layout.as_ref())
                                else {
                                    // `can_use_aligned_slice` already verified `bcd_layout.is_some()`.
                                    slice_err = Some(DFDLError::internal_invariant_static(
                                        "Fixed-binary BCD layout missing after precheck",
                                    ));
                                    break 'aligned_steps;
                                };
                                // Strict BCD validation rejects invalid nibbles or out-of-range calendar components.
                                match decode_bcd_layout_strict_with_reference_year(
                                    layout,
                                    occ_slice,
                                    self.reference_year,
                                ) {
                                    Ok(val) => val,
                                    Err(e) => {
                                        // Advance `off` past the invalid BCD field before propagating the error.
                                        off = off.saturating_add(occ_bytes);
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                        };
                        // Commit byte offset for this successfully decoded occurrence.
                        off = off.saturating_add(occ_bytes);
                        // Record non-fatal XSD facet and `@fixed` validation errors when validation mode is active;
                        // `end_bit / 8` supplies the byte offset used in validation diagnostic positions.
                        if let Some(sterm) = step_term {
                            let end_bit = start_bit.saturating_add(step.bits_per_occ);
                            let dropped = self.schema.push_facet_validation_errors(
                                sterm,
                                &value,
                                &step.name,
                                Some(end_bit / 8),
                                &mut self.diagnostics.errors,
                            )?;
                            // Track how many validation diagnostics were dropped if the error cap was hit.
                            self.diagnostics.errors_dropped =
                                self.diagnostics.errors_dropped.saturating_add(dropped);
                            // Enforce `xs:element/@fixed` on the fused aligned path identically to general parsing (`AUD-02`).
                            if let SemanticTermKind::SimpleElement { simple_type, .. } = sterm.kind
                            {
                                if !self.schema.push_fixed_value_validation_error(
                                    sterm,
                                    &value,
                                    simple_type,
                                    &step.name,
                                    Some(end_bit / 8),
                                    &mut self.diagnostics.errors,
                                ) {
                                    self.diagnostics.errors_dropped =
                                        self.diagnostics.errors_dropped.saturating_add(1);
                                }
                            }
                        }
                        // Emit decoded scalar and its `(start_bit, bit_length)` span into the infoset.
                        // Note: unlike the bitstream cursor `off`, pushed infoset nodes remain in `builder`
                        // unless an enclosing PoU rolls back to its builder checkpoint.
                        if let Err(e) = builder.push_simple_value_with_location(
                            step.name.clone(),
                            value,
                            is_hidden,
                            Some((start_bit, step.bits_per_occ)),
                        ) {
                            slice_err = Some(e);
                            break 'aligned_steps;
                        }
                    }
                }
                // Advance the bitstream reader by all bytes consumed (including the failing occurrence if any).
                // This runs before returning `slice_err` so diagnostics observe the true failure bit offset.
                if off > 0 {
                    self.reader.skip_bits(off.saturating_mul(8))?;
                }
                if let Some(err) = slice_err {
                    return Err(err);
                }
                // All steps decoded cleanly via the contiguous byte-slice path.
                return Ok(true);
            }
        }

        // General bit-level step decoder for unaligned inputs, fragmented buffers, or complex calendars.
        for step in &fb.steps {
            // Resolve validation term once per step rather than per array occurrence.
            let step_term_for_facets = if validate && step.has_facets {
                Some(self.schema.semantic_term(step.term_id).ok_or_else(|| {
                    DFDLError::internal_invariant_static("Internal Semantic IR invariant violation: missing SemanticTerm for validation step",
                    )
                })?)
            } else {
                None
            };
            // Decode each occurrence directly from `self.reader` (no deferred `skip_bits` needed).
            for _occ in 0..step.repeat_count {
                // Capture absolute bit start position before consuming bits for this occurrence.
                let start_bit = self.reader.position().0;
                let value = match step.codec {
                    FixedBinaryScalarCodec::Int {
                        simple_type,
                        bits,
                        byte_order,
                        ..
                    } => {
                        // Read raw bits and resolve effective byte order against the sequence bit order.
                        // `effective_int_byte_order_parse` handles LSBF/MSBF bit-order interaction.
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        decode_binary_standard_int_bits(raw_u64, simple_type, bits_usize, int_bo)
                    }
                    FixedBinaryScalarCodec::Float32 { byte_order } => {
                        // Read 32 bits and reorder bytes according to effective float endianness.
                        let raw_u32 = self.reader.read_bits(32)? as u32;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        DfdlValue::Float(f32::from_bits(reorder_float32_bits_parse(
                            raw_u32, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Float64 { byte_order } => {
                        // Read 64 bits and reorder bytes according to effective double endianness.
                        let raw_u64 = self.reader.read_bits(64)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        DfdlValue::Double(f64::from_bits(reorder_float64_bits_parse(
                            raw_u64, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Bool {
                        bits,
                        byte_order,
                        true_rep,
                        false_rep,
                    } => {
                        // Read arbitrary-width boolean bit pattern and match against `true_rep`/`false_rep`.
                        // Unrecognized values outside both configured representations yield a `Parse` error.
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        let is_true = decode_binary_boolean_bits(
                            raw_u64, bits_usize, int_bo, true_rep, false_rep,
                        )?;
                        DfdlValue::Boolean(is_true)
                    }
                    FixedBinaryScalarCodec::FixedAsciiString {
                        byte_len,
                        replace_invalid,
                        trim_pad_byte,
                        justification,
                        ..
                    } => {
                        // Guard against 32-bit platforms where `u64` byte length may exceed `usize::MAX`.
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::limit_static(
                                dfdl_core::LimitKind::TunableLimit,
                                "Fixed ASCII field length exceeds addressable usize",
                            ));
                        };
                        // Avoid heap allocation for common <=64-byte ASCII fields via a stack buffer.
                        let mut stack_buf = [0u8; 64];
                        let mut heap_buf = alloc::vec::Vec::new();
                        let slice: &mut [u8] = if let Some(sub) = stack_buf.get_mut(..len_usize) {
                            sub
                        } else {
                            // Larger fixed-length ASCII fields reserve fallibly before zero-initializing (`AUD-H14`).
                            heap_buf.try_reserve_exact(len_usize).map_err(|_| {
                                DFDLError::limit_static(
                                    dfdl_core::LimitKind::OutOfMemory,
                                    "Implementation Limit: Fixed ASCII field allocation failed",
                                )
                            })?;
                            heap_buf.resize(len_usize, 0);
                            heap_buf.as_mut_slice()
                        };
                        // Read exact fixed byte count and decode/trim according to DFDL text padding rules.
                        self.reader.read_bytes(slice)?;
                        DfdlValue::String(decode_fixed_ascii_bytes_trimmed(
                            slice,
                            replace_invalid,
                            trim_pad_byte,
                            justification,
                        )?)
                    }
                    FixedBinaryScalarCodec::BinaryBcdCalendar {
                        simple_type,
                        byte_len,
                        ..
                    } => {
                        // Guard against 32-bit platforms where `u64` byte length may exceed `usize::MAX`.
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::limit_static(
                                dfdl_core::LimitKind::TunableLimit,
                                "Fixed BCD calendar field length exceeds addressable usize",
                            ));
                        };
                        // Resolve the calendar element's `SemanticTerm` to access calendar properties/overrides.
                        let step_term = self.schema.semantic_term(step.term_id).ok_or_else(|| {
                            DFDLError::internal_invariant_static("Internal Semantic IR invariant violation: missing SemanticTerm for BCD step",
                            )
                        })?;
                        // Fall back to full binary calendar parser to support lenient policies and overrides.
                        self.parse_binary_calendar(
                            simple_type,
                            step_term,
                            Some(len_usize),
                            LengthUnits::Bytes,
                            false,
                        )?
                    }
                };
                // Record non-fatal facet and `@fixed` validation diagnostics if validation is enabled.
                if let Some(sterm) = step_term_for_facets {
                    let end_bit = start_bit.saturating_add(step.bits_per_occ);
                    let dropped = self.schema.push_facet_validation_errors(
                        sterm,
                        &value,
                        &step.name,
                        Some(end_bit / 8),
                        &mut self.diagnostics.errors,
                    )?;
                    // Accumulate dropped validation count when diagnostics exceed capacity.
                    self.diagnostics.errors_dropped =
                        self.diagnostics.errors_dropped.saturating_add(dropped);
                    // Enforce `xs:element/@fixed` on the fused bit-level path identically to general parsing (`AUD-02`).
                    if let SemanticTermKind::SimpleElement { simple_type, .. } = sterm.kind {
                        if !self.schema.push_fixed_value_validation_error(
                            sterm,
                            &value,
                            simple_type,
                            &step.name,
                            Some(end_bit / 8),
                            &mut self.diagnostics.errors,
                        ) {
                            self.diagnostics.errors_dropped =
                                self.diagnostics.errors_dropped.saturating_add(1);
                        }
                    }
                }
                // Emit decoded scalar with its exact bit span into `InfosetBuilder`.
                builder.push_simple_value_with_location(
                    step.name.clone(),
                    value,
                    is_hidden,
                    Some((start_bit, step.bits_per_occ)),
                )?;
            }
        }
        // All steps decoded cleanly via the bit-level fallback path.
        Ok(true)
    }
}
