//! Element and occurrence parsing logic for the DFDL parser engine.

extern crate alloc;

mod checks;
pub(crate) use crate::kernel::shared::coercion;
mod occurrence;
mod unordered;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

pub(crate) use coercion::{
    coerce_length_expr_value, dfdl_values_logically_equal, parse_typed_literal_token,
    validate_expression_result_coercion,
};
#[cfg(test)]
pub(crate) use coercion::{
    coerce_and_validate_ivc_value, dfdl_simple_type_name, dfdl_value_type_name,
    literal_character_repeat_count,
};
#[cfg(test)]
use checks::validate_string_as_xml;

use super::{ParserEngine, PointOfUncertainty, PouKind, ValidationMode};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlValue, InfosetBuilder};
use crate::schema::ir::{CompiledElement, CompiledTerm};

/// Separator and positional context passed when parsing an element member inside a sequence.
#[derive(Clone, Copy)]
pub(crate) struct SeparatorParseContext<'a> {
    pub(crate) sep_opt: Option<&'a str>,
    pub(crate) sep_pos: crate::schema::ir::SeparatorPosition,
    pub(crate) sep_policy: crate::schema::ir::SeparatorSuppressionPolicy,
    pub(crate) seq_alignment_kind: crate::schema::ir::AlignmentKind,
    pub(crate) seq_bit_order: crate::io::traits::BitOrder,
    pub(crate) total_element_count: usize,
    pub(crate) member_idx: usize,
    pub(crate) is_last_member: bool,
    pub(crate) parent_initiated_content: bool,
}

/// Parameters describing how an enclosing sequence's separator is aligned, decoded, and diagnosed.
pub(super) struct SeparatorMatchSpec<'b> {
    pub(super) sep: &'b str,
    pub(super) pos: crate::schema::ir::SeparatorPosition,
    pub(super) alignment_kind: crate::schema::ir::AlignmentKind,
    pub(super) bit_order: crate::io::traits::BitOrder,
    pub(super) encoding: &'b crate::encoding::EncodingKind,
}

/// Snapshot of parser, infoset, variable map, diagnostic, and delimiter-stack state.
struct OccurrenceCheckpoint {
    reader_cp: crate::io::Checkpoint,
    builder_cp: crate::infoset::InfosetCheckpoint,
    vmap_cp: usize,
    val_err_cp: usize,
    warn_cp: usize,
    bo_cp: crate::io::traits::BitOrder,
    delims_cp: usize,
    terms_cp: usize,
    enc_cp: usize,
}

/// Mutable state threaded through the separated-element occurrence parsing loop.
struct SeparatedLoopState<'b, 'c, 'a> {
    term: &'a CompiledTerm,
    elem: &'c CompiledElement,
    sep_ctx: SeparatorParseContext<'b>,
    is_array: bool,
    is_parsed: bool,
    is_stop_value: bool,
    is_simple_repr: bool,
    has_eof_statements: bool,
    nillable_allows_empty_at_eof: bool,
    min_occurs: usize,
    max_occurs: usize,
    initial_occurrences: usize,
    count: usize,
    found_stop_value: bool,
    slots_processed: usize,
    last_parse_err: Option<DFDLError>,
}

/// Outcome of a single separated-element occurrence parse attempt.
struct SeparatedAttemptOutcome {
    res: DFDLResult<()>,
    is_occurrence_pou: bool,
    elem_consumed_zero: bool,
    sep_consumed: bool,
    matched_stop_value: bool,
    pre_elem_cp: crate::io::Checkpoint,
}

impl<'a> ParserEngine<'a> {
    /// Applies separator mandatory text alignment, checks for longer in-scope enclosing
    /// terminators, matches `spec.sep`, and restores the pre-MTA checkpoint on a zero-width match.
    pub(super) fn match_sequence_separator(
        &mut self,
        spec: SeparatorMatchSpec<'_>,
        builder: &InfosetBuilder,
        elem_ctx: Option<(&CompiledTerm, &CompiledElement)>,
    ) -> DFDLResult<()> {
        if Self::is_empty_only_delimiter(spec.sep) {
            return Ok(());
        }
        let pre_mta_cp = self.reader.checkpoint();
        if spec.alignment_kind == crate::schema::ir::AlignmentKind::Automatic {
            self.align_mandatory_text(spec.encoding)?;
        }
        self.ensure_bit_order(spec.bit_order)?;
        if spec.alignment_kind == crate::schema::ir::AlignmentKind::Manual {
            if let Err(e) = self.check_mandatory_alignment(spec.encoding) {
                if spec
                    .sep
                    .split_whitespace()
                    .any(Self::delim_token_matches_empty)
                {
                    let _ = self.reader.rollback(pre_mta_cp);
                    return Ok(());
                }
                return Err(e);
            }
        }
        if let Some(sep_len) = self.peek_delimiter_match_length(spec.sep) {
            if let Some(enclosing_term) = self.find_longer_in_scope_terminator(sep_len) {
                let pos_str = match spec.pos {
                    crate::schema::ir::SeparatorPosition::Prefix => "prefix",
                    crate::schema::ir::SeparatorPosition::Infix => "infix",
                    crate::schema::ir::SeparatorPosition::Postfix => "postfix",
                };
                let enc_qname = self
                    .schema
                    .find_term_by_path(&builder.current_path())
                    .map(|pt| pt.properties.format_element_qname(&pt.name))
                    .or_else(|| {
                        elem_ctx.map(|(t, el)| t.properties.format_element_qname(&el.name))
                    })
                    .unwrap_or_else(|| alloc::string::String::from("sequence"));
                let msg = alloc::format!(
                    "Parse Error: {} separator: Found enclosing delimiter: '{}' during scan for local delimiter(s): '{}' (Separator '{}' from {}; Delimiter mismatch: in-scope terminator matches longer than separator)",
                    pos_str, enclosing_term, spec.sep, spec.sep, enc_qname
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }
        let post_mta_pos = self.reader.position().0;
        self.match_literal_delimiter(spec.sep).map_err(|e| {
            let Some((_, elem)) = elem_ctx else {
                return e;
            };
            let disp_sep = if spec.sep == "%SP;" { " " } else { spec.sep };
            match spec.pos {
                crate::schema::ir::SeparatorPosition::Prefix
                | crate::schema::ir::SeparatorPosition::Infix => {
                    if self.peek_any_in_scope_delimiter() {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Found delimiter instead of expected separator '{}' for element '{}'",
                                spec.sep, elem.name.local_name
                            ),
                        )
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Separator '{}' not found (elem prefix/infix sep for '{}' failed: {}; Schema context: sequence)",
                                disp_sep, elem.name.local_name, e
                            ),
                        )
                        .with_schema_context()
                    }
                }
                crate::schema::ir::SeparatorPosition::Postfix => DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Separator '{}' not found (elem postfix sep for '{}' failed: {}; Schema context: sequence)",
                        disp_sep, elem.name.local_name, e
                    ),
                )
                .with_schema_context(),
            }
        })?;
        if self.reader.position().0 == post_mta_pos {
            let _ = self.reader.rollback(pre_mta_cp);
        }
        Ok(())
    }

    pub(crate) fn parse_element(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let _ = self.parse_element_with_separators(
            term,
            elem,
            builder,
            SeparatorParseContext {
                sep_opt: None,
                sep_pos: crate::schema::ir::SeparatorPosition::Infix,
                sep_policy: crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty,
                seq_alignment_kind: term.properties.alignment_kind,
                seq_bit_order: self.reader.bit_order(),
                total_element_count: 0,
                member_idx: 0,
                is_last_member: true,
                parent_initiated_content,
            },
        )?;
        Ok(())
    }

    pub(crate) fn parse_element_with_separators(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        sep_ctx: SeparatorParseContext<'_>,
    ) -> DFDLResult<(usize, usize)> {
        let prev_occurs_index = self.current_occurs_index;
        let prev_in_array = self.in_array_context;
        let prev_props = self.current_props;
        self.current_props = Some(&term.properties);
        let res = self.parse_element_with_separators_inner(term, elem, builder, sep_ctx);
        self.current_props = prev_props;
        self.current_occurs_index = prev_occurs_index;
        self.in_array_context = prev_in_array;
        res
    }

    fn parse_element_with_separators_inner(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        sep_ctx: SeparatorParseContext<'_>,
    ) -> DFDLResult<(usize, usize)> {
        use crate::schema::ir::OccursCountKind;
        let is_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1);
        let is_array = elem.max_occurs != Some(1);

        if term.properties.parse_unparse_policy == crate::schema::ir::ParseUnparsePolicy::UnparseOnly
        {
            let msg = alloc::format!(
                "Schema Definition Error: Cannot parse element '{}' without parse support (dfdlx:parseUnparsePolicy is 'unparseOnly')",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        let max_occurs = self.resolve_element_max_occurs(term, elem, builder, is_scalar)?;

        if term.properties.input_value_calc_prop.is_some()
            || !self.schema.term_has_representation(term.id)
        {
            return self.parse_separators_none_element(
                term,
                elem,
                builder,
                max_occurs,
                is_array,
            );
        }

        // Per DFDL v1.0 §16.1.4: When dfdl:occursCountKind is 'parsed', the number of occurrences
        // is determined solely through speculative parsing. There is no reliance on xs:minOccurs
        // to control the parsing loop. minOccurs/maxOccurs are checked as schema validation errors
        // after parsing when validation is enabled.
        let is_parsed =
            term.properties.occurs_count_kind == OccursCountKind::Parsed && !is_scalar;
        let is_stop_value =
            term.properties.occurs_count_kind == OccursCountKind::StopValue && !is_scalar;
        let min_occurs = match term.properties.occurs_count_kind {
            OccursCountKind::Parsed | OccursCountKind::StopValue => usize::from(is_scalar),
            OccursCountKind::Expression | OccursCountKind::Fixed => max_occurs,
            _ => elem.min_occurs,
        };
        let has_eof_statements = term.properties.discriminator.is_some()
            || !term.properties.asserts.is_empty()
            || !term.properties.new_variable_instances_compiled.is_empty();
        // Nillable elements with nilValue containing %ES; or %WSP*; can match zero-length EOF data.
        let nillable_allows_empty_at_eof = elem.is_nillable
            && term.properties.nil_value_str().is_some_and(|nv| {
                nv.split_whitespace()
                    .any(|tok| tok == "%ES;" || tok == "%WSP*;")
            });
        let initial_occurrences = if elem.max_occurs == Some(1) {
            0
        } else {
            let is_hidden = self.in_hidden_group || term.properties.is_hidden;
            builder.count_child_occurrences_qname(&elem.name, is_hidden)
        };
        let mut state = SeparatedLoopState {
            term,
            elem,
            sep_ctx,
            is_array,
            is_parsed,
            is_stop_value,
            is_simple_repr: matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_))
                && term.properties.input_value_calc_prop.is_none(),
            has_eof_statements,
            nillable_allows_empty_at_eof,
            min_occurs,
            max_occurs,
            initial_occurrences,
            count: 0,
            found_stop_value: false,
            slots_processed: 0,
            last_parse_err: None,
        };

        if let Some(res) = self.try_optional_simple_eof_fast_path(&state) {
            return res;
        }
        if !state.is_stop_value
            && elem.min_occurs == 1
            && elem.max_occurs == Some(1)
            && state.max_occurs == 1
            && state.sep_ctx.sep_opt.is_none()
        {
            return self.parse_mandatory_scalar_fast_path(
                term,
                elem,
                builder,
                state.sep_ctx.parent_initiated_content,
            );
        }

        while state.count < state.max_occurs && state.slots_processed < state.max_occurs {
            if self.should_skip_slot_at_eof(&mut state) {
                break;
            }
            if let Some(bound) = self.schema.max_occurs_bounds {
                if !state.is_stop_value
                    && matches!(
                        term.properties.occurs_count_kind,
                        OccursCountKind::Fixed | OccursCountKind::Expression
                    )
                    && state.count >= bound
                {
                    let msg = alloc::format!(
                        "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                        bound,
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
            }
            let cp = self.capture_occurrence_checkpoint(builder);
            let mut attempt = self.try_parse_separated_attempt(&mut state, builder, &cp);
            let res = core::mem::replace(&mut attempt.res, Ok(()));
            let should_continue = match res {
                Ok(()) => self.handle_separated_attempt_ok(&mut state, builder, &cp, &attempt)?,
                Err(e) => self.handle_separated_attempt_err(&mut state, builder, &cp, &attempt, e)?,
            };
            if !should_continue {
                break;
            }
        }

        self.finalize_separated_element(&state)
    }

    fn capture_occurrence_checkpoint(&self, builder: &InfosetBuilder) -> OccurrenceCheckpoint {
        OccurrenceCheckpoint {
            reader_cp: self.reader.checkpoint(),
            builder_cp: builder.checkpoint(),
            vmap_cp: self.checkpoint_variable_map(),
            val_err_cp: self.validation_errors.len(),
            warn_cp: self.warnings.len(),
            bo_cp: self.reader.bit_order(),
            delims_cp: self.in_scope_delimiters.len(),
            terms_cp: self.in_scope_terminators.len(),
            enc_cp: self.enclosing_complex_elements.len(),
        }
    }

    fn rollback_occurrence_state(
        &mut self,
        builder: &mut InfosetBuilder,
        cp: &OccurrenceCheckpoint,
        reader_pos: Option<crate::io::Checkpoint>,
        rollback_vmap: bool,
        reset_bit_order: bool,
    ) -> DFDLResult<()> {
        if let Some(pos) = reader_pos {
            self.reader.rollback(pos)?;
        }
        if reset_bit_order {
            self.reader.set_bit_order(cp.bo_cp);
        }
        builder.rollback(cp.builder_cp);
        if rollback_vmap {
            self.rollback_variable_map(cp.vmap_cp);
        }
        self.validation_errors.truncate(cp.val_err_cp);
        self.warnings.truncate(cp.warn_cp);
        self.in_scope_delimiters.truncate(cp.delims_cp);
        self.in_scope_terminators.truncate(cp.terms_cp);
        self.enclosing_complex_elements.truncate(cp.enc_cp);
        Ok(())
    }

    fn rollback_occurrence_fatal_err(
        &mut self,
        builder: &mut InfosetBuilder,
        cp: &OccurrenceCheckpoint,
    ) {
        self.reader.set_bit_order(cp.bo_cp);
        builder.rollback(cp.builder_cp);
        self.in_scope_delimiters.truncate(cp.delims_cp);
        self.in_scope_terminators.truncate(cp.terms_cp);
        self.enclosing_complex_elements.truncate(cp.enc_cp);
    }

    fn resolve_element_max_occurs(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &InfosetBuilder,
        is_scalar: bool,
    ) -> DFDLResult<usize> {
        use crate::schema::ir::OccursCountKind;
        match term.properties.occurs_count_kind {
            OccursCountKind::Expression if is_scalar => Ok(1),
            OccursCountKind::Expression => {
                let eval_ast_fn = |ast: &crate::expr::ast::ExprAst, this: &mut Self| -> DFDLResult<usize> {
                    let current_path = if ast.needs_full_current_path() {
                        let mut path = builder.current_path();
                        let clean_name = elem
                            .name
                            .local_name
                            .split(':')
                            .next_back()
                            .unwrap_or(&elem.name.local_name);
                        let _ = path.try_push(clean_name);
                        path
                    } else {
                        crate::types::InfosetPath::root()
                    };
                    let val = this.with_expr_context(
                        builder,
                        &current_path,
                        Some(&term.properties),
                        None,
                        |ctx| crate::expr::eval_expr(ast, ctx),
                    )?;
                    if !this.allow_expression_result_coercion {
                        coercion::validate_expression_result_coercion(
                            &val,
                            &crate::infoset::DfdlSimpleType::Integer,
                        )?;
                    }
                    match val {
                        DfdlValue::Int(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::Long(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::UnsignedLong(v) => Ok(v as usize),
                        DfdlValue::UnsignedInt(v) => Ok(v as usize),
                        DfdlValue::UnsignedShort(v) => Ok(v as usize),
                        DfdlValue::UnsignedByte(v) => Ok(v as usize),
                        DfdlValue::Short(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::Byte(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::Decimal(ref s) => {
                            crate::util::parse_non_neg_integral_decimal(s).ok_or_else(|| {
                                DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "occursCount expression must evaluate to a non-negative integer",
                                )
                            })
                        }
                        DfdlValue::String(ref s) => s.trim().parse::<usize>().map_err(|_| {
                            DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "occursCount expression string must be a non-negative integer",
                            )
                        }),
                        _ => Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "occursCount expression must evaluate to a non-negative integer",
                        )),
                    }
                };
                if let Some(ref prop) = term.properties.occurs_count_prop {
                    match prop {
                        crate::schema::ir::DfdlProp::Constant(v) => Ok(*v),
                        crate::schema::ir::DfdlProp::Expression(expr) => {
                            eval_ast_fn(&expr.ast, self)
                        }
                    }
                } else if elem.max_occurs.is_none()
                    || elem.max_occurs > Some(1)
                    || elem.min_occurs == 0
                {
                    Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:occursCount must be specified when occursCountKind is 'expression' on element '{}'",
                            elem.name.local_name
                        ),
                    )
                    .with_element_context())
                } else {
                    Ok(1)
                }
            }
            // Under `occursCountKind="parsed"`, the parser continues looking for occurrences
            // until speculative parsing fails to find another one (DFDL §16.1.3).
            // maxOccurs is only enforced as a validation check when validation is enabled.
            // Strictly scalar elements (minOccurs=1 and maxOccurs=1) occur exactly once.
            OccursCountKind::Parsed | OccursCountKind::StopValue => {
                Ok(if is_scalar { 1 } else { usize::MAX })
            }
            OccursCountKind::Implicit => Ok(elem.max_occurs.unwrap_or(usize::MAX)),
            OccursCountKind::Fixed => {
                if (elem.max_occurs.is_none() || elem.max_occurs > Some(1) || elem.min_occurs == 0)
                    && elem.max_occurs != Some(elem.min_occurs)
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: occursCountKind='fixed' requires minOccurs == maxOccurs and bounded maxOccurs on element '{}'",
                            elem.name.local_name
                        ),
                    )
                    .with_element_context());
                }
                Ok(elem.max_occurs.unwrap_or(1))
            }
        }
    }

    fn parse_separators_none_element(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        max_occurs: usize,
        is_array: bool,
    ) -> DFDLResult<(usize, usize)> {
        use crate::schema::ir::OccursCountKind;
        let target_occurs = match term.properties.occurs_count_kind {
            OccursCountKind::Expression => max_occurs,
            _ if elem.max_occurs == Some(0) => 0,
            _ => elem.min_occurs.max(1),
        };
        let mut count: usize = 0;
        let initial_occurrences = if elem.max_occurs == Some(1) {
            0
        } else {
            let is_hidden = self.in_hidden_group || term.properties.is_hidden;
            builder.count_child_occurrences_qname(&elem.name, is_hidden)
        };
        for _ in 0..target_occurs {
            if is_array {
                self.current_occurs_index =
                    initial_occurrences.saturating_add(count).saturating_add(1);
                self.in_array_context = true;
            }
            let is_occurrence_pou = !matches!(
                term.properties.occurs_count_kind,
                OccursCountKind::Expression | OccursCountKind::Fixed
            ) && count >= elem.min_occurs;
            let cp = self.capture_occurrence_checkpoint(builder);
            if is_occurrence_pou {
                self.pou_stack.push(PointOfUncertainty {
                    kind: PouKind::Occurrence {
                        initiated_content: false,
                    },
                    is_discriminated: false,
                });
            }
            let ivc_res = self
                .evaluate_element_pattern_statements(term, elem, builder)
                .and_then(|()| {
                    let mut unused_stop = false;
                    let mut unused_taa = false;
                    self.parse_single_element_occurrence_with_stop(
                        term,
                        elem,
                        builder,
                        is_occurrence_pou,
                        false,
                        false,
                        false,
                        &mut unused_stop,
                        &mut unused_taa,
                    )
                });
            let discriminated = if is_occurrence_pou {
                self.pou_stack.pop().is_some_and(|p| p.is_discriminated)
            } else {
                false
            };
            match ivc_res {
                Ok(()) => {
                    let empty_opt_complex = is_occurrence_pou
                        && !discriminated
                        && term.properties.input_value_calc_prop.is_none()
                        && matches!(
                            elem.type_ir,
                            crate::schema::ir::CompiledType::Complex(_)
                        )
                        && builder.checkpoint() != cp.builder_cp
                        && builder.last_child_element().is_some_and(|e| {
                            !e.state.is_nil()
                                && e.nil_attribute.is_none()
                                && e.children.is_empty()
                        });
                    if empty_opt_complex {
                        self.rollback_occurrence_state(
                            builder,
                            &cp,
                            Some(cp.reader_cp),
                            true,
                            false,
                        )?;
                        break;
                    }
                    count = count.saturating_add(1);
                }
                Err(e) => {
                    self.rollback_occurrence_state(
                        builder,
                        &cp,
                        Some(cp.reader_cp),
                        true,
                        false,
                    )?;
                    if is_occurrence_pou && !discriminated && !e.is_fatal() {
                        break;
                    }
                    return Err(e);
                }
            }
        }
        if self.validation_mode != crate::kernel::ValidationMode::Off {
            let total_occ = initial_occurrences.saturating_add(count);
            if total_occ < elem.min_occurs {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                    elem.name.local_name, total_occ, elem.min_occurs
                );
                let _ = crate::util::try_push(
                    &mut self.validation_errors,
                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                );
            }
            if let Some(max) = elem.max_occurs {
                if total_occ > max {
                    let msg = alloc::format!(
                        "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                        elem.name.local_name, total_occ, max
                    );
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &msg),
                    );
                }
            }
        }
        Ok((count, count))
    }

    fn slot_requires_sep(&self, state: &SeparatedLoopState<'_, '_, '_>) -> bool {
        state.sep_ctx.sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
            && state.term.properties.occurs_count_kind == crate::schema::ir::OccursCountKind::Implicit
            && state
                .sep_ctx
                .sep_opt
                .is_some_and(|s| !Self::is_empty_only_delimiter(s))
            && match state.sep_ctx.sep_pos {
                crate::schema::ir::SeparatorPosition::Prefix
                | crate::schema::ir::SeparatorPosition::Postfix => true,
                crate::schema::ir::SeparatorPosition::Infix => {
                    state.count > 0
                        || state.slots_processed > 0
                        || state.sep_ctx.member_idx > 0
                        || state.sep_ctx.total_element_count > 0
                }
            }
    }

    fn try_optional_simple_eof_fast_path(
        &mut self,
        state: &SeparatedLoopState<'_, '_, '_>,
    ) -> Option<DFDLResult<(usize, usize)>> {
        // Fast-path: Optional simple represented elements at EOF immediately return 0 occurrences
        // without establishing Points of Uncertainty, checkpointing, or counting children
        // (unless the element declares statements, NVI, or empty-matching nilValues at EOF).
        if state.is_stop_value
            || state.sep_ctx.parent_initiated_content
            || state.min_occurs != 0
            || state.nillable_allows_empty_at_eof
            || !self.reader.is_eof()
        {
            return None;
        }
        if !state.is_simple_repr
            || state.has_eof_statements
            || (state.sep_ctx.sep_opt.is_some()
                && state.sep_ctx.sep_policy
                    == crate::schema::ir::SeparatorSuppressionPolicy::Never)
        {
            return None;
        }
        if self.validation_mode != crate::kernel::ValidationMode::Off && state.elem.min_occurs > 0
        {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs 0 times, less than minOccurs {}",
                state.elem.name.local_name, state.elem.min_occurs
            );
            let _ = crate::util::try_push(
                &mut self.validation_errors,
                DFDLError::new(DFDLErrorKind::Validation, &msg),
            );
        }
        Some(Ok((0, 0)))
    }

    fn parse_mandatory_scalar_fast_path(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<(usize, usize)> {
        // Fast-path: Mandatory scalar element without separators elides all occurrence PoU
        // checkpointing, stack allocations, and rollback bookkeeping.
        let cp = self.capture_occurrence_checkpoint(builder);
        let fast_res: DFDLResult<()> = (|| {
            self.evaluate_element_pattern_statements(term, elem, builder)?;
            let mut unused_stop = false;
            let mut unused_taa = false;
            self.parse_single_element_occurrence_with_stop(
                term,
                elem,
                builder,
                false,
                parent_initiated_content,
                true,
                false,
                &mut unused_stop,
                &mut unused_taa,
            )
        })();
        if let Err(e) = fast_res {
            builder.rollback(cp.builder_cp);
            self.validation_errors.truncate(cp.val_err_cp);
            self.warnings.truncate(cp.warn_cp);
            self.in_scope_delimiters.truncate(cp.delims_cp);
            self.in_scope_terminators.truncate(cp.terms_cp);
            self.enclosing_complex_elements.truncate(cp.enc_cp);
            return Err(e);
        }
        Ok((1, 1))
    }

    fn should_skip_slot_at_eof(&self, state: &mut SeparatedLoopState<'_, '_, '_>) -> bool {
        let ic_has_non_empty_const_init = !state.sep_ctx.parent_initiated_content
            || state
                .term
                .properties
                .initiator_prop
                .as_ref()
                .is_some_and(|p| p.as_constant().is_some_and(|s| !s.trim().is_empty()));
        let skip_at_eof = if !ic_has_non_empty_const_init {
            false
        } else if state.count > 0 {
            true
        } else if state.is_simple_repr
            && (state.has_eof_statements || state.nillable_allows_empty_at_eof)
        {
            false
        } else if state.is_simple_repr || self.schema.term_requires_representation(state.term.id) {
            true
        } else {
            self.schema.term_has_representation(state.term.id)
                && !self.schema.term_has_required_zero_repr_work(state.term.id)
        };
        let at_es_stop_eof = state.is_stop_value
            && !state.found_stop_value
            && self.reader.is_eof()
            && stop_value_allows_es(state.term.properties.occurs_stop_value());
        let slot_requires_sep = self.slot_requires_sep(state);
        if skip_at_eof
            && !at_es_stop_eof
            && state.count >= state.min_occurs
            && self.reader.is_eof()
            && !slot_requires_sep
        {
            if state.sep_ctx.sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
                && state.slots_processed < state.max_occurs
            {
                state.slots_processed = state.slots_processed.saturating_add(1);
            }
            return true;
        }
        false
    }

    fn try_parse_separated_attempt(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_, 'a>,
        builder: &mut InfosetBuilder,
        cp: &OccurrenceCheckpoint,
    ) -> SeparatedAttemptOutcome {
        use crate::schema::ir::OccursCountKind;
        let is_occurrence_pou = !state.is_stop_value && state.count >= state.min_occurs;
        if is_occurrence_pou {
            self.pou_stack.push(PointOfUncertainty {
                kind: PouKind::Occurrence {
                    initiated_content: state.sep_ctx.parent_initiated_content,
                },
                is_discriminated: false,
            });
        }
        let occurrences = state.initial_occurrences.saturating_add(state.count);
        if state.is_array {
            self.current_occurs_index = occurrences.saturating_add(1);
            self.in_array_context = true;
        }

        let mut elem_consumed_zero = false;
        let mut sep_consumed = false;
        let mut matched_stop_value = false;
        let mut pre_elem_cp = cp.reader_cp;
        let res = (|| -> DFDLResult<()> {
            if let Some(sep) = state.sep_ctx.sep_opt {
                if !Self::is_empty_only_delimiter(sep) {
                    if state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                        || (state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Infix
                            && (state.count > 0
                                || state.slots_processed > 0
                                || state.sep_ctx.member_idx > 0
                                || state.sep_ctx.total_element_count > 0))
                    {
                        let d_enc = self.delim_encoding.clone();
                        self.match_sequence_separator(
                            SeparatorMatchSpec {
                                sep,
                                pos: state.sep_ctx.sep_pos,
                                alignment_kind: state.sep_ctx.seq_alignment_kind,
                                bit_order: state.sep_ctx.seq_bit_order,
                                encoding: &d_enc,
                            },
                            builder,
                            Some((state.term, state.elem)),
                        )?;
                        sep_consumed = true;
                    } else if state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Infix
                        && state.sep_ctx.sep_policy
                            == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                        && !state.is_stop_value
                        && !(state.elem.is_nillable
                            && state
                                .term
                                .properties
                                .nil_value_str()
                                .is_some_and(|raw| raw.split_whitespace().any(|tok| tok == "%ES;")))
                        && state.term.properties.occurs_count_kind != OccursCountKind::Expression
                        && state.term.properties.occurs_count_kind != OccursCountKind::Fixed
                        && state.count == 0
                        && state.sep_ctx.total_element_count == 0
                        && state.elem.min_occurs == 0
                    {
                        // Each suppressed leading empty slot consumes one occurrence slot
                        // against maxOccurs so e.g. ',,,a' cannot bypass maxOccurs="1".
                        while !self.reader.is_eof()
                            && state.slots_processed.saturating_add(1) < state.max_occurs
                        {
                            if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                                if sep_len == 0 || self.is_in_scope_terminator_longer(sep_len) {
                                    break;
                                }
                                let _ = self.match_literal_delimiter(sep);
                                state.slots_processed = state.slots_processed.saturating_add(1);
                            } else {
                                break;
                            }
                        }
                    }
                }
            }

            pre_elem_cp = self.reader.checkpoint();
            self.evaluate_element_pattern_statements(state.term, state.elem, builder)?;

            let mut treat_as_absent = false;
            let res = self.parse_single_element_occurrence_with_stop(
                state.term,
                state.elem,
                builder,
                is_occurrence_pou,
                state.sep_ctx.parent_initiated_content,
                true,
                state.is_stop_value,
                &mut matched_stop_value,
                &mut treat_as_absent,
            );
            let post_elem_cp = self.reader.checkpoint();
            if post_elem_cp == pre_elem_cp
                || treat_as_absent
                || (state.is_simple_repr
                    && res.is_ok()
                    && state.term.properties.empty_element_parse_policy
                        == crate::schema::ir::EmptyElementParsePolicy::TreatAsAbsent
                    && builder.checkpoint() != cp.builder_cp
                    && builder.last_child_element().is_some_and(|e| {
                        !e.state.is_nil()
                            && e.nil_attribute.is_none()
                            && e.location.is_none_or(|(_, len)| len == 0)
                            && (matches!(
                                e.state,
                                crate::infoset::state::ElementState::Value(DfdlValue::String(ref s))
                                    if s.is_empty()
                            ) || matches!(
                                e.state,
                                crate::infoset::state::ElementState::Value(DfdlValue::HexBinary(ref b))
                                    if b.is_empty()
                            ))
                    }))
            {
                elem_consumed_zero = true;
            }
            res?;

            if let Some(sep) = state.sep_ctx.sep_opt {
                if state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Postfix
                    && !Self::is_empty_only_delimiter(sep)
                {
                    let d_enc = self.delim_encoding.clone();
                    self.match_sequence_separator(
                        SeparatorMatchSpec {
                            sep,
                            pos: state.sep_ctx.sep_pos,
                            alignment_kind: state.sep_ctx.seq_alignment_kind,
                            bit_order: state.sep_ctx.seq_bit_order,
                            encoding: &d_enc,
                        },
                        builder,
                        Some((state.term, state.elem)),
                    )?;
                }
            }
            Ok(())
        })();

        SeparatedAttemptOutcome {
            res,
            is_occurrence_pou,
            elem_consumed_zero,
            sep_consumed,
            matched_stop_value,
            pre_elem_cp,
        }
    }

    fn handle_separated_attempt_ok(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_, '_>,
        builder: &mut InfosetBuilder,
        cp: &OccurrenceCheckpoint,
        attempt: &SeparatedAttemptOutcome,
    ) -> DFDLResult<bool> {
        use crate::schema::ir::OccursCountKind;
        let is_discriminated = if attempt.is_occurrence_pou {
            self.pou_stack.pop().is_some_and(|p| p.is_discriminated)
        } else {
            false
        };
        if state.is_stop_value && attempt.matched_stop_value {
            self.rollback_occurrence_state(builder, cp, None, true, false)?;
            state.found_stop_value = true;
            return Ok(false);
        }
        let last_elem = if builder.checkpoint() != cp.builder_cp {
            builder.last_child_element()
        } else {
            None
        };
        let last_is_nilled = last_elem.is_some_and(|e| e.state.is_nil() || e.nil_attribute.is_some());
        let new_reader_cp = self.reader.checkpoint();
        let has_next_sep = state.sep_ctx.sep_opt.is_some_and(|sep| {
            !Self::is_empty_only_delimiter(sep)
                && self.peek_delimiter_match_length(sep).is_some_and(|len| len > 0)
        });
        if !state.is_stop_value
            && attempt.elem_consumed_zero
            && !last_is_nilled
            && state.count >= state.min_occurs
            && state.sep_ctx.sep_policy
                == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
            && (attempt.sep_consumed
                || state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Postfix)
            && (self.reader.is_eof()
                || state
                    .sep_ctx
                    .sep_opt
                    .is_some_and(|sep| self.peek_only_separators_to_group_end(sep)))
        {
            self.rollback_occurrence_fatal_err(builder, cp);
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
            ));
        }
        if !state.is_stop_value
            && state.is_simple_repr
            && attempt.elem_consumed_zero
            && !last_is_nilled
            && state.term.properties.empty_element_parse_policy
                == crate::schema::ir::EmptyElementParsePolicy::TreatAsAbsent
        {
            if state.count < state.min_occurs {
                self.rollback_occurrence_fatal_err(builder, cp);
                let msg = alloc::format!(
                    "Parse Error: Empty element not allowed in this position for required element '{}'",
                    state.elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
            self.rollback_occurrence_state(builder, cp, None, true, false)?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            state.sep_ctx.total_element_count = state.sep_ctx.total_element_count.saturating_add(1);
            return Ok(!(state.elem.max_occurs == Some(1)
                || self.reader.is_eof()
                || (new_reader_cp == cp.reader_cp && !has_next_sep)));
        }
        let last_elem = if builder.checkpoint() != cp.builder_cp {
            builder.last_child_element()
        } else {
            None
        };
        let is_empty_optional_complex = !state.is_simple_repr
            && state.sep_ctx.sep_policy != crate::schema::ir::SeparatorSuppressionPolicy::Never
            && last_elem.is_some_and(|e| {
                e.children.is_empty()
                    && matches!(
                        e.state,
                        crate::infoset::state::ElementState::NoValue
                            | crate::infoset::state::ElementState::Empty
                    )
            });
        if !state.is_stop_value
            && attempt.elem_consumed_zero
            && state.count >= state.min_occurs
            && !is_discriminated
            && (state.is_simple_repr || is_empty_optional_complex)
            && !last_is_nilled
        {
            self.rollback_occurrence_state(builder, cp, None, true, false)?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            state.sep_ctx.total_element_count = state.sep_ctx.total_element_count.saturating_add(1);
            return Ok(!(state.elem.max_occurs == Some(1)
                || self.reader.is_eof()
                || (new_reader_cp == cp.reader_cp && !has_next_sep)));
        }
        if let Some(bound) = self.schema.max_occurs_bounds {
            if state.count >= bound {
                let msg = alloc::format!(
                    "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                    bound,
                    state.elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }
        state.count = state.count.saturating_add(1);
        state.slots_processed = state.slots_processed.saturating_add(1);
        state.sep_ctx.total_element_count = state.sep_ctx.total_element_count.saturating_add(1);
        if (state.is_stop_value && new_reader_cp == cp.reader_cp && !has_next_sep)
            || (!state.is_stop_value
                && (state.elem.max_occurs.is_none()
                    || state.term.properties.occurs_count_kind == OccursCountKind::Parsed
                    || state.term.properties.occurs_count_kind == OccursCountKind::Implicit)
                && state.count >= state.min_occurs
                && (self.reader.is_eof() || (new_reader_cp == cp.reader_cp && !has_next_sep)))
        {
            return Ok(false);
        }
        Ok(true)
    }
    fn handle_separated_attempt_err(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_, '_>,
        builder: &mut InfosetBuilder,
        cp: &OccurrenceCheckpoint,
        attempt: &SeparatedAttemptOutcome,
        e: DFDLError,
    ) -> DFDLResult<bool> {
        use crate::schema::ir::OccursCountKind;
        let is_discriminated = if attempt.is_occurrence_pou {
            self.pou_stack.pop().is_some_and(|p| p.is_discriminated)
        } else {
            false
        };
        if e.is_fatal() {
            return Err(e);
        }
        if is_discriminated {
            self.rollback_occurrence_state(builder, cp, Some(cp.reader_cp), true, true)?;
            let qname = state.term.properties.format_element_qname(&state.elem.name);
            let msg = alloc::format!("Parse Error: Failed to populate {}: {}", qname, e);
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg).with_populate_context());
        }
        if state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Prefix
            && attempt.sep_consumed
            && attempt.elem_consumed_zero
            && state.count >= state.min_occurs
        {
            let is_trailing = self.reader.is_eof()
                || state
                    .sep_ctx
                    .sep_opt
                    .is_some_and(|sep| self.peek_only_separators_to_group_end(sep));
            if state.sep_ctx.sep_policy
                == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                && is_trailing
            {
                self.rollback_occurrence_fatal_err(builder, cp);
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
                ));
            }
            if state.sep_ctx.sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never {
                self.rollback_occurrence_state(
                    builder,
                    cp,
                    Some(attempt.pre_elem_cp),
                    true,
                    true,
                )?;
                state.slots_processed = state.slots_processed.saturating_add(1);
                return Ok(true);
            }
            let continue_prefix_interior = !is_trailing
                && state.sep_ctx.sep_policy
                    != crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                && state.term.properties.occurs_count_kind == OccursCountKind::Implicit
                && state
                    .elem
                    .max_occurs
                    .is_some_and(|m| state.slots_processed.saturating_add(1) < m);
            if continue_prefix_interior {
                self.rollback_occurrence_state(
                    builder,
                    cp,
                    Some(attempt.pre_elem_cp),
                    true,
                    true,
                )?;
                state.slots_processed = state.slots_processed.saturating_add(1);
                return Ok(true);
            }
            let pos = if is_trailing
                || state.sep_ctx.sep_policy
                    == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
            {
                cp.reader_cp
            } else {
                state.slots_processed = state.slots_processed.saturating_add(1);
                attempt.pre_elem_cp
            };
            self.rollback_occurrence_state(builder, cp, Some(pos), true, true)?;
            return Ok(false);
        }

        if !state.is_stop_value
            && attempt.elem_consumed_zero
            && state.count >= state.min_occurs
            && state.elem.max_occurs != Some(1)
            && state.sep_ctx.sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
        {
            let has_more_sep = state.sep_ctx.sep_opt.is_some_and(|sep| {
                !Self::is_empty_only_delimiter(sep)
                    && self.peek_delimiter_match_length(sep).is_some_and(|l| l > 0)
            });
            if state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Infix {
                if attempt.sep_consumed || has_more_sep {
                    self.rollback_occurrence_state(
                        builder,
                        cp,
                        Some(attempt.pre_elem_cp),
                        true,
                        true,
                    )?;
                    state.slots_processed = state.slots_processed.saturating_add(1);
                    return Ok(true);
                }
            } else if let Some(sep) = state.sep_ctx.sep_opt {
                if has_more_sep {
                    self.rollback_occurrence_state(builder, cp, None, true, false)?;
                    state.slots_processed = state.slots_processed.saturating_add(1);
                    let _ = self.match_literal_delimiter(sep);
                    return Ok(true);
                }
            }
            if (attempt.sep_consumed || state.slots_processed > 0) && self.reader.is_eof() {
                self.rollback_occurrence_state(builder, cp, None, true, false)?;
                state.slots_processed = state.slots_processed.saturating_add(1);
                return Ok(false);
            }
        }

        let leading_infix_empty = !attempt.sep_consumed
            && state.sep_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Infix
            && state.sep_ctx.member_idx == 0
            && state.slots_processed == 0
            && state.sep_ctx.total_element_count == 0
            && attempt.elem_consumed_zero
            && state.sep_ctx.sep_opt.is_some_and(|sep| {
                !Self::is_empty_only_delimiter(sep)
                    && self.peek_delimiter_match_length(sep).is_some_and(|l| l > 0)
            });
        if !state.is_stop_value
            && (attempt.sep_consumed || leading_infix_empty)
            && state.count >= state.min_occurs
        {
            let is_trailing = self.reader.is_eof()
                || state
                    .sep_ctx
                    .sep_opt
                    .is_some_and(|sep| self.peek_only_separators_to_group_end(sep));
            if state.sep_ctx.sep_policy
                == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                && is_trailing
            {
                self.rollback_occurrence_fatal_err(builder, cp);
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
                ));
            }

            if leading_infix_empty
                && state.sep_ctx.sep_policy
                    == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                && !state.sep_ctx.is_last_member
                && state.elem.max_occurs == Some(1)
                && state.count == 0
            {
                self.rollback_occurrence_state(
                    builder,
                    cp,
                    Some(attempt.pre_elem_cp),
                    true,
                    true,
                )?;
                if let Some(sep) = state.sep_ctx.sep_opt {
                    let _ = self.match_literal_delimiter(sep);
                }
                return Ok(false);
            }

            let can_skip_interior_empty = attempt.elem_consumed_zero
                && state.sep_ctx.sep_opt.is_some_and(|sep| {
                    !Self::is_empty_only_delimiter(sep)
                        && self.peek_delimiter_match_length(sep).is_some_and(|l| l > 0)
                })
                && ((state.term.properties.occurs_count_kind == OccursCountKind::Implicit
                    && state
                        .elem
                        .max_occurs
                        .is_some_and(|m| state.slots_processed < m))
                    || (state.sep_ctx.sep_policy
                        == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                        && !is_trailing
                        && (state.is_parsed
                            || (state.term.properties.occurs_count_kind
                                == OccursCountKind::Implicit
                                && state.elem.max_occurs.is_none()))));
            if can_skip_interior_empty {
                self.rollback_occurrence_state(
                    builder,
                    cp,
                    Some(attempt.pre_elem_cp),
                    true,
                    true,
                )?;
                state.slots_processed = state.slots_processed.saturating_add(1);
                return Ok(true);
            }

            let rollback_pos = if state.count == 0
                && (state.sep_ctx.sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
                    || (!is_trailing
                        && matches!(
                            state.sep_ctx.sep_policy,
                            crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                                | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                        ))) {
                state.slots_processed = state.slots_processed.saturating_add(1);
                attempt.pre_elem_cp
            } else {
                cp.reader_cp
            };
            self.rollback_occurrence_state(builder, cp, Some(rollback_pos), true, true)?;
            return Ok(false);
        }

        let rollback_vmap = attempt.is_occurrence_pou || state.is_stop_value;
        self.rollback_occurrence_state(builder, cp, Some(cp.reader_cp), rollback_vmap, false)?;
        if state.is_stop_value {
            if !attempt.sep_consumed
                && (self.reader.is_eof() || self.peek_any_in_scope_delimiter())
            {
                return Ok(false);
            }
            return Err(e);
        }
        if state.count >= state.min_occurs {
            if state.count == 0 && state.elem.min_occurs == 0 && state.elem.max_occurs == Some(1)
            {
                if self.slot_requires_sep(state) && !attempt.sep_consumed {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Missing required separator for optional element with separatorSuppressionPolicy='never'",
                    ));
                }
                if let Some(sep) = state.sep_ctx.sep_opt {
                    if !sep.is_empty()
                        && state.term.properties.occurs_count_kind == OccursCountKind::Implicit
                        && state.sep_ctx.sep_policy
                            == crate::schema::ir::SeparatorSuppressionPolicy::Never
                        && !(state.sep_ctx.is_last_member
                            && state.sep_ctx.sep_pos
                                == crate::schema::ir::SeparatorPosition::Infix)
                        && !self.peek_literal_delimiter(sep)
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Missing required separator for optional element with separatorSuppressionPolicy='never'",
                        ));
                    }
                }
            }
            state.last_parse_err = Some(e);
            Ok(false)
        } else {
            if state.is_array {
                let qname = state.term.properties.format_element_qname(&state.elem.name);
                let occ = state.count.saturating_add(1);
                let msg =
                    alloc::format!("Parse Error: Failed to populate {}[{}]: {}", qname, occ, e);
                return Err(e.wrap_message(msg).with_populate_context());
            }
            Err(e)
        }
    }

    fn finalize_separated_element(
        &mut self,
        state: &SeparatedLoopState<'_, '_, '_>,
    ) -> DFDLResult<(usize, usize)> {
        use crate::schema::ir::OccursCountKind;
        if state.is_stop_value && !state.found_stop_value {
            let msg = alloc::format!(
                "Parse Error: Stop value not found for element '{}' with dfdl:occursCountKind='stopValue'",
                state.elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        if !state.is_parsed
            && !state.is_stop_value
            && state.term.properties.occurs_count_kind != OccursCountKind::Expression
            && state.count < state.elem.min_occurs
        {
            let msg = if let Some(ref cause) = state.last_parse_err {
                alloc::format!(
                    "Parse Error: Array occurrences failed to meet minOccurs constraint (parsed {} < minOccurs {}): {}",
                    state.count, state.elem.min_occurs, cause
                )
            } else {
                alloc::format!(
                    "Parse Error: Array occurrences failed to meet minOccurs constraint (parsed {} < minOccurs {})",
                    state.count, state.elem.min_occurs
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        if matches!(
            state.term.properties.occurs_count_kind,
            OccursCountKind::Parsed | OccursCountKind::Expression | OccursCountKind::StopValue
        ) && self.validation_mode != ValidationMode::Off
        {
            if state.count < state.elem.min_occurs {
                let msg = if let Some(max) = state.elem.max_occurs {
                    alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}')",
                        state.elem.name.local_name, state.count, state.elem.min_occurs, state.count, state.elem.min_occurs, max
                    )
                } else {
                    alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}')",
                        state.elem.name.local_name, state.count, state.elem.min_occurs, state.count, state.elem.min_occurs
                    )
                };
                let _ = crate::util::try_push(
                    &mut self.validation_errors,
                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                );
            }
            if let Some(max) = state.elem.max_occurs {
                if state.count > max {
                    let expected_list = if max == 0 {
                        collect_enclosing_choice_expected_elements(
                            self.schema,
                            state.term.id,
                            &state.elem.name.local_name,
                        )
                    } else {
                        alloc::vec::Vec::new()
                    };
                    let msg = if expected_list.is_empty() {
                        alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, exceeding maxOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}', maxOccurs exceeded)",
                            state.elem.name.local_name, state.count, max, state.count, state.elem.min_occurs, max
                        )
                    } else {
                        alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, exceeding maxOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}', maxOccurs exceeded; expected: {})",
                            state.elem.name.local_name, state.count, max, state.count, state.elem.min_occurs, max, expected_list.join(", ")
                        )
                    };
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &msg),
                    );
                }
            }
        }

        if let Some(sep) = state.sep_ctx.sep_opt {
            if !sep.is_empty()
                && state.sep_ctx.sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
                && state.term.properties.occurs_count_kind == OccursCountKind::Implicit
            {
                let needs_sep = self.slot_requires_sep(state);
                if let Some(max) = state.elem.max_occurs {
                    if (max > 1 || (max == 1 && needs_sep && !Self::is_empty_only_delimiter(sep)))
                        && state.slots_processed < max
                    {
                        let msg = alloc::format!(
                            "Parse Error: All maxOccurs ({}) occurrences are required when separatorSuppressionPolicy is 'never', but only {} occurrences were found",
                            max, state.slots_processed
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                }
            }
        }

        Ok((state.count, state.slots_processed))
    }
}

/// Collects valid choice-alternative element names around `target_id` inside the enclosing complex element.
fn collect_enclosing_choice_expected_elements(
    schema: &crate::schema::ir::CompiledSchema,
    target_id: crate::schema::ir::NodeId,
    self_local: &str,
) -> alloc::vec::Vec<alloc::string::String> {
    use crate::schema::ir::TermKind;

    fn find_parent_group(
        schema: &crate::schema::ir::CompiledSchema,
        child: crate::schema::ir::NodeId,
    ) -> Option<&crate::schema::ir::CompiledTerm> {
        schema.terms.iter().find(|t| match &t.kind {
            TermKind::Sequence(seq) => seq.members.contains(&child),
            TermKind::Choice(ch) => ch.branches.contains(&child),
            TermKind::GroupRef(id) => *id == child,
            TermKind::Element(_) => false,
        })
    }

    fn collect_choice_elements(
        schema: &crate::schema::ir::CompiledSchema,
        node_id: crate::schema::ir::NodeId,
        self_local: &str,
        out: &mut alloc::vec::Vec<alloc::string::String>,
        visited: &mut alloc::vec::Vec<crate::schema::ir::NodeId>,
    ) {
        if visited.contains(&node_id) {
            return;
        }
        visited.push(node_id);
        let Some(term) = schema.get_term(node_id) else {
            return;
        };
        match &term.kind {
            TermKind::Element(el) => {
                if el.max_occurs != Some(0)
                    && el.name.local_name != self_local
                    && !out.iter().any(|n| n == &el.name.local_name)
                {
                    out.push(el.name.local_name.clone());
                }
            }
            TermKind::Sequence(seq) => {
                for &m in &seq.members {
                    collect_choice_elements(schema, m, self_local, out, visited);
                }
            }
            TermKind::Choice(ch) => {
                for &b in &ch.branches {
                    collect_choice_elements(schema, b, self_local, out, visited);
                }
            }
            TermKind::GroupRef(gid) => {
                collect_choice_elements(schema, *gid, self_local, out, visited);
            }
        }
    }

    let mut top_choice: Option<crate::schema::ir::NodeId> = None;
    let mut curr = target_id;
    let mut steps = 0usize;
    while let Some(parent) = find_parent_group(schema, curr) {
        if matches!(parent.kind, TermKind::Choice(_)) {
            top_choice = Some(parent.id);
        }
        curr = parent.id;
        steps = steps.saturating_add(1);
        if steps > schema.terms.len() {
            break;
        }
    }

    let mut out = alloc::vec::Vec::new();
    if let Some(choice_id) = top_choice {
        let mut visited = alloc::vec::Vec::new();
        collect_choice_elements(schema, choice_id, self_local, &mut out, &mut visited);
    }
    out
}

/// Returns `true` when `dfdl:occursStopValue` permits matching an empty value (`%ES;`).
pub(crate) fn stop_value_allows_es(raw_stop_opt: Option<&str>) -> bool {
    let Some(raw_stop) = raw_stop_opt else {
        return false;
    };
    raw_stop.split_whitespace().any(|tok| {
        tok == "%ES;" || crate::expr::properties::decode_dfdl_character_entities(tok).is_empty()
    })
}

/// Checks whether a parsed infoset element matches any whitespace-separated token in
/// `dfdl:occursStopValue` by typed logical value per DFDL v1.0 §16.1.5.
pub(crate) fn stop_value_matches(
    raw_stop: &str,
    elem: &crate::infoset::tree::InfosetElement,
    type_ir: &crate::schema::ir::CompiledType,
    props: &crate::schema::ir::ResolvedProperties,
) -> bool {
    let simple_ty = match type_ir {
        crate::schema::ir::CompiledType::Simple(st) => Some(*st),
        crate::schema::ir::CompiledType::Complex(_) => None,
    };
    for tok in raw_stop.split_whitespace() {
        let is_es = tok == "%ES;";
        let decoded = if is_es {
            alloc::string::String::new()
        } else {
            crate::expr::properties::decode_dfdl_character_entities(tok)
        };
        match &elem.state {
            crate::infoset::state::ElementState::Empty => {
                if is_es || decoded.is_empty() {
                    return true;
                }
            }
            crate::infoset::state::ElementState::Value(val) => {
                if let Some(st) = simple_ty {
                    if let Some(tok_val) = parse_typed_literal_token(&decoded, st, props) {
                        if dfdl_values_logically_equal(val, &tok_val, st, props.ignore_case) {
                            return true;
                        }
                        continue;
                    }
                    if st != crate::infoset::DfdlSimpleType::String {
                        continue;
                    }
                }
                let formatted = alloc::format!("{}", val);
                if props.ignore_case {
                    if formatted.eq_ignore_ascii_case(&decoded) {
                        return true;
                    }
                } else if formatted == decoded {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}
