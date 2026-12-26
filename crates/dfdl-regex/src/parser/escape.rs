//! Escape sequence, backreference, quoted-literal, and Unicode property parsing for DFDL Section 19 regexes.
//!
//! # Purpose and Architecture
//! This module implements the escape-related productions of the recursive-descent `Parser` in
//! [`super`]. It is invoked from two contexts:
//! - Atom position outside `[...]`, via `parse_escape_atom`, which handles quoted literals
//!   (`\Q...\E`), anchors (`\A`, `\z`, `\Z`, `\G`, `\b`, `\B`), numeric and named backreferences
//!   (`\1`..`\n`, `\k<name>`), shorthand/Unicode character classes, and single-character escapes.
//! - Character class position inside `[...]`, via `char_class`, which reuses
//!   `try_parse_escape_class`, `read_quoted_literal`, and `parse_single_char_escape_after_backslash`.
//!
//! # Key Invariants
//! - `esc_offset` and `self.pos` are always byte indices on valid UTF-8 scalar boundaries of `self.src`.
//! - Constructs disallowed by DFDL Section 19 Table 68 (`\N`, `\X`, `\U`) fail immediately with
//!   `RegexError::disallowed` both outside and inside character classes.
//! - Word-class shorthands (`\w`, `\W`) emit `RegexWarning::WordClassPortability` at `esc_offset`
//!   because DFDL flags their behavior across Unicode/regex engines.
//! - Active `Flags::case_insensitive` folds parsed `ClassUnicode` sets via `case_fold_class` and
//!   propagates to `AstNode::Literal`, `AstNode::Backref`, and `AstNode::NamedBackref`.
//! - UTF-16 surrogate pairs (`\uD800`..`\uDBFF` followed by `\uDC00`..`\uDFFF`) are combined into
//!   a single Unicode scalar value, whereas lone surrogates are rejected.
//!
//! # Normative References
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
//! - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use regex_syntax::hir::ClassUnicode;

use super::Parser;
use crate::ast::{AnchorKind, AstNode, Flags};
use crate::error::{RegexError, RegexWarning};
use crate::unicode::{
    case_fold_class, horizontal_space, perl_digit, perl_space, perl_word, resolve_unicode_property,
    vertical_space,
};

impl<'a> Parser<'a> {
    /// Parses an escape sequence outside character classes (`[...]`).
    ///
    /// Expects `self.pos` to point at the leading backslash (`\`). Dispatches in precedence order:
    /// quoted literal (`\Q...\E`), Table 68 disallowed escapes (`\N`, `\X`, `\U`), zero-width
    /// anchors, numeric backreferences, named backreferences (`\k<name>`), shorthand or Unicode
    /// property classes, and finally single-character escapes.
    ///
    /// # Arguments
    /// - `flags`: Active inline regex flags; `flags.case_insensitive` folds any resulting character
    ///   class and tags produced literal or backreference AST nodes.
    ///
    /// # Returns
    /// The parsed `AstNode` representing the escape atom.
    ///
    /// # Errors
    /// Returns `RegexError` if the backslash is trailing at EOF, the escape is disallowed by DFDL
    /// Section 19 Table 68, a backreference or Unicode property is malformed, or case-folding fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    pub(super) fn parse_escape_atom(&mut self, flags: Flags) -> Result<AstNode, RegexError> {
        // Record the byte offset of '\' so all diagnostics point to the start of the escape.
        let esc_offset = self.pos;
        let _ = self.next_char(); // consume '\'
                                  // Fail early if '\' appears at the very end of the pattern.
        let Some(ch) = self.peek_char() else {
            return Err(RegexError::syntax(
                format!("Trailing backslash near index {esc_offset}"),
                Some(esc_offset),
            ));
        };

        // Handle '\Q...\E' before other escapes so all enclosed characters remain literal.
        // Reject under XSD 1.0 Appendix F where `\Q...\E` is not part of the grammar (`R2-H02`).
        if ch == 'Q' {
            if self.flavor == super::RegexFlavor::Xsd10 {
                return Err(RegexError::disallowed(
                    "Quoted literals \\Q...\\E are not supported in W3C XML Schema xs:pattern facets",
                    esc_offset,
                ));
            }
            return Ok(self.parse_quoted_literal_atom(flags));
        }
        // Reject ICU/Perl escapes explicitly forbidden by DFDL Section 19 Table 68.
        if matches!(ch, 'N' | 'X' | 'U') {
            return Err(RegexError::disallowed(
                format!(
                    "Escape '\\{ch}' near index {esc_offset} is disallowed by DFDL Section 19 Table 68"
                ),
                esc_offset,
            ));
        }

        // Try zero-width escape anchors (\A, \z, \Z, \G, \b, \B) before backreferences.
        if let Some(anchor) = self.try_parse_escape_anchor(ch) {
            return Ok(AstNode::Anchor(anchor));
        }
        // Digits 1..=9 after '\' introduce a numbered backreference (not an octal escape).
        if ('1'..='9').contains(&ch) {
            return self.parse_numeric_backref(ch, esc_offset, flags);
        }
        // '\k<name>' introduces a Java/ICU named backreference.
        if ch == 'k' {
            return self.parse_named_backref(esc_offset, flags);
        }
        // Try shorthand (\d, \s, \w, \h, \v) and Unicode property (\p{...}, \P{...}) classes.
        if let Some(mut cls) = self.try_parse_escape_class(esc_offset, ch)? {
            // Apply case folding when (?i) is active so class matching stays case-insensitive.
            if flags.case_insensitive {
                case_fold_class(&mut cls)?;
            }
            return Ok(AstNode::Class(cls));
        }

        // Fall back to single-character escapes (\n, \xHH, \uHHHH, \0..., \cX, or escaped punctuation).
        let decoded = self.parse_single_char_escape_after_backslash(esc_offset)?;
        Ok(AstNode::Literal {
            ch: decoded,
            case_insensitive: flags.case_insensitive,
        })
    }

    /// Parses a `\Q...\E` quoted literal sequence into an `AstNode`.
    ///
    /// Assumes the leading `\` has been consumed and `'Q'` is currently peeked at `self.pos`.
    /// Returns `AstNode::Empty` for `\Q\E`, a single `AstNode::Literal` for one quoted character,
    /// or `AstNode::Concat` for two or more characters.
    ///
    /// # Arguments
    /// - `flags`: Active flags; propagates `flags.case_insensitive` to each emitted literal.
    ///
    /// # Returns
    /// An `AstNode` matching the quoted sequence verbatim.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn parse_quoted_literal_atom(&mut self, flags: Flags) -> AstNode {
        // Consume 'Q' and read verbatim characters up to '\E' or EOF.
        let _ = self.next_char();
        let quoted = self.read_quoted_literal();
        // An empty quote (\Q\E) matches zero characters without allocating a Concat node.
        if quoted.is_empty() {
            return AstNode::Empty;
        }
        // Lift each quoted character into a literal node with the active case-sensitivity flag.
        let nodes: Vec<AstNode> = quoted
            .into_iter()
            .map(|c| AstNode::Literal {
                ch: c,
                case_insensitive: flags.case_insensitive,
            })
            .collect();
        // Avoid wrapping a single literal in Concat so quantifiers can attach directly if needed.
        if nodes.len() == 1 {
            nodes.into_iter().next().unwrap_or(AstNode::Empty)
        } else {
            AstNode::Concat(nodes)
        }
    }

    /// Attempts to match and consume a zero-width escape anchor after `\`.
    ///
    /// Recognizes `\A` (start of input), `\z` (end of input), `\Z` (end before final terminator),
    /// `\G` (end of previous match), `\b` (word boundary), and `\B` (non-word boundary).
    ///
    /// # Arguments
    /// - `ch`: The character immediately following `\`, peeked without advancing `self.pos`.
    ///
    /// # Returns
    /// `Some(AnchorKind)` after consuming `ch`, or `None` leaving `self.pos` unchanged.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn try_parse_escape_anchor(&mut self, ch: char) -> Option<AnchorKind> {
        // Map recognized anchor letters to AST anchor kinds without consuming unknown letters.
        let anchor = match ch {
            'A' => AnchorKind::StartOfInput,
            'z' => AnchorKind::EndOfInput,
            'Z' => AnchorKind::EndOfInputLine,
            'G' => AnchorKind::EndOfPrevMatch,
            'b' => AnchorKind::WordBoundary,
            'B' => AnchorKind::NonWordBoundary,
            _ => return None,
        };
        // Advance past the matched anchor character only after confirming a match.
        let _ = self.next_char();
        Some(anchor)
    }

    /// Parses a 1-based numeric backreference (`\1`, `\12`, ...) after `\` has been consumed.
    ///
    /// Follows Java/ICU greedy-prefix semantics: consumes additional ASCII digits only while the
    /// extended 1-based group index remains `<= self.capture_count`, leaving any excess trailing
    /// digits in the input stream as literal characters.
    ///
    /// # Arguments
    /// - `first_digit`: The first ASCII digit (`'1'..='9'`) peeked at `self.pos`.
    /// - `esc_offset`: Byte index of the leading `\` for error reporting.
    /// - `flags`: Active flags; `flags.case_insensitive` is stored on `AstNode::Backref`.
    ///
    /// # Returns
    /// `AstNode::Backref` referencing the resolved 1-based capturing group index.
    ///
    /// # Errors
    /// Returns `RegexError::backreference` if `idx > self.capture_count` (i.e., forward reference
    /// or fewer capturing groups exist at this point in the pattern).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn parse_numeric_backref(
        &mut self,
        first_digit: char,
        esc_offset: usize,
        flags: Flags,
    ) -> Result<AstNode, RegexError> {
        // Consume the mandatory leading non-zero digit.
        let _ = self.next_char();
        let mut idx = first_digit.to_digit(10).unwrap_or(1) as usize;
        // Greedily append digits only as long as the resulting index fits an existing group.
        while let Some(next_d) = self.peek_char() {
            let Some(d) = next_d.to_digit(10) else {
                break;
            };
            // Guard against usize overflow on long digit runs.
            let Some(candidate) = idx.checked_mul(10).and_then(|v| v.checked_add(d as usize))
            else {
                break;
            };
            // Stop before consuming digits that would exceed the number of capture groups seen so far.
            if candidate <= self.capture_count {
                idx = candidate;
                let _ = self.next_char();
            } else {
                break;
            }
        }
        // Reject single-digit backreferences like \1 when no capture group has been opened yet.
        if idx > self.capture_count {
            return Err(RegexError::backreference(
                format!(
                    "Backreference '\\{idx}' refers to nonexistent capture group near index {esc_offset}"
                ),
                Some(esc_offset),
            ));
        }
        Ok(AstNode::Backref {
            index: idx,
            case_insensitive: flags.case_insensitive,
        })
    }

    /// Parses a named backreference `\k<name>` after `\` has been consumed.
    ///
    /// Expects `'k'` at `self.pos`, followed immediately by `'<name>'`. Group-name resolution
    /// against declared `(?<name>...)` groups is deferred until `resolve_named_backrefs` at the
    /// end of parsing so forward or nested references can be diagnosed uniformly.
    ///
    /// # Arguments
    /// - `esc_offset`: Byte index of the leading `\` for diagnostics and `AstNode::NamedBackref`.
    /// - `flags`: Active flags; `flags.case_insensitive` is stored on the node.
    ///
    /// # Returns
    /// `AstNode::NamedBackref` carrying the parsed identifier and byte offset.
    ///
    /// # Errors
    /// Returns `RegexError::syntax` if `'<'` does not follow `'k'` or the group name is invalid
    /// or unclosed.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn parse_named_backref(
        &mut self,
        esc_offset: usize,
        flags: Flags,
    ) -> Result<AstNode, RegexError> {
        // Consume 'k' and enforce the opening '<' delimiter of '\k<name>'.
        let _ = self.next_char();
        if self.next_char() != Some('<') {
            return Err(RegexError::syntax(
                format!("Malformed named backreference '\\k' near index {esc_offset}"),
                Some(esc_offset),
            ));
        }
        // Parse the alphanumeric group identifier up to the closing '>'.
        let name = self.read_group_name(esc_offset)?;
        Ok(AstNode::NamedBackref {
            name,
            case_insensitive: flags.case_insensitive,
            offset: esc_offset,
        })
    }

    /// Attempts to parse a class-yielding escape (`\d`, `\w`, `\s`, `\h`, `\v`, `\p{...}`, `\P{...}`).
    ///
    /// Assumes `\` has already been consumed and `ch` is peeked at `self.pos`. Emits
    /// `RegexWarning::WordClassPortability` whenever `\w` or `\W` is encountered, per DFDL
    /// Section 19 portability guidance.
    ///
    /// # Arguments
    /// - `esc_offset`: Byte index of the leading `\` for error and warning diagnostics.
    /// - `ch`: The character immediately after `\`, peeked without advancing `self.pos`.
    ///
    /// # Returns
    /// `Ok(Some(ClassUnicode))` if `ch` starts a character-class escape (consuming its syntax), or
    /// `Ok(None)` without advancing `self.pos` if `ch` denotes another kind of escape.
    ///
    /// # Errors
    /// Returns `RegexError` if `\p`/`\P` has malformed brace syntax or names an unknown Unicode
    /// property, block, or category.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    pub(super) fn try_parse_escape_class(
        &mut self,
        esc_offset: usize,
        ch: char,
    ) -> Result<Option<ClassUnicode>, RegexError> {
        // Dispatch on the class escape letter; negated uppercase variants invert the base class.
        let cls = match ch {
            // Perl decimal digits (\d) and non-digits (\D).
            'd' => {
                let _ = self.next_char();
                perl_digit()
            }
            'D' => {
                let _ = self.next_char();
                let mut c = perl_digit();
                c.negate();
                c
            }
            // Whitespace (\s) and non-whitespace (\S): flavor-specific per `AUD-M10`.
            's' => {
                let _ = self.next_char();
                if self.flavor == super::RegexFlavor::Xsd10 {
                    crate::unicode::xsd_space()
                } else {
                    perl_space()
                }
            }
            'S' => {
                let _ = self.next_char();
                let mut c = if self.flavor == super::RegexFlavor::Xsd10 {
                    crate::unicode::xsd_space()
                } else {
                    perl_space()
                };
                c.negate();
                c
            }
            // Word characters (\w, \W): XSD 1.0 Appendix F vs DFDL §19 (with portability warning).
            'w' => {
                let _ = self.next_char();
                if self.flavor == super::RegexFlavor::Xsd10 {
                    crate::unicode::xsd_word()
                } else {
                    self.warnings
                        .push(RegexWarning::WordClassPortability { offset: esc_offset });
                    perl_word()
                }
            }
            'W' => {
                let _ = self.next_char();
                let mut c = if self.flavor == super::RegexFlavor::Xsd10 {
                    crate::unicode::xsd_word()
                } else {
                    self.warnings
                        .push(RegexWarning::WordClassPortability { offset: esc_offset });
                    perl_word()
                };
                c.negate();
                c
            }
            // XSD 1.0 Appendix F initial name char (\i, \I) and name char (\c, \C) (`AUD-M10`).
            // Under DFDL §19, return `Ok(None)` so `\cX` falls through to Java control escape parsing.
            'i' if self.flavor == super::RegexFlavor::Xsd10 => {
                let _ = self.next_char();
                crate::unicode::xsd_name_start_char()
            }
            'I' if self.flavor == super::RegexFlavor::Xsd10 => {
                let _ = self.next_char();
                let mut c = crate::unicode::xsd_name_start_char();
                c.negate();
                c
            }
            'c' if self.flavor == super::RegexFlavor::Xsd10 => {
                let _ = self.next_char();
                crate::unicode::xsd_name_char()
            }
            'C' if self.flavor == super::RegexFlavor::Xsd10 => {
                let _ = self.next_char();
                let mut c = crate::unicode::xsd_name_char();
                c.negate();
                c
            }
            // Horizontal whitespace (\h, \H) and vertical whitespace (\v, \V).
            // Not defined in W3C XML Schema 1.0 Part 2 Appendix F (`R2-H02`).
            'h' | 'H' | 'v' | 'V' if self.flavor == super::RegexFlavor::Xsd10 => {
                return Err(RegexError::disallowed(
                    "Horizontal/vertical whitespace escapes (\\h, \\H, \\v, \\V) are not supported in W3C XML Schema xs:pattern facets",
                    esc_offset,
                ));
            }
            'h' => {
                let _ = self.next_char();
                horizontal_space()
            }
            'H' => {
                let _ = self.next_char();
                let mut c = horizontal_space();
                c.negate();
                c
            }
            'v' => {
                let _ = self.next_char();
                vertical_space()
            }
            'V' => {
                let _ = self.next_char();
                let mut c = vertical_space();
                c.negate();
                c
            }
            // Unicode property escapes: \p{...} (positive) and \P{...} (negated).
            'p' | 'P' => {
                let negated = ch == 'P';
                let _ = self.next_char();
                let prop_name = self.parse_unicode_property_name(ch, esc_offset)?;
                resolve_unicode_property(&prop_name, negated, esc_offset)?
            }
            // Non-class escape: leave self.pos untouched so caller can handle it.
            _ => return Ok(None),
        };
        Ok(Some(cls))
    }

    /// Reads the property name of a `\p` or `\P` Unicode property escape.
    ///
    /// Supports both braced forms (`\p{IsBasicLatin}`, `\p{Lu}`) and single-letter shorthand forms
    /// (`\pL`, `\pN`) after `'p'` or `'P'` has already been consumed.
    ///
    /// # Arguments
    /// - `ch`: Either `'p'` or `'P'`, used in syntax error messages.
    /// - `esc_offset`: Byte index of the leading `\` for diagnostics.
    ///
    /// # Returns
    /// The extracted property identifier string (without surrounding braces).
    ///
    /// # Errors
    /// Returns `RegexError::syntax` if `{` is unclosed before EOF or if no character follows `\p`/`\P`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    fn parse_unicode_property_name(
        &mut self,
        ch: char,
        esc_offset: usize,
    ) -> Result<String, RegexError> {
        // Braced property syntax: consume '{', collect characters until '}'.
        if self.peek_char() == Some('{') {
            let _ = self.next_char();
            let mut name = String::new();
            loop {
                let Some(inner) = self.next_char() else {
                    return Err(RegexError::syntax(
                        format!("Unclosed character property '\\{ch}{{' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                if inner == '}' {
                    break;
                }
                name.push(inner);
            }
            Ok(name)
        // Unbraced single-letter shorthand (e.g., \pL, \pN).
        } else if let Some(single) = self.next_char() {
            let mut s = String::new();
            s.push(single);
            Ok(s)
        // Trailing '\p' or '\P' at EOF.
        } else {
            Err(RegexError::syntax(
                format!("Incomplete character property '\\{ch}' near index {esc_offset}"),
                Some(esc_offset),
            ))
        }
    }

    /// Reads characters inside `\Q...\E` until `\E` or EOF.
    ///
    /// Assumes `\Q` has already been consumed. Every character before `\E` is collected verbatim
    /// without interpreting regex metacharacters or other backslash escapes. If `\E` is omitted
    /// before end-of-input, the quoted region runs to EOF (matching Java/ICU behavior).
    ///
    /// # Returns
    /// A `Vec<char>` containing all quoted literal characters in order.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    pub(super) fn read_quoted_literal(&mut self) -> Vec<char> {
        let mut chars = Vec::new();
        // Scan one scalar at a time until the two-char '\E' terminator or EOF.
        while !self.starts_with(r"\E") {
            let Some(c) = self.next_char() else {
                return chars;
            };
            chars.push(c);
        }
        // Consume `\E`
        let _ = self.next_char();
        let _ = self.next_char();
        chars
    }

    /// Parses a single-character escape sequence after `\` has been consumed.
    ///
    /// Shared by `parse_escape_atom` (fallback for literal escapes) and `char_class` (inside `[...]`).
    /// Decodes control escapes (`\t`, `\n`, `\r`, `\f`, `\a`, `\e`, `\cX`), numeric escapes (`\0...`,
    /// `\xHH`, `\x{...}`, `\uHHHH` with surrogate pairs), and escaped non-alphanumeric literals.
    ///
    /// # Arguments
    /// - `esc_offset`: Byte index of the leading `\` for diagnostics.
    ///
    /// # Returns
    /// The decoded Unicode scalar `char`.
    ///
    /// # Errors
    /// Returns `RegexError::disallowed` for Table 68 disallowed escapes (`\N`, `\X`, `\U`, which
    /// can reach this helper from inside character classes), or `RegexError::syntax` /
    /// `RegexError::unicode_property` for trailing `\`, malformed numeric/control escapes, or
    /// unrecognized ASCII alphanumeric escape letters.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    /// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
    pub(super) fn parse_single_char_escape_after_backslash(
        &mut self,
        esc_offset: usize,
    ) -> Result<char, RegexError> {
        // Consume the escape discriminator; EOF immediately after '\' is always a syntax error.
        let Some(ch) = self.next_char() else {
            return Err(RegexError::syntax(
                format!("Trailing backslash near index {esc_offset}"),
                Some(esc_offset),
            ));
        };

        match ch {
            // Table 68 disallowed escapes (also reachable directly when called inside [...]).
            'N' | 'X' | 'U' => Err(RegexError::disallowed(
                format!(
                    "Escape '\\{ch}' near index {esc_offset} is disallowed by DFDL Section 19 Table 68"
                ),
                esc_offset,
            )),
            // Standard whitespace, bell, and ESC control escapes.
            't' => Ok('\t'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            'f' => Ok('\x0C'),
            'a' => Ok('\x07'),
            'e' => Ok('\x1B'),
            // Caret-style control character (\cX), octal (\0...), hex (\x), and UTF-16 (\u).
            'c' => self.parse_control_escape(esc_offset),
            '0' => self.parse_octal_escape(esc_offset),
            'x' => self.parse_hex_escape(esc_offset),
            'u' => self.parse_unicode_escape(esc_offset),
            // Any escaped punctuation or symbol (including '-', '[', ']', '\', etc.) is literal.
            other if !other.is_ascii_alphanumeric() => Ok(other),
            // Reject unrecognized ASCII letters/digits so invalid escapes are never silently literal.
            other => Err(RegexError::syntax(
                format!("Illegal/unsupported escape sequence '\\{other}' near index {esc_offset}"),
                Some(esc_offset),
            )),
        }
    }

    /// Parses a control-character escape `\cX` after `\c` has been consumed.
    ///
    /// Computes the resulting ASCII control code via `(ctrl as u8) ^ 0x40`, matching Java/ICU
    /// semantics (e.g., `\cA` -> `0x01`, `\cJ` -> `0x0A`, `\c?` -> `0x7F`).
    ///
    /// # Arguments
    /// - `esc_offset`: Byte index of the leading `\` for error reporting.
    ///
    /// # Returns
    /// The decoded control `char` in `0x00..=0x7F`.
    ///
    /// # Errors
    /// Returns `RegexError::syntax` if EOF follows `\c` or if `ctrl` is non-ASCII.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn parse_control_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        // Require a single ASCII character following '\c'.
        let Some(ctrl) = self.next_char() else {
            return Err(RegexError::syntax(
                format!("Incomplete control escape '\\c' near index {esc_offset}"),
                Some(esc_offset),
            ));
        };
        if !ctrl.is_ascii() {
            return Err(RegexError::syntax(
                format!("Non-ASCII control character escape near index {esc_offset}"),
                Some(esc_offset),
            ));
        }
        // Toggle bit 6 (0x40) to map '@'..='_' to 0x00..=0x1F and '?' to 0x7F.
        let code = (ctrl as u8) ^ 0x40;
        Ok(code as char)
    }

    /// Parses a Java/ICU octal escape after `\0` has been consumed.
    ///
    /// Accepts 1 to 3 octal digits (`\0n`, `\0nn`, or `\0mnn` where `m` is in `'0'..='3'`),
    /// capping the decoded code point at octal `0377` (`255`).
    ///
    /// # Arguments
    /// - `esc_offset`: Byte index of the leading `\` for error reporting.
    ///
    /// # Returns
    /// The decoded `char` corresponding to the parsed octal code point.
    ///
    /// # Errors
    /// Returns `RegexError::syntax` if no octal digit follows `\0` or if conversion fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn parse_octal_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        // Java/ICU octal: \0n, \0nn, or \0mnn (m in '0'..='3')
        // At least one octal digit is mandatory after '\0'.
        let Some(d1) = self.peek_char().and_then(|c| c.to_digit(8)) else {
            return Err(RegexError::syntax(
                format!("Illegal octal escape sequence '\\0' near index {esc_offset}"),
                Some(esc_offset),
            ));
        };
        let _ = self.next_char();
        let mut val = d1;
        // Consume an optional second octal digit.
        if let Some(d2) = self.peek_char().and_then(|c| c.to_digit(8)) {
            let _ = self.next_char();
            val = val.saturating_mul(8).saturating_add(d2);
            // A third octal digit is only part of the escape when the first digit is 0..=3 (<= 0377).
            if d1 <= 3 {
                if let Some(d3) = self.peek_char().and_then(|c| c.to_digit(8)) {
                    let _ = self.next_char();
                    val = val.saturating_mul(8).saturating_add(d3);
                }
            }
        }
        // Convert the 0..=255 value to a Rust Unicode scalar.
        char::from_u32(val).ok_or_else(|| {
            RegexError::syntax(
                format!("Invalid octal code point near index {esc_offset}"),
                Some(esc_offset),
            )
        })
    }

    /// Parses a hexadecimal escape (`\xHH` or `\x{H...}`) after `\x` has been consumed.
    ///
    /// Handles both the variable-width braced form `\x{...}` (1 to 6 hex digits) and the fixed
    /// 2-digit form `\xHH`.
    ///
    /// # Arguments
    /// - `esc_offset`: Byte index of the leading `\` for diagnostics.
    ///
    /// # Returns
    /// The decoded Unicode scalar `char`.
    ///
    /// # Errors
    /// Returns `RegexError::syntax` for unclosed braces, invalid hex digits, empty `\x{}`, more
    /// than 6 hex digits in `\x{...}`, or truncated `\xHH`; returns `RegexError::unicode_property`
    /// if a braced value is outside valid Unicode scalar ranges (e.g., surrogates or `> 0x10FFFF`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn parse_hex_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        // Variable-length braced hex form: \x{H...} (1..=6 hex digits).
        if self.peek_char() == Some('{') {
            let _ = self.next_char();
            let mut val: u32 = 0;
            let mut count = 0usize;
            loop {
                let Some(h) = self.next_char() else {
                    return Err(RegexError::syntax(
                        format!("Unclosed hex escape '\\x{{' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                if h == '}' {
                    break;
                }
                let Some(d) = h.to_digit(16) else {
                    return Err(RegexError::syntax(
                        format!("Invalid hex digit '{h}' in '\\x{{...}}' near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                };
                // Enforce at most 6 hex digits since Unicode code points never exceed 0x10FFFF.
                count = count.saturating_add(1);
                if count > 6 {
                    return Err(RegexError::syntax(
                        format!("Hex escape exceeds 6 digits near index {esc_offset}"),
                        Some(esc_offset),
                    ));
                }
                val = val.saturating_mul(16).saturating_add(d);
            }
            // Reject empty '\x{}'.
            if count == 0 {
                return Err(RegexError::syntax(
                    format!("Empty hex escape '\\x{{}}' near index {esc_offset}"),
                    Some(esc_offset),
                ));
            }
            // Reject surrogate code points (0xD800..=0xDFFF) and values above 0x10FFFF.
            char::from_u32(val).ok_or_else(|| {
                RegexError::unicode_property(
                    format!("Invalid Unicode scalar value 0x{val:X} near index {esc_offset}"),
                    esc_offset,
                )
            })
        } else {
            // Fixed 2-digit byte hex form: \xHH.
            let cp = self.read_exact_hex(2, esc_offset)?;
            char::from_u32(cp).ok_or_else(|| {
                RegexError::syntax(
                    format!("Invalid hex escape near index {esc_offset}"),
                    Some(esc_offset),
                )
            })
        }
    }

    /// Parses a `\uHHHH` Unicode escape (or UTF-16 surrogate pair `\uHHHH\uHHHH`) after `\u`.
    ///
    /// When the initial 16-bit unit is a high surrogate (`0xD800..=0xDBFF`) and the immediately
    /// following input starts with `\u`, attempts to read a matching low surrogate
    /// (`0xDC00..=0xDFFF`) and combine both into a supplementary scalar (`U+10000..=U+10FFFF`).
    /// On a non-matching follow-up, restores `self.pos` and rejects the lone high surrogate.
    ///
    /// # Arguments
    /// - `esc_offset`: Byte index of the leading `\` for diagnostics.
    ///
    /// # Returns
    /// The decoded Unicode scalar `char`.
    ///
    /// # Errors
    /// Returns `RegexError::syntax` if fewer than 4 hex digits follow `\u`, or
    /// `RegexError::unicode_property` for lone high/low surrogates or invalid pair math.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    fn parse_unicode_escape(&mut self, esc_offset: usize) -> Result<char, RegexError> {
        // Read the first 4-digit UTF-16 code unit.
        let code1 = self.read_exact_hex(4, esc_offset)?;
        // Check for a high surrogate followed by a second '\uHHHH' low surrogate.
        if (0xD800..=0xDBFF).contains(&code1) && self.starts_with(r"\u") {
            let saved_pos = self.pos;
            let _ = self.next_char(); // '\'
            let _ = self.next_char(); // 'u'
            if let Ok(code2) = self.read_exact_hex(4, saved_pos) {
                if (0xDC00..=0xDFFF).contains(&code2) {
                    // Combine UTF-16 surrogate pair: 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00).
                    let combined = 0x10000u32
                        .saturating_add((code1.saturating_sub(0xD800)) << 10)
                        .saturating_add(code2.saturating_sub(0xDC00));
                    return char::from_u32(combined).ok_or_else(|| {
                        RegexError::unicode_property(
                            format!("Invalid surrogate pair near index {esc_offset}"),
                            esc_offset,
                        )
                    });
                }
            }
            // Restore cursor if the trailing '\u...' did not form a valid low surrogate.
            self.pos = saved_pos;
        }
        // Reject lone high or low surrogates that do not represent a valid Unicode scalar.
        char::from_u32(code1).ok_or_else(|| {
            RegexError::unicode_property(
                format!("Lone surrogate code unit '\\u{code1:04X}' near index {esc_offset}"),
                esc_offset,
            )
        })
    }

    /// Reads exactly `digits` hexadecimal digits and returns the parsed `u32`.
    ///
    /// Used by `\xHH` (`digits = 2`) and `\uHHHH` (`digits = 4`).
    ///
    /// # Arguments
    /// - `digits`: Exact number of hexadecimal characters to consume (`<= 8` to fit in `u32`).
    /// - `err_offset`: Byte index reported on unexpected EOF or non-hex input.
    ///
    /// # Returns
    /// The accumulated unsigned integer value of the `digits` hex nibbles.
    ///
    /// # Errors
    /// Returns `RegexError::syntax` if EOF is reached early or a non-hexadecimal character appears.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
    pub(super) fn read_exact_hex(
        &mut self,
        digits: usize,
        err_offset: usize,
    ) -> Result<u32, RegexError> {
        let mut val: u32 = 0;
        // Consume each required nibble in big-endian order.
        for _ in 0..digits {
            let Some(h) = self.next_char() else {
                return Err(RegexError::syntax(
                    format!("Incomplete hex escape sequence near index {err_offset}"),
                    Some(err_offset),
                ));
            };
            let Some(d) = h.to_digit(16) else {
                return Err(RegexError::syntax(
                    format!("Illegal hexadecimal digit '{h}' near index {err_offset}"),
                    Some(err_offset),
                ));
            };
            val = val.saturating_mul(16).saturating_add(d);
        }
        Ok(val)
    }
}
