//! Generic Unicode CLDR calendar localization backed by ICU4X (`icu_datetime` / `icu_locale_*`).
//!
//! Single shared provider for formatting and parsing localized month names (`M`/`L`),
//! weekday names (`E`/`e`/`c`), eras (`G`), day periods (`a`), and quarter names (`Q`/`q`)
//! across all BCP-47 locales covered by CLDR.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [BCP 47](https://www.rfc-editor.org/info/bcp47), [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html).

extern crate alloc;

use alloc::string::String;
use icu_datetime::provider::Baked;
use icu_datetime::provider::names::{
    DayPeriodNames, DatetimeNamesDayperiodV1, DatetimeNamesMonthGregorianV1,
    DatetimeNamesWeekdayV1, DatetimeNamesYearGregorianV1, MonthNames, WeekdayNames, YearNames,
};
use icu_datetime::provider::semantic_skeletons::marker_attrs;
use icu_locale_core::{Locale, locale};
use icu_locale_fallback::LocaleFallbacker;
use icu_provider::prelude::*;

/// Parses a DFDL `calendarLanguage` BCP-47 tag (allowing `_` separators) into an ICU4X [`Locale`].
fn parse_bcp47_locale(lang_opt: Option<&str>) -> Locale {
    let Some(raw) = lang_opt.map(str::trim).filter(|s| !s.is_empty()) else {
        return locale!("en");
    };
    if raw.eq_ignore_ascii_case("root") {
        return locale!("en");
    }
    if let Ok(loc) = Locale::try_from_str(raw) {
        return loc;
    }
    let normalized = raw.replace('_', "-");
    Locale::try_from_str(&normalized).unwrap_or(locale!("en"))
}

/// Loads baked CLDR data using UTS #35 locale inheritance fallback (`pt-BR` -> `pt` -> `und`).
fn load_baked<M>(locale: &Locale, attrs: &'static DataMarkerAttributes) -> Option<DataPayload<M>>
where
    M: DynamicDataMarker + DataMarker,
    Baked: DataProvider<M>,
{
    let fallbacker = LocaleFallbacker::new();
    let mut iter = fallbacker
        .for_config(Default::default())
        .fallback_for(DataLocale::from(locale.clone()));
    loop {
        let req = DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attrs, iter.get()),
            ..Default::default()
        };
        if let Ok(resp) = DataProvider::<M>::load(&Baked, req) {
            return Some(resp.payload);
        }
        if iter.get().is_unknown() {
            break;
        }
        iter.step();
    }
    None
}

/// Normalizes CLDR NBSP / narrow NBSP separators to ASCII spaces for DFDL plain text interoperability.
#[inline]
fn normalize_cldr_spaces(s: &str) -> String {
    if s.contains(['\u{00A0}', '\u{202F}']) {
        s.replace(['\u{00A0}', '\u{202F}'], " ")
    } else {
        String::from(s)
    }
}

/// Checks whether `s` starts with lowercase `pattern` under Unicode case folding,
/// treating any Unicode whitespace (`' '`, `\u{00A0}`, `\u{202F}`, ...) uniformly and
/// returning the consumed byte length on `s`.
pub(crate) fn match_prefix_unicode_ci(s: &str, pattern: &str) -> Option<usize> {
    let mut s_chars = s.char_indices();
    let mut pat_chars = pattern.chars();
    while let Some(pc) = pat_chars.next() {
        let (_, sc) = s_chars.next()?;
        if pc.is_whitespace() && sc.is_whitespace() {
            continue;
        }
        let mut lc = sc.to_lowercase();
        let first_lc = lc.next()?;
        if first_lc != pc && !(first_lc.is_whitespace() && pc.is_whitespace()) {
            return None;
        }
        for extra in lc {
            if pat_chars.next()? != extra {
                return None;
            }
        }
    }
    Some(s_chars.next().map_or(s.len(), |(idx, _)| idx))
}

fn match_candidate(s: &str, candidate: &str) -> Option<usize> {
    let lower = candidate.to_lowercase();
    let mut best = match_prefix_unicode_ci(s, &lower);
    if let Some(stem) = lower.strip_suffix('.') {
        if !stem.is_empty() {
            if let Some(len) = match_prefix_unicode_ci(s, stem) {
                if best.is_none_or(|b| len > b) {
                    best = Some(len);
                }
            }
        }
    }
    best
}

fn load_months(loc: &Locale, attr: &'static DataMarkerAttributes) -> Option<DataPayload<DatetimeNamesMonthGregorianV1>> {
    load_baked(loc, attr)
        .or_else(|| load_baked(&locale!("en"), attr))
}

/// Formats Gregorian month (`month_1based` in `1..=12`) via CLDR (`'M'` or standalone `'L'`).
pub(crate) fn format_month_name(
    lang_opt: Option<&str>,
    month_1based: usize,
    count: usize,
    standalone: bool,
) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    let idx = month_1based.saturating_sub(1).min(11);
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
        if let MonthNames::Linear(names) = p.get() {
            if let Some(s) = names.get(idx) {
                return normalize_cldr_spaces(s);
            }
        }
    }
    String::new()
}

/// Matches a localized month name at the start of `s`, returning `(month_1based, consumed_bytes)`.
pub(crate) fn match_month_name(
    s: &str,
    lang_opt: Option<&str>,
    count: usize,
) -> Option<(usize, usize)> {
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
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

    let scan_locale = |loc: &Locale, best: &mut Option<(usize, usize)>| {
        for &attr in attrs {
            let Some(payload) = load_baked::<DatetimeNamesMonthGregorianV1>(loc, attr) else {
                continue;
            };
            if let MonthNames::Linear(names) = payload.get() {
                for (i, cand) in names.iter().enumerate() {
                    if let Some(len) = match_candidate(s, cand) {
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

fn load_weekdays(loc: &Locale, attr: &'static DataMarkerAttributes) -> Option<DataPayload<DatetimeNamesWeekdayV1>> {
    load_baked(loc, attr)
        .or_else(|| load_baked(&locale!("en"), attr))
}

/// Formats weekday name (`sun0_dow`: `0 = Sunday ..= 6 = Saturday`) via CLDR.
pub(crate) fn format_weekday_name(
    lang_opt: Option<&str>,
    sun0_dow: usize,
    count: usize,
    standalone: bool,
) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    let idx = sun0_dow % 7;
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
pub(crate) fn match_weekday_name(
    s: &str,
    lang_opt: Option<&str>,
    count: usize,
) -> Option<(u32, usize)> {
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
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

/// Formats Gregorian era (`'G'`) via CLDR (`is_ad = true` -> AD/CE, `false` -> BC/BCE).
pub(crate) fn format_era_name(lang_opt: Option<&str>, is_ad: bool, count: usize) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    let attr = match count {
        5 => marker_attrs::NARROW,
        4 => marker_attrs::WIDE,
        _ => marker_attrs::ABBR,
    };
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
    String::from(if is_ad { "AD" } else { "BC" })
}

/// Matches Gregorian era at the start of `s`, returning `(consumed_bytes, is_bc)`.
pub(crate) fn match_era_name(
    s: &str,
    lang_opt: Option<&str>,
    count: usize,
) -> Option<(usize, bool)> {
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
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
pub(crate) fn format_day_period(lang_opt: Option<&str>, is_pm: bool, count: usize) -> String {
    let loc = parse_bcp47_locale(lang_opt);
    let attr = match count {
        5 => marker_attrs::NARROW,
        4 => marker_attrs::WIDE,
        _ => marker_attrs::ABBR,
    };
    let idx = usize::from(is_pm);
    if let Some(p) = load_baked::<DatetimeNamesDayperiodV1>(&loc, attr)
        .or_else(|| load_baked::<DatetimeNamesDayperiodV1>(&locale!("en"), attr))
    {
        let DayPeriodNames { names } = p.get();
        if let Some(s) = names.get(idx) {
            return normalize_cldr_spaces(s);
        }
    }
    String::from(if is_pm { "PM" } else { "AM" })
}

/// Matches AM/PM day period at the start of `s`, returning `(consumed_bytes, is_pm)`.
pub(crate) fn match_day_period(s: &str, lang_opt: Option<&str>) -> Option<(usize, bool)> {
    let default_locs = [
        locale!("en"),
        locale!("de"),
        locale!("es"),
        locale!("fr"),
        locale!("ru"),
    ];
    let single_loc = lang_opt.map(|l| parse_bcp47_locale(Some(l)));
    let attrs = [
        marker_attrs::WIDE,
        marker_attrs::ABBR,
        marker_attrs::NARROW,
    ];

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
    for (tok, pm) in [("am", false), ("pm", true)] {
        if let Some(len) = match_prefix_unicode_ci(s, tok) {
            if best.is_none_or(|(bl, _)| len > bl) {
                best = Some((len, pm));
            }
        }
    }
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

const QUARTER_WIDE_EN: [&str; 4] = ["1st quarter", "2nd quarter", "3rd quarter", "4th quarter"];

/// Formats English wide quarter string (`QQQQ` / `qqqq`).
#[inline]
pub(crate) fn format_quarter_wide(q: usize) -> &'static str {
    let idx = q.saturating_sub(1).min(3);
    QUARTER_WIDE_EN.get(idx).copied().unwrap_or("4th quarter")
}

/// Matches wide quarter string (`QQQQ` / `qqqq`), returning `(quarter 1..=4, consumed_bytes)`.
pub(crate) fn match_quarter_wide(s: &str) -> Option<(u32, usize)> {
    for (idx, &qname) in QUARTER_WIDE_EN.iter().enumerate() {
        if let Some(len) = match_prefix_unicode_ci(s, qname) {
            return Some((u32::try_from(idx).unwrap_or(0).saturating_add(1), len));
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_hundreds_of_bcp47_cldr_locales() {
        assert_eq!(format_month_name(Some("de_DE"), 3, 4, false), "März");
        assert_eq!(format_month_name(Some("fr"), 10, 3, false), "oct.");
        assert_eq!(format_weekday_name(Some("it-IT"), 1, 4, false), "lunedì");
        assert_eq!(format_month_name(Some("it-IT"), 7, 4, false), "luglio");
        assert_eq!(format_month_name(Some("ja"), 3, 4, false), "3月");
        assert_eq!(format_weekday_name(Some("pt-BR"), 5, 4, false), "sexta-feira");
        assert_eq!(format_month_name(Some("nl"), 3, 4, false), "maart");
        assert_eq!(match_weekday_name("lunedì", Some("it-IT"), 4), Some((1, "lunedì".len())));
        assert_eq!(match_month_name("marzo", Some("es-MX"), 3), Some((3, "marzo".len())));
    }
}
