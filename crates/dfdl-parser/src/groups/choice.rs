//! Parsing kernel for DFDL `<xs:choice>` model groups.
//!
//! This module implements `ParserEngine::parse_choice_term` and its scalar dispatch-path
//! helper `extract_simple_scalar_dispatch_path`, handling all DFDL 1.0 choice parse semantics:
//!
//! 1. **Choice-level framing**: Evaluates and matches an optional `dfdl:initiator` (enforcing
//!    `dfdl:initiatedContent="yes"` rules from an enclosing group) and evaluates an optional
//!    `dfdl:terminator`. When `dfdl:choiceLengthKind` is not `explicit`, the choice's own
//!    terminator is pushed onto the in-scope delimiter stacks while branches parse.
//! 2. **Direct key dispatch (`dfdl:choiceDispatchKey`)**: When `ChoiceParseDispatch::Direct`
//!    is active, evaluates the dispatch key without speculative backtracking using a three-tier
//!    execution strategy:
//!    - Precompiled `dfdlx:lookAhead(offset, bits)` bit-stream lookup via
//!      `CompiledLookAheadDispatch` when general expression execution is not forced.
//!    - Fast scalar infoset read via `extract_simple_scalar_dispatch_path` and
//!      `read_dispatch_int_key` for predicate-free path expressions.
//!    - Full XPath 2.0 expression evaluation fallback with strict result-coercion checks.
//! 3. **Sequential Point-of-Uncertainty (PoU) backtracking**: When no `dfdl:choiceDispatchKey`
//!    is present, pushes a `PouKind::Choice` frame and tries each branch in schema declaration
//!    order, rolling back reader and infoset checkpoints on non-discriminated failures and
//!    stopping immediately once a discriminator or `dfdl:initiatedContent="yes"` initiator resolves
//!    the PoU.
//! 4. **Explicit length bounding and `ChoiceUnused` padding**: For
//!    `dfdl:choiceLengthKind="explicit"`, converts the byte-valued `dfdl:choiceLength` into bits,
//!    shields branches inside `with_bounded_scope`, rejects branches that over-consume, and skips
//!    trailing `ChoiceUnused` bits under the choice's `dfdl:bitOrder`.
//! 5. **Terminator matching, trailing skip, and statements**: Pops the choice terminator from the
//!    in-scope stacks, matches the choice's own terminator (respecting
//!    `dfdl:documentFinalTerminatorCanBeMissing`), applies `apply_term_trailing_skip`, and
//!    evaluates choice-level `<dfdl:discriminator>` and `<dfdl:assert>` statements.
//!
//! ## Execution Flow
//!
//! ```text
//! parse_choice_term
//!   ├─ Match dfdl:initiator (enforce initiatedContent, MTA, rollback on 0-bit match)
//!   ├─ Evaluate dfdl:terminator; push onto delimiter stack iff choiceLengthKind != explicit
//!   ├─ Compute explicit_choice_bits = dfdl:choiceLength * 8 (when choiceLengthKind == explicit)
//!   ├─ Branch resolution:
//!   │    ├─ Direct (choiceDispatchKey)
//!   │    │    ├─ LookAheadU64 fast path (when general exec is not forced)
//!   │    │    ├─ Scalar slot fast path (extract_simple_scalar_dispatch_path)
//!   │    │    └─ General XPath evaluation -> non-empty key -> ChoicePlan::lookup_dispatch_key
//!   │    │         -> parse single branch inside with_bounded_scope + ChoiceUnused skip
//!   │    └─ Sequential (PoU)
//!   │         └─ begin_pou(Choice) -> loop branches with checkpoint/rollback & bounded scope
//!   │              -> stop on first success, fatal error, or discriminated failure -> end_pou
//!   ├─ Pop pushed terminator; match choice dfdl:terminator (unless EOF omission applies)
//!   ├─ apply_term_trailing_skip
//!   └─ Evaluate <dfdl:discriminator> (on success or non-fatal error) and <dfdl:assert> (on success)
//! ```
//!
//! ## Three-Tier `dfdl:choiceDispatchKey` Evaluation Strategy
//!
//! When `choice.parse_dispatch` is `ChoiceParseDispatch::Direct`, the engine avoids constructing
//! a full XPath 2.0 evaluation context whenever a faster static representation applies:
//!
//! 1. **Tier 1 — Compiled Lookahead (`CompiledLookAheadDispatch`)**: When the expression lowers to
//!    `dfdlx:lookAhead(offset_bits, bit_count)` and neither `force_general_exec` nor global general
//!    expression evaluation is forced, `reader.lookahead_bits` samples `bit_count` (`1..=64`) bits
//!    ahead of the cursor without advancing it and resolves the branch via `lookup_u64`.
//! 2. **Tier 2 — Scalar Slot Fast Path (`extract_simple_scalar_dispatch_path`)**: When the AST is
//!    a plain predicate-free path `{ path }` (with coercion allowed) or `{ xs:string(path) }` /
//!    `{ fn:string(path) }` (not shadowed by a user-defined function), `read_dispatch_int_key`
//!    reads integer values directly from `InfosetBuilderView` slot `0`. Non-integer or unavailable
//!    values return `None` and seamlessly fall through to Tier 3.
//! 3. **Tier 3 — General XPath 2.0 Fallback**: Evaluates the compiled bytecode/entry (or lazily
//!    parsed `ExprAst`) inside `with_expr_context`, enforces `validate_expression_result_coercion`
//!    against `xs:string` when strict coercion is active, formats integral/string `DfdlValue`
//!    results canonically, and rejects `""` as a Runtime Schema Definition Error.
//!
//! ## Explicit Length vs. Delimiter Framing
//!
//! - Per [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196),
//!   `dfdl:choiceLength` is **always** expressed in bytes regardless of any in-scope
//!   `dfdl:lengthUnits`; `FramingPlan::explicit_bits()` provides the corresponding bit count.
//! - When `dfdl:choiceLengthKind="explicit"`, `with_bounded_scope` temporarily shields
//!   `in_scope_delimiters` and `in_scope_terminators` and intersects the reader's `bit_limit` with
//!   `start_bit + explicit_choice_bits`. Because the choice's own terminator is NOT pushed onto the
//!   delimiter stack in explicit mode, branches parse purely within their fixed-width bit window,
//!   any remaining bits (`choice_bits - consumed`) are skipped as `ChoiceUnused` under the
//!   choice's `dfdl:bitOrder`, and the choice's `dfdl:terminator` (if any) is matched afterward.
//! - Under `dfdl:initiatedContent="yes"`, a branch's initiator match marks `PouKind::Choice` as
//!   discriminated via `on_initiator_matched`, locking in that branch and preventing speculative
//!   fallback to later alternatives if its subsequent body fails.
//! - Fatal errors (`DFDLError::is_fatal`, such as `OutOfMemory`, `StackOverflow`, or unrecoverable
//!   internal errors) bypass PoU backtracking and unwind immediately.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Asserts and Discriminators)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Delimiters and `documentFinalTerminatorCanBeMissing`)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Alignment and Mandatory Text Alignment)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties and Dispatch)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`, `dfdl:choiceBranchKey`, and `ChoiceUnused`)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceBranchKeyRanges`)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdlx:lookAhead` Extension Function)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Expressions and Function Resolution)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::{ParserEngine, PouKind};
use dfdl_core::infoset::InfosetBuilderQueryExt;
use crate::element;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{DfdlValue, InfosetBuilder};
use dfdl_sir::semantic::{ChoicePlan, EffectFlags, SemanticTerm};
use dfdl_sir::types::{AlignmentKind, LengthKind};

impl<'a> ParserEngine<'a> {
    /// Parses a `SemanticTermKind::Choice` model group via `dfdl:choiceDispatchKey` dispatch or
    /// speculative Point-of-Uncertainty (PoU) branch exploration.
    ///
    /// Executes the full DFDL 1.0 `<xs:choice>` parse grammar in order:
    /// 1. Matches the choice's own `dfdl:initiator` (if defined), enforcing
    ///    `dfdl:initiatedContent="yes"` when nested inside an initiated parent group and marking
    ///    the enclosing PoU discriminated upon a successful match.
    /// 2. Evaluates any `dfdl:terminator` expression and, unless `choiceLengthKind` is
    ///    `LengthKind::Explicit`, pushes it onto `in_scope_terminators` and `in_scope_delimiters`
    ///    so inner delimited branches recognize the choice boundary.
    /// 3. Computes `explicit_choice_bits` when `choiceLengthKind == LengthKind::Explicit`
    ///    (`dfdl:choiceLength` is always specified in bytes regardless of `dfdl:lengthUnits`).
    /// 4. Resolves the selected branch either directly (`ChoiceParseDispatch::Direct`) or by
    ///    speculatively attempting each branch in schema declaration order under a `PouKind::Choice`
    ///    frame until one succeeds or a discriminator locks in a failure.
    /// 5. Enforces explicit `choiceLength` consumption bounds and skips any remaining
    ///    `ChoiceUnused` padding bits under the choice's `dfdl:bitOrder`.
    /// 6. Pops the pushed choice terminator, matches the choice's own terminator (unless
    ///    `can_omit_document_final_terminator_sir` holds at EOF), and applies trailing skip.
    /// 7. Evaluates choice-level `<dfdl:discriminator>` and `<dfdl:assert>` statements, including
    ///    evaluating expression discriminators on non-fatal failure per DFDL §9.5.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled semantic term representing this `<xs:choice>` node.
    /// * `choice` - Precompiled `ChoicePlan` carrying branch list, dispatch mode,
    ///   `choiceLengthKind`, and `initiatedContent` flags.
    /// * `builder` - Mutable `InfosetBuilder` receiving the selected branch's infoset events and
    ///   serving as the expression/path evaluation target.
    /// * `parent_initiated_content` - `true` when the immediately enclosing sequence or choice
    ///   specifies `dfdl:initiatedContent="yes"`, requiring this choice to define a non-empty
    ///   initiator that resolves the parent PoU on match.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the choice initiator (if any), exactly one branch, optional `ChoiceUnused`
    /// padding, choice terminator (if required), trailing skip, and choice-level statements all
    /// succeed.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` - Missing or empty-matching initiator under
    ///   `parent_initiated_content`, missing `choiceLength` when `choiceLengthKind == Explicit`,
    ///   non-expression `dfdl:choiceDispatchKey`, empty evaluated `choiceDispatchKey`, or a
    ///   `dfdl:inputValueCalc` branch inside an `initiatedContent="yes"` choice.
    /// * `DFDLErrorKind::Parse` - Dispatch key fails to match any branch key/range, selected or
    ///   all speculative branches fail, a branch consumes more than `explicit_choice_bits`,
    ///   `ChoiceUnused` padding is truncated, or terminator/assert/discriminator evaluation fails.
    /// * `DFDLErrorKind::InternalInvariant` - A `dfdlx:lookAhead` width exceeds 64 bits.
    /// * Fatal errors (`DFDLError::is_fatal`) from branches or discriminators propagate immediately
    ///   without backtracking.
    ///
    /// # Edge Cases & Invariants
    ///
    /// * **Zero-bit delimiter matches**: If a non-empty-only initiator or terminator delimiter list
    ///   matches via an empty-consuming alternative (such as `%ES;`), `self.reader.position().0`
    ///   remains equal to `post_mta_pos`, and the reader rolls back to `pre_mta_cp` so speculative
    ///   Mandatory Text Alignment bits are not consumed.
    /// * **Two-level `initiatedContent` checks**: `parent_initiated_content` validates the choice's
    ///   own `dfdl:initiator` at entry and resolves the parent PoU via `on_initiator_matched`, while
    ///   `choice.initiated_content` rejects `dfdl:inputValueCalc` element branches and propagates
    ///   initiated-content discrimination to each candidate branch.
    /// * **Discriminated explicit-length failures**: In sequential PoU mode, if a branch triggers a
    ///   discriminator (or matches an `initiatedContent` initiator) and then exceeds `choice_bits`
    ///   or encounters truncated `ChoiceUnused` padding, its partial infoset/reader state is
    ///   rolled back and the choice fails immediately without trying subsequent branches.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Resolving Points of Uncertainty)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Asserts and Discriminators)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Delimiters and `documentFinalTerminatorCanBeMissing`)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey` and `ChoiceUnused`)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceBranchKeyRanges`)
    pub(crate) fn parse_choice_term(
        &mut self,
        term: &'a SemanticTerm,
        choice: &ChoicePlan,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        // Capture choice-level layout and initiatedContent flags up front for inner closures.
        let choice_length_kind = choice.choice_length_kind;
        let choice_initiated_content = choice.initiated_content;
        // Wrap framing, branch execution, and trailing skip in a closure so post-choice
        // discriminators/asserts always inspect the finalized `choice_res`.
        let choice_res: DFDLResult<()> = (|| -> DFDLResult<()> {
            // Resolve the choice's own `dfdl:initiator` (static fast path or runtime DFDL expression)
            // and enforce DFDL §14.3 initiatedContent constraints when nested in an initiated parent.
            let (eval_init, init_is_empty) = match self
                .schema
                .delimiter_static(term.framing.initiator)
            {
                Some(sd) => {
                    // Under `initiatedContent="yes"`, a static initiator that can match empty (e.g.
                    // `%WSP*;`) is a Runtime Schema Definition Error because it cannot discriminate.
                    if parent_initiated_content && sd.can_match_empty {
                        return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: Choice initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                    }
                    // Static `raw == ""` means no initiator delimiter is present; otherwise borrow the
                    // pre-decoded string and preserve whether all tokens are empty-only (e.g. `%ES;`).
                    if sd.raw.is_empty() {
                        (None, true)
                    } else {
                        (
                            Some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref())),
                            sd.is_empty,
                        )
                    }
                }
                None if !term.framing.initiator.is_none() => {
                    // Dynamic initiator expression: evaluate at runtime and check every whitespace-
                    // separated alternative token for empty-string matchability.
                    let evaluated =
                        self.evaluate_delim_sir_cow(term, "initiator", None, builder)?;
                    let is_empty_init = evaluated.is_empty()
                        || evaluated
                            .split_whitespace()
                            .any(Self::delim_token_matches_empty);
                    // Reject empty or empty-capable runtime initiators when `parent_initiated_content`
                    // requires a discriminating initiator token.
                    if parent_initiated_content && is_empty_init {
                        return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: Choice initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                    }
                    // Treat an empty evaluated string as absent; otherwise flag whether every token in
                    // the evaluated delimiter list matches zero characters.
                    if evaluated.is_empty() {
                        (None, true)
                    } else {
                        let only_empty = Self::is_empty_only_delimiter(&evaluated);
                        (Some(evaluated), only_empty)
                    }
                }
                None if parent_initiated_content => {
                    // Differentiate between an omitted `dfdl:initiator` (SDE) and an explicitly
                    // defined initiator that statically resolved to empty (RSDE).
                    let msg = if term.framing.initiator_defined {
                        "Runtime Schema Definition Error: Choice initiator evaluated to empty under dfdl:initiatedContent='yes'"
                    } else {
                        "Schema Definition Error: Choice under dfdl:initiatedContent='yes' must define dfdl:initiator"
                    };
                    return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
                }
                // No initiator defined and no `parent_initiated_content` constraint: skip initiator phase.
                None => (None, true),
            };
            // Match the choice initiator if present, enforcing Mandatory Text Alignment (MTA) for
            // non-empty delimiters and notifying the PoU stack on success.
            if let Some(ref init) = eval_init {
                // Checkpoint before MTA so alignment padding can be undone on a zero-bit match.
                let pre_mta_cp = self.reader.checkpoint();
                // Empty-only delimiters (e.g. `%ES;`) do not trigger Mandatory Text Alignment.
                if !init_is_empty {
                    let enc = self.eff_encoding_sir(term);
                    self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
                }
                // Capture post-MTA bit offset to detect whether `match_literal_delimiter` consumed bits.
                let post_mta_pos = self.reader.position().0;
                self.match_literal_delimiter(init)?;
                // If a non-empty-only initiator list matched via an empty-consuming token (e.g.,
                // `%ES;`), roll back any MTA padding bits inserted before matching.
                if !init_is_empty && self.reader.position().0 == post_mta_pos {
                    let _ = self.reader.rollback(pre_mta_cp);
                }
                // Notify PoU tracking that this choice's initiator matched (`is_occurrence_pou = false`
                // because this frame is a choice term rather than a repeating element occurrence).
                self.on_initiator_matched(false, parent_initiated_content);
            }

            // Evaluate the choice's `dfdl:terminator` expression (if defined) before entering branches
            // so delimited inner content can treat it as an enclosing terminator. Passing `static_term`
            // lets `evaluate_delim_sir_cow` avoid expression evaluation for static literal delimiters.
            let static_term = self.schema.static_delim_raw(term.framing.terminator);
            let eval_term = if !term.framing.terminator.is_none() {
                let evaluated = self
                    .evaluate_delim_sir_cow(term, "terminator", static_term, builder)?
                    .into_owned();
                // Treat a terminator expression that evaluates to `""` as no terminator.
                if evaluated.is_empty() {
                    None
                } else {
                    Some(evaluated)
                }
            } else {
                None
            };
            // Explicit-length choices bound their children via `limit_bit` inside `with_bounded_scope`
            // rather than exposing the choice terminator to child delimiter scans.
            let pushed_choice_term =
                eval_term.is_some() && choice_length_kind != LengthKind::Explicit;
            if pushed_choice_term {
                if let Some(ref t) = eval_term {
                    let seq_enc = self.eff_encoding_sir(term);
                    // Push onto both `in_scope_terminators` and `in_scope_delimiters`; both are popped
                    // symmetrically once `inner_choice_res` completes.
                    self.push_in_scope_terminator_and_delimiter(
                        t.clone(),
                        term.framing.ignore_case,
                        seq_enc,
                    );
                }
            }

            // Inner scope so that `pushed_choice_term` is always popped before error propagation.
            let mut inner_choice_res = (|| -> DFDLResult<()> {
                // Retrieve the compiled framing plan supplying byte-based explicit length metadata.
                let framing = self.require_framing_plan(term.id)?;
                // DFDL §15.1.2: `dfdl:choiceLength` is always specified in bytes,
                // regardless of any in-scope `dfdl:lengthUnits`, and converted to bits here.
                let explicit_choice_bits = if choice_length_kind == LengthKind::Explicit {
                    // Missing `explicit_bits()` when `choiceLengthKind="explicit"` indicates an incomplete
                    // schema definition where `dfdl:choiceLength` was omitted.
                    let bits = framing.explicit_bits().ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: choiceLength must be specified when choiceLengthKind is 'explicit'",
                )
            })?;
                    Some(bits)
                } else {
                    None
                };

                // Look up any precompiled `dfdl:choiceDispatchKey` AST before branching on dispatch mode.
                let dispatch_ast = self
                    .schema
                    .term_expr_ast(term.id, dfdl_sir::semantic::ExprOrigin::ChoiceDispatchKey);
                if matches!(
                    choice.parse_dispatch,
                    dfdl_sir::semantic::ChoiceParseDispatch::Direct { .. }
                ) {
                    // Direct dispatch mode (`dfdl:choiceDispatchKey`): select exactly one branch without
                    // pushing a `PouKind::Choice` frame or backtracking across alternatives.
                    // Fast path: precompiled SIR `CompiledLookAheadDispatch` (`dfdlx:lookAhead(offset, bits)`).
                    let mut direct_branch_id: Option<dfdl_sir::NodeId> = None;
                    // Skip specialized lookahead shortcut when diagnostic/parity flags force the general
                    // XPath expression evaluator.
                    if !self.force_general_exec && !self.is_general_expr_eval_forced() {
                        if let dfdl_sir::semantic::ChoiceParseDispatch::Direct {
                            key_ranges,
                            lookahead: Some(la),
                            ..
                        } = &choice.parse_dispatch
                        {
                            // `dfdlx:lookAhead` produces an unsigned integer; when strict result coercion
                            // is disabled (`allow_expression_result_coercion == false`) and the schema did
                            // not wrap it in `xs:string`/`fn:string`, reject the implicit uint->string cast.
                            if !la.cast_to_string && !self.allow_expression_result_coercion {
                                element::validate_expression_result_coercion(
                                    &DfdlValue::UnsignedLong(0),
                                    &dfdl_core::infoset::DfdlSimpleType::String,
                                )?;
                            }
                            // Sample `bit_count` bits at `offset_bits` ahead of the current stream cursor
                            // without advancing the reader position.
                            let raw_u128 = self
                                .reader
                                .lookahead_bits(la.offset_bits, usize::from(la.bit_count))?;
                            // Compiler invariants guarantee `1 <= la.bit_count <= 64`, so `raw_u128` must
                            // always fit in `u64`.
                            let raw = u64::try_from(raw_u128).map_err(|_| {
                                DFDLError::new_static(
                                    DFDLErrorKind::InternalInvariant,
                                    "Look-ahead dispatch width exceeded 64 bits",
                                )
                            })?;
                            // Match the sampled integer against the precompiled LUT/binary-search table
                            // and `dfdl:choiceBranchKeyRanges`.
                            if let Some(id) = la.lookup_u64(raw, key_ranges) {
                                direct_branch_id = Some(id);
                            } else {
                                return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Choice dispatch key ({}) failed to match any of the branch keys",
                                raw
                            ),
                        ));
                            }
                        }
                    }

                    // Use the lookahead branch ID if resolved; otherwise evaluate `choiceDispatchKey`
                    // via the scalar-slot fast path or full XPath 2.0 interpreter.
                    let branch_id = if let Some(id) = direct_branch_id {
                        id
                    } else {
                        // Keep `dynamic_ast` alive in this scope so `ast: &ExprAst` borrows cleanly when
                        // no precompiled `ExprOrigin::ChoiceDispatchKey` AST is present in the schema.
                        let dynamic_ast;
                        let ast = match dispatch_ast {
                            Some(a) => a,
                            None => {
                                if let Some(err_msg) = self
                                    .schema
                                    .term_expr_entry(
                                        term.id,
                                        dfdl_sir::semantic::ExprOrigin::ChoiceDispatchKey,
                                    )
                                    .and_then(|e| e.parse_error.as_deref())
                                {
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        err_msg,
                                    ));
                                }
                                let raw_key = self
                                    .schema
                                    .term_property_introspection(term.id)
                                    .and_then(|fe| fe.choice_dispatch_key.as_deref())
                                    .unwrap_or("");
                                // DFDL §15.1.2 requires `choiceDispatchKey` to be a `{ ... }` expression,
                                // never a literal string; report unterminated braces or literals as SDE.
                                let inner = match dfdl_core::expr::PropertySyntax::parse(
                                    raw_key.trim(),
                                ) {
                                    dfdl_core::expr::PropertySyntax::Expression(body) => body,
                                    dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                                        return Err(
                                            dfdl_core::expr::PropertySyntax::unterminated_error(u),
                                        );
                                    }
                                    dfdl_core::expr::PropertySyntax::Literal(_) => {
                                        return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{{...}}', got '{}'",
                                        raw_key
                                    ),
                                ));
                                    }
                                };
                                // Parse the unwrapped XPath expression body on demand.
                                dynamic_ast = dfdl_core::expr::parse_expr(inner)?;
                                &dynamic_ast
                            }
                        };
                        // Only construct the current infoset path when the AST actually navigates relative
                        // or root infoset nodes; pure constant/lookahead expressions use root cheaply.
                        let current_path = if ast.needs_infoset_doc() {
                            builder.try_current_path()?
                        } else {
                            dfdl_core::types::InfosetPath::root()
                        };

                        // Second-tier fast path: read integer scalar dispatch keys directly through
                        // `InfosetBuilderView` without instantiating an XPath evaluation context.
                        let shared_dispatch_key = if self.is_general_expr_eval_forced() {
                            None
                        } else {
                            // Resolve namespace bindings and active function registry (engine override or
                            // global) so UDF overrides on `string` are respected.
                            let cdk_ns = self.schema.term_origin_namespaces(
                                term.id,
                                dfdl_sir::semantic::ExprOrigin::ChoiceDispatchKey,
                            );
                            let global_reg = if self.function_registry.is_none() {
                                dfdl_expression::get_global_function_registry()
                            } else {
                                None
                            };
                            let active_reg = self.function_registry.or(global_reg.as_deref());
                            if let Some(path) = extract_simple_scalar_dispatch_path(
                                ast,
                                self.allow_expression_result_coercion,
                                cdk_ns,
                                active_reg,
                            ) {
                                // Bind slot 0 to the predicate-free infoset path using the choice's
                                // namespace environment and unqualified step policy.
                                let binding = [dfdl_core::kernel::state::SlotBinding {
                                    path,
                                    current_path: &current_path,
                                    namespaces: cdk_ns,
                                    policy: self.schema.unqualified_path_step_policy(),
                                }];
                                let view =
                                    dfdl_core::kernel::state::InfosetBuilderView::with_bindings(
                                        builder,
                                        &binding,
                                        self.current_occurs_index,
                                        self.reader.position().0,
                                    );
                                // Non-integer or unavailable slots return `None`, falling through to the
                                // general XPath evaluator so canonical formatting and error handling stay exact.
                                dfdl_core::kernel::state::read_dispatch_int_key(
                                    &view,
                                    dfdl_core::kernel::state::ValueSlotId(0),
                                )
                                .ok()
                                .flatten()
                                .map(|n| alloc::format!("{n}"))
                            } else {
                                None
                            }
                        };

                        // General fallback: evaluate the compiled/parsed XPath expression in full context
                        // and coerce the result to a string key.
                        let key_str = if let Some(fast_key) = shared_dispatch_key {
                            fast_key
                        } else {
                            // Combine engine-level and global flags before evaluating compiled/parsed AST.
                            let force_general =
                                self.force_general_exec || self.is_general_expr_eval_forced();
                            let dispatch_entry = self.schema.term_expr_entry(
                                term.id,
                                dfdl_sir::semantic::ExprOrigin::ChoiceDispatchKey,
                            );
                            // Bind the expression context to `term.id` and its compiled namespace map;
                            // prefer `eval_compiled_expr` when SIR compiled metadata is available.
                            let val = self.with_expr_context(
                                builder,
                                &current_path,
                                Some(term.id),
                                dispatch_entry.and_then(|e| e.ns_env.as_deref()),
                                |ctx| match dispatch_entry {
                                    Some(entry) => dfdl_expression::eval_compiled_expr(
                                        entry,
                                        ctx,
                                        force_general,
                                    ),
                                    None => dfdl_expression::eval_expr(ast, ctx),
                                },
                            )?;
                            // Enforce strict DFDL expression coercion rules when implicit conversion to
                            // `xs:string` is disabled.
                            if !self.allow_expression_result_coercion {
                                element::validate_expression_result_coercion(
                                    &val,
                                    &dfdl_core::infoset::DfdlSimpleType::String,
                                )?;
                            }
                            // Format integral and string values canonically for branch-key lookup; other
                            // DfdlValue variants delegate to their XPath lexical `Display` representation.
                            // Integral types cover both signed (`Int`/`Long`/`Short`/`Byte`) and unsigned
                            // (`UnsignedInt`/`UnsignedLong`/`UnsignedShort`/`UnsignedByte`) widths so
                            // base-10 keys match `choiceBranchKey` tokens and `choiceBranchKeyRanges`.
                            match val {
                                DfdlValue::String(s) => s,
                                DfdlValue::Int(n) => alloc::format!("{}", n),
                                DfdlValue::Long(n) => alloc::format!("{}", n),
                                DfdlValue::Short(n) => alloc::format!("{}", n),
                                DfdlValue::Byte(n) => alloc::format!("{}", n),
                                DfdlValue::UnsignedInt(n) => alloc::format!("{}", n),
                                DfdlValue::UnsignedLong(n) => alloc::format!("{}", n),
                                DfdlValue::UnsignedShort(n) => alloc::format!("{}", n),
                                DfdlValue::UnsignedByte(n) => alloc::format!("{}", n),
                                _ => alloc::format!("{}", val),
                            }
                        };
                        // DFDL §15.1.2: `choiceDispatchKey` must evaluate to a non-empty string at runtime.
                        if key_str.is_empty() {
                            return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: Non-empty string required for choiceDispatchKey",
                    ));
                        }

                        // Resolve `key_str` against the choice's exact `choiceBranchKey` map and
                        // `choiceBranchKeyRanges` in schema declaration order.
                        let matched_branch_id =
                            if let Some(choice_plan) = self.schema.choice_plan(term.id) {
                                choice_plan.lookup_dispatch_key(&key_str)
                            } else {
                                None
                            };

                        // Reject unmatched dispatch keys as a Parse Error (not recoverable via PoU).
                        match matched_branch_id {
                            Some(id) => id,
                            None => {
                                return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Choice dispatch key ({}) failed to match any of the branch keys",
                                key_str
                            ),
                        ));
                            }
                        }
                    };

                    // Record the branch start bit offset, compute any explicit-length bit bound, and
                    // reserve one infoset child slot before parsing the dispatched branch.
                    let branch_start_pos = self.reader.position().0;
                    // Saturating addition prevents arithmetic overflow on large explicit lengths near `usize::MAX`.
                    let limit_bit = explicit_choice_bits
                        .map(|choice_bits| branch_start_pos.saturating_add(choice_bits));
                    builder.reserve_current_children(1);
                    // Shield outer delimiters and clamp reader `bit_limit` when `choiceLengthKind="explicit"`.
                    // Passing `eval_term.is_some()` increments `outer_bounded_terminators` inside the
                    // bounded scope so nested elements do not erroneously omit their EOF terminators.
                    let dispatch_res = self.with_bounded_scope(
                        builder,
                        limit_bit,
                        eval_term.is_some(),
                        |this, builder| this.parse_term(branch_id, builder),
                    );
                    match dispatch_res {
                        Ok(()) => {
                            // For explicit-length choices, verify the branch did not overrun `choiceLength`
                            // and skip any `ChoiceUnused` padding bits under the choice's `bitOrder`.
                            if let Some(choice_bits) = explicit_choice_bits {
                                let consumed =
                                    self.reader.position().0.saturating_sub(branch_start_pos);
                                if consumed > choice_bits {
                                    return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Branch consumed data exceeding explicit choiceLength",
                            ));
                                }
                                if consumed < choice_bits {
                                    // Ensure the choice's `bitOrder` is active (must be byte-aligned if
                                    // switching) before skipping unused trailing bits in the choice box.
                                    self.ensure_bit_order(term.framing.bit_order)?;
                                    let pad_bits = choice_bits.saturating_sub(consumed);
                                    self.reader.skip_bits(pad_bits)?;
                                }
                            }
                            return Ok(());
                        }
                        Err(e) => {
                            // Propagate fatal errors verbatim; wrap recoverable branch errors with choice
                            // dispatch context.
                            if e.is_fatal() {
                                return Err(e);
                            }
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Choice dispatch branch failed: {}",
                                    e
                                ),
                            ));
                        }
                    }
                }

                // Sequential PoU branch exploration: try each branch in schema declaration order until
                // one succeeds or a discriminator resolves the choice Point of Uncertainty.
                let mut choice_succeeded = false;
                // Cap collected branch failure messages at 16 to bound diagnostic memory on large choices.
                let mut branch_errors: Vec<dfdl_core::error::ErrorMessage> = Vec::new();
                // Helper closure appending recoverable branch failure messages until the cap is reached.
                let push_branch_err =
                    |errors: &mut Vec<dfdl_core::error::ErrorMessage>,
                     msg: dfdl_core::error::ErrorMessage| {
                        // Silently drop excess error messages beyond 16 while preserving earlier branch context.
                        if errors.len() < 16 {
                            errors.push(msg);
                        }
                    };
                // Push the `PouKind::Choice` frame onto `pou_stack`; paired with `end_pou` below.
                let pou = self.begin_pou(PouKind::Choice {
                    initiated_content: choice_initiated_content,
                });

                let loop_res: DFDLResult<()> = (|| {
                    for b in &choice.branches {
                        let branch_id = b.branch_id;
                        // Snapshot both reader cursor/bit-order and infoset builder state for backtracking.
                        let cp = self.checkpoint_state(builder);

                        // Skip stale/unresolvable branch IDs defensively if absent from semantic table.
                        let branch_term = match self.schema.semantic_term(branch_id) {
                            Some(t) => t,
                            None => continue,
                        };
                        // DFDL §14.3: An element branch with `dfdl:inputValueCalc` consumes no input and
                        // has no initiator, so it is forbidden inside `dfdl:initiatedContent="yes"`.
                        if choice_initiated_content
                            && branch_term.is_element()
                            && branch_term
                                .analysis
                                .local_effects
                                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                        {
                            return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Choice branch with dfdl:inputValueCalc cannot be used inside dfdl:initiatedContent='yes'",
                    ));
                        }

                        // Anchor the explicit-length upper bit bound at the branch's pre-parse bit offset
                        // (`cp.reader_cp.bit_position.0`) and reserve one child slot in the infoset.
                        let limit_bit = explicit_choice_bits.map(|choice_bits| {
                            cp.reader_cp.bit_position.0.saturating_add(choice_bits)
                        });
                        builder.reserve_current_children(1);
                        // Pass `choice_initiated_content` so matching a direct branch's initiator marks
                        // `pou` discriminated before parsing the branch's body; `eval_term.is_some()`
                        // ensures outer-terminator EOF tracking remains accurate inside bounded scopes.
                        let branch_res = self.with_bounded_scope(
                            builder,
                            limit_bit,
                            eval_term.is_some(),
                            |this, builder| {
                                this.parse_term_with_initiated_parent(
                                    branch_id,
                                    builder,
                                    choice_initiated_content,
                                )
                            },
                        );
                        match branch_res {
                            Ok(()) => {
                                // Validate explicit `choiceLength` bounds and skip any `ChoiceUnused` tail.
                                if let Some(choice_bits) = explicit_choice_bits {
                                    let start_pos = cp.reader_cp.bit_position.0;
                                    let consumed =
                                        self.reader.position().0.saturating_sub(start_pos);
                                    if consumed > choice_bits {
                                        // Over-consumption fails the branch; if already discriminated, preserve
                                        // diagnostics without failing on `max_backtrack_bytes` (`AUD-07`).
                                        if self.is_pou_discriminated(pou) {
                                            let _ = self.rollback_checkpoint(
                                                builder,
                                                &cp,
                                                crate::checkpoint::RollbackMode::FatalPreserveDiagnostics,
                                            );
                                            return Err(DFDLError::new(
                                                DFDLErrorKind::Parse,
                                                "Parse Error: All Choice Alternatives Failed: Branch consumed data exceeding explicit choiceLength",
                                            ));
                                        }
                                        self.rollback_state(builder, &cp)?;
                                        push_branch_err(
                                    &mut branch_errors,
                                    dfdl_core::error::ErrorMessage::Static(
                                        "Parse Error: Branch consumed data exceeding explicit choiceLength",
                                    ),
                                );
                                        continue;
                                    }
                                    if consumed < choice_bits {
                                        // Align bit-order semantics to the choice before skipping trailing
                                        // `ChoiceUnused` bits.
                                        self.ensure_bit_order(term.framing.bit_order)?;
                                        let pad_bits = choice_bits.saturating_sub(consumed);
                                        // DFDL §15.1.2: ChoiceUnused region must exist in the input stream.
                                        // If skipping padding bits fails (e.g. truncated input), propagate error
                                        // with proper discriminator and backtracking semantics.
                                        if let Err(e) = self.reader.skip_bits(pad_bits) {
                                            // Fatal errors (e.g. `ImplementationLimit`) must never be swallowed
                                            // or downgraded to a backtrackable choice-branch failure.
                                            if e.is_fatal() {
                                                let _ = self.rollback_state(builder, &cp);
                                                return Err(e);
                                            }
                                            // Preserve diagnostics without hitting `max_backtrack_bytes`
                                            // on an already-discriminated PoU failure (`AUD-07`).
                                            if self.is_pou_discriminated(pou) {
                                                let _ = self.rollback_checkpoint(
                                                    builder,
                                                    &cp,
                                                    crate::checkpoint::RollbackMode::FatalPreserveDiagnostics,
                                                );
                                                let msg = alloc::format!(
                                                    "Parse Error: All Choice Alternatives Failed: {}",
                                                    e
                                                );
                                                return Err(DFDLError::new(
                                                    DFDLErrorKind::Parse,
                                                    &msg,
                                                ));
                                            }
                                            push_branch_err(
                                                &mut branch_errors,
                                                dfdl_core::error::ErrorMessage::Allocated(
                                                    alloc::format!(
                                            "Parse Error: All Choice Alternatives Failed: {}",
                                            e
                                        ),
                                                ),
                                            );
                                            self.rollback_state(builder, &cp)?;
                                            continue;
                                        }
                                    }
                                }
                                // First winning alternative commits the choice; skip remaining branches.
                                choice_succeeded = true;
                                break;
                            }
                            Err(e) => {
                                // Fatal errors bypass PoU backtracking completely.
                                if e.is_fatal() {
                                    return Err(e);
                                }
                                // If a discriminator or `initiatedContent` resolved this choice PoU before
                                // the branch failed, preserve diagnostics without full rollback (`AUD-07`).
                                if self.is_pou_discriminated(pou) {
                                    let _ = self.rollback_checkpoint(
                                        builder,
                                        &cp,
                                        crate::checkpoint::RollbackMode::FatalPreserveDiagnostics,
                                    );
                                    let msg = alloc::format!(
                                        "Parse Error: All Choice Alternatives Failed: {}",
                                        e
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                                }
                                // Otherwise record the diagnostic, restore state, and try the next branch.
                                push_branch_err(&mut branch_errors, e.message);
                                self.rollback_state(builder, &cp)?;
                            }
                        }
                    }
                    Ok(())
                })();

                // Always pop the `PouKind::Choice` frame before propagating `loop_res?` errors so
                // `pou_stack` remains balanced on SDE or fatal error returns.
                let _ = self.end_pou(pou);
                loop_res?;

                // If every branch failed without discriminating, emit an aggregated choice failure error
                // preserving up to 16 branch reasons for diagnostics.
                if !choice_succeeded {
                    let err_detail = if !branch_errors.is_empty() {
                        let formatted: Vec<String> = branch_errors
                            .iter()
                            .map(|m| {
                                alloc::format!(
                                    "Alternative failed. Reason(s): List({})",
                                    m.as_str()
                                )
                            })
                            .collect();
                        alloc::format!(
                    "Parse Error: All Choice Alternatives Failed (All choice branches failed to parse or satisfy discriminators; All choice alternatives failed). Branch failures: {}",
                    formatted.join("; ")
                )
                    } else {
                        // Empty `<xs:choice/>` or all branches skipped: emit the canonical generic message.
                        alloc::string::String::from(
                    "Parse Error: All Choice Alternatives Failed (All choice branches failed to parse or satisfy discriminators; All choice alternatives failed)",
                )
                    };
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &err_detail));
                }

                Ok(())
            })();

            // Clean up any terminator/delimiter pushed onto the in-scope stacks and match the choice's
            // own `dfdl:terminator` if branch resolution succeeded and EOF omission does not apply.
            if let Some(ref t) = eval_term {
                if pushed_choice_term {
                    // Unwind both delimiter stacks symmetrically even when `inner_choice_res` is `Err`.
                    let _ = self.delim_scope.in_scope_terminators.pop();
                    let _ = self.delim_scope.in_scope_delimiters.pop();
                }
                // Only match the choice's own terminator when branch parsing succeeded and document-final
                // EOF omission (`dfdl:documentFinalTerminatorCanBeMissing`) does not exempt it.
                if inner_choice_res.is_ok() && !self.can_omit_document_final_terminator_sir(term) {
                    // Evaluate terminator matching in a local closure so any error updates
                    // `inner_choice_res` uniformly before trailing-skip execution.
                    let term_res = (|| -> DFDLResult<()> {
                        // Skip alignment/bit-order checks when the terminator only contains empty tokens.
                        let term_is_empty = Self::is_empty_only_delimiter(t);
                        // Checkpoint prior to MTA so zero-bit matches undo any alignment skip.
                        let pre_mta_cp = self.reader.checkpoint();
                        if !term_is_empty {
                            let enc = self.eff_encoding_sir(term);
                            // Apply automatic MTA before switching `bitOrder`, or check manual alignment
                            // after switching `bitOrder`, matching DFDL §12.1.3 / §12.2 framing order.
                            if term.framing.alignment_kind == AlignmentKind::Automatic {
                                self.align_mandatory_text(&enc)?;
                            }
                            self.ensure_bit_order(term.framing.bit_order)?;
                            if term.framing.alignment_kind == AlignmentKind::Manual {
                                self.check_mandatory_alignment(&enc)?;
                            }
                        }
                        // Record post-MTA position to detect whether `match_own_terminator` consumed bits.
                        let post_mta_pos = self.reader.position().0;
                        self.match_own_terminator(t)?;
                        // Roll back MTA padding if a non-empty-only terminator list matched an empty
                        // token (e.g., `%ES;`) without advancing the stream cursor.
                        if !term_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                        Ok(())
                    })();
                    // Propagate terminator matching failure as the choice's result.
                    if let Err(e) = term_res {
                        inner_choice_res = Err(e);
                    }
                }
            }
            inner_choice_res?;
            // Apply any `dfdl:trailingSkip` defined on the choice group after its terminator.
            self.apply_term_trailing_skip(term)
        })();
        // Inspect the choice's compiled statement plan for `<dfdl:discriminator>` and `<dfdl:assert>`.
        // Statements are evaluated after the choice terminator and trailing skip so the stream cursor
        // and infoset reflect the complete choice term.
        let stmt_plan = self.schema.statement_plan(term.id);
        let has_expr_disc = stmt_plan.is_some_and(|sp| sp.has_expr_discriminator);
        let has_asserts = stmt_plan.is_some_and(|sp| sp.has_pattern_asserts || sp.has_expr_asserts);
        if choice_res.is_ok() {
            // DFDL §9.5.1: Evaluate expression discriminator first so PoU resolution occurs before
            // running choice-level pattern/expression `<dfdl:assert>` checks.
            if has_expr_disc {
                self.evaluate_discriminator(term, None, builder)?;
            }
            if has_asserts {
                self.evaluate_asserts(term, None, builder)?;
            }
        } else if let Err(ref orig_err) = choice_res {
            // DFDL §9.5: When the choice fails non-fatally, still evaluate an expression
            // discriminator so a `true` condition can resolve an enclosing PoU; ignore non-fatal
            // discriminator errors in favor of `orig_err`, but propagate fatal discriminator errors.
            if !orig_err.is_fatal() && has_expr_disc {
                if let Err(disc_err) = self.evaluate_discriminator(term, None, builder) {
                    if disc_err.is_fatal() {
                        return Err(disc_err);
                    }
                }
            }
        }

        choice_res
    }
}

/// Extracts a predicate-free `InfosetPath` when `dfdl:choiceDispatchKey` is directly `{ path }`
/// (with coercion enabled) or `{ xs:string(path) }` / `{ fn:string(path) }`.
///
/// Eligible expressions allow `ParserEngine::parse_choice_term` to read integer dispatch keys
/// through `dfdl_core::kernel::state::SemanticValueView` (`read_dispatch_int_key`) using full
/// namespace resolution without allocating or invoking the general XPath 2.0 evaluator.
///
/// # Arguments
///
/// * `ast` - Parsed `ExprAst` for `dfdl:choiceDispatchKey`.
/// * `allow_coercion` - Whether implicit expression result coercion to `xs:string` is enabled;
///   a bare `{ path }` requires `allow_coercion == true`, whereas an explicit `xs:string(path)` or
///   `fn:string(path)` wrapper already produces a string regardless of coercion mode.
/// * `in_scope_namespaces` - `(prefix, uri)` bindings active at the `ChoiceDispatchKey` origin.
/// * `active_registry` - Optional user-defined function registry used to detect whether a
///   user-defined function shadows `xs:string` or `fn:string`.
///
/// # Returns
///
/// `Some(&InfosetPath)` if `ast` is a simple, predicate-free path expression safe for the scalar
/// integer slot reader, or `None` if predicates, indexers, UDF overrides, or complex operators
/// require full XPath evaluation.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Standard XPath Functions)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Path Expressions and Function Calls)
fn extract_simple_scalar_dispatch_path<'a>(
    ast: &'a dfdl_core::expr::ExprAst,
    allow_coercion: bool,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    active_registry: Option<&dfdl_expression::FunctionRegistry>,
) -> Option<&'a dfdl_core::types::InfosetPath> {
    // Reject any step containing a filter predicate (`[expr]`) or positional index (`[1]`)
    // because the single-slot binding fast path only resolves unindexed scalar paths.
    let is_plain_path = |p: &dfdl_core::types::InfosetPath| {
        p.steps()
            .iter()
            .all(|s| s.predicate_expr.is_none() && s.index_predicate.is_none())
    };
    match ast {
        // Bare `{ path }` is only eligible when implicit coercion to `xs:string` is allowed;
        // otherwise DFDL forbids passing a non-string node without an explicit cast.
        dfdl_core::expr::ExprAst::Path(p) if allow_coercion && is_plain_path(p) => Some(p),
        // Explicit 1-arg `{ xs:string(path) }` or `{ fn:string(path) }` always yields a string.
        dfdl_core::expr::ExprAst::FnCall { name, args } if args.len() == 1 => {
            // Resolve the prefix/QName against in-scope namespaces and active UDFs.
            let (ns, resolved_uri) = dfdl_expression::functions::namespace::resolve_fn_target(
                name,
                in_scope_namespaces,
                active_registry,
            );
            // Do not bypass if a registered user-defined function shadows `string` in this namespace.
            let is_udf_override = active_registry.is_some_and(|reg| {
                resolved_uri.is_some_and(|uri| reg.contains(uri, &name.local_name))
            });
            // Accept both standard XSD (`xs:string`) and XPath (`fn:string`) namespaces when not shadowed.
            if !is_udf_override
                && name.local_name == "string"
                && matches!(
                    ns,
                    dfdl_core::expr::FnNamespace::Xsd | dfdl_core::expr::FnNamespace::Fn
                )
            {
                // Unwrap the single argument only when it is itself a predicate-free `Path`.
                if let [dfdl_core::expr::ExprAst::Path(p)] = args.as_slice() {
                    return is_plain_path(p).then_some(p);
                }
            }
            None
        }
        // Any other expression form (arithmetic, literals, lookAhead, conditionals) falls back.
        _ => None,
    }
}
