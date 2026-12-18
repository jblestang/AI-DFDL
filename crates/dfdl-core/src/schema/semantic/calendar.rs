//! Compiled Semantic IR calendar metadata and generic packed BCD numeric layouts (DFDL §13.11–§13.13).
//!
//! # Architecture Role
//!
//! Replaces ad-hoc calendar pattern string checks in backends with deduplicated `CalendarPlan`
//! entries pooled on `SemanticSchema`, including a generic slot-based `BcdNumericLayout`
//! compiled from any pure numeric BCD `CompiledCalendarPattern`. Both `ParserEngine` and
//! `UnparserEngine` read these lowered plans so calendar pattern compilation, century windowing,
//! and BCD nibble decoding are performed consistently once per schema.
//!
//! # Key Invariants
//!
//! - **Contiguous Nibble Coverage**: Every `BcdNumericLayout` partitions `[0..byte_len * 2]`
//!   nibbles into non-overlapping 2- or 4-nibble slots without gaps or duplicates.
//! - **Fast-Path Preconditions**: `BcdNumericLayout::try_compile` succeeds only for explicit
//!   constant byte lengths (`1..=8`), UTC/unspecified time zones, English/unspecified locale,
//!   pure numeric field tokens, and exact component completeness for `Date`, `Time`, or
//!   `DateTime`.
//! - **Explicit vs. Implicit Patterns**: When `dfdl:calendarPatternKind` is `'implicit'` or
//!   calendar properties contain dynamic `{ expr }` expressions, `bcd_layout` stays `None` and
//!   execution falls back to general calendar formatting.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Syntax)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Calendar Pattern Characters)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text Calendar Properties)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Properties)

extern crate alloc;
use alloc::string::String;

use crate::infoset::DfdlSimpleType;
use crate::schema::ir::{CalendarPatternToken, CompiledCalendarPattern, ResolvedProperties};
use crate::schema::types::{
    BinaryCalendarRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, LengthKind, LengthUnits,
    TextJustification,
};

/// Compact zero-based index into `SemanticSchema`'s deduplicated `CalendarPlan` pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CalendarPlanId(pub u16);

/// Logical date/time component encoded by a contiguous numeric BCD slot.
///
/// Maps supported fixed-width ICU calendar pattern tokens (§13.11.1) to their decimal
/// BCD slot semantics.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (ICU Calendar Pattern Syntax)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binaryCalendarRep="bcd"`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BcdFieldKind {
    /// Four-digit calendar year (`yyyy` or `uuuu`, 4 BCD nibbles / 2 bytes).
    Year4,
    /// Two-digit calendar year (`yy`, 2 BCD nibbles / 1 byte) resolved against `dfdl:calendarCenturyStart`.
    Year2,
    /// Two-digit month (`MM`, `01..=12`, 2 BCD nibbles / 1 byte).
    Month,
    /// Two-digit day of month (`dd`, `01..=31`, 2 BCD nibbles / 1 byte).
    Day,
    /// Two-digit 24-hour clock hour (`HH`, `00..=23`, 2 BCD nibbles / 1 byte).
    Hour24,
    /// Two-digit 12-hour clock hour (`hh`, `01..=12`, mapped `12 -> 00` in ISO time, 2 BCD nibbles / 1 byte).
    Hour12,
    /// Two-digit minute (`mm`, `00..=59`, 2 BCD nibbles / 1 byte).
    Minute,
    /// Two-digit second (`ss`, `00..=59`, 2 BCD nibbles / 1 byte).
    Second,
}

/// A single packed BCD field slot within a fixed-byte `BcdNumericLayout`.
///
/// Positions are measured in **zero-based 4-bit nibbles** from the start of the big-endian
/// packed BCD byte slice (most-significant nibble first within each byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BcdFieldSlot {
    /// Semantic date/time component represented by this slot.
    pub kind: BcdFieldKind,
    /// Zero-based nibble offset from the start of the BCD byte slice (always even here).
    pub nibble_offset: u8,
    /// Number of decimal BCD nibbles (`2` or `4`).
    pub nibble_len: u8,
}

impl BcdFieldSlot {
    /// Dummy zeroed slot used to initialize the fixed-size `[BcdFieldSlot; 6]` backing array.
    const EMPTY: Self = Self {
        kind: BcdFieldKind::Year4,
        nibble_offset: 0,
        nibble_len: 0,
    };
}

/// Generic compiled nibble-slot layout for fixed-length UTC/English numeric BCD calendars.
///
/// Covers any valid permutation of fixed numeric ICU tokens (`yyyy`/`uuuu`, `yy`, `MM`, `dd`,
/// `HH`, `hh`, `mm`, `ss`) matching the element's explicit byte width without hardcoding pattern
/// strings in parser or unparser fast paths. Because at most 6 logical components exist
/// (`Year`, `Month`, `Day`, `Hour`, `Minute`, `Second`), all layouts fit inline in `[BcdFieldSlot; 6]`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Tokens)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary BCD Calendar Representation)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BcdNumericLayout {
    /// Target XSD calendar simple type (`Date`, `Time`, or `DateTime`).
    pub simple_type: DfdlSimpleType,
    /// Exact serialized wire length in bytes (`1..=8`).
    pub byte_len: u8,
    /// Number of valid entries in `Self::slots` (`0..=6`).
    pub slot_count: u8,
    /// Ordered field slots covering all `byte_len * 2` nibbles without overlap.
    pub slots: [BcdFieldSlot; 6],
    /// Lowered `dfdl:calendarCenturyStart` threshold (`0..=99`) for `BcdFieldKind::Year2` resolution.
    pub century_start: u8,
}

impl BcdNumericLayout {
    /// Compiles a generic `BcdNumericLayout` from `compiled_pattern` when all semantic
    /// preconditions for direct numeric BCD execution hold; returns `None` otherwise.
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Target XSD calendar simple type (`Date`, `Time`, or `DateTime`).
    /// - `byte_len`: Explicit wire width in bytes (`1..=8`); must equal half the total nibbles.
    /// - `compiled_pattern`: Pre-parsed ICU calendar pattern IR tokens.
    /// - `time_zone`: Resolved static `dfdl:calendarTimeZone`, if any (must be `None`, `""`, or `"UTC"`).
    /// - `language`: Resolved static `dfdl:calendarLanguage`, if any (must be `None` or `"en"`).
    /// - `century_start`: Lowered `dfdl:calendarCenturyStart` pivot (`0..=99`) for `yy` years.
    ///
    /// # Returns
    ///
    /// `Some(BcdNumericLayout)` when the pattern consists solely of unique fixed-width numeric
    /// tokens whose nibble sum matches `byte_len * 2` and whose fields cover the required
    /// components of `simple_type`; `None` if general calendar formatting must be used instead.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Characters)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (BCD Calendar Representation)
    #[must_use]
    pub fn try_compile(
        simple_type: DfdlSimpleType,
        byte_len: u8,
        compiled_pattern: &CompiledCalendarPattern,
        time_zone: Option<&str>,
        language: Option<&str>,
        century_start: u8,
    ) -> Option<Self> {
        // Bound physical BCD byte width to `1..=8` bytes (up to 16 nibbles, e.g. `yyyyMMddHHmmss` = 7 bytes).
        if byte_len == 0 || byte_len > 8 {
            return None;
        }
        // Only XSD `date`, `time`, and `dateTime` have numeric BCD calendar fast paths.
        if !matches!(
            simple_type,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        ) {
            return None;
        }
        // Reject non-UTC or offset time zones; numeric BCD fast path does not apply zone shifts.
        if !time_zone.is_none_or(|tz| tz.is_empty() || tz == "UTC") {
            return None;
        }
        // Restrict locale to unspecified or `"en"` so calendar conventions stay standard Gregorian.
        if !language.is_none_or(|lang| lang == "en") {
            return None;
        }

        // Component uniqueness bitmask flags ensuring each logical field appears at most once.
        const BIT_YEAR: u8 = 1 << 0;
        const BIT_MONTH: u8 = 1 << 1;
        const BIT_DAY: u8 = 1 << 2;
        const BIT_HOUR: u8 = 1 << 3;
        const BIT_MIN: u8 = 1 << 4;
        const BIT_SEC: u8 = 1 << 5;

        let mut slots = [BcdFieldSlot::EMPTY; 6];
        let mut slot_count: usize = 0;
        let mut nibble_offset: u8 = 0;
        let mut seen_mask: u8 = 0;

        for tok in &compiled_pattern.tokens {
            // Disallow literal separators or quoted text in packed binary BCD fast-path layouts.
            let CalendarPatternToken::Field { ch, count } = *tok else {
                return None;
            };
            // Map only fixed-width 2- or 4-nibble numeric tokens to slot kinds.
            let (kind, nibble_len, bit) = match (ch, count) {
                ('y' | 'u', 4) => (BcdFieldKind::Year4, 4u8, BIT_YEAR),
                ('y', 2) => (BcdFieldKind::Year2, 2u8, BIT_YEAR),
                ('M', 2) => (BcdFieldKind::Month, 2u8, BIT_MONTH),
                ('d', 2) => (BcdFieldKind::Day, 2u8, BIT_DAY),
                ('H', 2) => (BcdFieldKind::Hour24, 2u8, BIT_HOUR),
                ('h', 2) => (BcdFieldKind::Hour12, 2u8, BIT_HOUR),
                ('m', 2) => (BcdFieldKind::Minute, 2u8, BIT_MIN),
                ('s', 2) => (BcdFieldKind::Second, 2u8, BIT_SEC),
                _ => return None,
            };
            // Reject duplicate logical components (e.g. `yyyy` + `yy`, or `HH` + `hh`) and overflow.
            if (seen_mask & bit) != 0 || slot_count >= slots.len() {
                return None;
            }
            seen_mask |= bit;
            if let Some(dst) = slots.get_mut(slot_count) {
                *dst = BcdFieldSlot {
                    kind,
                    nibble_offset,
                    nibble_len,
                };
            }
            slot_count = slot_count.saturating_add(1);
            nibble_offset = nibble_offset.checked_add(nibble_len)?;
        }

        // Require the pattern's total nibble count to match the explicit wire byte width exactly.
        let expected_nibbles = byte_len.checked_mul(2)?;
        if nibble_offset != expected_nibbles {
            return None;
        }
        // Verify that every component required by the XSD target type is present in the pattern.
        let required_mask = match simple_type {
            DfdlSimpleType::Time => BIT_HOUR | BIT_MIN | BIT_SEC,
            DfdlSimpleType::Date => BIT_YEAR | BIT_MONTH | BIT_DAY,
            DfdlSimpleType::DateTime => {
                BIT_YEAR | BIT_MONTH | BIT_DAY | BIT_HOUR | BIT_MIN | BIT_SEC
            }
            _ => return None,
        };
        if seen_mask != required_mask {
            return None;
        }

        Some(Self {
            simple_type,
            byte_len,
            slot_count: u8::try_from(slot_count).ok()?,
            slots,
            century_start,
        })
    }

    /// Returns the active slice of compiled BCD field slots.
    ///
    /// # Returns
    ///
    /// Borrowed slice `&self.slots[..self.slot_count]` in wire nibble order, or `&[]` if
    /// `slot_count` were ever out of bounds.
    #[inline]
    #[must_use]
    pub fn active_slots(&self) -> &[BcdFieldSlot] {
        // Defensive bounds-checked slice avoids panicking on malformed `slot_count`.
        self.slots
            .get(..usize::from(self.slot_count))
            .unwrap_or(&[])
    }
}

/// Lowered SIR calendar formatting plan pooled on `SemanticSchema`.
///
/// Captures all DFDL §13.11–§13.13 calendar representation, validation, timezone, locale,
/// pattern, text padding/justification, and binary epoch properties in a deduplicated record.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text Calendar Properties)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Properties)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarPlan {
    /// Physical binary calendar representation (`bcd`, `packed`, `binarySeconds`, `binaryMilliseconds`, etc.).
    pub binary_rep: BinaryCalendarRep,
    /// `true` when `dfdl:calendarPatternKind` is `'explicit'`; `false` for `'implicit'` default ISO patterns.
    pub pattern_kind_explicit: bool,
    /// Strict vs. lax calendar validation policy (`dfdl:calendarCheckPolicy`).
    pub check_policy: CalendarCheckPolicy,
    /// Century threshold (`dfdl:calendarCenturyStart`, `0..=99`) for resolving two-digit years.
    pub century_start: u8,
    /// First day of week (`dfdl:calendarFirstDayOfWeek`).
    pub first_day_of_week: CalendarFirstDayOfWeek,
    /// Minimum days in first week (`dfdl:calendarDaysInFirstWeek`, `1..=7`).
    pub days_in_first_week: u8,
    /// Non-empty static `dfdl:calendarTimeZone`, if constant (`""` is normalized to `None`).
    pub time_zone: Option<String>,
    /// Raw `dfdl:calendarTimeZone` string when explicitly defined (including `""` or `{ expr }`).
    pub time_zone_raw: Option<String>,
    /// Static or raw `{ expr }` `dfdl:calendarLanguage`, if defined.
    pub language: Option<String>,
    /// Raw `dfdl:calendarPattern` string when defined.
    pub pattern_raw: Option<String>,
    /// Pre-compiled `dfdl:calendarPattern` IR when present and statically compilable.
    pub compiled_pattern: Option<CompiledCalendarPattern>,
    /// DFDL `dfdl:calendarObserveDST` policy (`true` = `"yes"`).
    pub observe_dst: bool,
    /// DFDL `dfdl:textCalendarJustification` alignment for padded text calendars.
    pub text_calendar_justification: TextJustification,
    /// DFDL `dfdl:textCalendarPadCharacter`, if defined.
    pub text_calendar_pad_character: Option<String>,
    /// Reference epoch for binary seconds/milliseconds (`dfdl:binaryCalendarEpoch`).
    pub binary_epoch: Option<String>,
    /// Generic packed BCD numeric layout when statically valid for fast-path execution.
    pub bcd_layout: Option<BcdNumericLayout>,
}

impl CalendarPlan {
    /// Lowers a `CalendarPlan` for a calendar-typed element term from HIR properties.
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Element's resolved `DfdlSimpleType`.
    /// - `props`: Scoped HIR properties for the element.
    ///
    /// # Returns
    ///
    /// `Some(CalendarPlan)` when `simple_type` is `Date`, `Time`, or `DateTime`; `None` for
    /// non-calendar simple types.
    #[must_use]
    pub fn from_term_props(
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
    ) -> Option<Self> {
        // Ignore non-calendar scalar types even if ambient calendar properties exist in scope.
        if !matches!(
            simple_type,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        ) {
            return None;
        }
        Self::from_props_any(Some(simple_type), props)
    }

    /// Lowers a `CalendarPlan` for any term with calendar properties or a calendar simple type.
    ///
    /// Allows `simple_type_opt == None` when lowering ambient calendar properties (e.g., on
    /// formats/groups or `PropertyIntrospectionPlan`), while still computing `bcd_layout` only
    /// when a concrete calendar simple type and static explicit BCD preconditions are present.
    ///
    /// # Arguments
    ///
    /// - `simple_type_opt`: Concrete calendar `DfdlSimpleType` when lowering an element, or `None`.
    /// - `props`: Scoped HIR property bundle for the term.
    ///
    /// # Returns
    ///
    /// `Some(CalendarPlan)` when `simple_type_opt` is a calendar type or `props.calendar` is
    /// present; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Representation)
    #[must_use]
    pub fn from_props_any(
        simple_type_opt: Option<DfdlSimpleType>,
        props: &ResolvedProperties,
    ) -> Option<Self> {
        let is_cal_type = matches!(
            simple_type_opt,
            Some(DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime)
        );
        // Skip lowering when neither a calendar simple type nor explicit calendar props exist.
        if !is_cal_type && props.calendar.is_none() {
            return None;
        }
        let binary_rep = props.binary_calendar_rep();
        let pattern_kind_explicit = props.calendar_pattern_kind_explicit();
        // Preserve raw timezone (`""` or `{ expr }`) separately from normalized non-empty `time_zone`.
        let time_zone_raw = props.calendar_time_zone_str().map(String::from);
        let time_zone = time_zone_raw.clone().filter(|tz| !tz.is_empty());
        let language = props.calendar_language_str().map(String::from);
        let pattern_raw = props.calendar_pattern_str().map(String::from);
        let century_start = props.calendar_century_start();

        // Compute static explicit byte width for BCD fast-path matching; dynamic `{ expr }`
        // lengths or non-byte-aligned bit lengths disable static `BcdNumericLayout` compilation.
        let explicit_bcd_bytes = if props.length_kind == LengthKind::Explicit
            && !props.length_prop.as_ref().is_some_and(|p| p.is_expression())
        {
            props.length.and_then(|l| match props.length_units {
                LengthUnits::Bytes => u8::try_from(l).ok(),
                LengthUnits::Bits if l > 0 && l.is_multiple_of(8) => u8::try_from(l / 8).ok(),
                _ => None,
            })
        } else {
            None
        };

        // Any dynamic `{ expr }` calendar property prevents static BCD slot compilation.
        let dyn_cal_props = props
            .calendar_pattern_prop()
            .is_some_and(|p| p.is_expression())
            || props
                .calendar_time_zone_prop()
                .is_some_and(|p| p.is_expression())
            || props
                .calendar_language_prop()
                .is_some_and(|p| p.is_expression());

        // Attempt generic `BcdNumericLayout` compilation only for static explicit-pattern BCD elements.
        let bcd_layout = if is_cal_type
            && binary_rep == BinaryCalendarRep::Bcd
            && pattern_kind_explicit
            && !dyn_cal_props
        {
            simple_type_opt.zip(explicit_bcd_bytes).and_then(|(st, byte_len)| {
                let pat = props.calendar_pattern_str().filter(|p| !p.is_empty())?;
                // Reuse the HIR precompiled pattern when its raw string matches; otherwise compile once here.
                let compiled_owned;
                let compiled = match props.compiled_calendar_pattern() {
                    Some(c) if c.raw == pat => c,
                    _ => {
                        compiled_owned = CompiledCalendarPattern::compile(pat, Some(st)).ok()?;
                        &compiled_owned
                    }
                };
                BcdNumericLayout::try_compile(
                    st,
                    byte_len,
                    compiled,
                    time_zone.as_deref(),
                    language.as_deref(),
                    century_start,
                )
            })
        } else {
            None
        };

        // Assemble the deduplicated `CalendarPlan` record for interning on `SemanticSchema`.
        Some(Self {
            binary_rep,
            pattern_kind_explicit,
            check_policy: props.calendar_check_policy(),
            century_start,
            first_day_of_week: props.calendar_first_day_of_week(),
            days_in_first_week: props.calendar_days_in_first_week(),
            time_zone,
            time_zone_raw,
            language,
            pattern_raw,
            compiled_pattern: props.compiled_calendar_pattern().cloned(),
            observe_dst: props.calendar_observe_dst(),
            text_calendar_justification: props.text_calendar_justification(),
            text_calendar_pad_character: props.text_calendar_pad_character().map(String::from),
            binary_epoch: props.binary_calendar_epoch().map(String::from),
            bcd_layout,
        })
    }
}
