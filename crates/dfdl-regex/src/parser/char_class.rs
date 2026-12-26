//! Character class `[...]` parsing, POSIX brackets, intersection (`&&`), and XSD subtraction (`-[...]`).
//!
//! # Architecture Role
//!
//! This module implements the character-class sub-parser for `Parser<'a>` (invoked by
//! `parse_atom` whenever an opening `[` is encountered). It parses the full character-class
//! grammar into a normalized `ClassUnicode` set of Unicode scalar ranges wrapped in
//! `AstNode::Class`.
//!
//! # Supported Constructs
//!
//! - Positive (`[...]`) and negated (`[^...]`) character classes, including a leading literal
//!   `]` immediately after `[` or `[^`.
//! - Character ranges (`a-z`), single-character escapes (`\n`, `\xNN`, `\uNNNN`, `\cX`,
//!   `\0nnn`, escaped punctuation), `\Q...\E` quoted literals, and class-yielding escapes
//!   (`\d`, `\D`, `\w`, `\W`, `\s`, `\S`, `\h`, `\H`, `\v`, `\V`, `\p{...}`, `\P{...}`).
//! - Nested union classes (`[a-z[0-9]]`) and UTS #18 / POSIX brackets (`[:alpha:]`, `[:^digit:]`).
//! - UTS #18 intersection (`&&`, lower precedence than union) and W3C XML Schema 1.0
//!   character class subtraction (`-[...]`).
//! - Eager `UNICODE_CASE` simple case folding when `(?i)` is active and whitespace/comment
//!   skipping when `(?x)` is active.
//!
//! # Key Invariants
//!
//! - **Balanced nesting**: Every `[` (outer, nested union, or XSD subtraction) enters
//!   `Parser::enter_nesting` and balances it with `Parser::exit_nesting` on both success and
//!   error paths, enforcing `max_nesting_depth`.
//! - **Operator precedence**: Union and `-[...]` subtraction bind tighter than `&&`
//!   intersection, which folds left-to-right across `&`-separated union accumulators.
//! - **Outer negation scope**: A leading `^` negates the entire resolved class (after all
//!   unions, subtractions, and intersections) rather than individual items.
//! - **0-based byte offsets**: All diagnostic offsets reported in `RegexError` are 0-based
//!   UTF-8 byte indices into the source pattern string.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — DFDL regular expression properties
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Regular Expression syntax, UTS #18 Level 1 character classes, intersection, and `UNICODE_CASE`
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — XML Schema `xs:pattern` character class subtraction (`-[...]`)

use alloc::format;
use alloc::string::String;
use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};

use super::Parser;
use crate::ast::{AstNode, Flags};
use crate::error::RegexError;
use crate::unicode::{case_fold_class, resolve_posix_class, single_char_class};

impl<'a> Parser<'a> {
    /// Parses a character class `[...]` into an `AstNode::Class` node.
    ///
    /// Serves as the entry point from `parse_atom` when the cursor points at `[`. Delegates the
    /// recursive class-body grammar—including negation (`^`), nested `[...]` unions, POSIX
    /// `[:...:]` brackets, `&&` intersection, and XSD `-[...]` subtraction—to `parse_class_inner`.
    ///
    /// # Arguments
    ///
    /// * `flags` - Active lexical `Flags` at the `[` token (`case_insensitive` applies
    ///   `UNICODE_CASE` folding; `comments` skips `(?x)` whitespace and `# ...` line comments).
    ///
    /// # Returns
    ///
    /// `Ok(AstNode::Class(ClassUnicode))` containing the resolved, sorted Unicode scalar ranges.
    ///
    /// # Errors
    ///
    /// * `RegexError::syntax` if `[` is unclosed, a range is reversed/incomplete, or an escape
    ///   sequence is malformed.
    /// * `RegexError::disallowed` if a Table 68 forbidden escape (`\N`, `\X`, `\U`, `\p{java...}`)
    ///   appears inside the class.
    /// * `RegexError::unicode_property` if a `\p{...}`, `\P{...}`, or `[:...:]` class is unknown.
    /// * `RegexError::nesting_limit` if nested `[...]` depth exceeds `max_depth`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Character classes and UTS #18 extensions
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — Character class expressions and subtraction
    pub(super) fn parse_char_class(&mut self, flags: Flags) -> Result<AstNode, RegexError> {
        let cls = self.parse_class_inner(flags)?;
        Ok(AstNode::Class(cls))
    }

    /// Recursively parses a `[...]` character class body into a `ClassUnicode` set.
    ///
    /// Evaluates union, XSD subtraction (`-[...]`), and `&&` intersection according to the
    /// precedence hierarchy:
    ///
    /// ```text
    /// class      := '[' '^'? union_expr ( '&&' union_expr )* ']'
    /// union_expr := ( item | range | nested_class | posix_bracket | '-' '[' ... ']' )*
    /// ```
    ///
    /// A 1-item lookahead (`pending_range_start`) delays committing a literal or single-char
    /// escape until the following token is inspected for `-` (forming a `start-end` range).
    ///
    /// # Arguments
    ///
    /// * `flags` - Active lexical `Flags` inherited from the enclosing pattern or group.
    ///
    /// # Returns
    ///
    /// `Ok(ClassUnicode)` representing the fully folded (and, if `^` was present, negated)
    /// set of matching Unicode scalar values.
    ///
    /// # Errors
    ///
    /// * `RegexError::nesting_limit` if entering `[` exceeds `self.max_depth`.
    /// * `RegexError::syntax` for unclosed `[`, trailing `\`, or invalid ranges/escapes.
    /// * `RegexError::disallowed` or `RegexError::unicode_property` from nested escapes/POSIX classes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Nested classes, `&&` intersection, and `UNICODE_CASE`
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — Character class subtraction (`-[...]`)
    fn parse_class_inner(&mut self, flags: Flags) -> Result<ClassUnicode, RegexError> {
        // Save the 0-based byte offset of '[' for unclosed-class and nesting-limit diagnostics.
        let open_offset = self.pos;
        let _ = self.next_char(); // consume '['
        self.enter_nesting(open_offset)?;

        // Run body inside a closure so exit_nesting() is guaranteed on both Ok and Err returns.
        let result = (|| -> Result<ClassUnicode, RegexError> {
            // In (?x) mode, whitespace/comments between '[' and '^' are ignored before checking negation.
            self.skip_comments(flags);
            let mut negated = if self.peek_char() == Some('^') {
                let _ = self.next_char();
                true
            } else {
                false
            };

            // Left-hand intersection accumulator across `&&` boundaries (`None` before first `&&`).
            let mut intersected: Option<ClassUnicode> = None;
            // Active union/subtraction accumulator for the current `&&`-delimited branch.
            let mut current = ClassUnicode::empty();
            // True only before any item has been consumed; allows leading `]` as a literal char.
            let mut is_first_item = true;
            // Buffered single character (with its 0-based byte offset) that may start a `c1-c2` range.
            let mut pending_range_start: Option<(char, usize)> = None;

            loop {
                self.skip_comments(flags);
                let item_offset = self.pos;
                let Some(ch) = self.peek_char() else {
                    // Reached EOF before finding the matching closing `]`.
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
                    // Flush any buffered literal before closing the class (e.g. `[a]`).
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char();
                    break;
                }

                // XML Schema character class subtraction `-[...]` (Appendix F, XSD 1.0 flavor only; `AUD-M10`).
                // Per XSD 1.0 Appendix F, outer negation applies BEFORE `-[...]` subtraction (`AUD-H16`).
                if self.flavor == super::RegexFlavor::Xsd10 && ch == '-' && self.starts_with("-[") {
                    // Flush any buffered char preceding `-[...]` so it stays in the minuend class.
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char(); // consume '-'
                    let sub_cls = self.parse_class_inner(flags)?;
                    if negated && intersected.is_none() {
                        current.negate();
                        negated = false;
                    }
                    current.difference(&sub_cls);
                    is_first_item = false;
                    continue;
                }

                // Intersection operator `&&` has lower precedence than union.
                if ch == '&' && self.starts_with("&&") {
                    // Commit any trailing item on the left-hand side of `&&` before intersecting.
                    if let Some((start_ch, _)) = pending_range_start.take() {
                        self.push_class_char(&mut current, start_ch, flags)?;
                    }
                    let _ = self.next_char();
                    let _ = self.next_char();
                    is_first_item = false;
                    // Fold `current` into the running left-associative intersection accumulator.
                    intersected = Some(match intersected {
                        None => current,
                        Some(mut prev) => {
                            prev.intersect(&current);
                            prev
                        }
                    });
                    // Reset `current` to collect the next `&&`-separated union operand.
                    current = ClassUnicode::empty();
                    continue;
                }

                // Resolve any previously buffered character now that the next token is known.
                if let Some((start_ch, start_off)) = pending_range_start.take() {
                    if ch == '-' {
                        // Confirmed `start_ch-...` range (or trailing `start_ch-` before `]`/`&&`).
                        self.parse_class_range(&mut current, start_ch, start_off, flags)?;
                        continue;
                    }
                    // Next token is not `-`, so emit `start_ch` as a standalone class member.
                    self.push_class_char(&mut current, start_ch, flags)?;
                }

                is_first_item = false;
                match ch {
                    '[' => {
                        // Probe POSIX `[:name:]` before falling back to a nested `[...]` union class.
                        if let Some(posix_cls) = self.try_parse_posix_bracket(flags)? {
                            current.union(&posix_cls);
                        } else {
                            let nested = self.parse_class_inner(flags)?;
                            current.union(&nested);
                        }
                    }
                    '\\' => {
                        // Class escapes (`\d`, `\p{...}`) and `\Q...\E` return None; single-char escapes buffer.
                        pending_range_start =
                            self.parse_class_escape_item(&mut current, item_offset, flags)?;
                    }
                    lit => {
                        // Buffer literal scalar value in case the next non-comment char is `-`.
                        let _ = self.next_char();
                        pending_range_start = Some((lit, item_offset));
                    }
                }
            }

            // Defensive flush in case the loop exits with a buffered char still pending.
            if let Some((start_ch, _)) = pending_range_start.take() {
                self.push_class_char(&mut current, start_ch, flags)?;
            }

            // Finalize any active `&&` intersection by intersecting with the trailing union branch.
            let mut final_cls = match intersected {
                None => current,
                Some(mut prev) => {
                    prev.intersect(&current);
                    prev
                }
            };

            // Apply outer `^` negation once across the complete intersected/subtracted set.
            if negated {
                final_cls.negate();
            }

            Ok(final_cls)
        })();

        // Always restore parser nesting depth before propagating the result.
        self.exit_nesting();
        result
    }

    /// Parses the `-<end>` tail of a character range inside `[...]` and unions it into `current`.
    ///
    /// Expects `self.pos` to point at `'-'` and `start_ch` to have already been consumed.
    /// When `'-'` is immediately followed (ignoring `(?x)` comments) by `]`, `&&`, or EOF, it is
    /// not a range operator; instead, `start_ch` and `'-'` are both pushed as literal members and
    /// the delimiter/EOF is left unconsumed for the outer loop.
    ///
    /// # Arguments
    ///
    /// * `current` - Active `ClassUnicode` union accumulator receiving the range or literals.
    /// * `start_ch` - Lower-bound Unicode scalar value of the candidate range.
    /// * `start_off` - 0-based UTF-8 byte offset of `start_ch`, used for reversed-range errors.
    /// * `flags` - Active lexical `Flags` (`case_insensitive` folds the range; `comments` skips
    ///   `(?x)` whitespace after `-` when probing for a trailing dash).
    ///
    /// # Returns
    ///
    /// `Ok(())` after adding either the folded range `[start_ch..=end_ch]` or literal `start_ch` and `'-'`.
    ///
    /// # Errors
    ///
    /// * `RegexError::syntax` if `end_ch < start_ch` in Unicode scalar order or the endpoint is invalid.
    /// * `RegexError::disallowed` if the endpoint uses a disallowed Table 68 escape.
    /// * `RegexError::compilation_failed` if `UNICODE_CASE` folding fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Character ranges and `UNICODE_CASE`
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — `charRange` code point ordering
    fn parse_class_range(
        &mut self,
        current: &mut ClassUnicode,
        start_ch: char,
        start_off: usize,
        flags: Flags,
    ) -> Result<(), RegexError> {
        // Save the byte offset of `-` so we can rewind past any (?x) comments on trailing dash.
        let dash_saved = self.pos;
        let _ = self.next_char();
        self.skip_comments(flags);
        // Trailing `-` before `]`, `&&`, or EOF acts as a literal `-` rather than a range operator.
        if matches!(self.peek_char(), Some(']'))
            || self.starts_with("&&")
            || self.peek_char().is_none()
        {
            // Rewind to `-`, consume only `-`, and emit both `start_ch` and `'-'` as literals.
            self.pos = dash_saved;
            self.push_class_char(current, start_ch, flags)?;
            let _ = self.next_char(); // '-'
            self.push_class_char(current, '-', flags)?;
            return Ok(());
        }
        // Parse the right endpoint scalar and enforce ascending Unicode scalar ordering.
        let end_ch = self.parse_class_range_endpoint()?;
        if end_ch < start_ch {
            return Err(RegexError::syntax(
                format!("Illegal character range '{start_ch}-{end_ch}' near index {start_off}"),
                Some(start_off),
            ));
        }
        // Materialize the inclusive scalar range and apply UNICODE_CASE folding if (?i) is active.
        let mut range_cls = ClassUnicode::new([ClassUnicodeRange::new(start_ch, end_ch)]);
        if flags.case_insensitive {
            case_fold_class(&mut range_cls)?;
        }
        current.union(&range_cls);
        Ok(())
    }

    /// Parses an escape item starting with `\` inside a character class `[...]`.
    ///
    /// Dispatches among three escape categories allowed in `[...]`:
    /// 1. `\Q...\E` quoted literals — every enclosed character is pushed individually into
    ///    `current` (cannot start a range).
    /// 2. Class-yielding escapes (`\d`, `\w`, `\s`, `\h`, `\v`, `\p{...}`, `\P{...}`) — resolved,
    ///    optionally case-folded, and unioned into `current` (cannot start a range).
    /// 3. Single-character escapes (`\n`, `\xNN`, `\uNNNN`, `\cX`, `\0nnn`, `\-`, `\]`, etc.) —
    ///    returned as `Some((ch, item_offset))` so the caller can form a range if `-` follows.
    ///
    /// # Arguments
    ///
    /// * `current` - Active `ClassUnicode` union accumulator.
    /// * `item_offset` - 0-based UTF-8 byte offset of the leading `\` for diagnostics.
    /// * `flags` - Active lexical `Flags` governing `UNICODE_CASE` folding.
    ///
    /// # Returns
    ///
    /// * `Ok(Some((lit, item_offset)))` for a single-character escape eligible as a range start.
    /// * `Ok(None)` when `\Q...\E` or a class-yielding escape was already merged into `current`.
    ///
    /// # Errors
    ///
    /// * `RegexError::syntax` on trailing `\` at EOF or illegal escape syntax.
    /// * `RegexError::disallowed` on DFDL Table 68 forbidden escapes (`\N`, `\X`, `\U`, `\p{java...}`).
    /// * `RegexError::unicode_property` on unknown `\p{...}` / `\P{...}` properties.
    /// * `RegexError::compilation_failed` if `UNICODE_CASE` folding fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Escapes and `\Q...\E` inside character classes
    fn parse_class_escape_item(
        &mut self,
        current: &mut ClassUnicode,
        item_offset: usize,
        flags: Flags,
    ) -> Result<Option<(char, usize)>, RegexError> {
        let _ = self.next_char(); // consume '\'
        let Some(esc_ch) = self.peek_char() else {
            // Pattern ended immediately after `\` inside `[...]`.
            return Err(RegexError::syntax(
                format!("Trailing backslash inside character class near index {item_offset}"),
                Some(item_offset),
            ));
        };
        if esc_ch == 'Q' {
            if self.flavor == super::RegexFlavor::Xsd10 {
                return Err(RegexError::disallowed(
                    "Quoted literals \\Q...\\E are not supported in W3C XML Schema xs:pattern facets",
                    item_offset,
                ));
            }
            // Quoted literal `\Q...\E`: push each character literally; never starts a range.
            let _ = self.next_char();
            let quoted = self.read_quoted_literal();
            for qc in quoted {
                self.push_class_char(current, qc, flags)?;
            }
            Ok(None)
        } else if let Some(mut esc_cls) = self.try_parse_escape_class(item_offset, esc_ch)? {
            // Predefined or Unicode property class escape: fold if (?i) and merge into `current`.
            if flags.case_insensitive {
                case_fold_class(&mut esc_cls)?;
            }
            current.union(&esc_cls);
            Ok(None)
        } else {
            // Single-character escape: return to outer loop so `esc-end` ranges work.
            let lit = self.parse_single_char_escape_after_backslash(item_offset)?;
            Ok(Some((lit, item_offset)))
        }
    }

    /// Parses the right endpoint character of a `start-end` range inside `[...]`.
    ///
    /// Expects `self.pos` to be positioned immediately after the range's `-` (and any `(?x)`
    /// comments). Rejects shorthand or property class escapes (`\d`, `\w`, `\s`, `\h`, `\v`, `\p`,
    /// `\P` and their uppercase negations) because a character class cannot serve as a range
    /// endpoint.
    ///
    /// # Returns
    ///
    /// `Ok(char)` containing the decoded upper-bound Unicode scalar value of the range.
    ///
    /// # Errors
    ///
    /// * `RegexError::syntax` if EOF is reached immediately, a class escape follows `-`, or a
    ///   single-character escape is malformed.
    /// * `RegexError::disallowed` if a Table 68 forbidden escape (`\N`, `\X`, `\U`) is used.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Character class ranges
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — Single-character range endpoints
    fn parse_class_range_endpoint(&mut self) -> Result<char, RegexError> {
        // Capture 0-based byte offset for incomplete-range and invalid-escape diagnostics.
        let off = self.pos;
        let Some(ch) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Incomplete character range near index {off}"),
                Some(off),
            ));
        };
        if ch == '\\' {
            let _ = self.next_char();
            // Reject multi-character class escapes as range endpoints (`a-\d`, `a-\p{L}`, etc.).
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
            // Plain literal scalar endpoint.
            let _ = self.next_char();
            Ok(ch)
        }
    }

    /// Inserts a single character into `cls`, applying `UNICODE_CASE` folding if enabled.
    ///
    /// # Arguments
    ///
    /// * `cls` - Target `ClassUnicode` set to mutate via union.
    /// * `ch` - Unicode scalar value to insert.
    /// * `flags` - Active lexical `Flags`; when `flags.case_insensitive` is `true`, simple
    ///   Unicode case folding expands `ch` to all case-equivalent scalar values before unioning.
    ///
    /// # Returns
    ///
    /// `Ok(())` once `ch` (and its case-folded equivalents, if any) has been added to `cls`.
    ///
    /// # Errors
    ///
    /// * `RegexError::compilation_failed` if `case_fold_class` fails to load Unicode fold tables.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — `UNICODE_CASE` case-insensitive matching
    fn push_class_char(
        &self,
        cls: &mut ClassUnicode,
        ch: char,
        flags: Flags,
    ) -> Result<(), RegexError> {
        // Construct a single-scalar class so case folding can expand it uniformly.
        let mut single = single_char_class(ch);
        if flags.case_insensitive {
            case_fold_class(&mut single)?;
        }
        cls.union(&single);
        Ok(())
    }

    /// Attempts to parse a POSIX bracket expression `[:name:]` or `[:^name:]` starting at `[`.
    ///
    /// Probes for the `[:` prefix without advancing `self.pos` when absent, allowing the caller
    /// to interpret `[` as a nested union character class instead. Leading and trailing whitespace
    /// around `name` is trimmed before lookup via `resolve_posix_class`. When `(?i)` is active,
    /// `UNICODE_CASE` folding is applied before `^` negation so `[:^lower:]` excludes uppercase
    /// equivalents as well.
    ///
    /// # Arguments
    ///
    /// * `flags` - Active lexical `Flags` (`case_insensitive` triggers `UNICODE_CASE` folding).
    ///
    /// # Returns
    ///
    /// * `Ok(Some(ClassUnicode))` if a `[:...:]` expression was parsed and resolved.
    /// * `Ok(None)` if the cursor does not start with `[:` (cursor remains unchanged).
    ///
    /// # Errors
    ///
    /// * `RegexError::syntax` if `[:` is not closed by `:]` before EOF.
    /// * `RegexError::unicode_property` if the trimmed POSIX class name is unrecognized.
    /// * `RegexError::compilation_failed` if `UNICODE_CASE` folding fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — UTS #18 Annex C POSIX classes under `UNICODE_CHARACTER_CLASS`
    fn try_parse_posix_bracket(
        &mut self,
        flags: Flags,
    ) -> Result<Option<ClassUnicode>, RegexError> {
        // Only treat `[` as a POSIX bracket when immediately followed by `:`.
        if !self.starts_with("[:") {
            return Ok(None);
        }
        let bracket_off = self.pos;
        let _ = self.next_char(); // '['
        let _ = self.next_char(); // ':'
                                  // Check optional `^` negation marker (`[:^name:]`).
        let negated = if self.peek_char() == Some('^') {
            let _ = self.next_char();
            true
        } else {
            false
        };

        // Accumulate characters of the POSIX class identifier up to closing `:]`.
        let mut name = String::new();
        loop {
            if self.starts_with(":]") {
                let _ = self.next_char();
                let _ = self.next_char();
                break;
            }
            let Some(c) = self.next_char() else {
                // Reached EOF without finding `:]`.
                return Err(RegexError::syntax(
                    format!("Unclosed POSIX character class near index {bracket_off}"),
                    Some(bracket_off),
                ));
            };
            name.push(c);
        }

        // Resolve POSIX class under UTS #18 Annex C / Java UNICODE_CHARACTER_CLASS rules.
        let mut cls = resolve_posix_class(name.trim()).ok_or_else(|| {
            RegexError::unicode_property(
                format!("Unknown POSIX character class '[:{name}:]' near index {bracket_off}"),
                bracket_off,
            )
        })?;

        // Apply case folding before negation so `(?i)` with `[:^lower:]` excludes uppercase too.
        if flags.case_insensitive {
            case_fold_class(&mut cls)?;
        }
        if negated {
            cls.negate();
        }
        Ok(Some(cls))
    }
}
