//! Simple element content parsing, defaulting, `repType` mapping, and EVDP handling (§12, §13).
//!
//! Normative reference: [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158), [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123), [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150).

extern crate alloc;
use alloc::string::{String, ToString};

use super::OccurrenceFrameState;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::InfosetEvent;
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::kernel::parser::{ParserEngine, ValidationMode};
use crate::schema::semantic::SemanticTerm;
use crate::schema::types::{EmptyElementParsePolicy, EmptyValueDelimiterPolicy, LengthKind};

impl<'a> ParserEngine<'a> {
    /// Parses a simple-typed element occurrence body and commits its value/nil state to `builder`.
    pub(super) fn parse_simple_occurrence(
        &mut self,
        term: &SemanticTerm,
        st: DfdlSimpleType,
        builder: &mut InfosetBuilder,
        simple_term: Option<&String>,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<()> {
        let evdp = state.evdp;
        if let Some(ref t) = simple_term {
            let eff_enc = self.eff_encoding_sir(term);
            self.push_in_scope_terminator_and_delimiter(
                t.to_string(),
                term.framing.ignore_case,
                eff_enc,
            );
        }
        let elem_local_name = term.name.local_name.as_str();
        let pre_simple_pos = self.reader.position().0;
        let simple_val_res = if let Some(crate::schema::semantic::PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        }) = self.schema.codec_plan(term.id)
        {
            let rep_st = rep_simple_type.unwrap_or(st);
            let (wire_res, content_start_bit) = self.parse_simple_value_with_resolved_plan(
                wire_plan,
                term,
                rep_st,
                Some(elem_local_name),
                builder,
            )?;
            let wire_i64 = match &wire_res {
                DfdlValue::UnsignedInt(u) => Some(*u as i64),
                DfdlValue::UnsignedShort(u) => Some(*u as i64),
                DfdlValue::UnsignedByte(u) => Some(*u as i64),
                DfdlValue::UnsignedLong(u) if *u <= i64::MAX as u64 => Some(*u as i64),
                DfdlValue::Int(i) => Some(*i as i64),
                DfdlValue::Short(s) => Some(*s as i64),
                DfdlValue::Byte(b) => Some(*b as i64),
                DfdlValue::Long(l) => Some(*l),
                _ => None,
            };
            let facets = term.facets();
            let mapped: DFDLResult<DfdlValue> = if let Some(num) = wire_i64 {
                if let Some(rep_num) = facets.filter(|f| !f.rep_values_numeric.is_empty()) {
                    if let Ok(idx) = rep_num
                        .rep_values_numeric
                        .binary_search_by_key(&num, |(n, _)| *n)
                    {
                        if let Some((_, enum_val)) = rep_num.rep_values_numeric.get(idx) {
                            Ok(DfdlValue::String(enum_val.clone()))
                        } else {
                            Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Enumeration representation lookup out of bounds",
                            ))
                        }
                    } else {
                        let mut stack_buf = [0u8; 40];
                        let wire_str = crate::util::format_i64_stack(num, &mut stack_buf);
                        if let Some((enum_str, _)) = rep_num
                            .rep_values
                            .iter()
                            .find(|(_, r)| r.as_str() == wire_str)
                        {
                            Ok(DfdlValue::String(enum_str.clone()))
                        } else {
                            let msg = alloc::format!(
                                "Parse Error: Value '{}' not found in enumeration repValues",
                                num
                            );
                            Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                        }
                    }
                } else {
                    let mut stack_buf = [0u8; 40];
                    let wire_str = crate::util::format_i64_stack(num, &mut stack_buf);
                    if let Some((enum_str, _)) = facets
                        .into_iter()
                        .flat_map(|f| f.rep_values.iter())
                        .find(|(_, r)| r.as_str() == wire_str)
                    {
                        Ok(DfdlValue::String(enum_str.clone()))
                    } else {
                        let msg = alloc::format!(
                            "Parse Error: Value '{}' not found in enumeration repValues",
                            num
                        );
                        Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                    }
                }
            } else {
                let wire_str = match &wire_res {
                    DfdlValue::String(s) => s.as_str(),
                    DfdlValue::Decimal(s) => s.as_str(),
                    _ => "",
                };
                if !wire_str.is_empty() {
                    if let Some((enum_str, _)) = facets
                        .into_iter()
                        .flat_map(|f| f.rep_values.iter())
                        .find(|(_, r)| r.as_str() == wire_str)
                    {
                        Ok(DfdlValue::String(enum_str.clone()))
                    } else {
                        let wire_formatted = alloc::format!("{}", wire_res);
                        if let Some((enum_str, _)) = facets
                            .into_iter()
                            .flat_map(|f| f.rep_values.iter())
                            .find(|(_, r)| r == &wire_formatted)
                        {
                            Ok(DfdlValue::String(enum_str.clone()))
                        } else {
                            let msg = alloc::format!(
                                "Parse Error: Value '{}' not found in enumeration repValues",
                                wire_formatted
                            );
                            Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                        }
                    }
                } else {
                    let wire_formatted = alloc::format!("{}", wire_res);
                    if let Some((enum_str, _)) = facets
                        .into_iter()
                        .flat_map(|f| f.rep_values.iter())
                        .find(|(_, r)| r == &wire_formatted)
                    {
                        Ok(DfdlValue::String(enum_str.clone()))
                    } else {
                        let msg = alloc::format!(
                            "Parse Error: Value '{}' not found in enumeration repValues",
                            wire_formatted
                        );
                        Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                    }
                }
            };
            mapped.map(|v| (v, content_start_bit))
        } else {
            self.parse_simple_value_with_plan(
                term,
                st,
                Some(elem_local_name),
                builder,
            )
        };
        if simple_term.is_some() {
            let _ = self.in_scope_terminators.pop();
            let _ = self.in_scope_delimiters.pop();
        }
        let content_empty_zero = self.reader.position().0 == pre_simple_pos;
        let pou_discriminated = state.is_occurrence_pou
            && self.pou_stack.last().is_some_and(|p| {
                matches!(p.kind, crate::kernel::parser::PouKind::Occurrence { .. })
                    && p.is_discriminated
            });
        let matched_empty_terminator = content_empty_zero
            && matches!(
                evdp,
                EmptyValueDelimiterPolicy::Terminator | EmptyValueDelimiterPolicy::Both
            )
            && simple_term.is_some_and(|t| {
                !Self::is_empty_only_delimiter(t) && self.peek_literal_delimiter(t)
            });
        let stop_allows_es = state.check_stop_value
            && crate::kernel::parser::element::stop_value_allows_es(
                term.extended_framing(self.schema)
                    .and_then(|fe| fe.occurs_stop_value.as_deref()),
            );
        let use_nil_for_default = term
            .occurrence()
            .is_some_and(|occ| occ.use_nil_for_default);
        let eepp = term.framing.empty_element_parse_policy;
        let fixed_val = term.fixed_value();
        let known_to_exist = (!state.is_occurrence_pou && !state.check_stop_value)
            || pou_discriminated
            || state.matched_physical_initiator
            || state.skipped_init_for_evdp_term
            || matched_empty_terminator;
        enum SimpleParsed {
            Value(DfdlValue, usize),
            Nil,
            TreatAsAbsent,
        }
        let parsed_opt = match simple_val_res {
            Ok((v, content_start_bit)) => {
                let normal_zero_len_with_init = content_empty_zero
                    && state.matched_physical_initiator
                    && matches!(
                        evdp,
                        EmptyValueDelimiterPolicy::None | EmptyValueDelimiterPolicy::Terminator
                    );
                let is_empty_rep = content_empty_zero && !normal_zero_len_with_init;
                if is_empty_rep
                    && !stop_allows_es
                    && eepp == EmptyElementParsePolicy::TreatAsAbsent
                    && (matches!(v, DfdlValue::String(ref s) if s.is_empty())
                        || matches!(v, DfdlValue::HexBinary(ref b) if b.is_empty()))
                {
                    if !state.is_occurrence_pou || pou_discriminated {
                        let msg = alloc::format!(
                            "Parse Error: Empty element not allowed in this position for required element '{}'",
                            term.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                    state.used_empty_rep = true;
                    state.treat_as_absent_skipped = true;
                    SimpleParsed::TreatAsAbsent
                } else if is_empty_rep
                    && known_to_exist
                    && term.is_nillable()
                    && use_nil_for_default
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    state.used_empty_rep = true;
                    SimpleParsed::Nil
                } else if is_empty_rep
                    && known_to_exist
                    && (term.default_value().is_some() || fixed_val.is_some())
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    state.used_empty_rep = true;
                    match term.default_value().cloned().or_else(|| fixed_val.cloned()) {
                        Some(def_v) => SimpleParsed::Value(def_v, content_start_bit),
                        None => SimpleParsed::Nil,
                    }
                } else {
                    if is_empty_rep {
                        state.used_empty_rep = true;
                    }
                    SimpleParsed::Value(v, content_start_bit)
                }
            }
            Err(e) => {
                let empty_eligible = !e.is_fatal() && content_empty_zero;
                if empty_eligible
                    && known_to_exist
                    && term.is_nillable()
                    && use_nil_for_default
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    state.used_empty_rep = true;
                    SimpleParsed::Nil
                } else if empty_eligible
                    && known_to_exist
                    && (term.default_value().is_some() || fixed_val.is_some())
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    state.used_empty_rep = true;
                    match term.default_value().cloned().or_else(|| fixed_val.cloned()) {
                        Some(def_v) => SimpleParsed::Value(def_v, pre_simple_pos),
                        None => SimpleParsed::Nil,
                    }
                } else {
                    if e.kind == DFDLErrorKind::Parse
                        && term.framing.length_kind == LengthKind::Delimited
                        && !term.framing.terminator.is_none()
                    {
                        let static_term = self.schema.static_delim_raw(term.framing.terminator);
                        if let Ok(Some(term_str)) = self.eval_sir_string_prop_opt(
                            term,
                            "terminator",
                            static_term,
                            builder,
                            Some(&term.name.local_name),
                        ) {
                            if !term_str.is_empty()
                                && !self.peek_literal_delimiter(&term_str)
                                && self.peek_any_in_scope_delimiter()
                            {
                                let msg = alloc::format!(
                                    "Parse Error: Terminator '{}' not found (stopped at enclosing Separator before '{}'; {})",
                                    term_str,
                                    term.name.local_name,
                                    e
                                );
                                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                            }
                        }
                    }
                    let qname = self.schema.format_element_qname(term, &term.name);
                    let err = if e.kind == DFDLErrorKind::Parse && !e.has_schema_context() {
                        let msg = alloc::format!("{} (Schema context: {})", e.message.as_str(), qname);
                        e.wrap_message(msg).with_schema_context()
                    } else {
                        e
                    };
                    return Err(err);
                }
            }
        };
        match parsed_opt {
            SimpleParsed::Value(value, content_start_bit) => {
                if self.validation_mode != ValidationMode::Off {
                    let vplan = self.require_validation_plan(term.id)?;
                    let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
                    let check_fixed = vplan.has_fixed_constraint;
                    if check_facets || check_fixed {
                        let byte_pos = self.reader.position().0 / 8;
                        if check_facets {
                            let dropped = self.schema.push_facet_validation_errors(
                                term,
                                &value,
                                &term.name,
                                Some(byte_pos),
                                &mut self.validation_errors,
                            );
                            self.validation_errors_dropped =
                                self.validation_errors_dropped.saturating_add(dropped);
                        }
                        if check_fixed
                            && !self.schema.push_fixed_value_validation_error(
                                term,
                                &value,
                                st,
                                &term.name,
                                Some(byte_pos),
                                &mut self.validation_errors,
                            )
                        {
                            self.validation_errors_dropped =
                                self.validation_errors_dropped.saturating_add(1);
                        }
                    }
                }
                let elem_end_bit = self.reader.position().0;
                builder.push_simple_value_with_location(
                    term.name.clone(),
                    value,
                    state.is_hidden,
                    Some((content_start_bit, elem_end_bit.saturating_sub(content_start_bit))),
                )
            }
            SimpleParsed::Nil => {
                let nil_pos = self.reader.position().0;
                builder.push_event_with_hidden(
                    InfosetEvent::StartElement {
                        name: term.name.clone(),
                        is_nil: true,
                    },
                    state.is_hidden,
                )?;
                builder.end_element(&term.name)?;
                builder.set_last_element_location(nil_pos, 0);
                Ok(())
            }
            SimpleParsed::TreatAsAbsent => Ok(()),
        }
    }
}
