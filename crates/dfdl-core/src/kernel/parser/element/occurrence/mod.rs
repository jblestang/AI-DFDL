//! Single element occurrence parsing, nillable handling, framing, and simple/complex dispatch.
//!
//! Normative reference: [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108), [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117), [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123), [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146).

mod complex;
mod ivc;
mod nil;
mod simple;
mod statements;

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, InfosetBuilder};
use crate::kernel::parser::ParserEngine;
use crate::schema::ir::{CompiledElement, CompiledTerm, Representation};

/// Mutable cross-phase state for a single element occurrence parse attempt (§9, §12, §13).
pub(super) struct OccurrenceFrameState {
    pub(super) is_hidden: bool,
    pub(super) is_simple_elem: bool,
    pub(super) is_occurrence_pou: bool,
    pub(super) parent_initiated_content: bool,
    pub(super) apply_framing: bool,
    pub(super) check_stop_value: bool,
    pub(super) evdp: crate::schema::ir::EmptyValueDelimiterPolicy,
    pub(super) skipped_all_delims_for_empty: bool,
    pub(super) matched_physical_initiator: bool,
    pub(super) skipped_init_for_evdp_term: bool,
    pub(super) treat_as_absent_skipped: bool,
    pub(super) complex_elem_open: bool,
    pub(super) used_empty_rep: bool,
    pub(super) matched_stop_value: bool,
}

impl<'a> ParserEngine<'a> {
    /// Evaluates a DFDL delimiter property (`initiator` / `terminator`) and validates runtime entity syntax
    /// when the property was specified as a DFDL expression (§6.3.2, §18).
    pub(super) fn evaluate_delim_prop_at(
        &mut self,
        prop: &crate::schema::ir::DfdlProp<String>,
        prop_name: &str,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(String, String)]>,
    ) -> DFDLResult<String> {
        let evaluated = self.evaluate_prop_at(prop, builder, elem_name, namespaces)?;
        if prop.is_expression() {
            crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                prop_name,
                &evaluated,
            )?;
        }
        Ok(evaluated)
    }

    /// Rejects empty-matching terminators (`%ES;`, `%WSP*;`) when `lengthKind="delimited"` (§12.2, §12.3.2).
    pub(super) fn validate_delimited_terminator(
        length_kind: crate::schema::ir::LengthKind,
        term_str: &str,
    ) -> DFDLResult<()> {
        if length_kind == crate::schema::ir::LengthKind::Delimited
            && term_str.split_whitespace().any(Self::delim_token_matches_empty)
        {
            if term_str.split_whitespace().any(|tok| tok == "%ES;") {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                ));
            }
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:terminator cannot match empty string when dfdl:lengthKind=\"delimited\" (%WSP*; can match empty string)",
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_single_element_occurrence_with_stop(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        is_occurrence_pou: bool,
        parent_initiated_content: bool,
        apply_framing: bool,
        check_stop_value: bool,
        matched_stop_value: &mut bool,
        treat_as_absent_out: &mut bool,
    ) -> DFDLResult<()> {
        let prev_props = self.current_props;
        self.current_props = Some(&term.properties);
        *treat_as_absent_out = false;
        let needs_delim_setup = term.properties.representation == Representation::Text
            || elem.is_nillable
            || term.properties.encoding_prop.is_expression()
            || term.properties.unsignaled_utf_bits() != 0
            || term.properties.initiator_prop.is_some()
            || term.properties.terminator_prop.is_some()
            || !self.in_scope_delimiters.is_empty()
            || !self.in_scope_terminators.is_empty();

        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let (saved_delim_enc, saved_delim_case) = if needs_delim_setup {
            let enc = if self.delim_encoding != term.properties.encoding
                || term.properties.encoding_prop.is_expression()
                || term.properties.unsignaled_utf_bits() != 0
            {
                Some(core::mem::replace(&mut self.delim_encoding, term.properties.encoding.clone()))
            } else {
                None
            };
            let case = if self.delim_ignore_case != term.properties.ignore_case {
                Some(core::mem::replace(&mut self.delim_ignore_case, term.properties.ignore_case))
            } else {
                None
            };
            (enc, case)
        } else {
            (None, None)
        };
        // DFDL §9.5.1: testKind="pattern" discriminators and asserts run prior to NVI & framing
        // inside evaluate_element_pattern_statements.
        let res = (|| -> DFDLResult<()> {
            // Scope dfdl:newVariableInstance per element occurrence before left framing / payload.
            let has_nvi = !term.properties.new_variable_instances_compiled.is_empty();
            if has_nvi {
                self.execute_new_variable_instances(term, builder, Some(&elem.name.local_name))?;
            }
            let body_res = (|| -> DFDLResult<()> {
                let saved_bit_order = self.reader.bit_order();
                if apply_framing {
                    if term.properties.bit_order != saved_bit_order
                        && self.alignment_bit_position().is_multiple_of(8)
                    {
                        self.reader.set_bit_order(term.properties.bit_order);
                    }
                    // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
                    let left_framing_res: DFDLResult<()> = (|| {
                        if term.properties.leading_skip > 0 {
                            let skip_bits = match term.properties.alignment_units {
                                crate::schema::ir::AlignmentUnits::Bytes => {
                                    term.properties.leading_skip.saturating_mul(8)
                                }
                                crate::schema::ir::AlignmentUnits::Bits => {
                                    term.properties.leading_skip
                                }
                            };
                            if skip_bits > 0 {
                                self.reader.skip_bits(skip_bits)?;
                            }
                        }

                        let align_bits = term.properties.alignment_in_bits();
                        if term.properties.alignment_kind
                            == crate::schema::ir::AlignmentKind::Automatic
                            && align_bits > 1
                        {
                            let current_pos = self.alignment_bit_position();
                            let rem = current_pos.checked_rem(align_bits).unwrap_or(0);
                            if rem > 0 {
                                let skip = align_bits.saturating_sub(rem);
                                self.reader.skip_bits(skip)?;
                            }
                        }

                        // Enforce bitOrder change only on byte boundary (§11.2).
                        self.ensure_bit_order(term.properties.bit_order)?;
                        Ok(())
                    })();
                    if let Err(ref orig_err) = left_framing_res {
                        self.run_on_error_expr_discriminator(
                            term,
                            Some(&elem.name.local_name),
                            orig_err,
                            builder,
                        )?;
                    }
                    left_framing_res?;
                }
                self.parse_single_element_occurrence_inner(
                    term,
                    elem,
                    builder,
                    is_occurrence_pou,
                    parent_initiated_content,
                    apply_framing,
                    check_stop_value,
                    matched_stop_value,
                    treat_as_absent_out,
                )?;
                if apply_framing
                    && !*treat_as_absent_out
                    && self.reader.bit_order() != saved_bit_order
                    && self.alignment_bit_position().is_multiple_of(8)
                {
                    self.reader.set_bit_order(saved_bit_order);
                }
                Ok(())
            })();
            if has_nvi {
                self.pop_new_variable_instances(term);
            }
            body_res
        })();
        if let Some(enc) = saved_delim_enc {
            self.delim_encoding = enc;
        }
        if let Some(case) = saved_delim_case {
            self.delim_ignore_case = case;
        }
        self.dynamic_overrides = prev_overrides;
        self.current_props = prev_props;
        res
    }

    /// Evaluates mandatory text alignment, resolves simple terminator, and matches initiator/EVDP.
    fn parse_occurrence_initiator(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &InfosetBuilder,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<Option<String>> {
        let is_simple_eff_text = match elem.type_ir {
            crate::schema::ir::CompiledType::Simple(st) => {
                st == DfdlSimpleType::String
                    || (st != DfdlSimpleType::HexBinary
                        && term.properties.representation
                            == crate::schema::ir::Representation::Text)
            }
            crate::schema::ir::CompiledType::Complex(_) => false,
        };
        if is_simple_eff_text
            && term.properties.length_kind != crate::schema::ir::LengthKind::Prefixed
            && term.properties.rep_type().is_none()
            && term.properties.rep_simple_type().is_none()
        {
            let enc = self.eff_encoding(&term.properties);
            self.enforce_mandatory_text_alignment(&enc, term.properties.alignment_kind)?;
        }

        let simple_term = if state.is_simple_elem {
            if let Some(ref term_prop) = term.properties.terminator_prop {
                if term_prop.as_constant().is_some_and(String::is_empty) {
                    None
                } else {
                    let evaluated = self.evaluate_prop_at(
                        term_prop,
                        builder,
                        Some(&elem.name.local_name),
                        Some(&term.properties.in_scope_namespaces),
                    )?;
                    if term_prop.is_expression() {
                        crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                            "terminator",
                            &evaluated,
                        )?;
                    }
                    Self::validate_delimited_terminator(term.properties.length_kind, &evaluated)?;
                    if evaluated.is_empty() {
                        None
                    } else {
                        Some(evaluated)
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(ref init_prop) = term.properties.initiator_prop {
            if !init_prop.as_constant().is_some_and(String::is_empty) {
                let init = self.evaluate_prop_at(
                    init_prop,
                    builder,
                    Some(&elem.name.local_name),
                    Some(&term.properties.in_scope_namespaces),
                )?;
                if init_prop.is_expression() {
                    crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                        "initiator",
                        &init,
                    )?;
                }
                let init_is_empty = init.is_empty()
                    || init.split_whitespace().all(|tok| tok == "%ES;");
                let init_can_match_empty = init.is_empty()
                    || init
                        .split_whitespace()
                        .any(Self::delim_token_matches_empty);
                if state.parent_initiated_content && init_can_match_empty {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Initiator for element '{}' evaluated to empty under dfdl:initiatedContent='yes'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if !init.is_empty() {
                    // DFDL §12.1.4: Align to mandatory text boundary before peeking delimiter.
                    let pre_mta_cp = self.reader.checkpoint();
                    if !init_is_empty {
                        let enc = self.eff_encoding(&term.properties);
                        self.enforce_mandatory_text_alignment(
                            &enc,
                            term.properties.alignment_kind,
                        )?;
                    }
                    let post_mta_pos = self.reader.position().0;
                    let init_matched = self.peek_literal_delimiter(&init);
                    if init_matched {
                        self.match_literal_delimiter(&init)?;
                        let post_init_pos = self.reader.position().0;
                        if !init_is_empty && post_init_pos == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                        state.matched_physical_initiator = !init_is_empty && post_init_pos > post_mta_pos;
                        self.on_initiator_matched(state.is_occurrence_pou, state.parent_initiated_content);
                    } else {
                        let _ = self.reader.rollback(pre_mta_cp);
                        let is_zero_fixed_len = |this: &mut Self| -> DFDLResult<bool> {
                            if !state.is_simple_elem
                                || term.properties.length_kind
                                    != crate::schema::ir::LengthKind::Explicit
                            {
                                return Ok(false);
                            }
                            let check_cp = this.reader.checkpoint();
                            let res = this.evaluate_length_property(
                                &term.properties,
                                Some(&elem.name.local_name),
                                builder,
                            );
                            let _ = this.reader.rollback(check_cp);
                            Ok(res? == Some(0))
                        };
                        if state.is_simple_elem
                            && !state.parent_initiated_content
                            && state.evdp == crate::schema::ir::EmptyValueDelimiterPolicy::None
                            && (self.reader.is_eof()
                                || self.peek_any_in_scope_delimiter()
                                || is_zero_fixed_len(self)?)
                        {
                            state.skipped_all_delims_for_empty = true;
                        } else if state.is_simple_elem
                            && !state.parent_initiated_content
                            && state.evdp == crate::schema::ir::EmptyValueDelimiterPolicy::Terminator
                            && match simple_term.as_deref() {
                                Some(t) => {
                                    self.peek_literal_delimiter(t)
                                        || (!state.is_occurrence_pou
                                            && self.can_omit_document_final_terminator(
                                                &term.properties,
                                            ))
                                }
                                None => {
                                    self.reader.is_eof()
                                        || self.peek_any_in_scope_delimiter()
                                        || is_zero_fixed_len(self)?
                                }
                            }
                        {
                            // Under emptyValueDelimiterPolicy='terminator', only the initiator is
                            // omitted on empty content when the element's own terminator follows.
                            state.skipped_init_for_evdp_term = true;
                        } else {
                            let found_preview = match self.reader.peek_bytes(1).and_then(|b| b.first().copied()) {
                                Some(byte) if byte.is_ascii() => alloc::format!("{}", byte as char),
                                Some(byte) => alloc::format!("0x{:02X}", byte),
                                None => String::from("EOF"),
                            };
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Init('{}') - {}: Delimiter not found! Was looking for ({}) but found \"{}\" instead (Initiator '{}' not found for element '{}')",
                                    init,
                                    elem.name.local_name,
                                    init,
                                    found_preview,
                                    init,
                                    elem.name.local_name
                                ),
                            ));
                        }
                    }
                }
            } else if state.parent_initiated_content {
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: Empty initiator for element '{}' under dfdl:initiatedContent='yes'",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        } else if state.parent_initiated_content {
            let msg = alloc::format!(
                "Schema Definition Error: Element '{}' under dfdl:initiatedContent='yes' must define dfdl:initiator",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        Ok(simple_term)
    }

    /// Enforces EVDP initiator rules, matches own terminator, and applies `trailingSkip`.
    fn parse_occurrence_terminator(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &InfosetBuilder,
        state: &OccurrenceFrameState,
        inner_res: DFDLResult<()>,
    ) -> DFDLResult<()> {
        if inner_res.is_ok() {
            if state.is_simple_elem
                && state.used_empty_rep
                && state.matched_physical_initiator
                && matches!(
                    state.evdp,
                    crate::schema::ir::EmptyValueDelimiterPolicy::None
                        | crate::schema::ir::EmptyValueDelimiterPolicy::Terminator
                )
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Initiator found on empty simple element where forbidden by emptyValueDelimiterPolicy",
                ));
            }
            if let Some(ref term_prop) = term.properties.terminator_prop {
                // DFDL §12.3.1: emptyValueDelimiterPolicy applies strictly to simple elements.
                let skip_term = self.can_omit_document_final_terminator(&term.properties)
                    || (state.is_simple_elem
                        && (state.skipped_all_delims_for_empty
                            || (state.used_empty_rep
                                && matches!(
                                    state.evdp,
                                    crate::schema::ir::EmptyValueDelimiterPolicy::None
                                        | crate::schema::ir::EmptyValueDelimiterPolicy::Initiator
                                ))));
                if !skip_term && !term_prop.as_constant().is_some_and(String::is_empty) {
                    let term_str = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        Some(&elem.name.local_name),
                        Some(&term.properties.in_scope_namespaces),
                    )?;
                    if !term_str.is_empty() {
                        let term_is_empty = Self::is_empty_only_delimiter(&term_str);
                        let pre_mta_cp = self.reader.checkpoint();
                        if !term_is_empty {
                            if term.properties.alignment_kind
                                == crate::schema::ir::AlignmentKind::Automatic
                            {
                                let enc = self.eff_encoding(&term.properties);
                                self.align_mandatory_text(&enc)?;
                            }
                            self.ensure_bit_order(term.properties.bit_order)?;
                            if term.properties.alignment_kind
                                == crate::schema::ir::AlignmentKind::Manual
                            {
                                let enc = self.eff_encoding(&term.properties);
                                self.check_mandatory_alignment(&enc)?;
                            }
                        }
                        let post_mta_pos = self.reader.position().0;
                        self.match_own_terminator(&term_str).map_err(|e| {
                            DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!("Terminator '{}' not found: {}", term_prop.as_str(), e.message),
                            )
                        })?;
                        if !term_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                    }
                }
            }
        }
        if inner_res.is_ok() && state.apply_framing && !state.treat_as_absent_skipped {
            self.apply_term_trailing_skip(term)?;
        }
        inner_res

    }

    #[allow(clippy::too_many_arguments)]
    fn parse_single_element_occurrence_inner(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        is_occurrence_pou: bool,
        parent_initiated_content: bool,
        apply_framing: bool,
        check_stop_value: bool,
        matched_stop_value: &mut bool,
        treat_as_absent_out: &mut bool,
    ) -> DFDLResult<()> {
        let is_hidden = self.in_hidden_group || term.properties.is_hidden;
        let is_ivc = term.properties.input_value_calc_prop.is_some();

        if !is_ivc {
            let reads_byte_order = term.properties.representation
                == crate::schema::ir::Representation::Binary
                && matches!(
                    elem.type_ir,
                    crate::schema::ir::CompiledType::Simple(st)
                        if !matches!(
                            st,
                            crate::infoset::DfdlSimpleType::HexBinary
                                | crate::infoset::DfdlSimpleType::String
                        )
                );
            if let Err(orig_err) = self.evaluate_dynamic_bo_enc(
                &term.properties,
                builder,
                Some(&elem.name.local_name),
                reads_byte_order,
            ) {
                self.run_on_error_expr_discriminator(
                    term,
                    Some(&elem.name.local_name),
                    &orig_err,
                    builder,
                )?;
                return Err(orig_err);
            }
            if let Some(ref dyn_enc) = self.dynamic_overrides.encoding {
                self.delim_encoding = dyn_enc.clone();
            }
        }

        if self.try_parse_ivc(term, elem, builder, is_hidden)? {
            return Ok(());
        }

        let mut state = OccurrenceFrameState {
            is_hidden,
            is_simple_elem: matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_)),
            is_occurrence_pou,
            parent_initiated_content,
            apply_framing,
            check_stop_value,
            evdp: term.properties.empty_value_delimiter_policy,
            skipped_all_delims_for_empty: false,
            matched_physical_initiator: false,
            skipped_init_for_evdp_term: false,
            treat_as_absent_skipped: false,
            complex_elem_open: false,
            used_empty_rep: false,
            matched_stop_value: false,
        };

        if parent_initiated_content {
            match term.properties.initiator_prop.as_ref() {
                None => {
                    let msg = alloc::format!(
                        "Schema Definition Error: Element '{}' under dfdl:initiatedContent='yes' must define dfdl:initiator",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                Some(crate::schema::ir::DfdlProp::Constant(s)) if s.trim().is_empty() => {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Empty initiator for element '{}' under dfdl:initiatedContent='yes'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                _ => {}
            }
            if elem.is_nillable
                && matches!(
                    term.properties.nil_value_delimiter_policy,
                    crate::schema::ir::NilValueDelimiterPolicy::None
                        | crate::schema::ir::NilValueDelimiterPolicy::Terminator
                )
            {
                let msg = alloc::format!(
                    "Schema Definition Error: nilValueDelimiterPolicy cannot be 'none' or 'terminator' on nillable element '{}' under dfdl:initiatedContent='yes'",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if self.try_parse_nil(term, elem, builder, &mut state)? {
            *matched_stop_value = state.matched_stop_value;
            *treat_as_absent_out = state.treat_as_absent_skipped;
            return Ok(());
        }

        let res: DFDLResult<()> = (|| -> DFDLResult<()> {
            let simple_term = self.parse_occurrence_initiator(term, elem, builder, &mut state)?;
            let inner_res = match &elem.type_ir {
                crate::schema::ir::CompiledType::Simple(st) => self.parse_simple_occurrence(
                    term,
                    elem,
                    st,
                    builder,
                    simple_term.as_ref(),
                    &mut state,
                ),
                crate::schema::ir::CompiledType::Complex(child_id) => self
                    .parse_complex_occurrence(term, elem, *child_id, builder, &mut state),
            };
            self.parse_occurrence_terminator(term, elem, builder, &state, inner_res)
        })();

        if res.is_ok() && !state.treat_as_absent_skipped {
            self.run_post_occurrence_statements(term, elem, builder, &mut state)?;
            *matched_stop_value = state.matched_stop_value;
        } else if let Err(ref orig_err) = res {
            self.run_on_error_expr_discriminator(
                term,
                if state.complex_elem_open {
                    None
                } else {
                    Some(&elem.name.local_name)
                },
                orig_err,
                builder,
            )?;
        }
        *treat_as_absent_out = state.treat_as_absent_skipped;
        res
    }
}
