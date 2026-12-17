//! Compiled Semantic IR calendar metadata and generic packed BCD numeric layouts (DFDL §13.11–§13.13).
//!
//! Replaces ad-hoc calendar pattern string checks in backends with deduplicated [`CalendarPlan`]
//! entries pooled on [`SemanticSchema`](super::lowering::SemanticSchema), including a generic
//! slot-based [`BcdNumericLayout`] compiled from any pure numeric BCD [`CompiledCalendarPattern`].

extern crate alloc;
use alloc::string::String;

use crate::infoset::DfdlSimpleType;
use crate::schema::ir::{CalendarPatternToken, CompiledCalendarPattern, ResolvedProperties};
use crate::schema::types::{
    BinaryCalendarRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, LengthKind, LengthUnits,
    TextJustification,
};

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s deduplicated calendar plan pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CalendarPlanId(pub u16);

/// Logical date/time component encoded by a contiguous numeric BCD slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BcdFieldKind {
    /// Four-digit calendar year (`yyyy` or `uuuu`).
    Year4,
    /// Two-digit calendar year (`yy`) resolved against `dfdl:calendarCenturyStart`.
    Year2,
    /// Two-digit month (`MM`, `01..=12`).
    Month,
    /// Two-digit day of month (`dd`, `01..=31`).
    Day,
    /// Two-digit 24-hour clock hour (`HH`, `00..=23`).
    Hour24,
    /// Two-digit 12-hour clock hour (`hh`, `01..=12`, mapped `12 -> 00` in ISO time).
    Hour12,
    /// Two-digit minute (`mm`, `00..=59`).
    Minute,
    /// Two-digit second (`ss`, `00..=59`).
    Second,
}

/// A single packed BCD field slot within a fixed-byte [`BcdNumericLayout`].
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
/// strings in parser or unparser fast paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BcdNumericLayout {
    /// Target XSD calendar simple type (`Date`, `Time`, or `DateTime`).
    pub simple_type: DfdlSimpleType,
    /// Exact serialized wire length in bytes (`1..=8`).
    pub byte_len: u8,
    /// Number of valid entries in [`Self::slots`].
    pub slot_count: u8,
    /// Ordered field slots covering all `byte_len * 2` nibbles without overlap.
    pub slots: [BcdFieldSlot; 6],
    /// Lowered `dfdl:calendarCenturyStart` threshold for [`BcdFieldKind::Year2`] resolution.
    pub century_start: u8,
}

impl BcdNumericLayout {
    /// Compiles a generic [`BcdNumericLayout`] from `compiled_pattern` when all semantic
    /// preconditions for direct numeric BCD execution hold; returns `None` otherwise.
    #[must_use]
    pub fn try_compile(
        simple_type: DfdlSimpleType,
        byte_len: u8,
        compiled_pattern: &CompiledCalendarPattern,
        time_zone: Option<&str>,
        language: Option<&str>,
        century_start: u8,
    ) -> Option<Self> {
        if byte_len == 0 || byte_len > 8 {
            return None;
        }
        if !matches!(
            simple_type,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        ) {
            return None;
        }
        if !time_zone.is_none_or(|tz| tz.is_empty() || tz == "UTC") {
            return None;
        }
        if !language.is_none_or(|lang| lang == "en") {
            return None;
        }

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
            let CalendarPatternToken::Field { ch, count } = *tok else {
                return None;
            };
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

        let expected_nibbles = byte_len.checked_mul(2)?;
        if nibble_offset != expected_nibbles {
            return None;
        }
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
    #[inline]
    #[must_use]
    pub fn active_slots(&self) -> &[BcdFieldSlot] {
        self.slots
            .get(..usize::from(self.slot_count))
            .unwrap_or(&[])
    }
}

/// Lowered SIR calendar formatting plan pooled on [`SemanticSchema`](super::lowering::SemanticSchema).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarPlan {
    /// Physical binary calendar representation (`bcd`, `packed`, `binarySeconds`, etc.).
    pub binary_rep: BinaryCalendarRep,
    /// True when `dfdl:calendarPatternKind` is `'explicit'`.
    pub pattern_kind_explicit: bool,
    /// Strict vs lax calendar validation policy (`dfdl:calendarCheckPolicy`).
    pub check_policy: CalendarCheckPolicy,
    /// Century threshold (`dfdl:calendarCenturyStart`) for two-digit years.
    pub century_start: u8,
    /// First day of week (`dfdl:calendarFirstDayOfWeek`).
    pub first_day_of_week: CalendarFirstDayOfWeek,
    /// Minimum days in first week (`dfdl:calendarDaysInFirstWeek`).
    pub days_in_first_week: u8,
    /// Non-empty static `dfdl:calendarTimeZone`, if constant.
    pub time_zone: Option<String>,
    /// Raw `dfdl:calendarTimeZone` string when explicitly defined (including `""` or `{ expr }`).
    pub time_zone_raw: Option<String>,
    /// Static or raw `{ expr }` `dfdl:calendarLanguage`, if defined.
    pub language: Option<String>,
    /// Raw `dfdl:calendarPattern` string when defined.
    pub pattern_raw: Option<String>,
    /// Pre-compiled `dfdl:calendarPattern` IR when present.
    pub compiled_pattern: Option<CompiledCalendarPattern>,
    /// DFDL `dfdl:calendarObserveDST` policy (`true` = `"yes"`).
    pub observe_dst: bool,
    /// DFDL `dfdl:textCalendarJustification`.
    pub text_calendar_justification: TextJustification,
    /// DFDL `dfdl:textCalendarPadCharacter`, if defined.
    pub text_calendar_pad_character: Option<String>,
    /// Reference epoch for binary seconds/milliseconds (`dfdl:binaryCalendarEpoch`).
    pub binary_epoch: Option<String>,
    /// Generic packed BCD numeric layout when statically valid for fast-path execution.
    pub bcd_layout: Option<BcdNumericLayout>,
}

impl CalendarPlan {
    /// Lowers a [`CalendarPlan`] for a calendar-typed element term from HIR properties.
    #[must_use]
    pub fn from_term_props(
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
    ) -> Option<Self> {
        if !matches!(
            simple_type,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        ) {
            return None;
        }
        Self::from_props_any(Some(simple_type), props)
    }

    /// Lowers a [`CalendarPlan`] for any term with calendar properties or a calendar simple type.
    #[must_use]
    pub fn from_props_any(
        simple_type_opt: Option<DfdlSimpleType>,
        props: &ResolvedProperties,
    ) -> Option<Self> {
        let is_cal_type = matches!(
            simple_type_opt,
            Some(DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime)
        );
        if !is_cal_type && props.calendar.is_none() {
            return None;
        }
        let binary_rep = props.binary_calendar_rep();
        let pattern_kind_explicit = props.calendar_pattern_kind_explicit();
        let time_zone_raw = props.calendar_time_zone_str().map(String::from);
        let time_zone = time_zone_raw.clone().filter(|tz| !tz.is_empty());
        let language = props.calendar_language_str().map(String::from);
        let pattern_raw = props.calendar_pattern_str().map(String::from);
        let century_start = props.calendar_century_start();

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

        let dyn_cal_props = props
            .calendar_pattern_prop()
            .is_some_and(|p| p.is_expression())
            || props
                .calendar_time_zone_prop()
                .is_some_and(|p| p.is_expression())
            || props
                .calendar_language_prop()
                .is_some_and(|p| p.is_expression());

        let bcd_layout = if is_cal_type
            && binary_rep == BinaryCalendarRep::Bcd
            && pattern_kind_explicit
            && !dyn_cal_props
        {
            simple_type_opt.zip(explicit_bcd_bytes).and_then(|(st, byte_len)| {
                let pat = props.calendar_pattern_str().filter(|p| !p.is_empty())?;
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
