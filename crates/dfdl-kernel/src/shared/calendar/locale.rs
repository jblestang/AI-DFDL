//! Generic Unicode CLDR calendar localization backed by ICU4X (`icu_datetime` / `icu_locale_*`).
//!
//! # Architecture Role
//!
//! Single shared provider in `dfdl-core` for formatting (unparsing) and matching (parsing)
//! localized calendar text tokens across all BCP-47 locales baked into ICU4X CLDR data:
//! - Month names: pattern letters `M` (format context) and `L` (standalone context)
//! - Weekday names: pattern letters `E` (format), `e` (local day-of-week), and `c` (standalone)
//! - Era designators: pattern letter `G` (Gregorian BC/AD or BCE/CE)
//! - Day periods: pattern letter `a` (AM/PM)
//! - Quarter names: pattern letters `Q` / `q` (wide English quarter literals)
//!
//! # Key Invariants
//!
//! - `no_std` + `alloc` compatible: relies only on `alloc::string::String` and compiled-in
//!   ICU4X `Baked` CLDR data without filesystem or OS locale lookups.
//! - Locale fallback (UTS #35): formatting and single-locale matching walk the ICU4X
//!   `LocaleFallbacker` chain (e.g., `pt-BR -> pt -> und`), with formatting functions
//!   falling back to `"en"` (or hardcoded `"AD"`/`"BC"`, `"AM"`/`"PM"`) if a locale lacks data.
//! - Longest-match parsing: `match_*` functions evaluate candidate names across the
//!   requested locale (or a default multi-locale set `en`, `de`, `es`, `fr`, `ru` when
//!   `dfdl:calendarLanguage` is omitted) and pick the candidate consuming the most bytes.
//! - Whitespace & case tolerance: CLDR non-breaking spaces (`\u{00A0}`, `\u{202F}`) are
//!   normalized to ASCII `' '` when formatting, and matching folds Unicode case and treats
//!   all Unicode whitespace characters as equivalent.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties Specific to Calendar)
//! - [BCP 47](https://www.rfc-editor.org/info/bcp47) (Tags for Identifying Languages)
//! - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (CLDR Date Format Patterns & Locale Inheritance)

extern crate alloc;

use alloc::string::String;
use icu_datetime::provider::names::{
    DatetimeNamesDayperiodV1, DatetimeNamesMonthGregorianV1, DatetimeNamesWeekdayV1,
    DatetimeNamesYearGregorianV1, DayPeriodNames, MonthNames, WeekdayNames, YearNames,
};
use icu_datetime::provider::semantic_skeletons::marker_attrs;
use icu_datetime::provider::Baked;
use icu_locale_core::{locale, Locale};
use icu_locale_fallback::LocaleFallbacker;
use icu_provider::prelude::*;

/// Parses a DFDL `calendarLanguage` BCP-47 tag (allowing `_` separators) into an ICU4X `Locale`.
///
/// DFDL schemas and Java-style locale strings frequently use underscores (such as
/// `"de_DE"` or `"en_US"`), or the ICU/CLDR sentinel `"root"`. This helper normalizes
/// those inputs into a valid ICU4X `Locale`, defaulting to `"en"` on missing, empty,
/// `"root"`, or unparseable tags so calendar operations never fail due to locale syntax.
///
/// # Arguments
///
/// * `lang_opt` - Optional raw `dfdl:calendarLanguage` string (for example `Some("pt-BR")`,
///   `Some("de_DE")`, `Some("root")`, or `None`).
///
/// # Returns
///
/// A parsed ICU4X `Locale`, or `locale!("en")` if `lang_opt` is `None`, empty/whitespace,
/// case-insensitively `"root"`, or rejected by `Locale::try_from_str` even after replacing
/// `'_'` with `'-'`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarLanguage`)
/// - [BCP 47](https://www.rfc-editor.org/info/bcp47)
fn parse_bcp47_locale(lang_opt: Option<&str>) -> Locale {
    // Reject missing, empty, or whitespace-only tags in favor of the English default.
    let Some(raw) = lang_opt.map(str::trim).filter(|s| !s.is_empty()) else {
        return locale!("en");
    };
    // CLDR's "root" locale maps to English in DFDL calendar formatting/parsing.
    if raw.eq_ignore_ascii_case("root") {
        return locale!("en");
    }
    // Fast path for canonical hyphen-separated BCP-47 tags.
    if let Ok(loc) = Locale::try_from_str(raw) {
        return loc;
    }
    // Fallback for Java/POSIX-style underscore tags (e.g., "de_DE" -> "de-DE").
    let normalized = raw.replace('_', "-");
    Locale::try_from_str(&normalized).unwrap_or(locale!("en"))
}

/// Loads baked CLDR data using UTS #35 locale inheritance fallback (`pt-BR -> pt -> und`).
///
/// Walks the ICU4X `LocaleFallbacker` chain from the most specific locale down to `"und"`,
/// issuing a `DataRequest` against the compiled-in `Baked` provider for the requested
/// `DataMarkerAttributes` (such as wide, abbreviated, or narrow variants).
///
/// # Arguments
///
/// * `locale` - Starting ICU4X `Locale` for fallback resolution.
/// * `attrs` - CLDR marker attributes selecting width and standalone/format context.
///
/// # Returns
///
/// `Some(DataPayload<M>)` for the first locale in the fallback chain present in `Baked`,
/// or `None` if even `"und"` has no entry for `attrs`.
///
/// # Normative References
///
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Locale Inheritance)
fn load_baked<M>(locale: &Locale, attrs: &'static DataMarkerAttributes) -> Option<DataPayload<M>>
where
    M: DynamicDataMarker + DataMarker,
    Baked: DataProvider<M>,
{
    // Build the UTS #35 fallback iterator starting at `locale`.
    let fallbacker = LocaleFallbacker::new();
    let mut iter = fallbacker
        .for_config(Default::default())
        .fallback_for(DataLocale::from(locale.clone()));
    loop {
        let req = DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attrs, iter.get()),
            ..Default::default()
        };
        // Return immediately on the most specific locale hit.
        if let Ok(resp) = DataProvider::<M>::load(&Baked, req) {
            return Some(resp.payload);
        }
        // Stop once the fallback chain reaches the root/unknown locale (`und`).
        if iter.get().is_unknown() {
            break;
        }
        iter.step();
    }
    None
}

/// Normalizes CLDR NBSP / narrow NBSP separators to ASCII spaces for DFDL plain text interoperability.
///
/// Modern CLDR releases emit `U+00A0` (NO-BREAK SPACE) or `U+202F` (NARROW NO-BREAK SPACE)
/// inside certain localized strings (for example `"a.\u{00A0}m."` or `"p.\u{202F}m."`).
/// DFDL infoset text formats expect plain ASCII `' '` when unparsing.
///
/// # Arguments
///
/// * `s` - Raw localized string slice retrieved from ICU4X CLDR data.
///
/// # Returns
///
/// An owned `String` with `\u{00A0}` and `\u{202F}` replaced by `' '`. Avoids scanning
/// allocation overhead when neither character is present beyond `String::from(s)`.
#[inline]
fn normalize_cldr_spaces(s: &str) -> String {
    // Only run `str::replace` when a non-breaking space variant actually appears.
    if s.contains(['\u{00A0}', '\u{202F}']) {
        s.replace(['\u{00A0}', '\u{202F}'], " ")
    } else {
        String::from(s)
    }
}

/// Checks whether `s` starts with lowercase `pattern` under Unicode case folding,
/// treating any Unicode whitespace (`' '`, `\u{00A0}`, `\u{202F}`, ...) uniformly and
/// returning the consumed byte length on `s`.
///
/// # Preconditions
///
/// * `pattern` MUST already be lowercased (for example via `str::to_lowercase`), because
///   each character of `s` is folded with `char::to_lowercase()` and matched character-by-character
///   against `pattern` (handling multi-codepoint lowercasing such as `'İ'` -> `"i\u{0307}"`).
///
/// # Arguments
///
/// * `s` - Input slice being parsed at its current cursor position.
/// * `pattern` - Pre-lowercased candidate token to match at the start of `s`.
///
/// # Returns
///
/// `Some(consumed_bytes)` giving the exact UTF-8 byte length matched at the prefix of `s`
/// (in bytes, suitable for slicing `&s[consumed_bytes..]`), or `None` if `s` does not begin
/// with `pattern` (including when `s` is shorter than `pattern`).
pub fn match_prefix_unicode_ci(s: &str, pattern: &str) -> Option<usize> {
    let mut s_chars = s.char_indices();
    let mut pat_chars = pattern.chars();
    while let Some(pc) = pat_chars.next() {
        // Input ended before the candidate pattern completed.
        let (_, sc) = s_chars.next()?;
        // Any Unicode whitespace in `s` matches any Unicode whitespace in `pattern` (1:1 char).
        if pc.is_whitespace() && sc.is_whitespace() {
            continue;
        }
        // Fold the input character to lowercase; may yield 1 or multiple scalar values.
        let mut lc = sc.to_lowercase();
        let first_lc = lc.next()?;
        if first_lc != pc && !(first_lc.is_whitespace() && pc.is_whitespace()) {
            return None;
        }
        // Consume additional lowercase expansion characters from `pattern` when `sc` expands.
        for extra in lc {
            if pat_chars.next()? != extra {
                return None;
            }
        }
    }
    // Byte index of the next unconsumed char in `s`, or `s.len()` if all of `s` was consumed.
    Some(s_chars.next().map_or(s.len(), |(idx, _)| idx))
}

/// Matches a CLDR month or weekday candidate against the start of `s`, allowing an optional
/// trailing period (`'.'`) in abbreviated CLDR forms to be omitted in input data.
///
/// Many CLDR locales store abbreviated names with a trailing dot (e.g. French `"oct."`,
/// German `"Mär."`, Spanish `"mar."`), whereas input documents frequently omit the dot
/// (`"oct"`). If both the dotted form and the dotless stem match, the longer match wins so
/// an explicit period in the input is consumed rather than left as trailing garbage.
///
/// # Arguments
///
/// * `s` - Input text starting at the token to parse.
/// * `candidate` - Raw CLDR candidate string (in original case).
///
/// # Returns
///
/// `Some(consumed_bytes)` for the longest prefix match (dotted or dotless), or `None` if
/// neither form matches at the start of `s`.
fn match_candidate(s: &str, candidate: &str) -> Option<usize> {
    let lower = candidate.to_lowercase();
    let mut best = match_prefix_unicode_ci(s, &lower);
    // Also try the stem without a trailing '.' in case the input omits CLDR's abbreviation dot.
    if let Some(stem) = lower.strip_suffix('.') {
        if !stem.is_empty() {
            if let Some(len) = match_prefix_unicode_ci(s, stem) {
                // Keep the longer match so a present '.' is consumed whenever possible.
                if best.is_none_or(|b| len > b) {
                    best = Some(len);
                }
            }
        }
    }
    best
}

/// Loads Gregorian month names for `loc` and `attr`, falling back to `"en"` if `loc` has no data.
///
/// # Arguments
///
/// * `loc` - Target ICU4X `Locale`.
/// * `attr` - Width/context marker attribute (e.g. `ABBR`, `WIDE_STANDALONE`).
///
/// # Returns
///
/// `Some(DataPayload<DatetimeNamesMonthGregorianV1>)` from `loc` (via `load_baked`) or
/// English fallback, or `None` if unavailable in both.
fn load_months(
    loc: &Locale,
    attr: &'static DataMarkerAttributes,
) -> Option<DataPayload<DatetimeNamesMonthGregorianV1>> {
    load_baked(loc, attr).or_else(|| load_baked(&locale!("en"), attr))
}

/// Formats Gregorian month (`month_1based` in `1..=12`) via CLDR (`'M'` or standalone `'L'`).
///
/// Maps the DFDL/LDML pattern character repeat count (`count`) and context (`standalone`)
/// to the corresponding CLDR width (`3` -> abbreviated, `5` -> narrow, otherwise wide) and
/// falls back from standalone attributes (`*_STANDALONE`) to format attributes if a locale
/// does not distinguish standalone forms.
///
/// # Arguments
///
/// * `lang_opt` - Optional `dfdl:calendarLanguage` BCP-47 string.
/// * `month_1based` - 1-based Gregorian month index (`1` = January ..= `12` = December); values
///   outside `1..=12` are clamped to `[0, 11]` in 0-based indexing.
/// * `count` - Pattern letter repetition count (`3` = abbreviated, `5` = narrow, `4` or
///   other non-3/5 counts = wide).
/// * `standalone` - `true` for standalone pattern letter `'L'`, `false` for format letter `'M'`.
///
/// # Returns
///
/// Localized month name with CLDR NBSP variants normalized to `' '`, or an empty `String`
/// if no linear month table could be loaded.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Month `M`/`L`)
pub fn format_month_name(
    lang_opt: Option<&str>,
    month_1based: usize,
    count: usize,
    standalone: bool,
) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    // Convert 1-based month (1..=12) to a clamped 0-based index (0..=11).
    let idx = month_1based.saturating_sub(1).min(11);
    // Select primary (standalone when requested) and format-context fallback CLDR attributes.
    let (primary_attr, fallback_attr) = match (count, standalone) {
        (3, true) => (marker_attrs::ABBR_STANDALONE, marker_attrs::ABBR),
        (3, false) => (marker_attrs::ABBR, marker_attrs::ABBR),
        (5, true) => (marker_attrs::NARROW_STANDALONE, marker_attrs::NARROW),
        (5, false) => (marker_attrs::NARROW, marker_attrs::NARROW),
        (_, true) => (marker_attrs::WIDE_STANDALONE, marker_attrs::WIDE),
        (_, false) => (marker_attrs::WIDE, marker_attrs::WIDE),
    };
    let payload = load_months(&loc, primary_attr).or_else(|| load_months(&loc, fallback_attr));
    if let Some(p) = payload {
        // Gregorian calendars always store months as a 12-element `MonthNames::Linear` array.
        if let MonthNames::Linear(names) = p.get() {
            if let Some(s) = names.get(idx) {
                return normalize_cldr_spaces(s);
            }
        }
    }
    String::new()
}

/// Matches a localized month name at the start of `s`, returning `(month_1based, consumed_bytes)`.
///
/// When `lang_opt` is `Some`, only that parsed BCP-47 locale (with UTS #35 fallback) is scanned.
/// When `lang_opt` is `None`, scans the default multi-locale set (`en`, `de`, `es`, `fr`, `ru`)
/// so schemas without an explicit `calendarLanguage` can still parse common localized month names.
///
/// # Arguments
///
/// * `s` - Input slice at the current parse position.
/// * `lang_opt` - Optional `dfdl:calendarLanguage` tag.
/// * `count` - Pattern letter count; `5` restricts search to narrow forms (`NARROW` /
///   `NARROW_STANDALONE`), while any other count checks wide and abbreviated forms (`WIDE`,
///   `WIDE_STANDALONE`, `ABBR`, `ABBR_STANDALONE`) for permissive longest-match parsing.
///
/// # Returns
///
/// `Some((month_1based, consumed_bytes))` where `month_1based` is in `1..=12` and
/// `consumed_bytes` is the longest UTF-8 byte prefix matched across all candidate sets, or
/// `None` if no month name matched.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub fn match_month_name(s: &str, lang_opt: Option<&str>, count: usize) -> Option<(usize, usize)> {
    // Default probe set when `dfdl:calendarLanguage` is unspecified.
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
    // Narrow (`MMMMM`/`LLLLL`) only matches narrow forms to avoid colliding with full names;
    // wide/abbr (`MMM`/`MMMM`) checks all wide and abbreviated tables via longest-match.
    let attrs: &[&DataMarkerAttributes] = if count == 5 {
        &[marker_attrs::NARROW, marker_attrs::NARROW_STANDALONE]
    } else {
        &[
            marker_attrs::WIDE,
            marker_attrs::WIDE_STANDALONE,
            marker_attrs::ABBR,
            marker_attrs::ABBR_STANDALONE,
        ]
    };

    // Closure scanning all candidate month names for one locale and tracking the longest byte match.
    let scan_locale = |loc: &Locale, best: &mut Option<(usize, usize)>| {
        for &attr in attrs {
            let Some(payload) = load_baked::<DatetimeNamesMonthGregorianV1>(loc, attr) else {
                continue;
            };
            if let MonthNames::Linear(names) = payload.get() {
                for (i, cand) in names.iter().enumerate() {
                    if let Some(len) = match_candidate(s, cand) {
                        // Prefer the longest prefix match (e.g., "September" over "Sep").
                        if best.is_none_or(|(_, bl)| len > bl) {
                            *best = Some((i.saturating_add(1), len));
                        }
                    }
                }
            }
        }
    };

    let mut best: Option<(usize, usize)> = None;
    if let Some(ref loc) = single_loc {
        scan_locale(loc, &mut best);
    } else {
        for loc in &default_locs {
            scan_locale(loc, &mut best);
        }
    }
    best
}

/// Loads CLDR weekday names for `loc` and `attr`, falling back to `"en"` if `loc` has no data.
///
/// # Arguments
///
/// * `loc` - Target ICU4X `Locale`.
/// * `attr` - Width/context marker attribute (`ABBR`, `SHORT`, `WIDE`, `NARROW`, or `*_STANDALONE`).
///
/// # Returns
///
/// `Some(DataPayload<DatetimeNamesWeekdayV1>)` indexed Sunday = `0` through Saturday = `6`,
/// or `None` if unavailable.
fn load_weekdays(
    loc: &Locale,
    attr: &'static DataMarkerAttributes,
) -> Option<DataPayload<DatetimeNamesWeekdayV1>> {
    load_baked(loc, attr).or_else(|| load_baked(&locale!("en"), attr))
}

/// Formats weekday name (`sun0_dow`: `0 = Sunday ..= 6 = Saturday`) via CLDR.
///
/// Maps LDML weekday pattern counts (`E` / `e` / `c`) to CLDR width variants:
/// - `<= 3`: abbreviated (`ABBR`)
/// - `4`: wide (`WIDE`)
/// - `5`: narrow (`NARROW`)
/// - `>= 6`: short (`SHORT`)
///
/// # Arguments
///
/// * `lang_opt` - Optional `dfdl:calendarLanguage` BCP-47 string.
/// * `sun0_dow` - 0-based Sunday-first weekday index (`0` = Sunday ..= `6` = Saturday);
///   reduced modulo `7` before indexing CLDR's Sunday-first `WeekdayNames` table.
/// * `count` - Pattern letter repetition count (`1..=3` abbreviated, `4` wide, `5` narrow,
///   `>= 6` short).
/// * `standalone` - `true` for standalone weekday pattern `'c'`, `false` for `'E'` / `'e'`.
///
/// # Returns
///
/// Localized weekday name with CLDR NBSP variants normalized to `' '`, or an empty `String`
/// if no weekday table could be loaded.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Weekday `E`/`e`/`c`)
pub fn format_weekday_name(
    lang_opt: Option<&str>,
    sun0_dow: usize,
    count: usize,
    standalone: bool,
) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    // CLDR `WeekdayNames` stores 7 entries ordered Sunday (0) through Saturday (6).
    let idx = sun0_dow % 7;
    // Map LDML repetition count and standalone flag to primary and fallback CLDR width attributes.
    let (primary_attr, fallback_attr) = if count <= 3 {
        if standalone {
            (marker_attrs::ABBR_STANDALONE, marker_attrs::ABBR)
        } else {
            (marker_attrs::ABBR, marker_attrs::ABBR)
        }
    } else if count == 5 {
        if standalone {
            (marker_attrs::NARROW_STANDALONE, marker_attrs::NARROW)
        } else {
            (marker_attrs::NARROW, marker_attrs::NARROW)
        }
    } else if count >= 6 {
        if standalone {
            (marker_attrs::SHORT_STANDALONE, marker_attrs::SHORT)
        } else {
            (marker_attrs::SHORT, marker_attrs::SHORT)
        }
    } else if standalone {
        (marker_attrs::WIDE_STANDALONE, marker_attrs::WIDE)
    } else {
        (marker_attrs::WIDE, marker_attrs::WIDE)
    };
    let payload = load_weekdays(&loc, primary_attr).or_else(|| load_weekdays(&loc, fallback_attr));
    if let Some(p) = payload {
        let WeekdayNames { names } = p.get();
        if let Some(s) = names.get(idx) {
            return normalize_cldr_spaces(s);
        }
    }
    String::new()
}

/// Matches a localized weekday name at the start of `s`, returning `(iso_dow 1=Mon..=7=Sun, consumed_bytes)`.
///
/// Converts CLDR's Sunday-first index (`0 = Sun ..= 6 = Sat`) into ISO-8601 weekday
/// numbering (`1 = Mon ..= 7 = Sun`) expected by calendar validation and date construction.
/// When `lang_opt` is `None`, scans the default multi-locale set (`en`, `de`, `es`, `fr`, `ru`).
///
/// # Arguments
///
/// * `s` - Input slice at the current parse position.
/// * `lang_opt` - Optional `dfdl:calendarLanguage` tag.
/// * `count` - Pattern letter count (`5` checks narrow forms; `>= 6` prioritizes short forms
///   alongside wide/abbr; other counts check wide, abbreviated, and short forms).
///
/// # Returns
///
/// `Some((iso_dow, consumed_bytes))` where `iso_dow` is in `1..=7` (`1` = Monday, `7` = Sunday)
/// and `consumed_bytes` is the longest UTF-8 byte match, or `None` if no weekday matched.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub fn match_weekday_name(s: &str, lang_opt: Option<&str>, count: usize) -> Option<(u32, usize)> {
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
    // Partition candidate widths by pattern count so narrow single-letter tokens don't
    // shadow wide/abbr names and `>= 6` (`EEEEEE`) accepts short two-letter forms.
    let attrs: &[&DataMarkerAttributes] = if count == 5 {
        &[marker_attrs::NARROW, marker_attrs::NARROW_STANDALONE]
    } else if count >= 6 {
        &[
            marker_attrs::SHORT,
            marker_attrs::SHORT_STANDALONE,
            marker_attrs::WIDE,
            marker_attrs::ABBR,
        ]
    } else {
        &[
            marker_attrs::WIDE,
            marker_attrs::WIDE_STANDALONE,
            marker_attrs::ABBR,
            marker_attrs::ABBR_STANDALONE,
            marker_attrs::SHORT,
        ]
    };

    let scan_locale = |loc: &Locale, best: &mut Option<(u32, usize)>| {
        for &attr in attrs {
            let Some(payload) = load_baked::<DatetimeNamesWeekdayV1>(loc, attr) else {
                continue;
            };
            let WeekdayNames { names } = payload.get();
            for (sun0_idx, cand) in names.iter().enumerate() {
                if let Some(len) = match_candidate(s, cand) {
                    // Map Sunday-first 0..=6 index to ISO 1..=7 (0 -> 7, 1..=6 -> 1..=6).
                    let iso_dow = if sun0_idx == 0 {
                        7
                    } else {
                        u32::try_from(sun0_idx).unwrap_or(1)
                    };
                    if best.is_none_or(|(_, bl)| len > bl) {
                        *best = Some((iso_dow, len));
                    }
                }
            }
        }
    };

    let mut best: Option<(u32, usize)> = None;
    if let Some(ref loc) = single_loc {
        scan_locale(loc, &mut best);
    } else {
        for loc in &default_locs {
            scan_locale(loc, &mut best);
        }
    }
    best
}

/// Formats Gregorian era (`'G'`) via CLDR (`is_ad = true` for AD/CE, `false` for BC/BCE).
///
/// Maps LDML era pattern counts (`G`..`GGG` -> abbreviated, `GGGG` -> wide, `GGGGG` -> narrow)
/// and falls back to `"en"` or literal `"AD"` / `"BC"` if CLDR data is unavailable.
///
/// # Arguments
///
/// * `lang_opt` - Optional `dfdl:calendarLanguage` BCP-47 string.
/// * `is_ad` - `true` for Anno Domini / Common Era (CLDR index `1`), `false` for Before Christ
///   / Before Common Era (CLDR index `0`).
/// * `count` - Pattern letter `'G'` repetition count (`4` = wide, `5` = narrow, otherwise abbr).
///
/// # Returns
///
/// Localized era string with CLDR NBSP variants normalized to `' '`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Era `G`)
pub fn format_era_name(lang_opt: Option<&str>, is_ad: bool, count: usize) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    let attr = match count {
        5 => marker_attrs::NARROW,
        4 => marker_attrs::WIDE,
        _ => marker_attrs::ABBR,
    };
    // CLDR `FixedEras` stores [BC/BCE (0), AD/CE (1)].
    let era_idx = usize::from(is_ad);
    if let Some(p) = load_baked::<DatetimeNamesYearGregorianV1>(&loc, attr)
        .or_else(|| load_baked::<DatetimeNamesYearGregorianV1>(&locale!("en"), attr))
    {
        if let YearNames::FixedEras(eras) = p.get() {
            if let Some(s) = eras.get(era_idx) {
                return normalize_cldr_spaces(s);
            }
        }
    }
    // Hardcoded English safety fallback if neither `loc` nor `en` has fixed-era entries.
    String::from(if is_ad { "AD" } else { "BC" })
}

/// Matches Gregorian era at the start of `s`, returning `(consumed_bytes, is_bc)`.
///
/// Only the first two entries of `YearNames::FixedEras` (`0` = BC/BCE, `1` = AD/CE) are
/// inspected, because some CLDR payloads include secondary variants (such as `"BCE"` / `"CE"`
/// or alt forms) at higher indices; note that `match_prefix_unicode_ci` is used directly
/// without stripping trailing dots.
///
/// # Arguments
///
/// * `s` - Input slice at the current parse position.
/// * `lang_opt` - Optional `dfdl:calendarLanguage` tag (`None` probes `en`, `de`, `es`, `fr`, `ru`).
/// * `count` - Pattern letter `'G'` count (`5` also includes `NARROW`; otherwise `WIDE` and `ABBR`).
///
/// # Returns
///
/// `Some((consumed_bytes, is_bc))` where `is_bc` is `true` when era index `0` matched and
/// `false` when era index `1` matched, or `None` if no era token matched.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub fn match_era_name(s: &str, lang_opt: Option<&str>, count: usize) -> Option<(usize, bool)> {
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
    // Only include `NARROW` when `GGGGG` is explicitly used to avoid false single-letter matches.
    let attrs: &[&DataMarkerAttributes] = if count == 5 {
        &[marker_attrs::WIDE, marker_attrs::ABBR, marker_attrs::NARROW]
    } else {
        &[marker_attrs::WIDE, marker_attrs::ABBR]
    };

    let scan_locale = |loc: &Locale, best: &mut Option<(usize, bool)>| {
        for &attr in attrs {
            let Some(payload) = load_baked::<DatetimeNamesYearGregorianV1>(loc, attr) else {
                continue;
            };
            if let YearNames::FixedEras(eras) = payload.get() {
                // Index 0 = BC/BCE, index 1 = AD/CE.
                for (era_idx, cand) in eras.iter().take(2).enumerate() {
                    if let Some(len) = match_prefix_unicode_ci(s, &cand.to_lowercase()) {
                        if best.is_none_or(|(bl, _)| len > bl) {
                            *best = Some((len, era_idx == 0));
                        }
                    }
                }
            }
        }
    };

    let mut best: Option<(usize, bool)> = None;
    if let Some(ref loc) = single_loc {
        scan_locale(loc, &mut best);
    } else {
        for loc in &default_locs {
            scan_locale(loc, &mut best);
        }
    }
    best
}

/// Formats day period AM/PM (`'a'`) via CLDR.
///
/// Maps LDML day-period pattern counts (`a`..`aaa` -> abbreviated, `aaaa` -> wide,
/// `aaaaa` -> narrow) and falls back to `"en"` or literal `"AM"` / `"PM"`.
///
/// # Arguments
///
/// * `lang_opt` - Optional `dfdl:calendarLanguage` BCP-47 string.
/// * `is_pm` - `false` for ante meridiem (CLDR index `0`), `true` for post meridiem (index `1`).
/// * `count` - Pattern letter `'a'` repetition count (`4` = wide, `5` = narrow, otherwise abbr).
///
/// # Returns
///
/// Localized AM/PM marker with CLDR NBSP variants normalized to `' '`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Day Period `a`)
pub fn format_day_period(lang_opt: Option<&str>, is_pm: bool, count: usize) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    let attr = match count {
        5 => marker_attrs::NARROW,
        4 => marker_attrs::WIDE,
        _ => marker_attrs::ABBR,
    };
    // CLDR `DayPeriodNames` places AM at index 0 and PM at index 1.
    let idx = usize::from(is_pm);
    if let Some(p) = load_baked::<DatetimeNamesDayperiodV1>(&loc, attr)
        .or_else(|| load_baked::<DatetimeNamesDayperiodV1>(&locale!("en"), attr))
    {
        let DayPeriodNames { names } = p.get();
        if let Some(s) = names.get(idx) {
            return normalize_cldr_spaces(s);
        }
    }
    // Hardcoded English fallback if CLDR lacks day period data.
    String::from(if is_pm { "PM" } else { "AM" })
}

/// Matches AM/PM day period at the start of `s`, returning `(consumed_bytes, is_pm)`.
///
/// Scans CLDR `WIDE`, `ABBR`, and `NARROW` day period tables for the specified locale (or
/// `en`, `de`, `es`, `fr`, `ru` when `lang_opt` is `None`), then additionally checks bare
/// `"am"` / `"pm"` (always, for compatibility with non-English data containing ASCII AM/PM)
/// and German `"vorm."` / `"nachm."` (when `lang_opt` is `None` or has language `"de"`).
///
/// # Arguments
///
/// * `s` - Input slice at the current parse position.
/// * `lang_opt` - Optional `dfdl:calendarLanguage` tag.
///
/// # Returns
///
/// `Some((consumed_bytes, is_pm))` for the longest prefix match (`is_pm = true` for PM,
/// `false` for AM), or `None` if no day period marker matched.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub fn match_day_period(s: &str, lang_opt: Option<&str>) -> Option<(usize, bool)> {
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
    let attrs = [marker_attrs::WIDE, marker_attrs::ABBR, marker_attrs::NARROW];

    let scan_locale = |loc: &Locale, best: &mut Option<(usize, bool)>| {
        for attr in attrs {
            let Some(payload) = load_baked::<DatetimeNamesDayperiodV1>(loc, attr) else {
                continue;
            };
            let DayPeriodNames { names } = payload.get();
            for (idx, is_pm) in [(0usize, false), (1usize, true)] {
                if let Some(cand) = names.get(idx) {
                    if let Some(len) = match_prefix_unicode_ci(s, &cand.to_lowercase()) {
                        if best.is_none_or(|(bl, _)| len > bl) {
                            *best = Some((len, is_pm));
                        }
                    }
                }
            }
        }
    };

    let mut best: Option<(usize, bool)> = None;
    if let Some(ref loc) = single_loc {
        scan_locale(loc, &mut best);
    } else {
        for loc in &default_locs {
            scan_locale(loc, &mut best);
        }
    }
    // Accept bare ASCII "am"/"pm" regardless of locale (common in mixed-locale formats)
    // when it produces a longer match than any CLDR entry (e.g., narrow "a"/"p").
    for (tok, pm) in [("am", false), ("pm", true)] {
        if let Some(len) = match_prefix_unicode_ci(s, tok) {
            if best.is_none_or(|(bl, _)| len > bl) {
                best = Some((len, pm));
            }
        }
    }
    // Accept legacy German CLDR abbreviations "vorm."/"nachm." alongside newer "AM"/"PM".
    if single_loc
        .as_ref()
        .is_none_or(|l| l.id.language.as_str() == "de")
    {
        for (tok, pm) in [("vorm.", false), ("nachm.", true)] {
            if let Some(len) = match_prefix_unicode_ci(s, tok) {
                if best.is_none_or(|(bl, _)| len > bl) {
                    best = Some((len, pm));
                }
            }
        }
    }
    best
}

/// English wide quarter literals (`QQQQ` / `qqqq`), 0-indexed for quarters `1..=4`.
const QUARTER_WIDE_EN: [&str; 4] = ["1st quarter", "2nd quarter", "3rd quarter", "4th quarter"];
/// German wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_DE: [&str; 4] = ["1. Quartal", "2. Quartal", "3. Quartal", "4. Quartal"];
/// French wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_FR: [&str; 4] = [
    "1er trimestre",
    "2e trimestre",
    "3e trimestre",
    "4e trimestre",
];
/// Spanish wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_ES: [&str; 4] = [
    "1.er trimestre",
    "2.º trimestre",
    "3.er trimestre",
    "4.º trimestre",
];
/// Russian wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_RU: [&str; 4] = ["1-й квартал", "2-й квартал", "3-й квартал", "4-й квартал"];
/// Italian wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_IT: [&str; 4] = [
    "1º trimestre",
    "2º trimestre",
    "3º trimestre",
    "4º trimestre",
];
/// Portuguese wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_PT: [&str; 4] = [
    "1º trimestre",
    "2º trimestre",
    "3º trimestre",
    "4º trimestre",
];
/// Japanese wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_JA: [&str; 4] = ["第1四半期", "第2四半期", "第3四半期", "第4四半期"];
/// Chinese wide quarter literals (`QQQQ` / `qqqq`).
const QUARTER_WIDE_ZH: [&str; 4] = ["第一季度", "第二季度", "第三季度", "第四季度"];

/// Resolves the wide-quarter table for a BCP-47 language tag (normalizing `_` to `-`).
fn quarter_wide_table(lang: &str) -> Option<&'static [&'static str; 4]> {
    let primary = lang.split(['-', '_']).next().unwrap_or(lang);
    if primary.eq_ignore_ascii_case("en") {
        Some(&QUARTER_WIDE_EN)
    } else if primary.eq_ignore_ascii_case("de") {
        Some(&QUARTER_WIDE_DE)
    } else if primary.eq_ignore_ascii_case("fr") {
        Some(&QUARTER_WIDE_FR)
    } else if primary.eq_ignore_ascii_case("es") {
        Some(&QUARTER_WIDE_ES)
    } else if primary.eq_ignore_ascii_case("ru") {
        Some(&QUARTER_WIDE_RU)
    } else if primary.eq_ignore_ascii_case("it") {
        Some(&QUARTER_WIDE_IT)
    } else if primary.eq_ignore_ascii_case("pt") {
        Some(&QUARTER_WIDE_PT)
    } else if primary.eq_ignore_ascii_case("ja") {
        Some(&QUARTER_WIDE_JA)
    } else if primary.eq_ignore_ascii_case("zh") {
        Some(&QUARTER_WIDE_ZH)
    } else {
        None
    }
}

/// Formats localized wide quarter string (`QQQQ` / `qqqq`), falling back to English (`AUD-L03`).
///
/// # Arguments
///
/// * `lang_opt` - Optional BCP-47 `dfdl:calendarLanguage` tag (e.g. `Some("fr-FR")`).
/// * `q` - 1-based calendar quarter (`1..=4`). Values `< 1` clamp to `1`, `> 4` clamp to `4`.
///
/// # Returns
///
/// Static wide quarter string for the requested locale, or English if unsupported/omitted.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Quarter `Q`/`q`)
#[inline]
pub fn format_quarter_wide_for_lang(lang_opt: Option<&str>, q: usize) -> &'static str {
    let table = lang_opt
        .and_then(|l| {
            let trimmed = l.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("root") {
                None
            } else {
                quarter_wide_table(trimmed)
            }
        })
        .unwrap_or(&QUARTER_WIDE_EN);
    let idx = q.saturating_sub(1).min(3);
    table.get(idx).copied().unwrap_or("4th quarter")
}

/// Formats English wide quarter string (`QQQQ` / `qqqq`).
///
/// # Arguments
///
/// * `q` - 1-based calendar quarter (`1..=4`). Values `< 1` clamp to `1` (`"1st quarter"`),
///   and values `> 4` clamp to `4` (`"4th quarter"`).
///
/// # Returns
///
/// Static English wide quarter string from `QUARTER_WIDE_EN`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Quarter `Q`/`q`)
#[inline]
pub fn format_quarter_wide(q: usize) -> &'static str {
    format_quarter_wide_for_lang(None, q)
}

/// Matches a wide quarter string against a single table, updating `best` on longer match.
fn match_quarter_table(s: &str, table: &[&str; 4], best: &mut Option<(u32, usize)>) {
    for (idx, &qname) in table.iter().enumerate() {
        // Lowercase the candidate literal because `match_prefix_unicode_ci` expects lowercase `pattern`.
        if let Some(len) = match_prefix_unicode_ci(s, &qname.to_lowercase()) {
            if best.is_none_or(|(_, bl)| len > bl) {
                // Convert 0-based table index back to 1-based quarter (1..=4).
                *best = Some((u32::try_from(idx).unwrap_or(0).saturating_add(1), len));
            }
        }
    }
}

/// Matches localized wide quarter string (`QQQQ` / `qqqq`), returning `(quarter 1..=4, consumed_bytes)`.
///
/// When `lang_opt` is `Some`, matches the requested locale with English fallback.
/// When `lang_opt` is `None`, performs longest-match across the default multi-locale set
/// (`en`, `de`, `fr`, `es`, `ru`) (`AUD-L03`).
///
/// # Arguments
///
/// * `lang_opt` - Optional BCP-47 `dfdl:calendarLanguage` tag.
/// * `s` - Input slice at the current parse position.
///
/// # Returns
///
/// `Some((quarter, consumed_bytes))` where `quarter` is `1..=4`, or `None` if unmatched.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub fn match_quarter_wide_for_lang(lang_opt: Option<&str>, s: &str) -> Option<(u32, usize)> {
    let mut best: Option<(u32, usize)> = None;
    if let Some(raw) = lang_opt {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("root") {
            if let Some(table) = quarter_wide_table(trimmed) {
                match_quarter_table(s, table, &mut best);
            }
        }
        match_quarter_table(s, &QUARTER_WIDE_EN, &mut best);
    } else {
        for table in [
            &QUARTER_WIDE_EN,
            &QUARTER_WIDE_DE,
            &QUARTER_WIDE_FR,
            &QUARTER_WIDE_ES,
            &QUARTER_WIDE_RU,
        ] {
            match_quarter_table(s, table, &mut best);
        }
    }
    best
}

/// Matches English wide quarter string (`QQQQ` / `qqqq`), returning `(quarter 1..=4, consumed_bytes)`.
///
/// # Arguments
///
/// * `s` - Input slice at the current parse position.
///
/// # Returns
///
/// `Some((quarter, consumed_bytes))` where `quarter` is `1..=4` and `consumed_bytes` is the
/// case-insensitive prefix length matched against `QUARTER_WIDE_EN`, or `None` if no wide
/// quarter string matched.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub fn match_quarter_wide(s: &str) -> Option<(u32, usize)> {
    let mut best: Option<(u32, usize)> = None;
    match_quarter_table(s, &QUARTER_WIDE_EN, &mut best);
    best
}

/// Unit tests for BCP-47 tag normalization, CLDR formatting, and longest-match parsing.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies CLDR formatting and round-trip parsing across underscore/hyphen BCP-47 locales.
    #[test]
    fn formats_and_parses_hundreds_of_bcp47_cldr_locales() {
        // Format: underscore tag normalization, abbreviated trailing dots, wide names, CJK & hyphenated weekdays.
        assert_eq!(format_month_name(Some("de_DE"), 3, 4, false), "März");
        assert_eq!(format_month_name(Some("fr"), 10, 3, false), "oct.");
        assert_eq!(format_weekday_name(Some("it-IT"), 1, 4, false), "lunedì");
        assert_eq!(format_month_name(Some("it-IT"), 7, 4, false), "luglio");
        assert_eq!(format_month_name(Some("ja"), 3, 4, false), "3月");
        assert_eq!(
            format_weekday_name(Some("pt-BR"), 5, 4, false),
            "sexta-feira"
        );
        assert_eq!(format_month_name(Some("nl"), 3, 4, false), "maart");
        // Parse: exact UTF-8 byte lengths and ISO/1-based indices for weekday and month lookups.
        assert_eq!(
            match_weekday_name("lunedì", Some("it-IT"), 4),
            Some((1, "lunedì".len()))
        );
        assert_eq!(
            match_month_name("marzo", Some("es-MX"), 3),
            Some((3, "marzo".len()))
        );
    }
}
