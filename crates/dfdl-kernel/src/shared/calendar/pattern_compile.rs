//! Pest-based parser and validator for ICU `dfdl:calendarPattern` (DFDL §13.11–§13.13).

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use pest::Parser;

use dfdl_infoset::DfdlSimpleType;
use dfdl_sir::common::{CalendarPatternToken, CompiledCalendarPattern};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Internal Pest parser module generated from `calendar_pattern.pest`.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Generated Pest parser entry point for ICU `dfdl:calendarPattern` strings.
    #[derive(Parser)]
    #[grammar = "shared/calendar/calendar_pattern.pest"]
    pub(super) struct CalendarPatternPestParser;
}

use pest_grammar::{CalendarPatternPestParser, Rule};

/// Unescapes doubled single quotes (`''`) inside the body of a quoted calendar literal.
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

/// Parses, validates, and compiles a `dfdl:calendarPattern` under strict DFDL schema rules.
pub fn compile_calendar_pattern(
    pattern: &str,
    simple_type: Option<DfdlSimpleType>,
) -> DFDLResult<CompiledCalendarPattern> {
    compile_inner(pattern, simple_type, true)
}

/// Parses a `dfdl:calendarPattern` leniently for internal default or implicit patterns.
pub fn parse_calendar_pattern_lenient(pattern: &str) -> CompiledCalendarPattern {
    compile_inner(pattern, None, false).unwrap_or_else(|_| CompiledCalendarPattern {
        raw: String::from(pattern),
        ..CompiledCalendarPattern::default()
    })
}

/// Validates a `dfdl:calendarPattern` for binary calendar representations (`bcd`, `packed`, etc.).
pub fn validate_binary_calendar_pattern(
    pat: &str,
    simple_type: DfdlSimpleType,
    rep_name: &str,
) -> DFDLResult<()> {
    parse_calendar_pattern_lenient(pat).validate_binary_tokens(simple_type, rep_name)?;
    compile_calendar_pattern(pat, Some(simple_type))?;
    Ok(())
}

/// Shared Pest parsing and token-lowering implementation for strict and lenient compilation.
fn compile_inner(
    pattern: &str,
    simple_type: Option<DfdlSimpleType>,
    validate: bool,
) -> DFDLResult<CompiledCalendarPattern> {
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

    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    if pattern.len() > MAX_PEST_INPUT_BYTES {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: dfdl:calendarPattern exceeds 65536 bytes",
        ));
    }
    dfdl_core::util::init_pest_call_limit();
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

    let compiled = CompiledCalendarPattern {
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies ISO-8601-like pattern compilation with field runs, literals, and digit count.
    #[test]
    fn compiles_quoted_and_field_tokens() {
        let pat = compile_calendar_pattern("yyyy-MM-dd'T'HH:mm:ss''", None).unwrap();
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

    /// Verifies strict compilation rejects empty, unclosed, invalid-letter, and wrong-type patterns.
    #[test]
    fn rejects_invalid_and_unterminated_calendar_patterns() {
        assert!(compile_calendar_pattern("", None).is_err());
        assert!(compile_calendar_pattern("yyyy'MM", None).is_err());
        assert!(compile_calendar_pattern("rrrr", None).is_err());
        assert!(compile_calendar_pattern("yyyy-MM-dd HH", Some(DfdlSimpleType::Date)).is_err());
        assert!(compile_calendar_pattern("yyyy-MM-dd", Some(DfdlSimpleType::Time)).is_err());
        assert!(compile_calendar_pattern("HH:mm:ss.SSSSSSSSSS", Some(DfdlSimpleType::Time)).is_err());
    }
}
