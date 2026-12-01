//! Single element occurrence parsing, nillable handling, framing, and simple/complex dispatch.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::delimiters::split_delimiter_alternatives;
use super::super::{ParserEngine, ValidationMode};
use super::coercion::{coerce_and_validate_ivc_value, validate_expression_result_coercion};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::InfosetEvent;
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::io::traits::ByteSource;
use crate::schema::ir::{CompiledElement, CompiledTerm, Representation};
use crate::util::try_push;

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    pub(crate) fn parse_single_element_occurrence(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        is_occurrence_pou: bool,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let needs_delim_setup = term.properties.representation == Representation::Text
            || term.properties.initiator_prop.is_some()
            || term.properties.terminator_prop.is_some()
            || !self.in_scope_delimiters.is_empty()
            || !self.in_scope_terminators.is_empty();

        let (saved_delim_enc, saved_delim_case) = if needs_delim_setup {
            let enc = if self.delim_encoding != term.properties.encoding {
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
        let res = self.parse_single_element_occurrence_inner(
            term,
            elem,
            builder,
            is_occurrence_pou,
            parent_initiated_content,
        );
        if let Some(enc) = saved_delim_enc {
            self.delim_encoding = enc;
        }
        if let Some(case) = saved_delim_case {
            self.delim_ignore_case = case;
        }
        res
    }

    fn parse_single_element_occurrence_inner(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        is_occurrence_pou: bool,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let is_hidden = term.properties.is_hidden;

        if !term.properties.asserts.is_empty() {
            self.evaluate_pattern_asserts(term, Some(&elem.name.local_name), builder)?;
        }

        if term.properties.discriminator.is_some()
            && term.properties.discriminator_test_kind == crate::schema::ir::TestKind::Pattern
        {
            self.evaluate_discriminator(term, Some(&elem.name.local_name), builder)?;
        }

        let ivc_ast_opt = if let Some(ref ivc_prop) = term.properties.input_value_calc_prop {
            match ivc_prop {
                crate::schema::ir::DfdlProp::Constant(c) => {
                    let trimmed = c.trim();
                    let ast = crate::expr::parse_expr(trimmed).map_err(|e| {
                        if e.kind == DFDLErrorKind::SchemaDefinition {
                            e
                        } else {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!("Schema Definition Error: Invalid expression '{}': Unable to parse expression: {}", trimmed, e),
                            )
                        }
                    })?;
                    Some(alloc::borrow::Cow::Owned(ast))
                }
                crate::schema::ir::DfdlProp::Expression(expr) => {
                    Some(alloc::borrow::Cow::Borrowed(&expr.ast))
                }
            }
        } else {
            None
        };

        if let Some(ast) = ivc_ast_opt {
            let current_path = if ast.needs_full_current_path() {
                let mut path = builder.current_path();
                let _ = path.try_push(&elem.name.local_name);
                path
            } else {
                crate::types::InfosetPath::root()
            };
            let bit_pos = self.reader.position().0;
            let (variable_map, schema, reader) = (
                self.active_variable_map.as_ref().unwrap_or(&self.schema.variable_map),
                self.schema,
                &mut *self.reader,
            );
            let reader_cell = core::cell::RefCell::new(reader);
            let la_fn = |offset: usize, num_bits: usize| -> DFDLResult<u128> {
                reader_cell.borrow_mut().lookahead_bits(offset, num_bits)
            };
            let mut ctx = crate::expr::ExprContext::with_variable_map(
                None,
                &current_path,
                &[],
                Some(variable_map),
            )
            .with_builder(builder)
            .with_occurs_index(self.current_occurs_index)
            .with_current_bit_pos(bit_pos)
            .with_schema(schema)
            .with_namespaces(&term.properties.in_scope_namespaces)
            .with_lookahead(Some(&la_fn))
            .with_enclosing_lengths(&self.enclosing_complex_elements);
            let raw_val = crate::expr::eval_expr(&ast, &mut ctx).map_err(|e| {
                let err_str = alloc::format!("{}", e);
                let with_elem = if err_str.contains(&elem.name.local_name) {
                    err_str
                } else {
                    alloc::format!("{} on element '{}'", err_str, elem.name.local_name)
                };
                if e.kind == DFDLErrorKind::Parse {
                    DFDLError::new(DFDLErrorKind::Parse, &with_elem)
                } else {
                    let msg = alloc::format!("Schema Definition Error: {}", with_elem);
                    DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                }
            })?;
            let value = match &elem.type_ir {
                crate::schema::ir::CompiledType::Simple(st) => {
                    if !self.allow_expression_result_coercion {
                        validate_expression_result_coercion(&raw_val, st)?;
                    }
                    coerce_and_validate_ivc_value(&raw_val, st, &term.properties)?
                }
                _ => raw_val,
            };
            if self.validation_mode != ValidationMode::Off
                && (term.properties.facets.has_facets() || term.properties.string_as_xml)
            {
                term.properties.push_facet_validation_errors(
                    &value,
                    &elem.name,
                    None,
                    &mut self.validation_errors,
                );
            }
            builder.push_event_with_hidden(
                InfosetEvent::SimpleValue {
                    name: elem.name.clone(),
                    value,
                },
                is_hidden,
            )?;
            if !term.properties.set_variables_compiled.is_empty() {
                self.execute_set_variables(term, builder, Some(&elem.name.local_name))?;
            }
            if !term.properties.asserts.is_empty() {
                self.evaluate_asserts(term, Some(&elem.name.local_name), builder)?;
            }
            if term.properties.discriminator.is_some()
                && term.properties.discriminator_test_kind != crate::schema::ir::TestKind::Pattern
            {
                self.evaluate_discriminator(term, Some(&elem.name.local_name), builder)?;
            }
            return Ok(());
        }

        if elem.is_nillable {
            if let Some(nil_raw) = term.properties.nil_value_str() {
                let alternatives = split_delimiter_alternatives(nil_raw);
                let nvdp = term.properties.nil_value_delimiter_policy;
                let expect_initiator = match nvdp {
                    crate::schema::ir::NilValueDelimiterPolicy::Both
                    | crate::schema::ir::NilValueDelimiterPolicy::Initiator => true,
                    crate::schema::ir::NilValueDelimiterPolicy::Terminator
                    | crate::schema::ir::NilValueDelimiterPolicy::None => false,
                };
                let expect_terminator = match nvdp {
                    crate::schema::ir::NilValueDelimiterPolicy::Both
                    | crate::schema::ir::NilValueDelimiterPolicy::Terminator => true,
                    crate::schema::ir::NilValueDelimiterPolicy::Initiator
                    | crate::schema::ir::NilValueDelimiterPolicy::None => false,
                };

                let nil_reader_cp = self.reader.checkpoint();
                let mut nil_matched = false;

                let mut try_nil = || -> DFDLResult<bool> {
                    if expect_initiator {
                        if let Some(ref init_prop) = term.properties.initiator_prop {
                            if !init_prop.as_constant().is_some_and(String::is_empty) {
                                let init = self.evaluate_prop_at(
                                    init_prop,
                                    builder,
                                    Some(&elem.name.local_name),
                                    None,
                                )?;
                                if !init.is_empty() {
                                    self.match_literal_delimiter(&init)?;
                                }
                            }
                        }
                    }

                    if term.properties.representation == crate::schema::ir::Representation::Text {
                        let text_start_cp = self.reader.checkpoint();
                        let mut text_bytes = Vec::new();
                        let is_delimited = matches!(
                            term.properties.length_kind,
                            crate::schema::ir::LengthKind::Delimited
                                | crate::schema::ir::LengthKind::Implicit
                        );
                        if is_delimited {
                            while !self.reader.is_eof() {
                                if let Some(ref term_prop) = term.properties.terminator_prop {
                                    if !term_prop.as_constant().is_some_and(String::is_empty) {
                                        let term_str = self.evaluate_prop_at(
                                            term_prop,
                                            builder,
                                            Some(&elem.name.local_name),
                                            None,
                                        )?;
                                        if !term_str.is_empty() && self.peek_literal_delimiter(&term_str) {
                                            break;
                                        }
                                    }
                                }
                                if self.peek_any_in_scope_delimiter() {
                                    break;
                                }
                                if let Ok(b) = self.reader.read_bits(8) {
                                    try_push(&mut text_bytes, b as u8)?;
                                } else {
                                    break;
                                }
                            }
                        } else if let Some(len) = self.evaluate_length_property(
                            &term.properties,
                            Some(&elem.name.local_name),
                            builder,
                        )? {
                            let byte_len = match term.properties.length_units {
                                crate::schema::ir::LengthUnits::Bits => len.saturating_add(7) / 8,
                                _ => len,
                            };
                            for _ in 0..byte_len {
                                if let Ok(b) = self.reader.read_bits(8) {
                                    try_push(&mut text_bytes, b as u8)?;
                                } else {
                                    break;
                                }
                            }
                        }

                        if let Ok(raw_str) = crate::encoding::decode_text_bytes(&text_bytes, &term.properties.encoding) {
                            let pad_char_str = if let crate::schema::ir::CompiledType::Simple(st) = elem.type_ir {
                                if st.is_numeric() {
                                    term.properties
                                        .text_number_pad_character()
                                        .unwrap_or(&term.properties.text_pad_char)
                                } else if matches!(
                                    st,
                                    DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
                                ) {
                                    term.properties
                                        .text_calendar_pad_character()
                                        .unwrap_or(&term.properties.text_pad_char)
                                } else if st == DfdlSimpleType::Boolean {
                                    term.properties
                                        .text_boolean_pad_character()
                                        .unwrap_or(&term.properties.text_pad_char)
                                } else {
                                    &term.properties.text_pad_char
                                }
                            } else {
                                &term.properties.text_pad_char
                            };

                            let eff_nil_trim = match &elem.type_ir {
                                crate::schema::ir::CompiledType::Simple(st) => {
                                    term.properties.effective_trim_kind(*st)
                                }
                                _ => term
                                    .properties
                                    .effective_trim_kind(crate::infoset::DfdlSimpleType::String),
                            };
                            let trimmed_str = match eff_nil_trim {
                                crate::schema::ir::TextTrimKind::None => raw_str.as_str(),
                                crate::schema::ir::TextTrimKind::Head => {
                                    raw_str.trim_start_matches(|c: char| pad_char_str.contains(c))
                                }
                                crate::schema::ir::TextTrimKind::Tail => {
                                    raw_str.trim_end_matches(|c: char| pad_char_str.contains(c))
                                }
                                crate::schema::ir::TextTrimKind::Both
                                | crate::schema::ir::TextTrimKind::PadChar => {
                                    raw_str.trim_matches(|c: char| pad_char_str.contains(c))
                                }
                            };

                            let matches_target = |s: &str, target: &str| -> bool {
                                if term.properties.ignore_case {
                                    s.eq_ignore_ascii_case(target)
                                } else {
                                    s == target
                                }
                            };

                            for alt in &alternatives {
                                let nil_str = self.evaluate_property_str_at(
                                    alt,
                                    builder,
                                    Some(&elem.name.local_name),
                                )?;
                                let is_matched = match alt.as_str() {
                                    "%WSP;" => trimmed_str == " " || trimmed_str == "\t",
                                    "%WSP+;" => {
                                        !trimmed_str.is_empty()
                                            && trimmed_str.chars().all(|c| c == ' ' || c == '\t')
                                    }
                                    "%WSP*;" => {
                                        trimmed_str.chars().all(|c| c == ' ' || c == '\t')
                                    }
                                    "%NL;" => {
                                        matches!(trimmed_str, "\r\n" | "\n" | "\r" | "\u{0085}" | "\u{2028}")
                                    }
                                    "%ES;" => {
                                        if matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
                                            let has_terminator = term.properties.terminator_str().is_some_and(|t| !t.is_empty());
                                            trimmed_str.is_empty()
                                                && ((expect_terminator && has_terminator)
                                                    || self.reader.is_eof()
                                                    || self.peek_any_in_scope_delimiter())
                                        } else {
                                            trimmed_str.is_empty()
                                        }
                                    }
                                    _ if nil_str.is_empty() => {
                                        if matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
                                            let has_terminator = term.properties.terminator_str().is_some_and(|t| !t.is_empty());
                                            trimmed_str.is_empty()
                                                && ((expect_terminator && has_terminator)
                                                    || self.reader.is_eof()
                                                    || self.peek_any_in_scope_delimiter())
                                        } else {
                                            trimmed_str.is_empty()
                                        }
                                    }
                                    _ => {
                                        let unescaped =
                                            crate::expr::properties::decode_dfdl_character_entities(
                                                &nil_str,
                                            );
                                        let is_literal_char = term.properties.nil_kind
                                            == crate::schema::ir::NilKind::LiteralCharacter;
                                        if is_literal_char {
                                            let target = if !unescaped.is_empty() {
                                                &unescaped
                                            } else {
                                                &nil_str
                                            };
                                            !trimmed_str.is_empty()
                                                && trimmed_str.chars().all(|c| {
                                                    let mut buf = [0u8; 4];
                                                    let c_str = c.encode_utf8(&mut buf);
                                                    matches_target(c_str, target)
                                                })
                                        } else {
                                            matches_target(trimmed_str, &nil_str)
                                                || matches_target(trimmed_str, &unescaped)
                                                || (unescaped.trim().is_empty()
                                                    && trimmed_str.is_empty())
                                        }
                                    }
                                };
                                if is_matched {
                                    nil_matched = true;
                                    break;
                                }
                            }
                        }

                        if !nil_matched {
                            let _ = self.reader.rollback(text_start_cp);
                        }
                    } else {
                        for alt in &alternatives {
                            let nil_str = self.evaluate_property_str_at(
                                alt,
                                builder,
                                Some(&elem.name.local_name),
                            )?;
                            match term.properties.nil_kind {
                                crate::schema::ir::NilKind::LiteralCharacter => {
                                    if !nil_str.is_empty() {
                                        let explicit_len = self.evaluate_length_property(
                                            &term.properties,
                                            Some(&elem.name.local_name),
                                            builder,
                                        )?;
                                        let rep_count = explicit_len.unwrap_or(1);
                                        let mut expected_nil = String::new();
                                        for _ in 0..rep_count {
                                            expected_nil.push_str(&nil_str);
                                        }
                                        if self.match_literal_delimiter(&expected_nil).is_ok() {
                                            nil_matched = true;
                                            break;
                                        }
                                    }
                                }
                                crate::schema::ir::NilKind::LiteralValue
                                | crate::schema::ir::NilKind::LogicalValue => {
                                    if nil_str.is_empty() || nil_str == "%ES;" {
                                        let mut has_non_empty_term = false;
                                        if let Some(ref term_prop) = term.properties.terminator_prop {
                                            if !term_prop.as_constant().is_some_and(String::is_empty) {
                                                let term_eval = self.evaluate_prop_at(
                                                    term_prop,
                                                    builder,
                                                    Some(&elem.name.local_name),
                                                    None,
                                                )?;
                                                if !term_eval.is_empty() && term_eval != "%ES;" {
                                                    has_non_empty_term = true;
                                                    if self.peek_literal_delimiter(&term_eval) {
                                                        nil_matched = true;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        if !has_non_empty_term {
                                            if self.reader.is_eof() {
                                                nil_matched = true;
                                                break;
                                            }
                                            let is_delim = self.in_scope_delimiters.iter().rev().any(|delim| {
                                                !delim.text.is_empty()
                                                    && delim.text != "%ES;"
                                                    && match delim.compiled {
                                                        Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                                                            self.reader,
                                                            &delim.encoding,
                                                            delim.ignore_case,
                                                            compiled,
                                                        )
                                                        .is_some(),
                                                        None => Self::peek_literal_delimiter_bits_on(
                                                            self.reader,
                                                            &delim.encoding,
                                                            delim.ignore_case,
                                                            &delim.text,
                                                        )
                                                        .is_some(),
                                                    }
                                            });
                                            if is_delim {
                                                nil_matched = true;
                                                break;
                                            }
                                        }
                                    } else if self.match_literal_delimiter(&nil_str).is_ok() {
                                        nil_matched = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }

                    if nil_matched && expect_terminator {
                        if let Some(ref term_prop) = term.properties.terminator_prop {
                            if !term_prop.as_constant().is_some_and(String::is_empty) {
                                let term_str = self.evaluate_prop_at(
                                    term_prop,
                                    builder,
                                    Some(&elem.name.local_name),
                                    None,
                                )?;
                                if !term_str.is_empty() {
                                    self.match_literal_delimiter(&term_str).map_err(|e| {
                                        DFDLError::new(
                                            DFDLErrorKind::Parse,
                                            &alloc::format!("Terminator '{}' not found: {}", term_prop.as_str(), e.message),
                                        )
                                    })?;
                                }
                            }
                        }
                    }
                    Ok(nil_matched)
                };

                if try_nil().unwrap_or(false) {
                    builder.push_event_with_hidden(
                        InfosetEvent::StartElement {
                            name: elem.name.clone(),
                            is_nil: true,
                        },
                        is_hidden,
                    )?;
                    builder.end_element(&elem.name)?;
                    if !term.properties.asserts.is_empty() {
                        self.evaluate_asserts(term, Some(&elem.name.local_name), builder)?;
                    }
                    if term.properties.discriminator.is_some()
                        && term.properties.discriminator_test_kind
                            != crate::schema::ir::TestKind::Pattern
                    {
                        self.evaluate_discriminator(term, Some(&elem.name.local_name), builder)?;
                    }
                    return Ok(());
                }
                let _ = self.reader.rollback(nil_reader_cp);
            }
        }

        if term.properties.representation == crate::schema::ir::Representation::Text
            && term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
            && term.properties.rep_type().is_none()
            && term.properties.rep_simple_type().is_none()
        {
            self.align_mandatory_text(&term.properties.encoding)?;
        }

        let evdp = term.properties.empty_value_delimiter_policy;
        let mut skipped_delimiters_for_empty = false;

        if let Some(ref init_prop) = term.properties.initiator_prop {
            if !init_prop.as_constant().is_some_and(String::is_empty) {
                let init = self.evaluate_prop_at(
                    init_prop,
                    builder,
                    Some(&elem.name.local_name),
                    None,
                )?;
                if init_prop.is_expression() {
                    crate::expr::properties::entities::validate_dfdl_property_entities(
                        "initiator",
                        &init,
                    )?;
                }
                if !init.is_empty() {
                    let init_matched = self.peek_literal_delimiter(&init);
                    if init_matched {
                        self.align_mandatory_text(&term.properties.encoding)?;
                        self.match_literal_delimiter(&init)?;
                        self.on_initiator_matched(is_occurrence_pou, parent_initiated_content);
                    } else if (evdp == crate::schema::ir::EmptyValueDelimiterPolicy::None
                        || evdp == crate::schema::ir::EmptyValueDelimiterPolicy::Terminator)
                        && (self.reader.is_eof() || self.peek_any_in_scope_delimiter())
                    {
                        skipped_delimiters_for_empty = true;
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
        }

        let res = match &elem.type_ir {
            crate::schema::ir::CompiledType::Simple(st) => {
                let simple_term = if let Some(ref term_prop) = term.properties.terminator_prop {
                    if term_prop.as_constant().is_some_and(String::is_empty) {
                        None
                    } else {
                        let evaluated = self.evaluate_prop_at(
                            term_prop,
                            builder,
                            Some(&elem.name.local_name),
                            None,
                        )?;
                        if term_prop.is_expression() {
                            crate::expr::properties::entities::validate_dfdl_property_entities(
                                "terminator",
                                &evaluated,
                            )?;
                        }
                        if term_prop.is_expression()
                            && term.properties.length_kind == crate::schema::ir::LengthKind::Delimited
                            && evaluated.split_whitespace().any(|t| t == "%ES;")
                        {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                            ));
                        }
                        if evaluated.is_empty() {
                            None
                        } else {
                            Some(evaluated)
                        }
                    }
                } else {
                    None
                };
                if let Some(ref t) = simple_term {
                    self.push_in_scope_terminator(t.clone(), term.properties.ignore_case, term.properties.encoding.clone());
                    self.push_in_scope_delimiter(t.clone(), term.properties.ignore_case, term.properties.encoding.clone());
                }
                let elem_local_name = elem.name.local_name.as_str();
                let simple_val_res = if (term.properties.rep_type().is_some()
                    || term.properties.rep_simple_type().is_some())
                    && !term.properties.facets.rep_values.is_empty()
                {
                    let rep_st = term.properties.rep_simple_type().unwrap_or(*st);
                    let (wire_res, content_start_bit) = self.parse_simple_value_with_content_start(
                        rep_st,
                        Some(elem_local_name),
                        &term.properties,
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
                    let mapped: DFDLResult<DfdlValue> = if let Some(num) = wire_i64 {
                        if !term.properties.facets.rep_values_numeric.is_empty() {
                            if let Ok(idx) = term
                                .properties
                                .facets
                                .rep_values_numeric
                                .binary_search_by_key(&num, |(n, _)| *n)
                            {
                                if let Some((_, enum_val)) =
                                    term.properties.facets.rep_values_numeric.get(idx)
                                {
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
                                if let Some((enum_str, _)) = term
                                    .properties
                                    .facets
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
                            if let Some((enum_str, _)) = term
                                .properties
                                .facets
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
                        let wire_str = match &wire_res {
                            DfdlValue::String(s) => s.as_str(),
                            DfdlValue::Decimal(s) => s.as_str(),
                            _ => "",
                        };
                        if !wire_str.is_empty() {
                            if let Some((enum_str, _)) = term
                                .properties
                                .facets
                                .rep_values
                                .iter()
                                .find(|(_, r)| r.as_str() == wire_str)
                            {
                                Ok(DfdlValue::String(enum_str.clone()))
                            } else {
                                let wire_formatted = alloc::format!("{}", wire_res);
                                if let Some((enum_str, _)) = term
                                    .properties
                                    .facets
                                    .rep_values
                                    .iter()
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
                            if let Some((enum_str, _)) = term
                                .properties
                                .facets
                                .rep_values
                                .iter()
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
                    self.parse_simple_value_with_content_start(
                        *st,
                        Some(elem_local_name),
                        &term.properties,
                        builder,
                    )
                };
                if simple_term.is_some() {
                    let _ = self.in_scope_terminators.pop();
                    let _ = self.in_scope_delimiters.pop();
                }
                let (value, content_start_bit) = match simple_val_res {
                    Ok(v) => v,
                    Err(e) => {
                        if e.kind == DFDLErrorKind::Parse
                            && term.properties.length_kind == crate::schema::ir::LengthKind::Delimited
                        {
                            if let Some(ref term_prop) = term.properties.terminator_prop {
                                if !term_prop.as_constant().is_some_and(String::is_empty) {
                                    if let Ok(term_str) = self.evaluate_prop_at(
                                        term_prop,
                                        builder,
                                        Some(&elem.name.local_name),
                                        None,
                                    ) {
                                        if !term_str.is_empty()
                                            && !self.peek_literal_delimiter(&term_str)
                                            && self.peek_any_in_scope_delimiter()
                                        {
                                            let msg = alloc::format!(
                                                "Parse Error: Terminator '{}' not found (stopped at enclosing Separator before '{}'; {})",
                                                term_str,
                                                elem.name.local_name,
                                                e
                                            );
                                            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                                        }
                                    }
                                }
                            }
                        }
                        let qname = term.properties.format_element_qname(&elem.name);
                        let err = if e.kind == DFDLErrorKind::Parse
                            && !e.message.as_str().contains("Schema context:")
                        {
                            let msg = alloc::format!("{} (Schema context: {})", e.message.as_str(), qname);
                            DFDLError::new(e.kind, &msg)
                        } else {
                            e
                        };
                        return Err(err);
                    }
                };
                if self.validation_mode != ValidationMode::Off
                    && (term.properties.facets.has_facets() || term.properties.string_as_xml)
                {
                    let byte_pos = self.reader.position().0 / 8;
                    term.properties.push_facet_validation_errors(
                        &value,
                        &elem.name,
                        Some(byte_pos),
                        &mut self.validation_errors,
                    );
                }
                let elem_end_bit = self.reader.position().0;
                builder.push_simple_value_with_location(
                    elem.name.clone(),
                    value,
                    is_hidden,
                    Some((content_start_bit, elem_end_bit.saturating_sub(content_start_bit))),
                )
            }
            crate::schema::ir::CompiledType::Complex(child_id) => {
                let complex_len = self.evaluate_length_property(
                    &term.properties,
                    Some(&elem.name.local_name),
                    builder,
                )?;
                if let Some(l) = complex_len {
                    let _ = try_push(
                        &mut self.enclosing_complex_elements,
                        (
                            elem.name.local_name.clone(),
                            l,
                            term.properties.length_units,
                            term.properties.encoding.clone(),
                        ),
                    );
                }
                let start_bit = self.reader.position().0;
                let expected_bits = match (term.properties.length_kind, complex_len) {
                    (
                        crate::schema::ir::LengthKind::Explicit
                        | crate::schema::ir::LengthKind::Prefixed
                        | crate::schema::ir::LengthKind::Pattern,
                        Some(l),
                    ) => {
                        let bits = match term.properties.length_units {
                            crate::schema::ir::LengthUnits::Bits => l,
                            crate::schema::ir::LengthUnits::Bytes => l.saturating_mul(8),
                            // Per GFD.240 §12.3.7 (page 104):
                            // "When lengthUnits is 'characters':
                            // For variable-width encodings, the representation length is determined
                            // by scanning characters in the specified encoding until the specified
                            // number of characters is reached."
                            crate::schema::ir::LengthUnits::Characters => {
                                if term.properties.encoding == crate::encoding::EncodingKind::Utf8 {
                                    // Scan `l` UTF-8 characters to compute the exact bit width.
                                    let cp = self.reader.checkpoint();
                                    let mut dummy = Vec::new();
                                    let mut ok = true;
                                    for _ in 0..l {
                                        if self.read_utf8_char_bytes(&mut dummy, Some(l)).is_err() {
                                            ok = false;
                                            break;
                                        }
                                    }
                                    let consumed_bits = self.reader.position().0.saturating_sub(start_bit);
                                    let _ = self.reader.rollback(cp);
                                    if !ok {
                                        return Err(DFDLError::new_static(
                                            DFDLErrorKind::Parse,
                                            "Insufficient data for complex element character length",
                                        ));
                                    }
                                    consumed_bits
                                } else if crate::encoding::is_variable_width_encoding(&term.properties.encoding) {
                                    let msg = alloc::format!(
                                        "Runtime Schema Definition Error: Variable width character encoding '{}' with lengthUnits 'characters' is not supported for complex types on element '{}'",
                                        term.properties.encoding,
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                } else {
                                    // For fixed-width encodings, character length = length * character unit bits.
                                    l.saturating_mul(crate::encoding::encoding_unit_bits(&term.properties.encoding))
                                }
                            }
                        };
                        Some(bits)
                    }
                    _ => None,
                };
                builder.push_event_with_hidden(
                    InfosetEvent::StartElement {
                        name: elem.name.clone(),
                        is_nil: false,
                    },
                    is_hidden,
                )?;
                let eval_term = if let Some(ref term_prop) = term.properties.terminator_prop {
                    if term_prop.as_constant().is_some_and(String::is_empty) {
                        None
                    } else {
                        let evaluated = self.evaluate_prop_at(
                            term_prop,
                            builder,
                            Some(&elem.name.local_name),
                            None,
                        )?;
                        if term_prop.is_expression() {
                            crate::expr::properties::entities::validate_dfdl_property_entities(
                                "terminator",
                                &evaluated,
                            )?;
                        }
                        if term_prop.is_expression()
                            && term.properties.length_kind == crate::schema::ir::LengthKind::Delimited
                            && evaluated.split_whitespace().any(|t| t == "%ES;")
                        {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                            ));
                        }
                        if evaluated.is_empty() {
                            None
                        } else {
                            Some(evaluated)
                        }
                    }
                } else {
                    None
                };
                let pushed_complex_term = expected_bits.is_none() && eval_term.is_some();
                if pushed_complex_term {
                    if let Some(ref t) = eval_term {
                        self.push_in_scope_terminator(t.clone(), term.properties.ignore_case, term.properties.encoding.clone());
                        self.push_in_scope_delimiter(t.clone(), term.properties.ignore_case, term.properties.encoding.clone());
                    }
                }
                let prev_bit_limit = self.reader.bit_limit();
                let avail_at_start = self.reader.available_bits();
                if let Some(exp_bits) = expected_bits {
                    let limit = start_bit.saturating_add(exp_bits);
                    self.reader.set_bit_limit(Some(match prev_bit_limit {
                        Some(l) => l.min(limit),
                        None => limit,
                    }));
                }
                if let Some(ref esc) = term.properties.escape_scheme {
                    for raw in [&esc.escape_character, &esc.escape_escape_character]
                        .into_iter()
                        .flatten()
                    {
                        let trimmed = raw
                            .trim()
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix('}'))
                            .map(str::trim)
                            .unwrap_or("");
                        if let Some(var_ref) = trimmed.strip_prefix('$') {
                            if !var_ref.is_empty() && !var_ref.chars().any(char::is_whitespace) {
                                self.variable_map_mut().mark_default_read_if_defined(var_ref);
                            }
                        }
                    }
                }
                let child_res = self.parse_term(*child_id, builder);
                if expected_bits.is_some() {
                    self.reader.set_bit_limit(prev_bit_limit);
                }
                if pushed_complex_term {
                    let _ = self.in_scope_terminators.pop();
                    let _ = self.in_scope_delimiters.pop();
                }
                if complex_len.is_some() {
                    let _ = self.enclosing_complex_elements.pop();
                }
                if child_res.is_ok() {
                    if let Some(exp_bits) = expected_bits {
                        let current_bit = self.reader.position().0;
                        let target_bit = start_bit.saturating_add(exp_bits);
                        if current_bit < target_bit {
                            let to_skip = target_bit.saturating_sub(current_bit);
                            if self.reader.skip_bits(to_skip).is_err() {
                                let avail = self.reader.available_bits();
                                let msg = alloc::format!(
                                    "Parse Error: Insufficient bits in data. Needed {} bit(s) but found only {} available for complex element '{}'",
                                    exp_bits,
                                    current_bit.saturating_sub(start_bit).saturating_add(avail),
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                            }
                        } else if current_bit > target_bit {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Complex element child data exceeded explicit length",
                            ));
                        }
                    }
                    builder.end_element(&elem.name)?;
                    let end_bit = self.reader.position().0;
                    builder.set_last_element_location(start_bit, end_bit.saturating_sub(start_bit));
                }
                child_res.map_err(|e| {
                    let msg_str = alloc::format!("{}", e);
                    let shortage_suffix = match expected_bits {
                        Some(exp_bits)
                            if avail_at_start < exp_bits
                                && !msg_str.to_ascii_lowercase().contains("insufficient") =>
                        {
                            alloc::format!(
                                " (Insufficient bits in data. Needed {} bit(s) but found only {} available)",
                                exp_bits, avail_at_start
                            )
                        }
                        _ => String::new(),
                    };
                    if msg_str.contains("Failed to populate") {
                        if shortage_suffix.is_empty() {
                            e
                        } else {
                            DFDLError::new(e.kind, &alloc::format!("{}{}", msg_str, shortage_suffix))
                        }
                    } else {
                        let qname = term.properties.format_element_qname(&elem.name);
                        DFDLError::new(
                            e.kind,
                            &alloc::format!(
                                "Parse Error: Failed to populate {}: {}{}",
                                qname, msg_str, shortage_suffix
                            ),
                        )
                    }
                })
            }
        };

        if res.is_ok() {
            if let Some(ref term_prop) = term.properties.terminator_prop {
                let skip_term = skipped_delimiters_for_empty
                    || (evdp == crate::schema::ir::EmptyValueDelimiterPolicy::None
                        && (self.reader.is_eof() || self.peek_any_in_scope_delimiter()))
                    || (self.reader.is_eof() && term.properties.document_final_terminator_can_be_missing);
                if !skip_term && !term_prop.as_constant().is_some_and(String::is_empty) {
                    let term_str = self.evaluate_prop_at(
                        term_prop,
                        builder,
                        Some(&elem.name.local_name),
                        None,
                    )?;
                    if !term_str.is_empty() {
                        self.align_mandatory_text(&term.properties.encoding)?;
                        self.match_literal_delimiter(&term_str).map_err(|e| {
                            DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!("Terminator '{}' not found: {}", term_prop.as_str(), e.message),
                            )
                        })?;
                    }
                }
            }
            if !term.properties.set_variables_compiled.is_empty() {
                self.execute_set_variables(term, builder, Some(&elem.name.local_name))?;
            }
            if !term.properties.asserts.is_empty() {
                self.evaluate_asserts(term, Some(&elem.name.local_name), builder)?;
            }
            if term.properties.discriminator.is_some()
                && term.properties.discriminator_test_kind != crate::schema::ir::TestKind::Pattern
            {
                self.evaluate_discriminator(term, Some(&elem.name.local_name), builder)?;
            }
        }
        res
    }
}
