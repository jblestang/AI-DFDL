//! Pest-based parser, validator, and pre-compiled IR for ICU `calendarPattern` (DFDL §13.11–§13.13).
//!
//! # Purpose and Architecture Role
//!
//! During schema property resolution, `dfdl:calendarPattern` strings are compiled once into
//! `CompiledCalendarPattern` so runtime text/binary calendar parsing, formatting, and binary
//! BCD/packed digit counting operate directly on a flat token slice without re-scanning quotes,
//! unescaping doubled apostrophes, or re-measuring repeated letter runs per element occurrence.
//!
//! # Key Invariants
//!
//! - Every ICU pattern letter run (contiguous identical letters allowed by the Pest grammar) is
//!   collapsed into a single `CalendarPatternToken::Field` with its exact run length `count`.
//! - Single-quoted literals normalize doubled apostrophes (`''`) to a single `'` at compile time.
//! - Strict compilation (`CompiledCalendarPattern::compile`) guarantees at least one valid ICU
//!   pattern letter, balanced single quotes, no unrecognized ASCII letters, and conformance with
//!   any specified `DfdlSimpleType` (`xs:date` rejects time fields; `xs:time` rejects date fields).
//! - Lenient compilation (`CompiledCalendarPattern::parse_lenient`) preserves tokens for internal
//!   default/implicit patterns without failing schema compilation.
//! - Metadata flags (`has_era`, `starts_with_literal_whitespace`, `binary_digit_count`) are
//!   precomputed once at compile time for O(1) runtime inspection.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (`dfdl:calendarPattern` and ICU pattern characters)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Calendar pattern defaults and simple type constraints)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text calendar representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar representation and `binaryCalendarRep`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:date`, `xs:time`, `xs:dateTime`)
//! - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (ICU date/time format syntax)

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use pest::Parser;

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_infoset::DfdlSimpleType;

/// Internal Pest parser module generated from `schema/common/calendar_pattern.pest`.
///
/// Isolated in a submodule so `#![allow(missing_docs)]` remains scoped strictly to the
/// `pest_derive::Parser`-generated `Rule` enum and parser boilerplate.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Generated Pest parser entry point for ICU `dfdl:calendarPattern` strings.
    #[derive(Parser)]
    #[grammar = "common/calendar_pattern.pest"]
    pub(super) struct CalendarPatternPestParser;
}

use pest_grammar::{CalendarPatternPestParser, Rule};

/// A single lexical element in a compiled ICU `dfdl:calendarPattern`.
///
/// The Pest grammar partitions the raw pattern string into contiguous ICU field letter runs,
/// single-quoted literal spans (with doubled-quote escapes resolved), and unquoted literal
/// characters such as separators or whitespace.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarPatternToken {
    /// Repeated ICU calendar pattern letter run (e.g., `yyyy`, `MM`, `XXX`).
    ///
    /// Adjacent identical letters are coalesced into a single `Field` token so runtime formatters
    /// and parsers directly observe the declared field width (`count`).
    Field {
        /// ICU pattern letter identifying the calendar component (e.g., `'y'`, `'M'`, `'H'`).
        ch: char,
        /// Number of consecutive occurrences of `ch` in the pattern run (always `>= 1`).
        count: usize,
    },
    /// Single-quoted literal text (with `''` unescaped to `'`).
    ///
    /// In ICU syntax, literal text containing ASCII letters (such as `'T'` in ISO-8601) must be
    /// enclosed in single quotes to prevent interpretation as calendar fields.
    QuotedLiteral(String),
    /// Unquoted non-alphabetic separator or literal character (e.g., `-`, `:`, `' '`).
    ///
    /// Under lenient parsing (`CompiledCalendarPattern::parse_lenient`), unrecognized ASCII letters
    /// are also preserved as `LiteralChar` tokens rather than raising a schema error.
    LiteralChar(char),
}

impl CalendarPatternToken {
    /// Returns `true` if this token represents a numeric calendar field.
    ///
    /// Runtime text calendar parsers use this predicate for lookahead: when two numeric fields are
    /// adjacent without an intervening separator (such as `yyyyMMdd`), the preceding field must
    /// cap its greedy digit consumption at its own `count` width so it does not consume digits
    /// belonging to this token.
    ///
    /// # Returns
    ///
    /// - `true` for unconditionally numeric ICU fields (`y`, `Y`, `u`, `r`, `D`, `d`, `H`, `h`,
    ///   `K`, `k`, `m`, `s`, `S`, `w`, `W`, `F`, `g`, `A`).
    /// - `true` for dual numeric/text fields (`M`, `L`, `e`, `c`, `Q`, `q`) when `count < 3`
    ///   (1- or 2-digit numeric forms; 3+ selects abbreviated/wide names).
    /// - `false` for non-numeric fields (`G`, `E`, `a`, time zones `z`/`Z`/`O`/`v`/`V`/`X`/`x`,
    ///   etc.) and for `QuotedLiteral` or `LiteralChar` tokens.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
    /// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
    #[inline]
    #[must_use]
    pub const fn is_numeric_field(&self) -> bool {
        // Non-field literal tokens never trigger adjacent numeric width-capping.
        let Self::Field { ch, count } = *self else {
            return false;
        };
        // Unconditionally numeric date/time/millis/Julian fields regardless of run length.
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
        // Month, quarter, and local day-of-week fields are numeric for widths 1..=2 and textual for 3+.
        matches!(ch, 'M' | 'L' | 'e' | 'c' | 'Q' | 'q') && count < 3
    }
}

/// Pre-compiled `dfdl:calendarPattern` IR stored in `crate::ir::CalendarProperties`.
///
/// Built once during schema compilation from a raw ICU date/time format string. Captures the
/// ordered token stream along with summary flags and digit budgets needed during parsing,
/// unparsing, and binary calendar validation.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledCalendarPattern {
    /// Original uncompiled `dfdl:calendarPattern` string, retained for diagnostics and round-trip reporting.
    pub raw: String,
    /// Ordered sequence of compiled field and literal tokens produced by the Pest grammar.
    pub tokens: Vec<CalendarPatternToken>,
    /// `true` if an unquoted era specifier (`G`) appears anywhere in `tokens`.
    ///
    /// Used by calendar parsers/formatters to determine whether BC/AD (BCE/CE) era handling is active.
    pub has_era: bool,
    /// `true` if the first token begins with Unicode whitespace (either quoted or unquoted).
    ///
    /// Prevents leading-whitespace trimming from accidentally discarding an explicit leading separator.
    pub starts_with_literal_whitespace: bool,
    /// Expected number of decimal digit positions when encoding/decoding with `binaryCalendarRep`.
    ///
    /// Sums `count` across all unconditionally numeric fields and across `M`, `L`, `e`, `c`, `Q`, `q`
    /// when `count < 3`. Literal characters, quoted text, and non-digit fields contribute `0`.
    pub binary_digit_count: usize,
}

/// Unescapes doubled single quotes (`''`) inside the body of a quoted calendar literal.
///
/// # Arguments
///
/// - `inner`: The slice strictly between the outer opening and closing single quotes (or after the
///   opening quote for an unclosed literal in lenient mode).
///
/// # Returns
///
/// A newly allocated `String` with each adjacent `''` pair collapsed to a single `'`.
fn unescape_quoted_inner(inner: &str) -> String {
    // Unescaping never grows the string, so `inner.len()` bytes is an exact upper bound.
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        // Consume the second `'` in a `''` pair so only one literal apostrophe is pushed.
        if c == '\'' && chars.peek() == Some(&'\'') {
            let _ = chars.next();
        }
        out.push(c);
    }
    out
}

impl CompiledCalendarPattern {
    /// Parses, validates, and compiles a `dfdl:calendarPattern` under strict DFDL schema rules.
    ///
    /// # Arguments
    ///
    /// - `pattern`: Raw `dfdl:calendarPattern` string from the DFDL schema annotation.
    /// - `simple_type`: Optional resolved `DfdlSimpleType` (`xs:date`, `xs:time`, or `xs:dateTime`)
    ///   used to enforce type-specific field restrictions when known.
    ///
    /// # Returns
    ///
    /// A validated `CompiledCalendarPattern` ready for runtime calendar parsing/formatting.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `pattern` is empty, contains no ICU pattern
    /// letters, has an unterminated single quote, contains unrecognized ASCII letters, or fails
    /// `Self::validate_for_type` for `simple_type`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    pub fn compile(pattern: &str, simple_type: Option<DfdlSimpleType>) -> DFDLResult<Self> {
        Self::compile_inner(pattern, simple_type, true)
    }

    /// Parses a `dfdl:calendarPattern` leniently for internal default or implicit patterns.
    ///
    /// Bypasses strict schema-definition checks (empty/letter-less check, unclosed quotes,
    /// unrecognized ASCII letters, and simple-type cross-checks). If the underlying Pest parse
    /// unexpectedly fails, falls back to an empty-token `CompiledCalendarPattern` preserving `raw`.
    ///
    /// # Arguments
    ///
    /// - `pattern`: Internal or default ICU calendar pattern string.
    ///
    /// # Returns
    ///
    /// A compiled `CompiledCalendarPattern` with `tokens` and precomputed metadata flags.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    pub fn parse_lenient(pattern: &str) -> Self {
        Self::compile_inner(pattern, None, false).unwrap_or_else(|_| Self {
            raw: String::from(pattern),
            ..Self::default()
        })
    }

    /// Shared Pest parsing and token-lowering implementation for strict and lenient compilation.
    ///
    /// # Arguments
    ///
    /// - `pattern`: Raw ICU pattern string to tokenize.
    /// - `simple_type`: Optional `DfdlSimpleType` checked only when `validate` is `true`.
    /// - `validate`: When `true`, enforces strict DFDL schema-definition rules and runs
    ///   `Self::validate_for_type`; when `false`, treats unclosed quotes and unknown letters as
    ///   literals.
    ///
    /// # Returns
    ///
    /// The compiled `CompiledCalendarPattern` on success.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if the Pest grammar rejects `pattern`, or (when
    /// `validate` is `true`) if `pattern` is empty, lacks pattern letters, has an unclosed quote,
    /// contains an invalid letter, or violates `simple_type` rules.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    fn compile_inner(
        pattern: &str,
        simple_type: Option<DfdlSimpleType>,
        validate: bool,
    ) -> DFDLResult<Self> {
        // DFDL §13.11.1 requires explicit calendarPattern values to contain at least one pattern letter.
        if validate && pattern.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:calendarPattern contains no pattern letters",
            ));
        }

        // Accumulate lowered tokens and compile-time summary metadata in a single pass.
        let mut tokens = Vec::new();
        let mut has_pattern_letter = false;
        let mut has_era = false;
        let mut binary_digit_count = 0usize;

        // Bound Pest input length and call budget before parsing (`AUD-F09`).
        const MAX_PEST_INPUT_BYTES: usize = 65_536;
        const PEST_CALL_LIMIT: usize = 100_000;
        if pattern.len() > MAX_PEST_INPUT_BYTES {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: dfdl:calendarPattern exceeds 65536 bytes",
            ));
        }
        pest::set_call_limit(core::num::NonZeroUsize::new(PEST_CALL_LIMIT));
        // Parse the full input from SOI to EOI using the Pest ICU calendarPattern grammar.
        let Ok(mut pairs) = CalendarPatternPestParser::parse(Rule::calendar_pattern, pattern)
        else {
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
                        // Standalone `''` outside quotes represents a single literal apostrophe.
                        tokens.push(CalendarPatternToken::QuotedLiteral(String::from("'")));
                    }
                    Rule::quoted_literal => {
                        // Strip the outer single quotes (`'...'`) and unescape any inner `''`.
                        let s = item.as_str();
                        let inner = s.get(1..s.len().saturating_sub(1)).unwrap_or("");
                        tokens.push(CalendarPatternToken::QuotedLiteral(unescape_quoted_inner(
                            inner,
                        )));
                    }
                    Rule::unclosed_quote => {
                        // Unterminated quotes are schema errors under strict compilation; lenient mode
                        // consumes the remainder of the pattern as a quoted literal.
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
                        // Any ASCII letter not listed in `field_run` is rejected in strict mode.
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
                        // Contiguous identical ICU pattern letters; `s.len()` equals char count because
                        // all matched `field_run` characters are single-byte ASCII letters.
                        let s = item.as_str();
                        let ch = s.chars().next().unwrap_or('\0');
                        let count = s.len();
                        has_pattern_letter = true;
                        if ch == 'G' {
                            has_era = true;
                        }
                        // Dual-mode fields contribute binary BCD/packed digits only for numeric widths (< 3).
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
                            // Unconditionally numeric fields contribute one digit position per letter.
                            binary_digit_count = binary_digit_count.saturating_add(count);
                        }
                        tokens.push(CalendarPatternToken::Field { ch, count });
                    }
                    Rule::literal_char => {
                        // Preserve unquoted non-alphabetic separators (e.g., '-', ':', ' ', '/').
                        if let Some(ch) = item.as_str().chars().next() {
                            tokens.push(CalendarPatternToken::LiteralChar(ch));
                        }
                    }
                    // Ignore silent/EOI Pest rules if any appear.
                    _ => {}
                }
            }
        }

        // Reject literal-only patterns (e.g. `"----"` or `"'2024'"`) in strict mode.
        if validate && !has_pattern_letter {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: dfdl:calendarPattern contains no pattern letters (pattern '{}')",
                    pattern
                ),
            ));
        }

        // Detect leading whitespace from either a quoted or unquoted initial token.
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

        // Enforce DFDL §13.11.1–§13.11.2 type-specific constraints when a simple type is supplied.
        if validate {
            if let Some(st) = simple_type {
                compiled.validate_for_type(st)?;
            }
        }

        Ok(compiled)
    }

    /// Validates this pre-compiled pattern against a concrete calendar simple type.
    ///
    /// Enforces DFDL 1.0 §13.11.1 / Table 38 rules on disallowed ICU characters (`U`, `b`, `B`),
    /// caps fractional seconds (`S`) at 9 digits (nanosecond resolution), and rejects time fields
    /// on `xs:date` as well as date fields on `xs:time`.
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Target `DfdlSimpleType` (`Date`, `Time`, or `DateTime`; other types impose
    ///   no extra date/time split checks here).
    ///
    /// # Returns
    ///
    /// `Ok(())` if every `CalendarPatternToken::Field` in `self.tokens` is valid for `simple_type`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - Any field uses disallowed ICU letters `U`, `b`, or `B`.
    /// - A fractional-seconds `S` run exceeds `9` characters.
    /// - `simple_type == DfdlSimpleType::Date` and a time-only field appears.
    /// - `simple_type == DfdlSimpleType::Time` and a date-only field appears.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub fn validate_for_type(&self, simple_type: DfdlSimpleType) -> DFDLResult<()> {
        for tok in &self.tokens {
            // Literals are valid in any calendar simple type.
            let CalendarPatternToken::Field { ch, count } = *tok else {
                continue;
            };
            // DFDL §13.11.1 excludes cyclic year names ('U') and flexible day periods ('b', 'B').
            if matches!(ch, 'U' | 'b' | 'B') {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern '{}'",
                        ch, self.raw
                    ),
                ));
            }
            // Limit fractional seconds to 9 digits (nanosecond precision).
            if ch == 'S' && count > 9 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: More than 9 fractional seconds ('S') characters in dfdl:calendarPattern",
                ));
            }
            // Classify date-domain vs. time-domain ICU pattern letters (time zone letters remain
            // permitted on both xs:date and xs:time per XML Schema / DFDL).
            let is_date_field = matches!(
                ch,
                'G' | 'y'
                    | 'Y'
                    | 'u'
                    | 'U'
                    | 'Q'
                    | 'q'
                    | 'M'
                    | 'L'
                    | 'w'
                    | 'W'
                    | 'D'
                    | 'd'
                    | 'F'
                    | 'g'
                    | 'E'
                    | 'e'
                    | 'c'
            );
            let is_time_field = matches!(
                ch,
                'a' | 'b' | 'B' | 'h' | 'H' | 'K' | 'k' | 'm' | 's' | 'S' | 'A'
            );
            // xs:date cannot carry time-of-day components.
            if simple_type == DfdlSimpleType::Date && is_time_field {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Time pattern character '{}' not allowed in dfdl:calendarPattern '{}' for xs:date",
                        ch, self.raw
                    ),
                ));
            }
            // xs:time cannot carry calendar-date components.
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
    /// `binaryCalendarRep` (`packed`, `bcd`, or `ibm4690Packed`).
    ///
    /// Binary decimal calendar representations store BCD/packed digits directly without literal
    /// punctuation, textual month/weekday names, era strings, AM/PM markers, or time-zone strings.
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Resolved `DfdlSimpleType` whose XSD name is formatted into error messages.
    /// - `rep_name`: Textual `dfdl:binaryCalendarRep` property value (e.g., `"bcd"`, `"packed"`,
    ///   `"ibm4690Packed"`) included in schema error diagnostics.
    ///
    /// # Returns
    ///
    /// `Ok(())` when every token in `self.tokens` is a digit-producing `Field`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if any token is:
    /// - A `QuotedLiteral` or `LiteralChar` (no delimiters or literal text allowed).
    /// - A non-digit ICU `Field` (such as `G`, `E`, `a`, time zones, `'r'`, or `M`/`L`/`e`/`c`/`Q`/`q`
    ///   with `count > 2`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
    pub fn validate_binary_tokens(
        &self,
        simple_type: DfdlSimpleType,
        rep_name: &str,
    ) -> DFDLResult<()> {
        let type_name = simple_type.xsd_name();
        for tok in &self.tokens {
            match *tok {
                CalendarPatternToken::Field { ch, count } => {
                    // Only numeric ICU fields (and dual fields with width <= 2) emit pure digits.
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
                    ) || (matches!(ch, 'M' | 'L' | 'e' | 'c' | 'Q' | 'q')
                        && count <= 2);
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
                // Quoted literals cannot be represented in digit-only BCD/packed encodings.
                CalendarPatternToken::QuotedLiteral(_) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Character '\'' not allowed in dfdl:calendarPattern for {} with a binaryCalendarRep of '{}' (dfdl:calendarPattern must only contain characters that result in the presentation of digits for {} with a binaryCalendarRep of '{}')",
                            type_name, rep_name, type_name, rep_name
                        ),
                    ));
                }
                // Unquoted punctuation or whitespace separators are likewise invalid for binary reps.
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

/// Unit tests covering ICU calendar pattern tokenization, literal unescaping, digit counting, and
/// strict schema-definition error rejection.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies ISO-8601-like pattern compilation with field runs, unquoted separators, quoted
    /// literal `'T'`, trailing escaped apostrophe `''`, and the accumulated `binary_digit_count`.
    #[test]
    fn compiles_quoted_and_field_tokens() {
        // Act: compile a pattern mixing fields, unquoted punctuation, `'T'`, and `''`.
        let pat = CompiledCalendarPattern::compile("yyyy-MM-dd'T'HH:mm:ss''", None).unwrap();
        // Assert: exact token sequence including unescaped trailing `'`.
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
        // Assert: 4 (y) + 2 (M) + 2 (d) + 2 (H) + 2 (m) + 2 (s) = 14 BCD/packed digit positions.
        assert_eq!(pat.binary_digit_count, 14);
    }

    /// Verifies that strict compilation rejects empty patterns, unterminated quotes, unknown ASCII
    /// letters (`'r'`), time fields on `xs:date`, and date fields on `xs:time`.
    #[test]
    fn rejects_invalid_and_unterminated_calendar_patterns() {
        // Empty pattern has no pattern letters.
        assert!(CompiledCalendarPattern::compile("", None).is_err());
        // Unterminated single quote before `MM`.
        assert!(CompiledCalendarPattern::compile("yyyy'MM", None).is_err());
        // `'r'` is not matched by `field_run` in `calendar_pattern.pest` and hits `invalid_letter`.
        assert!(CompiledCalendarPattern::compile("rrrr", None).is_err());
        // Time field `'HH'` is disallowed when validating against `xs:date`.
        assert!(
            CompiledCalendarPattern::compile("yyyy-MM-dd HH", Some(DfdlSimpleType::Date)).is_err()
        );
        // Date fields `'yyyy-MM-dd'` are disallowed when validating against `xs:time`.
        assert!(
            CompiledCalendarPattern::compile("yyyy-MM-dd", Some(DfdlSimpleType::Time)).is_err()
        );
    }
}
