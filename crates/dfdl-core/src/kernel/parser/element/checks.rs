//! Assertions, discriminators, dynamic length evaluation, simple value dispatch, and XML string checking.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::io::traits::{ByteOrder, ByteSource};
use crate::schema::ir::{CompiledTerm, Representation, ResolvedProperties};
use crate::util::try_push;

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    pub(crate) fn evaluate_pattern_asserts(
        &mut self,
        term: &CompiledTerm,
        _elem_name: Option<&str>,
        _builder: &InfosetBuilder,
    ) -> DFDLResult<()> {
        if term.properties.asserts.is_empty() {
            return Ok(());
        }
        for assert_item in &term.properties.asserts {
            if assert_item.test_kind != crate::schema::ir::TestKind::Pattern {
                continue;
            }
            let pat_trimmed = assert_item.test_expr.trim();
            if pat_trimmed == "." || pat_trimmed == "^." {
                if self.reader.is_eof() {
                    let msg = assert_item
                        .message
                        .as_deref()
                        .unwrap_or("unexpected EOF for pattern '.'");
                    if assert_item.failure_type == crate::schema::ir::FailureType::RecoverableError {
                        let vmsg = alloc::format!("Validation Error: Assertion failed: {}", msg);
                        let _ = crate::util::try_push(
                            &mut self.validation_errors,
                            DFDLError::new(DFDLErrorKind::Validation, &vmsg),
                        );
                        continue;
                    }
                    let full_msg = if msg.contains("Assertion failed") {
                        alloc::format!("Parse Error: {}", msg)
                    } else {
                        alloc::format!("Parse Error: Assertion failed: {}", msg)
                    };
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &full_msg));
                }
                continue;
            }

            let sub_byte_bits = crate::encoding::encoding_char_bits(&term.properties.encoding);
            let raw_text_peek = if let Some(cb) = sub_byte_bits {
                let reader_cp = self.reader.checkpoint();
                let mut sub_byte_text = String::new();
                while !self.reader.is_eof() && sub_byte_text.len() < 512 {
                    match self.reader.read_bits(cb) {
                        Ok(code) => sub_byte_text
                            .push(crate::encoding::decode_sub_byte_char(code, &term.properties.encoding)),
                        Err(_) => break,
                    }
                }
                let _ = self.reader.rollback(reader_cp);
                sub_byte_text
            } else {
                let mut stack_buf = [0u8; 256];
                let peek_slice: &[u8] = if let Some(slice) = self.reader.peek_bytes(4096) {
                    slice
                } else {
                    let reader_cp = self.reader.checkpoint();
                    let mut count: usize = 0;
                    for slot in stack_buf.iter_mut() {
                        if self.reader.is_eof() {
                            break;
                        }
                        if let Ok(b) = self.reader.read_bits(8) {
                            *slot = b as u8;
                            count = count.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                    let _ = self.reader.rollback(reader_cp);
                    stack_buf.get(..count).unwrap_or(&[])
                };
                crate::encoding::decode_text_bytes(peek_slice, &term.properties.encoding)
                    .unwrap_or_default()
            };

            let is_true = if let Some(ref re) = assert_item.compiled_regex {
                re.is_match_at_start_with_scratch(&raw_text_peek, &mut self.regex_scratch)
            } else if let Ok(re) = crate::pattern::DfdlRegex::new(pat_trimmed) {
                re.is_match_at_start_with_scratch(&raw_text_peek, &mut self.regex_scratch)
            } else {
                false
            };

            if !is_true {
                let msg = assert_item.message.clone().unwrap_or_else(|| {
                    alloc::format!("for pattern '{}'", assert_item.test_expr)
                });
                if assert_item.failure_type == crate::schema::ir::FailureType::RecoverableError {
                    let vmsg = alloc::format!("Validation Error: Assertion failed: {}", msg);
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &vmsg),
                    );
                    continue;
                }
                let full_msg = if msg.contains("Assertion failed") {
                    if msg.starts_with("Parse Error:") {
                        msg
                    } else {
                        alloc::format!("Parse Error: {}", msg)
                    }
                } else {
                    alloc::format!("Parse Error: Assertion failed: {}", msg)
                };
                return Err(DFDLError::new(DFDLErrorKind::Parse, &full_msg));
            }
        }
        Ok(())
    }

    pub(crate) fn evaluate_discriminator(
        &mut self,
        term: &CompiledTerm,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<()> {
        if let Some(ref disc_expr) = term.properties.discriminator {
            // Pattern discriminators match against the input data stream (reader), not the XML infoset.
            // Only expression discriminators with path navigation require building the active document.
            let dynamic_ast;
            let ast_opt = if term.properties.discriminator_test_kind == crate::schema::ir::TestKind::Expression {
                if let Some(ref a) = term.properties.discriminator_ast {
                    Some(a.as_ref())
                } else if !disc_expr.trim().is_empty() {
                    dynamic_ast = crate::expr::parse_expr(disc_expr)?;
                    Some(&dynamic_ast)
                } else {
                    None
                }
            } else {
                None
            };
            let needs_doc = ast_opt.is_some_and(|a| a.needs_full_current_path());
            let current_path = if needs_doc {
                let mut path = builder.current_path();
                if let Some(name) = elem_name {
                    let clean_name = name.split(':').next_back().unwrap_or(name);
                    let last_seg = path
                        .last_step()
                        .map(|s| s.local_name());
                    if last_seg != Some(clean_name) {
                        let _ = path.try_push(clean_name);
                    }
                }
                path
            } else {
                crate::types::InfosetPath::root()
            };
            let mut ctx = crate::expr::ExprContext::with_variable_map(
                None,
                &current_path,
                &[],
                Some(self.active_variable_map.as_ref().unwrap_or(&self.schema.variable_map)),
            )
            .with_builder(builder)
            .with_occurs_index(self.current_occurs_index)
            .with_current_bit_pos(self.reader.position().0)
            .with_schema(self.schema)
            .with_namespaces(&term.properties.in_scope_namespaces)
            .with_enclosing_lengths(&self.enclosing_complex_elements);

            let mut eval_cause: Option<String> = None;
            let is_true = match term.properties.discriminator_test_kind {
                crate::schema::ir::TestKind::Expression => {
                    if let Some(ast) = ast_opt {
                        match crate::expr::eval_expr(ast, &mut ctx) {
                            Ok(val) => {
                                let b = val.effective_boolean_value();
                                if !b {
                                    let mut paths = Vec::new();
                                    fn collect_paths<'a>(
                                        node: &'a crate::expr::ast::ExprAst,
                                        paths: &mut Vec<&'a crate::types::InfosetPath>,
                                    ) {
                                        match node {
                                            crate::expr::ast::ExprAst::Path(p) => {
                                                if !paths.iter().any(|existing| existing == &p) {
                                                    paths.push(p);
                                                }
                                            }
                                            crate::expr::ast::ExprAst::Unary { expr, .. } => {
                                                collect_paths(expr, paths);
                                            }
                                            crate::expr::ast::ExprAst::Binary { left, right, .. } => {
                                                collect_paths(left, paths);
                                                collect_paths(right, paths);
                                            }
                                            crate::expr::ast::ExprAst::IfThenElse {
                                                cond,
                                                then_expr,
                                                else_expr,
                                            } => {
                                                collect_paths(cond, paths);
                                                collect_paths(then_expr, paths);
                                                collect_paths(else_expr, paths);
                                            }
                                            crate::expr::ast::ExprAst::FnCall { args, .. } => {
                                                for a in args {
                                                    collect_paths(a, paths);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    collect_paths(ast, &mut paths);
                                    let mut path_vals = Vec::new();
                                    for p in paths {
                                        let path_ast = crate::expr::ast::ExprAst::Path(p.clone());
                                        if let Ok(v) = crate::expr::eval_expr(&path_ast, &mut ctx) {
                                            path_vals.push(alloc::format!("{} = {}", p, v));
                                        }
                                    }
                                    if path_vals.is_empty() {
                                        eval_cause = Some(alloc::string::String::from("expression evaluated to false"));
                                    } else {
                                        eval_cause = Some(alloc::format!(
                                            "expression evaluated to false: {}",
                                            path_vals.join(", ")
                                        ));
                                    }
                                }
                                b
                            }
                            Err(e) if e.is_fatal() && !e.message.as_str().contains("does not exist") => {
                                return Err(e);
                            }
                            Err(e) => {
                                eval_cause = Some(alloc::format!("evaluation error: {}", e.message));
                                false
                            }
                        }
                    } else {
                        true
                    }
                }
                crate::schema::ir::TestKind::Pattern => {
                    let disc_trimmed = disc_expr.trim();
                    if disc_trimmed.is_empty() {
                        true
                    } else if disc_trimmed == "." || disc_trimmed == "^." {
                        !self.reader.is_eof()
                    } else {
                        let text_to_match = if let Some(elem) = ctx
                            .find_element_with_context(&current_path, self.current_occurs_index)
                        {
                            match &elem.state {
                                crate::infoset::state::ElementState::Value(v) => match v {
                                    DfdlValue::String(s) => s.clone(),
                                    _ => alloc::format!("{}", v),
                                },
                                _ => String::new(),
                            }
                        } else {
                            String::new()
                        };

                        let mut stack_buf = [0u8; 256];
                        let peek_slice: &[u8] = if let Some(slice) = self.reader.peek_bytes(4096) {
                            slice
                        } else {
                            let reader_cp = self.reader.checkpoint();
                            let mut count: usize = 0;
                            for slot in stack_buf.iter_mut() {
                                if self.reader.is_eof() {
                                    break;
                                }
                                if let Ok(b) = self.reader.read_bits(8) {
                                    *slot = b as u8;
                                    count = count.saturating_add(1);
                                } else {
                                    break;
                                }
                            }
                            let _ = self.reader.rollback(reader_cp);
                            stack_buf.get(..count).unwrap_or(&[])
                        };

                        let raw_text_peek =
                            crate::encoding::decode_text_bytes(peek_slice, &term.properties.encoding)
                                .unwrap_or_default();

                        if let Some(ref re) = term.properties.discriminator_regex {
                            re.is_match_at_start_with_scratch(&raw_text_peek, &mut self.regex_scratch)
                                || (!text_to_match.is_empty()
                                    && re.is_match_at_start_with_scratch(&text_to_match, &mut self.regex_scratch))
                        } else if let Ok(re) = crate::pattern::DfdlRegex::new(disc_trimmed) {
                            re.is_match_at_start_with_scratch(&raw_text_peek, &mut self.regex_scratch)
                                || (!text_to_match.is_empty()
                                    && re.is_match_at_start_with_scratch(&text_to_match, &mut self.regex_scratch))
                        } else {
                            false
                        }
                    }
                }
            };

            if !is_true {
                let raw_msg = if let Some(ref m_str) = term.properties.discriminator_message {
                    let trimmed = m_str.trim();
                    let eval_disc_msg = |c: &mut crate::expr::ExprContext| -> String {
                        if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
                            let inner = trimmed.get(1..trimmed.len().saturating_sub(1)).unwrap_or("").trim();
                            match crate::expr::parse_expr(inner).and_then(|a| crate::expr::eval_expr(&a, c)) {
                                Ok(v) => alloc::format!("{}", v),
                                Err(e) => alloc::format!("Discriminator message expression evaluation failed: {}", e),
                            }
                        } else {
                            crate::expr::eval_property_or_literal(m_str, c)
                        }
                    };
                    let mut full_path = builder.current_path();
                    if let Some(name) = elem_name {
                        let clean_name = name.split(':').next_back().unwrap_or(name);
                        let last_seg = full_path.last_step().map(|s| s.local_name());
                        if last_seg != Some(clean_name) {
                            let _ = full_path.try_push(clean_name);
                        }
                    }
                    let mut msg_ctx = crate::expr::ExprContext::with_variable_map(
                        None,
                        &full_path,
                        &[],
                        Some(self.active_variable_map.as_ref().unwrap_or(&self.schema.variable_map)),
                    )
                    .with_builder(builder)
                    .with_occurs_index(self.current_occurs_index)
                    .with_current_bit_pos(self.reader.position().0)
                    .with_schema(self.schema)
                    .with_namespaces(&term.properties.in_scope_namespaces)
                    .with_enclosing_lengths(&self.enclosing_complex_elements);
                    eval_disc_msg(&mut msg_ctx)
                } else if let Some(ref cause) = eval_cause {
                    alloc::format!("Discriminator failed for '{}' ({})", disc_expr, cause)
                } else {
                    alloc::format!("Discriminator failed for '{}'", disc_expr)
                };
                let full_msg = if raw_msg.contains("Assertion failed") {
                    if raw_msg.starts_with("Parse Error:") {
                        raw_msg
                    } else {
                        alloc::format!("Parse Error: {}", raw_msg)
                    }
                } else {
                    alloc::format!("Parse Error: Assertion failed: {}", raw_msg)
                };
                return Err(DFDLError::new(DFDLErrorKind::Parse, &full_msg));
            } else if let Some(pou) = self.pou_stack.iter_mut().rev().find(|p| !p.is_discriminated) {
                pou.is_discriminated = true;
            }
        }
        Ok(())
    }

    pub(crate) fn evaluate_asserts(
        &mut self,
        term: &CompiledTerm,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<()> {
        if term.properties.asserts.is_empty() {
            return Ok(());
        }
        for assert_item in &term.properties.asserts {
            if assert_item.test_kind == crate::schema::ir::TestKind::Pattern {
                continue;
            }

            let dynamic_ast;
            let ast = match assert_item.test_ast.as_ref() {
                Some(a) => a,
                None => {
                    dynamic_ast = crate::expr::parse_expr(&assert_item.test_expr)?;
                    &dynamic_ast
                }
            };

            let current_path = if ast.needs_full_current_path() {
                let mut path = builder.current_path();
                if let Some(name) = elem_name {
                    let clean_name = name.split(':').next_back().unwrap_or(name);
                    let last_seg = path
                        .last_step()
                        .map(|s| s.local_name());
                    if last_seg != Some(clean_name) {
                        let _ = path.try_push(clean_name);
                    }
                }
                path
            } else {
                crate::types::InfosetPath::root()
            };
            let mut ctx = crate::expr::ExprContext::with_variable_map(
                None,
                &current_path,
                &[],
                Some(self.active_variable_map.as_ref().unwrap_or(&self.schema.variable_map)),
            )
            .with_builder(builder)
            .with_occurs_index(self.current_occurs_index)
            .with_current_bit_pos(self.reader.position().0)
            .with_schema(self.schema)
            .with_namespaces(&term.properties.in_scope_namespaces)
            .with_enclosing_lengths(&self.enclosing_complex_elements);

            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            let is_true = val.effective_boolean_value();

            if !is_true {
                let eval_msg_with_ctx = |m_str: &str, c: &mut crate::expr::ExprContext| -> String {
                    let trimmed = m_str.trim();
                    if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
                        let inner = trimmed.get(1..trimmed.len().saturating_sub(1)).unwrap_or("").trim();
                        match crate::expr::parse_expr(inner).and_then(|a| crate::expr::eval_expr(&a, c)) {
                            Ok(v) => alloc::format!("{}", v),
                            Err(e) => alloc::format!("Assertion message expression evaluation failed: {}", e),
                        }
                    } else {
                        crate::expr::eval_property_or_literal(m_str, c)
                    }
                };
                let msg = if let Some(ref m_str) = assert_item.message {
                    if !ast.needs_full_current_path() {
                        let mut full_path = builder.current_path();
                        if let Some(name) = elem_name {
                            let clean_name = name.split(':').next_back().unwrap_or(name);
                            let last_seg = full_path.last_step().map(|s| s.local_name());
                            if last_seg != Some(clean_name) {
                                let _ = full_path.try_push(clean_name);
                            }
                        }
                        let mut msg_ctx = crate::expr::ExprContext::with_variable_map(
                            None,
                            &full_path,
                            &[],
                            Some(
                                self.active_variable_map
                                    .as_ref()
                                    .unwrap_or(&self.schema.variable_map),
                            ),
                        )
                        .with_builder(builder)
                        .with_occurs_index(self.current_occurs_index)
                        .with_current_bit_pos(self.reader.position().0)
                        .with_schema(self.schema)
                        .with_namespaces(&term.properties.in_scope_namespaces)
                        .with_enclosing_lengths(&self.enclosing_complex_elements);
                        eval_msg_with_ctx(m_str, &mut msg_ctx)
                    } else {
                        eval_msg_with_ctx(m_str, &mut ctx)
                    }
                } else {
                    if let Some(last_elem) = builder.last_child_element() {
                        if let crate::infoset::state::ElementState::Value(ref v) = last_elem.state {
                            alloc::format!("dfdl:assert evaluation failed (Parsed value was: {})", v)
                        } else {
                            alloc::string::String::from("dfdl:assert evaluation failed")
                        }
                    } else {
                        alloc::string::String::from("dfdl:assert evaluation failed")
                    }
                };
                let with_elem = if let Some(name) = elem_name {
                    alloc::format!("Assertion failed for '{}': {}", name, msg)
                } else {
                    alloc::format!("Assertion failed: {}", msg)
                };
                if assert_item.failure_type == crate::schema::ir::FailureType::RecoverableError {
                    let vmsg = alloc::format!("Validation Error: {}", with_elem);
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &vmsg),
                    );
                    continue;
                }
                let full_msg = alloc::format!("Parse Error: {}", with_elem);
                return Err(DFDLError::new(DFDLErrorKind::Parse, &full_msg));
            }
        }
        Ok(())
    }

    pub(crate) fn evaluate_length_property(
        &mut self,
        props: &ResolvedProperties,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<Option<usize>> {
        if props.length_kind == crate::schema::ir::LengthKind::Prefixed {
            let owned_fallback;
            let desc = if let Some(d) = props.prefix_length_type.as_deref() {
                d
            } else {
                owned_fallback = crate::schema::ir::PrefixLengthDescriptor::from_legacy_desc("xs:unsignedShort");
                &owned_fallback
            };

            // DFDL §12.3.4: Chained/nested prefixLengthType descriptors.
            // When present, recursively read the nested prefix length first to determine the length of the current prefix.
            let nested_prefix_len = if let Some(ref nested) = desc.nested {
                let n_is_text = nested.is_text();
                let n_bits = nested.prefix_bits();
                let n_val = if n_is_text {
                    let byte_count = n_bits.div_ceil(8);
                    let mut bvec = Vec::new();
                    for _ in 0..byte_count {
                        let b = self.read_binary_bits(8)? as u8;
                        try_push(&mut bvec, b)?;
                    }
                    let s = crate::encoding::decode_text_bytes(&bvec, self.eff_encoding_ref(props)).unwrap_or_default();
                    s.trim().parse::<usize>().unwrap_or(0)
                } else {
                    self.read_binary_bits(n_bits)? as usize
                };
                Some(n_val)
            } else {
                None
            };

            let is_text = desc.is_text();
            let bits = if let Some(n_val) = nested_prefix_len {
                if desc.length_units == crate::schema::ir::LengthUnits::Bits {
                    n_val
                } else {
                    n_val.saturating_mul(8)
                }
            } else {
                desc.prefix_bits()
            };

            let pad_char = desc.pad_char;
            let len = if is_text {
                if self.reader.available_bits() < bits {
                    return Err(self.reader.insufficient_bits_err(bits));
                }
                let byte_count = bits.div_ceil(8);
                let mut bytes = Vec::new();
                for _ in 0..byte_count {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
                let s =
                    crate::encoding::decode_text_bytes(&bytes, self.eff_encoding_ref(props)).unwrap_or_default();
                let trimmed = if let Some(pc) = pad_char {
                    s.trim_matches(|c: char| c.is_whitespace() || c == pc)
                } else {
                    s.trim()
                };
                if let Ok(v) = trimmed.parse::<i64>() {
                    if v < 0 {
                        let msg = alloc::format!(
                            "Runtime Schema Definition Error: Prefixed length result ({v}) must be non-negative"
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    v as usize
                } else if trimmed.starts_with('-') {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Prefixed length result ({trimmed}) must be non-negative"
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                } else {
                    s.trim_matches(|c: char| !c.is_ascii_digit()).parse::<usize>().unwrap_or(0)
                }
            } else {
                let prefix_val = self.read_binary_bits(bits)?;
                match self.eff_byte_order(props) {
                    ByteOrder::BigEndian => prefix_val as usize,
                    ByteOrder::LittleEndian => match bits {
                        16 => (prefix_val as u16).swap_bytes() as usize,
                        24 => {
                            let b0 = (prefix_val & 0xFF) as usize;
                            let b1 = ((prefix_val >> 8) & 0xFF) as usize;
                            let b2 = ((prefix_val >> 16) & 0xFF) as usize;
                            (b0 << 16) | (b1 << 8) | b2
                        }
                        32 => (prefix_val as u32).swap_bytes() as usize,
                        64 => prefix_val.swap_bytes() as usize,
                        _ => prefix_val as usize,
                    },
                }
            };

            if let Some(max) = desc.max_inclusive {
                if len > (max as usize) {
                    let name = elem_name.unwrap_or("element");
                    let msg = alloc::format!("Parse Error: failed check {name} ({len}) facet maxInclusive ({max})");
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
            }
            if let Some(min) = desc.min_inclusive {
                if len < (min as usize) {
                    let name = elem_name.unwrap_or("element");
                    let msg = alloc::format!("Parse Error: failed check {name} ({len}) facet minInclusive ({min})");
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
            }

            let effective_len = if props.prefix_includes_prefix_length {
                let prefix_units = match props.length_units {
                    crate::schema::ir::LengthUnits::Bits => bits,
                    crate::schema::ir::LengthUnits::Bytes
                    | crate::schema::ir::LengthUnits::Characters => bits.div_ceil(8),
                };
                if len < prefix_units {
                    let diff = (len as i64).saturating_sub(prefix_units as i64);
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Prefixed length result ({len}) after dfdl:prefixIncludesPrefixLength adjustment is negative ({diff}), must be non-negative"
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                len.saturating_sub(prefix_units)
            } else {
                len
            };
            return Ok(Some(effective_len));
        }

        if props.length_kind == crate::schema::ir::LengthKind::Pattern {
            if let Some(lp_str) = props.length_pattern() {
                let reader_cp = self.reader.checkpoint();
                let eff_encoding = self.dynamic_overrides.encoding_or(props);
                let sub_byte_bits = self.eff_encoding_char_bits(props);
                let mut bytes = Vec::new();
                let mut sub_byte_text = String::new();
                // DFDL §12.3.4 (lengthKind="pattern"):
                // Read ahead without an arbitrary 4096-byte truncation limit, bounded by EOF or
                // an explicit maximum implementation limit (1 MiB) to prevent memory exhaustion.
                const MAX_PATTERN_LOOKAHEAD_BYTES: usize = 1_048_576; // 1 MiB
                let mut exceeded_limit = false;
                while !self.reader.is_eof() {
                    if let Some(cb) = sub_byte_bits {
                        if sub_byte_text.len() >= MAX_PATTERN_LOOKAHEAD_BYTES {
                            exceeded_limit = true;
                            break;
                        }
                        match self.reader.read_bits(cb) {
                            Ok(code) => sub_byte_text
                                .push(crate::encoding::decode_sub_byte_char(code, eff_encoding)),
                            Err(_) => break,
                        }
                    } else {
                        if bytes.len() >= MAX_PATTERN_LOOKAHEAD_BYTES {
                            exceeded_limit = true;
                            break;
                        }
                        if let Ok(b) = self.reader.read_bits(8) {
                            let _ = try_push(&mut bytes, b as u8);
                        } else {
                            break;
                        }
                    }
                }
                let _ = self.reader.rollback(reader_cp);
                if exceeded_limit {
                    let msg = alloc::format!(
                        "Implementation Limit: dfdl:lengthPattern lookahead exceeded maximum buffer window ({} bytes)",
                        MAX_PATTERN_LOOKAHEAD_BYTES
                    );
                    return Err(DFDLError::new(DFDLErrorKind::ImplementationLimit, &msg));
                }
                // DFDL §12.3.4 (lengthKind="pattern"):
                // Peek ahead and decode text according to the element's encoding while tracking
                // byte offsets so character positions accurately map to source bytes or bits.
                let (text_peek, offsets) = if sub_byte_bits.is_some() {
                    (sub_byte_text, Vec::new())
                } else {
                    crate::encoding::decode_text_bytes_with_offsets(&bytes, eff_encoding)
                };
                let fallback_re;
                let compiled_re = if let Some(cached) = props.length_pattern_regex() {
                    Some(cached.as_ref())
                } else if let Ok(re) = crate::pattern::DfdlRegex::new(lp_str) {
                    fallback_re = re;
                    Some(&fallback_re)
                } else {
                    None
                };
                if let Some(re) = compiled_re {
                    let match_opt = re
                        .try_match_prefix_len_with_scratch(&text_peek, &mut self.regex_scratch)
                        .map_err(|err| {
                            DFDLError::new(
                                DFDLErrorKind::ImplementationLimit,
                                &alloc::format!(
                                    "Implementation Limit: dfdl:lengthPattern evaluation aborted: {}",
                                    err
                                ),
                            )
                        })?;
                    if let Some(m_end) = match_opt {
                        let chars = text_peek.get(..m_end).map_or(0, |t| t.chars().count());
                        let result_len = match sub_byte_bits {
                            // Sub-byte text (e.g. 5-bit, 6-bit, 7-bit): length is in bits, characters, or rounded bytes.
                            Some(cb) => match props.length_units {
                                crate::schema::ir::LengthUnits::Bits => chars.saturating_mul(cb),
                                crate::schema::ir::LengthUnits::Bytes => chars.saturating_mul(cb).div_ceil(8),
                                crate::schema::ir::LengthUnits::Characters => chars,
                            },
                            // Byte-aligned and multi-byte text (UTF-8, UTF-16, UTF-32, ISO-8859-*, ASCII, EBCDIC):
                            None => match props.length_units {
                                crate::schema::ir::LengthUnits::Characters => chars,
                                crate::schema::ir::LengthUnits::Bytes => {
                                    offsets.get(chars).copied().unwrap_or(chars)
                                }
                                crate::schema::ir::LengthUnits::Bits => {
                                    offsets.get(chars).copied().unwrap_or(chars).saturating_mul(8)
                                }
                            },
                        };
                        if props.encoding_error_policy_error {
                            let matched_bytes = match sub_byte_bits {
                                None => offsets.get(chars).copied().unwrap_or(chars),
                                Some(cb) => chars.saturating_mul(cb).div_ceil(8),
                            };
                            let slice_to_check = bytes
                                .get(..matched_bytes.min(bytes.len()))
                                .unwrap_or(&[]);
                            if crate::encoding::has_malformed_input(
                                slice_to_check,
                                eff_encoding,
                            ) {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Parse,
                                    &alloc::format!(
                                        "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                                        eff_encoding
                                    ),
                                ));
                            }
                        }
                        return Ok(Some(result_len));
                    }
                }
                // DFDL 1.0 §12.3.4: If the regular expression does not match at the current position,
                // the length of the element is zero.
                return Ok(Some(0));
            }
        }

        if props.length_kind != crate::schema::ir::LengthKind::Explicit {
            if props.length_kind == crate::schema::ir::LengthKind::Implicit
                && props.representation == crate::schema::ir::Representation::Text
                && props.length.is_some()
            {
                return Ok(props.length);
            }
            return Ok(None);
        }

        if let Some(ref prop) = props.length_prop {
            match prop {
                crate::schema::ir::DfdlProp::Constant(l) => Ok(Some(*l)),
                crate::schema::ir::DfdlProp::Expression(expr) => {
                    // Fast path for direct variable references (e.g. {$word-padding-bits})
                    if let crate::expr::ast::ExprAst::Variable(ref qname) = expr.ast {
                        let ptr = alloc::sync::Arc::as_ptr(qname.inner()) as usize;
                        if let Some((cached_ptr, cached_len)) = self.cached_var_length {
                            if cached_ptr == ptr {
                                return Ok(Some(cached_len));
                            }
                        }
                        let variable_map = self.active_variable_map.as_ref().unwrap_or(&self.schema.variable_map);
                        let var_name = &qname.local_name;
                        if let Some(val) = variable_map.get_variable(var_name) {
                            let neg_err = |v_disp: &dyn core::fmt::Display| -> DFDLError {
                                DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Runtime Schema Definition Error: dfdl:length expression result must be non-negative, evaluated to ({})",
                                        v_disp
                                    ),
                                )
                            };
                            let len = match val {
                                DfdlValue::Int(v) if *v >= 0 => *v as usize,
                                DfdlValue::Int(v) => return Err(neg_err(v)),
                                DfdlValue::Long(v) if *v >= 0 => *v as usize,
                                DfdlValue::Long(v) => return Err(neg_err(v)),
                                DfdlValue::UnsignedInt(v) => *v as usize,
                                DfdlValue::UnsignedLong(v) => *v as usize,
                                DfdlValue::Short(v) if *v >= 0 => *v as usize,
                                DfdlValue::Short(v) => return Err(neg_err(v)),
                                DfdlValue::Byte(v) if *v >= 0 => *v as usize,
                                DfdlValue::Byte(v) => return Err(neg_err(v)),
                                DfdlValue::UnsignedShort(v) => *v as usize,
                                DfdlValue::UnsignedByte(v) => *v as usize,
                                DfdlValue::Float(v) if *v < 0.0 => return Err(neg_err(v)),
                                DfdlValue::Double(v) if *v < 0.0 => return Err(neg_err(v)),
                                DfdlValue::Decimal(ref s) | DfdlValue::String(ref s)
                                    if s.trim().starts_with('-') =>
                                {
                                    return Err(neg_err(&s.trim()));
                                }
                                DfdlValue::String(ref s) => s.trim().parse::<usize>().unwrap_or(0),
                                _ => 0,
                            };
                            self.cached_var_length = Some((ptr, len));
                            return Ok(Some(len));
                        }
                    }

                    let current_path = if expr.ast.needs_full_current_path() {
                        let mut path = builder.current_path();
                        if let Some(name) = elem_name {
                            let clean_name = name.split(':').next_back().unwrap_or(name);
                            let last_seg = path.last_step().map(|s| s.local_name());
                            if last_seg != Some(clean_name) {
                                let _ = path.try_push(clean_name);
                            }
                        }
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
                    .with_namespaces(&props.in_scope_namespaces)
                    .with_lookahead(Some(&la_fn))
                    .with_enclosing_lengths(&self.enclosing_complex_elements);
                    let val = crate::expr::eval_expr(&expr.ast, &mut ctx)?;
                    let neg_err = |v_disp: &dyn core::fmt::Display| -> DFDLError {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Runtime Schema Definition Error: dfdl:length expression result must be non-negative, evaluated to ({})",
                                v_disp
                            ),
                        )
                    };
                    let len = match val {
                        DfdlValue::Int(v) if v >= 0 => v as usize,
                        DfdlValue::Int(v) => return Err(neg_err(&v)),
                        DfdlValue::Long(v) if v >= 0 => v as usize,
                        DfdlValue::Long(v) => return Err(neg_err(&v)),
                        DfdlValue::UnsignedInt(v) => v as usize,
                        DfdlValue::UnsignedLong(v) => v as usize,
                        DfdlValue::Short(v) if v >= 0 => v as usize,
                        DfdlValue::Short(v) => return Err(neg_err(&v)),
                        DfdlValue::Byte(v) if v >= 0 => v as usize,
                        DfdlValue::Byte(v) => return Err(neg_err(&v)),
                        DfdlValue::UnsignedShort(v) => v as usize,
                        DfdlValue::UnsignedByte(v) => v as usize,
                        DfdlValue::Float(v) if v < 0.0 => return Err(neg_err(&v)),
                        DfdlValue::Double(v) if v < 0.0 => return Err(neg_err(&v)),
                        DfdlValue::Decimal(ref s) | DfdlValue::String(ref s)
                            if s.trim().starts_with('-') =>
                        {
                            return Err(neg_err(&s.trim()));
                        }
                        DfdlValue::String(ref s) => s.trim().parse::<usize>().unwrap_or(0),
                        _ => 0,
                    };
                    Ok(Some(len))
                }
            }
        } else {
            Ok(props.length)
        }
    }

    pub(crate) fn parse_simple_value_with_content_start(
        &mut self,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
    ) -> DFDLResult<(DfdlValue, usize)> {
        let needs_byte_order = props.representation == crate::schema::ir::Representation::Binary
            && !matches!(simple_type, DfdlSimpleType::HexBinary | DfdlSimpleType::String)
            && props.byte_order_prop.is_expression();
        let needs_encoding = props.encoding_prop.is_expression();
        let needs_bool_true = simple_type == DfdlSimpleType::Boolean
            && props
                .text_boolean_true_rep_prop()
                .is_some_and(|p| p.is_expression());
        let needs_bool_false = simple_type == DfdlSimpleType::Boolean
            && props
                .text_boolean_false_rep_prop()
                .is_some_and(|p| p.is_expression());
        let needs_exp_rep = matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double)
            && props
                .text_standard_exponent_rep_prop()
                .is_some_and(|p| p.is_expression());

        let mut overrides = super::super::DynamicPropOverrides::default();
        if needs_byte_order {
            if let Some(ast) = props.byte_order_prop.expr_ast() {
                let bo = self.evaluate_ast_at(ast, builder, elem_name, None)?;
                overrides.byte_order = Some(crate::expr::properties::parse_byte_order(&bo)?);
            }
        }
        if needs_encoding {
            if let Some(ast) = props.encoding_prop.expr_ast() {
                let dyn_encoding = self.evaluate_ast_at(ast, builder, elem_name, None)?;
                let parsed_kind = crate::encoding::EncodingKind::parse_name(&dyn_encoding);
                if parsed_kind.is_sub_byte() {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
                        dyn_encoding
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                overrides.encoding = Some(parsed_kind);
            }
        }
        if needs_bool_true {
            if let Some(ast) = props
                .text_boolean_true_rep_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(ast, builder, elem_name, None)?;
                overrides.text_boolean_true_rep = Some(s);
            }
        }
        if needs_bool_false {
            if let Some(ast) = props
                .text_boolean_false_rep_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(ast, builder, elem_name, None)?;
                overrides.text_boolean_false_rep = Some(s);
            }
        }
        if simple_type == DfdlSimpleType::Boolean
            && (needs_bool_true || needs_bool_false)
            && props.length_kind == crate::schema::ir::LengthKind::Explicit
            && matches!(
                props.text_pad_kind,
                crate::schema::ir::TextPadKind::None | crate::schema::ir::TextPadKind::PadChar
            )
        {
            if let (Some(tr), Some(fr)) = (
                overrides
                    .text_boolean_true_rep
                    .as_deref()
                    .or_else(|| props.text_boolean_true_rep_str()),
                overrides
                    .text_boolean_false_rep
                    .as_deref()
                    .or_else(|| props.text_boolean_false_rep_str()),
            ) {
                let mut all_lens = tr
                    .split_whitespace()
                    .map(|w| w.len())
                    .chain(fr.split_whitespace().map(|w| w.len()));
                if let Some(first_len) = all_lens.next() {
                    if all_lens.any(|l| l != first_len) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep must have the same length",
                        ));
                    }
                }
            }
        }
        if needs_exp_rep {
            if let Some(ast) = props
                .text_standard_exponent_rep_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(ast, builder, elem_name, None)?;
                for ent in &["%ES;", "%NL;", "%WSP+;", "%WSP*;"] {
                    if s.contains(ent) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Property textStandardExponentRep contains disallowed entity '{}': cannot contain {}",
                            ent, ent
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                overrides.text_standard_exponent_rep = Some(s);
            }
        }

        let rep = if simple_type == DfdlSimpleType::String {
            Representation::Text
        } else if simple_type == DfdlSimpleType::HexBinary {
            // DFDL 1.0 §12.3 & §13.7: xs:hexBinary is raw binary data and must always
            // use binary representation even if representation="text" is inherited.
            Representation::Binary
        } else {
            props.representation
        };

        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        self.dynamic_overrides = overrides;
        let mut content_start_bit = self.reader.position().0;
        let val_res = (|| {
            let dynamic_len = self.evaluate_length_property(props, elem_name, builder)?;
            content_start_bit = self.reader.position().0;
            match rep {
                Representation::Binary => {
                    // Attach element name context to runtime binary Schema Definition Errors
                    // (e.g. dynamic bit-length bounds violations) so schema authors can locate the element.
                    self.parse_binary_value(simple_type, props, dynamic_len)
                        .map_err(|err| match elem_name {
                            Some(name)
                                if err.kind == DFDLErrorKind::SchemaDefinition
                                    && !err.message.as_str().contains(" on element '") =>
                            {
                                let msg = alloc::format!("{} on element '{}'", err.message.as_str(), name);
                                DFDLError::new(err.kind, &msg)
                            }
                            _ => err,
                        })
                }
                Representation::Text => {
                    self.parse_text_value(simple_type, props, dynamic_len, builder, elem_name)
                }
            }
        })();
        self.dynamic_overrides = prev_overrides;
        let val = val_res?;
        if props.string_as_xml {
            if let DfdlValue::String(ref s) = val {
                validate_string_as_xml(s)?;
            }
        }
        Ok((val, content_start_bit))
    }
}


/// Validates that a string is well-formed XML for `dfdlx:runtimeProperties="stringAsXml=true"`.
pub(super) fn validate_string_as_xml(s: &str) -> DFDLResult<()> {
    let mut tag_stack: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    let mut element_count: usize = 0;
    let tokenizer = xmlparser::Tokenizer::from(s);
    for token_res in tokenizer {
        let token = token_res.map_err(|e| {
            let raw = alloc::format!("{}", e);
            let msg = if raw.contains("invalid attribute") || raw.contains("expected '") {
                alloc::format!("Parse Error: XML parsing error: Unexpected character: {}", raw)
            } else {
                alloc::format!("Parse Error: XML parsing error: {}", raw)
            };
            DFDLError::new(DFDLErrorKind::Parse, &msg)
        })?;
        match token {
            xmlparser::Token::ElementStart { local, .. } => {
                element_count = element_count.saturating_add(1);
                tag_stack.push(alloc::string::String::from(local.as_str()));
            }
            xmlparser::Token::Attribute { value, .. } => {
                check_xml_entities(value.as_str())?;
            }
            xmlparser::Token::Text { text } => {
                check_xml_entities(text.as_str())?;
            }
            xmlparser::Token::ElementEnd { end, .. } => match end {
                xmlparser::ElementEnd::Open => {}
                xmlparser::ElementEnd::Empty => {
                    tag_stack.pop();
                }
                xmlparser::ElementEnd::Close(_, local) => {
                    if let Some(top) = tag_stack.pop() {
                        if top != local.as_str() {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Mismatched closing tag: expected <{}>, found </{}>",
                                    top,
                                    local.as_str()
                                ),
                            ));
                        }
                    } else {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Unexpected closing tag </{}>",
                                local.as_str()
                            ),
                        ));
                    }
                }
            },
            _ => {}
        }
    }
    if !tag_stack.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: XML document ended with unclosed tags",
        ));
    }
    if element_count == 0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: XML document must contain at least one element",
        ));
    }
    Ok(())
}

fn check_xml_entities(text: &str) -> DFDLResult<()> {
    let mut rest = text;
    while let Some(amp_pos) = rest.find('&') {
        if let Some(after_amp) = rest.get(amp_pos.saturating_add(1)..) {
            if let Some(semi_pos) = after_amp.find(';') {
                if let Some(ent) = after_amp.get(..semi_pos) {
                    if ent != "amp"
                        && ent != "lt"
                        && ent != "gt"
                        && ent != "quot"
                        && ent != "apos"
                        && !ent.starts_with('#')
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Undeclared general entity \"{}\"", ent),
                        ));
                    }
                }
                rest = after_amp.get(semi_pos.saturating_add(1)..).unwrap_or("");
            } else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Parse Error: Unterminated entity reference",
                ));
            }
        } else {
            break;
        }
    }
    Ok(())
}
