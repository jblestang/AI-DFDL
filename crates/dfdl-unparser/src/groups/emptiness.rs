//! Sequence member emptiness, skip-cursor advance, and separator-suppression lookahead for DFDL unparsing.
//!
//! # Architecture Role
//!
//! Within `kernel::unparser::groups`, this module supplies the lookahead, cursor-skipping,
//! emptiness classification, and suppressed-element side-effect helpers consumed by ordered
//! and unordered sequence unparsers as well as complex-element defaulting.
//!
//! # Key Invariants
//!
//! - **Pure lookahead vs. state mutation**: Lookahead helpers (`skip_term_children`,
//!   `sequence_member_has_output_from`, `member_has_output_and_advance`,
//!   `compute_subsequent_output_flags`, `complex_element_is_empty`,
//!   `group_children_are_empty`, and `is_empty_infoset_element`) never mutate the writer
//!   or engine variable state; only `find_child_elements_range_capped` advances
//!   `self.child_cursor`, and `run_suppressed_element_side_effects` executes scoped
//!   variable/validation effects for suppressed occurrences.
//! - **Cycle safety**: Recursive schema traversals (`GroupRef`, nested `Sequence`, `Choice`)
//!   maintain an explicit `visited` stack of `NodeId` entries to avoid infinite recursion on
//!   cyclic schema graphs.
//! - **QName matching & hidden groups**: Hidden terms (`is_hidden`) have no infoset
//!   representation and therefore consume zero children from `parent.children`. Non-hidden
//!   elements match contiguous children by both `local_name` and optional `namespace`,
//!   capped at `max_occurs` when following siblings could also match the same QName.
//! - **Compact bitmask representation**: `SubsequentOutputFlags` stores lookahead bits in a
//!   stack-inline `u64` whenever a sequence has `<= 64` members and falls back to
//!   `Vec<bool>` only for larger sequences.
//!
//! - **Empty representation vs. zero output**: In DFDL 1.0, an element can be absent
//!   (`ElementState::Absent`), empty (`ElementState::Empty`), nilled, or default-synthesized.
//!   Lookahead distinguishes *empty representation* (zero wire bits including delimiters,
//!   padding, skips, and escape blocks, checked by `is_empty_infoset_element`) from *member
//!   produces output* (which also accounts for `min_occurs`, `OccursCountKind`, OVC, IVC, and
//!   `SeparatorSuppressionPolicy`).
//! - **Occurrence count semantics**:
//!   - `OccursCountKind::StopValue`: always emits at least the terminating stop token, so it
//!     never counts as empty and always produces subsequent output.
//!   - `OccursCountKind::Parsed` and `OccursCountKind::Expression`: absent occurrences never
//!     synthesize defaults from `min_occurs > 0`.
//!   - `OccursCountKind::Expression` and `OccursCountKind::Fixed`: present occurrences are
//!     never suppressed even when empty under `TrailingEmpty` / `AnyEmpty`.
//!
//! # Lookahead Pipeline
//!
//! ```text
//!   compute_subsequent_output_flags(parent, members, initial_cursor, policy)
//!     ├── forward pass: member_has_output_and_advance(..., &mut sim_cursor)
//!     │     ├── element -> is_empty_infoset_element / complex_element_is_empty
//!     │     ├── sequence (unordered) -> skip_term_children_visited + sequence_member_has_output_from
//!     │     └── sequence (ordered) / choice / group ref -> recursive advance
//!     └── reverse suffix-OR pass -> SubsequentOutputFlags::{Inline(u64) | Heap(Vec<bool>)}
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty Representation)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Separators)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparser Suspensions)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{EffectFlags, SemanticSchema, SemanticTermKind, SequenceMemberPlan};
use dfdl_sir::types::{
    EmptyValueDelimiterPolicy, EscapeKind, GenerateEscapeBlock, LengthKind, LengthUnits, NilKind,
    NilValueDelimiterPolicy, NodeId, OccursCountKind, Representation, SeparatorSuppressionPolicy,
    SequenceKind,
};

use crate::UnparserEngine;

/// Compact bitset storing, for each sequence member index `i`, whether any subsequent
/// sibling (`j > i`) produces physical wire output during separator-suppression lookahead.
///
/// Uses an inline `u64` bitmask when the enclosing sequence has `<= 64` members to avoid heap
/// allocation on the common path, falling back to `Vec<bool>` for wider sequences.
///
/// # Bit Layout Invariant
///
/// Bit `i` (0-based from LSB in `Inline`, or `v[i]` in `Heap`) is `true` iff at least one
/// sibling at index `j > i` in the sequence produces non-suppressed wire output. Bits at or
/// beyond `members.len()` are always `false` (`0`).
///
/// # Why `u64` + `Vec<bool>`?
///
/// Virtually all real-world DFDL sequences contain `<= 64` members; packing them into a single
/// `u64` keeps separator-suppression lookahead allocation-free on the stack while preserving
/// correctness for arbitrarily wide sequences via `Heap(Vec<bool>)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SubsequentOutputFlags {
    /// Stack-inline bitmask for sequences with at most 64 members (`bit i == 1` iff a later sibling produces output).
    Inline(u64),
    /// Heap-allocated per-member boolean flags for sequences with more than 64 members.
    Heap(Vec<bool>),
}

impl SubsequentOutputFlags {
    /// Returns an empty `SubsequentOutputFlags` bitset with all bits cleared (`Inline(0)`).
    ///
    /// Used as a zero-cost placeholder before lookahead flags are computed or when separator
    /// suppression is disabled.
    #[inline]
    pub(super) const fn empty() -> Self {
        Self::Inline(0)
    }

    /// Returns `true` if any sequence member strictly after 0-based index `idx` produces output.
    ///
    /// # Arguments
    ///
    /// * `idx` - 0-based index of the current member within the sequence's `members` slice.
    ///
    /// # Returns
    ///
    /// `true` if a subsequent sibling after `idx` produces wire output; `false` otherwise or
    /// when `idx` is out of range (`>= 64` for `Inline`, or `>= v.len()` for `Heap`).
    ///
    /// # Edge Cases
    ///
    /// Passing `idx >= 64` on `SubsequentOutputFlags::Inline` returns `false` without panicking
    /// on shift overflow because `u32::try_from(idx)` and `s < 64` guard the right shift.
    #[inline]
    pub(super) fn get(&self, idx: usize) -> bool {
        match self {
            // Convert `idx` safely to `u32` and guard `< 64` before shifting to avoid shift overflow
            // on 32-bit or 64-bit targets when `idx >= 64`.
            Self::Inline(mask) => u32::try_from(idx)
                .ok()
                .filter(|&s| s < 64)
                .is_some_and(|s| ((mask >> s) & 1) != 0),
            // Out-of-bounds indices conservatively report no subsequent output.
            Self::Heap(v) => v.get(idx).copied().unwrap_or(false),
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Computes the cursor position after consuming all infoset children belonging to `term_id`
    /// starting at `cursor`.
    ///
    /// Used when unparsing suspended nested model groups or choices so the parent sequence
    /// can advance its `child_cursor` deterministically past the suspended region without
    /// waiting for the suspension to resolve.
    ///
    /// # Edge Cases
    ///
    /// - If `term_id` is unknown in `self.schema`, returns `cursor` unchanged.
    /// - If `term_id` is hidden (`is_hidden == true`), returns `cursor` unchanged because hidden
    ///   terms are omitted from the infoset.
    /// - Cyclic group references terminate immediately via an internal `visited` stack.
    ///
    /// # Arguments
    ///
    /// * `term_id` - Schema `NodeId` of the term (element, sequence, choice, or group ref) to skip.
    /// * `parent` - Enclosing complex `InfosetElement` whose `children` slice is scanned.
    /// * `cursor` - 0-based starting index into `parent.children`.
    ///
    /// # Returns
    ///
    /// Updated 0-based cursor index pointing immediately after all children matched by `term_id`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing Overview)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparser Suspensions)
    pub(super) fn skip_term_children(
        &self,
        term_id: NodeId,
        parent: &InfosetElement,
        cursor: usize,
    ) -> usize {
        // Seed an empty cycle-detection stack for the recursive traversal.
        let mut visited = Vec::new();
        self.skip_term_children_visited(term_id, parent, cursor, &mut visited)
    }

    /// Cycle-guarded recursive worker for `Self::skip_term_children`, advancing `cursor`
    /// across `parent.children` according to the structure of `term_id`.
    ///
    /// # Behavior by Term Kind
    ///
    /// - **Element (`SimpleElement` / `ComplexElement`)**: hidden elements consume zero infoset
    ///   children; visible elements consume contiguous QName-matching children capped at `max_occurs`.
    /// - **Sequence (`Ordered` vs. `Unordered`)**: ordered sequences step through `members` in
    ///   declaration order; unordered sequences consume any contiguous child matching any visible
    ///   element member regardless of order.
    /// - **Choice**: looks up the next child's QName in `choice_plan().select_unparse_branch` and
    ///   delegates to that branch's first term.
    /// - **GroupRef**: follows `immediate_target` transparently.
    ///
    /// # Cycle-Stack Discipline
    ///
    /// `term_id` is pushed onto `visited` upon entry and popped on return so DAG-shared global
    /// definitions visited along separate sibling paths are not mistaken for schema cycles,
    /// while true recursive group cycles terminate immediately.
    ///
    /// # Arguments
    ///
    /// * `term_id` - Schema `NodeId` of the term currently being skipped.
    /// * `parent` - Enclosing complex `InfosetElement` holding the child list.
    /// * `cursor` - 0-based starting index into `parent.children`.
    /// * `visited` - Active recursion stack of `NodeId`s used to break schema cycles.
    ///
    /// # Returns
    ///
    /// Updated 0-based cursor index after consuming any contiguous matching children.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Groups)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparser Suspensions)
    pub(super) fn skip_term_children_visited(
        &self,
        term_id: NodeId,
        parent: &InfosetElement,
        cursor: usize,
        visited: &mut Vec<NodeId>,
    ) -> usize {
        // Break potential cyclic group references immediately without advancing.
        if visited.contains(&term_id) {
            return cursor;
        }
        // Unknown term IDs consume zero children.
        let Some(term) = self.schema.semantic_term(term_id) else {
            return cursor;
        };
        visited.push(term_id);
        let next_cursor = match &term.kind {
            // Both simple and complex elements occupy contiguous infoset slots under `parent.children`
            // regardless of their internal content model.
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                // Hidden elements never appear in the infoset, so they consume zero children.
                if term.framing.is_hidden {
                    cursor
                } else {
                    // Advance past contiguous children matching `term`'s QName up to `max_occurs`.
                    let mut c = cursor;
                    while let Some(InfosetNode::Element(ref elem)) = parent.children.get(c) {
                        // Stop once `c - cursor` reaches the schema's `max_occurs` bound so
                        // trailing siblings with the same QName retain their own occurrences.
                        if occurrence
                            .max_occurs
                            .is_some_and(|cap| c.saturating_sub(cursor) >= cap)
                        {
                            break;
                        }
                        // Both `local_name` and optional `namespace` URI must match identically.
                        let same_name = elem.name.local_name == term.name.local_name
                            && match (&elem.name.namespace, &term.name.namespace) {
                                (Some(ns1), Some(ns2)) => ns1 == ns2,
                                (None, None) => true,
                                _ => false,
                            };
                        // Advance to the next candidate occurrence with saturating arithmetic to avoid overflow.
                        if same_name {
                            c = c.saturating_add(1);
                        } else {
                            // Stop at the first non-matching sibling element.
                            break;
                        }
                    }
                    c
                }
            }
            SemanticTermKind::Sequence(seq) => {
                let mut c = cursor;
                if seq.kind == SequenceKind::Unordered {
                    // Unordered sequence members only project top-level elements into the infoset.
                    // Greedily consume any contiguous child whose QName matches any visible element member.
                    while let Some(InfosetNode::Element(ref elem)) = parent.children.get(c) {
                        let matched_any = seq.members.iter().any(|m| {
                            self.schema
                                .semantic_term(m.member_id)
                                .is_some_and(|m_term| {
                                    // Only non-hidden element declarations can exist in the infoset.
                                    !m_term.framing.is_hidden
                                        && m_term.is_element()
                                        && m_term.name.local_name == elem.name.local_name
                                        && match (&m_term.name.namespace, &elem.name.namespace) {
                                            (Some(m_ns), Some(c_ns)) => m_ns == c_ns,
                                            (None, None) => true,
                                            _ => false,
                                        }
                                })
                        });
                        if matched_any {
                            c = c.saturating_add(1);
                        } else {
                            // First element not belonging to this unordered sequence ends its span.
                            break;
                        }
                    }
                } else {
                    // Ordered sequences advance the cursor sequentially through each member.
                    for m in &seq.members {
                        c = self.skip_term_children_visited(m.member_id, parent, c, visited);
                    }
                }
                c
            }
            SemanticTermKind::Choice(_) => {
                // Select the unparse branch matching the next child element QName, if present.
                if let Some(InfosetNode::Element(ref elem)) = parent.children.get(cursor) {
                    if let Some(m) = self
                        .schema
                        .choice_plan(term_id)
                        .and_then(|cp| cp.select_unparse_branch(&elem.name))
                    {
                        // Recurse into the first selected branch to consume all of its children.
                        self.skip_term_children_visited(m.first_branch(), parent, cursor, visited)
                    } else {
                        // Unmatched next element means the choice consumed no infoset children.
                        cursor
                    }
                } else {
                    // No child remaining at `cursor`; choice consumes nothing.
                    cursor
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                // Delegate through the referenced model group definition.
                self.skip_term_children_visited(gref.immediate_target, parent, cursor, visited)
            }
        };
        // Pop before returning so sibling occurrences of the same group are not treated as cycles.
        let _ = visited.pop();
        next_cursor
    }

    /// Executes `dfdl:newVariableInstance`, value/facet validation, and `dfdl:setVariable`
    /// side effects for an optional empty element whose separator and representation are
    /// suppressed during unparsing.
    ///
    /// Even when separator suppression omits all physical bits for an optional empty infoset
    /// element, DFDL still requires statement side effects and schema/facet validation (unless
    /// `self.suppress_stop_value_side_effects` is set for a lookahead stop-value probe) to run
    /// in the element's lexical namespace and XPath path context.
    ///
    /// # Execution Order
    ///
    /// 1. Save `current_namespaces` and `current_term_id`, then apply `term_namespaces(member_id)` if non-empty.
    /// 2. Push `dfdl:newVariableInstance` bindings (unless `suppress_stop_value_side_effects` is active).
    /// 3. Push `(local_name, stack_ns, occurs_index)` onto `self.path_stack`.
    /// 4. Validate simple type (`validate_unparse_value_sir`) and facets/fixed (`validate_unparse_facets_and_fixed`)
    ///    when `elem.state` holds `Value` or empty `String`/`HexBinary`.
    /// 5. Execute `dfdl:setVariable` statements unless deferred by `outputValueCalc` or stop-value suppression.
    /// 6. Always unwind `path_stack`, NVI bindings, and enclosing namespace/term context.
    ///
    /// # Edge Cases
    ///
    /// - Unknown `member_id` returns `Ok(())` without touching engine state.
    /// - Non-element terms skip value/facet validation and only run `newVariableInstance` / `setVariable`.
    /// - Wrapping steps 4–5 in an inner closure guarantees `path_stack` and variable scopes unwind
    ///   even when validation or `setVariable` returns an error.
    ///
    /// # Arguments
    ///
    /// * `member_id` - Schema `NodeId` of the suppressed sequence member element.
    /// * `elem` - Infoset element instance whose representation is being suppressed.
    /// * `occurs_index` - Optional 1-based `dfdl:occursIndex()` within an array context.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all scoped variable and validation checks pass.
    ///
    /// # Errors
    ///
    /// Propagates errors from `execute_new_variable_instances`, `validate_unparse_value_sir`,
    /// `validate_unparse_facets_and_fixed`, or `execute_set_variables` while restoring
    /// `path_stack`, `newVariableInstance` bindings, `current_namespaces`, and
    /// `current_term_id` on exit.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (DFDL Statements and Variables)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    pub(super) fn run_suppressed_element_side_effects(
        &mut self,
        member_id: NodeId,
        elem: &InfosetElement,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        let Some(term) = self.schema.semantic_term(member_id) else {
            // Unknown term IDs have no statements or facets to execute.
            return Ok(());
        };
        // Save enclosing namespace and term context so early errors or normal return restore them.
        let prev_ns = self.current_namespaces;
        let prev_term_id = self.current_term_id;
        // Override active namespace bindings only when the term defines its own non-empty scope.
        let term_ns = self.schema.term_namespaces(member_id);
        if !term_ns.is_empty() {
            self.current_namespaces = term_ns;
        }
        self.current_term_id = Some(member_id);
        // Activate `dfdl:newVariableInstance` scope unless suppressed during stop-value probing.
        let has_nvi =
            !self.suppress_stop_value_side_effects && term.stmt_flags.has_new_variable_instances();
        if has_nvi {
            if let Err(e) = self.execute_new_variable_instances(term) {
                // Restore enclosing namespace and term ID before propagating NVI failure.
                self.current_namespaces = prev_ns;
                self.current_term_id = prev_term_id;
                return Err(e);
            }
        }
        // Push the suppressed element onto the XPath path stack for variable/facet diagnostics.
        self.path_stack.push((
            term.name.local_name.as_str(),
            crate::stack_ns_for(term, elem),
            occurs_index,
        ));
        // Use an immediately-invoked closure so `?` failures inside validation or `setVariable`
        // still pass through the unwinding footer below.
        let res = (|| -> DFDLResult<()> {
            if term.is_element() {
                // Materialize an effective empty `String` or `HexBinary` value when `ElementState::Empty`
                // represents a zero-length value so type/facet/fixed validation still checks it.
                let eff_val: Option<alloc::borrow::Cow<'_, DfdlValue>> = match &elem.state {
                    ElementState::Value(val) => Some(alloc::borrow::Cow::Borrowed(val)),
                    ElementState::Empty => match term.simple_type() {
                        Some(dfdl_core::infoset::DfdlSimpleType::String) => {
                            Some(alloc::borrow::Cow::Owned(DfdlValue::String(
                                alloc::string::String::new(),
                            )))
                        }
                        Some(dfdl_core::infoset::DfdlSimpleType::HexBinary) => Some(
                            alloc::borrow::Cow::Owned(DfdlValue::HexBinary(alloc::vec![])),
                        ),
                        _ => None,
                    },
                    // `NoValue`, `Nil`, and `Absent` carry no scalar value to validate here.
                    _ => None,
                };
                if let Some(val_ref) = eff_val {
                    // Run primitive/simple-type validation (e.g., max hexBinary byte length) first.
                    if let Some(ref st) = term.simple_type() {
                        crate::element::validate_unparse_value_sir(
                            val_ref.as_ref(),
                            st,
                            self.schema,
                            term,
                            self.schema.max_hex_binary_length_in_bytes(),
                        )?;
                    }
                    // Validate XSD facets and `fixed` value constraints, honoring `xsi:nil`.
                    let is_nil = elem.nil_attribute == Some(true) || elem.state.is_nil();
                    self.validate_unparse_facets_and_fixed(
                        term,
                        val_ref.as_ref(),
                        &elem.name,
                        is_nil,
                    )?;
                }
            }
            // Run `dfdl:setVariable` unless deferred by OVC or suppressed for stop-value probing.
            if !term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                && !self.suppress_stop_value_side_effects
            {
                self.execute_set_variables(term)?;
            }
            Ok(())
        })();
        // Always unwind path stack, NVI bindings, and enclosing namespace/term context in LIFO order.
        self.path_stack.pop();
        if has_nvi {
            self.pop_new_variable_instances(term);
        }
        self.current_namespaces = prev_ns;
        self.current_term_id = prev_term_id;
        res
    }

    /// Finds the 0-based `[start, end)` slice range of contiguous child elements in `parent`
    /// matching `term_id`, optionally capped at `max_count`, and advances `self.child_cursor`.
    ///
    /// Capping is used when a later sibling sequence member shares the same QName so the first
    /// member consumes no more than its `maxOccurs` elements. Hidden elements always return an
    /// empty range `(self.child_cursor, self.child_cursor)` because hidden terms do not exist
    /// in the infoset.
    ///
    /// # Side Effects
    ///
    /// Mutates `self.child_cursor` to `end` (unchanged when `start == end`, e.g., for hidden
    /// elements, unknown terms, or zero matching occurrences).
    ///
    /// # Edge Cases
    ///
    /// - Passing `max_count == Some(0)` breaks on the first candidate and returns `(cursor, cursor)`.
    /// - Namespace comparison distinguishes `None` (no namespace) from `Some("")` or a URI.
    ///
    /// # Arguments
    ///
    /// * `parent` - Enclosing complex `InfosetElement` whose `children` are scanned from `self.child_cursor`.
    /// * `term_id` - Schema `NodeId` of the element declaration being matched.
    /// * `max_count` - Optional upper bound on the number of contiguous occurrences to consume.
    ///
    /// # Returns
    ///
    /// Half-open 0-based index range `(start, end)` into `parent.children`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence Bounds)
    #[inline]
    pub(crate) fn find_child_elements_range_capped(
        &mut self,
        parent: &InfosetElement,
        term_id: NodeId,
        max_count: Option<usize>,
    ) -> (usize, usize) {
        let term = match self.schema.semantic_term(term_id) {
            Some(t) => t,
            // Unknown schema term consumes zero children.
            None => return (self.child_cursor, self.child_cursor),
        };
        // Hidden elements are absent from the infoset per DFDL §14.5 and consume zero children.
        if term.framing.is_hidden {
            return (self.child_cursor, self.child_cursor);
        }
        // Match both local name and optional namespace URI strictly.
        let matches_term = |name: &dfdl_core::types::QName| -> bool {
            if name.local_name != term.name.local_name {
                return false;
            }
            match (&name.namespace, &term.name.namespace) {
                (Some(ns1), Some(ns2)) => ns1 == ns2,
                (None, None) => true,
                _ => false,
            }
        };
        let start = self.child_cursor;
        let mut c = start;
        // Scan contiguously from `self.child_cursor`, stopping at `max_count` or first QName mismatch.
        while let Some(child_node) = parent.children.get(c) {
            // Respect the caller's occurrence cap before inspecting the child node.
            if max_count.is_some_and(|cap| c.saturating_sub(start) >= cap) {
                break;
            }
            match child_node {
                InfosetNode::Element(ref elem) => {
                    if matches_term(&elem.name) {
                        c = c.saturating_add(1);
                    } else {
                        // First non-matching element terminates the contiguous run.
                        break;
                    }
                }
            }
        }
        // Commit the advanced child cursor for subsequent sequence members.
        self.child_cursor = c;
        (start, c)
    }

    /// Returns `true` if `term_id` (or any reachable nested sequence, choice branch, or group
    /// reference) contains a non-hidden element declaration matching `target_name`.
    ///
    /// Used during sequence lookahead to decide whether a following sibling could legitimately
    /// claim occurrences with the same QName, requiring the earlier member to cap consumption at
    /// `max_occurs`. Note that `visited` intentionally retains each explored `NodeId` for the
    /// duration of this reachability query so shared DAG subgraphs are visited at most once.
    ///
    /// # Edge Cases
    ///
    /// - Hidden elements (`is_hidden == true`) always return `false` because they cannot match
    ///   infoset children.
    /// - Namespace comparison requires both `Some(ns)` to be equal or both to be `None`.
    /// - Unlike cursor-advancing traversals, `visited` intentionally retains each explored `NodeId`
    ///   for the duration of this reachability query so shared DAG subgraphs are visited at most once.
    ///
    /// # Arguments
    ///
    /// * `term_id` - Schema `NodeId` of the term to inspect.
    /// * `target_name` - Element `QName` being checked for potential QName collision.
    /// * `visited` - Cycle-guard `NodeId` stack to prevent infinite recursion across group refs.
    ///
    /// # Returns
    ///
    /// `true` if any reachable non-hidden element under `term_id` matches `target_name`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays)
    pub(super) fn term_can_match_element_name(
        &self,
        term_id: NodeId,
        target_name: &dfdl_core::types::QName,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        // Prevent infinite recursion on cyclic group references.
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);
        let Some(term) = self.schema.semantic_term(term_id) else {
            // Conservatively treat unknown terms as non-empty so required separators are not dropped.
            return false;
        };
        match &term.kind {
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                // Only visible (non-hidden) elements can match infoset child elements.
                !term.framing.is_hidden
                    && term.name.local_name == target_name.local_name
                    && match (&term.name.namespace, &target_name.namespace) {
                        (Some(ns1), Some(ns2)) => ns1 == ns2,
                        (None, None) => true,
                        _ => false,
                    }
            }
            // Recurse across all sequence members, choice branches, or group ref targets.
            // Any matching descendant anywhere in the subtree indicates a potential QName collision.
            SemanticTermKind::Sequence(seq) => seq
                .members
                .iter()
                .any(|m| self.term_can_match_element_name(m.member_id, target_name, visited)),
            SemanticTermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|b| self.term_can_match_element_name(b.branch_id, target_name, visited)),
            SemanticTermKind::GroupRef(gref) => {
                self.term_can_match_element_name(gref.immediate_target, target_name, visited)
            }
        }
    }

    /// Determines whether a sequence member produces any unparsed wire output from the infoset,
    /// scanning `parent.children` from 0-based `start_cursor`.
    ///
    /// Used for unordered-sequence output checks and hidden complex-element lookahead when
    /// deciding trailing-empty separator suppression. Elements with `dfdl:inputValueCalc` or no
    /// physical representation immediately return `false`.
    ///
    /// # Synthesis Rules for Absent Elements
    ///
    /// When no child from `start_cursor..` matches a visible element's QName, it still produces
    /// output iff `min_occurs > 0`, `occurs_count_kind` is neither `Parsed` nor `Expression`,
    /// and at least one of the following holds:
    /// - an effective schema default value exists (`effective_default_value().is_some()`),
    /// - `dfdl:outputValueCalc` is attached (`HAS_OUTPUT_VALUE_CALC`),
    /// - the element is nillable with `use_nil_for_default`, or
    /// - it is a complex element whose inner model group can default cleanly (`branch_can_be_empty`).
    ///
    /// # Edge Cases
    ///
    /// - `start_cursor >= parent.children.len()` safely evaluates an empty slice (`&[]`) and checks
    ///   only schema synthesis (`min_occurs > 0` or `OccursCountKind::StopValue`).
    /// - Hidden complex elements return `true` only when both the outer element is required/OVC and
    ///   its inner model group produces output.
    ///
    /// # Arguments
    ///
    /// * `parent` - Enclosing complex `InfosetElement` containing child occurrences.
    /// * `term_id` - Schema `NodeId` of the sequence member or nested group to check.
    /// * `start_cursor` - 0-based starting index into `parent.children` for lookahead.
    ///
    /// # Returns
    ///
    /// `true` if `term_id` either matches an infoset child from `start_cursor..`, synthesizes a
    /// required default/nil/OVC/complex-default occurrence, or uses `OccursCountKind::StopValue`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default Values on Unparsing)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Separators)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
    pub(crate) fn sequence_member_has_output_from(
        &self,
        parent: &InfosetElement,
        term_id: NodeId,
        start_cursor: usize,
    ) -> bool {
        let term = match self.schema.semantic_term(term_id) {
            Some(t) => t,
            None => return false,
        };
        // Parse-only (`inputValueCalc`) or zero-representation terms emit nothing on unparse.
        if term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
            || !self.schema.term_has_representation(term_id)
        {
            return false;
        }
        match &term.kind {
            // Both simple and complex elements occupy contiguous infoset slots under `parent.children`
            // regardless of their internal content model.
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                let has_ovc = term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                // Hidden elements cannot read from the infoset; they emit output only when
                // required (`min_occurs > 0`) or synthesized via `outputValueCalc`.
                if term.framing.is_hidden {
                    if let Some(child_id) = term.complex_child_id() {
                        // Hidden complex elements still emit nothing if their inner group produces no output.
                        return (occurrence.min_occurs > 0 || has_ovc)
                            && self.sequence_member_has_output_from(
                                parent,
                                child_id,
                                start_cursor,
                            );
                    }
                    // Hidden simple elements emit a default/OVC value whenever required or OVC-computed.
                    return occurrence.min_occurs > 0 || has_ovc;
                }
                // Match non-hidden element QName strictly (local name + optional namespace).
                let matches_term = |name: &dfdl_core::types::QName| -> bool {
                    name.local_name == term.name.local_name
                        && match (&name.namespace, &term.name.namespace) {
                            (Some(ns1), Some(ns2)) => ns1 == ns2,
                            (None, None) => true,
                            _ => false,
                        }
                };
                // Check whether any remaining infoset child from `start_cursor` matches this QName.
                let has_child = parent
                    .children
                    .get(start_cursor..)
                    .unwrap_or(&[])
                    .iter()
                    .any(|c| match c {
                        InfosetNode::Element(e) => matches_term(&e.name),
                    });
                // Check whether an absent element still synthesizes required output on unparse:
                // `Parsed` and `Expression` counts never fabricate missing occurrences from `min_occurs`,
                // whereas `Implicit`/`Fixed` synthesize when a default, OVC, nil-default, or empty
                // complex default is available.
                let eff_def = term.effective_default_value();
                let can_def_complex = term
                    .complex_child_id()
                    .is_some_and(|cid| self.branch_can_be_empty(cid));
                let use_nil_default = occurrence.use_nil_for_default;
                let synthesizes = occurrence.min_occurs > 0
                    && occurrence.occurs_count_kind != OccursCountKind::Parsed
                    && occurrence.occurs_count_kind != OccursCountKind::Expression
                    && (eff_def.is_some()
                        || has_ovc
                        || (term.is_nillable() && use_nil_default)
                        || can_def_complex);
                // `StopValue` arrays always emit at least the terminating stop value token.
                let is_stop = occurrence.occurs_count_kind == OccursCountKind::StopValue;
                has_child || synthesizes || is_stop
            }
            // Container terms produce output if any member, branch, or referenced group does.
            SemanticTermKind::Sequence(seq) => seq
                .members
                .iter()
                .any(|m| self.sequence_member_has_output_from(parent, m.member_id, start_cursor)),
            SemanticTermKind::Choice(choice) => choice
                .branches
                .iter()
                .any(|b| self.sequence_member_has_output_from(parent, b.branch_id, start_cursor)),
            SemanticTermKind::GroupRef(gref) => {
                self.sequence_member_has_output_from(parent, gref.immediate_target, start_cursor)
            }
        }
    }

    /// Evaluates whether `member_id` produces non-empty wire output while advancing `sim_cursor`
    /// past all infoset children belonging to `member_id` (including nested groups and choices).
    ///
    /// Advancing `sim_cursor` in lockstep across sequence siblings prevents earlier members from
    /// causing false-positive lookahead hits when later siblings share the same element QName.
    /// When `sep_supp_policy` allows suppression (`!= Never`), present optional elements that
    /// satisfy `Self::is_empty_infoset_element` do not count as producing output.
    ///
    /// # Suppression Rules for Present Occurrences
    ///
    /// When `sep_supp_policy != SeparatorSuppressionPolicy::Never`, a matched slice of children
    /// `[start..*sim_cursor]` produces output iff at least one occurrence at 0-based `idx` is:
    /// - required (`idx < occurrence.min_occurs`),
    /// - governed by `OccursCountKind::Expression` or `OccursCountKind::Fixed`, or
    /// - physically non-empty according to `Self::is_empty_infoset_element`.
    ///
    /// # Edge Cases
    ///
    /// - Parse-only (`HAS_INPUT_VALUE_CALC`) or zero-representation visible elements still advance
    ///   `sim_cursor` over their infoset occurrences before returning `false`.
    /// - Unordered sequences advance `sim_cursor` via `skip_term_children_visited` and evaluate
    ///   output via `sequence_member_has_output_from` from the pre-skip cursor.
    /// - `GroupRef` forwards the caller's `following` slice so QName-collision caps remain accurate
    ///   when a sibling after the group reference shares an element name with a member inside it.
    ///
    /// # Arguments
    ///
    /// * `parent` - Enclosing complex `InfosetElement` containing child occurrences.
    /// * `member_id` - Schema `NodeId` of the sequence member currently evaluated.
    /// * `following` - Remaining sibling `SequenceMemberPlan` entries after `member_id`.
    /// * `sim_cursor` - Mutable 0-based lookahead cursor into `parent.children`.
    /// * `sep_supp_policy` - Active `dfdl:separatorSuppressionPolicy` of the enclosing sequence.
    /// * `visited` - Cycle-guard `NodeId` stack for container terms (`Sequence`/`Choice`/`GroupRef`).
    ///
    /// # Returns
    ///
    /// `true` if `member_id` emits non-suppressed output (or any output when `sep_supp_policy == Never`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty Representation)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
    pub(super) fn member_has_output_and_advance(
        &self,
        parent: &InfosetElement,
        member_id: NodeId,
        following: &[SequenceMemberPlan],
        sim_cursor: &mut usize,
        sep_supp_policy: SeparatorSuppressionPolicy,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        // Break potential cyclic group references immediately.
        if visited.contains(&member_id) {
            return false;
        }
        // Look up the term descriptor; unknown IDs conservatively produce no output and advance nothing.
        let Some(m_term) = self.schema.semantic_term(member_id) else {
            return false;
        };
        // Only `Never` preserves separators for optional empty elements; all other policies suppress them.
        let suppressible = sep_supp_policy != SeparatorSuppressionPolicy::Never;
        // Track cycles only on container terms so repeated element QNames in a sequence are allowed.
        let tracks_cycle = matches!(
            m_term.kind,
            SemanticTermKind::Sequence(_)
                | SemanticTermKind::Choice(_)
                | SemanticTermKind::GroupRef(_)
        );
        if tracks_cycle {
            visited.push(member_id);
        }
        let produces = match &m_term.kind {
            // Both simple and complex elements occupy contiguous infoset slots under `parent.children`
            // regardless of their internal content model.
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. }
                if !m_term.framing.is_hidden =>
            {
                // Cap consumption at `max_occurs` if a following sibling can also match this QName.
                let cap = occurrence.max_occurs.filter(|_| {
                    let mut v = Vec::new();
                    following.iter().any(|next| {
                        v.clear();
                        self.term_can_match_element_name(next.member_id, &m_term.name, &mut v)
                    })
                });
                let start = *sim_cursor;
                // Advance `sim_cursor` across all contiguous infoset children matching `m_term`.
                while let Some(InfosetNode::Element(ref elem)) = parent.children.get(*sim_cursor) {
                    // Stop once `cap` (`max_occurs`) occurrences have been claimed by this member.
                    if cap.is_some_and(|max| sim_cursor.saturating_sub(start) >= max) {
                        break;
                    }
                    // Compare both local name and optional namespace URI strictly.
                    let same_name = elem.name.local_name == m_term.name.local_name
                        && match (&elem.name.namespace, &m_term.name.namespace) {
                            (Some(ns1), Some(ns2)) => ns1 == ns2,
                            (None, None) => true,
                            _ => false,
                        };
                    if same_name {
                        *sim_cursor = sim_cursor.saturating_add(1);
                    } else {
                        break;
                    }
                }
                if m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                    || !self.schema.term_has_representation(member_id)
                {
                    // Parse-only or zero-representation elements still consumed their infoset nodes
                    // above, but emit no wire output.
                    false
                } else if occurrence.occurs_count_kind == OccursCountKind::StopValue {
                    // Stop-value arrays always emit at least the terminating stop value.
                    true
                } else if *sim_cursor > start {
                    // Present occurrences: when suppression is active, required occurrences (`idx < min_occurs`),
                    // `Expression`/`Fixed` arrays, or non-empty values produce output.
                    if suppressible {
                        // Inspect only the contiguous slice consumed by this member (`start..*sim_cursor`).
                        parent
                            .children
                            .get(start..*sim_cursor)
                            .is_some_and(|slice| {
                                slice.iter().enumerate().any(|(idx, node)| match node {
                                    InfosetNode::Element(ref e) => {
                                        // Only optional occurrences (`idx >= min_occurs`) under
                                        // `Parsed`/`Implicit` may be suppressed when empty.
                                        idx < occurrence.min_occurs
                                            || matches!(
                                                occurrence.occurs_count_kind,
                                                OccursCountKind::Expression
                                                    | OccursCountKind::Fixed
                                            )
                                            || !self.is_empty_infoset_element(e, member_id)
                                    }
                                })
                            })
                    } else {
                        // `SeparatorSuppressionPolicy::Never` never suppresses any present element.
                        true
                    }
                } else {
                    // Absent from infoset: produces output only if a required occurrence can be synthesized
                    // via default value, OVC, nil-default, or an empty-defaultable complex model group.
                    let eff_def = m_term.effective_default_value();
                    let can_def_complex = m_term
                        .complex_child_id()
                        .is_some_and(|cid| self.branch_can_be_empty(cid));
                    let has_ovc = m_term
                        .analysis
                        .local_effects
                        .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                    let use_nil_default = occurrence.use_nil_for_default;
                    // `Parsed` and `Expression` never synthesize defaults from `min_occurs > 0`.
                    occurrence.min_occurs > 0
                        && occurrence.occurs_count_kind != OccursCountKind::Parsed
                        && occurrence.occurs_count_kind != OccursCountKind::Expression
                        && (eff_def.is_some()
                            || has_ovc
                            || (m_term.is_nillable() && use_nil_default)
                            || can_def_complex)
                }
            }
            // Both simple and complex elements occupy contiguous infoset slots under `parent.children`
            // regardless of their internal content model.
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                // Hidden element consumes 0 infoset children and emits only if required or OVC.
                let has_ovc = m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                if m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                    || !self.schema.term_has_representation(member_id)
                {
                    // Parse-only or zero-representation hidden terms emit no physical bits.
                    false
                } else if let Some(child_id) = m_term.complex_child_id() {
                    // Hidden complex elements depend recursively on their inner model group.
                    (occurrence.min_occurs > 0 || has_ovc)
                        && self.sequence_member_has_output_from(parent, child_id, *sim_cursor)
                } else {
                    // Hidden simple elements emit a default/OVC value iff required or OVC-computed.
                    occurrence.min_occurs > 0 || has_ovc
                }
            }
            SemanticTermKind::Sequence(seq) => {
                let start_c = *sim_cursor;
                if seq.kind == SequenceKind::Unordered {
                    // Advance past all unordered sequence children, then inspect from `start_c`.
                    *sim_cursor =
                        self.skip_term_children_visited(member_id, parent, start_c, visited);
                    self.sequence_member_has_output_from(parent, member_id, start_c)
                } else {
                    // Ordered sequence: walk all members so `sim_cursor` advances through every child
                    // even after `any` becomes `true`.
                    let mut any = false;
                    for (j, nested) in seq.members.iter().enumerate() {
                        // Pass remaining nested siblings so QName collision caps apply inside nested sequences.
                        let rem = seq.members.get(j.saturating_add(1)..).unwrap_or(&[]);
                        if self.member_has_output_and_advance(
                            parent,
                            nested.member_id,
                            rem,
                            sim_cursor,
                            sep_supp_policy,
                            visited,
                        ) {
                            any = true;
                        }
                    }
                    any
                }
            }
            SemanticTermKind::Choice(_) => {
                // Match the active choice branch from the next child element, or fall back to a
                // default-empty branch when no infoset child is available.
                if let Some(InfosetNode::Element(ref elem)) = parent.children.get(*sim_cursor) {
                    if let Some(b_id) = self
                        .schema
                        .choice_plan(member_id)
                        .and_then(|cp| cp.select_unparse_branch(&elem.name))
                        .map(|m| m.first_branch())
                    {
                        // Recurse into the matched branch with empty `following` (single active branch).
                        self.member_has_output_and_advance(
                            parent,
                            b_id,
                            &[],
                            sim_cursor,
                            sep_supp_policy,
                            visited,
                        )
                    } else {
                        // Next child does not match any branch of this choice.
                        false
                    }
                } else if let Some(b_id) = self
                    .schema
                    .choice_plan(member_id)
                    .and_then(|cp| cp.default_empty_branch)
                {
                    // Evaluate whether the default-empty choice branch emits any non-empty output.
                    self.member_has_output_and_advance(
                        parent,
                        b_id,
                        &[],
                        sim_cursor,
                        sep_supp_policy,
                        visited,
                    )
                } else {
                    // Absent infoset child with no default-empty branch produces no output.
                    false
                }
            }
            // Forward `following` so QName collision caps still apply across group boundaries.
            SemanticTermKind::GroupRef(gref) => self.member_has_output_and_advance(
                parent,
                gref.immediate_target,
                following,
                sim_cursor,
                sep_supp_policy,
                visited,
            ),
        };
        // Pop container `NodeId` on exit so later occurrences of the same group are not blocked.
        if tracks_cycle {
            let _ = visited.pop();
        }
        produces
    }

    /// Precomputes in `O(M + N)` time whether any subsequent sibling after each sequence
    /// member index `i` produces wire output, avoiding quadratic separator-suppression scans.
    ///
    /// Why two passes are required: the child cursor (`sim_cursor`) can only be advanced in
    /// declaration order (left-to-right), whereas `subsequent[i]` depends on suffixes (right-to-left).
    /// A single forward pass records per-member output while advancing `sim_cursor` in lockstep so
    /// earlier siblings never cause false positives on later siblings with identical QNames; a
    /// reverse suffix-OR pass then populates `SubsequentOutputFlags` in linear time.
    ///
    /// # Complexity & Memory Strategy
    ///
    /// Runs in `O(M + N)` time where `M = members.len()` and
    /// `N = parent.children.len() - initial_cursor`. Allocates zero heap memory when `M <= 64`
    /// (`SubsequentOutputFlags::Inline`) and uses two `M`-element `Vec<bool>` buffers only when
    /// `M > 64` (`SubsequentOutputFlags::Heap`).
    ///
    /// # Edge Cases
    ///
    /// - Empty `members` returns `SubsequentOutputFlags::Inline(0)`.
    /// - The final member (`members.len() - 1`) always resolves to `false` because no `j > i` exists.
    ///
    /// # Arguments
    ///
    /// * `parent` - Enclosing complex `InfosetElement` holding child occurrences.
    /// * `members` - Ordered slice of `SequenceMemberPlan` entries in the sequence.
    /// * `initial_cursor` - 0-based starting index into `parent.children` for the sequence.
    /// * `sep_supp_policy` - Active `dfdl:separatorSuppressionPolicy` controlling empty-element suppression.
    ///
    /// # Returns
    ///
    /// `SubsequentOutputFlags::Inline` when `members.len() <= 64`, or
    /// `SubsequentOutputFlags::Heap` when `members.len() > 64`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Separators)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    pub(super) fn compute_subsequent_output_flags(
        &self,
        parent: &InfosetElement,
        members: &[SequenceMemberPlan],
        initial_cursor: usize,
        sep_supp_policy: SeparatorSuppressionPolicy,
    ) -> SubsequentOutputFlags {
        // Fast path for sequences with <= 64 members: pack per-member flags into a single `u64`.
        if members.len() <= 64 {
            let mut has_mask: u64 = 0;
            let mut sim_cursor = initial_cursor;
            let mut visited = Vec::new();
            // Forward pass: record whether each member `i` produces output while advancing `sim_cursor`.
            for (i, member) in members.iter().enumerate() {
                // Reset container cycle stack per top-level member while sharing its allocation.
                visited.clear();
                // Slice of remaining siblings so QName collisions cap earlier occurrences accurately.
                let following = members.get(i.saturating_add(1)..).unwrap_or(&[]);
                if self.member_has_output_and_advance(
                    parent,
                    member.member_id,
                    following,
                    &mut sim_cursor,
                    sep_supp_policy,
                    &mut visited,
                ) {
                    // Use `u32::try_from` + `wrapping_shl` so shifts stay well-defined on all targets.
                    if let Ok(shift) = u32::try_from(i) {
                        has_mask |= 1u64.wrapping_shl(shift);
                    }
                }
            }

            // Reverse pass: propagate `any_after` right-to-left so bit `i` reflects members `> i`.
            let mut subsequent_mask: u64 = 0;
            let mut any_after = false;
            let mut i = members.len();
            while i > 0 {
                i = i.saturating_sub(1);
                if let Ok(shift) = u32::try_from(i) {
                    // Check `any_after` before folding bit `i` so `subsequent_mask` excludes `i` itself.
                    if any_after {
                        subsequent_mask |= 1u64.wrapping_shl(shift);
                    }
                    // Once a later member produces output, all earlier indices become `true`.
                    if (has_mask.wrapping_shr(shift) & 1) != 0 {
                        any_after = true;
                    }
                }
            }
            return SubsequentOutputFlags::Inline(subsequent_mask);
        }

        // Heap fallback for sequences exceeding 64 members.
        let mut has_output = alloc::vec![false; members.len()];
        let mut sim_cursor = initial_cursor;
        let mut visited = Vec::new();

        // Forward pass: populate `has_output[i]` in lockstep with `sim_cursor`.
        for (i, member) in members.iter().enumerate() {
            // Reset container cycle stack per member while reusing the `Vec` buffer.
            visited.clear();
            // Slice of remaining siblings used for `max_occurs` QName-collision capping.
            let following = members.get(i.saturating_add(1)..).unwrap_or(&[]);
            let produces = self.member_has_output_and_advance(
                parent,
                member.member_id,
                following,
                &mut sim_cursor,
                sep_supp_policy,
                &mut visited,
            );
            if let Some(slot) = has_output.get_mut(i) {
                *slot = produces;
            }
        }

        // Reverse suffix-OR pass: set `subsequent[i]` iff any index `j > i` has output.
        let mut subsequent = alloc::vec![false; members.len()];
        let mut any_after = false;
        let mut i = members.len();
        while i > 0 {
            i = i.saturating_sub(1);
            // Write `any_after` before updating it with `has_output[i]` (strict suffix OR).
            if let Some(slot) = subsequent.get_mut(i) {
                *slot = any_after;
            }
            // Propagate output presence leftward to all preceding indices.
            if has_output.get(i).copied().unwrap_or(false) {
                any_after = true;
            }
        }
        SubsequentOutputFlags::Heap(subsequent)
    }

    /// Returns the exact fixed wire bit width for constant-size binary scalar elements, if known.
    ///
    /// Used when unparsing `dfdl:outputValueCalc` elements whose forward-referencing expression
    /// suspends so the engine can reserve an exact-width placeholder region in the `BitWriter`
    /// without guessing or buffering variable-length output.
    ///
    /// # Disqualification Conditions
    ///
    /// Returns `None` if `term_id` is unknown, complex, uses `Representation::Text`, carries an
    /// initiator or terminator, uses `LengthKind::Delimited` / `Prefixed` / `Pattern` / `EndOfParent`,
    /// or has an implicit non-fixed simple type (`String`, `HexBinary`, `Decimal`, `Integer`, etc.).
    ///
    /// # Unit Conversion
    ///
    /// For `LengthKind::Explicit`, `LengthUnits::Bits` scales by `1`, `LengthUnits::Bytes` scales
    /// by `8`, and `LengthUnits::Characters` scales by `encoding_char_bits` (falling back to
    /// `encoding_unit_bits` when per-character width is unset).
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled `SemanticSchema` containing term framing and type metadata.
    /// * `term_id` - Schema `NodeId` of the binary scalar element to measure.
    ///
    /// # Returns
    ///
    /// `Some(bit_width)` (in bits) when `term_id` is a `Representation::Binary` simple element
    /// with neither initiator nor terminator and either:
    /// - `LengthKind::Explicit` with a static `explicit_length` (scaled by `1`, `8`, or `unit_bits`), or
    /// - `LengthKind::Implicit` for a fixed-width integer or IEEE-754 floating-point type (`8`, `16`, `32`, or `64` bits).
    ///
    /// Returns `None` for non-binary, delimited, dynamically sized, or non-fixed simple types.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Length Units)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Length Properties)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Explicit and Implicit Lengths)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparser Suspensions)
    pub(crate) fn fixed_term_bit_width(schema: &SemanticSchema, term_id: NodeId) -> Option<usize> {
        let term = schema.semantic_term(term_id)?;
        // Complex elements have no single scalar bit width here.
        if let Some(st) = term.simple_type() {
            // Only pure binary scalars without initiator/terminator framing have a constant bit width.
            if term.framing.representation == Representation::Binary
                && term.framing.initiator.is_none()
                && term.framing.terminator.is_none()
            {
                if term.framing.length_kind == LengthKind::Explicit {
                    if let Some(len) = term.framing.explicit_length {
                        // Prefer per-character bit width when available, falling back to encoding unit bits.
                        let unit_bits = usize::from(
                            term.framing
                                .encoding_char_bits
                                .unwrap_or(term.framing.encoding_unit_bits),
                        );
                        // Scale static length from `lengthUnits` into raw bits using saturating arithmetic.
                        return Some(match term.framing.length_units {
                            LengthUnits::Bits => len,
                            LengthUnits::Bytes => len.saturating_mul(8),
                            LengthUnits::Characters => len.saturating_mul(unit_bits),
                        });
                    }
                } else if term.framing.length_kind == LengthKind::Implicit {
                    // Fixed-width binary primitives map directly to their standard bit widths;
                    // variable/arbitrary-precision types (e.g., `Decimal`, `Integer`, `String`) return `None`.
                    return match st {
                        // 8-bit fixed binary scalar types.
                        dfdl_core::infoset::DfdlSimpleType::Byte
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => Some(8),
                        // 16-bit fixed binary integer types.
                        dfdl_core::infoset::DfdlSimpleType::Short
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedShort => Some(16),
                        // 32-bit fixed binary boolean (DFDL §13.10), integer, and IEEE-754 float.
                        dfdl_core::infoset::DfdlSimpleType::Boolean
                        | dfdl_core::infoset::DfdlSimpleType::Int
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                        | dfdl_core::infoset::DfdlSimpleType::Float => Some(32),
                        // 64-bit fixed binary integer and IEEE-754 double-precision float.
                        dfdl_core::infoset::DfdlSimpleType::Long
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                        | dfdl_core::infoset::DfdlSimpleType::Double => Some(64),
                        // Arbitrary-length or non-fixed types cannot reserve a fixed bit slot.
                        _ => None,
                    };
                }
            }
        }
        // Non-binary, delimited, dynamic-length, or non-fixed types cannot reserve a fixed bit span.
        None
    }

    /// Returns `true` when complex infoset element `parent` with inner model group `group_id`
    /// produces zero wire bits under its current infoset children and schema defaults.
    ///
    /// Starts a fresh 0-based cursor walk over `parent.children` via
    /// `Self::group_children_are_empty` and verifies that every child in `parent.children`
    /// was accounted for (`cursor >= parent.children.len()`).
    ///
    /// # Edge Cases
    ///
    /// If `parent.children` contains leftover unmatched trailing elements after walking
    /// `group_id`, `cursor < parent.children.len()` causes this method to return `false` so
    /// unparsed residual data is never misclassified as empty.
    ///
    /// # Arguments
    ///
    /// * `parent` - Complex `InfosetElement` whose content emptiness is tested.
    /// * `group_id` - Schema `NodeId` of `parent`'s inner sequence, choice, or group ref.
    ///
    /// # Returns
    ///
    /// `true` if `group_id` emits zero delimiters/padding/values across all children of `parent`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty Representation)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    pub(super) fn complex_element_is_empty(
        &self,
        parent: &InfosetElement,
        group_id: NodeId,
    ) -> bool {
        // Walk from child index 0 and ensure no trailing unmatched infoset children remain.
        let mut cursor = 0;
        let mut visited = Vec::new();
        self.group_children_are_empty(parent, group_id, &mut cursor, &mut visited)
            && cursor >= parent.children.len()
    }

    /// Cycle-guarded recursive worker determining whether model group or member `group_id`
    /// produces zero wire output while advancing `cursor` over matched children in `parent`.
    ///
    /// Any group or element carrying an initiator or terminator immediately returns `false`, as
    /// does a separated sequence with `SeparatorSuppressionPolicy::Never`.
    ///
    /// # Behavior by Term Kind
    ///
    /// - **Element**: `StopValue` elements always return `false`; visible elements consume
    ///   contiguous matching children up to `max_occurs` and check `is_empty_infoset_element`
    ///   (or `min_occurs == 0` / IVC / zero-repr when absent); hidden elements check `!is_stop && can_def`.
    /// - **Sequence (`Unordered`)**: greedily consumes contiguous children matching any visible
    ///   element member, checks each via `is_empty_infoset_element`, and requires every element
    ///   member to satisfy `min_occurs` (or IVC / zero-repr).
    /// - **Sequence (`Ordered`)**: returns `true` iff every member is empty in order.
    /// - **Choice / GroupRef**: delegates to the selected branch (or `default_empty_branch` when
    ///   no child is present) or to `gref.immediate_target`.
    ///
    /// # Arguments
    ///
    /// * `parent` - Enclosing complex `InfosetElement` supplying child elements.
    /// * `group_id` - Schema `NodeId` of the term currently evaluated for empty representation.
    /// * `cursor` - Mutable 0-based index into `parent.children`, advanced past matched nodes.
    /// * `visited` - Cycle-guard `NodeId` stack to break cyclic group references.
    ///
    /// # Returns
    ///
    /// `true` when `group_id` produces zero physical bits for the matched slice of `parent.children`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty Representation)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Groups)
    pub(super) fn group_children_are_empty(
        &self,
        parent: &InfosetElement,
        group_id: NodeId,
        cursor: &mut usize,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        // Guard against cyclic group references and unknown schema terms.
        if visited.contains(&group_id) {
            return false;
        }
        let Some(term) = self.schema.semantic_term(group_id) else {
            // Unknown terms cannot be proven empty.
            return false;
        };
        // Any initiator or terminator on the term itself produces non-empty framing output.
        if !term.framing.initiator.is_none() || !term.framing.terminator.is_none() {
            return false;
        }
        visited.push(group_id);
        let ok = match &term.kind {
            // Both simple and complex elements occupy contiguous infoset slots under `parent.children`
            // regardless of their internal content model.
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                let is_stop = occurrence.occurs_count_kind == OccursCountKind::StopValue;
                // Absent occurrences are empty only if optional (`min_occurs == 0`), IVC, or zero-repr.
                let can_def = occurrence.min_occurs == 0
                    || term
                        .analysis
                        .local_effects
                        .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                    || !self.schema.term_has_representation(group_id);
                if !term.framing.is_hidden {
                    let start = *cursor;
                    // Consume contiguous matching children up to `max_occurs`.
                    while let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                        // Do not steal occurrences belonging to a later sibling with the same QName.
                        if occurrence
                            .max_occurs
                            .is_some_and(|m| cursor.saturating_sub(start) >= m)
                        {
                            break;
                        }
                        // Match local name and optional namespace URI strictly.
                        let same_name = c.name.local_name == term.name.local_name
                            && match (&c.name.namespace, &term.name.namespace) {
                                (Some(ns1), Some(ns2)) => ns1 == ns2,
                                (None, None) => true,
                                _ => false,
                            };
                        // Advance to the next candidate occurrence with saturating arithmetic to avoid overflow.
                        if same_name {
                            *cursor = cursor.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                    // `StopValue` arrays always write a stop token and therefore cannot be empty.
                    if is_stop {
                        false
                    } else {
                        let slice = parent.children.get(start..*cursor).unwrap_or(&[]);
                        if slice.is_empty() {
                            // No infoset children matched: empty iff missing occurrences need no output.
                            can_def
                        } else {
                            // Every present occurrence must itself have an empty representation.
                            slice.iter().all(|node| match node {
                                InfosetNode::Element(ref c) => {
                                    self.is_empty_infoset_element(c, group_id)
                                }
                            })
                        }
                    }
                } else {
                    // Hidden elements consume zero infoset children and are empty iff optional/zero-repr.
                    !is_stop && can_def
                }
            }
            SemanticTermKind::Sequence(seq) => {
                // A separated sequence with `SeparatorSuppressionPolicy::Never` always emits separators.
                if !term.framing.separator.is_none()
                    && seq.separator_policy == SeparatorSuppressionPolicy::Never
                {
                    false
                } else if seq.kind == SequenceKind::Unordered {
                    // Unordered sequences match any non-hidden member in arbitrary order and track counts.
                    let mut counts = alloc::vec![0usize; seq.members.len()];
                    let mut ok_u = true;
                    while let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                        let matched = seq.members.iter().enumerate().find(|&(_, m)| {
                            self.schema.semantic_term(m.member_id).is_some_and(|mt| {
                                !mt.framing.is_hidden
                                    && mt.is_element()
                                    && mt.name.local_name == c.name.local_name
                                    && match (&mt.name.namespace, &c.name.namespace) {
                                        (Some(m_ns), Some(c_ns)) => m_ns == c_ns,
                                        (None, None) => true,
                                        _ => false,
                                    }
                            })
                        });
                        // Stop at the first child element not owned by this unordered sequence.
                        let Some((idx, matched_member)) = matched else {
                            break;
                        };
                        // Track how many times each unordered member appeared so `min_occurs` can be verified.
                        let mid = matched_member.member_id;
                        if let Some(slot) = counts.get_mut(idx) {
                            *slot = slot.saturating_add(1);
                        }
                        *cursor = cursor.saturating_add(1);
                        // Any non-empty child occurrence immediately disqualifies sequence emptiness.
                        if !self.is_empty_infoset_element(c, mid) {
                            ok_u = false;
                            break;
                        }
                    }
                    // Verify all members satisfied `min_occurs` (or are IVC/zero-repr) and all children were empty.
                    ok_u && seq.members.iter().enumerate().all(|(idx, m)| {
                        let mid = m.member_id;
                        let cnt = counts.get(idx).copied().unwrap_or(0);
                        self.schema.semantic_term(mid).is_some_and(|mt| {
                            if mt.is_element() {
                                cnt >= mt.min_occurs()
                                    || mt
                                        .analysis
                                        .local_effects
                                        .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                                    || !self.schema.term_has_representation(mid)
                            } else {
                                // Non-element members inside unordered sequences impose no element count floor.
                                true
                            }
                        })
                    })
                } else {
                    // Ordered sequences are empty iff every member is empty in sequence order.
                    seq.members.iter().all(|m| {
                        self.group_children_are_empty(parent, m.member_id, cursor, visited)
                    })
                }
            }
            SemanticTermKind::Choice(_) => {
                // Check the branch matching the next child, or whether a default-empty branch exists.
                if let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                    if let Some(b_id) = self
                        .schema
                        .choice_plan(group_id)
                        .and_then(|cp| cp.select_unparse_branch(&c.name))
                        .map(|m| m.first_branch())
                    {
                        // Recursively verify the selected choice branch emits zero output.
                        self.group_children_are_empty(parent, b_id, cursor, visited)
                    } else {
                        // Unmatched next child cannot be satisfied cleanly as an empty choice.
                        false
                    }
                } else {
                    // Empty choice with no child is empty only when `default_empty_branch` exists.
                    self.schema
                        .choice_plan(group_id)
                        .is_some_and(|cp| cp.default_empty_branch.is_some())
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                // Unwrap group reference to its immediate target model group.
                self.group_children_are_empty(parent, gref.immediate_target, cursor, visited)
            }
        };
        // Pop before returning so sibling references to the same group are allowed.
        let _ = visited.pop();
        ok
    }

    /// Determines whether an infoset element has an empty physical representation for separator
    /// suppression during unparsing.
    ///
    /// Evaluates framing skips, dynamic/prefixed lengths, OVC calculation, nil representation rules
    /// (`dfdl:nilKind`, `dfdl:nilValueDelimiterPolicy`, implicit/explicit nil byte lengths),
    /// `escapeBlock` with `generateEscapeBlock="always"`, padding/filling,
    /// `dfdl:emptyValueDelimiterPolicy`, and each `ElementState` variant (`Empty`, `NoValue`,
    /// `Value`, `Nil`, `Absent`).
    ///
    /// # Decision Order
    ///
    /// 1. Reject terms with `LengthKind::Prefixed`, non-zero `leading_skip_bits`/`trailing_skip_bits`,
    ///    `HAS_OUTPUT_VALUE_CALC`, or dynamic `LengthKind::Explicit`.
    /// 2. If `nil_attribute == Some(true)` or `state.is_nil()`, evaluate nil delimiter policy,
    ///    padding, explicit/implicit nil byte lengths, and `NilKind` (`%ES;` check).
    /// 3. Reject non-absent `xs:string` elements with `EscapeKind::EscapeBlock` and
    ///    `GenerateEscapeBlock::Always` when non-empty block delimiters are configured.
    /// 4. Reject elements that always emit padding/fill (`element_will_pad_unparse_sir`).
    /// 5. Dispatch on `elem.state` (`Empty`, `NoValue`, `Value`, `Nil`/`Absent`) against
    ///    `dfdl:emptyValueDelimiterPolicy` and complex/simple emptiness rules.
    ///
    /// # Arguments
    ///
    /// * `elem` - Infoset element instance whose unparse representation is classified.
    /// * `term_id` - Schema `NodeId` of the corresponding element declaration.
    ///
    /// # Returns
    ///
    /// `true` when unparsing `elem` under `term_id` produces zero physical bits/delimiters/padding;
    /// `false` if any framing, nil token, escape block, padding, default, or value bytes are emitted.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty Representation)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Padding and Filling)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Representation)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    pub(crate) fn is_empty_infoset_element(&self, elem: &InfosetElement, term_id: NodeId) -> bool {
        let Some(term) = self.schema.semantic_term(term_id) else {
            // Conservatively treat unknown terms as non-empty so required separators are not dropped.
            return false;
        };
        // Prefixed lengths, leading/trailing skips, OVC expressions, and dynamic explicit lengths
        // always produce non-empty representation or non-suppressible framing.
        if term.framing.length_kind == LengthKind::Prefixed
            || term.framing.leading_skip_bits > 0
            || term.framing.trailing_skip_bits > 0
            || term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
            || (term.framing.length_kind == LengthKind::Explicit && term.framing.has_dynamic_length)
        {
            return false;
        }
        // Cache presence of framing delimiters used by nil and empty-value policy checks below.
        let has_initiator = !term.framing.initiator.is_none();
        let has_terminator = !term.framing.terminator.is_none();

        // Handle nil elements first: nil representation is empty only when delimiters, padding,
        // non-zero fixed/implicit nil lengths, and the nil value token itself are all empty.
        if elem.nil_attribute == Some(true) || elem.state.is_nil() {
            let nil_plan = self.schema.term_nil_plan(term_id);
            let nil_delim_policy = nil_plan.map_or(NilValueDelimiterPolicy::None, |np| {
                np.nil_value_delimiter_policy
            });
            // Check whether `dfdl:nilValueDelimiterPolicy` emits an initiator or terminator for nil.
            let has_delims = match nil_delim_policy {
                NilValueDelimiterPolicy::Initiator => has_initiator,
                NilValueDelimiterPolicy::Terminator => has_terminator,
                NilValueDelimiterPolicy::Both => has_initiator || has_terminator,
                NilValueDelimiterPolicy::None => false,
            };
            if has_delims {
                return false;
            }
            // Padding on a nilled element makes its wire representation non-empty.
            if Self::element_will_pad_unparse_sir(term, term.framing.explicit_length) {
                return false;
            }
            // Explicit non-zero length writes at least fill/padding/value bits.
            if term.framing.length_kind == LengthKind::Explicit
                && term.framing.explicit_length.is_some_and(|l| l > 0)
            {
                return false;
            }
            // Implicit binary nil representations occupy fixed non-zero byte counts.
            if term.framing.length_kind == LengthKind::Implicit
                && nil_plan
                    .and_then(|np| np.implicit_binary_nil_bytes)
                    .is_some_and(|b| b > 0)
            {
                return false;
            }
            // Without framing/length bytes, emptiness depends on `dfdl:nilKind` and `%ES;` match:
            // - `LiteralValue`: empty iff the first nil alternative is `%ES;` (`first_nv_es`).
            // - `LiteralCharacter`: empty iff explicit length is `0`.
            // - `LogicalValue`: empty iff `String`/`HexBinary` and `%ES;` matches.
            let first_nv_es = nil_plan.is_none_or(|np| np.first_nil_alt_matches_empty);
            let nil_kind = nil_plan.map_or(NilKind::LiteralValue, |np| np.nil_kind);
            return match nil_kind {
                NilKind::LiteralValue => first_nv_es,
                NilKind::LiteralCharacter => term.framing.explicit_length == Some(0),
                NilKind::LogicalValue => {
                    // Only variable-length text/binary types can represent a zero-length logical nil.
                    matches!(
                        term.simple_type(),
                        Some(
                            dfdl_core::infoset::DfdlSimpleType::String
                                | dfdl_core::infoset::DfdlSimpleType::HexBinary
                        )
                    ) && first_nv_es
                }
            };
        }

        // DFDL §13.2.1 & §14.2.3: An `xs:string` element with `escapeBlock` and
        // `generateEscapeBlock="always"` always writes `escapeBlockStart + escapeBlockEnd`
        // (even for empty content), so it is never empty. Absent elements never emit an escape
        // block, so they are excluded from this check.
        if !matches!(elem.state, ElementState::Absent)
            && term.simple_type() == Some(dfdl_core::infoset::DfdlSimpleType::String)
            && self.schema.term_escape_scheme(term_id).is_some_and(|s| {
                s.escape_kind == EscapeKind::EscapeBlock
                    && s.generate_escape_block == GenerateEscapeBlock::Always
                    && s.escape_block_start
                        .as_deref()
                        .is_some_and(|st| !st.is_empty())
                    && s.escape_block_end
                        .as_deref()
                        .is_some_and(|en| !en.is_empty())
            })
        {
            return false;
        }
        // Per DFDL §14.2.3 & §12.3.1: "if padding or filling is output, the element does not have
        // empty representation." Delimiters count as empty representation only if emitted under
        // `dfdl:emptyValueDelimiterPolicy`.
        if Self::element_will_pad_unparse_sir(term, term.framing.explicit_length) {
            return false;
        }
        // Determine whether `dfdl:emptyValueDelimiterPolicy` emits at least one non-empty delimiter.
        let has_empty_delims = match term.framing.empty_value_delimiter_policy {
            EmptyValueDelimiterPolicy::Initiator => has_initiator,
            EmptyValueDelimiterPolicy::Terminator => has_terminator,
            EmptyValueDelimiterPolicy::Both => has_initiator || has_terminator,
            EmptyValueDelimiterPolicy::None => false,
        };

        // Dispatch on the infoset element's value state.
        match &elem.state {
            ElementState::Empty => {
                // Complex empty elements must emit no initiators/terminators and have empty children.
                if let Some(cid) = term.complex_child_id() {
                    return !(has_initiator || has_terminator)
                        && self.complex_element_is_empty(elem, cid);
                }
                if term.is_element() {
                    // Only `xs:string` and `xs:hexBinary` can have an empty value representation,
                    // and only when `emptyValueDelimiterPolicy` emits no delimiters.
                    if has_empty_delims {
                        return false;
                    }
                    matches!(
                        term.simple_type(),
                        Some(
                            dfdl_core::infoset::DfdlSimpleType::String
                                | dfdl_core::infoset::DfdlSimpleType::HexBinary
                        )
                    )
                } else {
                    // Non-element fallback (e.g., synthetic group node) is empty iff no empty delimiters emit.
                    !has_empty_delims
                }
            }
            ElementState::NoValue => {
                // Complex element with no explicit value delegates to complex emptiness check.
                if let Some(cid) = term.complex_child_id() {
                    return !(has_initiator || has_terminator)
                        && self.complex_element_is_empty(elem, cid);
                }
                // Simple element with `NoValue` uses its schema default if one is defined;
                // only an empty `String`/`HexBinary` default remains empty.
                if term.is_element() {
                    if let Some(def_val) = term.effective_default_value() {
                        // Any non-empty or non-string/hexBinary default produces physical wire output.
                        let def_is_empty = match def_val {
                            DfdlValue::String(s) => s.is_empty(),
                            DfdlValue::HexBinary(b) => b.is_empty(),
                            _ => false,
                        };
                        if !def_is_empty {
                            return false;
                        }
                    }
                }
                // Otherwise empty iff no children and no empty delimiters are emitted.
                elem.children.is_empty() && !has_empty_delims
            }
            // Explicit scalar values are empty only for zero-length String/HexBinary without empty delims.
            ElementState::Value(v) => match v {
                DfdlValue::String(s) => s.is_empty() && !has_empty_delims,
                DfdlValue::HexBinary(b) => b.is_empty() && !has_empty_delims,
                // Numeric, boolean, and temporal scalars always write at least one character or byte.
                _ => false,
            },
            // Non-nilled `ElementState::Nil` fallback and `ElementState::Absent` emit nothing here.
            ElementState::Nil | ElementState::Absent => true,
        }
    }
}

/// Unit tests covering `SubsequentOutputFlags` inline/heap bitset lookahead and delimiter/MTA output.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::SubsequentOutputFlags;
    use crate::UnparserEngine;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_sir::types::{LengthKind, Representation, SeparatorSuppressionPolicy};

    /// Verifies `SubsequentOutputFlags` bit lookup, empty construction, `> 64` member heap
    /// fallback, and `<= 64` inline bitmask computation via `compute_subsequent_output_flags`.
    ///
    /// # Scenario
    ///
    /// - Direct unit checks on `SubsequentOutputFlags::Inline` and `SubsequentOutputFlags::empty()`.
    /// - A 66-member optional sequence where only `f0` and `f64` appear in the infoset: validates
    ///   `Heap` selection, bits `0..=63` seeing `f64`, and bits `64..=65` clear.
    /// - A 10-member prefix (`f0..f9`) where only `f0` appears: validates `Inline` selection and
    ///   bit `0` clear.
    #[test]
    fn test_subsequent_output_flags_inline_and_heap_modes() {
        // Assert: `Inline` bitmask `0b1011` sets bits 0, 1, 3 and leaves bit 2 and out-of-bounds 64 false.
        let inline = SubsequentOutputFlags::Inline(0b1011);
        assert!(inline.get(0));
        assert!(inline.get(1));
        assert!(!inline.get(2));
        assert!(inline.get(3));
        assert!(!inline.get(64));

        // Assert: `empty()` clears all bits including index 0.
        let empty = SubsequentOutputFlags::empty();
        assert!(!empty.get(0));

        // Configure delimited UTF-8 text properties with empty terminator for all 66 optional members.
        // An empty terminator constant prevents `Delimited` elements from triggering implicit framing output.
        let mut b = SchemaBuilder::new();
        let mut child_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        child_props.terminator_prop = Some(dfdl_sir::types::DfdlProp::constant(
            alloc::string::String::new(),
        ));
        let mut ids = alloc::vec::Vec::new();
        let mut children = alloc::vec::Vec::new();
        // Populate schema fields `f0..f65`, inserting infoset values only at indices 0 and 64.
        // All 66 fields are optional (`min_occurs = 0`, `max_occurs = 1`) so absent ones produce no output.
        for idx in 0..66usize {
            let name = alloc::format!("f{idx}");
            let is_present = idx == 0 || idx == 64;
            let id = b
                .add_term_with_props(
                    QName::local(&name),
                    TermKind::Element(CompiledElement {
                        name: QName::local(&name),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 0,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    child_props.clone(),
                )
                .unwrap();
            ids.push(id);
            if is_present {
                children.push(InfosetNode::Element(InfosetElement::simple(
                    QName::local(&name),
                    dfdl_core::infoset::ElementState::Value(DfdlValue::String(
                        alloc::string::String::from("x"),
                    )),
                )));
            }
        }
        // Wrap the 66 fields in a sequence and root complex element.
        let seq_id = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: ids }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root_id);
        // Compile semantic schema and construct an infoset parent + unparser engine over a byte sink.
        let schema = b.build_semantic().unwrap();
        let sem = &schema;
        let seq_plan = sem.sequence_plan(seq_id).unwrap();
        let mut parent = InfosetElement::complex(QName::local("root"));
        parent.children = children;

        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let unparser = UnparserEngine::new(sem, &mut writer);

        // Act & Assert: 66 members exceed the 64-bit inline capacity and select `Heap`.
        // Indices `0..=63` precede the present `f64` element so all report `true`;
        // index `64` (`f64` itself) and `65` (`f65`, absent) have no subsequent output.
        let heap_flags = unparser.compute_subsequent_output_flags(
            &parent,
            &seq_plan.members,
            0,
            SeparatorSuppressionPolicy::TrailingEmpty,
        );
        assert!(matches!(heap_flags, SubsequentOutputFlags::Heap(_)));
        assert!(heap_flags.get(0));
        assert!(heap_flags.get(63));
        assert!(!heap_flags.get(64));
        assert!(!heap_flags.get(65));

        // Act & Assert: a 10-member prefix (`f0..f9`) fits in `Inline`.
        // Because `f64` is outside the 10-member slice, `f0` has no subsequent output within it.
        let inline_flags = unparser.compute_subsequent_output_flags(
            &parent,
            seq_plan.members.get(..10).unwrap_or(&[]),
            0,
            SeparatorSuppressionPolicy::TrailingEmpty,
        );
        assert!(matches!(inline_flags, SubsequentOutputFlags::Inline(_)));
        assert!(!inline_flags.get(0));
    }

    /// Verifies `write_delimiter_with_mta` skips mandatory text alignment for `%ES;`, byte-aligns
    /// literal delimiters (`,`), and expands `%NL;` using the term's `dfdl:outputNewLine` (`%CR;%LF;`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`dfdl:outputNewLine`)
    #[test]
    fn test_write_delimiter_with_mta_es_no_align_nl_and_literal() {
        // Arrange: create a single-element schema and leave the writer 3 bits unaligned (`0b101`).
        // After byte alignment (5 zero-fill bits), the first byte becomes `0b1010_0000` (`0xA0`).
        let mut b = SchemaBuilder::new();
        let leaf = b
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(leaf);
        let schema = b.build_semantic().unwrap();

        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Leave writer unaligned by 3 bits (`0b101` in top bits -> `0xA0` after byte alignment).
        writer.write_bits(0b101, 3).unwrap();
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        let leaf_lf = schema.semantic_term(leaf).unwrap();
        // Act & Assert: `%ES;` must not align or write bytes (bit offset stays at 3).
        unparser
            .write_delimiter_with_mta("%ES;", leaf_lf, true)
            .unwrap();
        assert_eq!(unparser.writer.position().0, 3);

        // Act & Assert: plain literal `,` aligns to bit 8 (byte 1) and writes `,` (ending at bit 16).
        unparser
            .write_delimiter_with_mta(",", leaf_lf, true)
            .unwrap();
        assert_eq!(unparser.writer.position().0, 16);

        // Arrange: build a schema with `outputNewLine = "%CR;%LF;"` and verify `%NL;` writes `\r\n`.
        // `outputNewLine` controls how `%NL;` expands during unparsing (here to CRLF).
        let mut b_crlf = SchemaBuilder::new();
        let mut props_crlf = ResolvedProperties {
            encoding: EncodingKind::Utf8,
            ..Default::default()
        };
        props_crlf.ext_mut().output_new_line_prop = Some(dfdl_sir::types::DfdlProp::constant(
            alloc::string::String::from("%CR;%LF;"),
        ));
        let leaf_crlf_id = b_crlf
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_crlf,
            )
            .unwrap();
        b_crlf.set_root(leaf_crlf_id);
        let schema_crlf = b_crlf.build_semantic().unwrap();
        let mut w_crlf = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut u_crlf = UnparserEngine::new(&schema_crlf, &mut w_crlf);
        u_crlf
            .write_delimiter_with_mta(
                "%NL;",
                schema_crlf.semantic_term(leaf_crlf_id).unwrap(),
                true,
            )
            .unwrap();
        // Arrange: create a single-element root schema with an empty `InfosetDocument` sink check.
        let _ = InfosetDocument::new();
        // Drop unparser borrows before reading back the underlying byte sinks.
        drop(unparser);
        drop(u_crlf);
        // Assert: first writer holds padded `0xA0` + `,`, second holds CRLF bytes (`0x0D 0x0A`).
        assert_eq!(writer.sink().as_slice(), &[0xA0, b',']);
        assert_eq!(w_crlf.sink().as_slice(), b"\r\n");
    }
}
