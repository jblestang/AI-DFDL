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

use crate::common::{CalendarPatternToken, CompiledCalendarPattern};
use crate::types::{
    BinaryCalendarRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, TextJustification,
};
use dfdl_infoset::DfdlSimpleType;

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

/// Pre-parsed static `dfdl:binaryCalendarEpoch` timestamp lowered once into SIR.
///
/// Eliminates runtime `parse_xs_date_time_wall_ms` and timezone offset parsing on
/// `binarySeconds` and `binaryMilliseconds` calendar elements. When the schema epoch
/// string is malformed or uses a named IANA timezone outside the `dfdl-sir` offset
/// table, `CalendarPlan::compiled_binary_epoch` remains `None` so runtime execution
/// preserves exact schema-definition diagnostics or full IANA lookup semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompiledBinaryEpoch {
    /// Epoch wall-clock timestamp in milliseconds since `0001-01-01T00:00:00`.
    pub wall_ms: i64,
    /// Signed UTC offset in milliseconds (east positive; `0` when unzoned or UTC).
    pub tz_offset_ms: i64,
    /// Byte offset of the timezone suffix within the raw epoch string.
    pub tz_byte_offset: u16,
    /// `true` when the epoch string carried an explicit timezone suffix (`Z` or `±HH:MM`).
    pub has_tz: bool,
}

impl CompiledBinaryEpoch {
    /// Parses a static `dfdl:binaryCalendarEpoch` literal into a [`CompiledBinaryEpoch`].
    ///
    /// Returns `None` if `raw` fails `xs:dateTime` parsing or carries a timezone suffix
    /// other than `Z` or `±HH:MM` (deferring named IANA zones and SDEs to runtime).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let (wall_ms, tz_str) = dfdl_infoset::iso_calendar::parse_xs_date_time_wall_ms(raw).ok()?;
        let tz_byte_offset = u16::try_from(raw.len().saturating_sub(tz_str.len())).ok()?;
        if tz_str.is_empty() {
            return Some(Self {
                wall_ms,
                tz_offset_ms: 0,
                tz_byte_offset,
                has_tz: false,
            });
        }
        let tz_mins: i32 = if tz_str == "Z" {
            0
        } else if let Some(rest) = tz_str.strip_prefix('+') {
            let (h, m) = dfdl_infoset::iso_calendar::parse_tz_hm_spec(rest)?;
            h.saturating_mul(60).saturating_add(m)
        } else {
            // Named IANA zone or invalid timezone: defer to runtime resolver.
            let rest = tz_str.strip_prefix('-')?;
            let (h, m) = dfdl_infoset::iso_calendar::parse_tz_hm_spec(rest)?;
            h.saturating_mul(60).saturating_add(m).saturating_neg()
        };
        Some(Self {
            wall_ms,
            tz_offset_ms: i64::from(tz_mins).saturating_mul(60_000),
            tz_byte_offset,
            has_tz: true,
        })
    }

    /// Borrows the original timezone suffix slice from `raw` in O(1) without re-parsing.
    #[inline]
    #[must_use]
    pub fn tz_slice(self, raw: &str) -> &str {
        if !self.has_tz {
            return "";
        }
        raw.get(usize::from(self.tz_byte_offset)..).unwrap_or("")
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
    /// Pre-compiled implicit default calendar pattern when `pattern_kind_explicit == false`
    /// (`"yyyyMMdd"` / `"HHmmss"` / `"yyyyMMddHHmmss"` for binary BCD/packed/ibm4690Packed).
    pub implicit_compiled_pattern: Option<CompiledCalendarPattern>,
    /// DFDL `dfdl:calendarObserveDST` policy (`true` = `"yes"`).
    pub observe_dst: bool,
    /// DFDL `dfdl:textCalendarJustification` alignment for padded text calendars.
    pub text_calendar_justification: TextJustification,
    /// DFDL `dfdl:textCalendarPadCharacter`, if defined.
    pub text_calendar_pad_character: Option<String>,
    /// Pre-decoded single pad character or `%#rXX;` raw byte for [`Self::text_calendar_pad_character`].
    pub text_calendar_pad_decoded: Option<super::format::DecodedPadChar>,
    /// Reference epoch for binary seconds/milliseconds (`dfdl:binaryCalendarEpoch`).
    pub binary_epoch: Option<String>,
    /// Pre-parsed static epoch timestamp when [`Self::binary_epoch`] (or default Unix epoch)
    /// parses cleanly without requiring named IANA timezone resolution.
    pub compiled_binary_epoch: Option<CompiledBinaryEpoch>,
    /// `true` when [`Self::language`] is absent or static and passed BCP-47 syntax validation.
    pub language_valid: bool,
    /// `true` when the effective binary calendar pattern (explicit or implicit) is static and
    /// passed both binary-token and target-type validation.
    pub binary_pattern_valid: bool,
    /// Generic packed BCD numeric layout when statically valid for fast-path execution.
    pub bcd_layout: Option<BcdNumericLayout>,
}
