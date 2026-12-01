//! Delimiter tokenization and matching logic for the DFDL parser engine.

extern crate alloc;
use alloc::string::String;

use crate::error::DFDLResult;
use crate::infoset::{DfdlValue, InfosetBuilder};
use crate::io::traits::ByteSource;

use super::ParserEngine;
pub(crate) use crate::schema::ir::{
    parse_single_delim_tokens, split_delimiter_alternatives, DelimToken,
};

/// Returns the first delimiter alternative from a delimiter specification (§12.3).
///
/// Fast-paths strings without whitespace/alternatives, returning `s` directly without allocation.
pub(crate) fn first_delimiter_alternative(s: &str) -> &str {
    let s = s.trim_start();
    if s.is_empty() {
        return "";
    }
    if !s.bytes().any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n') {
        return s;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = s.get(i..).unwrap_or("");
        if rest.starts_with('%') {
            if let Some(semi) = rest.find(';') {
                let end = i.saturating_add(semi).saturating_add(1);
                i = end;
                continue;
            }
        }
        if rest.starts_with('\\') && i.saturating_add(1) < bytes.len() {
            i = i.saturating_add(2);
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            return s.get(..i).unwrap_or(s);
        }
        i = i.saturating_add(ch.len_utf8());
    }
    s
}

/// Turns a leading `{{` into a literal `{` (DFDL §6.3.1); later braces are literal as written.
#[cfg(test)]
pub(crate) fn unescape_leading_brace(s: &str) -> String {
    match s.strip_prefix("{{") {
        Some(rest) => alloc::format!("{{{rest}"),
        None => String::from(s),
    }
}


impl<'a, S: ByteSource> ParserEngine<'a, S> {
    #[cfg(test)]
    pub(crate) fn evaluate_delimiter_str(
        &mut self,
        delim_str: &str,
        builder: &InfosetBuilder,
    ) -> DFDLResult<String> {
        self.evaluate_property_str_at(delim_str, builder, None)
    }

    /// Evaluates a property string that may be a `{ expr }`, with relative paths resolved from
    /// the element `elem_name` (not yet pushed on the builder) when given.
    pub(crate) fn evaluate_property_str_at(
        &mut self,
        delim_str: &str,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<String> {
        self.evaluate_property_str_at_with_namespaces(delim_str, builder, elem_name, None)
    }

    pub(crate) fn evaluate_delimiter_prop(
        &mut self,
        prop: &crate::schema::ir::DfdlProp<String>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<String> {
        let val = self.evaluate_prop_at(prop, builder, None, None)?;
        if prop.is_expression() {
            crate::expr::properties::entities::validate_dfdl_property_entities("delimiter", &val)?;
        }
        Ok(val)
    }

    /// Evaluates a pre-compiled [`DfdlProp<String>`] without runtime regex or string scanning.
    pub(crate) fn evaluate_prop_at(
        &mut self,
        prop: &crate::schema::ir::DfdlProp<String>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<String> {
        match prop {
            crate::schema::ir::DfdlProp::Constant(s) => Ok(s.clone()),
            crate::schema::ir::DfdlProp::Expression(expr) => {
                self.evaluate_ast_at(&expr.ast, builder, elem_name, namespaces)
            }
        }
    }

    /// Evaluates a pre-compiled [`DfdlProp<String>`] returning a zero-copy [`alloc::borrow::Cow<str>`].
    ///
    /// If the property is a constant string, it borrows directly from schema metadata without allocation.
    pub(crate) fn evaluate_prop_cow<'p>(
        &mut self,
        prop: &'p crate::schema::ir::DfdlProp<String>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        match prop {
            crate::schema::ir::DfdlProp::Constant(s) => Ok(alloc::borrow::Cow::Borrowed(s.as_str())),
            crate::schema::ir::DfdlProp::Expression(expr) => {
                self.evaluate_ast_at(&expr.ast, builder, elem_name, namespaces).map(alloc::borrow::Cow::Owned)
            }
        }
    }

    /// Directly evaluates a pre-compiled [`ExprAst`] in the current parser execution context.
    pub(crate) fn evaluate_ast_at(
        &mut self,
        ast: &crate::expr::ast::ExprAst,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<String> {
        let current_path = if ast.needs_infoset_doc() {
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
        .with_enclosing_lengths(&self.enclosing_complex_elements);
        if let Some(ns) = namespaces {
            ctx = ctx.with_namespaces(ns);
        }
        let val = crate::expr::eval_expr(ast, &mut ctx)?;
        let res = match val {
            DfdlValue::String(s) => s,
            other => alloc::format!("{}", other),
        };
        Ok(res)
    }

    /// Evaluates a property string that may be a `{ expr }`, with relative paths resolved from
    /// the element `elem_name` (not yet pushed on the builder) and namespaces when given.
    pub(crate) fn evaluate_property_str_at_with_namespaces(
        &mut self,
        delim_str: &str,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<String> {
        if delim_str.is_empty() {
            return Ok(alloc::string::String::new());
        }
        let trimmed = delim_str.trim();
        if !trimmed.starts_with('{') || trimmed.starts_with("{{") {
            let val = if let Some(stripped) = trimmed.strip_prefix("{{") {
                alloc::format!("{{{stripped}")
            } else {
                alloc::string::String::from(delim_str)
            };
            return Ok(val);
        }
        let prop = crate::schema::ir::DfdlProp::parse_str(delim_str)?;
        self.evaluate_prop_at(&prop, builder, elem_name, namespaces)
    }
}

mod scanning;

/// Matches an input string slice against a DFDL string literal pattern.
///
/// Per DFDL §6.3.1 and §14.2.1, the pattern can contain DFDL character entities
/// (%SP;, %HT;, %LF;, %CR;, %NL;, %NEL;, %LS;, etc.) and character class entities
/// (%WSP;, %WSP+;, %WSP*;).
pub(crate) fn match_dfdl_string_literal(pattern: &str, s: &str, ignore_case: bool) -> bool {
    // Fast-path: if pattern has no '%' or whitespace character class entities, direct string comparison
    if !pattern.contains('%') {
        return if ignore_case {
            s.eq_ignore_ascii_case(pattern)
        } else {
            s == pattern
        };
    }
    let tokens = match parse_single_delim_tokens(pattern) {
        Ok(t) => t,
        Err(_) => {
            let unescaped = crate::expr::properties::decode_dfdl_character_entities(pattern);
            if ignore_case {
                return s.eq_ignore_ascii_case(pattern) || s.eq_ignore_ascii_case(&unescaped);
            } else {
                return s == pattern || s == unescaped;
            }
        }
    };
    match_delim_tokens_against_str(&tokens, s, ignore_case)
}

/// Matches a whitespace-separated list of DFDL string literals against an input string.
///
/// Per DFDL §14.2.1 and §13.7.1, properties such as `dfdl:textStandardZeroRep` and
/// `dfdl:nilValue` are lists of string literals that can each contain character class entities.
pub(crate) fn match_dfdl_string_literal_list(pattern_list: &str, s: &str, ignore_case: bool) -> bool {
    // Fast-path: single literal without whitespace or '%' entities
    if !pattern_list.bytes().any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' || b == b'%') {
        return if ignore_case {
            s.eq_ignore_ascii_case(pattern_list)
        } else {
            s == pattern_list
        };
    }
    let alts = split_delimiter_alternatives(pattern_list);
    for alt in &alts {
        if match_dfdl_string_literal(alt, s, ignore_case) {
            return true;
        }
    }
    false
}

/// Matches a sequence of [`DelimToken`] against an in-memory string slice.
pub(crate) fn match_delim_tokens_against_str(tokens: &[DelimToken], s: &str, ignore_case: bool) -> bool {
    let Some(first) = tokens.first() else {
        return s.is_empty();
    };
    let rest_tokens = tokens.get(1..).unwrap_or(&[]);

    match first {
        DelimToken::Literal(bytes) => {
            let Ok(lit_str) = core::str::from_utf8(bytes) else {
                return false;
            };
            if lit_str.is_empty() {
                return match_delim_tokens_against_str(rest_tokens, s, ignore_case);
            }
            if s.len() < lit_str.len() {
                return false;
            }
            let (head, tail) = s.split_at(lit_str.len());
            let matches = if ignore_case {
                head.eq_ignore_ascii_case(lit_str)
            } else {
                head == lit_str
            };
            matches && match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
        }
        DelimToken::CharRef(cp) => {
            let Some(ch) = char::from_u32(*cp) else {
                return false;
            };
            let mut chars = s.chars();
            let Some(sc) = chars.next() else {
                return false;
            };
            let matches = if ignore_case {
                sc.eq_ignore_ascii_case(&ch)
            } else {
                sc == ch
            };
            matches && match_delim_tokens_against_str(rest_tokens, chars.as_str(), ignore_case)
        }
        DelimToken::ES => match_delim_tokens_against_str(rest_tokens, s, ignore_case),
        DelimToken::SP => {
            if let Some(tail) = s.strip_prefix(' ') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::HT => {
            if let Some(tail) = s.strip_prefix('\t') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::LF => {
            if let Some(tail) = s.strip_prefix('\n') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::CR => {
            if let Some(tail) = s.strip_prefix('\r') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::NEL => {
            if let Some(tail) = s.strip_prefix('\u{0085}') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::LS => {
            if let Some(tail) = s.strip_prefix('\u{2028}') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::FF => {
            if let Some(tail) = s.strip_prefix('\x0C') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::VT => {
            if let Some(tail) = s.strip_prefix('\x0B') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::NUL => {
            if let Some(tail) = s.strip_prefix('\0') {
                match_delim_tokens_against_str(rest_tokens, tail, ignore_case)
            } else {
                false
            }
        }
        DelimToken::NL => {
            if let Some(tail) = s.strip_prefix("\r\n") {
                if match_delim_tokens_against_str(rest_tokens, tail, ignore_case) {
                    return true;
                }
            }
            if let Some(tail) = s
                .strip_prefix('\n')
                .or_else(|| s.strip_prefix('\r'))
                .or_else(|| s.strip_prefix('\u{0085}'))
                .or_else(|| s.strip_prefix('\u{2028}'))
            {
                if match_delim_tokens_against_str(rest_tokens, tail, ignore_case) {
                    return true;
                }
            }
            false
        }
        DelimToken::WSP => {
            let mut chars = s.chars();
            let Some(c) = chars.next() else {
                return false;
            };
            if is_dfdl_whitespace(c) {
                match_delim_tokens_against_str(rest_tokens, chars.as_str(), ignore_case)
            } else {
                false
            }
        }
        DelimToken::WSPPlus => {
            let wsp_count = s.chars().take_while(|&c| is_dfdl_whitespace(c)).count();
            if wsp_count == 0 {
                return false;
            }
            for k in (1..=wsp_count).rev() {
                let split_idx: usize = s.chars().take(k).map(|c| c.len_utf8()).sum();
                let tail = s.get(split_idx..).unwrap_or("");
                if match_delim_tokens_against_str(rest_tokens, tail, ignore_case) {
                    return true;
                }
            }
            false
        }
        DelimToken::WSPStar => {
            let wsp_count = s.chars().take_while(|&c| is_dfdl_whitespace(c)).count();
            for k in (0..=wsp_count).rev() {
                let split_idx: usize = s.chars().take(k).map(|c| c.len_utf8()).sum();
                let tail = s.get(split_idx..).unwrap_or("");
                if match_delim_tokens_against_str(rest_tokens, tail, ignore_case) {
                    return true;
                }
            }
            false
        }
    }
}

/// Returns true if a Unicode character is recognized as DFDL whitespace per DFDL §6.3.1.2.
#[inline]
pub(crate) fn is_dfdl_whitespace(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\u{0085}' || c == '\u{00A0}'
}


#[cfg(test)]
mod tests;
