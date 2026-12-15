//! Character class `[...]` parsing, POSIX brackets, intersection (`&&`), and XSD subtraction (`-[...]`).
//!
//! Normative reference: [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

use alloc::format;
use alloc::string::String;
use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};

use super::Parser;
use crate::ast::{AstNode, Flags};
use crate::error::RegexError;
use crate::unicode::{case_fold_class, resolve_posix_class, single_char_class};

impl<'a> Parser<'a> {
    /// Parses a character class `[...]` supporting negation, nested `[...]`, and `&&` intersection.
    pub(super) fn parse_char_class(&mut self, flags: Flags) -> Result<AstNode, RegexError> {
        let cls = self.parse_class_inner(flags)?;
        Ok(AstNode::Class(cls))
    }

    /// Inner recursive parser for `[...]`, allowing nested union/intersection inside outer classes.
    fn parse_class_inner(&mut self, flags: Flags) -> Result<ClassUnicode, RegexError> {
        let open_offset = self.pos;
        let _ = self.next_char(); // consume '['
        self.enter_nesting(open_offset)?;

        let result = (|| -> Result<ClassUnicode, RegexError> {
            self.skip_comments(flags);
            let negated = if self.peek_char() == Some('^') {
                let _ = self.next_char();
                true
            } else {
                false
            };

            let mut intersected: Option<ClassUnicode> = None;
            let mut current = ClassUnicode::empty();
            let mut is_first_item = true;
            let mut pending_range_start: Option<(char, usize)> = None;

            loop {
                self.skip_comments(flags);
                let item_offset = self.pos;
                let Some(ch) = self.peek_char() else {
                    return Err(RegexError::syntax(
                        format!("Unclosed character class near index {open_offset}"),
                        Some(open_offset),
                    ));
                };

                // Leading ']' immediately after '[' or '[^' is treated as literal ']'.
                if ch == ']' {
                    if is_first_item {
                        let _ = self.next_char();
                        is_first_item = false;
                        self.push_class_char(&mut current, ']', flags)?;
                        continue;
                    }
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char();
                    break;
                }

                // XML Schema character class subtraction `-[...]` (Appendix F).
                if ch == '-' && self.starts_with("-[") {
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char(); // consume '-'
                    let sub_cls = self.parse_class_inner(flags)?;
                    current.difference(&sub_cls);
                    is_first_item = false;
                    continue;
                }

                // Intersection operator `&&` has lower precedence than union.
                if ch == '&' && self.starts_with("&&") {
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char();
                    let _ = self.next_char();
                    is_first_item = false;
                    intersected = Some(match intersected {
                        None => current,
                        Some(mut prev) => {
                            prev.intersect(&current);
                            prev
                        }
                    });
                    current = ClassUnicode::empty();
                    continue;
                }

                if let Some((start_ch, start_off)) = pending_range_start.take() {
                    if ch == '-' {
                        self.parse_class_range(&mut current, start_ch, start_off, flags)?;
                        continue;
                    }
                    self.push_class_char(&mut current, start_ch, flags)?;
                }

                is_first_item = false;
                match ch {
                    '[' => {
                        if let Some(posix_cls) = self.try_parse_posix_bracket(flags)? {
                            current.union(&posix_cls);
                        } else {
                            let nested = self.parse_class_inner(flags)?;
                            current.union(&nested);
                        }
                    }
                    '\\' => {
                        pending_range_start =
                            self.parse_class_escape_item(&mut current, item_offset, flags)?;
                    }
                    lit => {
                        let _ = self.next_char();
                        pending_range_start = Some((lit, item_offset));
                    }
                }
            }

            if let Some((start_ch, _)) = pending_range_start.take() {
                self.push_class_char(&mut current, start_ch, flags)?;
            }

            let mut final_cls = match intersected {
                None => current,
                Some(mut prev) => {
                    prev.intersect(&current);
                    prev
                }
            };

            if negated {
                final_cls.negate();
            }

            Ok(final_cls)
        })();

        self.exit_nesting();
        result
    }

    fn parse_class_range(
        &mut self,
        current: &mut ClassUnicode,
        start_ch: char,
        start_off: usize,
        flags: Flags,
    ) -> Result<(), RegexError> {
        let dash_saved = self.pos;
        let _ = self.next_char();
        self.skip_comments(flags);
        if matches!(self.peek_char(), Some(']'))
            || self.starts_with("&&")
            || self.peek_char().is_none()
        {
            self.pos = dash_saved;
            self.push_class_char(current, start_ch, flags)?;
            let _ = self.next_char(); // '-'
            self.push_class_char(current, '-', flags)?;
            return Ok(());
        }
        let end_ch = self.parse_class_range_endpoint()?;
        if end_ch < start_ch {
            return Err(RegexError::syntax(
                format!("Illegal character range '{start_ch}-{end_ch}' near index {start_off}"),
                Some(start_off),
            ));
        }
        let mut range_cls = ClassUnicode::new([ClassUnicodeRange::new(start_ch, end_ch)]);
        if flags.case_insensitive {
            case_fold_class(&mut range_cls)?;
        }
        current.union(&range_cls);
        Ok(())
    }

    fn parse_class_escape_item(
        &mut self,
        current: &mut ClassUnicode,
        item_offset: usize,
        flags: Flags,
    ) -> Result<Option<(char, usize)>, RegexError> {
        let _ = self.next_char(); // consume '\'
        let Some(esc_ch) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Trailing backslash inside character class near index {item_offset}"),
                Some(item_offset),
            ));
        };
        if esc_ch == 'Q' {
            let _ = self.next_char();
            let quoted = self.read_quoted_literal();
            for qc in quoted {
                self.push_class_char(current, qc, flags)?;
            }
            Ok(None)
        } else if let Some(mut esc_cls) = self.try_parse_escape_class(item_offset, esc_ch)? {
            if flags.case_insensitive {
                case_fold_class(&mut esc_cls)?;
            }
            current.union(&esc_cls);
            Ok(None)
        } else {
            let lit = self.parse_single_char_escape_after_backslash(item_offset)?;
            Ok(Some((lit, item_offset)))
        }
    }

    /// Parses the right endpoint character of a `start-end` range inside `[...]`.
    fn parse_class_range_endpoint(&mut self) -> Result<char, RegexError> {
        let off = self.pos;
        let Some(ch) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Incomplete character range near index {off}"),
                Some(off),
            ));
        };
        if ch == '\\' {
            let _ = self.next_char();
            if self.peek_char().is_some_and(|c| {
                matches!(
                    c,
                    'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'h' | 'H' | 'v' | 'V' | 'p' | 'P'
                )
            }) {
                return Err(RegexError::syntax(
                    format!("Character class escape cannot end a range near index {off}"),
                    Some(off),
                ));
            }
            self.parse_single_char_escape_after_backslash(off)
        } else {
            let _ = self.next_char();
            Ok(ch)
        }
    }

    /// Inserts a single character into `cls`, applying `UNICODE_CASE` folding if enabled.
    fn push_class_char(
        &self,
        cls: &mut ClassUnicode,
        ch: char,
        flags: Flags,
    ) -> Result<(), RegexError> {
        let mut single = single_char_class(ch);
        if flags.case_insensitive {
            case_fold_class(&mut single)?;
        }
        cls.union(&single);
        Ok(())
    }

    /// Attempts to parse a POSIX bracket expression `[:name:]` or `[:^name:]` starting at `[`.
    fn try_parse_posix_bracket(
        &mut self,
        flags: Flags,
    ) -> Result<Option<ClassUnicode>, RegexError> {
        if !self.starts_with("[:") {
            return Ok(None);
        }
        let bracket_off = self.pos;
        let _ = self.next_char(); // '['
        let _ = self.next_char(); // ':'
        let negated = if self.peek_char() == Some('^') {
            let _ = self.next_char();
            true
        } else {
            false
        };

        let mut name = String::new();
        loop {
            if self.starts_with(":]") {
                let _ = self.next_char();
                let _ = self.next_char();
                break;
            }
            let Some(c) = self.next_char() else {
                return Err(RegexError::syntax(
                    format!("Unclosed POSIX character class near index {bracket_off}"),
                    Some(bracket_off),
                ));
            };
            name.push(c);
        }

        let mut cls = resolve_posix_class(name.trim()).ok_or_else(|| {
            RegexError::unicode_property(
                format!("Unknown POSIX character class '[:{name}:]' near index {bracket_off}"),
                bracket_off,
            )
        })?;

        if flags.case_insensitive {
            case_fold_class(&mut cls)?;
        }
        if negated {
            cls.negate();
        }
        Ok(Some(cls))
    }
}
