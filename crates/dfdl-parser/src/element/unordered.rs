//! Unordered sequence (`dfdl:sequenceKind="unordered"`) parsing and infoset canonicalization.
//!
//! # Architecture Role
//!
//! Dispatched from `parse_sequence_members` in `kernel::parser::groups::sequence` whenever an
//! `xs:sequence` (or lowered `xs:all`) carries `SequenceKind::Unordered`. Unlike ordered
//! sequences that advance strictly left-to-right across `seq.members`, an unordered sequence
//! permits its members to appear in any physical order on the wire and subsequently restores
//! schema declaration order in the emitted DFDL Infoset.
//!
//! This module implements two `ParserEngine<'a>` methods:
//! - `parse_single_unordered_element_occurrence`: parses one candidate element occurrence along
//!   with any enclosing prefix, infix, or postfix sequence separator, 1-based array occurrence
//!   index tracking, pattern statements, and `treatAsAbsent` propagation.
//! - `parse_unordered_sequence`: executes the greedy backtracking loop across represented members,
//!   enforces `trailingEmptyStrict`, evaluates non-represented (`dfdl:inputValueCalc`) members,
//!   probes for duplicate scalar (`maxOccurs="1"`) instances, validates `minOccurs`/`maxOccurs`
//!   bounds, and stably reorders appended infoset children to schema declaration order.
//!
//! # Key Invariants
//!
//! - **Greedy Schema-Order Probing with PoU Backtracking**: Each iteration scans `seq.members`
//!   in schema declaration order inside a `PouKind::Occurrence` frame and restarts from member `0`
//!   as soon as any member matches. Non-fatal failures and suppressed zero-bit matches roll back
//!   both reader and infoset state; fatal errors or resolved discriminators / `initiatedContent`
//!   matches propagate immediately without backtracking.
//! - **Zero-Bit Infinite-Loop Prevention**: A speculative element match that consumes zero bits
//!   is suppressed and rolled back when `emptyElementParsePolicy="treatAsAbsent"` applies, or when
//!   the occurrence is undiscriminated, `cur_count >= min_occurs`, and separator suppression or
//!   absence of a following separator indicates an optional empty slot rather than real content.
//! - **Model-Group Member Cap**: Non-element members (`Sequence`, `Choice`, `GroupRef`) are
//!   restricted to at most one occurrence (`cur_count < 1`) and skipped at EOF when they require
//!   physical representation.
//! - **Deferred Non-Represented Elements**: Elements without physical representation (such as
//!   `dfdl:inputValueCalc`) are skipped during the wire-order loop and evaluated afterward so
//!   their XPath expressions can reference any sibling parsed in any wire order.
//! - **Canonical Infoset Order**: Before returning, `InfosetBuilder::reorder_children_qname_from`
//!   stably sorts only the child slice added by this sequence (`[initial_child_count..]`) to match
//!   the flattened `(namespace, local_name)` schema traversal order.
//!
//! # Execution Flow
//!
//! ```text
//! parse_unordered_sequence
//!   ├─ 1. collect_member_elem_names  -> flattened (ns, local_name) schema order
//!   ├─ 2. greedy PoU loop            -> checkpoint + PouKind::Occurrence per member
//!   │      ├─ Element                -> parse_single_unordered_element_occurrence
//!   │      │    ├─ 0-bit / treatAsAbsent? -> rollback_state + continue
//!   │      │    ├─ maxOccursBounds hit?   -> Parse Error
//!   │      │    └─ ok                     -> counts[idx] += 1, restart at idx 0
//!   │      └─ ModelGroup (cap 1)     -> Prefix/Infix sep + parse_term + Postfix sep
//!   ├─ 3. trailingEmptyStrict check  -> reject trailing sep unless outer sibling owns it
//!   ├─ 4. non-represented pass       -> inputValueCalc elements via parse_element_with_separators
//!   ├─ 5. duplicate scalar probe     -> probe 1..=1 members if input remains
//!   ├─ 6. min/maxOccurs enforcement  -> Parse Error vs Validation Error (Parsed arrays)
//!   └─ 7. reorder_children_qname_from -> stably sort [initial_child_count..]
//! ```
//!
//! # State Scoping Invariants
//!
//! - `parse_single_unordered_element_occurrence` always saves and restores `current_term_id`,
//!   `current_occurs_index`, and `in_array_context` even when separator matching or element
//!   decoding returns `Err`.
//! - Speculative duplicate-scalar probing swaps out `self.pou_stack` for a fresh singleton
//!   `PouKind::Occurrence` frame so any discriminator inside the probed scalar cannot mutate
//!   the enclosing container's Point of Uncertainty state.
//!
//! # Separation & Speculative Probing Details
//!
//! - **Prefix / Infix / Postfix Separators**: Both element members and non-element model groups
//!   consume `Prefix` separators unconditionally, `Infix` separators only when
//!   `total_element_count > 0`, and `Postfix` separators unconditionally after the member body.
//!   Empty-only separator specifications (`%ES;`) are skipped without alignment or scanning.
//! - **Outer Delimiter Disambiguation**: Under `trailingEmptyStrict`, a separator remaining at
//!   the cursor after the greedy loop is permitted only when `self.has_following_enclosing_sibling`
//!   is `true`, `sep_pos != SeparatorPosition::Postfix`, and `peek_outer_in_scope_delimiter`
//!   confirms the delimiter belongs to an enclosing container's prefix `[0..outer_delims_len]`.
//! - **Duplicate Scalar Detection**: If unconsumed input remains after the greedy loop (and not
//!   at an enclosing terminator), satisfied scalar members (`minOccurs == 1 && maxOccurs == 1`)
//!   are speculatively probed inside an isolated singleton PoU stack; a probe that succeeds and
//!   consumes `> 0` bits produces `Scalar Element Error` instead of falling through to
//!   `Left Over Data`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Discriminators and backtracking
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — `dfdl:emptyElementParsePolicy`
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence separators and positions
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — `dfdl:separatorSuppressionPolicy`
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) — `dfdl:sequenceKind="unordered"` and `dfdl:initiatedContent`
//! - [DFDL 1.0 §14.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570189) — Unordered sequence parsing rules
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Element occurrence bounds and `occursCountKind`
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`

extern crate alloc;

use super::super::{ParserEngine, ValidationMode};
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::InfosetBuilder;
use dfdl_sir::semantic::{
    EffectFlags, SemanticSchema, SemanticTerm, SemanticTermKind, SequencePlan,
};
use dfdl_sir::types::{
    AlignmentKind, EmptyElementParsePolicy, NodeId, OccursCountKind, SeparatorPosition,
    SeparatorSuppressionPolicy,
};

/// Separator and enclosing sequence context for [`ParserEngine::parse_single_unordered_element_occurrence`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnorderedElemCtx<'a> {
    /// Optional sequence separator literal/entity string.
    pub(crate) sep_opt: Option<&'a str>,
    /// Sequence `dfdl:separatorPosition`.
    pub(crate) sep_pos: SeparatorPosition,
    /// Enclosing sequence `dfdl:alignmentKind`.
    pub(crate) seq_alignment_kind: AlignmentKind,
    /// Enclosing sequence `dfdl:bitOrder`.
    pub(crate) seq_bit_order: dfdl_core::io::traits::BitOrder,
    /// Total committed represented occurrences across all sequence members so far.
    pub(crate) total_element_count: usize,
    /// Committed occurrence count for this candidate element so far.
    pub(crate) cur_count: usize,
    /// Whether the enclosing sequence sets `dfdl:initiatedContent="yes"`.
    pub(crate) parent_initiated_content: bool,
}

/// Separator configuration passed to [`ParserEngine::parse_unordered_sequence`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnorderedSeqSepOpts<'a> {
    /// Optional sequence separator literal/entity string.
    pub(crate) sep_opt: Option<&'a str>,
    /// Sequence `dfdl:separatorPosition`.
    pub(crate) sep_pos: SeparatorPosition,
    /// Sequence `dfdl:separatorSuppressionPolicy`.
    pub(crate) sep_policy: SeparatorSuppressionPolicy,
    /// Saved length of the outer delimiter stack.
    pub(crate) outer_delims_len: usize,
}

impl<'a> ParserEngine<'a> {
    /// Parses a single candidate element occurrence inside an unordered sequence, including any
    /// enclosing prefix, infix, or postfix sequence separator.
    ///
    /// Establishes occurrence-scoped `current_term_id` and (for non-scalar elements) 1-based
    /// `current_occurs_index` / `in_array_context` state, evaluates pattern statements, delegates
    /// framing and payload decoding to `parse_single_element_occurrence_with_stop`, and guarantees
    /// restoration of all saved engine cursor metadata before returning.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic `<xs:element>` term to attempt at the current reader bit position.
    /// * `builder` - Mutable `InfosetBuilder` receiving emitted element nodes and values.
    /// * `sep_opt` - Evaluated separator string of the enclosing unordered sequence, or `None`.
    /// * `sep_pos` - Separator placement (`Prefix`, `Infix`, or `Postfix`) on the sequence.
    /// * `seq_alignment_kind` - Enclosing sequence's `dfdl:alignmentKind` used for separator MTA.
    /// * `seq_bit_order` - Enclosing sequence's `dfdl:bitOrder` applied when matching separators.
    /// * `total_element_count` - Number of represented sequence occurrences already committed in
    ///   this unordered sequence (`0`-based; infix separators are required only when `> 0`).
    /// * `cur_count` - Number of previously committed occurrences of `term` (`0`-based; converted
    ///   to 1-based `fn:occursIndex()` as `cur_count + 1` when `term.max_occurs() != Some(1)`).
    /// * `parent_initiated_content` - `true` when the enclosing unordered sequence specifies
    ///   `dfdl:initiatedContent="yes"`.
    /// * `treat_as_absent_out` - Out-parameter reset to `false` on entry and set to `true` when
    ///   `dfdl:emptyElementParsePolicy="treatAsAbsent"` flags an empty occurrence as absent.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the separator(s) and element occurrence succeed (or report `treatAsAbsent`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if prefix/infix/postfix separator matching fails (including encountering a
    /// longer enclosing terminator), pattern statements fail, or element framing/content decoding
    /// fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — `dfdl:emptyElementParsePolicy`
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence separator positioning
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) — Unordered sequence occurrences
    /// - [DFDL 1.0 §14.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570189) — Unordered element parsing
    pub(crate) fn parse_single_unordered_element_occurrence(
        &mut self,
        term: &'a SemanticTerm,
        builder: &mut InfosetBuilder,
        ctx: UnorderedElemCtx<'_>,
        treat_as_absent_out: &mut bool,
    ) -> DFDLResult<()> {
        let UnorderedElemCtx {
            sep_opt,
            sep_pos,
            seq_alignment_kind,
            seq_bit_order,
            total_element_count,
            cur_count,
            parent_initiated_content,
        } = ctx;
        // Scope `current_term_id` to this candidate element so diagnostics and `dfdl:property()`
        // reflect `term` for both separator matching and element decoding, then restore on exit.
        let prev_term_id = self.current_term_id;
        self.current_term_id = Some(term.id);
        // Defensively clear the out-flag so early separator errors never leave a stale `true`.
        *treat_as_absent_out = false;
        // Wrap the body in an IIFE so `self.current_term_id` is always restored regardless of `?`.
        let res = (|| -> DFDLResult<()> {
            // Match leading separator before the element when `Prefix`, or when `Infix` after at least
            // one prior committed member (`total_element_count > 0`). Empty-only `%ES;` matches 0 bits.
            if let Some(sep) = sep_opt {
                if !Self::is_empty_only_delimiter(sep)
                    && (sep_pos == SeparatorPosition::Prefix
                        || (sep_pos == SeparatorPosition::Infix && total_element_count > 0))
                {
                    // Snapshot the active delimiter encoding (`Copy`) for separator MTA checks.
                    // Pass `Some(term)` as `elem_ctx` so separator failures identify the candidate,
                    // while `seq_alignment_kind` and `seq_bit_order` govern separator alignment.
                    let d_enc = self.delim_scope.encoding;
                    self.match_sequence_separator(
                        super::SeparatorMatchSpec {
                            sep,
                            pos: sep_pos,
                            alignment_kind: seq_alignment_kind,
                            bit_order: seq_bit_order,
                            encoding: &d_enc,
                        },
                        builder,
                        Some(term),
                    )?;
                }
            }

            // Save array-indexing context and switch to 1-based `fn:occursIndex()` for array/optional
            // members (`maxOccurs != 1`); scalar members (`maxOccurs == 1`) inherit outer context.
            let prev_occurs_index = self.current_occurs_index;
            let prev_in_array = self.in_array_context;
            if term.max_occurs() != Some(1) {
                // `cur_count` is 0-based committed occurrences, so the next candidate is `cur_count + 1`.
                self.current_occurs_index = cur_count.saturating_add(1);
                self.in_array_context = true;
            }
            // Run pre-framing pattern statements (`assert`/`discriminator`) first, then parse a single
            // occurrence with framing applied (`apply_framing=true`) inside an occurrence PoU.
            // Stop-value checking is disabled (`check_stop_value=false`) for unordered sequences because
            // occurrences are interleaved across members rather than parsed as one contiguous array.
            let occ_res = self
                .evaluate_element_pattern_statements(term, builder)
                .and_then(|()| {
                    // `unused_stop` is required by `parse_single_element_occurrence_with_stop` API even
                    // though `check_stop_value` is `false`.
                    let mut unused_stop = false;
                    // Boolean flags passed below:
                    // - `is_occurrence_pou = true`: enables occurrence-level PoU discriminator rules.
                    // - `parent_initiated_content`: forwards unordered sequence's `initiatedContent`.
                    // - `apply_framing = true`: applies `leadingSkip`, alignment, `bitOrder`, `trailingSkip`.
                    // - `check_stop_value = false`: unordered members do not stop on `occursStopValue`.
                    self.parse_single_element_occurrence_with_stop(
                        term,
                        builder,
                        super::occurrence::OccurrenceFlags {
                            is_occurrence_pou: true,
                            parent_initiated_content,
                            apply_framing: true,
                            check_stop_value: false,
                        },
                        &mut unused_stop,
                        treat_as_absent_out,
                    )
                });
            // Always restore array index state before checking `occ_res?` so errors do not leak index.
            self.current_occurs_index = prev_occurs_index;
            self.in_array_context = prev_in_array;
            occ_res?;

            // Match trailing separator after the element when `Postfix` and non-empty-only.
            // Note: if an enclosing terminator matches strictly longer than `sep`,
            // `match_sequence_separator` raises a Parse Error so the PoU can backtrack cleanly.
            if let Some(sep) = sep_opt {
                if sep_pos == SeparatorPosition::Postfix && !Self::is_empty_only_delimiter(sep) {
                    // Re-read `delim_encoding` in case element parsing restored or adjusted it.
                    let d_enc = self.delim_scope.encoding;
                    self.match_sequence_separator(
                        super::SeparatorMatchSpec {
                            sep,
                            pos: sep_pos,
                            alignment_kind: seq_alignment_kind,
                            bit_order: seq_bit_order,
                            encoding: &d_enc,
                        },
                        builder,
                        Some(term),
                    )?;
                }
            }

            Ok(())
        })();
        // Restore caller's `current_term_id` on all exit paths (success or error).
        self.current_term_id = prev_term_id;
        res
    }

    /// Parses an unordered sequence (`dfdl:sequenceKind="unordered"`) and reorders emitted
    /// infoset children into schema declaration order.
    ///
    /// Executes the following multi-phase pipeline:
    /// 1. **Canonical Name Collection**: Flattens `seq.members` (through nested sequences, choices,
    ///    and group references) into `(namespace, local_name)` pairs for post-parse reordering.
    /// 2. **Greedy Speculative Parse Loop**: Repeatedly probes represented members in schema order
    ///    inside `PouKind::Occurrence` frames, restarting from index `0` after each accepted match
    ///    until a full pass yields no match. Handles zero-bit anti-infinite-loop suppression,
    ///    `maxOccursBounds` enforcement, and discriminator / fatal-error propagation.
    /// 3. **Trailing Separator Enforcement**: Rejects unconsumed literal separators when
    ///    `sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict`, unless an enclosing
    ///    following sibling owns the delimiter (`outer_delims_len`).
    /// 4. **Non-Represented Elements**: Evaluates elements lacking physical representation (e.g.
    ///    `dfdl:inputValueCalc`) after all wire occurrences are in the infoset.
    /// 5. **Duplicate Scalar Probe**: When not at EOF or an enclosing terminator, speculatively
    ///    probes already-satisfied scalar members (`minOccurs=1`, `maxOccurs=1`) so duplicate
    ///    scalar data reports a `Scalar Element Error` rather than `Left Over Data`.
    /// 6. **Cardinality & Validation Checks**: Enforces `minOccurs`/`maxOccurs` parse and
    ///    validation rules (`OccursCountKind::Parsed` arrays record validation errors rather than
    ///    parse errors when `ValidationMode` is active).
    /// 7. **Infoset Reordering**: Stably sorts children from `initial_child_count` onward via
    ///    `InfosetBuilder::reorder_children_qname_from`.
    ///
    /// # Arguments
    ///
    /// * `seq_term` - Semantic descriptor of the unordered `<xs:sequence>` (or `<xs:all>`).
    /// * `seq` - Lowered `SequencePlan` listing member `NodeId`s in schema declaration order.
    /// * `builder` - Mutable `InfosetBuilder` collecting child elements in parse order before
    ///   final canonicalization.
    /// * `sep_opt` - Evaluated separator delimiter string, or `None` if unseparated.
    /// * `sep_pos` - Separator position (`Prefix`, `Infix`, or `Postfix`).
    /// * `sep_policy` - Sequence's `dfdl:separatorSuppressionPolicy`.
    /// * `outer_delims_len` - Prefix length of `self.in_scope_delimiters` belonging to enclosing
    ///   containers, used to distinguish an outer sibling's delimiter from a trailing separator.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all members satisfy parse-time cardinality constraints and the child slice
    /// `[initial_child_count..]` has been reordered to schema order.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` on fatal/discriminated member parse errors, `maxOccursBounds` overflow,
    /// strict trailing separators, duplicate scalar elements, missing required members, or
    /// `dfdl:inputValueCalc` evaluation failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Points of Uncertainty
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Discriminators
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — `dfdl:separatorSuppressionPolicy`
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) — Unordered sequences (`dfdl:sequenceKind="unordered"`)
    /// - [DFDL 1.0 §14.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570189) — Unordered sequence parsing & infoset reordering
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Element occurrence counts
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`
    pub(crate) fn parse_unordered_sequence(
        &mut self,
        seq_term: &SemanticTerm,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        sep_opts: UnorderedSeqSepOpts<'_>,
    ) -> DFDLResult<()> {
        let UnorderedSeqSepOpts {
            sep_opt,
            sep_pos,
            sep_policy,
            outer_delims_len,
        } = sep_opts;
        // Cache `initiatedContent` flag so each speculative occurrence PoU inherits it.
        let initiated_content = seq.initiated_content;
        // Record 0-based start index in the active parent's children so only children appended by
        // this sequence are reordered at the end (earlier siblings remain untouched).
        let initial_child_count = builder.current_child_count();
        // Per-member committed occurrence counts indexed identically to `seq.members`.
        let mut counts = alloc::vec![0usize; seq.members.len()];
        // Total committed represented occurrences across all members (drives Infix separator rule).
        let mut total_element_count: usize = 0;

        /// Recursively collects `(namespace, local_name)` pairs in schema declaration order from
        /// `node_id` into `out`, guarding against cyclic group graphs via `visited`.
        ///
        /// Descends transparently through nested `Sequence`, `Choice`, and `GroupRef` terms so
        /// elements inside inline or referenced model groups are ordered at their schema position.
        /// Uses a small `Vec<NodeId>` for `visited` to stay `alloc`-light without hash/tree maps,
        /// since unordered sequence member subgraphs are bounded and shallow.
        ///
        /// # Arguments
        ///
        /// * `schema` - Compiled `SemanticSchema` used to resolve `NodeId` terms.
        /// * `node_id` - Root `NodeId` of the member subtree to traverse.
        /// * `visited` - Cycle-guard set of already visited `NodeId`s for the traversal.
        /// * `out` - Output list receiving `(Option<Namespace>, local_name)` pairs in DFS order.
        fn collect_member_elem_names(
            schema: &SemanticSchema,
            node_id: NodeId,
            visited: &mut alloc::vec::Vec<NodeId>,
            out: &mut alloc::vec::Vec<(Option<dfdl_core::types::Namespace>, alloc::string::String)>,
        ) {
            // Skip already-visited nodes to guarantee termination on recursive group references.
            if visited.contains(&node_id) {
                return;
            }
            visited.push(node_id);
            // Silently ignore dangling NodeIds during name collection; parse loop checks them too.
            let Some(t) = schema.semantic_term(node_id) else {
                return;
            };
            match &t.kind {
                // Leaf element: record its qualified name in canonical schema declaration order.
                SemanticTermKind::SimpleElement { .. }
                | SemanticTermKind::ComplexElement { .. } => {
                    out.push((t.name.namespace.clone(), t.name.local_name.clone()));
                }
                // Nested sequence: traverse members left-to-right.
                SemanticTermKind::Sequence(s) => {
                    for m in &s.members {
                        collect_member_elem_names(schema, m.member_id, visited, out);
                    }
                }
                // Nested choice: traverse branches in schema order.
                SemanticTermKind::Choice(c) => {
                    for b in &c.branches {
                        collect_member_elem_names(schema, b.branch_id, visited, out);
                    }
                }
                // Group reference: follow `immediate_target` to the referenced model group.
                SemanticTermKind::GroupRef(g) => {
                    collect_member_elem_names(schema, g.immediate_target, visited, out);
                }
            }
        }
        // Build the canonical schema-order QName table once before parsing begins.
        // Pre-size to `seq.members.len()` (exact when all direct members are elements).
        let mut schema_names = alloc::vec::Vec::with_capacity(seq.members.len());
        let mut visited_names = alloc::vec::Vec::new();
        for member in &seq.members {
            collect_member_elem_names(
                self.schema,
                member.member_id,
                &mut visited_names,
                &mut schema_names,
            );
        }

        // Greedy unordered match loop: each iteration tries members in schema order and restarts
        // from member 0 on the first accepted match until an entire pass makes no progress.
        loop {
            // Sample EOF once per outer pass; any successful match breaks and re-samples EOF.
            let at_eof = self.reader.is_eof();
            let mut matched_any = false;
            for (idx, member) in seq.members.iter().enumerate() {
                let member_id = member.member_id;
                // Skip unresolved NodeIds defensively (schema compiler validates references ahead of time).
                let member_term = match self.schema.semantic_term(member_id) {
                    Some(t) => t,
                    None => continue,
                };

                match &member_term.kind {
                    SemanticTermKind::SimpleElement { occurrence, .. }
                    | SemanticTermKind::ComplexElement { occurrence, .. } => {
                        // Skip non-represented elements (e.g. `dfdl:inputValueCalc`); they have no
                        // wire representation and are evaluated after all physical members parse.
                        if !self.schema.term_has_representation(member_id) {
                            continue;
                        }
                        let min_occurs = occurrence.min_occurs;
                        let max_occ_opt = occurrence.max_occurs;
                        // Required scalar (`1..=1`) must still respect its `1` cap even if
                        // `occursCountKind` defaults to `Parsed`. Non-scalar `Parsed` arrays are
                        // unbounded during parsing (`usize::MAX`) and checked against `maxOccurs`
                        // during validation; non-`Parsed` members honor explicit `maxOccurs` (or
                        // `usize::MAX` for `maxOccurs="unbounded"`).
                        let is_scalar = min_occurs == 1 && max_occ_opt == Some(1);
                        let max_occurs = if !is_scalar
                            && occurrence.occurs_count_kind == OccursCountKind::Parsed
                        {
                            usize::MAX
                        } else {
                            max_occ_opt.unwrap_or(usize::MAX)
                        };
                        let cur_count = counts.get(idx).copied().unwrap_or(0);
                        // Do not exceed `max_occurs`, and at EOF stop trying optional/satisfied
                        // occurrences while still allowing required unsatisfied ones to fail cleanly
                        // or match zero-length/empty representations if permitted.
                        if cur_count >= max_occurs || (at_eof && cur_count >= min_occurs) {
                            continue;
                        }

                        // Checkpoint reader bit position, infoset builder, and delimiter state so
                        // non-fatal failures or suppressed empty matches can roll back cleanly.
                        let cp = self.checkpoint_state(builder);

                        // Open an occurrence Point of Uncertainty for this candidate attempt;
                        // `initiated_content` resolves the PoU automatically on initiator match.
                        let pou = self.begin_pou(crate::PouKind::Occurrence { initiated_content });
                        let mut treat_as_absent = false;
                        let parse_res = self.parse_single_unordered_element_occurrence(
                            member_term,
                            builder,
                            UnorderedElemCtx {
                                sep_opt,
                                sep_pos,
                                seq_alignment_kind: seq_term.framing.alignment_kind,
                                seq_bit_order: seq_term.framing.bit_order,
                                total_element_count,
                                cur_count,
                                parent_initiated_content: initiated_content,
                            },
                            &mut treat_as_absent,
                        );
                        // Pop the PoU and capture whether a discriminator or `initiatedContent`
                        // resolved it (making failures fatal and suppressing optional zero-bit skip).
                        let discriminated = self.end_pou(pou);
                        match parse_res {
                            Ok(()) => {
                                // Capture post-parse reader bit cursor (`BitPos`) to detect 0-bit
                                // consumption relative to `cp.reader_cp.bit_position`.
                                let new_reader_cp = self.reader.checkpoint();
                                // Detect whether any infoset child was materialized in this attempt.
                                let pushed_elem = builder.checkpoint() != cp.builder_cp;
                                // Explicitly nilled elements (`is_nil()` or `nil_attribute`) are
                                // never suppressed as absent empty strings.
                                let last_is_nilled = pushed_elem
                                    && builder.last_child_element().is_some_and(|e| {
                                        e.state.is_nil() || e.nil_attribute.is_some()
                                    });
                                // Simple elements without `inputValueCalc` are subject to
                                // `dfdl:emptyElementParsePolicy="treatAsAbsent"` when empty.
                                let is_simple_repr = member_term.simple_type().is_some()
                                    && !member_term
                                        .analysis
                                        .local_effects
                                        .contains(EffectFlags::HAS_INPUT_VALUE_CALC);
                                // Treat occurrence as absent if explicitly signaled or if a
                                // non-nilled simple represented element with `TreatAsAbsent`
                                // consumed 0 bits or produced a 0-length empty `String`/`HexBinary`.
                                // Checking `location.len == 0` catches zero-length delimited/empty
                                // representations even when framing alignment/cursor checks align.
                                let empty_treat_as_absent = treat_as_absent
                                    || (is_simple_repr
                                        && !last_is_nilled
                                        && member_term.framing.empty_element_parse_policy
                                            == EmptyElementParsePolicy::TreatAsAbsent
                                        && (new_reader_cp.bit_position == cp.reader_cp.bit_position
                                            || (pushed_elem
                                                && builder.last_child_element().is_some_and(|e| {
                                                    e.location.is_none_or(|(_, len)| len == 0)
                                                        && (matches!(
                                                            e.state,
                                                            dfdl_core::infoset::state::ElementState::Value(dfdl_core::infoset::DfdlValue::String(ref s)) if s.is_empty()
                                                        ) || matches!(
                                                            e.state,
                                                            dfdl_core::infoset::state::ElementState::Value(dfdl_core::infoset::DfdlValue::HexBinary(ref b)) if b.is_empty()
                                                        ))
                                                }))));
                                // Check whether a non-empty sequence separator lies immediately ahead;
                                // used to avoid spinning infinitely on empty optional elements when
                                // `sep_policy == Never` after at least one occurrence (`len > 0`
                                // ensures `%ES;` does not count as a physical separator ahead).
                                let has_next_sep = sep_opt.is_some_and(|sep| {
                                    !Self::is_empty_only_delimiter(sep)
                                        && self
                                            .peek_delimiter_match_length(sep)
                                            .is_some_and(|len| len > 0)
                                });
                                // Suppress and roll back empty/absent matches so the unordered loop
                                // cannot spin forever on zero-width optional elements:
                                // - Always roll back when `empty_treat_as_absent` holds.
                                // - Otherwise, if undiscriminated, 0 bits were consumed, and
                                //   `cur_count >= min_occurs`, suppress when either non-nilled with
                                //   suppressible separators (`sep_policy != Never`) or when already
                                //   past the first occurrence (`cur_count > 0`) with no separator ahead.
                                if empty_treat_as_absent
                                    || (!discriminated
                                        && new_reader_cp.bit_position == cp.reader_cp.bit_position
                                        && cur_count >= min_occurs
                                        && ((!last_is_nilled
                                            && sep_policy != SeparatorSuppressionPolicy::Never)
                                            || (cur_count > 0 && !has_next_sep)))
                                {
                                    self.rollback_state(builder, &cp)?;
                                    continue;
                                }
                                // Enforce tunable `dfdl:maxOccursBounds` and runtime
                                // `max_array_occurrences` limits before committing an occurrence.
                                // Both emit fatal `ImplementationLimit` so PoUs cannot backtrack.
                                if let Some(bound) = self.schema.max_occurs_bounds() {
                                    if cur_count >= bound {
                                        let msg = alloc::format!(
                                            "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                                            bound, member_term.name.local_name
                                        );
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::ImplementationLimit,
                                            &msg,
                                        ));
                                    }
                                }
                                if !self
                                    .limits
                                    .check_array_occurrences(cur_count.saturating_add(1))
                                {
                                    let msg = alloc::format!(
                                        "Implementation Limit: max_array_occurrences limit of {} exceeded for element '{}'",
                                        self.limits.max_array_occurrences,
                                        member_term.name.local_name
                                    );
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::ImplementationLimit,
                                        &msg,
                                    ));
                                }
                                // Commit this occurrence: increment both per-member count and total
                                // sequence element count, then break to restart from member 0.
                                if let Some(c) = counts.get_mut(idx) {
                                    *c = c.saturating_add(1);
                                }
                                total_element_count = total_element_count.saturating_add(1);
                                matched_any = true;
                                break;
                            }
                            Err(e) => {
                                // A resolved PoU (`discriminated`) or fatal error aborts immediately
                                // without risking `max_backtrack_bytes` masking the root cause (`AUD-07`).
                                if e.is_fatal() || discriminated {
                                    let _ = self.rollback_checkpoint(
                                        builder,
                                        &cp,
                                        crate::checkpoint::RollbackMode::FatalPreserveDiagnostics,
                                    );
                                    return Err(e);
                                }
                                let rb_res = self.rollback_state(builder, &cp);
                                if let Err(rb_err) = rb_res {
                                    if rb_err.is_fatal() {
                                        return Err(rb_err);
                                    }
                                }
                            }
                        }
                    }
                    // Non-element model group member (`Sequence`, `Choice`, or `GroupRef`):
                    // model groups in an unordered sequence may occur at most once (`cur_count < 1`).
                    _ => {
                        let cur_count = counts.get(idx).copied().unwrap_or(0);
                        // Skip if already matched once or if at EOF when representation is required
                        // (empty/unrepresented groups may still evaluate at EOF).
                        if cur_count >= 1
                            || (at_eof && self.schema.term_requires_representation(member_id))
                        {
                            continue;
                        }
                        // Checkpoint state and open a PoU around the group member and its separator.
                        let cp = self.checkpoint_state(builder);
                        let pou = self.begin_pou(crate::PouKind::Occurrence { initiated_content });
                        // Wrap separator + group + postfix separator in an IIFE so PoU cleanup and
                        // rollback run uniformly if any step returns `Err`.
                        let group_res = (|| -> DFDLResult<()> {
                            // Match Prefix or Infix (when `total_element_count > 0`) separator
                            // using the enclosing sequence's effective encoding (`elem_ctx=None`
                            // because no single element owns a model-group separator).
                            if let Some(sep) = sep_opt {
                                if !Self::is_empty_only_delimiter(sep)
                                    && (sep_pos == SeparatorPosition::Prefix
                                        || (sep_pos == SeparatorPosition::Infix
                                            && total_element_count > 0))
                                {
                                    let seq_enc = self.eff_encoding_sir(seq_term);
                                    self.match_sequence_separator(
                                        super::SeparatorMatchSpec {
                                            sep,
                                            pos: sep_pos,
                                            alignment_kind: seq_term.framing.alignment_kind,
                                            bit_order: seq_term.framing.bit_order,
                                            encoding: &seq_enc,
                                        },
                                        builder,
                                        None,
                                    )?;
                                }
                            }
                            // Only propagate `initiatedContent` into the child model group if that
                            // child group itself has physical representation.
                            self.parse_term_with_initiated_parent(
                                member_id,
                                builder,
                                initiated_content && self.schema.term_has_representation(member_id),
                            )?;
                            // Match Postfix separator after the model group if present; re-evaluate
                            // `eff_encoding_sir(seq_term)` in case the child group altered state.
                            if let Some(sep) = sep_opt {
                                if !Self::is_empty_only_delimiter(sep)
                                    && sep_pos == SeparatorPosition::Postfix
                                {
                                    let seq_enc = self.eff_encoding_sir(seq_term);
                                    self.match_sequence_separator(
                                        super::SeparatorMatchSpec {
                                            sep,
                                            pos: sep_pos,
                                            alignment_kind: seq_term.framing.alignment_kind,
                                            bit_order: seq_term.framing.bit_order,
                                            encoding: &seq_enc,
                                        },
                                        builder,
                                        None,
                                    )?;
                                }
                            }
                            Ok(())
                        })();
                        // End PoU before inspecting `group_res` so `discriminated` covers any error.
                        let discriminated = self.end_pou(pou);
                        match group_res {
                            Ok(()) => {
                                // Commit the model-group occurrence and restart from member 0.
                                if let Some(c) = counts.get_mut(idx) {
                                    *c = c.saturating_add(1);
                                }
                                total_element_count = total_element_count.saturating_add(1);
                                matched_any = true;
                                break;
                            }
                            Err(e) => {
                                // Preserve diagnostics without risking `max_backtrack_bytes` on
                                // fatal or already-discriminated errors (`AUD-07`).
                                if e.is_fatal() || discriminated {
                                    let _ = self.rollback_checkpoint(
                                        builder,
                                        &cp,
                                        crate::checkpoint::RollbackMode::FatalPreserveDiagnostics,
                                    );
                                    return Err(e);
                                }
                                let rb_res = self.rollback_state(builder, &cp);
                                if let Err(rb_err) = rb_res {
                                    if rb_err.is_fatal() {
                                        return Err(rb_err);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Terminate the greedy loop once a full pass across `seq.members` matches nothing.
            if !matched_any {
                break;
            }
        }

        // Under `trailingEmptyStrict`, reject any unconsumed trailing separator at the cursor unless
        // we are at EOF, at an in-scope terminator, or the delimiter actually belongs to an outer
        // enclosing sibling (`Prefix`/`Infix` with `has_following_enclosing_sibling`).
        if sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict {
            if let Some(sep) = sep_opt {
                // Only literal non-empty separators can remain unconsumed on the wire; also skip
                // when an in-scope terminator is immediately at the cursor because the enclosing
                // container's terminator takes precedence over trailing-separator rejection.
                if !sep.is_empty()
                    && !self.reader.is_eof()
                    && !self.peek_any_in_scope_terminator()
                    && self.peek_literal_delimiter(sep)
                {
                    // A `Postfix` separator cannot belong to an upcoming outer sibling; only
                    // `Prefix` or `Infix` may match an enclosing delimiter at `[0..outer_delims_len]`.
                    let allow_outer_sep = self.has_following_enclosing_sibling
                        && sep_pos != SeparatorPosition::Postfix
                        && self.peek_outer_in_scope_delimiter(outer_delims_len);
                    if !allow_outer_sep {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Trailing separators found with trailingEmptyStrict separatorSuppressionPolicy",
                        ));
                    }
                }
            }
        }

        // Process non-represented (e.g. `dfdl:inputValueCalc`) elements after all physical members
        // have parsed so their XPath expressions see the populated sibling infoset, while still
        // honoring full `minOccurs`/`maxOccurs`/`occursCount` rules (with `sep_opt: None` and
        // `parent_initiated_content: false` since no wire bytes are read).
        for (idx, member) in seq.members.iter().enumerate() {
            let member_id = member.member_id;
            let member_term = match self.schema.semantic_term(member_id) {
                Some(t) => t,
                None => continue,
            };
            if member_term.is_element() && !self.schema.term_has_representation(member_id) {
                // `SeparatorParseContext` suppresses separator consumption (`sep_opt: None`) and
                // `initiatedContent` while forwarding `member_idx` and `is_last_member` metadata
                // alongside `seq_term` framing for consistent diagnostics and occurrence bounds.
                let (occurrences_parsed, _) = self.parse_element_with_separators(
                    member_term,
                    builder,
                    super::SeparatorParseContext {
                        sep_opt: None,
                        sep_pos,
                        sep_policy,
                        seq_alignment_kind: seq_term.framing.alignment_kind,
                        seq_bit_order: seq_term.framing.bit_order,
                        total_element_count,
                        member_idx: idx,
                        is_last_member: idx == seq.members.len().saturating_sub(1),
                        parent_initiated_content: false,
                    },
                )?;
                // Record computed occurrence count for the cardinality validation pass below.
                if let Some(c) = counts.get_mut(idx) {
                    *c = occurrences_parsed;
                }
            }
        }

        // Check whether every sequence member already satisfies its minimum occurrence requirement.
        // Missing NodeIds are treated as satisfied (`is_none_or`), and non-element groups without
        // required representation are satisfied even at count 0.
        let all_min_satisfied = seq.members.iter().enumerate().all(|(idx, member)| {
            let member_id = member.member_id;
            self.schema.semantic_term(member_id).is_none_or(|m_term| {
                if m_term.is_element() {
                    counts.get(idx).copied().unwrap_or(0) >= m_term.min_occurs()
                } else {
                    counts.get(idx).copied().unwrap_or(0) >= 1
                        || !self.schema.term_requires_representation(member_id)
                }
            })
        });
        // If an enclosing container's terminator sits immediately at the cursor, the unordered
        // sequence has cleanly reached its boundary and must not probe for duplicate scalars.
        let at_enclosing_terminator = self.peek_any_in_scope_terminator();
        // Only probe duplicate scalar occurrences when we are not already at an enclosing
        // terminator and either no outer following sibling exists or required members remain missing
        // (when an outer sibling follows and all mins are met, remaining bytes belong to the sibling).
        if !self.reader.is_eof()
            && !at_enclosing_terminator
            && (!self.has_following_enclosing_sibling || !all_min_satisfied)
        {
            // Probe already-satisfied scalar members (`maxOccurs=1`) so duplicate scalar
            // occurrences report a clear Scalar Element Error instead of Left Over Data (§14.3).
            for (idx, member) in seq.members.iter().enumerate() {
                let member_id = member.member_id;
                let Some(member_term) = self.schema.semantic_term(member_id) else {
                    continue;
                };
                if member_term.is_element() {
                    let cur_count = counts.get(idx).copied().unwrap_or(0);
                    if member_term.min_occurs() == 1
                        && member_term.max_occurs() == Some(1)
                        && cur_count >= 1
                        && self.schema.term_has_representation(member_id)
                    {
                        // Isolate the speculative probe with a fresh checkpoint and singleton PoU
                        // stack so discriminators inside the probe cannot affect outer PoUs, then
                        // always roll back regardless of whether the probe matched.
                        let cp = self.checkpoint_state(builder);
                        let saved_pou_stack = core::mem::replace(
                            &mut self.pou.stack,
                            alloc::vec![crate::PointOfUncertainty {
                                kind: crate::PouKind::Occurrence { initiated_content },
                                is_discriminated: false,
                            }],
                        );
                        // Skip `unused_taa` because duplicate scalar probing only checks whether a
                        // second physical occurrence (`consumed_bits > 0`) exists at the cursor.
                        let mut unused_taa = false;
                        let probe_res = self.parse_single_unordered_element_occurrence(
                            member_term,
                            builder,
                            UnorderedElemCtx {
                                sep_opt,
                                sep_pos,
                                seq_alignment_kind: seq_term.framing.alignment_kind,
                                seq_bit_order: seq_term.framing.bit_order,
                                total_element_count,
                                cur_count,
                                parent_initiated_content: initiated_content,
                            },
                            &mut unused_taa,
                        );
                        // Restore outer `pou_stack` before measuring bit consumption and rolling back.
                        self.pou.stack = saved_pou_stack;
                        // Compute exact bit delta from `cp` before `rollback_state` rewinds the cursor.
                        let consumed_bits = self
                            .reader
                            .position()
                            .0
                            .saturating_sub(cp.reader_cp.bit_position.0);
                        self.rollback_state(builder, &cp)?;
                        // Propagate fatal errors (e.g., `ImplementationLimit` or runtime SDE)
                        // rather than discarding them during speculative duplicate probing (`AUD-F08`).
                        match probe_res {
                            Err(e) if e.is_fatal() => return Err(e),
                            // Require `consumed_bits > 0` so a zero-width match does not falsely trigger
                            // a duplicate scalar error.
                            Ok(_) if consumed_bits > 0 => {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Parse,
                                    &alloc::format!(
                                        "Parse Error: Scalar Element Error: Multiple instances detected for scalar element '{}'",
                                        member_term.name.local_name
                                    ),
                                )
                                .with_processing_kind(
                                    dfdl_core::ProcessingKind::UnorderedSequenceDuplicateScalar,
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        // Validate `minOccurs` and `maxOccurs` constraints (§14.3 & §16.1).
        for (idx, member) in seq.members.iter().enumerate() {
            let member_id = member.member_id;
            let member_term = match self.schema.semantic_term(member_id) {
                Some(t) => t,
                None => continue,
            };
            match &member_term.kind {
                SemanticTermKind::SimpleElement { occurrence, .. }
                | SemanticTermKind::ComplexElement { occurrence, .. } => {
                    let min_occurs = occurrence.min_occurs;
                    let max_occurs = occurrence.max_occurs;
                    let parsed_cnt = counts.get(idx).copied().unwrap_or(0);
                    if parsed_cnt < min_occurs {
                        let is_required_scalar = min_occurs == 1 && max_occurs == Some(1);
                        // For non-scalar `OccursCountKind::Parsed` arrays, `parsed_cnt < min_occurs`
                        // is a recoverable Validation Error (when validation is enabled) rather than
                        // a Parse Error; scalar or non-`Parsed` shortages fail parsing immediately.
                        if !is_required_scalar
                            && occurrence.occurs_count_kind == OccursCountKind::Parsed
                        {
                            // Format `prefix:local` when a namespace prefix exists; otherwise bare local name.
                            if self.validation_mode != ValidationMode::Off {
                                let display_name = if let Some(ref pfx) = member_term.name.prefix {
                                    alloc::format!("{}:{}", pfx, member_term.name.local_name)
                                } else {
                                    member_term.name.local_name.clone()
                                };
                                let msg = alloc::format!(
                                    "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}')",
                                    display_name,
                                    parsed_cnt,
                                    min_occurs,
                                    parsed_cnt,
                                    min_occurs
                                );
                                // Record validation diagnostic and track dropped count on overflow (`AUD-F20`).
                                self.push_validation_error(
                                    DFDLError::new(DFDLErrorKind::Validation, &msg)
                                        .with_validation_kind(dfdl_core::ValidationKind::MinOccurs),
                                );
                            }
                        } else {
                            // Scalar or fixed/expression/stopValue shortage is a hard Parse Error.
                            let msg = alloc::format!(
                                "Unordered sequence member '{}' failed to meet minOccurs constraint: parsed {} < minOccurs {}",
                                member_term.name.local_name, parsed_cnt, min_occurs
                            );
                            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg)
                                .with_processing_kind(dfdl_core::ProcessingKind::MinOccursNotMet));
                        }
                    }
                    // When validation is active, also check whether `OccursCountKind::Parsed`
                    // occurrences exceeded the declared `maxOccurs` bound (non-`Parsed` members
                    // were already capped at `max_occurs` in the parse loop above).
                    if self.validation_mode != ValidationMode::Off {
                        if let Some(max_occ) = max_occurs {
                            if parsed_cnt > max_occ {
                                // Qualify element name with namespace prefix if present for parity
                                // with Daffodil's validation diagnostic format.
                                let display_name = if let Some(ref pfx) = member_term.name.prefix {
                                    alloc::format!("{}:{}", pfx, member_term.name.local_name)
                                } else {
                                    member_term.name.local_name.clone()
                                };
                                let msg = alloc::format!(
                                    "Validation Error: Element '{}' failed check: occurrence count {} exceeds maxOccurs {}",
                                    display_name,
                                    parsed_cnt,
                                    max_occ
                                );
                                // Record validation diagnostic without aborting parse execution (`AUD-F20`).
                                self.push_validation_error(
                                    DFDLError::new(DFDLErrorKind::Validation, &msg)
                                        .with_validation_kind(dfdl_core::ValidationKind::MaxOccurs),
                                );
                            }
                        }
                    }
                }
                // Non-element model group members with required representation must occur once.
                _ => {
                    let parsed_cnt = counts.get(idx).copied().unwrap_or(0);
                    // Optional or non-represented model groups (`!term_requires_representation`)
                    // are valid even when `parsed_cnt == 0`.
                    if parsed_cnt == 0 && self.schema.term_requires_representation(member_id) {
                        let msg = alloc::format!(
                            "Parse Error: Required unordered sequence group member '{}' did not occur",
                            member_term.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                }
            }
        }

        // Reorder children added in this sequence according to schema definition order (§14.3).
        // `schema_name_refs` borrows `(Option<&str>, &str)` slices from `schema_names`, and
        // `reorder_children_qname_from` stably sorts `[initial_child_count..]` by `(namespace, local_name)`,
        // preserving relative order among multiple occurrences of the same element.
        let schema_name_refs: alloc::vec::Vec<(Option<&str>, &str)> = schema_names
            .iter()
            .map(|(ns, ln)| (ns.as_deref(), ln.as_str()))
            .collect();
        builder.reorder_children_qname_from(initial_child_count, &schema_name_refs);

        Ok(())
    }
}
