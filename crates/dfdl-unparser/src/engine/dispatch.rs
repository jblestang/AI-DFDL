//! Term dispatch, framing hooks, occurs validation, layered sequences, choices, and bit-order
//! helpers on [`UnparserEngine`].

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::{suspensions, write_fill_padding, UnparserEngine};
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::InfosetElement;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::infoset::InfosetNodeRef;
use dfdl_core::io::VecByteSink;
use dfdl_sir::semantic::{ChoicePlan, FramingPlan, SemanticTerm, SemanticTermKind, SequencePlan};
use dfdl_sir::types::{LengthKind, LengthUnits, NodeId, OccursCountKind, Utf16Width};

impl<'a> UnparserEngine<'a> {
    /// Dispatches unparsing of any schema term (`Element`, `Sequence`, `Choice`, or `GroupRef`),
    /// saving and restoring `current_namespaces`, `current_term_id`, and `dynamic_overrides`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the term to unparse.
    /// * `parent_elem` - Enclosing complex `InfosetElement` whose `children` are consumed.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the term and its model-group framing have finished unparsing.
    ///
    /// # Errors
    ///
    /// Propagates any schema definition or unparse error from `unparse_term_internal`.
    pub(crate) fn unparse_term(
        &mut self,
        term_id: NodeId,
        parent_elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        // Save enclosing scope metadata so child terms never pollute sibling evaluations.
        let prev_ns = self.current_namespaces;
        let prev_term_id = self.core.current_term_id;
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_term_internal(term_id, parent_elem);
        // Always restore parent scope state even on error so suspension/choice probing stays clean.
        self.dynamic_overrides = prev_overrides;
        self.core.current_term_id = prev_term_id;
        self.current_namespaces = prev_ns;
        res
    }

    /// Internal term unparser executed after `unparse_term` has isolated dynamic state.
    ///
    /// For non-element terms (`Sequence`, `Choice`, `GroupRef`), scopes `dfdl:newVariableInstance`
    /// and `dfdl:setVariable`, evaluates dynamic `byteOrder`/`encoding`, applies left framing
    /// and initiator, dispatches by `SemanticTermKind`, and applies right framing (terminator,
    /// `trailingSkip`, and `bitOrder` restoration). Element terms delegate framing and NVI
    /// per-occurrence inside `unparse_element_with_index_internal`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the compiled `SemanticTerm`.
    /// * `parent_elem` - Enclosing `InfosetElement` providing child elements.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the term body and right framing succeed.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `term_id` is absent from `self.core.schema`,
    /// or propagates framing, delimiter, variable, and child unparse errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and skip framing)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence and group references)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice)
    pub(crate) fn unparse_term_internal(
        &mut self,
        term_id: NodeId,
        parent_elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        let term = self.core.schema.semantic_term(term_id).ok_or_else(|| {
            DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        self.core.current_term_id = Some(term_id);

        // Inherit enclosing namespaces if this term introduces none of its own.
        let term_ns = self.core.schema.term_namespaces(term_id);
        if !term_ns.is_empty() {
            self.current_namespaces = term_ns;
        }

        let is_element = term.is_element();

        // Elements scope NVI per occurrence inside unparse_element_with_index_internal so
        // root unparse and sequence element members run NVI cleanly per occurrence.
        let has_nvi = !is_element && term.stmt_flags.has_new_variable_instances();
        if has_nvi {
            self.execute_new_variable_instances(term)?;
        }

        let framing = &term.framing;

        // Run body in an inner closure so NVI pops reliably on both Ok and Err paths.
        let is_root_choice =
            self.control.sequence_depth == 0 && matches!(&term.kind, SemanticTermKind::Choice(_));
        let outer_res: DFDLResult<()> = (|| {
            // Capture enclosing bit order for byte-aligned restoration upon model-group exit.
            let outer_saved_bit_order = self.writer.bit_order();
            if !is_element {
                // Non-element model groups execute `setVariable`, dynamic properties, and left framing once.
                if term.stmt_flags.has_set_variables() {
                    self.execute_set_variables(term)?;
                }
                self.evaluate_unparse_dynamic_bo_enc(term, false)?;
                // Switch bit order proactively only when already on a byte boundary; otherwise `apply_left_framing` pads first.
                if framing.bit_order != outer_saved_bit_order
                    && self.writer.position().0.checked_rem(8) == Some(0)
                {
                    self.writer.set_bit_order(framing.bit_order);
                }
                self.apply_left_framing(framing, term)?;
                if !is_root_choice {
                    self.emit_term_delimiter(term, "initiator", framing.initiator)?;
                }
            }

            // Dispatch term body according to its compiled semantic kind.
            let res = match &term.kind {
                SemanticTermKind::SimpleElement { .. }
                | SemanticTermKind::ComplexElement { .. } => {
                    self.unparse_element_term_fallback(term, term_id, parent_elem)
                }
                SemanticTermKind::Sequence(seq) => {
                    // Layered sequences buffer and transform their serialized payload via `Layer`.
                    if let Some(layer_name) = term
                        .extended_framing(self.core.schema)
                        .and_then(|fe| fe.layer.as_deref())
                    {
                        self.unparse_layered_sequence_term(term, seq, parent_elem, layer_name)
                    } else {
                        self.unparse_sequence_body(term, seq, parent_elem)
                    }
                }
                SemanticTermKind::Choice(choice) => {
                    if is_root_choice {
                        self.unparse_choice_with_suspensions(
                            term,
                            choice,
                            parent_elem,
                            outer_saved_bit_order,
                        )
                    } else {
                        self.unparse_choice_term(term, choice, parent_elem)
                    }
                }
                SemanticTermKind::GroupRef(gref) => {
                    self.unparse_group_ref_term(term, gref.immediate_target, parent_elem)
                }
            };

            // Emit terminator/trailingSkip for model groups only when body succeeded.
            if res.is_ok() && !is_element && !is_root_choice {
                self.apply_right_framing(framing, term, true, outer_saved_bit_order)?;
            }
            res
        })();

        // Pop model-group NVI bindings regardless of body success or failure.
        if has_nvi {
            self.pop_new_variable_instances(term);
        }

        outer_res
    }

    /// Applies DFDL left framing before a term's initiator: `leadingSkip`, `alignment`, and `bitOrder`.
    ///
    /// Writes `leading_skip_bits` of `fillByte`, pads to the next `alignment` boundary, and
    /// verifies/transitions `self.writer` to `framing.bit_order` (§12.1).
    ///
    /// # Arguments
    ///
    /// * `framing` - Compiled `FramingPlan` specifying skip, alignment, and bit order.
    /// * `term` - Active `SemanticTerm` used to resolve effective `fillByte`.
    ///
    /// # Errors
    ///
    /// Fails if bit-order transition is attempted at a non-byte-aligned position or writer I/O fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment, `leadingSkip`, and `fillByte`)
    pub(crate) fn apply_left_framing(
        &mut self,
        framing: &FramingPlan,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        let post_skip_pos = self
            .writer
            .position()
            .0
            .saturating_add(framing.leading_skip_bits);
        let fill = if framing.leading_skip_bits > 0 || framing.alignment_pad_bits(post_skip_pos) > 0
        {
            self.eff_fill_byte_value(term)? as u8
        } else {
            0
        };
        let pos = self.writer.position().0;
        dfdl_kernel::shared::framing::apply_left_framing_plan_at(self.writer, pos, framing, fill)
    }

    /// Applies DFDL right framing after a term's content: optional `terminator`, `trailingSkip`,
    /// and restoring `saved_bit_order` if the writer ends on a byte boundary.
    pub(crate) fn apply_right_framing(
        &mut self,
        framing: &FramingPlan,
        term: &SemanticTerm,
        emit_terminator: bool,
        saved_bit_order: dfdl_core::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        if emit_terminator && !framing.terminator.is_none() {
            self.emit_term_delimiter(term, "terminator", framing.terminator)?;
        }
        if framing.trailing_skip_bits > 0 {
            let fill = self.eff_fill_byte_value(term)? as u8;
            let pos = self.writer.position().0;
            dfdl_kernel::shared::framing::apply_trailing_skip_at(
                self.writer,
                pos,
                framing.trailing_skip_bits,
                framing.bit_order,
                fill,
            )?;
        }
        let pos = self.writer.position().0;
        dfdl_kernel::shared::framing::restore_bit_order_if_byte_aligned(
            self.writer,
            pos,
            saved_bit_order,
        );
        Ok(())
    }

    /// Unparses a single occurrence of an element while scoping `current_occurs_index` and
    /// `in_array_context` for array elements (`is_array = true`).
    ///
    /// Preserves the caller's `current_occurs_index` and `in_array_context` across the call
    /// so nested child elements or sibling expressions observe accurate array indices.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element declaration.
    /// * `elem` - Infoset element occurrence (real or synthesized default/nil/hidden) to unparse.
    /// * `occ` - 0-based occurrence index; converted to 1-based `dfdl:occursIndex()` when `is_array`.
    /// * `is_array` - `true` when the element declaration allows or contains multiple occurrences.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by `unparse_element_with_index` after restoring
    /// `current_occurs_index` and `in_array_context`.
    fn unparse_indexed_element_occ(
        &mut self,
        term_id: NodeId,
        elem: InfosetNodeRef<'_>,
        occ: usize,
        is_array: bool,
    ) -> DFDLResult<()> {
        let prev_idx = self.core.current_occurs_index;
        let prev_arr = self.core.in_array_context;
        let occurs_idx = if is_array {
            // DFDL / XPath occurrence indices are 1-based.
            let oi = occ.saturating_add(1);
            self.core.current_occurs_index = oi;
            self.core.in_array_context = true;
            Some(oi)
        } else {
            // Scalar elements leave `occurs_index = None` so path keys omit `[1]`.
            None
        };
        let res = self.unparse_element_with_index(term_id, elem, occurs_idx);
        // Restore enclosing array context regardless of element outcome.
        self.core.current_occurs_index = prev_idx;
        self.core.in_array_context = prev_arr;
        res
    }

    /// Unparses all occurrences of an element declaration within `parent_elem`, handling
    /// absent/default/hidden/OVC/stopValue synthesis and occurrence-count validation.
    ///
    /// Consumes matching consecutive child elements from `parent_elem.children` starting at
    /// `self.child_cursor`, enforces `minOccurs`/`maxOccurs` rules per `dfdl:occursCountKind`,
    /// synthesizes missing default, nil, hidden, or `outputValueCalc` occurrences up to
    /// `minOccurs`, and emits the trailing `dfdl:occursStopValue` for `StopValue` arrays.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled element `SemanticTerm`.
    /// * `term_id` - `NodeId` of `term`.
    /// * `parent_elem` - Enclosing `InfosetElement` holding child occurrences.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all present and synthesized occurrences (and any `stopValue` trailer)
    /// have been unparsed.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if required occurrences are missing without a default/nil/OVC
    /// fallback, if `children_count > maxOccurs` (for non-`Parsed`/`StopValue`/`Expression` kinds),
    /// or if a required hidden simple element cannot be synthesized.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Defaulting missing elements on unparse)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Hidden groups)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `dfdl:occursCountKind`)
    fn unparse_element_term_fallback(
        &mut self,
        term: &SemanticTerm,
        term_id: NodeId,
        parent_elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        // Extract occurrence metadata and calculation flags from the compiled element term.
        let occ = term.occurrence();
        let occurs_count_kind = occ.map(|o| o.occurs_count_kind).unwrap_or_default();
        let use_nil_for_default = occ.is_some_and(|o| o.use_nil_for_default);
        let has_ivc = self.has_ivc(term);
        let has_ovc = self.has_ovc(term);

        let max_occurs = term.max_occurs();
        let min_occurs = term.min_occurs();
        let is_nillable = term.is_nillable();
        let is_simple = term.simple_type().is_some();
        let is_stop_value = occurs_count_kind == OccursCountKind::StopValue;
        // For `occursCountKind="parsed"` with `maxOccurs=1`, cap the scan at 1 child so
        // an adjacent same-named sibling branch does not get greedily absorbed.
        let cap_for_branch =
            if occurs_count_kind == OccursCountKind::Parsed && max_occurs == Some(1) {
                Some(1)
            } else {
                None
            };
        // Identify the contiguous slice `[c_start..c_end)` of matching child elements in `parent_elem`.
        let (c_start, c_end) =
            self.find_child_elements_range_capped(parent_elem, term_id, cap_for_branch);
        let children_count = c_end.saturating_sub(c_start);
        // Treat element as an array when multiple children exist or schema `maxOccurs` > 1 (or unbounded).
        let is_array =
            children_count > 1 || max_occurs.is_none() || max_occurs.is_some_and(|m| m > 1);
        let eff_default = term.effective_default_value();

        // Branch A: Zero matching occurrences present in the infoset.
        if children_count == 0 {
            if has_ivc {
                // DFDL §17.1: Absent inputValueCalc elements produce no physical representation.
                return Ok(());
            }
            if term.framing.is_hidden {
                // Hidden groups are absent from the infoset by design; synthesize at least `minOccurs`
                // (or 1 for hidden OVC fields even when `minOccurs == 0` so OVC still writes).
                let emit_count = if has_ovc {
                    min_occurs.max(1)
                } else {
                    min_occurs
                };
                for occ in 0..emit_count {
                    // Priority order for hidden element synthesis:
                    // 1. Nil when nillable + !OVC + useNilForDefault
                    // 2. XSD default/fixed value
                    // 3. Error for required simple element lacking default/OVC
                    // 4. Empty complex element (children will be recursively synthesized)
                    let dummy_elem = if is_nillable && !has_ovc && use_nil_for_default {
                        InfosetElement::simple(term.name.clone(), ElementState::Nil)
                            .with_hidden(true)
                    } else if let Some(def_val) = eff_default {
                        InfosetElement::simple(
                            term.name.clone(),
                            ElementState::Value(def_val.clone()),
                        )
                        .with_hidden(true)
                    } else if !has_ovc && is_simple {
                        let msg = alloc::format!(
                            "Unparse Error: Required hidden simple element '{}' has no default value, outputValueCalc, or nillable useNilForDefault",
                            term.name.local_name
                        );
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::NilMismatch,
                            &msg,
                        ));
                    } else {
                        InfosetElement::complex(term.name.clone()).with_hidden(true)
                    };
                    // Record synthesized non-OVC hidden defaults so sibling expressions can reference them
                    // (OVC hidden elements record their computed value inside `unparse_ovc_element_content`).
                    if let ElementState::Value(ref def_val) = dummy_elem.state {
                        if !has_ovc {
                            self.record_synth_hidden_value(&term.name, occ, is_array, def_val)?;
                        }
                    }
                    self.unparse_indexed_element_occ(
                        term_id,
                        InfosetNodeRef::Tree(&dummy_elem),
                        occ,
                        is_array,
                    )?;
                }
            } else if has_ovc {
                // Synthesize `minOccurs` occurrences for absent OVC elements; OVC value resolves during unparse.
                for occ in 0..min_occurs {
                    let dummy_elem = if let Some(def_val) = eff_default {
                        InfosetElement::simple(
                            term.name.clone(),
                            ElementState::Value(def_val.clone()),
                        )
                    } else {
                        InfosetElement::complex(term.name.clone())
                    };
                    self.unparse_indexed_element_occ(
                        term_id,
                        InfosetNodeRef::Tree(&dummy_elem),
                        occ,
                        is_array,
                    )?;
                }
            } else if is_stop_value {
                // StopValue array with 0 elements still emits its terminating stopValue and validates underflow.
                self.push_occurs_underflow_validation(term, 0);
                self.emit_direct_stop_value(term_id)?;
            } else if min_occurs > 0
                && !matches!(
                    occurs_count_kind,
                    OccursCountKind::Parsed | OccursCountKind::Expression
                )
                && is_nillable
                && use_nil_for_default
            {
                // DFDL §9.4.3: Nillable required element with `useNilForDefault="true"` synthesizes Nil.
                let dummy_nil = InfosetElement::simple(term.name.clone(), ElementState::Nil);
                for occ in 0..min_occurs {
                    self.unparse_indexed_element_occ(
                        term_id,
                        InfosetNodeRef::Tree(&dummy_nil),
                        occ,
                        is_array,
                    )?;
                }
            } else if min_occurs > 0
                && !matches!(
                    occurs_count_kind,
                    OccursCountKind::Parsed | OccursCountKind::Expression
                )
                && eff_default.is_some()
            {
                // DFDL §9.4.3: Synthesize `minOccurs` copies of the XSD `default`/`fixed` value.
                if let Some(def_val) = eff_default {
                    let dummy_def = InfosetElement::simple(
                        term.name.clone(),
                        ElementState::Value(def_val.clone()),
                    );
                    for occ in 0..min_occurs {
                        self.unparse_indexed_element_occ(
                            term_id,
                            InfosetNodeRef::Tree(&dummy_def),
                            occ,
                            is_array,
                        )?;
                    }
                }
            } else if min_occurs > 0
                && !matches!(
                    occurs_count_kind,
                    OccursCountKind::Parsed | OccursCountKind::Expression
                )
                && self.element_can_default_complex(term)
            {
                // Synthesize defaultable complex elements (e.g., all children optional or defaultable).
                let dummy_complex = InfosetElement::complex(term.name.clone());
                for occ in 0..min_occurs {
                    self.unparse_indexed_element_occ(
                        term_id,
                        InfosetNodeRef::Tree(&dummy_complex),
                        occ,
                        is_array,
                    )?;
                }
            } else if min_occurs > 0
                && (eff_default.is_none() || occurs_count_kind == OccursCountKind::Expression)
                && occurs_count_kind != OccursCountKind::Parsed
            {
                // Required element missing from infoset with no default strategy: emit mismatch or end-of-parent error.
                let needed = min_occurs.saturating_sub(children_count);
                // If another sibling element sits at `child_cursor`, report the unexpected element start.
                if let Some(child_node) = self.child_at(parent_elem, self.child_cursor) {
                    let received = child_node
                        .name()
                        .map_or_else(String::new, |n| n.clark_notation());
                    return Err(DFDLError::unparse(dfdl_core::UnparseKind::MissingInfosetElement,
                        &alloc::format!(
                            "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                            term.name.clark_notation(), needed, received
                        ),
                    ));
                }
                // Otherwise the parent element ended prematurely before `minOccurs` could be satisfied.
                let parent_clark = parent_elem
                    .name()
                    .map_or_else(String::new, |n| n.clark_notation());
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::MinOccursViolation,
                    &alloc::format!(
                        "Unparse Error: Required element '{}' (minOccurs={}) missing from infoset: Expected element start event for '{}', Expected {} additional, received element end event / received array end event for '{}'",
                        term.name.clark_notation(),
                        min_occurs,
                        term.name.clark_notation(),
                        needed,
                        parent_clark
                    ),
                ));
            } else if occurs_count_kind == OccursCountKind::Parsed && min_occurs > 0 {
                // `occursCountKind="parsed"` allows 0 occurrences at runtime, recording validation if enabled.
                self.push_occurs_underflow_validation(term, 0);
            }
            return Ok(());
        }

        // Branch B: One or more matching occurrences exist; check min/max bounds per `occursCountKind`.
        let can_use_nil_default = is_nillable && use_nil_for_default;
        let can_default_complex = self.element_can_default_complex(term);
        if !matches!(
            occurs_count_kind,
            OccursCountKind::Parsed | OccursCountKind::StopValue
        ) {
            let is_expr_ock = occurs_count_kind == OccursCountKind::Expression;
            // Fixed/Implicit arrays fail with an Unparse Error on underflow unless missing occurrences can be defaulted.
            if !is_expr_ock
                && children_count < min_occurs
                && eff_default.is_none()
                && !can_use_nil_default
                && !can_default_complex
                && !has_ovc
            {
                let needed = min_occurs.saturating_sub(children_count);
                let parent_clark = parent_elem
                    .name()
                    .map_or_else(String::new, |n| n.clark_notation());
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::NilMismatch,
                    &alloc::format!(
                        "Unparse Error: Expected at least {} occurrence(s) of element '{}' (Expected element start event for '{}', Expected {} additional, received array end event / received element end event for '{}'), but found {}",
                        min_occurs,
                        term.name.local_name,
                        term.name.clark_notation(),
                        needed,
                        parent_clark,
                        children_count
                    ),
                ));
            }
            if is_expr_ock {
                // `occursCountKind="expression"` treats min/maxOccurs as validation facets only.
                self.record_occurs_bounds_validation(term, children_count);
            } else if let Some(max) = max_occurs {
                // Exceeding `maxOccurs` on Fixed/Implicit arrays is an unrecoverable Unparse Error.
                if children_count > max {
                    let parent_clark = parent_elem
                        .name()
                        .map_or_else(String::new, |n| n.clark_notation());
                    return Err(DFDLError::unparse(dfdl_core::UnparseKind::MissingInfosetElement,
                        &alloc::format!(
                            "Unparse Error: Expected array end event for '{}' (or expected element end for '{}'), received element start event for '{}' (found {} occurrences exceeding maxOccurs {})",
                            term.name.local_name,
                            parent_clark,
                            term.name.clark_notation(),
                            children_count,
                            max
                        ),
                    ));
                }
            }
        } else {
            // `Parsed` and `StopValue` enforce minOccurs/maxOccurs only as validation diagnostics.
            self.record_occurs_bounds_validation(term, children_count);
        }
        // Serialize each present occurrence with its 0-based (mapped to 1-based) index.
        for (idx, child_elem) in parent_elem
            .children_from(c_start)
            .take(c_end.saturating_sub(c_start))
            .enumerate()
        {
            self.unparse_indexed_element_occ(term_id, child_elem, idx, is_array)?;
        }
        // Pad remaining `[children_count .. min_occurs]` occurrences using default/nil/OVC synthesis when permitted.
        if children_count < min_occurs
            && !matches!(
                occurs_count_kind,
                OccursCountKind::Parsed | OccursCountKind::StopValue | OccursCountKind::Expression
            )
        {
            // Select synthesis template in priority order: OVC -> nil default -> scalar default -> complex default.
            let synth_elem_template = if has_ovc {
                eff_default
                    .map(|dv| {
                        InfosetElement::simple(term.name.clone(), ElementState::Value(dv.clone()))
                    })
                    .or_else(|| {
                        Some(InfosetElement::simple(
                            term.name.clone(),
                            ElementState::NoValue,
                        ))
                    })
            } else if can_use_nil_default {
                Some(InfosetElement::simple(term.name.clone(), ElementState::Nil))
            } else if let Some(def_val) = eff_default {
                Some(InfosetElement::simple(
                    term.name.clone(),
                    ElementState::Value(def_val.clone()),
                ))
            } else if can_default_complex {
                Some(InfosetElement::complex(term.name.clone()))
            } else {
                None
            };
            if let Some(dummy) = synth_elem_template {
                for occ in children_count..min_occurs {
                    self.unparse_indexed_element_occ(
                        term_id,
                        InfosetNodeRef::Tree(&dummy),
                        occ,
                        is_array,
                    )?;
                }
            }
        }
        // Terminate `occursCountKind="stopValue"` arrays with the schema's first stopValue token.
        if is_stop_value {
            self.emit_direct_stop_value(term_id)?;
        }
        Ok(())
    }

    /// Records a `DFDLErrorKind::Validation` diagnostic when `validation_mode != Off` and
    /// `count < term.min_occurs()`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` providing `minOccurs`.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Occurrence facets)
    fn push_occurs_underflow_validation(&mut self, term: &SemanticTerm, count: usize) {
        let min_occurs = term.min_occurs();
        if self.core.validation_mode != dfdl_core::kernel::ValidationMode::Off && count < min_occurs
        {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                term.name.local_name,
                count,
                min_occurs
            );
            self.core.diagnostics.push_error(DFDLError::validation(
                dfdl_core::ValidationKind::MinOccurs,
                &msg,
            ));
        }
    }

    /// Records both underflow (`< minOccurs`) and overflow (`> maxOccurs`) validation diagnostics
    /// when `validation_mode != ValidationMode::Off`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` providing `minOccurs` and optional `maxOccurs`.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    fn record_occurs_bounds_validation(&mut self, term: &SemanticTerm, count: usize) {
        if self.core.validation_mode == dfdl_core::kernel::ValidationMode::Off {
            return;
        }
        self.push_occurs_underflow_validation(term, count);
        if let Some(max) = term.max_occurs() {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    term.name.local_name,
                    count,
                    max
                );
                self.core.diagnostics.push_error(DFDLError::validation(
                    dfdl_core::ValidationKind::MinOccurs,
                    &msg,
                ));
            }
        }
    }

    /// Unparses a sequence decorated with `dfdlx:layer` by serializing its body into an
    /// isolated byte buffer, invoking `Layer::unparse_transform`, and writing the transformed
    /// bytes to `self.writer`.
    ///
    /// Preserves and merges `child_cursor`, `active_variable_map`, `ovc_values`,
    /// `unparsed_start_bits`, `validation_errors`, and `warnings` across the sub-unparser.
    ///
    /// # Arguments
    ///
    /// * `term` - Sequence `SemanticTerm` carrying the `dfdlx:layer` property.
    /// * `seq` - Compiled `SequencePlan` for the sequence body.
    /// * `parent_elem` - Enclosing `InfosetElement`.
    /// * `layer_name` - Registered layer identifier.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `layer_name` is unregistered, or
    /// propagates sequence unparsing / layer transform / writer errors.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn unparse_layered_sequence_term(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        parent_elem: InfosetNodeRef<'_>,
        layer_name: &str,
    ) -> DFDLResult<()> {
        let Some(layer) = self.find_layer(layer_name) else {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::General,
                &alloc::format!(
                    "Schema Definition Error: Layer '{}' is not registered",
                    layer_name
                ),
            ));
        };
        // Spin up a sub-writer and sub-unparser backed by an in-memory `VecByteSink`.
        let sink = VecByteSink::new();
        let eff_bo = self.eff_byte_order(term);
        let mut sub_writer =
            dfdl_core::io::bitstream::BitWriter::new(sink, self.writer.bit_order(), eff_bo);
        let mut sub_unparser = UnparserEngine::new(self.core.schema, &mut sub_writer);
        sub_unparser.core = self.core.fork_for_subengine(true, false);
        // Mirror infoset context, path, occurrence, and side-effect flags into the sub-unparser.
        sub_unparser.infoset = self.infoset;
        sub_unparser
            .arena_child_cache
            .set(self.arena_child_cache.get());
        sub_unparser.base_path = self.base_path.clone();
        sub_unparser.current_path = self.current_path.clone();
        sub_unparser.path_stack = self.path_stack.clone();
        sub_unparser.current_namespaces = self.current_namespaces;
        self.copy_control_to(&mut sub_unparser, true);
        sub_unparser
            .ovc_values
            .replace_map(self.ovc_values.clone_map());
        // Share start-bit anchors only when the schema evaluates `contentLength`/`valueLength`.
        if self.core.schema.needs_unparsed_start_bits() {
            sub_unparser.unparsed_start_bits = self.unparsed_start_bits.clone();
        }
        // Carry parent child cursor and dynamic overrides into the layer body.
        sub_unparser.child_cursor = self.child_cursor;
        sub_unparser.dynamic_overrides = self.dynamic_overrides.clone();
        sub_unparser.active_measure = self.active_measure;
        // Translate child start-bit anchors into document-relative coordinates (`AUD-013`).
        sub_unparser.control.start_bit_base_offset = self
            .control
            .start_bit_base_offset
            .saturating_add(self.writer.position().0);

        // Serialize sequence contents into the layer's scratch bitstream.
        sub_unparser.unparse_sequence_body(term, seq, parent_elem)?;

        // Merge cursor, runtime core (variables, diagnostics, telemetry), OVC values, and start-bit anchors back.
        self.child_cursor = sub_unparser.child_cursor;
        self.core.merge_subengine(sub_unparser.core, false);
        for (k, v) in sub_unparser.ovc_values.into_map() {
            self.ovc_values.insert(k, v);
        }
        if self.core.schema.needs_unparsed_start_bits() {
            for (k, v) in sub_unparser.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
        }
        // Propagate remaining suspension replay budget back from layer body (`AUD-16`).
        self.control.suspension_replay_budget = sub_unparser.control.suspension_replay_budget;

        // Capture exact payload bit length before flushing trailing bits, then transform & emit.
        // Passing `bit_length` lets bit-aware layers distinguish payload bits from final-byte flush pad.
        let bit_length = sub_writer.position().0;
        sub_writer.flush()?;
        let mut buf = sub_writer.into_sink().into_vec();

        // Run layer transform (e.g., Base64 encode, checksum update, line folding) with variable access.
        let mut ctx = dfdl_core::kernel::layer::LayerUnparseContext {
            variable_map: self.variable_map_mut(),
            bit_length,
        };
        layer.unparse_transform(&mut buf, &mut ctx)?;
        // Enforce byte alignment before emitting octet-oriented layer payload (`AUD-013`).
        if !self.writer.position().0.is_multiple_of(8) {
            return Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::LayerError,
                "Unparse Error: Layer output requires byte-aligned stream position",
            )
            .with_code(dfdl_core::error::DFDLErrorCode::NotByteAligned));
        }
        // Emit transformed layer octets into the enclosing parent bitstream.
        self.writer.write_bytes(&buf)
    }

    /// Unparses a `ChoicePlan` by matching the next infoset child element against choice branches
    /// (falling back to `default_empty_branch` when permitted) and enforcing `dfdl:choiceLength`.
    ///
    /// # Arguments
    ///
    /// * `term` - Choice `SemanticTerm`.
    /// * `choice` - Compiled `ChoicePlan` containing branch index and `choiceLengthKind`.
    /// * `parent_elem` - Enclosing `InfosetElement` whose `children[child_cursor]` selects the branch.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the selected branch is serialized and any `dfdl:choiceLength` padding is written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on UPA ambiguity across branches, or
    /// `DFDLErrorKind::Unparse` if the next child (or end-of-element) matches no branch
    /// or if serialized branch bits exceed `dfdl:choiceLength`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceLengthKind` and `dfdl:choiceLength`)
    pub(crate) fn unparse_choice_term(
        &mut self,
        term: &SemanticTerm,
        choice: &ChoicePlan,
        parent_elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        let framing = &term.framing;

        // Emit a one-time warning when constant `choiceDispatchKey` is present on unparse (parse-only hint).
        if let Some(cdk) = choice.constant_dispatch_key_raw() {
            let w = alloc::format!(
                "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                cdk
            );
            if !self.core.diagnostics.warnings.contains(&w) {
                self.core.diagnostics.warnings.push(w);
            }
        }

        // Hidden choices have no visible infoset children: bypass `parent_elem` children (DFDL §14.5).
        let current_child_opt = if term.framing.is_hidden {
            None
        } else {
            self.child_at(parent_elem, self.child_cursor)
        };
        let chosen_branch_opt = if choice.branches.is_empty() {
            // Empty `<xs:choice/>` with zero branches emits nothing (other than choiceLength fill if explicit).
            None
        } else if let Some(current_child) = current_child_opt {
            let child_name = current_child.name().ok_or_else(|| {
                DFDLError::unparse_static(
                    dfdl_core::UnparseKind::MissingInfosetElement,
                    "Unparse Error: invalid child node in choice",
                )
            })?;
            // Look up the next infoset element QName in the precomputed branch dispatch table.
            match choice.select_unparse_branch(child_name) {
                Some(dfdl_sir::semantic::ChoiceUnparseMatch::Ambiguous { .. }) => {
                    // Two or more branches could accept the same leading element (DFDL UPA error).
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                        &alloc::format!(
                            "Schema Definition Error: UPA Violation: element '{}' is ambiguous across multiple choice branches",
                            child_name.local_name
                        ),
                    ));
                }
                Some(dfdl_sir::semantic::ChoiceUnparseMatch::Unique(b_id)) => Some(b_id),
                // Next child belongs after the choice: fall back to a defaultable/empty branch if one exists.
                None => match choice.default_empty_branch {
                    Some(b_id) => Some(b_id),
                    None => {
                        let branch_list = choice
                            .branches
                            .iter()
                            .filter_map(|b| {
                                self.core
                                    .schema
                                    .semantic_term(b.branch_id)
                                    .map(|t| t.name.clark_notation())
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::General,
                            &alloc::format!(
                                "Unparse Error: Found next element '{}', expected one of branches: {}",
                                child_name.clark_notation(),
                                branch_list
                            ),
                        ));
                    }
                },
            }
        } else if let Some(b_id) = choice.default_empty_branch {
            // No remaining children on parent: use default empty branch when allowed.
            Some(b_id)
        } else {
            let branch_list = choice
                .branches
                .iter()
                .filter_map(|b| {
                    self.core
                        .schema
                        .semantic_term(b.branch_id)
                        .map(|t| t.name.clark_notation())
                })
                .collect::<Vec<_>>()
                .join(", ");
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::General,
                &alloc::format!(
                    "Unparse Error: Expected one of branches: {}, received element end event",
                    branch_list
                ),
            ));
        };

        let choice_len_kind = choice.choice_length_kind;
        let start_pos = self.writer.position().0;
        if let Some(chosen_branch) = chosen_branch_opt {
            // Explicit `choiceLength` isolates the chosen branch from enclosing delimiters;
            // implicit choices push the choice's own terminator onto `active_delimiters`.
            let saved_explicit_delims = if choice_len_kind == LengthKind::Explicit {
                Some(core::mem::take(&mut self.active_delimiters))
            } else {
                None
            };
            let saved_delims_len = self.active_delimiters.len();
            if choice_len_kind != LengthKind::Explicit {
                if let Err(e) =
                    self.push_term_active_delimiters("terminator", framing.terminator, term, true)
                {
                    self.active_delimiters.truncate(saved_delims_len);
                    return Err(e);
                }
            }
            let branch_res = self.unparse_term(chosen_branch, parent_elem);
            // Restore enclosing `active_delimiters` regardless of branch success/failure.
            if let Some(d) = saved_explicit_delims {
                self.active_delimiters = d;
            } else {
                self.active_delimiters.truncate(saved_delims_len);
            }
            branch_res?;
        }
        // Pad or validate against `dfdl:choiceLength` when `choiceLengthKind="explicit"`.
        let bits_written = self.writer.position().0.saturating_sub(start_pos);
        if let Some(target_bits) = framing.explicit_bits() {
            if bits_written < target_bits {
                // Pad unused choice tail with `fillByte` in the choice's `bitOrder`.
                self.ensure_bit_order(framing.bit_order)?;
                let pad_bits = target_bits.saturating_sub(bits_written);
                let fill = self.eff_fill_byte_value(term)?;
                write_fill_padding(self.writer, fill, pad_bits)?;
            } else if bits_written > target_bits {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Unparse Error: Choice branch data exceeded choiceLength (wrote {} bits, choiceLength is {} bits)",
                        bits_written, target_bits
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Unparses a `<xs:group ref="..."/>` term by pushing the group reference's terminator
    /// onto `active_delimiters` and delegating to `target_id`.
    ///
    /// # Arguments
    ///
    /// * `term` - Group reference `SemanticTerm` owning local framing/terminator properties.
    /// * `target_id` - `NodeId` of the referenced model group definition.
    /// * `parent_elem` - Enclosing `InfosetElement`.
    ///
    /// # Errors
    ///
    /// Propagates delimiter evaluation or target model-group unparse errors after restoring
    /// `active_delimiters`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Group references)
    fn unparse_group_ref_term(
        &mut self,
        term: &SemanticTerm,
        target_id: NodeId,
        parent_elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        let saved_delims_len = self.active_delimiters.len();
        // Push any local terminator defined on the `<xs:group ref="..."/>` site.
        if let Err(e) =
            self.push_term_active_delimiters("terminator", term.framing.terminator, term, true)
        {
            self.active_delimiters.truncate(saved_delims_len);
            return Err(e);
        }
        let g_res = self.unparse_term(target_id, parent_elem);
        // Truncate group reference's terminator before returning to enclosing sequence/choice.
        self.active_delimiters.truncate(saved_delims_len);
        g_res
    }

    /// Returns the authoritative precomputed SIR `CompiledValidationPlan` for `id`,
    /// or fails with `DFDLErrorKind::InternalInvariant`.
    ///
    /// # Arguments
    ///
    /// * `id` - `NodeId` of the element term.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if the schema graph lacks a validation plan for `id`.
    #[inline]
    pub(crate) fn require_validation_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&dfdl_sir::semantic::CompiledValidationPlan> {
        self.core.schema.validation_plan(id).ok_or_else(|| {
            DFDLError::internal_invariant_static("Internal Semantic IR invariant violation: missing CompiledValidationPlan for element",
            )
        })
    }

    /// Records schema facet/`stringAsXml` and `fixed` validation errors during unparse
    /// when validation mode is active (`Limited` or `Full`).
    ///
    /// Respects `suppress_stop_value_side_effects` (synthetic `stopValue` trailers never record
    /// validation errors) and `require_no_rep_type` so elements with `dfdlx:repType` validate
    /// against their logical facets prior to representation mapping without double-checking.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` being validated.
    /// * `val` - Coerced logical `DfdlValue`.
    /// * `elem_name` - Element `QName` reported in diagnostics.
    /// * `require_no_rep_type` - When `true`, skips facet checks if `vplan.has_rep_type_mapping` is set.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    pub(crate) fn validate_unparse_facets_and_fixed(
        &mut self,
        term: &SemanticTerm,
        val: &DfdlValue,
        elem_name: &dfdl_core::types::QName,
        require_no_rep_type: bool,
    ) -> DFDLResult<()> {
        // Short-circuit when validation is disabled or emitting synthetic `stopValue` trailers.
        if self.control.suppress_stop_value_side_effects
            || self.core.validation_mode == dfdl_core::kernel::ValidationMode::Off
        {
            return Ok(());
        }
        let vplan = self.require_validation_plan(term.id)?;
        let has_rep = vplan.has_rep_type_mapping;
        let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
        let check_fixed = vplan.has_fixed_constraint;
        // Skip facet checks if caller already validated logical facets prior to `repType` mapping.
        let rep_ok = !require_no_rep_type || !has_rep;
        if rep_ok && check_facets {
            let dropped = self.core.schema.push_facet_validation_errors(
                term,
                val,
                elem_name,
                None,
                &mut self.core.diagnostics.errors,
            )?;
            self.core.diagnostics.errors_dropped =
                self.core.diagnostics.errors_dropped.saturating_add(dropped);
        }
        if check_fixed {
            if let Some(st) = term.simple_type() {
                if !self.core.schema.push_fixed_value_validation_error(
                    term,
                    val,
                    st,
                    elem_name,
                    None,
                    &mut self.core.diagnostics.errors,
                ) {
                    self.core.diagnostics.errors_dropped =
                        self.core.diagnostics.errors_dropped.saturating_add(1);
                }
            }
        }
        Ok(())
    }

    /// Validates that the writer is on a byte boundary before switching `dfdl:bitOrder` to `target`.
    ///
    /// No-op when `self.writer.bit_order() == target`.
    ///
    /// # Arguments
    ///
    /// * `target` - Desired `BitOrder` (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` (`NotByteAligned`) if `self.writer.position().0`
    /// is not a multiple of 8 when changing bit order.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder` byte-boundary rule)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit order transitions)
    #[inline]
    pub(crate) fn ensure_bit_order(
        &mut self,
        target: dfdl_core::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        let pos = self.writer.position().0;
        dfdl_kernel::shared::framing::ensure_bit_order_at(self.writer, pos, target)
    }

    /// Computes the payload unit count for `dfdl:lengthKind="prefixed"` prefix emission from
    /// exact bit width and `dfdl:lengthUnits`.
    ///
    /// Handles `Bits`, `Bytes` (ceiling division by 8), and `Characters` across fixed sub-byte
    /// encodings, fixed-width UTF-16/UTF-32, variable-width UTF-16 (`utf16Width="variable"`
    /// surrogate pairs), and general multi-byte encodings (UTF-8, etc.). When the buffered
    /// payload started at a non-byte-aligned offset (`initial_pad_bits % 8 != 0`), re-frames the
    /// payload bits into an aligned scratch buffer before character decoding.
    ///
    /// # Arguments
    ///
    /// * `payload_bytes` - Raw bytes from the prefix sub-writer sink (may include `initial_pad_bits` lead-in).
    /// * `payload_bits` - Exact number of payload bits written (excluding `initial_pad_bits` and flush padding).
    /// * `initial_pad_bits` - Leading sub-byte offset bits inherited from the parent writer.
    /// * `init_bo` - Bit order used for the initial sub-byte padding alignment.
    /// * `src_bit_order` - Bit order active inside the payload sub-writer.
    /// * `term` - Element `SemanticTerm` providing `lengthUnits`, `encoding`, and `utf16Width`.
    ///
    /// # Returns
    ///
    /// Unsigned length in `term.framing.length_units` to serialize into the prefix length element.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
    pub(crate) fn count_payload_length_units(
        &self,
        payload_bytes: &[u8],
        payload_bits: usize,
        initial_pad_bits: usize,
        init_bo: dfdl_core::io::traits::BitOrder,
        src_bit_order: dfdl_core::io::traits::BitOrder,
        term: &SemanticTerm,
    ) -> DFDLResult<usize> {
        if payload_bits == 0 {
            return Ok(0);
        }
        let count = match term.framing.length_units {
            LengthUnits::Bits => payload_bits,
            LengthUnits::Bytes => payload_bits.div_ceil(8),
            LengthUnits::Characters => {
                // Fixed sub-byte encodings (5/6/7-bit): divide exact bit width by character bit width.
                if let Some(cb) = self.eff_encoding_char_bits(term) {
                    payload_bits.checked_div(cb).unwrap_or(0)
                } else {
                    let whole_bytes = payload_bits / 8;
                    if whole_bytes == 0 {
                        return Ok(0);
                    }
                    // Extract strictly the unpadded whole payload bytes so synthetic leading
                    // sub-writer offset bits or trailing flushed EOF bits are never decoded.
                    let aligned: alloc::borrow::Cow<'_, [u8]> =
                        if initial_pad_bits.is_multiple_of(8) {
                            alloc::borrow::Cow::Borrowed(
                                payload_bytes
                                    .get(..payload_bytes.len().min(whole_bytes))
                                    .unwrap_or(payload_bytes),
                            )
                        } else {
                            // Re-pack bit-shifted sub-writer bytes onto a clean byte boundary.
                            let mut tmp = dfdl_core::io::bitstream::BitWriter::new(
                                VecByteSink::new(),
                                init_bo,
                                dfdl_core::io::traits::ByteOrder::BigEndian,
                            );
                            if suspensions::write_bit_chunk(
                                &mut tmp,
                                payload_bytes,
                                payload_bits,
                                initial_pad_bits,
                                init_bo,
                                src_bit_order,
                            )
                            .is_ok()
                            {
                                // Do NOT flush: only complete bytes (`whole_bytes`) are decoded.
                                alloc::borrow::Cow::Owned(tmp.into_sink().into_vec())
                            } else {
                                alloc::borrow::Cow::Borrowed(payload_bytes)
                            }
                        };
                    // Count characters according to encoding width semantics, rejecting malformed
                    // sequences under `encodingErrorPolicy="error"` (`AUD-F06`).
                    let eff_enc = self.eff_encoding_ref(term);
                    if eff_enc.is_utf16() {
                        if term.framing.utf16_width == Utf16Width::Variable {
                            if term.framing.encoding_error_policy_error
                                && dfdl_core::encoding::has_malformed_input(&aligned, *eff_enc)
                            {
                                return Err(DFDLError::unparse(
                                    dfdl_core::UnparseKind::EncodingError,
                                    &alloc::format!(
                                        "Unparse Error: Malformed character data under encodingErrorPolicy='error' for encoding {}",
                                        eff_enc
                                    ),
                                ));
                            }
                            match dfdl_core::encoding::decode_text_bytes(&aligned, eff_enc) {
                                Ok(s) => s.chars().count(),
                                Err(_) if term.framing.encoding_error_policy_error => {
                                    return Err(DFDLError::unparse(
                                        dfdl_core::UnparseKind::EncodingError,
                                        &alloc::format!(
                                            "Unparse Error: Malformed character data under encodingErrorPolicy='error' for encoding {}",
                                            eff_enc
                                        ),
                                    ));
                                }
                                Err(_) => aligned.len().checked_div(2).unwrap_or(0),
                            }
                        } else {
                            // Fixed UTF-16 counts 16-bit code units.
                            aligned.len().checked_div(2).unwrap_or(0)
                        }
                    } else if eff_enc.is_utf32() {
                        // UTF-32 always uses 4 bytes per character.
                        aligned.len().checked_div(4).unwrap_or(0)
                    } else {
                        if term.framing.encoding_error_policy_error
                            && dfdl_core::encoding::has_malformed_input(&aligned, *eff_enc)
                        {
                            return Err(DFDLError::unparse(
                                dfdl_core::UnparseKind::EncodingError,
                                &alloc::format!(
                                    "Unparse Error: Malformed character data under encodingErrorPolicy='error' for encoding {}",
                                    eff_enc
                                ),
                            ));
                        }
                        match dfdl_core::encoding::decode_text_bytes(&aligned, eff_enc) {
                            Ok(s) => s.chars().count(),
                            Err(_) if term.framing.encoding_error_policy_error => {
                                return Err(DFDLError::unparse(
                                    dfdl_core::UnparseKind::EncodingError,
                                    &alloc::format!(
                                        "Unparse Error: Malformed character data under encodingErrorPolicy='error' for encoding {}",
                                        eff_enc
                                    ),
                                ));
                            }
                            Err(_) => core::str::from_utf8(&aligned)
                                .map_or(aligned.len(), |s| s.chars().count()),
                        }
                    }
                }
            }
        };
        Ok(count)
    }
}
