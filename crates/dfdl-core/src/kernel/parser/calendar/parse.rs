//! Calendar pattern and text parsing utilities for ISO/civil date-time types.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::DfdlSimpleType;

pub(crate) fn is_leap_year(y: i64) -> bool {
    y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0)
}

/// Checked calculation of days before January 1 of proleptic Gregorian year `y`,
/// using Euclidean division so BCE years (`y <= 0`) align with [`days_to_ymd`].
pub(crate) fn checked_days_before_year(y: i64) -> Option<i64> {
    let y1 = y.checked_sub(1)?;
    let base = y1.checked_mul(365)?;
    let leap4 = y1.div_euclid(4);
    let leap100 = y1.div_euclid(100);
    let leap400 = y1.div_euclid(400);
    base.checked_add(leap4)?.checked_sub(leap100)?.checked_add(leap400)
}

/// Calculates days before January 1 of proleptic Gregorian year `y` using Euclidean division.
pub(crate) fn days_before_year(y: i64) -> i64 {
    let y1 = y.saturating_sub(1);
    y1.saturating_mul(365)
        .saturating_add(y1.div_euclid(4))
        .saturating_sub(y1.div_euclid(100))
        .saturating_add(y1.div_euclid(400))
}

pub(crate) fn days_in_month(y: i64, m: usize) -> i64 {
    const DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if m == 2 && is_leap_year(y) {
        29
    } else if (1..=12).contains(&m) {
        *DAYS.get(m.saturating_sub(1)).unwrap_or(&31)
    } else {
        0
    }
}

/// Checked conversion of proleptic Gregorian `(y, m, d)` into epoch days since `0001-01-01`.
pub(crate) fn checked_ymd_to_days(y: i64, m: usize, d: i64) -> Option<i64> {
    let before = checked_days_before_year(y)?;
    let mut total_days = before.checked_add(d)?.checked_sub(1)?;
    for prev_m in 1..m {
        total_days = total_days.checked_add(days_in_month(y, prev_m))?;
    }
    Some(total_days)
}

/// Converts Gregorian year, month, and day into epoch days.
pub(crate) fn ymd_to_days(y: i64, m: usize, d: i64) -> i64 {
    let mut total_days = days_before_year(y).saturating_add(d).saturating_sub(1);
    for prev_m in 1..m {
        total_days = total_days.saturating_add(days_in_month(y, prev_m));
    }
    total_days
}

/// Converts epoch days into Gregorian year, month, and day.
pub(crate) fn days_to_ymd(days: i64) -> (i64, usize, i64) {
    let cycles_400 = days.div_euclid(146_097);
    let day_in_cycle = days.rem_euclid(146_097);

    let mut year_in_cycle = day_in_cycle
        .saturating_mul(400)
        .saturating_add(591)
        .div_euclid(146_097);
    let mut day_in_year = day_in_cycle.saturating_sub(
        days_before_year(year_in_cycle.saturating_add(1)).saturating_sub(days_before_year(1)),
    );
    while day_in_year < 0 {
        year_in_cycle = year_in_cycle.saturating_sub(1);
        day_in_year = day_in_cycle.saturating_sub(
            days_before_year(year_in_cycle.saturating_add(1)).saturating_sub(days_before_year(1)),
        );
    }
    let year = cycles_400
        .saturating_mul(400)
        .saturating_add(year_in_cycle)
        .saturating_add(1);

    let mut m = 1usize;
    let mut rem_days = day_in_year;
    while m <= 12 {
        let dim = days_in_month(year, m);
        if rem_days < dim {
            break;
        }
        rem_days = rem_days.saturating_sub(dim);
        m = m.saturating_add(1);
    }
    let day = rem_days.saturating_add(1);
    (year, m, day)
}

/// Parses an xs:dateTime wall-clock epoch into milliseconds using checked arithmetic.
pub(crate) fn parse_xs_date_time_wall_ms(s: &str) -> DFDLResult<(i64, &str)> {
    let clean_s = s.strip_prefix('-').unwrap_or(s);
    let (date_part, time_part) = clean_s.split_once('T').ok_or_else(|| {
        DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Invalid xs:dateTime epoch")
    })?;
    let date_parts: Vec<&str> = date_part.split('-').collect();
    if date_parts.len() != 3 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Invalid xs:dateTime date part in epoch",
        ));
    }
    let mut year: i64 = date_parts
        .first()
        .and_then(|str_y| str_y.parse().ok())
        .ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Invalid year in epoch")
        })?;
    if s.starts_with('-') {
        year = year.checked_neg().ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Year overflow in xs:dateTime epoch")
        })?;
    }
    let month: usize = date_parts
        .get(1)
        .and_then(|str_m| str_m.parse().ok())
        .ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Invalid month in epoch")
        })?;
    let day: i64 = date_parts
        .get(2)
        .and_then(|str_d| str_d.parse().ok())
        .ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Invalid day in epoch")
        })?;

    let (time_no_tz, tz_str) = if let Some(stripped) = time_part.strip_suffix('Z') {
        (stripped, "Z")
    } else if let Some(idx) = time_part.rfind('+').or_else(|| time_part.rfind('-')) {
        let (t, tz) = time_part.split_at(idx);
        (t, tz)
    } else {
        (time_part, "")
    };

    let (base_time, frac_ms) = if let Some((b, f)) = time_no_tz.split_once('.') {
        let mut f_padded = String::from(f);
        while f_padded.len() < 3 {
            f_padded.push('0');
        }
        let ms_sub = f_padded.get(..3).unwrap_or("0");
        let ms: i64 = ms_sub.parse().unwrap_or(0);
        (b, ms)
    } else {
        (time_no_tz, 0)
    };

    let time_parts: Vec<&str> = base_time.split(':').collect();
    let hour: i64 = time_parts.first().and_then(|h| h.parse().ok()).unwrap_or(0);
    let min: i64 = time_parts.get(1).and_then(|m| m.parse().ok()).unwrap_or(0);
    let sec: i64 = time_parts
        .get(2)
        .and_then(|sc| sc.parse().ok())
        .unwrap_or(0);

    let days = checked_ymd_to_days(year, month, day).ok_or_else(|| {
        DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Date overflow in xs:dateTime epoch")
    })?;
    let total_sec = days
        .checked_mul(86_400)
        .and_then(|s| s.checked_add(hour.checked_mul(3_600)?))
        .and_then(|s| s.checked_add(min.checked_mul(60)?))
        .and_then(|s| s.checked_add(sec))
        .ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Timestamp seconds overflow in xs:dateTime epoch")
        })?;
    let total_ms = total_sec
        .checked_mul(1_000)
        .and_then(|ms| ms.checked_add(frac_ms))
        .ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Timestamp milliseconds overflow in xs:dateTime epoch")
        })?;
    Ok((total_ms, tz_str))
}


pub(crate) fn match_month_name(s: &str) -> Option<(usize, usize)> {
    const MONTHS: &[(&str, usize)] = &[
        ("january", 1), ("jan", 1), ("enero", 1),
        ("february", 2), ("feb", 2), ("febrero", 2),
        ("march", 3), ("mar", 3), ("marzo", 3), ("märz", 3), ("мар.", 3), ("мар", 3),
        ("april", 4), ("apr", 4), ("abril", 4),
        ("may", 5), ("mai", 5), ("mayo", 5),
        ("june", 6), ("jun", 6), ("junio", 6),
        ("july", 7), ("jul", 7), ("julio", 7),
        ("august", 8), ("aug", 8), ("agosto", 8),
        ("september", 9), ("sep", 9), ("septiembre", 9), ("setiembre", 9),
        ("october", 10), ("oct", 10), ("okt", 10), ("octubre", 10),
        ("november", 11), ("nov", 11), ("noviembre", 11),
        ("december", 12), ("dec", 12), ("dezember", 12), ("diciembre", 12),
    ];
    let s_lower = s.to_ascii_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for &(name, m) in MONTHS {
        if s_lower.starts_with(name) {
            if let Some((_, best_len)) = best {
                if name.len() > best_len {
                    best = Some((m, name.len()));
                }
            } else {
                best = Some((m, name.len()));
            }
        }
    }
    best
}

pub(crate) fn match_day_of_week(s: &str) -> Option<(u32, usize)> {
    const DAYS: &[(&str, u32)] = &[
        ("monday", 1), ("mon", 1), ("lunes", 1),
        ("tuesday", 2), ("tue", 2), ("martes", 2),
        ("wednesday", 3), ("wed", 3), ("mittwoch", 3), ("miércoles", 3), ("miercoles", 3),
        ("thursday", 4), ("thu", 4), ("donnerstag", 4), ("jueves", 4),
        ("friday", 5), ("fri", 5), ("freitag", 5), ("viernes", 5), ("пятница", 5),
        ("saturday", 6), ("sat", 6), ("samstag", 6), ("sábado", 6), ("sabado", 6),
        ("sunday", 7), ("sun", 7), ("sonntag", 7), ("domingo", 7),
    ];
    let s_lower = s.to_ascii_lowercase();
    let mut best: Option<(u32, usize)> = None;
    for &(day, dow) in DAYS {
        if s_lower.starts_with(day) {
            if let Some((_, best_len)) = best {
                if day.len() > best_len {
                    best = Some((dow, day.len()));
                }
            } else {
                best = Some((dow, day.len()));
            }
        }
    }
    best
}

/// Contextual calendar options supplied by `ResolvedProperties`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CalendarParseOpts<'a> {
    pub default_tz: Option<&'a str>,
    pub days_in_first_week: u8,
    pub century_start: u8,
}

impl Default for CalendarParseOpts<'_> {
    fn default() -> Self {
        Self {
            default_tz: None,
            days_in_first_week: 1,
            century_start: 53,
        }
    }
}

#[inline]
fn first_day_to_iso(first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek) -> i64 {
    match first_day_of_week {
        crate::schema::ir::CalendarFirstDayOfWeek::Monday => 1,
        crate::schema::ir::CalendarFirstDayOfWeek::Tuesday => 2,
        crate::schema::ir::CalendarFirstDayOfWeek::Wednesday => 3,
        crate::schema::ir::CalendarFirstDayOfWeek::Thursday => 4,
        crate::schema::ir::CalendarFirstDayOfWeek::Friday => 5,
        crate::schema::ir::CalendarFirstDayOfWeek::Saturday => 6,
        crate::schema::ir::CalendarFirstDayOfWeek::Sunday => 7,
    }
}

#[inline]
fn format_iso_year(y: i32) -> String {
    if y < 0 {
        alloc::format!("-{:04}", y.unsigned_abs())
    } else {
        alloc::format!("{:04}", y)
    }
}

/// Parses calendar string matching an ICU date/time pattern without overflow hazards.
#[cfg(test)]
pub(crate) fn parse_calendar_with_pattern(
    text: &str,
    pattern: &str,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
    first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek,
) -> Option<String> {
    parse_calendar_with_pattern_opts(
        text,
        pattern,
        simple_type,
        check_policy,
        first_day_of_week,
        CalendarParseOpts::default(),
    )
}

/// Parses calendar string matching an ICU date/time pattern using property options.
pub(crate) fn parse_calendar_with_pattern_opts(
    mut text: &str,
    pattern: &str,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
    first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    let mut year: Option<i32> = None;
    let mut month: Option<u32> = None;
    let mut day: Option<u32> = None;
    let mut day_of_year: Option<u32> = None;
    let mut week_of_year: Option<u32> = None;
    let mut week_of_month: Option<u32> = None;
    let mut dow_in_month: Option<u32> = None;
    let mut target_dow: Option<u32> = None;
    let mut hour: Option<u32> = None;
    let mut hour_kind: Option<char> = None;
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    let mut frac_str = String::new();
    let mut has_ampm = false;
    let mut is_pm = false;
    let mut is_bc = false;
    let mut tz_str = String::new();

    let mut stack_chars = ['\0'; 64];
    let heap_chars: Vec<char>;
    let pat_chars: &[char] = if pattern.len() <= 64 {
        let mut n = 0;
        for c in pattern.chars() {
            if let Some(slot) = stack_chars.get_mut(n) {
                *slot = c;
                n = n.saturating_add(1);
            }
        }
        stack_chars.get(..n).unwrap_or(&[])
    } else {
        heap_chars = pattern.chars().collect();
        &heap_chars[..]
    };
    let mut p_idx = 0usize;

    while let Some(&ch) = pat_chars.get(p_idx) {
        if ch == '\'' {
            p_idx = p_idx.saturating_add(1);
            if pat_chars.get(p_idx).copied() == Some('\'') {
                if let Some(rest) = text.strip_prefix('\'') {
                    text = rest;
                }
                p_idx = p_idx.saturating_add(1);
                continue;
            }
            let mut lit = String::new();
            while let Some(&next_c) = pat_chars.get(p_idx) {
                if next_c == '\'' {
                    if pat_chars.get(p_idx.saturating_add(1)).copied() == Some('\'') {
                        lit.push('\'');
                        p_idx = p_idx.saturating_add(2);
                        continue;
                    }
                    break;
                }
                lit.push(next_c);
                p_idx = p_idx.saturating_add(1);
            }
            if pat_chars.get(p_idx).copied() == Some('\'') {
                p_idx = p_idx.saturating_add(1);
            }
            text = text.strip_prefix(&lit)?;
        } else if ch == 'w' || ch == 'W' || ch == 'F' || ch == 'g' {
            let p_ch = ch;
            let mut count = 0usize;
            while pat_chars.get(p_idx).copied() == Some(p_ch) {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            let next_digit = pat_chars
                .get(p_idx)
                .is_some_and(|&c| "yYurMdDHhKkmsSuwWFec".contains(c));
            let max_digits = if next_digit {
                count
            } else if count <= 2 {
                2
            } else {
                4
            };
            let num_len = text.chars().take(max_digits).take_while(|c| c.is_ascii_digit()).count();
            if num_len == 0 {
                return None;
            }
            let (part, rest) = text.split_at_checked(num_len)?;
            let val: u32 = part.parse().ok()?;
            match p_ch {
                'w' => week_of_year = Some(val),
                'W' => week_of_month = Some(val),
                'F' => dow_in_month = Some(val),
                _ => {}
            }
            text = rest;
        } else if ch == 'e' || ch == 'c' {
            let mut count = 0usize;
            while matches!(pat_chars.get(p_idx).copied(), Some('e') | Some('c')) {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            if count >= 3 {
                if let Some((dow, dow_len)) = match_day_of_week(text) {
                    target_dow = Some(dow);
                    let (_, rest) = text.split_at_checked(dow_len)?;
                    text = rest;
                }
            } else {
                let next_digit = pat_chars
                    .get(p_idx)
                    .is_some_and(|&c| "yYurMdDHhKkmsSuwWFec".contains(c));
                let max_digits = if next_digit { count } else { 2 };
                let num_len = text.chars().take(max_digits).take_while(|c| c.is_ascii_digit()).count();
                if num_len > 0 {
                    let (part, rest) = text.split_at_checked(num_len)?;
                    if let Ok(dow_raw) = part.parse::<u32>() {
                        let fdow_iso = first_day_to_iso(first_day_of_week);
                        let mapped = fdow_iso
                            .saturating_sub(1)
                            .saturating_add(i64::from(dow_raw))
                            .saturating_sub(1)
                            .rem_euclid(7)
                            .saturating_add(1);
                        target_dow = Some(mapped as u32);
                    }
                    text = rest;
                }
            }
        } else if matches!(ch, 'y' | 'Y' | 'u' | 'r') {
            let y_char = ch;
            let mut count = 0usize;
            while pat_chars.get(p_idx).copied() == Some(y_char) {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            let next_digit = pat_chars
                .get(p_idx)
                .is_some_and(|&c| "yYurMdDHhKkmsSuwWFe".contains(c));
            let num_len = if count == 2 {
                2
            } else if next_digit {
                count
            } else {
                text.chars().take_while(|c| c.is_ascii_digit()).count()
            };
            if num_len == 0 {
                return None;
            }
            let (part, rest) = text.split_at_checked(num_len)?;
            let y_val: i32 = part.parse().ok()?;
            text = rest;
            if count == 2 {
                let cs = i32::from(opts.century_start);
                year = Some(if y_val >= cs {
                    1900i32.saturating_add(y_val)
                } else {
                    2000i32.saturating_add(y_val)
                });
            } else {
                year = Some(y_val);
            }
        } else if ch == 'D' {
            let mut count = 0usize;
            while pat_chars.get(p_idx).copied() == Some('D') {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            let next_digit = pat_chars
                .get(p_idx)
                .is_some_and(|&c| "yYurMdDHhKkmsSuwWFe".contains(c));
            let max_digits = if next_digit { count } else { count.max(3) };
            let num_len = text
                .chars()
                .take(max_digits)
                .take_while(|c| c.is_ascii_digit())
                .count();
            if num_len == 0 {
                return None;
            }
            let (part, rest) = text.split_at_checked(num_len)?;
            let doy: u32 = part.parse().ok()?;
            day_of_year = Some(doy);
            text = rest;
        } else if ch == 'M' {
            let mut count = 0usize;
            while pat_chars.get(p_idx).copied() == Some('M') {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            if count >= 3 {
                let (m_val, m_len) = match_month_name(text)?;
                month = Some(m_val as u32);
                let (_, rest) = text.split_at_checked(m_len)?;
                text = rest;
            } else {
                let next_digit = pat_chars
                    .get(p_idx)
                    .is_some_and(|&c| "yMdHhKkmsSuwWFe".contains(c));
                let max_digits = if next_digit { count } else { count.max(2) };
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if num_len == 0 {
                    return None;
                }
                let (part, rest) = text.split_at_checked(num_len)?;
                let m_val: u32 = part.parse().ok()?;
                month = Some(m_val);
                text = rest;
            }
        } else if ch == 'd' {
            let mut count = 0usize;
            while pat_chars.get(p_idx).copied() == Some('d') {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            let next_digit = pat_chars
                .get(p_idx)
                .is_some_and(|&c| "yMdHhKkmsSuwWFe".contains(c));
            let max_digits = if next_digit { count } else { count.max(2) };
            let num_len = text
                .chars()
                .take(max_digits)
                .take_while(|c| c.is_ascii_digit())
                .count();
            if num_len == 0 {
                return None;
            }
            let (part, rest) = text.split_at_checked(num_len)?;
            let d_val: u32 = part.parse().ok()?;
            day = Some(d_val);
            text = rest;
        } else if ch == 'E' {
            while pat_chars.get(p_idx).copied() == Some('E') {
                p_idx = p_idx.saturating_add(1);
            }
            if let Some((dow, dow_len)) = match_day_of_week(text) {
                target_dow = Some(dow);
                if let Some((_, rest)) = text.split_at_checked(dow_len) {
                    text = rest;
                }
            }
        } else if ch == 'H' || ch == 'h' || ch == 'K' || ch == 'k' {
            let hour_char = ch;
            let mut count = 0usize;
            while matches!(pat_chars.get(p_idx).copied(), Some(c) if c == hour_char) {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            let next_digit = pat_chars
                .get(p_idx)
                .is_some_and(|&c| "yMdHhKkmsSuwWFe".contains(c));
            let max_digits = if next_digit { count } else { count.max(2) };
            let num_len = text
                .chars()
                .take(max_digits)
                .take_while(|c| c.is_ascii_digit())
                .count();
            if num_len == 0 {
                return None;
            }
            let (part, rest) = text.split_at_checked(num_len)?;
            let h_val: u32 = part.parse().ok()?;
            hour_kind = Some(hour_char);
            match hour_char {
                'H' => {
                    if check_policy == crate::schema::ir::CalendarCheckPolicy::Strict && h_val > 23 {
                        return None;
                    }
                    hour = Some(h_val);
                }
                'k' => {
                    if check_policy == crate::schema::ir::CalendarCheckPolicy::Strict && !(0..=24).contains(&h_val) {
                        return None;
                    }
                    hour = Some(if h_val == 24 { 0 } else { h_val });
                }
                'K' => {
                    if check_policy == crate::schema::ir::CalendarCheckPolicy::Strict && h_val > 11 {
                        return None;
                    }
                    hour = Some(h_val);
                }
                'h' => {
                    if check_policy == crate::schema::ir::CalendarCheckPolicy::Strict && !(1..=12).contains(&h_val) {
                        return None;
                    }
                    hour = Some(h_val);
                }
                _ => {}
            }
            text = rest;
        } else if ch == 'm' {
            let mut count = 0usize;
            while pat_chars.get(p_idx).copied() == Some('m') {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            let next_digit = pat_chars
                .get(p_idx)
                .is_some_and(|&c| "yMdHhKkmsSuwWFe".contains(c));
            let max_digits = if next_digit { count } else { count.max(2) };
            let num_len = text
                .chars()
                .take(max_digits)
                .take_while(|c| c.is_ascii_digit())
                .count();
            if num_len == 0 {
                return None;
            }
            let (part, rest) = text.split_at_checked(num_len)?;
            let m_val: u32 = part.parse().ok()?;
            minute = Some(m_val);
            text = rest;
        } else if ch == 's' {
            let mut count = 0usize;
            while pat_chars.get(p_idx).copied() == Some('s') {
                count = count.saturating_add(1);
                p_idx = p_idx.saturating_add(1);
            }
            let next_digit = pat_chars
                .get(p_idx)
                .is_some_and(|&c| "yMdHhKkmsSuwWFe".contains(c));
            let max_digits = if next_digit { count } else { count.max(2) };
            let num_len = text
                .chars()
                .take(max_digits)
                .take_while(|c| c.is_ascii_digit())
                .count();
            if num_len == 0 {
                return None;
            }
            let (part, rest) = text.split_at_checked(num_len)?;
            let s_val: u32 = part.parse().ok()?;
            second = Some(s_val);
            text = rest;
        } else if ch == 'a' {
            while pat_chars.get(p_idx).copied() == Some('a') {
                p_idx = p_idx.saturating_add(1);
            }
            has_ampm = true;
            if let Some(rest) = text.strip_prefix("PM").or_else(|| text.strip_prefix("pm")) {
                is_pm = true;
                text = rest;
            } else {
                let rest = text.strip_prefix("AM").or_else(|| text.strip_prefix("am"))?;
                text = rest;
            }
        } else if ch == 'G' {
            while pat_chars.get(p_idx).copied() == Some('G') {
                p_idx = p_idx.saturating_add(1);
            }
            if let Some(rest) = text.strip_prefix("BC").or_else(|| text.strip_prefix("bc")) {
                is_bc = true;
                text = rest;
            } else if let Some(rest) = text.strip_prefix("AD").or_else(|| text.strip_prefix("ad")) {
                text = rest;
            }
        } else if ch == 'S' {
            while pat_chars.get(p_idx).copied() == Some('S') {
                p_idx = p_idx.saturating_add(1);
            }
            // Consume all fractional second digits (up to nanoseconds) and truncate to ms.
            let frac_digits = text
                .chars()
                .take(9)
                .take_while(|c| c.is_ascii_digit())
                .count();
            if frac_digits > 0 {
                let (part, rest) = text.split_at_checked(frac_digits)?;
                let mut ms_buf = String::with_capacity(3);
                for c in part.chars().take(3) {
                    ms_buf.push(c);
                }
                while ms_buf.len() < 3 {
                    ms_buf.push('0');
                }
                if ms_buf != "000" {
                    frac_str = alloc::format!(".{}000", ms_buf);
                }
                text = rest;
            }
        } else if ch == 'z' || ch == 'Z' || ch == 'v' || ch == 'V' || ch == 'X' || ch == 'x' || ch == 'O' {
            while matches!(pat_chars.get(p_idx).copied(), Some('z') | Some('Z') | Some('v') | Some('V') | Some('X') | Some('x') | Some('O')) {
                p_idx = p_idx.saturating_add(1);
            }
            let tz_token = text.trim();
            if tz_token.is_empty() {
                return None;
            }
            tz_str = normalize_calendar_tz(tz_token, check_policy)?;
            text = "";
            break;
        } else {
            p_idx = p_idx.saturating_add(1);
            if let Some(stripped) = text.strip_prefix(ch) {
                text = stripped;
            } else if ch.is_whitespace() {
                text = text.trim_start();
            }
        }
    }

    let mut y = year.unwrap_or(1970);
    if is_bc {
        // Proleptic ISO 8601 year numbering: 1 BC -> 0000, 2013 BC -> -2012
        y = 1i32.checked_sub(y)?;
    }

    let fdow_iso = first_day_to_iso(first_day_of_week);
    let tdow_iso = i64::from(target_dow.unwrap_or(fdow_iso as u32));
    let days_first_wk = i64::from(opts.days_in_first_week.clamp(1, 7));

    if day.is_none() {
        if let Some(doy) = day_of_year {
            let is_leap = is_leap_year(i64::from(y));
            let days_in_months: [u32; 12] = if is_leap {
                [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
            } else {
                [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
            };
            let mut rem = doy;
            let mut m_calc = 1u32;
            for (m_idx, &dim) in days_in_months.iter().enumerate() {
                if rem <= dim {
                    m_calc = (m_idx as u32).saturating_add(1);
                    break;
                }
                rem = rem.saturating_sub(dim);
                m_calc = (m_idx as u32).saturating_add(2);
            }
            month = Some(m_calc.min(12));
            day = Some(rem.max(1));
        } else if let Some(wk) = week_of_year {
            let jan1 = checked_ymd_to_days(i64::from(y), 1, 1)?;
            let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
            let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                jan1.checked_sub(offset)?
            } else {
                jan1.checked_sub(offset)?.checked_add(7)?
            };
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(wk) = week_of_month {
            let m_val = month.unwrap_or(1) as usize;
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                m1.checked_sub(offset)?
            } else {
                m1.checked_sub(offset)?.checked_add(7)?
            };
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(ordinal) = dow_in_month {
            let m_val = month.unwrap_or(1) as usize;
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let first_match = 1i64.saturating_add(tdow_iso.saturating_sub(m1_dow).rem_euclid(7));
            let day_num = first_match.saturating_add(i64::from(ordinal).saturating_sub(1).saturating_mul(7));
            let target_days = checked_ymd_to_days(i64::from(y), m_val, day_num)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(tdow) = target_dow {
            let m_val = month.unwrap_or(1);
            for d_cand in 1..=7 {
                let days = checked_ymd_to_days(i64::from(y), m_val as usize, i64::from(d_cand))?;
                let dow = days.rem_euclid(7).saturating_add(1);
                if dow as u32 == tdow {
                    day = Some(d_cand);
                    break;
                }
            }
        }
    }

    if !text.trim().is_empty() {
        return None;
    }

    let m = month.unwrap_or(1);
    let d = day.unwrap_or(1);

    let mut h = hour.unwrap_or(0);
    if has_ampm {
        match hour_kind {
            Some('H') => {
                // ICU4J resolution when AM/PM field 'a' overrides 24-hour 'H'
                h = if is_pm { 12 } else { 0 };
            }
            Some('K') => {
                if is_pm && h < 12 {
                    h = h.saturating_add(12);
                }
            }
            Some('h') => {
                if is_pm && h < 12 {
                    h = h.saturating_add(12);
                } else if !is_pm && h == 12 {
                    h = 0;
                }
            }
            _ => {
                if is_pm && h < 12 {
                    h = h.saturating_add(12);
                }
            }
        }
    } else if hour_kind == Some('h') && h == 12 {
        // Without explicit AM/PM, ICU 'hh' defaults to AM (12 -> 0)
        h = 0;
    }
    let min = minute.unwrap_or(0);
    let sec = second.unwrap_or(0);

    let (res_y, res_m, res_d, res_h, res_min, res_sec) = if check_policy == crate::schema::ir::CalendarCheckPolicy::Lax {
        let extra_min = sec.checked_div(60).unwrap_or(0);
        let s_norm = sec.checked_rem(60).unwrap_or(0);

        let total_min = min.checked_add(extra_min)?;
        let extra_hr = total_min.checked_div(60).unwrap_or(0);
        let m_norm = total_min.checked_rem(60).unwrap_or(0);

        let total_hr = h.checked_add(extra_hr)?;
        let extra_days = total_hr.checked_div(24).unwrap_or(0);
        let h_norm = total_hr.checked_rem(24).unwrap_or(0);

        let total_d = d.checked_add(extra_days)?;
        let (y_from_m, m_from_m) = if m > 12 {
            let m_zero = m.saturating_sub(1);
            let add_y = i32::try_from(m_zero.checked_div(12).unwrap_or(0)).ok()?;
            let rem_m = m_zero.checked_rem(12).unwrap_or(0).saturating_add(1);
            (y.checked_add(add_y)?, rem_m)
        } else {
            (y, m)
        };

        let total_days = checked_ymd_to_days(i64::from(y_from_m), m_from_m as usize, i64::from(total_d))?;
        let (ry, rm, rd) = days_to_ymd(total_days);
        (i32::try_from(ry).ok()?, rm as u32, rd as u32, h_norm, m_norm, s_norm)
    } else {
        if !(1..=12).contains(&m) || !(1..=days_in_month(i64::from(y), m as usize)).contains(&i64::from(d)) {
            return None;
        }
        if h > 23 || min > 59 || sec > 60 {
            return None;
        }
        (y, m, d, h, min, sec)
    };

    if tz_str.is_empty() {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                tz_str = normalize_calendar_tz(dtz, check_policy)?;
            }
        }
    }

    let y_fmt = format_iso_year(res_y);
    match simple_type {
        DfdlSimpleType::Date => Some(alloc::format!("{}-{:02}-{:02}{}", y_fmt, res_m, res_d, tz_str)),
        DfdlSimpleType::DateTime => Some(alloc::format!(
            "{}-{:02}-{:02}T{:02}:{:02}:{:02}{}{}",
            y_fmt, res_m, res_d, res_h, res_min, res_sec, frac_str, tz_str
        )),
        DfdlSimpleType::Time => Some(alloc::format!("{:02}:{:02}:{:02}{}{}", res_h, res_min, res_sec, frac_str, tz_str)),
        _ => None,
    }
}

fn normalize_numeric_tz(
    tz: &str,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
) -> Option<String> {
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    if t == "-00:00" || t == "-0000" || t == "-00" {
        return if check_policy == crate::schema::ir::CalendarCheckPolicy::Lax {
            Some(String::from("+00:00"))
        } else {
            None
        };
    }
    let (sign, rest) = if let Some(r) = t.strip_prefix('+') {
        ('+', r)
    } else {
        let r = t.strip_prefix('-')?;
        ('-', r)
    };
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() == 2 {
        if let (Some(p0), Some(p1)) = (parts.first(), parts.get(1)) {
            if let (Ok(h), Ok(m)) = (p0.parse::<u32>(), p1.parse::<u32>()) {
                if p0.len() <= 2 && p1.len() == 2 && h <= 14 && m <= 59 {
                    return Some(alloc::format!("{}{:02}:{:02}", sign, h, m));
                }
            }
        }
    } else if parts.len() == 1 {
        if rest.len() == 1 || rest.len() == 2 {
            if let Ok(h) = rest.parse::<u32>() {
                if h <= 14 {
                    return Some(alloc::format!("{}{:02}:00", sign, h));
                }
            }
        } else if rest.len() == 4 {
            if let (Some(h_str), Some(m_str)) = (rest.get(..2), rest.get(2..)) {
                if let (Ok(h), Ok(m)) = (h_str.parse::<u32>(), m_str.parse::<u32>()) {
                    if h <= 14 && m <= 59 {
                        return Some(alloc::format!("{}{:02}:{:02}", sign, h, m));
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn normalize_calendar_tz(
    tz: &str,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
) -> Option<String> {
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    if t.eq_ignore_ascii_case("Z")
        || t.eq_ignore_ascii_case("GMT")
        || t.eq_ignore_ascii_case("UTC")
        || t.eq_ignore_ascii_case("unk")
    {
        return Some(String::from("+00:00"));
    }
    if let Some(r) = t
        .strip_prefix("GMT")
        .or_else(|| t.strip_prefix("UTC"))
        .or_else(|| t.strip_prefix("gmt"))
        .or_else(|| t.strip_prefix("utc"))
    {
        if r.starts_with('+') || r.starts_with('-') {
            return normalize_numeric_tz(r, check_policy);
        }
    }
    match t {
        "EST" | "ET" | "America/New_York" | "Eastern Standard Time" | "Eastern Time" | "usnyc" => {
            return Some(String::from("-05:00"));
        }
        "EDT" => return Some(String::from("-04:00")),
        "CST" | "CT" | "America/Chicago" | "Central Standard Time" | "Central Time" => {
            return Some(String::from("-06:00"));
        }
        "CDT" => return Some(String::from("-05:00")),
        "MST" | "MT" | "America/Denver" | "Mountain Standard Time" | "Mountain Time" => {
            return Some(String::from("-07:00"));
        }
        "MDT" => return Some(String::from("-06:00")),
        "PST" | "PT" | "America/Los_Angeles" | "Los Angeles Time" | "Pacific Standard Time" | "Pacific Time" | "uslax" => {
            return Some(String::from("-08:00"));
        }
        "PDT" => return Some(String::from("-07:00")),
        "CET" | "Europe/Paris" | "Europe/Berlin" => return Some(String::from("+01:00")),
        _ => {}
    }
    normalize_numeric_tz(t, check_policy)
}

pub(crate) fn normalize_timezone_suffix(
    tz: &str,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
) -> Option<String> {
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    if t == "Z" || t == "z" {
        return Some(String::from("Z"));
    }
    if check_policy == crate::schema::ir::CalendarCheckPolicy::Lax {
        if t.eq_ignore_ascii_case("GMT") || t.eq_ignore_ascii_case("UTC") {
            return Some(String::from("+00:00"));
        }
        if let Some(r) = t
            .strip_prefix("GMT")
            .or_else(|| t.strip_prefix("UTC"))
            .or_else(|| t.strip_prefix("gmt"))
            .or_else(|| t.strip_prefix("utc"))
        {
            if r.starts_with('+') || r.starts_with('-') {
                return normalize_numeric_tz(r, check_policy);
            }
        }
    }
    normalize_numeric_tz(t, check_policy)
}

#[cfg(test)]
pub(crate) fn parse_calendar_from_text(
    s: &str,
    pattern_opt: Option<&str>,
    pad_char: Option<&str>,
    trim_kind: crate::schema::ir::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
    first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek,
) -> DFDLResult<String> {
    parse_calendar_from_text_with_opts(
        s,
        pattern_opt,
        pad_char,
        trim_kind,
        simple_type,
        check_policy,
        first_day_of_week,
        CalendarParseOpts::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_calendar_from_text_with_opts(
    s: &str,
    pattern_opt: Option<&str>,
    pad_char: Option<&str>,
    trim_kind: crate::schema::ir::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
    first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<String> {
    use alloc::string::ToString;

    let mut clean = s.trim();
    if trim_kind != crate::schema::ir::TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = match trim_kind {
                    crate::schema::ir::TextTrimKind::Head => {
                        clean.trim_start_matches(|c: char| pad.contains(c)).trim()
                    }
                    crate::schema::ir::TextTrimKind::Tail => {
                        clean.trim_end_matches(|c: char| pad.contains(c)).trim()
                    }
                    _ => clean.trim_matches(|c: char| pad.contains(c)).trim(),
                };
            }
        }
    }
    if clean.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Empty text value for {:?}", simple_type),
        ));
    }

    let type_name = match simple_type {
        DfdlSimpleType::Date => "xs:date",
        DfdlSimpleType::Time => "xs:time",
        DfdlSimpleType::DateTime => "xs:dateTime",
        _ => "calendar",
    };

    if let Some(pattern) = pattern_opt {
        if !pattern.is_empty() {
            if let Some(parsed) = parse_calendar_with_pattern_opts(
                clean,
                pattern,
                simple_type,
                check_policy,
                first_day_of_week,
                opts,
            ) {
                return Ok(parsed);
            } else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse {} from text: '{}' with pattern '{}'", type_name, clean, pattern),
                ));
            }
        }
    }

    let default_tz_norm = || -> DFDLResult<String> {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                return normalize_calendar_tz(dtz, check_policy).ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", dtz),
                    )
                });
            }
        }
        Ok(String::new())
    };

    match simple_type {
        DfdlSimpleType::Date => {
            if clean.ends_with("-00:00") || clean.ends_with("-0000") || clean.ends_with("-00") {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Timezone '-00:00' is prohibited by XML Schema: '{}'", s),
                ));
            }
            let (neg_sign, body) = if let Some(rest) = clean.strip_prefix('-') {
                ("-", rest)
            } else {
                ("", clean)
            };
            let parts: Vec<&str> = body.split('-').collect();
            let year_str = parts.first().copied().unwrap_or("");
            if let Ok(y) = year_str.parse::<u64>() {
                if y > 9999 {
                    let msg = alloc::format!(
                        "Parse Error: Tunable Limit Exceeded Error: Year {} is not within the limits of minValidYear (0) and maxValidYear (9999)",
                        y
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                }
            }
            if parts.len() < 3 || year_str.len() < 4 || year_str.parse::<u32>().is_err() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                ));
            }
            let m_str = parts.get(1).copied().unwrap_or("");
            let m_res = m_str.parse::<u32>().ok();
            let day_and_tz = body
                .get(year_str.len().saturating_add(1).saturating_add(m_str.len()).saturating_add(1)..)
                .unwrap_or("");
            let day_end = day_and_tz
                .char_indices()
                .find(|(_, c)| !c.is_ascii_digit())
                .map(|(i, _)| i)
                .unwrap_or(day_and_tz.len());
            let day_str = day_and_tz.get(..day_end).unwrap_or("");
            let tz_part = day_and_tz.get(day_end..).unwrap_or("");
            let d_res = day_str.parse::<u32>().ok();
            let (m, d) = match (m_res, d_res) {
                (Some(m), Some(d)) => (m, d),
                _ => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}' (date value not in valid range)", s),
                    ));
                }
            };
            let tz_out = if tz_part.trim().is_empty() {
                default_tz_norm()?
            } else {
                normalize_timezone_suffix(tz_part, check_policy).ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                    )
                })?
            };
            let mut y_val = year_str.parse::<i32>().unwrap_or(1970);
            if !neg_sign.is_empty() {
                y_val = y_val.saturating_neg();
            }
            let m_norm = m as usize;
            let d_norm = i64::from(d);
            let is_valid = (1..=12).contains(&m) && (1..=days_in_month(i64::from(y_val), m_norm)).contains(&d_norm);
            if !is_valid {
                if check_policy == crate::schema::ir::CalendarCheckPolicy::Lax {
                    let total_days = ymd_to_days(i64::from(y_val), m_norm, d_norm);
                    let (res_y, res_m, res_d) = days_to_ymd(total_days);
                    let y_fmt = format_iso_year(i32::try_from(res_y).unwrap_or(1970));
                    return Ok(alloc::format!("{}-{:02}-{:02}{}", y_fmt, res_m, res_d, tz_out));
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}' (date value not in valid range)", s),
                    ));
                }
            }
            Ok(alloc::format!("{}{}-{:02}-{:02}{}", neg_sign, year_str, m, d, tz_out))
        }
        DfdlSimpleType::DateTime => {
            if clean.ends_with("-00:00")
                || clean.ends_with("-0000")
                || clean.ends_with("-00")
                || clean.ends_with("GMT")
                || clean.ends_with("UTC")
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}'", s),
                ));
            }
            let (date_str, time_str) = clean.split_once('T').or_else(|| clean.split_once(' ')).ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}'", s),
                )
            })?;
            let date_only_opts = CalendarParseOpts {
                default_tz: None,
                days_in_first_week: opts.days_in_first_week,
                century_start: opts.century_start,
            };
            let date_parsed = parse_calendar_from_text_with_opts(
                date_str,
                None,
                None,
                crate::schema::ir::TextTrimKind::None,
                DfdlSimpleType::Date,
                check_policy,
                first_day_of_week,
                date_only_opts,
            )
            .map_err(|e| {
                if e.message.as_str().contains("Tunable Limit Exceeded Error") {
                    e
                } else {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' ({})", s, e),
                    )
                }
            })?;
            let (time_parsed, extra_days) = parse_implicit_time_with_rollover(time_str, s, check_policy, opts).map_err(|e| {
                DFDLError::new(
                    e.kind,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' ({})", s, e),
                )
            })?;
            let final_date = if extra_days > 0 {
                let (neg_sign, d_body) = if let Some(rest) = date_parsed.strip_prefix('-') {
                    (true, rest)
                } else {
                    (false, date_parsed.as_str())
                };
                let dp: Vec<&str> = d_body.split('-').collect();
                let dy = dp.first().and_then(|v| v.parse::<i64>().ok()).unwrap_or(1970);
                let dy = if neg_sign { dy.saturating_neg() } else { dy };
                let dm = dp.get(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                let dd = dp.get(2).and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
                let total_days = ymd_to_days(dy, dm, dd).saturating_add(i64::from(extra_days));
                let (ry, rm, rd) = days_to_ymd(total_days);
                let y_fmt = format_iso_year(i32::try_from(ry).unwrap_or(1970));
                alloc::format!("{}-{:02}-{:02}", y_fmt, rm, rd)
            } else {
                date_parsed
            };
            Ok(alloc::format!("{}T{}", final_date, time_parsed))
        }
        DfdlSimpleType::Time => {
            let (time_parsed, _) = parse_implicit_time_with_rollover(clean, s, check_policy, opts)?;
            Ok(time_parsed)
        }
        _ => Ok(clean.to_string()),
    }
}

fn parse_implicit_time_with_rollover(
    clean: &str,
    orig: &str,
    check_policy: crate::schema::ir::CalendarCheckPolicy,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<(String, u32)> {
    if (clean.ends_with("-00:00") || clean.ends_with("-0000") || clean.ends_with("-00"))
        && check_policy != crate::schema::ir::CalendarCheckPolicy::Lax
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    if !clean.contains(':') {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    let split_pos = clean
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit() && *c != ':' && *c != '.')
        .map(|(i, _)| i)
        .unwrap_or(clean.len());
    let time_no_tz = &clean[..split_pos];
    let tz_suffix = &clean[split_pos..];
    let mut norm_tz = normalize_timezone_suffix(tz_suffix, check_policy).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
        )
    })?;
    if norm_tz.is_empty() {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                norm_tz = normalize_calendar_tz(dtz, check_policy).ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", dtz),
                    )
                })?;
            }
        }
    }
    let time_parts: Vec<&str> = time_no_tz.split(':').collect();
    if time_parts.len() < 2 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    let h_res = time_parts.first().and_then(|p| p.parse::<u32>().ok());
    let m_res = time_parts.get(1).and_then(|p| p.parse::<u32>().ok());
    let (s_res, frac_str) = if time_parts.len() >= 3 {
        let sec_part = time_parts.get(2).copied().unwrap_or("0");
        if let Some((s_sec, frac)) = sec_part.split_once('.') {
            (s_sec.parse::<u32>().ok(), alloc::format!(".{}", frac))
        } else {
            (sec_part.parse::<u32>().ok(), String::new())
        }
    } else {
        (Some(0), String::new())
    };
    let (h, min, sec) = match (h_res, m_res, s_res) {
        (Some(h), Some(min), Some(sec)) => (h, min, sec),
        _ => {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
            ));
        }
    };
    if h > 23 || min > 59 || sec > 59 {
        if check_policy == crate::schema::ir::CalendarCheckPolicy::Lax {
            let extra_min = sec.checked_div(60).unwrap_or(0);
            let s_norm = sec.checked_rem(60).unwrap_or(0);
            let total_min = min.saturating_add(extra_min);
            let extra_hr = total_min.checked_div(60).unwrap_or(0);
            let m_norm = total_min.checked_rem(60).unwrap_or(0);
            let total_hr = h.saturating_add(extra_hr);
            let extra_days = total_hr.checked_div(24).unwrap_or(0);
            let h_norm = total_hr.checked_rem(24).unwrap_or(0);
            return Ok((
                alloc::format!("{:02}:{:02}:{:02}{}{}", h_norm, m_norm, s_norm, frac_str, norm_tz),
                extra_days,
            ));
        } else {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
            ));
        }
    }
    Ok((
        alloc::format!("{:02}:{:02}:{:02}{}{}", h, min, sec, frac_str, norm_tz),
        0,
    ))
}
