//! Element and occurrence parsing logic for the DFDL parser engine.

extern crate alloc;

mod checks;
mod coercion;
mod occurrence;
mod unordered;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

pub(crate) use coercion::coerce_and_validate_ivc_value;
#[cfg(test)]
pub(crate) use coercion::{
    dfdl_simple_type_name, dfdl_value_type_name, validate_expression_result_coercion,
};
#[cfg(test)]
use checks::validate_string_as_xml;

use super::{ParserEngine, PointOfUncertainty, PouKind, ValidationMode};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlValue, InfosetBuilder};
use crate::io::traits::ByteSource;
use crate::schema::ir::{CompiledElement, CompiledTerm};

/// Separator and positional context passed when parsing an element member inside a sequence.
#[derive(Clone, Copy)]
pub(crate) struct SeparatorParseContext<'a> {
    pub(crate) sep_opt: Option<&'a str>,
    pub(crate) sep_pos: crate::schema::ir::SeparatorPosition,
    pub(crate) sep_policy: crate::schema::ir::SeparatorSuppressionPolicy,
    pub(crate) total_element_count: usize,
    pub(crate) member_idx: usize,
    pub(crate) is_last_member: bool,
    pub(crate) parent_initiated_content: bool,
}

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    pub(crate) fn parse_element(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<()> {
        let parent_choice_initiated = self
            .pou_stack
            .iter()
            .rev()
            .find_map(|p| match p.kind {
                PouKind::Choice { initiated_content } => Some(initiated_content),
                _ => None,
            })
            .unwrap_or(false);
        let _ = self.parse_element_with_separators(
            term,
            elem,
            builder,
            SeparatorParseContext {
                sep_opt: None,
                sep_pos: crate::schema::ir::SeparatorPosition::Infix,
                sep_policy: crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty,
                total_element_count: 0,
                member_idx: 0,
                is_last_member: true,
                parent_initiated_content: parent_choice_initiated,
            },
        )?;
        Ok(())
    }

    pub(crate) fn parse_element_with_separators(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        sep_ctx: SeparatorParseContext<'_>,
    ) -> DFDLResult<usize> {
        let prev_occurs_index = self.current_occurs_index;
        let res = self.parse_element_with_separators_inner(term, elem, builder, sep_ctx);
        self.current_occurs_index = prev_occurs_index;
        res
    }

    fn parse_element_with_separators_inner(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        sep_ctx: SeparatorParseContext<'_>,
    ) -> DFDLResult<usize> {
        let SeparatorParseContext {
            sep_opt,
            sep_pos,
            sep_policy,
            mut total_element_count,
            member_idx,
            is_last_member,
            parent_initiated_content,
        } = sep_ctx;
        use crate::schema::ir::OccursCountKind;
        let is_array = elem.max_occurs != Some(1);

        if term.properties.parse_unparse_policy == crate::schema::ir::ParseUnparsePolicy::UnparseOnly {
            let msg = alloc::format!(
                "Schema Definition Error: Cannot parse element '{}' without parse support (dfdlx:parseUnparsePolicy is 'unparseOnly')",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        let max_occurs = match term.properties.occurs_count_kind {
            OccursCountKind::Expression => {
                let eval_ast_fn = |ast: &crate::expr::ast::ExprAst, this: &mut Self| -> DFDLResult<usize> {
                    if let crate::expr::ast::ExprAst::Path(ref path) = ast {
                        let steps = path.steps();
                        if steps.len() >= 2 && steps.first().is_some_and(|s| s.is_parent()) {
                            let step1 = steps.get(1);
                            if let Some(s1) = step1 {
                                if !s1.is_parent() && !s1.is_self() && s1.predicate_expr.is_none() {
                                    let mut curr = builder.find_sibling_in_parent(s1.local_name());
                                    let mut ok = true;
                                    for step in steps.iter().skip(2) {
                                        if step.is_parent() || step.is_self() || step.predicate_expr.is_some() {
                                            ok = false;
                                            break;
                                        }
                                        if let Some(elem) = curr {
                                            curr = elem.children.iter().rev().find_map(|child| match child {
                                                crate::infoset::tree::InfosetNode::Element(ref c) => {
                                                    let clean = c
                                                        .name
                                                        .local_name
                                                        .split(':')
                                                        .next_back()
                                                        .unwrap_or(&c.name.local_name);
                                                    let target = step.local_name();
                                                    if clean == target || c.name.local_name == target {
                                                        Some(c)
                                                    } else {
                                                        None
                                                    }
                                                }
                                            });
                                        } else {
                                            ok = false;
                                            break;
                                        }
                                    }
                                    if ok {
                                        if let Some(target_elem) = curr {
                                            if let crate::infoset::state::ElementState::Value(ref val) = target_elem.state {
                                                match val {
                                                    DfdlValue::Int(v) if *v >= 0 => return Ok(*v as usize),
                                                    DfdlValue::Long(v) if *v >= 0 => return Ok(*v as usize),
                                                    DfdlValue::UnsignedLong(v) => return Ok(*v as usize),
                                                    DfdlValue::UnsignedInt(v) => return Ok(*v as usize),
                                                    DfdlValue::UnsignedShort(v) => return Ok(*v as usize),
                                                    DfdlValue::UnsignedByte(v) => return Ok(*v as usize),
                                                    DfdlValue::Short(v) if *v >= 0 => return Ok(*v as usize),
                                                    DfdlValue::Byte(v) if *v >= 0 => return Ok(*v as usize),
                                                    DfdlValue::String(ref s) => {
                                                        if let Ok(num) = s.trim().parse::<usize>() {
                                                            return Ok(num);
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let current_path = if ast.needs_full_current_path() {
                        let mut path = builder.current_path();
                        let clean_name = elem
                            .name
                            .local_name
                            .split(':')
                            .next_back()
                            .unwrap_or(&elem.name.local_name);
                        let last_seg = path
                            .last_step()
                            .map(|s| s.local_name());
                        if last_seg != Some(clean_name) {
                            let _ = path.try_push(clean_name);
                        }
                        path
                    } else {
                        crate::types::InfosetPath::root()
                    };
                    let mut ctx = crate::expr::ExprContext::with_variable_map(
                        None,
                        &current_path,
                        &[],
                        Some(this.active_variable_map.as_ref().unwrap_or(&this.schema.variable_map)),
                    )
                    .with_builder(builder)
                    .with_occurs_index(this.current_occurs_index)
                    .with_current_bit_pos(this.reader.position().0)
                    .with_schema(this.schema)
                    .with_namespaces(&term.properties.in_scope_namespaces);
                    let val = crate::expr::eval_expr(ast, &mut ctx)?;
                    match val {
                        DfdlValue::Int(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::Long(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::UnsignedLong(v) => Ok(v as usize),
                        DfdlValue::UnsignedInt(v) => Ok(v as usize),
                        DfdlValue::UnsignedShort(v) => Ok(v as usize),
                        DfdlValue::UnsignedByte(v) => Ok(v as usize),
                        DfdlValue::Short(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::Byte(v) if v >= 0 => Ok(v as usize),
                        DfdlValue::String(ref s) => s.trim().parse::<usize>().map_err(|_| {
                            DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "occursCount expression string must be a non-negative integer",
                            )
                        }),
                        _ => {
                            Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "occursCount expression must evaluate to a non-negative integer",
                            ))
                        }
                    }
                };
                if let Some(ref prop) = term.properties.occurs_count_prop {
                    match prop {
                        crate::schema::ir::DfdlProp::Constant(v) => *v,
                        crate::schema::ir::DfdlProp::Expression(expr) => {
                            eval_ast_fn(&expr.ast, self)?
                        }
                    }
                } else {
                    elem.max_occurs.unwrap_or(1)
                }
            }
            // Under `occursCountKind="parsed"`, the parser continues looking for occurrences
            // until speculative parsing fails to find another one (DFDL §16.1.3).
            // maxOccurs is only enforced as a validation check when validation is enabled.
            // Strictly scalar elements (minOccurs=1 and maxOccurs=1) occur exactly once.
            OccursCountKind::Parsed => {
                if elem.min_occurs == 1 && elem.max_occurs == Some(1) {
                    1
                } else {
                    usize::MAX
                }
            }
            OccursCountKind::Implicit => elem.max_occurs.unwrap_or(usize::MAX),
            OccursCountKind::Fixed | OccursCountKind::StopValue => {
                elem.max_occurs.unwrap_or(usize::MAX)
            }
        };

        if term.properties.input_value_calc_prop.is_some()
            || !self.schema.term_has_representation(term.id)
        {
            let target_occurs = match term.properties.occurs_count_kind {
                OccursCountKind::Expression => max_occurs,
                OccursCountKind::Fixed => elem.min_occurs.max(1),
                _ => {
                    if elem.max_occurs == Some(0) {
                        0
                    } else {
                        elem.min_occurs.max(1)
                    }
                }
            };
            let mut count: usize = 0;
            let initial_occurrences = if elem.max_occurs == Some(1) {
                0
            } else {
                builder.count_child_occurrences(&elem.name.local_name)
            };
            for _ in 0..target_occurs {
                if is_array {
                    self.current_occurs_index =
                        initial_occurrences.saturating_add(count).saturating_add(1);
                }
                let builder_cp = builder.checkpoint();
                let reader_cp = self.reader.checkpoint();
                let vmap_cp = self.checkpoint_variable_map();
                let val_err_cp = self.validation_errors.len();
                match self.parse_single_element_occurrence(term, elem, builder, false, false) {
                    Ok(()) => {
                        count = count.saturating_add(1);
                    }
                    Err(e) => {
                        self.reader.rollback(reader_cp)?;
                        builder.rollback(builder_cp);
                        self.rollback_variable_map(vmap_cp);
                        self.validation_errors.truncate(val_err_cp);
                        if count >= elem.min_occurs && !e.is_fatal() {
                            break;
                        }
                        return Err(e);
                    }
                }
            }
            return Ok(0);
        }

        // Per DFDL v1.0 §16.1.4: When dfdl:occursCountKind is 'parsed', the number of occurrences
        // is determined solely through speculative parsing. There is no reliance on xs:minOccurs
        // to control the parsing loop. minOccurs/maxOccurs are checked as schema validation errors
        // after parsing when validation is enabled.
        let is_parsed = term.properties.occurs_count_kind == OccursCountKind::Parsed
            && !(elem.min_occurs == 1 && elem.max_occurs == Some(1));
        let min_occurs = match term.properties.occurs_count_kind {
            OccursCountKind::Parsed => {
                if elem.min_occurs == 1 && elem.max_occurs == Some(1) {
                    1
                } else {
                    0
                }
            }
            OccursCountKind::Expression | OccursCountKind::Fixed => max_occurs,
            _ => elem.min_occurs,
        };
        // Fast-path: Optional simple represented elements at EOF immediately return 0 occurrences
        // without establishing Points of Uncertainty, checkpointing, or counting children.
        if min_occurs == 0 && self.reader.is_eof() {
            let is_simple_repr = matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_))
                && term.properties.input_value_calc_prop.is_none();
            if is_simple_repr
                && (sep_opt.is_none()
                    || sep_policy != crate::schema::ir::SeparatorSuppressionPolicy::Never)
            {
                return Ok(0);
            }
        }

        let mut count = 0;
        let mut slots_processed: usize = 0;
        let initial_occurrences = if elem.max_occurs == Some(1) {
            0
        } else {
            builder.count_child_occurrences(&elem.name.local_name)
        };

        // Fast-path: Mandatory scalar element without separators elides all occurrence PoU
        // checkpointing, stack allocations, and rollback bookkeeping.
        if elem.min_occurs == 1
            && elem.max_occurs == Some(1)
            && max_occurs == 1
            && sep_opt.is_none()
        {
            // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
            if term.properties.leading_skip > 0 {
                let skip_bits = match term.properties.alignment_units {
                    crate::schema::ir::AlignmentUnits::Bytes => {
                        term.properties.leading_skip.saturating_mul(8)
                    }
                    crate::schema::ir::AlignmentUnits::Bits => term.properties.leading_skip,
                };
                if skip_bits > 0 {
                    let _ = self.reader.read_bits(skip_bits)?;
                }
            }

            let align_bits = match term.properties.alignment_units {
                crate::schema::ir::AlignmentUnits::Bytes => {
                    term.properties.alignment.saturating_mul(8)
                }
                crate::schema::ir::AlignmentUnits::Bits => term.properties.alignment,
            };
            if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
                && align_bits > 1
            {
                let current_pos = self.reader.position().0;
                let rem = current_pos.checked_rem(align_bits).unwrap_or(0);
                if rem > 0 {
                    let skip = align_bits.saturating_sub(rem);
                    let _ = self.reader.read_bits(skip)?;
                }
            }

            // Enforce bitOrder change only on byte boundary (§11.2)
            if term.properties.bit_order != self.reader.bit_order() {
                let current_pos = self.reader.position().0;
                let rem = current_pos % 8;
                if rem != 0 {
                    let bit_in_byte_1based = rem.saturating_add(1);
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                        bit_in_byte_1based
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                self.reader.set_bit_order(term.properties.bit_order);
            }

            if term.properties.empty_element_parse_policy
                == crate::schema::ir::EmptyElementParsePolicy::TreatAsAbsent
            {
                let pre_elem_cp = self.reader.checkpoint();
                self.parse_single_element_occurrence(
                    term,
                    elem,
                    builder,
                    false,
                    parent_initiated_content,
                )?;
                if self.reader.checkpoint() == pre_elem_cp {
                    let msg = alloc::format!(
                        "Parse Error: Empty element not allowed in this position for required element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
            } else {
                self.parse_single_element_occurrence(
                    term,
                    elem,
                    builder,
                    false,
                    parent_initiated_content,
                )?;
            }

            // Right framing: trailingSkip
            if term.properties.trailing_skip > 0 {
                let skip_bits = match term.properties.alignment_units {
                    crate::schema::ir::AlignmentUnits::Bytes => {
                        term.properties.trailing_skip.saturating_mul(8)
                    }
                    crate::schema::ir::AlignmentUnits::Bits => term.properties.trailing_skip,
                };
                if skip_bits > 0 {
                    let _ = self.reader.read_bits(skip_bits)?;
                }
            }

            return Ok(1);
        }

        let mut last_parse_err: Option<DFDLError> = None;
        while count < max_occurs && slots_processed < max_occurs {
            let is_simple_repr = matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_))
                && term.properties.input_value_calc_prop.is_none();
            let skip_at_eof = if count > 0 || is_simple_repr || self.schema.term_requires_representation(term.id) {
                true
            } else {
                self.schema.term_has_representation(term.id)
                    && !self.schema.term_has_required_zero_repr_work(term.id)
            };
            if skip_at_eof && count >= min_occurs && self.reader.is_eof() {
                if sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
                    && slots_processed < max_occurs
                {
                    slots_processed = slots_processed.saturating_add(1);
                }
                break;
            }
            if let Some(bound) = self.schema.max_occurs_bounds {
                if count >= bound {
                    let msg = alloc::format!(
                        "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                        bound,
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
            }
            let reader_cp = self.reader.checkpoint();
            let builder_cp = builder.checkpoint();
            let vmap_cp = self.checkpoint_variable_map();
            let val_err_cp = self.validation_errors.len();
            let bo_cp = self.reader.bit_order();
            let delims_cp = self.in_scope_delimiters.len();
            let terms_cp = self.in_scope_terminators.len();
            let is_occurrence_pou = count >= min_occurs;
            if is_occurrence_pou {
                self.pou_stack.push(PointOfUncertainty {
                    kind: PouKind::Occurrence,
                    is_discriminated: false,
                });
            }
            let occurrences = initial_occurrences.saturating_add(count);
            if is_array {
                self.current_occurs_index = occurrences.saturating_add(1);
            }

            let mut elem_consumed_zero = false;
            let mut sep_consumed = false;
            let mut pre_elem_cp = reader_cp;
            let parse_res = (|| -> DFDLResult<()> {
                if let Some(sep) = sep_opt {
                    if !sep.is_empty() {
                        if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                            || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                                && (count > 0 || member_idx > 0 || total_element_count > 0))
                        {
                            if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                                if let Some(enclosing_term) = self.find_longer_in_scope_terminator(sep_len) {
                                    let pos_str = match sep_pos {
                                        crate::schema::ir::SeparatorPosition::Prefix => "prefix",
                                        crate::schema::ir::SeparatorPosition::Infix => "infix",
                                        crate::schema::ir::SeparatorPosition::Postfix => "postfix",
                                    };
                                    let enc_qname = self
                                        .schema
                                        .find_term_by_path(&builder.current_path())
                                        .map(|pt| pt.properties.format_element_qname(&pt.name))
                                        .unwrap_or_else(|| term.properties.format_element_qname(&elem.name));
                                    let msg = alloc::format!(
                                        "Parse Error: {} separator: Found enclosing delimiter: '{}' during scan for local delimiter(s): '{}' (Separator '{}' from {}; Delimiter mismatch: in-scope terminator matches longer than separator)",
                                        pos_str, enclosing_term, sep, sep, enc_qname
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                                }
                            }
                            self.match_literal_delimiter(sep).map_err(|e| {
                                if self.peek_any_in_scope_delimiter() {
                                    DFDLError::new(
                                        DFDLErrorKind::Parse,
                                        &alloc::format!(
                                            "Parse Error: Found delimiter instead of expected separator '{}' for element '{}'",
                                            sep, elem.name.local_name
                                        ),
                                    )
                                } else {
                                    let disp_sep = if sep == "%SP;" { " " } else { sep };
                                    DFDLError::new(
                                        DFDLErrorKind::Parse,
                                        &alloc::format!(
                                            "Parse Error: Separator '{}' not found (elem prefix/infix sep for '{}' failed: {}; Schema context: sequence)",
                                            disp_sep, elem.name.local_name, e
                                        ),
                                    )
                                }
                            })?;
                            sep_consumed = true;
                        } else if sep_pos == crate::schema::ir::SeparatorPosition::Infix
                            && sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                            && term.properties.occurs_count_kind != OccursCountKind::Expression
                            && term.properties.occurs_count_kind != OccursCountKind::Fixed
                            && count == 0
                            && total_element_count == 0
                            && elem.min_occurs == 0
                        {
                            while !self.reader.is_eof() {
                                if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                                    if sep_len == 0 || self.is_in_scope_terminator_longer(sep_len) {
                                        break;
                                    }
                                    let _ = self.match_literal_delimiter(sep);
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }

                pre_elem_cp = self.reader.checkpoint();

                // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
                if term.properties.leading_skip > 0 {
                    let skip_bits = match term.properties.alignment_units {
                        crate::schema::ir::AlignmentUnits::Bytes => {
                            term.properties.leading_skip.saturating_mul(8)
                        }
                        crate::schema::ir::AlignmentUnits::Bits => term.properties.leading_skip,
                    };
                    if skip_bits > 0 {
                        let _ = self.reader.read_bits(skip_bits)?;
                    }
                }

                let align_bits = match term.properties.alignment_units {
                    crate::schema::ir::AlignmentUnits::Bytes => {
                        term.properties.alignment.saturating_mul(8)
                    }
                    crate::schema::ir::AlignmentUnits::Bits => term.properties.alignment,
                };
                if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
                    && align_bits > 1
                {
                    let current_pos = self.reader.position().0;
                    let rem = current_pos.checked_rem(align_bits).unwrap_or(0);
                    if rem > 0 {
                        let skip = align_bits.saturating_sub(rem);
                        let _ = self.reader.read_bits(skip)?;
                    }
                }

                // Enforce bitOrder change only on byte boundary (§11.2)
                // Left framing (leadingSkip / alignment) precedes bitOrder change per DFDL §11.2.
                if term.properties.bit_order != self.reader.bit_order() {
                    let current_pos = self.reader.position().0;
                    let rem = current_pos % 8;
                    if rem != 0 {
                        let bit_in_byte_1based = rem.saturating_add(1);
                        let msg = alloc::format!(
                            "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                            bit_in_byte_1based
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    self.reader.set_bit_order(term.properties.bit_order);
                }
                let res = self.parse_single_element_occurrence(
                    term,
                    elem,
                    builder,
                    is_occurrence_pou,
                    parent_initiated_content,
                );
                let post_elem_cp = self.reader.checkpoint();
                if post_elem_cp == pre_elem_cp {
                    elem_consumed_zero = true;
                }
                res?;

                // Right framing: trailingSkip
                if term.properties.trailing_skip > 0 {
                    let skip_bits = match term.properties.alignment_units {
                        crate::schema::ir::AlignmentUnits::Bytes => {
                            term.properties.trailing_skip.saturating_mul(8)
                        }
                        crate::schema::ir::AlignmentUnits::Bits => term.properties.trailing_skip,
                    };
                    if skip_bits > 0 {
                        let _ = self.reader.read_bits(skip_bits)?;
                    }
                }

                if let Some(sep) = sep_opt {
                    if sep_pos == crate::schema::ir::SeparatorPosition::Postfix && !sep.is_empty() {
                        if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                            if let Some(enclosing_term) = self.find_longer_in_scope_terminator(sep_len) {
                                let enc_qname = self
                                    .schema
                                    .find_term_by_path(&builder.current_path())
                                    .map(|pt| pt.properties.format_element_qname(&pt.name))
                                    .unwrap_or_else(|| term.properties.format_element_qname(&elem.name));
                                let msg = alloc::format!(
                                    "Parse Error: postfix separator: Found enclosing delimiter: '{}' during scan for local delimiter(s): '{}' (Separator '{}' from {}; Delimiter mismatch: in-scope terminator matches longer than separator)",
                                    enclosing_term, sep, sep, enc_qname
                                );
                                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                            }
                        }
                        self.match_literal_delimiter(sep).map_err(|e| {
                            let disp_sep = if sep == "%SP;" { " " } else { sep };
                            DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Separator '{}' not found (elem postfix sep for '{}' failed: {}; Schema context: sequence)",
                                    disp_sep,
                                    elem.name.local_name,
                                    e
                                ),
                            )
                        })?;
                    }
                }
                Ok(())
            })();

            match parse_res {
                Ok(()) => {
                    if is_occurrence_pou {
                        self.pou_stack.pop();
                    }
                    let new_reader_cp = self.reader.checkpoint();
                    if elem_consumed_zero
                        && term.properties.empty_element_parse_policy
                            == crate::schema::ir::EmptyElementParsePolicy::TreatAsAbsent
                    {
                        if count < min_occurs {
                            let msg = alloc::format!(
                                "Parse Error: Empty element not allowed in this position for required element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                        } else {
                            // Under DFDL v1.0 §16.1, an optional or array element parsing to an empty
                            // representation with emptyElementParsePolicy="treatAsAbsent" is rolled back
                            // and treated as absent without creating an infoset item.
                            // For scalars (maxOccurs == 1), processing terminates immediately.
                            // For arrays (maxOccurs > 1 or unbounded), additional occurrences may follow
                            // separated by delimiters (e.g. under separatorSuppressionPolicy="anyEmpty").
                            builder.rollback(builder_cp);
                            self.rollback_variable_map(vmap_cp);
                            self.validation_errors.truncate(val_err_cp);
                            slots_processed = slots_processed.saturating_add(1);
                            total_element_count = total_element_count.saturating_add(1);
                            let has_next_sep = sep_opt.is_some_and(|sep| self.peek_literal_delimiter(sep));
                            if elem.max_occurs == Some(1)
                                || self.reader.is_eof()
                                || (new_reader_cp == reader_cp && !has_next_sep)
                            {
                                break;
                            } else {
                                continue;
                            }
                        }
                    }
                    if elem_consumed_zero
                        && count >= min_occurs
                        && sep_policy
                            == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                        && (is_last_member
                            || self.reader.is_eof()
                            || sep_opt.is_some_and(|sep| self.peek_only_separators_to_end(sep)))
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
                        ));
                    }
                    // DFDL v1.0 §9.4.2.2 & §16.1: an optional (count >= min_occurs) zero-length
                    // simple represented element without default value or xsi:nil is absent,
                    // as is a zero-length optional complex array element with zero children under
                    // suppressible separator policies.
                    let last_elem = builder.last_child_element();
                    let last_is_nilled = last_elem.is_some_and(|e| {
                        e.state.is_nil() || e.nil_attribute.is_some()
                    });
                    let is_empty_optional_complex = !is_simple_repr
                        && sep_policy != crate::schema::ir::SeparatorSuppressionPolicy::Never
                        && last_elem.is_some_and(|e| {
                            e.children.is_empty()
                                && matches!(
                                    e.state,
                                    crate::infoset::state::ElementState::NoValue
                                        | crate::infoset::state::ElementState::Empty
                                )
                        });
                    if elem_consumed_zero
                        && count >= min_occurs
                        && ((is_simple_repr && elem.default_value.is_none())
                            || is_empty_optional_complex)
                        && !last_is_nilled
                    {
                        builder.rollback(builder_cp);
                        self.rollback_variable_map(vmap_cp);
                        self.validation_errors.truncate(val_err_cp);
                        slots_processed = slots_processed.saturating_add(1);
                        total_element_count = total_element_count.saturating_add(1);
                        let has_next_sep = sep_opt.is_some_and(|sep| self.peek_literal_delimiter(sep));
                        if elem.max_occurs == Some(1)
                            || self.reader.is_eof()
                            || (new_reader_cp == reader_cp && !has_next_sep)
                        {
                            break;
                        } else {
                            continue;
                        }
                    }
                    count = count.saturating_add(1);
                    slots_processed = slots_processed.saturating_add(1);
                    total_element_count = total_element_count.saturating_add(1);
                    let has_next_sep = sep_opt.is_some_and(|sep| self.peek_literal_delimiter(sep));
                    if (elem.max_occurs.is_none()
                        || term.properties.occurs_count_kind == OccursCountKind::Parsed
                        || term.properties.occurs_count_kind == OccursCountKind::Implicit)
                        && count >= min_occurs
                        && (self.reader.is_eof() || (new_reader_cp == reader_cp && !has_next_sep))
                    {
                        break;
                    }
                }
                Err(e) => {
                    let is_discriminated = if is_occurrence_pou {
                        self.pou_stack.pop().map(|p| p.is_discriminated).unwrap_or(false)
                    } else {
                        false
                    };
                    if e.is_fatal() {
                        return Err(e);
                    }
                    if is_discriminated {
                        let qname = term.properties.format_element_qname(&elem.name);
                        let msg = alloc::format!("Parse Error: Failed to populate {}: {}", qname, e);
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                    if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                        && sep_consumed
                        && elem_consumed_zero
                        && count >= min_occurs
                    {
                        let is_trailing = is_last_member
                            || sep_opt.is_some_and(|sep| self.peek_only_separators_to_end(sep));
                        if sep_policy
                            == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                            && is_trailing
                        {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
                            ));
                        }
                        if is_trailing
                            || sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                        {
                            self.reader.rollback(reader_cp)?;
                        } else {
                            self.reader.rollback(pre_elem_cp)?;
                            slots_processed = slots_processed.saturating_add(1);
                        }
                        self.reader.set_bit_order(bo_cp);
                        builder.rollback(builder_cp);
                        self.rollback_variable_map(vmap_cp);
                        self.validation_errors.truncate(val_err_cp);
                        break;
                    }

                    if elem_consumed_zero
                        && count >= min_occurs
                        && elem.max_occurs != Some(1)
                        && sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
                    {
                        if let Some(sep) = sep_opt {
                            if !sep.is_empty() && self.peek_literal_delimiter(sep) {
                                builder.rollback(builder_cp);
                                self.rollback_variable_map(vmap_cp);
                                self.validation_errors.truncate(val_err_cp);
                                slots_processed = slots_processed.saturating_add(1);
                                let _ = self.match_literal_delimiter(sep);
                                continue;
                            }
                        }
                        if (sep_consumed || slots_processed > 0) && self.reader.is_eof() {
                            builder.rollback(builder_cp);
                            self.rollback_variable_map(vmap_cp);
                            self.validation_errors.truncate(val_err_cp);
                            slots_processed = slots_processed.saturating_add(1);
                            break;
                        }
                    }

                    if sep_consumed && count >= min_occurs {
                        let is_trailing = is_last_member
                            || self.reader.is_eof()
                            || sep_opt.is_some_and(|sep| self.peek_only_separators_to_end(sep));
                        if sep_policy
                            == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                            && is_trailing
                        {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
                            ));
                        }

                        if elem_consumed_zero
                            && term.properties.occurs_count_kind == OccursCountKind::Implicit
                            && elem.max_occurs.is_some_and(|m| slots_processed < m)
                            && sep_opt.is_some_and(|sep| self.peek_literal_delimiter(sep))
                        {
                            self.reader.rollback(pre_elem_cp)?;
                            builder.rollback(builder_cp);
                            self.rollback_variable_map(vmap_cp);
                            self.validation_errors.truncate(val_err_cp);
                            self.reader.set_bit_order(bo_cp);
                            slots_processed = slots_processed.saturating_add(1);
                            continue;
                        }

                        if count == 0 {
                            if sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
                                || (!is_trailing
                                    && (sep_policy
                                        == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                                        || sep_policy
                                            == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty))
                            {
                                self.reader.rollback(pre_elem_cp)?;
                            } else {
                                self.reader.rollback(reader_cp)?;
                            }
                            builder.rollback(builder_cp);
                            self.rollback_variable_map(vmap_cp);
                            self.validation_errors.truncate(val_err_cp);
                            self.reader.set_bit_order(bo_cp);
                            self.in_scope_delimiters.truncate(delims_cp);
                            self.in_scope_terminators.truncate(terms_cp);
                            slots_processed = slots_processed.saturating_add(1);
                            break;
                        } else {
                            self.reader.rollback(reader_cp)?;
                            builder.rollback(builder_cp);
                            self.rollback_variable_map(vmap_cp);
                            self.validation_errors.truncate(val_err_cp);
                            self.reader.set_bit_order(bo_cp);
                            self.in_scope_delimiters.truncate(delims_cp);
                            self.in_scope_terminators.truncate(terms_cp);
                            break;
                        }
                    }

                    self.reader.rollback(reader_cp)?;
                    builder.rollback(builder_cp);
                    self.rollback_variable_map(vmap_cp);
                    self.validation_errors.truncate(val_err_cp);
                    self.in_scope_delimiters.truncate(delims_cp);
                    self.in_scope_terminators.truncate(terms_cp);
                    if count >= min_occurs {
                        if count == 0 && elem.min_occurs == 0 && elem.max_occurs == Some(1) {
                            if let Some(sep) = sep_opt {
                                if !sep.is_empty()
                                    && sep_policy
                                        == crate::schema::ir::SeparatorSuppressionPolicy::Never
                                    && !(is_last_member && sep_pos == crate::schema::ir::SeparatorPosition::Infix)
                                    && !self.peek_literal_delimiter(sep)
                                {
                                    return Err(DFDLError::new_static(
                                        DFDLErrorKind::Parse,
                                        "Parse Error: Missing required separator for optional element with separatorSuppressionPolicy='never'",
                                    ));
                                }
                            }
                        }
                        last_parse_err = Some(e);
                        break;
                    } else {
                        if is_array {
                            let qname = term.properties.format_element_qname(&elem.name);
                            let occ = count.saturating_add(1);
                            let msg = alloc::format!("Parse Error: Failed to populate {}[{}]: {}", qname, occ, e);
                            return Err(DFDLError::new(e.kind, &msg));
                        }
                        return Err(e);
                    }
                }
            }
        }

        if !is_parsed && count < elem.min_occurs {
            let msg = if let Some(ref cause) = last_parse_err {
                alloc::format!(
                    "Parse Error: Array occurrences failed to meet minOccurs constraint (parsed {} < minOccurs {}): {}",
                    count, elem.min_occurs, cause
                )
            } else {
                alloc::format!(
                    "Parse Error: Array occurrences failed to meet minOccurs constraint (parsed {} < minOccurs {})",
                    count, elem.min_occurs
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        if matches!(
            term.properties.occurs_count_kind,
            OccursCountKind::Parsed | OccursCountKind::Expression | OccursCountKind::StopValue
        ) && self.validation_mode != ValidationMode::Off
        {
            if count < elem.min_occurs {
                let msg = if let Some(max) = elem.max_occurs {
                    alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}')",
                        elem.name.local_name, count, elem.min_occurs, count, elem.min_occurs, max
                    )
                } else {
                    alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}')",
                        elem.name.local_name, count, elem.min_occurs, count, elem.min_occurs
                    )
                };
                let _ = crate::util::try_push(
                    &mut self.validation_errors,
                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                );
            }
            if let Some(max) = elem.max_occurs {
                if count > max {
                    let expected_list = if max == 0 {
                        collect_enclosing_choice_expected_elements(self.schema, term.id, &elem.name.local_name)
                    } else {
                        alloc::vec::Vec::new()
                    };
                    let msg = if expected_list.is_empty() {
                        alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, exceeding maxOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}', maxOccurs exceeded)",
                            elem.name.local_name, count, max, count, elem.min_occurs, max
                        )
                    } else {
                        alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, exceeding maxOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}', maxOccurs exceeded; expected: {})",
                            elem.name.local_name, count, max, count, elem.min_occurs, max, expected_list.join(", ")
                        )
                    };
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &msg),
                    );
                }
            }
        }

        if let Some(sep) = sep_opt {
            if !sep.is_empty()
                && sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::Never
                && term.properties.occurs_count_kind == OccursCountKind::Implicit
            {
                if let Some(max) = elem.max_occurs {
                    if max > 1 && slots_processed < max {
                        let msg = alloc::format!(
                            "Parse Error: All maxOccurs ({}) occurrences are required when separatorSuppressionPolicy is 'never', but only {} occurrences were found",
                            max, slots_processed
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                }
            }
        }

        Ok(count)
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
