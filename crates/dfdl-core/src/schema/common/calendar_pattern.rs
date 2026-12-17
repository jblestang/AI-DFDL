//! Pest-based parser, validator, and pre-compiled IR for ICU `calendarPattern` (DFDL §13.11–§13.13).
//!
//! Compiles `dfdl:calendarPattern` once during schema property resolution into
//! [`CompiledCalendarPattern`] so calendar parsing, formatting, and binary digit
//! counting do not re-scan quotes or letter runs on every value.
//!
//! Normative reference: [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174), [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175), [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html).

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use pest::Parser;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::DfdlSimpleType;

mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    #[derive(Parser)]
    #[grammar = "schema/common/calendar_pattern.pest"]
    pub(super) struct CalendarPatternPestParser;
}

use pest_grammar::{CalendarPatternPestParser, Rule};

/// Token in a compiled ICU `calendarPattern`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarPatternToken {
    /// Repeated ICU calendar pattern letter run (e.g. `yyyy`, `MM`, `XXX`).
    Field {
        /// ICU pattern letter.
        ch: char,
        /// Run length of the letter.
        count: usize,
    },
    /// Single-quoted literal text (with `''` unescaped to `'`).
    QuotedLiteral(String),
    /// Unquoted non-alphabetic separator/literal character (e.g. `-`, `:`, `' '`).
    LiteralChar(char),
}

impl CalendarPatternToken {
    /// Returns `true` if this token represents a numeric calendar field (so an immediately
    /// preceding numeric field caps its greedy digit consumption to its pattern width).
    #[inline]
    #[must_use]
    pub const fn is_numeric_field(&self) -> bool {
        let Self::Field { ch, count } = *self else {
            return false;
        };
        if matches!(
            ch,
            'y' | 'Y'
                | 'u'
                | 'r'
                | 'D'
                | 'd'
                | 'H'
                | 'h'
                | 'K'
                | 'k'
                | 'm'
                | 's'
                | 'S'
                | 'w'
                | 'W'
                | 'F'
                | 'g'
                | 'A'
        ) {
            return true;
        }
        matches!(ch, 'M' | 'L' | 'e' | 'c' | 'Q' | 'q') && count < 3
    }
}

/// Pre-compiled `dfdl:calendarPattern` IR stored in [`crate::schema::ir::CalendarProperties`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledCalendarPattern {
    /// Original pattern string.
    pub raw: String,
    /// Sequence of compiled field and literal tokens.
    pub tokens: Vec<CalendarPatternToken>,
    /// True if an unquoted era specifier (`G`) appears in the pattern.
    pub has_era: bool,
    /// True if the pattern begins with literal whitespace (quoted or unquoted).
    pub starts_with_literal_whitespace: bool,
    /// Expected number of BCD/packed digit positions for `binaryCalendarRep`.
    pub binary_digit_count: usize,
}

fn unescape_quoted_inner(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' && chars.peek() == Some(&'\'') {
            let _ = chars.next();
        }
        out.push(c);
    }
    out
}

impl CompiledCalendarPattern {
    /// Parses, validates, and compiles a `dfdl:calendarPattern` (§13.11 / Table 38).
    pub fn compile(pattern: &str, simple_type: Option<DfdlSimpleType>) -> DFDLResult<Self> {
        Self::compile_inner(pattern, simple_type, true)
    }

    /// Parses a `dfdl:calendarPattern` leniently for internal default/implicit patterns.
    pub fn parse_lenient(pattern: &str) -> Self {
        Self::compile_inner(pattern, None, false).unwrap_or_else(|_| Self {
            raw: String::from(pattern),
            ..Self::default()
        })
    }

    fn compile_inner(
        pattern: &str,
        simple_type: Option<DfdlSimpleType>,
        validate: bool,
    ) -> DFDLResult<Self> {
        if validate && pattern.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:calendarPattern contains no pattern letters",
            ));
        }

        let mut tokens = Vec::new();
        let mut has_pattern_letter = false;
        let mut has_era = false;
        let mut binary_digit_count = 0usize;

        let Ok(mut pairs) = CalendarPatternPestParser::parse(Rule::calendar_pattern, pattern) else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid dfdl:calendarPattern '{}'",
                    pattern
                ),
            ));
        };
        if let Some(root) = pairs.next() {
            for item in root.into_inner() {
                match item.as_rule() {
                    Rule::escaped_quote => {
                        tokens.push(CalendarPatternToken::QuotedLiteral(String::from("'")));
                    }
                    Rule::quoted_literal => {
                        let s = item.as_str();
                        let inner = s.get(1..s.len().saturating_sub(1)).unwrap_or("");
                        tokens.push(CalendarPatternToken::QuotedLiteral(unescape_quoted_inner(
                            inner,
                        )));
                    }
                    Rule::unclosed_quote => {
                        if validate {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Unterminated quote in dfdl:calendarPattern '{}'",
                                    pattern
                                ),
                            ));
                        }
                        let s = item.as_str();
                        let inner = s.get(1..).unwrap_or("");
                        tokens.push(CalendarPatternToken::QuotedLiteral(unescape_quoted_inner(
                            inner,
                        )));
                    }
                    Rule::invalid_letter => {
                        let ch = item.as_str().chars().next().unwrap_or('\0');
                        if validate {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid character '{}' in dfdl:calendarPattern '{}'",
                                    ch, pattern
                                ),
                            ));
                        }
                        tokens.push(CalendarPatternToken::LiteralChar(ch));
                    }
                    Rule::field_run => {
                        let s = item.as_str();
                        let ch = s.chars().next().unwrap_or('\0');
                        let count = s.len();
                        has_pattern_letter = true;
                        if ch == 'G' {
                            has_era = true;
                        }
                        if matches!(ch, 'M' | 'L' | 'e' | 'c' | 'Q' | 'q') {
                            if count < 3 {
                                binary_digit_count = binary_digit_count.saturating_add(count);
                            }
                        } else if matches!(
                            ch,
                            'y' | 'Y'
                                | 'u'
                                | 'r'
                                | 'g'
                                | 'd'
                                | 'D'
                                | 'H'
                                | 'h'
                                | 'K'
                                | 'k'
                                | 'm'
                                | 's'
                                | 'S'
                                | 'A'
                                | 'w'
                                | 'W'
                                | 'F'
                        ) {
                            binary_digit_count = binary_digit_count.saturating_add(count);
                        }
                        tokens.push(CalendarPatternToken::Field { ch, count });
                    }
                    Rule::literal_char => {
                        if let Some(ch) = item.as_str().chars().next() {
                            tokens.push(CalendarPatternToken::LiteralChar(ch));
                        }
                    }
                    _ => {}
                }
            }
        }

        if validate && !has_pattern_letter {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: dfdl:calendarPattern contains no pattern letters (pattern '{}')",
                    pattern
                ),
            ));
        }

        let starts_with_literal_whitespace = match tokens.first() {
            Some(CalendarPatternToken::QuotedLiteral(s)) => s.starts_with(char::is_whitespace),
            Some(CalendarPatternToken::LiteralChar(c)) => c.is_whitespace(),
            _ => false,
        };

        let compiled = Self {
            raw: String::from(pattern),
            tokens,
            has_era,
            starts_with_literal_whitespace,
            binary_digit_count,
        };

        if validate {
            if let Some(st) = simple_type {
                compiled.validate_for_type(st)?;
            }
        }

        Ok(compiled)
    }

    /// Validates this pre-compiled pattern against a concrete calendar simple type (§13.11 / Table 38).
    pub fn validate_for_type(&self, simple_type: DfdlSimpleType) -> DFDLResult<()> {
        for tok in &self.tokens {
            let CalendarPatternToken::Field { ch, count } = *tok else {
                continue;
            };
            if matches!(ch, 'U' | 'b' | 'B') {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern '{}'",
                        ch, self.raw
                    ),
                ));
            }
            if ch == 'S' && count > 9 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: More than 9 fractional seconds ('S') characters in dfdl:calendarPattern",
                ));
            }
            let is_date_field = matches!(
                ch,
                'G' | 'y' | 'Y' | 'u' | 'U' | 'Q' | 'q' | 'M' | 'L' | 'w' | 'W' | 'D'
                    | 'd' | 'F' | 'g' | 'E' | 'e' | 'c'
            );
            let is_time_field = matches!(
                ch,
                'a' | 'b' | 'B' | 'h' | 'H' | 'K' | 'k' | 'm' | 's' | 'S' | 'A'
            );
            if simple_type == DfdlSimpleType::Date && is_time_field {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Time pattern character '{}' not allowed in dfdl:calendarPattern '{}' for xs:date",
                        ch, self.raw
                    ),
                ));
            }
            if simple_type == DfdlSimpleType::Time && is_date_field {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Date pattern character '{}' not allowed in dfdl:calendarPattern '{}' for xs:time",
                        ch, self.raw
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Validates that the parsed tokens contain only digit-producing calendar letters for
    /// `binaryCalendarRep` (`packed`/`bcd`/`ibm4690Packed`, DFDL §13.13).
    pub fn validate_binary_tokens(
        &self,
        simple_type: DfdlSimpleType,
        rep_name: &str,
    ) -> DFDLResult<()> {
        let type_name = simple_type.xsd_name();
        for tok in &self.tokens {
            match *tok {
                CalendarPatternToken::Field { ch, count } => {
                    let is_digit_letter = matches!(
                        ch,
                        'y' | 'Y'
                            | 'u'
                            | 'D'
                            | 'd'
                            | 'H'
                            | 'h'
                            | 'K'
                            | 'k'
                            | 'm'
                            | 's'
                            | 'S'
                            | 'A'
                            | 'w'
                            | 'W'
                            | 'F'
                            | 'g'
                    ) || (matches!(ch, 'M' | 'L' | 'e' | 'c' | 'Q' | 'q') && count <= 2);
                    if !is_digit_letter {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for {} with a binaryCalendarRep of '{}' (dfdl:calendarPattern must only contain characters that result in the presentation of digits for {} with a binaryCalendarRep of '{}')",
                                ch, type_name, rep_name, type_name, rep_name
                            ),
                        ));
                    }
                }
                CalendarPatternToken::QuotedLiteral(_) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Character '\'' not allowed in dfdl:calendarPattern for {} with a binaryCalendarRep of '{}' (dfdl:calendarPattern must only contain characters that result in the presentation of digits for {} with a binaryCalendarRep of '{}')",
                            type_name, rep_name, type_name, rep_name
                        ),
                    ));
                }
                CalendarPatternToken::LiteralChar(ch) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for {} with a binaryCalendarRep of '{}' (dfdl:calendarPattern must only contain characters that result in the presentation of digits for {} with a binaryCalendarRep of '{}')",
                            ch, type_name, rep_name, type_name, rep_name
                        ),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn compiles_quoted_and_field_tokens() {
        let pat = CompiledCalendarPattern::compile("yyyy-MM-dd'T'HH:mm:ss''", None).unwrap();
        assert_eq!(
            pat.tokens,
            alloc::vec![
                CalendarPatternToken::Field { ch: 'y', count: 4 },
                CalendarPatternToken::LiteralChar('-'),
                CalendarPatternToken::Field { ch: 'M', count: 2 },
                CalendarPatternToken::LiteralChar('-'),
                CalendarPatternToken::Field { ch: 'd', count: 2 },
                CalendarPatternToken::QuotedLiteral(String::from("T")),
                CalendarPatternToken::Field { ch: 'H', count: 2 },
                CalendarPatternToken::LiteralChar(':'),
                CalendarPatternToken::Field { ch: 'm', count: 2 },
                CalendarPatternToken::LiteralChar(':'),
                CalendarPatternToken::Field { ch: 's', count: 2 },
                CalendarPatternToken::QuotedLiteral(String::from("'")),
            ]
        );
        assert_eq!(pat.binary_digit_count, 14);
    }

    #[test]
    fn rejects_invalid_and_unterminated_calendar_patterns() {
        assert!(CompiledCalendarPattern::compile("", None).is_err());
        assert!(CompiledCalendarPattern::compile("yyyy'MM", None).is_err());
        assert!(CompiledCalendarPattern::compile("rrrr", None).is_err());
        assert!(CompiledCalendarPattern::compile("yyyy-MM-dd HH", Some(DfdlSimpleType::Date)).is_err());
        assert!(CompiledCalendarPattern::compile("yyyy-MM-dd", Some(DfdlSimpleType::Time)).is_err());
    }
}
