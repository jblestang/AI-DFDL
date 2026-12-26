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

use dfdl_infoset::DfdlSimpleType;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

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

impl CompiledCalendarPattern {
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
                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for {} ('{}')",
                        ch, simple_type.xsd_name(), self.raw
                    ),
                ));
            }
            // Limit fractional seconds to 9 digits (nanosecond precision).
            if ch == 'S' && count > 9 {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: More than 9 fractional seconds unsupported in dfdl:calendarPattern for {} ('{}')",
                        simple_type.xsd_name(),
                        self.raw
                    ),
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
                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:date (pattern '{}')",
                        ch, self.raw
                    ),
                ));
            }
            // xs:time cannot carry calendar-date components.
            if simple_type == DfdlSimpleType::Time && is_date_field {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:time (pattern '{}')",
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
