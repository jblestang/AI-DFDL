//! Post-resolution binary and text calendar checks (plus text numeric base validation).
//!
//! # Architecture Role
//!
//! This module implements the fourth representation validation sub-pass invoked by
//! `SchemaCompiler::validate_binary_and_text_resolved` during element lowering. After property
//! inheritance (`dfdl:ref`, base types, enclosing format defaults) and `ResolvedProperties`
//! materialization complete, `SchemaCompiler::validate_calendar_resolved` verifies static
//! schema-definition invariants for calendar elements (`xs:date`, `xs:time`, `xs:dateTime`) as
//! well as non-decimal `dfdl:textStandardBase` restrictions on text floating-point and decimal
//! types.
//!
//! The pass covers six areas in sequence:
//! 1. **Binary calendar pattern-kind & sign-code gating**: requires `calendarPatternKind="explicit"`
//!    for `bcd` and `ibm4690Packed`, and validates `dfdl:binaryPackedSignCodes` for `packed`.
//! 2. **Time zone literal validation**: parses `dfdl:calendarTimeZone` and accepts runtime
//!    expressions, UTC/GMT numeric offsets, Olson `Area/Location` identifiers, and known
//!    standard time-zone abbreviations.
//! 3. **Calendar pattern syntax & type compatibility**: ensures `dfdl:calendarPattern` is present
//!    when `calendarPatternKind="explicit"` (outside `inputValueCalc`), contains at least one
//!    pattern letter, has balanced single quotes, limits consecutive `'S'` fractional-second
//!    digits to `<= 9`, and rejects date/time-incompatible LDML/ICU letters.
//! 4. **Text numeric base restrictions**: rejects `dfdl:textStandardBase != 10` on text
//!    `xs:float`, `xs:double`, and `xs:decimal` elements.
//! 5. **Epoch-based binary calendars** (`binarySeconds`, `binaryMilliseconds`): restricts them
//!    to `xs:dateTime`, forbids `Prefixed`/`Pattern` length kinds, and enforces exact 32-bit
//!    (`binarySeconds`) or 64-bit (`binaryMilliseconds`) static lengths.
//! 6. **Packed/BCD binary calendars** (`packed`, `bcd`, `ibm4690Packed`): forbids implicit
//!    lengths for non-`inputValueCalc` elements, enforces nibble-multiple (`bits % 4 == 0`)
//!    static lengths, and validates explicit binary calendar pattern tokens via
//!    `validate_binary_calendar_pattern`.
//!
//! # Key Invariants
//!
//! - All checks operate read-only against `args.elem_scope`, `args.effective_elem_props`,
//!   `args.parent_props`, and `resolved_props`, failing fast on the first `SchemaDefinition`
//!   error.
//! - Elements computed via `dfdl:inputValueCalc` are exempt from parse-time `calendarPattern`
//!   presence and binary packed/BCD length requirements because no wire bytes are parsed.
//! - Static lengths in `LengthUnits::Bits` map `1:1` to bits; `LengthUnits::Bytes` and
//!   `LengthUnits::Characters` scale by `8` using saturating multiplication.
//! - Runtime DFDL expressions in `calendarTimeZone` (and non-numeric expressions in `length`)
//!   defer value validation to runtime rather than failing static compilation.
//!
//! # Accepted `dfdl:calendarTimeZone` Literals
//!
//! Non-empty static literals (after stripping surrounding whitespace) must match one of:
//!
//! ```text
//! Offset form:   [UTC|GMT](+|-)H[H][:MM]   (e.g. "+02:00", "UTC-5", "GMT+05:30")
//! Olson/IANA ID: seg1/seg2[/...]           (segments: ASCII alphanumeric, '_', '-', '+')
//! Abbreviation:  UTC, GMT, Z, EST/EDT, CST/CDT, MST/MDT, PST/PDT, HST, AKST/AKDT,
//!                AST/ADT, CET/CEST, EET/EEST, WET/WEST, BST, IST, JST, KST, AEST/AEDT
//! ```
//!
//! # Calendar Pattern Letter Compatibility
//!
//! Unquoted ASCII letters in `dfdl:calendarPattern` must belong to the ICU/LDML calendar
//! symbol set (`G, y, Y, u, U, r, Q, q, M, L, w, W, d, D, F, g, E, e, c, a, b, B, h, H, K, k,
//! m, s, S, A, z, Z, O, v, V, X, x`). Consecutive `'S'` fractional-second digits are capped at
//! `9` (nanoseconds), and `xs:date` / `xs:time` forbid incompatible time or date fields.
//!
//! # Binary Calendar Widths & Alignment
//!
//! - `binarySeconds`: `xs:dateTime` only; exact 32-bit width (`LengthKind::Prefixed` and
//!   `LengthKind::Pattern` disallowed).
//! - `binaryMilliseconds`: `xs:dateTime` only; exact 64-bit width (`LengthKind::Prefixed` and
//!   `LengthKind::Pattern` disallowed).
//! - `packed` / `bcd` / `ibm4690Packed`: `xs:date`, `xs:time`, or `xs:dateTime`; cannot use
//!   `LengthKind::Implicit` without an explicit length; static bit length must be a multiple
//!   of 4 bits (nibble-aligned); explicit patterns must pass `validate_binary_calendar_pattern`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind`, `length`, and `lengthUnits`)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties specific to text numbers, including `textStandardBase`)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties specific to calendar types)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text calendar representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar representation)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarPattern` and `dfdl:calendarPatternKind`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in `date`, `time`, `dateTime`, and numeric types)

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

use super::binary_checks::validate_binary_packed_sign_codes;

// Post-resolution calendar and text-radix validation helpers attached to `SchemaCompiler`.
impl SchemaCompiler<'_> {
    /// Validates post-resolution calendar properties and non-decimal text numeric base rules.
    ///
    /// Performs static Schema Definition validation for lowered elements of calendar simple
    /// types (`xs:date`, `xs:time`, `xs:dateTime`), covering binary calendar representations,
    /// time-zone syntax, `dfdl:calendarPattern` grammar and type-specific field letters,
    /// epoch-based bit widths, and nibble-aligned packed/BCD lengths. Also verifies that
    /// non-decimal `dfdl:textStandardBase` values (`!= 10`) are not used on text
    /// `xs:float`, `xs:double`, or `xs:decimal` elements.
    ///
    /// # Arguments
    ///
    /// * `elem` - Element AST node whose `name.local_name` is included in diagnostic messages.
    /// * `args` - Bundled `ResolvedValidationArgs` supplying `parent_props`, `effective_elem_props`,
    ///   `elem_scope`, `compiled_type`, and `elem_has_direct_pat`.
    /// * `resolved_props` - Materialized `ResolvedProperties` IR for `elem`, inspected read-only
    ///   for representation, length, base, and calendar settings.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when all applicable calendar and text-base checks succeed (or when the
    /// element's `compiled_type` is not subject to these checks).
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` with `DFDLErrorKind::SchemaDefinition` (or an unterminated
    /// expression error from `PropertySyntax::parse`) if any invariant is violated:
    /// - `binaryCalendarRep` is `bcd` or `ibm4690Packed` without `calendarPatternKind="explicit"`.
    /// - `binaryCalendarRep` is `packed` and `dfdl:binaryPackedSignCodes` is missing or invalid.
    /// - `dfdl:calendarTimeZone` is an unterminated expression or an unrecognized non-empty literal.
    /// - `calendarPatternKind="explicit"` without `dfdl:calendarPattern` (for non-`inputValueCalc` elements).
    /// - `dfdl:calendarPattern` lacks pattern letters, contains invalid LDML letters, exceeds 9
    ///   consecutive `'S'` digits, contains letters disallowed for `xs:date`/`xs:time`, or has an
    ///   unclosed `'`.
    /// - `representation="text"` with `textStandardBase != 10` on `xs:float`, `xs:double`, or `xs:decimal`.
    /// - `binarySeconds` or `binaryMilliseconds` used on `xs:date` / `xs:time`, combined with
    ///   `Prefixed`/`Pattern` `lengthKind`, or given a static length other than 32 / 64 bits.
    /// - `packed`, `bcd`, or `ibm4690Packed` calendar with `lengthKind="implicit"` and no explicit
    ///   length, non-nibble-multiple (`bits % 4 != 0`) static length, or invalid binary pattern tokens.
    ///
    /// # Property Source Distinction
    ///
    /// This pass intentionally reads from three complementary property views:
    /// - `args.elem_scope` (`PropertyScope`): walks element/type properties up through enclosing
    ///   format defaults for string-valued properties (`representation`, `binaryCalendarRep`,
    ///   `calendarPatternKind`, `calendarTimeZone`, `calendarPattern`, `binaryPackedSignCodes`).
    /// - `args.effective_elem_props` / `args.parent_props` (`PropertyStore`): inspects merged
    ///   element/type attributes directly (used for `calendarPattern` syntax when
    ///   `elem_has_direct_pat` is true, and to resolve `calendarPatternKind` over `parent_props`).
    /// - `resolved_props` (`ResolvedProperties`): supplies typed, materialized IR fields
    ///   (`text_standard_base`, `length_kind`, `length`, `length_units`, `binary_calendar_rep()`).
    ///
    /// # Edge-Case Behavior
    ///
    /// - When `calendarPatternKind="implicit"` and `elem_has_direct_pat` is `false`, any
    ///   inherited `calendarPattern` on an enclosing format block is not re-validated here.
    /// - A runtime DFDL expression in `calendarTimeZone` (e.g., `"{ ../tz }"`) passes static
    ///   validation unless its braces are unterminated, whereas empty/whitespace-only literals
    ///   are treated as unconfigured time zones.
    /// - Binary `xs:dateTime` elements with `binarySeconds` or `binaryMilliseconds` whose
    ///   `length` is a non-constant DFDL expression skip the static `32`/`64`-bit check and are
    ///   validated at runtime.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178)
    pub(super) fn validate_calendar_resolved(
        &self,
        elem: &XsdElement,
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        // Unpack the borrowed validation context needed across calendar and numeric checks.
        let crate::compiler::lower::element::ResolvedValidationArgs {
            effective_elem_props,
            elem_scope,
            compiled_type,
            elem_has_direct_pat,
            ..
        } = *args;
        // Default representation to "text" per DFDL scoping when omitted in scope.
        let rep = elem_scope
            .get_property(PropertyKey::Representation)
            .unwrap_or("text");
        // Calendar-specific checks apply only to simple calendar types (Date, Time, DateTime).
        if let CompiledType::Simple(st) = compiled_type {
            if matches!(
                st,
                dfdl_core::infoset::DfdlSimpleType::Time
                    | dfdl_core::infoset::DfdlSimpleType::DateTime
                    | dfdl_core::infoset::DfdlSimpleType::Date
            ) {
                // Inspect scoped calendar representation and pattern-kind properties.
                let bin_cal_rep = elem_scope.get_property(PropertyKey::BinaryCalendarRep);
                let cal_pattern_kind = elem_scope
                    .get_property(PropertyKey::CalendarPatternKind)
                    .unwrap_or("implicit");

                // 1. Validate binary calendar pattern-kind prerequisites and packed sign codes.
                // Per DFDL §13.13, `bcd` and `ibm4690Packed` have no implicit pattern layout and
                // therefore require `calendarPatternKind="explicit"`, while `packed` additionally
                // depends on `dfdl:binaryPackedSignCodes` to interpret sign nibbles.
                if rep == "binary" {
                    if let Some(bcr) = bin_cal_rep {
                        // BCD and IBM-4690 packed calendars have no implicit default pattern.
                        if (bcr == "bcd" || bcr == "ibm4690Packed")
                            && cal_pattern_kind != "explicit"
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: calendarPatternKind must be 'explicit' when binaryCalendarRep='{}'",
                                bcr
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidCalendarConfig,
                                &msg,
                            ));
                        }
                        // Packed binary calendars require a valid 4-nibble `dfdl:binaryPackedSignCodes`.
                        if bcr == "packed" {
                            validate_binary_packed_sign_codes(elem_scope)?;
                        }
                    }
                }

                // 2. Validate `dfdl:calendarTimeZone` syntax (deferring valid DFDL expressions).
                if let Some(tz_raw) = elem_scope.get_property(PropertyKey::CalendarTimeZone) {
                    // Distinguish runtime `{...}` expressions from static literal time-zone names.
                    let tz_lit = match dfdl_core::expr::PropertySyntax::parse(tz_raw) {
                        // Runtime expressions cannot be validated statically; treat as empty literal.
                        dfdl_core::expr::PropertySyntax::Expression(_) => "",
                        // Reject malformed `{...` expressions immediately during schema compilation.
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        // Trim whitespace around static time-zone literals before matching formats.
                        dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
                    };
                    // Empty literal means either no time zone or a runtime expression skipped above.
                    if !tz_lit.is_empty() {
                        let tz = tz_lit;
                        // Allow optional "UTC" or "GMT" prefix before a signed numeric offset.
                        let rest = tz
                            .strip_prefix("UTC")
                            .or_else(|| tz.strip_prefix("GMT"))
                            .unwrap_or(tz);
                        // Accept `+H`, `-HH`, `+H:MM`, `-HH:MM`, etc. (1-2 hour digits, optional 2-digit minutes).
                        let is_offset = if let Some(digits) =
                            rest.strip_prefix('+').or_else(|| rest.strip_prefix('-'))
                        {
                            // Split on ':' to distinguish hour-only offsets from `HH:MM` offsets.
                            let parts: Vec<&str> = digits.split(':').collect();
                            match parts.as_slice() {
                                // Hour-only offset: 1 or 2 ASCII digits (e.g. `UTC+5`, `-08`).
                                [h] => {
                                    (1..=2).contains(&h.len())
                                        && h.chars().all(|c| c.is_ascii_digit())
                                }
                                // Hour-and-minute offset: 1-2 hour digits and exactly 2 minute digits (e.g. `+05:30`).
                                [h, m] => {
                                    (1..=2).contains(&h.len())
                                        && m.len() == 2
                                        && h.chars().all(|c| c.is_ascii_digit())
                                        && m.chars().all(|c| c.is_ascii_digit())
                                }
                                // More than one colon or empty split cannot form a valid offset.
                                _ => false,
                            }
                        } else {
                            // Missing leading '+' or '-' sign disqualifies numeric offset syntax.
                            false
                        };
                        // Accept Olson/IANA zone IDs structured as non-empty `/`-separated segments (e.g., `America/New_York`, `Etc/GMT+5`).
                        let is_olson = tz.contains('/')
                            && tz.split('/').all(|seg| {
                                !seg.is_empty()
                                    && seg.chars().all(|c| {
                                        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+')
                                    })
                            });
                        // Accept standard UTC/GMT/Z and common North American, European, and Asia-Pacific abbreviations.
                        let is_known_abbr = matches!(
                            tz,
                            "UTC"
                                | "GMT"
                                | "Z"
                                | "EST"
                                | "EDT"
                                | "CST"
                                | "CDT"
                                | "MST"
                                | "MDT"
                                | "PST"
                                | "PDT"
                                | "HST"
                                | "AKST"
                                | "AKDT"
                                | "AST"
                                | "ADT"
                                | "CET"
                                | "CEST"
                                | "EET"
                                | "EEST"
                                | "WET"
                                | "WEST"
                                | "BST"
                                | "IST"
                                | "JST"
                                | "KST"
                                | "AEST"
                                | "AEDT"
                        );
                        // Fail if the non-empty literal matches none of the recognized time-zone forms.
                        if !is_offset && !is_olson && !is_known_abbr {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidCalendarConfig,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid dfdl:calendarTimeZone '{}' on element '{}'",
                                    tz_raw, elem.name.local_name
                                ),
                            ));
                        }
                    }
                }

                // 3. Validate `dfdl:calendarPattern` presence, quoting, letters, and type compatibility.
                // DFDL §13.14: `dfdl:calendarPattern` is required when `calendarPatternKind` is `explicit`
                // (unless `inputValueCalc` synthesizes the value without parsing wire bytes).
                if resolved_props.input_value_calc_prop.is_none()
                    && cal_pattern_kind == "explicit"
                    && elem_scope
                        .get_property(PropertyKey::CalendarPattern)
                        .is_none()
                {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidCalendarConfig,
                        "Schema Definition Error: Property calendarPattern is not defined when calendarPatternKind='explicit'",
                    ));
                }
                // Validate the pattern string whenever `calendarPatternKind='explicit'` or the element
                // directly specifies a `dfdl:calendarPattern` attribute/property (even under `implicit`,
                // a locally authored invalid pattern must still be diagnosed).
                if cal_pattern_kind == "explicit" || elem_has_direct_pat {
                    if let Some(cal_pattern) = effective_elem_props.get_property("calendarPattern")
                    {
                        // A calendar pattern must contain at least one ASCII pattern letter (not only literals/punctuation).
                        if !cal_pattern.chars().any(|c| c.is_ascii_alphabetic()) {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidCalendarConfig,
                                "Schema Definition Error: dfdl:calendarPattern contains no pattern letters",
                            ));
                        }
                        // Track ICU/LDML single-quoted literal spans and consecutive `'S'` fractional-second letters.
                        let mut in_quote = false;
                        let mut s_count: usize = 0;
                        let mut pat_chars = cal_pattern.chars().peekable();
                        while let Some(ch) = pat_chars.next() {
                            if ch == '\'' {
                                // Inside quotes, doubled `''` represents an escaped literal apostrophe without closing.
                                if in_quote && pat_chars.peek() == Some(&'\'') {
                                    // Consume the second apostrophe of the `''` escape pair.
                                    let _ = pat_chars.next();
                                } else {
                                    // Toggle literal-quote mode on an unescaped single quote.
                                    in_quote = !in_quote;
                                }
                                // Any quote boundary breaks a contiguous `'S'` run.
                                s_count = 0;
                            } else if !in_quote && ch.is_ascii_alphabetic() {
                                // Reject ASCII letters that are not valid ICU/LDML calendar pattern symbols per DFDL §13.11:
                                // era/year (`G,y,Y,u,U,r`), quarter/month/week (`Q,q,M,L,w,W`), day (`d,D,F,g,E,e,c`),
                                // day-period/hour/min/sec (`a,b,B,h,H,K,k,m,s,S,A`), and time zone (`z,Z,O,v,V,X,x`).
                                if !matches!(
                                    ch,
                                    'G' | 'y'
                                        | 'Y'
                                        | 'u'
                                        | 'U'
                                        | 'r'
                                        | 'Q'
                                        | 'q'
                                        | 'M'
                                        | 'L'
                                        | 'w'
                                        | 'W'
                                        | 'd'
                                        | 'D'
                                        | 'F'
                                        | 'g'
                                        | 'E'
                                        | 'e'
                                        | 'c'
                                        | 'a'
                                        | 'b'
                                        | 'B'
                                        | 'h'
                                        | 'H'
                                        | 'K'
                                        | 'k'
                                        | 'm'
                                        | 's'
                                        | 'S'
                                        | 'A'
                                        | 'z'
                                        | 'Z'
                                        | 'O'
                                        | 'v'
                                        | 'V'
                                        | 'X'
                                        | 'x'
                                ) {
                                    let msg = alloc::format!(
                                    "Schema Definition Error: Invalid pattern character '{}' in dfdl:calendarPattern '{}'",
                                    ch, cal_pattern
                                );
                                    return Err(DFDLError::sde(
                                        dfdl_core::SdeKind::InvalidCalendarConfig,
                                        &msg,
                                    ));
                                }
                                // Cap consecutive `'S'` fractional-second precision at 9 digits (nanoseconds).
                                if ch == 'S' {
                                    // Use saturating addition to avoid overflow on pathological long `'S'` runs.
                                    s_count = s_count.saturating_add(1);
                                    if s_count > 9 {
                                        // Format the XSD type name for the diagnostic message.
                                        let type_name = match st {
                                            dfdl_core::infoset::DfdlSimpleType::Time => "xs:time",
                                            dfdl_core::infoset::DfdlSimpleType::DateTime => {
                                                "xs:dateTime"
                                            }
                                            dfdl_core::infoset::DfdlSimpleType::Date => "xs:date",
                                            _ => "calendar",
                                        };
                                        let msg = alloc::format!(
                                        "Schema Definition Error: More than 9 fractional seconds unsupported in dfdl:calendarPattern for {}",
                                        type_name
                                    );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::InvalidCalendarConfig,
                                            &msg,
                                        ));
                                    }
                                } else {
                                    // Non-`'S'` pattern letter resets the fractional-second run counter.
                                    s_count = 0;
                                }
                                if resolved_props.representation
                                    == dfdl_sir::types::Representation::Binary
                                {
                                    // Validate binary calendar pattern once cleanly outside the per-character loop below.
                                }
                                // Enforce type-specific pattern restrictions per DFDL §13.11:
                                // `xs:date` carries no time-of-day or quarter fields (`H,h,K,k,m,s,S,a,A,Q`),
                                // while `xs:time` carries no era, year, quarter, month, day, or week fields.
                                if *st == dfdl_core::infoset::DfdlSimpleType::Date {
                                    // Reject hour, minute, second, AM/PM, millisecond-in-day, and quarter symbols on `xs:date`.
                                    if matches!(
                                        ch,
                                        'H' | 'h' | 'K' | 'k' | 'm' | 's' | 'S' | 'a' | 'A' | 'Q'
                                    ) {
                                        let msg = alloc::format!(
                                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:date",
                                        ch
                                    );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::InvalidCalendarConfig,
                                            &msg,
                                        ));
                                    }
                                } else if *st == dfdl_core::infoset::DfdlSimpleType::Time
                                    && matches!(
                                        ch,
                                        'G' | 'y'
                                            | 'Y'
                                            | 'u'
                                            | 'r'
                                            | 'U'
                                            | 'Q'
                                            | 'q'
                                            | 'M'
                                            | 'L'
                                            | 'd'
                                            | 'D'
                                            | 'F'
                                            | 'g'
                                            | 'E'
                                            | 'e'
                                            | 'c'
                                            | 'w'
                                            | 'W'
                                            | 'b'
                                    )
                                {
                                    // Reject calendar-date, week, and flexible day-period `'b'` symbols on `xs:time`.
                                    let msg = alloc::format!(
                                    "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:time",
                                    ch
                                );
                                    return Err(DFDLError::sde(
                                        dfdl_core::SdeKind::InvalidCalendarConfig,
                                        &msg,
                                    ));
                                }
                            } else {
                                // Quoted characters and non-alphabetic separators reset consecutive `'S'` tracking.
                                s_count = 0;
                            }
                        }
                        // Ensure all single-quoted literal spans in `dfdl:calendarPattern` were properly closed.
                        if in_quote {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidCalendarConfig,
                            "Schema Definition Error: Unclosed single quote in dfdl:calendarPattern",
                        ));
                        }
                    }
                }
            }
        }

        // 4. Reject non-decimal `dfdl:textStandardBase` (`!= 10`) on text floating-point and decimal types.
        // Per DFDL §13.6, alternative radices (e.g., base 2, 8, 16) apply only to integer text numbers.
        if resolved_props.text_standard_base != 10
            && resolved_props.representation == dfdl_sir::types::Representation::Text
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                match st {
                    // `xs:float` requires base-10 text representation.
                    dfdl_core::infoset::DfdlSimpleType::Float => {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for xs:float on element '{}'",
                            resolved_props.text_standard_base,
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::IncompatiblePropertyForType,
                            &msg,
                        ));
                    }
                    // `xs:double` requires base-10 text representation.
                    dfdl_core::infoset::DfdlSimpleType::Double => {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for xs:double on element '{}'",
                            resolved_props.text_standard_base,
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::IncompatiblePropertyForType,
                            &msg,
                        ));
                    }
                    // `xs:decimal` requires base-10 text representation.
                    dfdl_core::infoset::DfdlSimpleType::Decimal => {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for xs:decimal on element '{}'",
                            resolved_props.text_standard_base,
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::IncompatiblePropertyForType,
                            &msg,
                        ));
                    }
                    // Arbitrary-precision integer types permit non-decimal bases.
                    dfdl_core::infoset::DfdlSimpleType::Integer
                    | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger => {}
                    // Fixed-width integer and non-numeric simple types need no base restriction here.
                    _ => {}
                }
            }
        }

        // 5 & 6. Validate binary calendar representation constraints (epoch-based and packed/BCD).
        if resolved_props.representation == dfdl_sir::types::Representation::Binary {
            if let CompiledType::Simple(ref st) = compiled_type {
                // Epoch-based `binaryMilliseconds` counts milliseconds from `binaryCalendarEpoch` and
                // represents a full timestamp, so it is disallowed on date-only and time-only types.
                if matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Date
                        | dfdl_core::infoset::DfdlSimpleType::Time
                ) && resolved_props.binary_calendar_rep()
                    == dfdl_sir::types::BinaryCalendarRep::BinaryMilliseconds
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: binaryCalendarRep='binaryMilliseconds' is not allowed on element '{}' of type date/time",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidCalendarConfig,
                        &msg,
                    ));
                }

                // Epoch-based `binarySeconds` similarly encodes a full `xs:dateTime` offset and is
                // rejected on `xs:date` and `xs:time` (emitting the capitalized simple type label).
                if matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Date
                        | dfdl_core::infoset::DfdlSimpleType::Time
                ) && resolved_props.binary_calendar_rep()
                    == dfdl_sir::types::BinaryCalendarRep::BinarySeconds
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: binaryCalendarRep='binarySeconds' is not allowed with type {}",
                        if *st == dfdl_core::infoset::DfdlSimpleType::Date { "Date" } else { "Time" }
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidCalendarConfig,
                        &msg,
                    ));
                }

                // 5. For `xs:dateTime` with `binarySeconds` (32-bit) or `binaryMilliseconds` (64-bit),
                // forbid prefixed/pattern lengths and verify any statically known explicit length.
                if *st == dfdl_core::infoset::DfdlSimpleType::DateTime
                    && matches!(
                        resolved_props.binary_calendar_rep(),
                        dfdl_sir::types::BinaryCalendarRep::BinarySeconds
                            | dfdl_sir::types::BinaryCalendarRep::BinaryMilliseconds
                    )
                {
                    // Distinguish 32-bit seconds from 64-bit milliseconds epoch encoding.
                    let is_sec = resolved_props.binary_calendar_rep()
                        == dfdl_sir::types::BinaryCalendarRep::BinarySeconds;
                    // DFDL §13.13: `binarySeconds` is a 32-bit signed integer; `binaryMilliseconds` is 64-bit.
                    let expected_bits = if is_sec { 32 } else { 64 };
                    let rep_str = if is_sec {
                        "binarySeconds"
                    } else {
                        "binaryMilliseconds"
                    };
                    // Epoch integers have fixed wire widths and cannot use prefixed or regex-pattern length kinds.
                    if matches!(
                        resolved_props.length_kind,
                        dfdl_sir::types::LengthKind::Prefixed
                            | dfdl_sir::types::LengthKind::Pattern
                    ) {
                        let msg = alloc::format!(
                            "Schema Definition Error: binaryCalendarRep='{}' cannot use lengthKind='{:?}' on element '{}'",
                            rep_str, resolved_props.length_kind, elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidCalendarConfig,
                            &msg,
                        ));
                    }
                    // Resolve either a literal `dfdl:length` or a constant `{N}` / `N` length expression;
                    // non-constant expressions evaluate to `None` and are checked at runtime instead.
                    let static_length = resolved_props.length.or_else(|| {
                        resolved_props.length_expr_str().and_then(|expr| {
                            // Strip optional `{...}` expression braces before attempting integer parsing.
                            let trimmed = expr
                                .trim()
                                .trim_start_matches('{')
                                .trim_end_matches('}')
                                .trim();
                            trimmed.parse::<usize>().ok()
                        })
                    });
                    // Convert static length to bits (`1:1` for Bits, `8x` otherwise) and require exact epoch width.
                    if let Some(explicit_len) = static_length {
                        // Scale non-bit units (Bytes / Characters) to bits using saturating multiplication.
                        let bits = match resolved_props.length_units {
                            // Bit lengths map 1:1.
                            dfdl_sir::types::LengthUnits::Bits => explicit_len,
                            // Byte and character units map to 8-bit octets via saturating multiplication.
                            _ => explicit_len.saturating_mul(8),
                        };
                        // Reject any static length that does not match 32 bits (`binarySeconds`) or 64 bits (`binaryMilliseconds`).
                        if bits != expected_bits {
                            let msg = alloc::format!(
                                "Schema Definition Error: binary xs:dateTime must be {} bits when binaryCalendarRep='{}' on element '{}'",
                                expected_bits, rep_str, elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidCalendarConfig,
                                &msg,
                            ));
                        }
                    }
                }

                // 6. Validate packed/BCD binary calendars (`packed`, `bcd`, `ibm4690Packed`) for parsed elements.
                // `inputValueCalc` elements are skipped because they do not consume wire bits.
                if resolved_props.input_value_calc_prop.is_none()
                    && matches!(
                        st,
                        dfdl_core::infoset::DfdlSimpleType::Date
                            | dfdl_core::infoset::DfdlSimpleType::Time
                            | dfdl_core::infoset::DfdlSimpleType::DateTime
                    )
                    && matches!(
                        resolved_props.binary_calendar_rep(),
                        dfdl_sir::types::BinaryCalendarRep::Packed
                            | dfdl_sir::types::BinaryCalendarRep::Bcd
                            | dfdl_sir::types::BinaryCalendarRep::Ibm4690Packed
                    )
                {
                    // Map the resolved enum variant back to the canonical DFDL property value for diagnostics
                    // and downstream `validate_binary_calendar_pattern` error messages.
                    let rep_name = match resolved_props.binary_calendar_rep() {
                        dfdl_sir::types::BinaryCalendarRep::Packed => "packed",
                        dfdl_sir::types::BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                        _ => "bcd",
                    };
                    // BCD/packed calendar lengths depend on the data layout and cannot default to `lengthKind="implicit"`;
                    // require either a non-implicit `lengthKind` or an explicit `length` / `length` expression.
                    if resolved_props.length_kind == dfdl_sir::types::LengthKind::Implicit
                        && resolved_props.length.is_none()
                        && resolved_props.length_expr_str().is_none()
                    {
                        // Format the infoset simple type name to match standard schema definition diagnostics.
                        let tname = match st {
                            dfdl_core::infoset::DfdlSimpleType::Date => "Date",
                            dfdl_core::infoset::DfdlSimpleType::Time => "Time",
                            _ => "DateTime",
                        };
                        let msg = alloc::format!(
                            "Schema Definition Error: Length of binary data '{t}' cannot be determined implicitly (Length of binary data '{t}' with binaryCalendarRep='{rep_name}' cannot be determined implicitly)",
                            t = tname
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidCalendarConfig,
                            &msg,
                        ));
                    }
                    // Extract a static explicit length if supplied literally or as a constant integer expression.
                    let static_length = resolved_props.length.or_else(|| {
                        resolved_props.length_expr_str().and_then(|expr| {
                            // Strip optional `{...}` expression delimiters before checking for a static integer.
                            let trimmed = expr
                                .trim()
                                .trim_start_matches('{')
                                .trim_end_matches('}')
                                .trim();
                            trimmed.parse::<usize>().ok()
                        })
                    });
                    // Packed and BCD digits occupy 4-bit nibbles, so any static bit length must be divisible by 4.
                    if let Some(explicit_len) = static_length {
                        // Convert explicit length into bits according to `resolved_props.length_units`.
                        let bits = match resolved_props.length_units {
                            // Bit lengths map 1:1 without scaling.
                            dfdl_sir::types::LengthUnits::Bits => explicit_len,
                            // Byte lengths scale by 8 bits per byte using saturating arithmetic.
                            dfdl_sir::types::LengthUnits::Bytes => explicit_len.saturating_mul(8),
                            // Fallback for any remaining length unit (e.g., Characters): scale by 8 bits.
                            _ => explicit_len.saturating_mul(8),
                        };
                        // Reject bit lengths that leave a partial nibble (`bits % 4 != 0`).
                        if bits % 4 != 0 {
                            let msg = alloc::format!(
                                "Schema Definition Error: The given length ({} bits) must be a multiple of 4 when using binaryCalendarRep='{}' on element '{}'",
                                bits,
                                rep_name,
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidCalendarConfig,
                                &msg,
                            ));
                        }
                    }

                    // Validate that explicit binary calendar patterns contain only digit-producing pattern tokens.
                    // Only explicit binary packed/BCD patterns require binary digit-token validation;
                    // implicit patterns or missing pattern strings are not validated here.
                    if resolved_props.representation == dfdl_sir::types::Representation::Binary
                        && resolved_props.calendar_pattern_kind_explicit()
                        && matches!(
                            resolved_props.binary_calendar_rep(),
                            dfdl_sir::types::BinaryCalendarRep::Packed
                                | dfdl_sir::types::BinaryCalendarRep::Bcd
                                | dfdl_sir::types::BinaryCalendarRep::Ibm4690Packed
                        )
                    {
                        if let Some(pat) = resolved_props.calendar_pattern_str() {
                            // Delegate full token-level validation for binary digits (`y`, `M`, `d`, `H`, `m`, `s`, etc.).
                            dfdl_sir::common::validate_binary_calendar_pattern(pat, *st, rep_name)?;
                        }
                    }
                }
            }
        }

        Ok(())
    }
}
