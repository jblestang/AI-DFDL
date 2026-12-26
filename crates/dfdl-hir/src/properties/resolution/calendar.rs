//! DFDL §13.11–§13.13: Properties Specific to Calendar (Common, Text & Binary Representation).
//!
//! # Architecture Role
//!
//! Resolves common, text, and binary calendar formatting and parsing properties from a
//! `PropertyStore` and an optional inherited `parent` `PropertyStore`, returning an
//! intermediate `CalendarProps` bundle consumed by `to_resolved_properties_with_limits` in
//! `resolution::mod` to populate cold-boxed `CalendarProperties` on `ResolvedProperties`.
//!
//! # Key Invariants
//!
//! - **Pattern Kind & Eager Compilation**: When `dfdl:calendarPatternKind` is `"explicit"`,
//!   `dfdl:calendarPattern` is retrieved from the store (or parent), rejected if empty, and
//!   compiled into a `CompiledCalendarPattern`. When `"implicit"` (default), both
//!   `calendar_pattern_prop` and `compiled_calendar_pattern` remain `None` so ISO-8601
//!   type defaults apply.
//! - **Expression Support Asymmetry**: Per DFDL §13.11, `dfdl:calendarLanguage` accepts both
//!   static language tags and `{ expr }` DFDL expressions (static literals are syntax-checked
//!   immediately), whereas `dfdl:calendarPattern` and `dfdl:calendarTimeZone` are literal-only
//!   and wrapped via `DfdlProp::constant`.
//! - **Epoch & Binary Pattern Validation**: `dfdl:binaryCalendarEpoch` must be a valid
//!   ISO-8601 `xs:dateTime` string (`is_valid_xs_date_time`), emitting targeted
//!   `DAY_OF_MONTH` (`1..=31`) diagnostics when appropriate. Digit-producing restrictions for
//!   `packed`, `bcd`, and `ibm4690Packed` binary calendars are checked by
//!   `validate_binary_calendar_pattern`.
//! - **Bounded Integer Calendar Controls**: `dfdl:calendarDaysInFirstWeek` is restricted to
//!   `1..=7` (default `1`) and `dfdl:calendarCenturyStart` to `0..=99` (default `53`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Character Entities)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Pad Character Rules)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties Specific to Calendar with Text or Binary Representation)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (DFDL Calendar Pattern)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Properties Specific to Calendar with Text Representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Properties Specific to Calendar with Binary Representation)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:date`, `xs:time`, `xs:dateTime`)

use alloc::string::String;

use crate::ir::{
    BinaryCalendarRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, DfdlProp, TextJustification,
};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::super::entities::decode_pad_character;
use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for DFDL §13.11–§13.13 Calendar (Common, Text & Binary).
///
/// Aggregates validated calendar representation fields prior to cold-boxing into
/// `CalendarProperties` inside `resolution::to_resolved_properties_with_limits`.
pub(super) struct CalendarProps {
    // §13.11 Properties Specific to Calendar with Text or Binary Representation
    /// Optional explicit `dfdl:calendarPattern` wrapped as a constant `DfdlProp<String>`
    /// (`None` when `calendarPatternKind` is `"implicit"` or the pattern property is unset).
    /// DFDL expressions are not permitted on `dfdl:calendarPattern`.
    pub calendar_pattern_prop: Option<DfdlProp<String>>,
    /// Pre-compiled ICU-style calendar pattern token stream produced when
    /// `calendarPatternKind` is `"explicit"` and `dfdl:calendarPattern` is non-empty.
    pub compiled_calendar_pattern: Option<crate::ir::CompiledCalendarPattern>,
    /// Optional `dfdl:calendarLanguage` tag or `{ expr }` DFDL expression (`None` when unset).
    /// Static literal tags are syntax-checked against `[A-Za-z]{1,8}([-_][A-Za-z0-9]{1,8})*`.
    pub calendar_language_prop: Option<DfdlProp<String>>,
    /// Optional `dfdl:calendarTimeZone` wrapped as a constant `DfdlProp<String>` after
    /// syntax validation (`UTC`, `GMT`, `Etc/GMT±h`, `±hh:mm`, `Z`, or built-in IANA zone).
    pub calendar_time_zone_prop: Option<DfdlProp<String>>,
    /// Calendar range-checking policy (`Strict` or `Lax`; defaults to `Lax`) controlling
    /// whether out-of-bounds calendar fields such as `24:00:00` or lenient dates are rejected.
    pub calendar_check_policy: CalendarCheckPolicy,
    /// First day of the week (`Monday`..=`Sunday`; defaults to `Sunday`) used when computing
    /// week-of-year (`w`) and localized day-of-week (`e`/`c`) pattern fields.
    pub calendar_first_day_of_week: CalendarFirstDayOfWeek,
    // §13.12 Properties Specific to Calendar with Text Representation
    /// Alignment direction (`Left`, `Right`, or `Center`; defaults to `Left`) used when
    /// padding or trimming text calendar representations (`dfdl:textCalendarJustification`).
    pub text_calendar_justification: TextJustification,
    /// Optional decoded pad character string (`dfdl:textCalendarPadCharacter`), keeping
    /// `%#rXX;` raw byte entities verbatim while decoding standard DFDL character entities.
    pub text_calendar_pad_character: Option<String>,
    // §13.13 Properties Specific to Calendar with Binary Representation
    /// Wire encoding for binary calendar elements (`BinarySeconds`, `BinaryMilliseconds`,
    /// `Packed`, `Ibm4690Packed`, or `Bcd`; defaults to `Bcd`).
    pub binary_calendar_rep: BinaryCalendarRep,
    /// Optional ISO-8601 `xs:dateTime` epoch reference for `binarySeconds` and
    /// `binaryMilliseconds` offsets (validated against XSD `xs:dateTime` syntax).
    pub binary_calendar_epoch: Option<String>,
    /// Minimum number of days required in the first week of a year or month (`1..=7`;
    /// defaults to `1`).
    pub calendar_days_in_first_week: u8,
    /// Two-digit pivot year (`0..=99`; defaults to `53`) defining the 100-year window
    /// used to resolve two-digit `yy` year pattern fields.
    pub calendar_century_start: u8,
    /// Whether daylight saving time adjustments apply to `dfdl:calendarTimeZone`
    /// (`true` for `"yes"`, `false` for `"no"`; defaults to `true`).
    pub calendar_observe_dst: bool,
    /// `true` when `dfdl:calendarPatternKind` resolves to `"explicit"`, `false` when
    /// `"implicit"` (default).
    pub calendar_pattern_kind_explicit: bool,
}

/// Resolves DFDL §13.11–§13.13 calendar properties (common, text, and binary) from `store`
/// and an optional inherited `parent` store.
///
/// Enforces enum validity, compiles explicit calendar patterns, validates static language
/// tags, time zones, and ISO-8601 binary epochs, decodes text calendar pad characters, and
/// range-checks integer week/century parameters.
///
/// # Arguments
///
/// * `store` - Local `PropertyStore` for the schema component being compiled.
/// * `parent` - Optional enclosing or default-format `PropertyStore` for inheritable lookup.
///
/// # Returns
///
/// `Ok(CalendarProps)` containing all validated calendar properties ready for cold-boxing.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any of the following fail:
/// - `textCalendarJustification` is not `"left"`, `"right"`, or `"center"`.
/// - `calendarPatternKind` is not `"implicit"` or `"explicit"`.
/// - `calendarPatternKind` is `"explicit"` and `calendarPattern` is empty or syntactically invalid.
/// - `calendarLanguage` has an unterminated `{` expression or invalid language tag syntax.
/// - `calendarTimeZone` fails timezone grammar or IANA lookup validation.
/// - `binaryCalendarRep` is not a recognized DFDL §13.13 representation keyword.
/// - `binaryCalendarEpoch` is not a valid ISO-8601 `xs:dateTime` literal.
/// - `calendarObserveDST`, `calendarCheckPolicy`, or `calendarFirstDayOfWeek` has an unknown keyword.
/// - `calendarDaysInFirstWeek` is outside `1..=7` or `calendarCenturyStart` is outside `0..=99`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Common Properties)
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (DFDL Calendar Pattern)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text Calendar Properties)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Properties)
pub(super) fn resolve_calendar(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<CalendarProps> {
    // Resolve text calendar justification (§13.12); defaults to "left".
    let tcj_str = store.resolve_property(parent, "textCalendarJustification", "left");
    let text_calendar_justification = parse_justification("textCalendarJustification", tcj_str)?;

    // Resolve whether an explicit pattern or type-specific ISO default governs calendar parsing.
    let cal_pat_kind = store.resolve_property(parent, "calendarPatternKind", "implicit");
    let calendar_pattern_kind_explicit = cal_pat_kind == "explicit";
    let calendar_pattern = match cal_pat_kind {
        // Explicit mode fetches `dfdl:calendarPattern` from local or inherited format scope.
        "explicit" => store
            .get_property_or_inherited(PropertyKey::CalendarPattern, parent)
            .map(String::from),
        // Implicit mode ignores any inherited `calendarPattern` and uses XSD defaults.
        "implicit" => None,
        // Reject unrecognized `calendarPatternKind` keywords.
        other => {
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidCalendarConfig,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarPatternKind property: {}",
                    other
                ),
            ));
        }
    };
    // Eagerly compile explicit calendar patterns while rejecting empty pattern strings.
    let compiled_calendar_pattern = if calendar_pattern_kind_explicit {
        match calendar_pattern.as_deref() {
            // Non-empty explicit pattern: compile tokens without type restriction (checked later per type).
            Some(pat) if !pat.is_empty() => {
                Some(crate::ir::CompiledCalendarPattern::compile(pat, None)?)
            }
            // Explicit mode with an empty `calendarPattern=""` provides zero pattern letters.
            Some(_) => {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::InvalidCalendarConfig,
                    "Schema Definition Error: dfdl:calendarPattern contains no pattern letters",
                ));
            }
            // Pattern omitted here; binary/text calendar parsers report missing explicit patterns if needed.
            None => None,
        }
    } else {
        None
    };

    // Retrieve optional `dfdl:calendarLanguage`; literal values are syntax-checked at schema compile time.
    let calendar_language = store
        .get_property_or_inherited(PropertyKey::CalendarLanguage, parent)
        .map(String::from);
    if let Some(ref lang) = calendar_language {
        match dfdl_core::expr::PropertySyntax::parse(lang) {
            // Runtime DFDL expression `{ ... }`: deferred until evaluation against infoset.
            dfdl_core::expr::PropertySyntax::Expression(_) => {}
            // Static literal tag: trim surrounding whitespace and validate BCP-47-like subtag syntax.
            dfdl_core::expr::PropertySyntax::Literal(lit) => {
                dfdl_sir::common::validate_calendar_language_syntax(lit.trim())?;
            }
            // Unclosed `{` expression delimiter is always a schema definition error.
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                    unterminated,
                ));
            }
        }
    }

    // Retrieve and statically validate `dfdl:calendarTimeZone` (literal-only per DFDL §13.11).
    let calendar_time_zone = store
        .get_property_or_inherited(PropertyKey::CalendarTimeZone, parent)
        .map(String::from);
    if let Some(ref tz) = calendar_time_zone {
        dfdl_sir::common::validate_calendar_time_zone(tz)?;
    }

    // Resolve §13.13 binary calendar encoding; defaults to `"bcd"`.
    let binary_calendar_rep = match store.resolve_property(parent, "binaryCalendarRep", "bcd") {
        "binarySeconds" => BinaryCalendarRep::BinarySeconds,
        "binaryMilliseconds" => BinaryCalendarRep::BinaryMilliseconds,
        "packed" => BinaryCalendarRep::Packed,
        "ibm4690Packed" => BinaryCalendarRep::Ibm4690Packed,
        "bcd" => BinaryCalendarRep::Bcd,
        // Reject unknown binary calendar representation keywords.
        other => {
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidCalendarConfig,
                &alloc::format!(
                    "Schema Definition Error: Invalid binaryCalendarRep property: {}",
                    other
                ),
            ));
        }
    };

    // Retrieve and validate `dfdl:binaryCalendarEpoch` against ISO-8601 `xs:dateTime` syntax.
    let binary_calendar_epoch = store
        .get_property_or_inherited(PropertyKey::BinaryCalendarEpoch, parent)
        .map(String::from);
    if let Some(ref epoch_str) = binary_calendar_epoch {
        if !is_valid_xs_date_time(epoch_str) {
            // Inspect the date segment (handling optional leading '-' for BCE years) to surface
            // an explicit `DAY_OF_MONTH` range diagnostic when day `0` or `> 31` caused rejection.
            let day_out_of_range = epoch_str
                .split_once('T')
                .and_then(|(d, _)| d.strip_prefix('-').unwrap_or(d).split('-').nth(2))
                .and_then(|day_s| day_s.parse::<u32>().ok())
                .filter(|&d| d == 0 || d > 31);
            let msg = if let Some(bad_day) = day_out_of_range {
                alloc::format!(
                    "Schema Definition Error: Failed to parse binaryCalendarEpoch: DAY_OF_MONTH={}, valid range=1..31 (Invalid binaryCalendarEpoch '{}'; must be a valid xs:dateTime)",
                    bad_day, epoch_str
                )
            } else {
                alloc::format!(
                    "Schema Definition Error: Failed to parse binaryCalendarEpoch - Format must match the pattern 'uuuu-MM-dd'T'HH:mm:ss' or 'uuuu-MM-dd'T'HH:mm:ssZZZZ' (Invalid binaryCalendarEpoch '{}'; must be a valid xs:dateTime)",
                    epoch_str
                )
            };
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidCalendarConfig,
                &msg,
            ));
        }
    }

    // calendarPattern and calendarTimeZone do not accept DFDL expressions; calendarLanguage does.
    let calendar_pattern_prop = calendar_pattern.map(DfdlProp::constant);
    let calendar_language_prop = super::parse_optional_prop_str(calendar_language.as_deref())?;
    let calendar_time_zone_prop = calendar_time_zone.map(DfdlProp::constant);

    // Resolve DST observation flag (§13.11); defaults to `"yes"` (`true`).
    let calendar_observe_dst = match store.resolve_property(parent, "calendarObserveDST", "yes") {
        "yes" => true,
        "no" => false,
        other => {
            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidCalendarConfig,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarObserveDST property '{}' (must be 'yes' or 'no')",
                    other
                ),
            ));
        }
    };

    // Resolve strict vs. lax calendar field validation policy (§13.11); defaults to `"lax"`.
    let calendar_check_policy = match store.resolve_property(parent, "calendarCheckPolicy", "lax") {
        "strict" => CalendarCheckPolicy::Strict,
        "lax" => CalendarCheckPolicy::Lax,
        other => {
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidCalendarConfig,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarCheckPolicy property: {}",
                    other
                ),
            ));
        }
    };

    // Resolve first day of week (§13.11); defaults to `"Sunday"`.
    let calendar_first_day_of_week =
        match store.resolve_property(parent, "calendarFirstDayOfWeek", "Sunday") {
            "Monday" => CalendarFirstDayOfWeek::Monday,
            "Tuesday" => CalendarFirstDayOfWeek::Tuesday,
            "Wednesday" => CalendarFirstDayOfWeek::Wednesday,
            "Thursday" => CalendarFirstDayOfWeek::Thursday,
            "Friday" => CalendarFirstDayOfWeek::Friday,
            "Saturday" => CalendarFirstDayOfWeek::Saturday,
            "Sunday" => CalendarFirstDayOfWeek::Sunday,
            other => {
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidCalendarConfig,
                    &alloc::format!(
                        "Schema Definition Error: Invalid calendarFirstDayOfWeek property: {}",
                        other
                    ),
                ));
            }
        };

    // Decode §13.12 text calendar pad character while preserving `%#rXX;` raw byte tokens verbatim.
    let text_calendar_pad_character = store
        .get_property_or_inherited(PropertyKey::TextCalendarPadCharacter, parent)
        .map(decode_pad_character);

    // Parse §13.11 `calendarDaysInFirstWeek` (1..=7, default 1) after trimming XML whitespace.
    let cdfw_raw = store.resolve_property(parent, "calendarDaysInFirstWeek", "1");
    let calendar_days_in_first_week = cdfw_raw
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|v| (1..=7).contains(v))
        .ok_or_else(|| {
            DFDLError::sde(
                dfdl_types::SdeKind::InvalidCalendarConfig,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarDaysInFirstWeek '{}' (must be 1..=7)",
                    cdfw_raw
                ),
            )
        })?;

    // Parse §13.11 `calendarCenturyStart` (0..=99, default 53) after trimming XML whitespace.
    let ccs_raw = store.resolve_property(parent, "calendarCenturyStart", "53");
    let calendar_century_start = ccs_raw
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|v| *v <= 99)
        .ok_or_else(|| {
            DFDLError::sde(
                dfdl_types::SdeKind::InvalidCalendarConfig,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarCenturyStart '{}' (must be 0..=99)",
                    ccs_raw
                ),
            )
        })?;

    // Assemble the intermediate `CalendarProps` bundle for cold-boxing in `resolution::mod`.
    Ok(CalendarProps {
        calendar_pattern_prop,
        compiled_calendar_pattern,
        calendar_language_prop,
        calendar_time_zone_prop,
        calendar_check_policy,
        calendar_first_day_of_week,
        text_calendar_justification,
        text_calendar_pad_character,
        binary_calendar_rep,
        binary_calendar_epoch,
        calendar_days_in_first_week,
        calendar_century_start,
        calendar_observe_dst,
        calendar_pattern_kind_explicit,
    })
}

/// Validates that a `binaryCalendarRep` (`packed`, `bcd`, or `ibm4690Packed`) pattern
/// contains only digit-producing calendar pattern letters compatible with `simple_type`.
///
/// Executes a two-stage validation: first checking binary digit-token eligibility via
/// `CompiledCalendarPattern::parse_lenient` and `validate_binary_tokens`, then compiling
/// with `Some(simple_type)` to enforce full pattern syntax, forbidden letters (`'U'`, `'b'`,
/// `'B'`), fractional-second length (`<= 9`), and `xs:date`/`xs:time` field domain rules.
///
/// # Arguments
///
/// * `pat` - Raw `dfdl:calendarPattern` string specified on the binary calendar element.
/// * `simple_type` - Target XSD calendar simple type (`Date`, `Time`, or `DateTime`).
/// * `rep_name` - Binary calendar representation keyword included in diagnostics (e.g. `"bcd"`).
///
/// # Returns
///
/// `Ok(())` when every pattern token produces fixed-digit binary fields valid for `simple_type`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `pat` contains non-digit-producing tokens
/// (such as month names, weekdays, or zone names), invalid pattern syntax, or fields
/// disallowed for `simple_type`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (DFDL Calendar Pattern)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Properties Specific to Calendar with Binary Representation)
pub fn validate_binary_calendar_pattern(
    pat: &str,
    simple_type: dfdl_infoset::DfdlSimpleType,
    rep_name: &str,
) -> DFDLResult<()> {
    // Stage 1: Verify that all tokens yield digits compatible with BCD/packed binary formats.
    crate::ir::CompiledCalendarPattern::parse_lenient(pat)
        .validate_binary_tokens(simple_type, rep_name)?;
    // Stage 2: Enforce full DFDL §13.11.1 pattern compilation and `simple_type` field rules.
    crate::ir::CompiledCalendarPattern::compile(pat, Some(simple_type))?;
    Ok(())
}

/// Validates ISO-8601 `xs:dateTime` lexical syntax and calendar bounds for `dfdl:binaryCalendarEpoch`.
///
/// Accepts optional leading `-` (BCE years), 4+ digit year, valid month (`1..=12`), calendar-valid
/// day for the month/year (including leap years), `HH:MM:SS` (plus `24:00:00` end-of-day),
/// optional fractional seconds, and optional `Z` or `±HH:MM` timezone offset.
///
/// # Arguments
///
/// * `s` - Candidate `xs:dateTime` string to validate.
///
/// # Returns
///
/// `true` if `s` conforms to XSD `xs:dateTime` epoch grammar and calendar bounds; `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`dfdl:binaryCalendarEpoch`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime`)
#[inline]
pub(crate) fn is_valid_xs_date_time(s: &str) -> bool {
    // Delegate to the shared no-allocation Pest/calendar epoch validator in `dfdl_sir::common`.
    dfdl_sir::common::is_valid_xs_date_time_epoch(s)
}
