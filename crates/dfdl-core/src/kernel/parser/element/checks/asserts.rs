//! DFDL statement evaluation: pattern/expression asserts and discriminators.
//!
//! Normative reference: [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086), [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088), [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, InfosetBuilder};
use crate::schema::ir::CompiledTerm;
use crate::util::try_push;

fn eval_statement_message(
    m_str: &str,
    precompiled_ast: Option<&crate::expr::ExprAst>,
    ctx: &mut crate::expr::ExprContext,
    label: &str,
) -> String {
    if let Some(ast) = precompiled_ast {
        return match crate::expr::eval_expr(ast, ctx) {
            Ok(v) => alloc::format!("{}", v),
            Err(e) => alloc::format!("{} message expression evaluation failed: {}", label, e),
        };
    }
    match crate::expr::PropertySyntax::parse(m_str) {
        crate::expr::PropertySyntax::Expression(inner) => {
            match crate::expr::parse_expr(inner).and_then(|a| crate::expr::eval_expr(&a, ctx)) {
                Ok(v) => alloc::format!("{}", v),
                Err(e) => alloc::format!("{} message expression evaluation failed: {}", label, e),
            }
        }
        crate::expr::PropertySyntax::Literal(lit) => String::from(lit),
        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
            alloc::format!(
                "{} message expression evaluation failed: {}",
                label,
                crate::expr::PropertySyntax::unterminated_error(u)
            )
        }
    }
}

fn format_assertion_parse_error(msg: String) -> DFDLError {
    let full_msg = if msg.contains("Assertion failed") {
        if msg.starts_with("Parse Error:") {
            msg
        } else {
            alloc::format!("Parse Error: {}", msg)
        }
    } else {
        alloc::format!("Parse Error: Assertion failed: {}", msg)
    };
    DFDLError::new(DFDLErrorKind::Parse, &full_msg)
}

impl<'a> ParserEngine<'a> {
    /// Evaluates a `testKind="pattern"` regex at the current bitstream position without
    /// advancing the reader. Only non-zero-length prefix matches evaluate to `true` (DFDL §7.3.1, §7.4.1),
    /// and under `encodingErrorPolicy="error"` malformed data is checked only within the
    /// matched character span (or first character on non-match).
    fn evaluate_pattern_match(
        &mut self,
        re: &crate::pattern::DfdlRegex,
        encoding: &crate::encoding::EncodingKind,
        error_policy_error: bool,
    ) -> DFDLResult<bool> {
        const MAX_PEEK: usize = 65536;
        if let Some(cb) = crate::encoding::encoding_char_bits(encoding) {
            let reader_cp = self.reader.checkpoint();
            let req_bo = encoding.required_bit_order();
            let prev_bo = self.reader.bit_order();
            let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
            if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
                self.ensure_bit_order(bo)?;
            }
            let mut sub_byte_text = String::new();
            let mut sub_byte_char_count: usize = 0;
            let mut first_bad_char: Option<usize> = None;
            for _ in 0..MAX_PEEK {
                if self.reader.available_bits() < cb {
                    break;
                }
                match self.reader.read_bits(cb) {
                    Ok(code) => {
                        if let Some(ch) =
                            crate::encoding::decode_sub_byte_char_strict(code, encoding)
                        {
                            sub_byte_text.push(ch);
                        } else {
                            if first_bad_char.is_none() {
                                first_bad_char = Some(sub_byte_char_count);
                            }
                            sub_byte_text
                                .push(crate::encoding::decode_sub_byte_char(code, encoding));
                        }
                        sub_byte_char_count = sub_byte_char_count.saturating_add(1);
                    }
                    Err(_) => break,
                }
            }
            let _ = self.reader.rollback(reader_cp);
            if switched_bo {
                self.reader.set_bit_order(prev_bo);
            }
            let match_opt = re
                .try_match_prefix_len_with_scratch(&sub_byte_text, &mut self.regex_scratch)
                .map_err(|err| {
                    DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        &alloc::format!(
                            "Implementation Limit: Pattern statement evaluation aborted: {}",
                            err
                        ),
                    )
                })?;
            if let Some(m_end) = match_opt.filter(|&n| n > 0) {
                let matched_chars = sub_byte_text.get(..m_end).unwrap_or("").chars().count();
                if error_policy_error && first_bad_char.is_some_and(|idx| idx < matched_chars) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Invalid sub-byte character in pattern statement under encodingErrorPolicy='error'",
                    ));
                }
                return Ok(true);
            }
            if error_policy_error && first_bad_char == Some(0) {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid sub-byte character in pattern statement under encodingErrorPolicy='error'",
                ));
            }
            return Ok(false);
        }

        let eval_bytes = |regex_scratch: &mut crate::pattern::RegexScratch,
                          bytes: &[u8],
                          at_eof: bool|
         -> DFDLResult<bool> {
            let (text, offsets) = crate::encoding::decode_text_bytes_with_offsets(bytes, encoding);
            let match_opt = re
                .try_match_prefix_len_with_scratch(&text, regex_scratch)
                .map_err(|err| {
                    DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        &alloc::format!(
                            "Implementation Limit: Pattern statement evaluation aborted: {}",
                            err
                        ),
                    )
                })?;
            if let Some(m_end) = match_opt.filter(|&n| n > 0) {
                if error_policy_error {
                    let matched_chars = text.get(..m_end).unwrap_or("").chars().count();
                    let matched_byte_end = offsets
                        .get(matched_chars)
                        .copied()
                        .unwrap_or_else(|| {
                            if !at_eof && bytes.len() > 4 {
                                bytes.len().saturating_sub(4)
                            } else {
                                bytes.len()
                            }
                        })
                        .min(bytes.len());
                    let slice = bytes.get(..matched_byte_end).unwrap_or(&[]);
                    if crate::encoding::has_malformed_input(slice, encoding) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Malformed character data in pattern statement under encodingErrorPolicy='error'",
                        ));
                    }
                }
                return Ok(true);
            }
            if error_policy_error && !bytes.is_empty() {
                let first_end = offsets
                    .get(1)
                    .copied()
                    .unwrap_or_else(|| {
                        if !at_eof && bytes.len() > 4 {
                            bytes.len().saturating_sub(4)
                        } else {
                            bytes.len()
                        }
                    })
                    .min(bytes.len());
                let slice = bytes.get(..first_end).unwrap_or(&[]);
                if crate::encoding::has_malformed_input(slice, encoding) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Malformed character data in pattern statement under encodingErrorPolicy='error'",
                    ));
                }
            }
            Ok(false)
        };

        if let Some(slice) = self.reader.peek_bytes(MAX_PEEK) {
            let is_eof = slice.len() < MAX_PEEK;
            return eval_bytes(&mut self.regex_scratch, slice, is_eof);
        }
        let reader_cp = self.reader.checkpoint();
        let mut buf = Vec::new();
        let mut hit_eof = false;
        for _ in 0..MAX_PEEK {
            if self.reader.is_eof() {
                hit_eof = true;
                break;
            }
            if let Ok(b) = self.reader.read_bits(8) {
                let _ = crate::util::try_push(&mut buf, b as u8);
            } else {
                hit_eof = true;
                break;
            }
        }
        let _ = self.reader.rollback(reader_cp);
        eval_bytes(&mut self.regex_scratch, &buf, hit_eof)
    }

    fn peek_first_pattern_char(
        &mut self,
        encoding: &crate::encoding::EncodingKind,
        error_policy_error: bool,
    ) -> DFDLResult<Option<char>> {
        if let Some(cb) = crate::encoding::encoding_char_bits(encoding) {
            let req_bo = encoding.required_bit_order();
            let prev_bo = self.reader.bit_order();
            let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
            if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
                self.ensure_bit_order(bo)?;
            }
            if self.reader.available_bits() < cb {
                if switched_bo {
                    self.reader.set_bit_order(prev_bo);
                }
                return Ok(None);
            }
            let cp = self.reader.checkpoint();
            let code_res = self.reader.read_bits(cb);
            let _ = self.reader.rollback(cp);
            if switched_bo {
                self.reader.set_bit_order(prev_bo);
            }
            let code = code_res?;
            if error_policy_error {
                let ch = crate::encoding::decode_sub_byte_char_strict(code, encoding).ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Invalid sub-byte character in pattern statement under encodingErrorPolicy='error'",
                    )
                })?;
                return Ok(Some(ch));
            }
            return Ok(Some(crate::encoding::decode_sub_byte_char(code, encoding)));
        }
        if self.reader.is_eof() {
            return Ok(None);
        }
        let cp = self.reader.checkpoint();
        let mut buf = Vec::with_capacity(4);
        match encoding {
            crate::encoding::EncodingKind::Utf8 => {
                if self.reader.available_bits() >= 8 {
                    self.read_utf8_char_bytes(&mut buf, None)?;
                }
            }
            crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le => {
                let first_units = self.reader.available_bits() / 8;
                if first_units == 0 {
                    return Ok(None);
                }
                let need = first_units.min(2);
                for _ in 0..need {
                    try_push(&mut buf, self.reader.read_bits(8)? as u8)?;
                }
                if buf.len() == 2 && self.reader.available_bits() >= 16 {
                    let is_be = *encoding == crate::encoding::EncodingKind::Utf16Be;
                    let u = if is_be {
                        u16::from_be_bytes([buf.first().copied().unwrap_or(0), buf.get(1).copied().unwrap_or(0)])
                    } else {
                        u16::from_le_bytes([buf.first().copied().unwrap_or(0), buf.get(1).copied().unwrap_or(0)])
                    };
                    if (0xD800..=0xDBFF).contains(&u) {
                        for _ in 0..2 {
                            try_push(&mut buf, self.reader.read_bits(8)? as u8)?;
                        }
                    }
                }
            }
            crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le => {
                let need = (self.reader.available_bits() / 8).min(4);
                for _ in 0..need {
                    try_push(&mut buf, self.reader.read_bits(8)? as u8)?;
                }
            }
            _ => {
                if self.reader.available_bits() >= 8 {
                    try_push(&mut buf, self.reader.read_bits(8)? as u8)?;
                }
            }
        }
        let _ = self.reader.rollback(cp);
        if buf.is_empty() {
            return Ok(None);
        }
        if error_policy_error && crate::encoding::has_malformed_input(&buf, encoding) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Malformed character data in pattern statement under encodingErrorPolicy='error'",
            ));
        }
        let s = crate::encoding::decode_text_bytes(&buf, encoding)?;
        Ok(s.chars().next())
    }

    pub(crate) fn evaluate_pattern_asserts(
        &mut self,
        term: &CompiledTerm,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<()> {
        if term.properties.asserts.is_empty() {
            return Ok(());
        }
        for (assert_idx, assert_item) in term.properties.asserts.iter().enumerate() {
            if assert_item.test_kind != crate::schema::ir::TestKind::Pattern {
                continue;
            }
            let pat = assert_item.test_expr.as_str();
            let enc_for_pattern = self.eff_encoding(&term.properties);
            let err_policy = term.properties.encoding_error_policy_error;
            let msg_ast = self.schema.term_expr_ast(
                term.id,
                crate::schema::semantic::ExprOrigin::AssertMessage(assert_idx),
            );
            let eval_pat_msg = |this: &mut Self, raw_m: &str| -> DFDLResult<String> {
                let full_path = builder.try_current_path_for_element(elem_name)?;
                Ok(this.with_expr_context(
                    builder,
                    &full_path,
                    Some(&term.properties),
                    None,
                    |msg_ctx| eval_statement_message(raw_m, msg_ast, msg_ctx, "Assertion"),
                ))
            };
            if pat == "." || pat == "^." {
                let first_ch = self.peek_first_pattern_char(&enc_for_pattern, err_policy)?;
                let matches_dot =
                    first_ch.is_some_and(|c| !matches!(c, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}'));
                if !matches_dot {
                    let msg = match assert_item.message.as_deref() {
                        Some(m) => eval_pat_msg(self, m)?,
                        None => String::from("unexpected EOF or line terminator for pattern '.'"),
                    };
                    if assert_item.failure_type == crate::schema::ir::FailureType::RecoverableError {
                        let vmsg = alloc::format!("Validation Error: Assertion failed: {}", msg);
                        let _ = crate::util::try_push(
                            &mut self.validation_errors,
                            DFDLError::new(DFDLErrorKind::Validation, &vmsg),
                        );
                        continue;
                    }
                    return Err(format_assertion_parse_error(msg));
                }
                continue;
            }

            let is_true = if pat.is_empty() {
                false
            } else if let Some(ref re) = assert_item.compiled_regex {
                self.evaluate_pattern_match(re, &enc_for_pattern, err_policy)?
            } else if let Ok(re) = crate::pattern::DfdlRegex::new(pat) {
                self.evaluate_pattern_match(&re, &enc_for_pattern, err_policy)?
            } else {
                false
            };

            if !is_true {
                let msg = match assert_item.message.as_deref() {
                    Some(m) => eval_pat_msg(self, m)?,
                    None => alloc::format!("for pattern '{}'", assert_item.test_expr),
                };
                if assert_item.failure_type == crate::schema::ir::FailureType::RecoverableError {
                    let vmsg = alloc::format!("Validation Error: Assertion failed: {}", msg);
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &vmsg),
                    );
                    continue;
                }
                return Err(format_assertion_parse_error(msg));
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
                if let Some(a) = term
                    .properties
                    .discriminator_ast
                    .as_deref()
                    .or_else(|| {
                        self.schema.term_expr_ast(
                            term.id,
                            crate::schema::semantic::ExprOrigin::Discriminator,
                        )
                    })
                {
                    Some(a)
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
                builder.try_current_path_for_element(elem_name)?
            } else {
                crate::types::InfosetPath::root()
            };
            let mut eval_cause: Option<String> = None;
            let is_true = match term.properties.discriminator_test_kind {
                crate::schema::ir::TestKind::Expression => {
                    if let Some(ast) = ast_opt {
                        let allow_coercion = self.allow_expression_result_coercion;
                        let collect_diag_on_fail = term.properties.discriminator_message.is_some()
                            || self.pou_stack.is_empty();
                        let force_general =
                            self.force_general_exec || self.is_general_expr_eval_forced();
                        let disc_entry = self.schema.term_expr_entry(
                            term.id,
                            crate::schema::semantic::ExprOrigin::Discriminator,
                        );
                        let res = self.with_expr_context(
                            builder,
                            &current_path,
                            Some(&term.properties),
                            disc_entry.and_then(|e| e.ns_env.as_deref()),
                            |ctx| -> DFDLResult<Result<bool, DFDLError>> {
                                let eval_res = match disc_entry {
                                    Some(entry) => {
                                        crate::expr::eval_compiled_expr(entry, ctx, force_general)
                                    }
                                    None => crate::expr::eval_expr(ast, ctx),
                                };
                                match eval_res {
                                    Ok(val) => {
                                        if !allow_coercion {
                                            crate::kernel::shared::coercion::validate_expression_result_coercion(
                                                &val,
                                                &DfdlSimpleType::Boolean,
                                            )?;
                                        }
                                        let b = crate::expr::eval::eval_xpath_ebv(&val)?;
                                        if !b && collect_diag_on_fail {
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
                                                    crate::expr::ast::ExprAst::Binary {
                                                        left,
                                                        right,
                                                        ..
                                                    } => {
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
                                                if let Ok(v) = crate::expr::eval_expr(&path_ast, ctx) {
                                                    path_vals.push(alloc::format!("{} = {}", p, v));
                                                }
                                            }
                                            if path_vals.is_empty() {
                                                eval_cause = Some(alloc::string::String::from(
                                                    "expression evaluated to false",
                                                ));
                                            } else {
                                                eval_cause = Some(alloc::format!(
                                                    "expression evaluated to false: {}",
                                                    path_vals.join(", ")
                                                ));
                                            }
                                        }
                                        Ok(Ok(b))
                                    }
                                    Err(e) => Ok(Err(e)),
                                }
                            },
                        )?;
                        match res {
                            Ok(b) => b,
                            Err(e)
                                if e.is_fatal()
                                    && e.code != Some(crate::error::DFDLErrorCode::MissingNode) =>
                            {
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
                    let disc_pat = disc_expr.as_str();
                    if disc_pat.is_empty() {
                        false
                    } else if disc_pat == "." || disc_pat == "^." {
                        let enc_for_pattern = self.eff_encoding(&term.properties);
                        self.peek_first_pattern_char(
                            &enc_for_pattern,
                            term.properties.encoding_error_policy_error,
                        )?
                        .is_some_and(|c| !matches!(c, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}'))
                    } else {
                        // DFDL §7.4: testKind="pattern" matches strictly against the input bitstream.
                        let enc_for_pattern = self.eff_encoding(&term.properties);
                        if let Some(ref re) = term.properties.discriminator_regex {
                            self.evaluate_pattern_match(
                                re,
                                &enc_for_pattern,
                                term.properties.encoding_error_policy_error,
                            )?
                        } else if let Ok(re) = crate::pattern::DfdlRegex::new(disc_pat) {
                            self.evaluate_pattern_match(
                                &re,
                                &enc_for_pattern,
                                term.properties.encoding_error_policy_error,
                            )?
                        } else {
                            false
                        }
                    }
                }
            };

            if !is_true {
                if term.properties.discriminator_message.is_none()
                    && eval_cause.is_none()
                    && !self.pou_stack.is_empty()
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Assertion failed: Discriminator failed (expression evaluated to false)",
                    ));
                }
                let raw_msg = if let Some(ref m_str) = term.properties.discriminator_message {
                    let msg_ast = self.schema.term_expr_ast(
                        term.id,
                        crate::schema::semantic::ExprOrigin::DiscriminatorMessage,
                    );
                    let full_path = builder.try_current_path_for_element(elem_name)?;
                    self.with_expr_context(
                        builder,
                        &full_path,
                        Some(&term.properties),
                        None,
                        |msg_ctx| eval_statement_message(m_str, msg_ast, msg_ctx, "Discriminator"),
                    )
                } else if let Some(ref cause) = eval_cause {
                    alloc::format!("Discriminator failed for '{}' ({})", disc_expr, cause)
                } else {
                    alloc::format!("Discriminator failed for '{}'", disc_expr)
                };
                return Err(format_assertion_parse_error(raw_msg));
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
        for (assert_idx, assert_item) in term.properties.asserts.iter().enumerate() {
            if assert_item.test_kind == crate::schema::ir::TestKind::Pattern {
                continue;
            }

            let dynamic_ast;
            let ast = match assert_item.test_ast.as_ref().or_else(|| {
                self.schema
                    .term_expr_ast(term.id, crate::schema::semantic::ExprOrigin::Assert(assert_idx))
            }) {
                Some(a) => a,
                None => {
                    dynamic_ast = crate::expr::parse_expr(&assert_item.test_expr)?;
                    &dynamic_ast
                }
            };
            let msg_ast = self.schema.term_expr_ast(
                term.id,
                crate::schema::semantic::ExprOrigin::AssertMessage(assert_idx),
            );

            let current_path = if ast.needs_full_current_path() {
                builder.try_current_path_for_element(elem_name)?
            } else {
                crate::types::InfosetPath::root()
            };
            let allow_coercion = self.allow_expression_result_coercion;
            let (is_true, precomputed_msg) = self.with_expr_context(
                builder,
                &current_path,
                Some(&term.properties),
                None,
                |ctx| -> DFDLResult<(bool, Option<String>)> {
                    match crate::expr::eval_expr(ast, ctx) {
                        Ok(val) => {
                            if !allow_coercion {
                                crate::kernel::shared::coercion::validate_expression_result_coercion(
                                    &val,
                                    &DfdlSimpleType::Boolean,
                                )?;
                            }
                            let b = crate::expr::eval::eval_xpath_ebv(&val)?;
                            let msg = if !b && ast.needs_full_current_path() {
                                assert_item
                                    .message
                                    .as_deref()
                                    .map(|m_str| eval_statement_message(m_str, msg_ast, ctx, "Assertion"))
                            } else {
                                None
                            };
                            Ok((b, msg))
                        }
                        Err(e) => {
                            if assert_item.failure_type
                                != crate::schema::ir::FailureType::RecoverableError
                                && e.kind == DFDLErrorKind::ExpressionError
                                && e.code == Some(crate::error::DFDLErrorCode::MissingNode)
                            {
                                // Daffodil TDML parity (discriminator.tdml::assertSDENotPE1): missing-node
                                // ExpressionError on a ProcessingError assert is a fatal Runtime SDE, not PE.
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Runtime Schema Definition Error: {} (Schema context: {})",
                                        e,
                                        elem_name.unwrap_or("assert")
                                    ),
                                )
                                .with_schema_context());
                            }
                            Err(e)
                        }
                    }
                },
            )?;

            if !is_true {
                let msg = if let Some(pre) = precomputed_msg {
                    pre
                } else if let Some(ref m_str) = assert_item.message {
                    let full_path = builder.try_current_path_for_element(elem_name)?;
                    self.with_expr_context(
                        builder,
                        &full_path,
                        Some(&term.properties),
                        None,
                        |msg_ctx| eval_statement_message(m_str, msg_ast, msg_ctx, "Assertion"),
                    )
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
}
