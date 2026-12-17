//! Calendar pattern and text parsing utilities for ISO/civil date-time types.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176), [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::DfdlSimpleType;
#[cfg(test)]
pub(crate) use crate::kernel::shared::iso_calendar::days_before_year;
pub(crate) use crate::kernel::shared::iso_calendar::{
    checked_ymd_to_days, days_in_month, days_to_ymd, is_leap_year,
    parse_xs_date_time_wall_ms, ymd_to_days,
};


use super::locale::{
    match_day_period, match_era_name, match_month_name, match_quarter_wide, match_weekday_name,
};
use super::tz::MULTI_WORD_TZ_ALIASES;
use crate::schema::semantic::{CalendarPatternToken, CompiledCalendarPattern};

#[cfg(test)]
pub(crate) fn match_day_of_week(s: &str) -> Option<(u32, usize)> {
    match_weekday_name(s, None, 3)
}

/// Contextual calendar options supplied by [`CalendarPlan`](crate::schema::semantic::CalendarPlan).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CalendarParseOpts<'a> {
    pub default_tz: Option<&'a str>,
    pub days_in_first_week: u8,
    pub century_start: u8,
    pub calendar_language: Option<&'a str>,
    pub calendar_observe_dst: bool,
    pub trim_kind: crate::schema::types::TextTrimKind,
}

impl Default for CalendarParseOpts<'_> {
    fn default() -> Self {
        Self {
            default_tz: None,
            days_in_first_week: 1,
            century_start: 53,
            calendar_language: None,
            calendar_observe_dst: true,
            trim_kind: crate::schema::types::TextTrimKind::PadChar,
        }
    }
}

#[inline]
fn first_day_to_iso(first_day_of_week: crate::schema::types::CalendarFirstDayOfWeek) -> i64 {
    match first_day_of_week {
        crate::schema::types::CalendarFirstDayOfWeek::Monday => 1,
        crate::schema::types::CalendarFirstDayOfWeek::Tuesday => 2,
        crate::schema::types::CalendarFirstDayOfWeek::Wednesday => 3,
        crate::schema::types::CalendarFirstDayOfWeek::Thursday => 4,
        crate::schema::types::CalendarFirstDayOfWeek::Friday => 5,
        crate::schema::types::CalendarFirstDayOfWeek::Saturday => 6,
        crate::schema::types::CalendarFirstDayOfWeek::Sunday => 7,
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
    check_policy: crate::schema::types::CalendarCheckPolicy,
    first_day_of_week: crate::schema::types::CalendarFirstDayOfWeek,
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
#[cfg(test)]
pub(crate) fn parse_calendar_with_pattern_opts(
    text: &str,
    pattern: &str,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::types::CalendarCheckPolicy,
    first_day_of_week: crate::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    let compiled = CompiledCalendarPattern::parse_lenient(pattern);
    parse_calendar_with_compiled_opts(
        text,
        &compiled,
        simple_type,
        check_policy,
        first_day_of_week,
        opts,
    )
}

/// Parses calendar string matching a pre-compiled ICU date/time pattern using property options.
pub(crate) fn parse_calendar_with_compiled_opts(
    mut text: &str,
    compiled: &CompiledCalendarPattern,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::types::CalendarCheckPolicy,
    first_day_of_week: crate::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    let mut year: Option<i32> = None;
    let mut ext_year: Option<i32> = None;
    let mut week_year: Option<i32> = None;
    let mut month: Option<u32> = None;
    let mut quarter: Option<u32> = None;
    let mut day: Option<u32> = None;
    let mut day_of_year: Option<u32> = None;
    let mut week_of_year: Option<u32> = None;
    let mut week_of_month: Option<u32> = None;
    let mut dow_in_month: Option<u32> = None;
    let mut target_dow: Option<u32> = None;
    let mut julian_day: Option<i64> = None;
    let mut hour: Option<u32> = None;
    let mut hour_kind: Option<char> = None;
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    let mut ms_in_day: Option<u32> = None;
    let mut frac_str = String::new();
    let mut has_frac_sec = false;
    let mut has_ampm = false;
    let mut is_pm = false;
    let mut ampm_after_hour = false;
    let mut is_bc = false;
    let mut has_era_token = false;
    let mut tz_str = String::new();
    let mut tz_raw_token: Option<&str> = None;
    let strict_no_trim = check_policy == crate::schema::types::CalendarCheckPolicy::Strict
        && opts.trim_kind == crate::schema::types::TextTrimKind::None;
    let target_locale = opts.calendar_language;

    let tokens = compiled.tokens.as_slice();
    let pattern_has_era = compiled.has_era;

    for (tok_idx, tok) in tokens.iter().enumerate() {
        let next_tok = tokens.get(tok_idx.saturating_add(1));
        let next_digit = next_tok.is_some_and(CalendarPatternToken::is_numeric_field);
        match tok {
            CalendarPatternToken::QuotedLiteral(lit) => {
                text = text.strip_prefix(lit.as_str())?;
            }
            CalendarPatternToken::LiteralChar(ch) => {
                if let Some(stripped) = text.strip_prefix(*ch) {
                    text = stripped;
                } else if ch.is_whitespace() && check_policy == crate::schema::types::CalendarCheckPolicy::Lax {
                    text = text.trim_start();
                } else {
                    return None;
                }
            }
            CalendarPatternToken::Field { ch: 'g', count } => {
                let sign_len = if text.starts_with('-') { 1usize } else { 0usize };
                let after_sign = text.get(sign_len..).unwrap_or("");
                let max_digits = if next_digit { *count } else { 10 };
                let digit_len = after_sign
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if digit_len == 0 {
                    return None;
                }
                let (part, rest) = text.split_at_checked(sign_len.saturating_add(digit_len))?;
                let jd: i64 = part.parse().ok()?;
                julian_day = Some(jd);
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: p_ch @ ('w' | 'W' | 'F'),
                count,
            } => {
                let max_digits = if next_digit {
                    *count
                } else if *count <= 2 {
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
                match *p_ch {
                    'w' => week_of_year = Some(val),
                    'W' => week_of_month = Some(val),
                    'F' => dow_in_month = Some(val),
                    _ => {}
                }
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: 'e' | 'c',
                count,
            } => {
                if *count >= 3 {
                    let (dow, dow_len) = match_weekday_name(text, target_locale, *count)?;
                    target_dow = Some(dow);
                    let (_, rest) = text.split_at_checked(dow_len)?;
                    text = rest;
                } else {
                    let max_digits = if next_digit { *count } else { 2 };
                    let num_len = text.chars().take(max_digits).take_while(|c| c.is_ascii_digit()).count();
                    if num_len == 0 {
                        return None;
                    }
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let dow_raw = part.parse::<u32>().ok()?;
                    if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                        && !(1..=7).contains(&dow_raw)
                    {
                        return None;
                    }
                    let fdow_iso = first_day_to_iso(first_day_of_week);
                    let mapped = fdow_iso
                        .saturating_sub(1)
                        .saturating_add(i64::from(dow_raw))
                        .saturating_sub(1)
                        .rem_euclid(7)
                        .saturating_add(1);
                    target_dow = Some(mapped as u32);
                    text = rest;
                }
            }
            CalendarPatternToken::Field {
                ch: y_char @ ('y' | 'Y' | 'u' | 'r'),
                count,
            } => {
                let allow_neg_y = !pattern_has_era && *count != 2 && text.starts_with('-');
                let sign_len = if (*y_char == 'u' && (text.starts_with('-') || text.starts_with('+')))
                    || allow_neg_y
                {
                    1usize
                } else {
                    0usize
                };
                let after_sign = text.get(sign_len..).unwrap_or("");
                let digit_len = if *y_char != 'u' && *count == 2 {
                    2
                } else if next_digit {
                    *count
                } else {
                    after_sign.chars().take_while(|c| c.is_ascii_digit()).count()
                };
                if digit_len == 0
                    || !after_sign
                        .get(..digit_len)
                        .is_some_and(|d| d.len() == digit_len && d.bytes().all(|b| b.is_ascii_digit()))
                {
                    return None;
                }
                let num_len = sign_len.saturating_add(digit_len);
                let (part, rest) = text.split_at_checked(num_len)?;
                let y_val: i32 = part.parse().ok()?;
                text = rest;
                let resolved_y = if *y_char != 'u' && *count == 2 {
                    let cs = i32::from(opts.century_start);
                    if cs == 0 || y_val < cs {
                        2000i32.saturating_add(y_val)
                    } else {
                        1900i32.saturating_add(y_val)
                    }
                } else {
                    y_val
                };
                if *y_char == 'Y' {
                    week_year = Some(resolved_y);
                } else if *y_char == 'u' {
                    ext_year = Some(resolved_y);
                } else {
                    year = Some(resolved_y);
                }
            }
            CalendarPatternToken::Field { ch: 'D', count } => {
                let max_digits = if next_digit { *count } else { (*count).max(3) };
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
                if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                    && !(1..=366).contains(&doy)
                {
                    return None;
                }
                day_of_year = Some(doy);
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: 'Q' | 'q',
                count,
            } => {
                if *count >= 4 {
                    let (q_val, q_len) = match_quarter_wide(text)?;
                    quarter = Some(q_val);
                    text = text.get(q_len..).unwrap_or("");
                } else if *count == 3 {
                    let q_tok = text.get(..2)?;
                    let q_bytes = q_tok.as_bytes();
                    let q_first = q_bytes.first().copied()?;
                    let q_second = q_bytes.get(1).copied()?;
                    let valid_q = if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
                        q_first == b'Q'
                    } else {
                        q_first == b'Q' || q_first == b'q'
                    };
                    if !valid_q || !(b'1'..=b'4').contains(&q_second) {
                        return None;
                    }
                    quarter = Some(u32::from(q_second.saturating_sub(b'0')));
                    text = text.get(2..).unwrap_or("");
                } else {
                    let max_digits = if next_digit { *count } else { (*count).max(2) };
                    let num_len = text
                        .chars()
                        .take(max_digits)
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    if num_len == 0 {
                        return None;
                    }
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let q_val: u32 = part.parse().ok()?;
                    quarter = Some(q_val);
                    text = rest;
                }
            }
            CalendarPatternToken::Field {
                ch: 'M' | 'L',
                count,
            } => {
                if *count >= 3 {
                    let (m_val, m_len) = match_month_name(text, target_locale, *count)?;
                    month = Some(m_val as u32);
                    let (_, rest) = text.split_at_checked(m_len)?;
                    text = rest;
                } else {
                    let max_digits = if next_digit { *count } else { (*count).max(2) };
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
            }
            CalendarPatternToken::Field { ch: 'd', count } => {
                let max_digits = if next_digit { *count } else { (*count).max(2) };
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
            }
            CalendarPatternToken::Field { ch: 'E', count } => {
                let (dow, dow_len) = match_weekday_name(text, target_locale, *count)?;
                target_dow = Some(dow);
                let (_, rest) = text.split_at_checked(dow_len)?;
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: hour_char @ ('H' | 'h' | 'K' | 'k'),
                count,
            } => {
                let max_digits = if next_digit { *count } else { (*count).max(2) };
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
                hour_kind = Some(*hour_char);
                ampm_after_hour = false;
                match *hour_char {
                    'H' => {
                        if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && h_val > 23 {
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    'k' => {
                        if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && !(0..=24).contains(&h_val) {
                            return None;
                        }
                        hour = Some(if h_val == 24 { 0 } else { h_val });
                    }
                    'K' => {
                        if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && h_val > 11 {
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    'h' => {
                        if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && !(1..=12).contains(&h_val) {
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    _ => {}
                }
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'm', count } => {
                let max_digits = if next_digit { *count } else { (*count).max(2) };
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
            }
            CalendarPatternToken::Field { ch: 's', count } => {
                let max_digits = if next_digit { *count } else { (*count).max(2) };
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
            }
            CalendarPatternToken::Field { ch: 'a', .. } => {
                has_ampm = true;
                ampm_after_hour = hour.is_some();
                let (dp_len, pm) = match_day_period(text, target_locale)?;
                is_pm = pm;
                text = text.get(dp_len..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch: 'G', count } => {
                let (len, era_bc) = match_era_name(text, target_locale, *count)?;
                has_era_token = true;
                is_bc = era_bc;
                text = text.get(len..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch: 'A', count } => {
                let max_digits = if next_digit { (*count).min(8) } else { 8 };
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if num_len == 0 {
                    return None;
                }
                let (part, rest) = text.split_at_checked(num_len)?;
                let a_val: u32 = part.parse().ok()?;
                ms_in_day = Some(a_val);
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'S', count } => {
                let max_frac_digits = if next_digit { (*count).min(9) } else { 9 };
                // Consume fractional second digits (up to 9) using ICU4J millisecond formatting (`ms + "000"`).
                let frac_digits = text
                    .chars()
                    .take(max_frac_digits)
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
                    has_frac_sec = true;
                    if ms_buf != "000" {
                        frac_str = alloc::format!(".{}000", ms_buf);
                    }
                    text = rest;
                } else {
                    return None;
                }
            }
            CalendarPatternToken::Field {
                ch: tz_ch @ ('z' | 'Z' | 'v' | 'V' | 'X' | 'x' | 'O'),
                count: tz_count,
            } => {
                let (norm_tz, consumed) = consume_calendar_tz_prefix(
                    text,
                    next_tok.is_none(),
                    check_policy,
                    *tz_ch,
                    *tz_count,
                    !strict_no_trim,
                )?;
                tz_raw_token = text.get(..consumed).map(str::trim);
                tz_str = norm_tz;
                text = text.get(consumed..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch, count } => {
                for _ in 0..*count {
                    if let Some(stripped) = text.strip_prefix(*ch) {
                        text = stripped;
                    } else if ch.is_whitespace()
                        && check_policy == crate::schema::types::CalendarCheckPolicy::Lax
                    {
                        text = text.trim_start();
                    } else {
                        return None;
                    }
                }
            }
        }
    }

    let parsed_year_explicit = year.is_some() || ext_year.is_some();
    if has_era_token
        && check_policy == crate::schema::types::CalendarCheckPolicy::Strict
        && (year.is_some_and(|yv| yv <= 0) || week_year.is_some_and(|wy| wy <= 0))
    {
        return None;
    }
    let era_year = match year {
        Some(yv) if is_bc => Some(1i32.checked_sub(yv)?),
        other => other,
    };
    week_year = match week_year {
        Some(wy) if is_bc => Some(1i32.checked_sub(wy)?),
        other => other,
    };
    if let Some(uv) = ext_year {
        if has_era_token
            && check_policy == crate::schema::types::CalendarCheckPolicy::Strict
            && ((is_bc && uv > 0) || (!is_bc && uv <= 0))
        {
            return None;
        }
        if let Some(ey) = era_year {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && ey != uv {
                return None;
            }
        }
    }
    // Proleptic ISO 8601 year numbering: 1 BC -> 0000, 2013 BC -> -2012 (ext_year 'u' is already proleptic).
    let mut y = ext_year.or(era_year).or(week_year).unwrap_or(1970);

    if let Some(q) = quarter {
        if !(1..=4).contains(&q) {
            return None;
        }
        if let Some(pm) = month {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && (1..=12).contains(&pm)
                && pm.saturating_sub(1).checked_div(3).unwrap_or(0).saturating_add(1) != q
            {
                return None;
            }
        }
    }

    if let Some(jd) = julian_day {
        const ICU_JULIAN_DAY_OFFSET: i64 = 1_721_426;
        let jd_days = jd.checked_sub(ICU_JULIAN_DAY_OFFSET)?;
        let (jy, jm, jday) = days_to_ymd(jd_days);
        let jy_i32 = i32::try_from(jy).ok()?;
        if parsed_year_explicit {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && y != jy_i32 {
                return None;
            }
        } else {
            y = jy_i32;
        }
        if let Some(pm) = month {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && pm != jm as u32 {
                return None;
            }
        } else {
            month = Some(jm as u32);
        }
        if let Some(pd) = day {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && pd != jday as u32 {
                return None;
            }
        } else {
            day = Some(jday as u32);
        }
    }

    let fdow_iso = first_day_to_iso(first_day_of_week);
    let tdow_iso = i64::from(target_dow.unwrap_or(fdow_iso as u32));
    let days_first_wk = i64::from(opts.days_in_first_week.clamp(1, 7));

    if let (Some(pd), Some(doy)) = (day, day_of_year) {
        if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
            let max_doy = if is_leap_year(i64::from(y)) { 366 } else { 365 };
            if !(1..=max_doy).contains(&doy) {
                return None;
            }
            let m_chk = month.unwrap_or(1);
            if !(1..=12).contains(&m_chk)
                || !(1..=days_in_month(i64::from(y), m_chk as usize)).contains(&i64::from(pd))
            {
                return None;
            }
            let md_days = checked_ymd_to_days(i64::from(y), m_chk as usize, i64::from(pd))?;
            let jan1_days = checked_ymd_to_days(i64::from(y), 1, 1)?;
            let actual_doy = md_days.saturating_sub(jan1_days).saturating_add(1);
            if actual_doy != i64::from(doy) {
                return None;
            }
        }
    }

    let had_explicit_day = day.is_some();
    let mut derived_from_wom_prev_month = false;
    if day.is_none() {
        if let Some(doy) = day_of_year {
            let max_doy = if is_leap_year(i64::from(y)) { 366 } else { 365 };
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && !(1..=max_doy).contains(&doy)
            {
                return None;
            }
            let total_days = checked_ymd_to_days(i64::from(y), 1, i64::from(doy))?;
            let (dy, dm, dd) = days_to_ymd(total_days);
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
                if let Some(pm) = month {
                    if pm != dm as u32 {
                        return None;
                    }
                }
            }
            y = i32::try_from(dy).ok()?;
            month = Some(dm as u32);
            day = Some(dd as u32);
        } else if let Some(wk) = week_of_year {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && !(1..=53).contains(&wk)
            {
                return None;
            }
            let anchor_y = week_year.unwrap_or(y);
            let jan1 = checked_ymd_to_days(i64::from(anchor_y), 1, 1)?;
            let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
            let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                jan1.checked_sub(offset)?
            } else {
                jan1.checked_sub(offset)?.checked_add(7)?
            };
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && wk == 53 {
                let next_jan1 = checked_ymd_to_days(i64::from(anchor_y).saturating_add(1), 1, 1)?;
                let next_dow = next_jan1.rem_euclid(7).saturating_add(1);
                let next_off = next_dow.saturating_sub(fdow_iso).rem_euclid(7);
                let next_w1_start = if 7i64.saturating_sub(next_off) >= days_first_wk {
                    next_jan1.checked_sub(next_off)?
                } else {
                    next_jan1.checked_sub(next_off)?.checked_add(7)?
                };
                if week1_start.checked_add(52 * 7)? >= next_w1_start {
                    return None;
                }
            }
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
                if week_year.is_some() && parsed_year_explicit && i64::from(y) != wy {
                    return None;
                }
                if let Some(pm) = month {
                    if pm != wm as u32 {
                        return None;
                    }
                }
            }
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(wk) = week_of_month {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && wk > 6 {
                return None;
            }
            let m_val = month
                .or_else(|| quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1)))
                .unwrap_or(1) as usize;
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                m1.checked_sub(offset)?
            } else {
                m1.checked_sub(offset)?.checked_add(7)?
            };
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && wk == 0
                && week1_start <= m1
            {
                return None;
            }
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && wm != m_val {
                if target_dow.is_some() || wk != 1 {
                    return None;
                }
                derived_from_wom_prev_month = true;
            }
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(ordinal) = dow_in_month {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && !(1..=5).contains(&ordinal)
            {
                return None;
            }
            let m_val = month
                .or_else(|| quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1)))
                .unwrap_or(1) as usize;
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let first_match = 1i64.saturating_add(tdow_iso.saturating_sub(m1_dow).rem_euclid(7));
            let day_num = first_match.saturating_add(i64::from(ordinal).saturating_sub(1).saturating_mul(7));
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && day_num > days_in_month(i64::from(y), m_val)
            {
                return None;
            }
            let target_days = checked_ymd_to_days(i64::from(y), m_val, day_num)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
                if let Some(pm) = month {
                    if pm != wm as u32 {
                        return None;
                    }
                }
            }
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(tdow) = target_dow {
            let m_val = month
                .or_else(|| quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1)))
                .unwrap_or(1);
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

    // Defer quarter validation/synthesis until after g/D/w have resolved `month`.
    if let Some(q) = quarter {
        if let Some(rm) = month {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && (1..=12).contains(&rm)
                && rm.saturating_sub(1).checked_div(3).unwrap_or(0).saturating_add(1) != q
            {
                return None;
            }
        } else {
            month = Some(q.saturating_sub(1).saturating_mul(3).saturating_add(1));
        }
    }

    if strict_no_trim {
        if !text.is_empty() {
            return None;
        }
    } else if !text.trim().is_empty() {
        return None;
    }

    // Resolve 12-hour AM/PM fields before cross-checking against milliseconds-in-day ('A').
    if let Some(mut hh) = hour {
        if has_ampm {
            match hour_kind {
                Some('H') => {
                    // ICU4J resolution when AM/PM field 'a' follows 24-hour 'H'
                    if ampm_after_hour {
                        hh = if is_pm { 12 } else { 0 };
                    }
                }
                Some('K') => {
                    if is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                Some('h') => {
                    if hh == 12 {
                        hh = 0;
                    }
                    if is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                _ => {
                    if is_pm && hh < 12 {
                        hh = hh.saturating_add(12);
                    }
                }
            }
        } else if hour_kind == Some('h') && hh == 12 {
            // Without explicit AM/PM, ICU 'hh' defaults to AM (12 -> 0)
            hh = 0;
        }
        hour = Some(hh);
    }

    if let Some(a_ms) = ms_in_day {
        if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && a_ms >= 86_400_000 {
            return None;
        }
        let ah = a_ms.checked_div(3_600_000).unwrap_or(0);
        let rem_h = a_ms.checked_rem(3_600_000).unwrap_or(0);
        let amin = rem_h.checked_div(60_000).unwrap_or(0);
        let rem_m = rem_h.checked_rem(60_000).unwrap_or(0);
        let asec = rem_m.checked_div(1_000).unwrap_or(0);
        let ams = rem_m.checked_rem(1_000).unwrap_or(0);
        if hour.is_none() {
            if has_ampm
                && check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && (ah >= 12) != is_pm
            {
                return None;
            }
            hour = Some(ah);
        } else if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && hour != Some(ah) {
            return None;
        }
        if minute.is_none() {
            minute = Some(amin);
        } else if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && minute != Some(amin) {
            return None;
        }
        if second.is_none() {
            second = Some(asec);
        } else if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && second != Some(asec) {
            return None;
        }
        if !has_frac_sec {
            if ams > 0 {
                frac_str = alloc::format!(".{:03}000", ams);
            }
        } else if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
            let f_ms = if frac_str.is_empty() {
                0
            } else {
                frac_str
                    .trim_start_matches('.')
                    .get(..3)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0)
            };
            if f_ms != ams {
                return None;
            }
        }
    }

    let m = month.unwrap_or(1);
    let d = day.unwrap_or(1);

    let h = match hour {
        Some(hh) => hh,
        None => {
            if has_ampm && is_pm {
                12
            } else {
                0
            }
        }
    };
    let min = minute.unwrap_or(0);
    let sec = second.unwrap_or(0);

    let (res_y, res_m, res_d, res_h, res_min, res_sec) = if check_policy == crate::schema::types::CalendarCheckPolicy::Lax {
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
        if let Some(tdow) = target_dow {
            let actual_days = checked_ymd_to_days(i64::from(y), m as usize, i64::from(d))?;
            let actual_dow = actual_days.rem_euclid(7).saturating_add(1) as u32;
            if actual_dow != tdow {
                return None;
            }
        }
        if h > 23 || min > 59 || sec > 59 {
            return None;
        }
        (y, m, d, h, min, sec)
    };

    if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
        let week1_start = |yr: i64| -> Option<i64> {
            let jan1 = checked_ymd_to_days(yr, 1, 1)?;
            let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
            let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            if 7i64.saturating_sub(offset) >= days_first_wk {
                jan1.checked_sub(offset)
            } else {
                jan1.checked_sub(offset)?.checked_add(7)
            }
        };
        let res_days = checked_ymd_to_days(i64::from(res_y), res_m as usize, i64::from(res_d))?;
        let w1_curr = week1_start(i64::from(res_y))?;
        let w1_next = week1_start(i64::from(res_y).saturating_add(1))?;
        let (actual_wy, actual_woy) = if res_days >= w1_next {
            (i64::from(res_y).saturating_add(1), res_days.saturating_sub(w1_next).div_euclid(7).saturating_add(1))
        } else if res_days < w1_curr {
            let w1_prev = week1_start(i64::from(res_y).saturating_sub(1))?;
            (i64::from(res_y).saturating_sub(1), res_days.saturating_sub(w1_prev).div_euclid(7).saturating_add(1))
        } else {
            (i64::from(res_y), res_days.saturating_sub(w1_curr).div_euclid(7).saturating_add(1))
        };
        if let Some(wy_parsed) = week_year {
            if i64::from(wy_parsed) != actual_wy {
                return None;
            }
        }
        if let Some(wk) = week_of_year {
            if !(1..=53).contains(&wk) || i64::from(wk) != actual_woy {
                return None;
            }
        }
        if let Some(wom) = week_of_month {
            if !derived_from_wom_prev_month {
                let m1 = checked_ymd_to_days(i64::from(res_y), res_m as usize, 1)?;
                let m1_dow = m1.rem_euclid(7).saturating_add(1);
                let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
                let mw1 = if 7i64.saturating_sub(offset) >= days_first_wk {
                    m1.checked_sub(offset)?
                } else {
                    m1.checked_sub(offset)?.checked_add(7)?
                };
                let actual_wom = if res_days < mw1 {
                    0
                } else {
                    res_days.saturating_sub(mw1).div_euclid(7).saturating_add(1)
                };
                if i64::from(wom) != actual_wom {
                    return None;
                }
            }
        }
        if let Some(ord) = dow_in_month {
            let actual_ord = i64::from(res_d).saturating_sub(1).div_euclid(7).saturating_add(1);
            if i64::from(ord) != actual_ord {
                return None;
            }
        }
        let _ = had_explicit_day;
    }

    // Dateless xs:time uses modern reference year 2020 with DST disabled so winter standard time applies.
    let (tz_y, tz_m, tz_d, tz_h, tz_min, tz_sec, tz_obs_dst, tz_reject_gap) = match simple_type {
        DfdlSimpleType::DateTime => (
            i64::from(res_y),
            res_m as usize,
            i64::from(res_d),
            res_h,
            res_min,
            res_sec,
            opts.calendar_observe_dst,
            check_policy == crate::schema::types::CalendarCheckPolicy::Strict,
        ),
        DfdlSimpleType::Date => (
            i64::from(res_y),
            res_m as usize,
            i64::from(res_d),
            12,
            0,
            0,
            opts.calendar_observe_dst,
            false,
        ),
        _ => (2020, 1, 1, 12, 0, 0, false, false),
    };

    if tz_str.is_empty() {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                tz_str = normalize_calendar_tz_for_date_at_hms(
                    dtz,
                    tz_y,
                    tz_m,
                    tz_d,
                    tz_h,
                    tz_min,
                    tz_sec,
                    tz_obs_dst,
                    tz_reject_gap,
                    check_policy,
                )?;
            }
        }
    } else if let Some(raw_tok) = tz_raw_token {
        tz_str = normalize_calendar_tz_for_date_at_hms(
            raw_tok,
            tz_y,
            tz_m,
            tz_d,
            tz_h,
            tz_min,
            tz_sec,
            tz_obs_dst,
            tz_reject_gap,
            check_policy,
        )?;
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
    check_policy: crate::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    if t == "-00:00" || t == "-0000" || t == "-00" {
        return if check_policy == crate::schema::types::CalendarCheckPolicy::Lax {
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
            if !p0.is_empty()
                && p0.bytes().all(|b| b.is_ascii_digit())
                && p1.len() == 2
                && p1.bytes().all(|b| b.is_ascii_digit())
            {
                if let (Ok(h), Ok(m)) = (p0.parse::<u32>(), p1.parse::<u32>()) {
                    if p0.len() <= 2 && ((h < 14 && m <= 59) || (h == 14 && m == 0)) {
                        return Some(alloc::format!("{}{:02}:{:02}", sign, h, m));
                    }
                }
            }
        }
    } else if parts.len() == 1 && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        if rest.len() == 1 || rest.len() == 2 {
            if let Ok(h) = rest.parse::<u32>() {
                if h <= 14 {
                    return Some(alloc::format!("{}{:02}:00", sign, h));
                }
            }
        } else if rest.len() == 4 {
            if let (Some(h_str), Some(m_str)) = (rest.get(..2), rest.get(2..)) {
                if let (Ok(h), Ok(m)) = (h_str.parse::<u32>(), m_str.parse::<u32>()) {
                    if (h < 14 && m <= 59) || (h == 14 && m == 0) {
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
    check_policy: crate::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date(tz, 2020, 1, 1, false, check_policy)
}

/// Normalizes a calendar time zone at civil date/time `(year, month, day, hour, minute, second)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn normalize_calendar_tz_for_date_at_hms(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    minute: u32,
    second: u32,
    observe_dst: bool,
    reject_gap: bool,
    check_policy: crate::schema::types::CalendarCheckPolicy,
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
        // Fall through to IANA TZDB lookup so valid names like "GMT0" resolve cleanly.
    }
    if t.starts_with('+') || t.starts_with('-') {
        return normalize_numeric_tz(t, check_policy);
    }
    if let Some(mins) = super::tz::effective_tz_offset_minutes_at_hms(
        t,
        year,
        month,
        day,
        hour,
        minute,
        second,
        observe_dst,
        reject_gap,
    ) {
        let sign = if mins < 0 { '-' } else { '+' };
        let abs_m = mins.unsigned_abs();
        return Some(alloc::format!("{}{:02}:{:02}", sign, abs_m / 60, abs_m % 60));
    }
    None
}

/// Normalizes a calendar time zone at civil date `(year, month, day)` and `hour`.
pub(crate) fn normalize_calendar_tz_for_date_at(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    observe_dst: bool,
    check_policy: crate::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date_at_hms(
        tz,
        year,
        month,
        day,
        hour,
        0,
        0,
        observe_dst,
        false,
        check_policy,
    )
}

pub(crate) fn normalize_calendar_tz_for_date(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    observe_dst: bool,
    check_policy: crate::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date_at(tz, year, month, day, 12, observe_dst, check_policy)
}

fn is_strict_gmt_utc_offset(t: &str, require_long_hhmm: bool) -> bool {
    let Some(rest) = t.strip_prefix("GMT").or_else(|| t.strip_prefix("UTC")) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(num) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) else {
        return false;
    };
    if require_long_hhmm {
        return num.len() == 5
            && num.as_bytes().get(2) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit());
    }
    ((1..=2).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()))
        || (num.len() == 4
            && num.as_bytes().get(1) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 1 || b.is_ascii_digit()))
        || (num.len() == 5
            && num.as_bytes().get(2) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit()))
}

fn is_valid_strict_tz_token(cand: &str, tz_ch: char, tz_count: usize) -> bool {
    let t = cand.trim();
    match tz_ch {
        'X' | 'x' => {
            if t == "Z" {
                return tz_ch == 'X';
            }
            if t == "z" {
                return false;
            }
            let Some(rest) = t.strip_prefix('+').or_else(|| t.strip_prefix('-')) else {
                return false;
            };
            if tz_count == 1 {
                !rest.contains(':')
                    && (rest.len() == 2 || rest.len() == 4)
                    && rest.bytes().all(|b| b.is_ascii_digit())
            } else if tz_count == 2 || tz_count == 4 {
                rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit())
            } else {
                rest.len() == 5
                    && rest.as_bytes().get(2) == Some(&b':')
                    && rest
                        .bytes()
                        .enumerate()
                        .all(|(i, b)| i == 2 || b.is_ascii_digit())
            }
        }
        'O' => is_strict_gmt_utc_offset(t, tz_count >= 4),
        'Z' => {
            if tz_count < 4 {
                let is_rfc822 = (t.starts_with('+') || t.starts_with('-'))
                    && t.len() == 5
                    && t.get(1..).is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit()));
                is_rfc822 || is_strict_gmt_utc_offset(t, false)
            } else if tz_count == 4 {
                is_strict_gmt_utc_offset(t, true)
            } else {
                t == "Z"
                    || ((t.starts_with('+') || t.starts_with('-'))
                        && t.len() == 6
                        && t.as_bytes().get(3) == Some(&b':')
                        && t.get(1..)
                            .is_some_and(|r| r.bytes().enumerate().all(|(i, b)| i == 2 || b.is_ascii_digit())))
            }
        }
        'z' | 'v' => {
            !t.is_empty()
                && !t.starts_with(['+', '-'])
                && t != "Z"
                && t != "z"
                && !t.contains('/')
        }
        'V' => {
            if t.is_empty() || t.starts_with(['+', '-']) || t == "Z" || t == "z" {
                false
            } else if tz_count == 2 {
                t.contains('/') || t == "UTC" || t == "GMT"
            } else {
                true
            }
        }
        _ => true,
    }
}

/// Returns candidate lengths (in bytes from `+`/`-`, including sign) for bounded timezone offsets.
fn candidate_tz_offset_lens(tz_ch: char, tz_count: usize, strict: bool) -> &'static [usize] {
    match tz_ch {
        'X' | 'x' => {
            if strict {
                if tz_count == 3 || tz_count >= 5 {
                    &[6]
                } else if tz_count == 2 || tz_count == 4 {
                    &[5]
                } else {
                    &[5, 3]
                }
            } else if tz_count == 1 {
                &[5, 3, 6, 2]
            } else if tz_count == 2 || tz_count == 4 {
                &[5, 6, 3, 2]
            } else {
                &[6, 5, 3, 2]
            }
        }
        'Z' => {
            if strict {
                if tz_count < 4 {
                    &[5]
                } else {
                    &[6]
                }
            } else {
                &[6, 5, 3, 2]
            }
        }
        _ => &[6, 5, 3, 2],
    }
}

fn is_valid_offset_shape(cand: &str) -> bool {
    let Some(rest) = cand.strip_prefix('+').or_else(|| cand.strip_prefix('-')) else {
        return false;
    };
    match rest.as_bytes() {
        [d0] => d0.is_ascii_digit(),
        [d0, d1] => d0.is_ascii_digit() && d1.is_ascii_digit(),
        [d0, b':', d1, d2] => d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit(),
        [d0, d1, d2, d3] => {
            d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit() && d3.is_ascii_digit()
        }
        [d0, d1, b':', d2, d3] => {
            d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit() && d3.is_ascii_digit()
        }
        _ => false,
    }
}

/// Consumes a timezone prefix token from `text`, allowing remaining pattern tokens to follow `z`/`Z`.
fn consume_calendar_tz_prefix(
    text: &str,
    at_pat_end: bool,
    check_policy: crate::schema::types::CalendarCheckPolicy,
    tz_ch: char,
    tz_count: usize,
    allow_ws: bool,
) -> Option<(String, usize)> {
    let strict = check_policy == crate::schema::types::CalendarCheckPolicy::Strict;
    let lead_ws = if allow_ws {
        text.len().saturating_sub(text.trim_start().len())
    } else {
        0
    };
    let s = text.get(lead_ws..).unwrap_or("");
    if s.is_empty() || (!allow_ws && s.chars().next().is_some_and(char::is_whitespace)) {
        return None;
    }
    if tz_ch == 'x' && (s.starts_with('Z') || s.starts_with('z')) {
        return None;
    }
    if at_pat_end {
        let candidate = if allow_ws { s.trim() } else { s };
        if !allow_ws && candidate != candidate.trim() {
            return None;
        }
        if strict && !is_valid_strict_tz_token(candidate, tz_ch, tz_count) {
            return None;
        }
        let norm = normalize_calendar_tz(candidate, check_policy)?;
        return Some((norm, text.len()));
    }
    // Check explicit numeric offset (`+05:30`, `-0500`, `+5`), `Z`, or `GMT±...` / `UTC±...` prefix lengths.
    if s.starts_with('Z') || s.starts_with('z') {
        let next_alpha = s.as_bytes().get(1).is_some_and(u8::is_ascii_alphanumeric);
        if !next_alpha {
            let z_slice = s.get(..1).unwrap_or("Z");
            if strict && !is_valid_strict_tz_token(z_slice, tz_ch, tz_count) {
                return None;
            }
            let norm = normalize_calendar_tz(z_slice, check_policy)?;
            return Some((norm, lead_ws.saturating_add(1)));
        }
    }
    for pfx in ["GMT", "UTC", "gmt", "utc"] {
        if let Some(after) = s.strip_prefix(pfx) {
            if after.starts_with('+') || after.starts_with('-') {
                for &off_len in &[6usize, 5, 3, 2] {
                    if let Some(off_cand) = after.get(..off_len) {
                        if is_valid_offset_shape(off_cand) {
                            let cand_len = pfx.len().saturating_add(off_len);
                            if let Some(cand) = s.get(..cand_len) {
                                if (!strict || is_valid_strict_tz_token(cand, tz_ch, tz_count))
                                    && normalize_calendar_tz(cand, check_policy).is_some()
                                {
                                    let norm = normalize_calendar_tz(cand, check_policy)?;
                                    return Some((norm, lead_ws.saturating_add(cand_len)));
                                }
                            }
                        }
                    }
                }
            }
            if !strict || is_valid_strict_tz_token(pfx, tz_ch, tz_count) {
                let norm = normalize_calendar_tz(pfx, check_policy)?;
                return Some((norm, lead_ws.saturating_add(pfx.len())));
            }
            return None;
        }
    }
    if s.starts_with('+') || s.starts_with('-') {
        for &off_len in candidate_tz_offset_lens(tz_ch, tz_count, strict) {
            if let Some(cand) = s.get(..off_len) {
                if is_valid_offset_shape(cand)
                    && (!strict || is_valid_strict_tz_token(cand, tz_ch, tz_count))
                {
                    if let Some(norm) = normalize_calendar_tz(cand, check_policy) {
                        return Some((norm, lead_ws.saturating_add(off_len)));
                    }
                }
            }
        }
    }
    for &mw in MULTI_WORD_TZ_ALIASES {
        if let Some(after) = s.strip_prefix(mw) {
            if after.is_empty()
                || after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | ';' | '.' | '-' | ':'))
            {
                if strict && !is_valid_strict_tz_token(mw, tz_ch, tz_count) {
                    return None;
                }
                let norm = normalize_calendar_tz(mw, check_policy)?;
                return Some((norm, lead_ws.saturating_add(mw.len())));
            }
        }
    }
    // Scan single timezone identifier token ending at whitespace or literal punctuation.
    let end = s
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(*c, ',' | ';'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let cand = s.get(..end).unwrap_or("");
    if strict && !is_valid_strict_tz_token(cand, tz_ch, tz_count) {
        return None;
    }
    let norm = normalize_calendar_tz(cand, check_policy)?;
    Some((norm, lead_ws.saturating_add(end)))
}

pub(crate) fn normalize_timezone_suffix(
    tz: &str,
    check_policy: crate::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
        if tz.starts_with(char::is_whitespace) {
            return None;
        }
        if t == "Z" {
            return Some(String::from("Z"));
        }
        // Strict XML Schema timezone requires exact `±HH:MM` (no `z`, `±HH`, `±HHMM`, or `-00:00`).
        let rest = t.strip_prefix('+').or_else(|| t.strip_prefix('-'))?;
        if rest.len() == 5
            && rest.as_bytes().get(2) == Some(&b':')
            && rest.get(..2).is_some_and(|h| h.bytes().all(|b| b.is_ascii_digit()))
            && rest.get(3..).is_some_and(|m| m.bytes().all(|b| b.is_ascii_digit()))
        {
            return normalize_numeric_tz(t, check_policy);
        }
        return None;
    }
    if t == "Z" || t == "z" {
        return Some(String::from("Z"));
    }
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
        return None;
    }
    normalize_numeric_tz(t, check_policy)
}

#[cfg(test)]
pub(crate) fn parse_calendar_from_text(
    s: &str,
    pattern_opt: Option<&str>,
    pad_char: Option<&str>,
    trim_kind: crate::schema::types::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::types::CalendarCheckPolicy,
    first_day_of_week: crate::schema::types::CalendarFirstDayOfWeek,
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
    trim_kind: crate::schema::types::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::types::CalendarCheckPolicy,
    first_day_of_week: crate::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<String> {
    parse_calendar_from_text_with_compiled_opts(
        s,
        pattern_opt,
        None,
        pad_char,
        trim_kind,
        simple_type,
        check_policy,
        first_day_of_week,
        opts,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_calendar_from_text_with_compiled_opts(
    s: &str,
    pattern_opt: Option<&str>,
    compiled_pattern_opt: Option<&CompiledCalendarPattern>,
    pad_char: Option<&str>,
    trim_kind: crate::schema::types::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: crate::schema::types::CalendarCheckPolicy,
    first_day_of_week: crate::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<String> {
    use alloc::string::ToString;

    let mut opts = opts;
    opts.trim_kind = trim_kind;
    let strict_no_trim = trim_kind == crate::schema::types::TextTrimKind::None
        && check_policy == crate::schema::types::CalendarCheckPolicy::Strict;
    let compiled_cow = match (pattern_opt.filter(|p| !p.is_empty()), compiled_pattern_opt) {
        (Some(pat), Some(c)) if c.raw == pat => {
            c.validate_for_type(simple_type)?;
            Some(alloc::borrow::Cow::Borrowed(c))
        }
        (Some(pat), _) => Some(alloc::borrow::Cow::Owned(CompiledCalendarPattern::compile(
            pat,
            Some(simple_type),
        )?)),
        (None, _) => None,
    };
    let starts_with_ws_lit = compiled_cow
        .as_deref()
        .is_some_and(|c| c.starts_with_literal_whitespace);
    let mut clean = s;
    if trim_kind != crate::schema::types::TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = match trim_kind {
                    crate::schema::types::TextTrimKind::Head => {
                        clean.trim_start_matches(|c: char| pad.contains(c))
                    }
                    crate::schema::types::TextTrimKind::Tail => {
                        clean.trim_end_matches(|c: char| pad.contains(c))
                    }
                    _ => clean.trim_matches(|c: char| pad.contains(c)),
                };
            }
        }
    }
    if check_policy == crate::schema::types::CalendarCheckPolicy::Lax
        && !(trim_kind == crate::schema::types::TextTrimKind::None && starts_with_ws_lit)
    {
        clean = clean.trim();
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

    if let Some(dtz) = opts.default_tz {
        super::iso::validate_calendar_time_zone(dtz)?;
        if normalize_calendar_tz_for_date(dtz, 2020, 1, 1, false, check_policy).is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", dtz),
            ));
        }
    }

    if let Some(compiled) = compiled_cow.as_deref() {
        if let Some(parsed) = parse_calendar_with_compiled_opts(
            clean,
            compiled,
            simple_type,
            check_policy,
            first_day_of_week,
            opts,
        ) {
            return Ok(parsed);
        } else if strict_no_trim
            && !starts_with_ws_lit
            && clean.starts_with(char::is_whitespace)
        {
            // TDML/ICU4J parity (Aligned_Data.tdml::implicitAlignmentDateT2/TimeT/DateTimeT):
            // ICU SimpleDateFormat skips leading whitespace before explicit calendar patterns
            // even when calendarCheckPolicy="strict" and textTrimKind="none".
            if let Some(parsed) = parse_calendar_with_compiled_opts(
                clean.trim_start(),
                compiled,
                simple_type,
                check_policy,
                first_day_of_week,
                opts,
            ) {
                return Ok(parsed);
            }
        }
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse {} from text: '{}' with pattern '{}'", type_name, clean, compiled.raw),
        ));
    }

    let default_tz_norm = |y_dst: i64,
                           m_dst: usize,
                           d_dst: i64,
                           h_dst: u32,
                           min_dst: u32,
                           sec_dst: u32,
                           eff_obs_dst: bool,
                           reject_gap: bool|
     -> DFDLResult<String> {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                return normalize_calendar_tz_for_date_at_hms(
                    dtz,
                    y_dst,
                    m_dst,
                    d_dst,
                    h_dst,
                    min_dst,
                    sec_dst,
                    eff_obs_dst,
                    reject_gap,
                    check_policy,
                )
                .ok_or_else(|| {
                    if reject_gap {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Non-existent DST wall time in time zone '{}' for '{}'",
                                dtz, s
                            ),
                        )
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", dtz),
                        )
                    }
                });
            }
        }
        Ok(String::new())
    };

    match simple_type {
        DfdlSimpleType::Date => {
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
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg)
                        .with_code(crate::error::DFDLErrorCode::TunableLimitExceeded));
                }
            }
            let year_digits_ok = year_str.bytes().all(|b| b.is_ascii_digit());
            if parts.len() < 3 || year_str.len() < 4 || !year_digits_ok || year_str.parse::<u32>().is_err() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                ));
            }
            let m_str = parts.get(1).copied().unwrap_or("");
            let m_digits_ok = !m_str.is_empty() && m_str.bytes().all(|b| b.is_ascii_digit());
            let m_res = if m_digits_ok { m_str.parse::<u32>().ok() } else { None };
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
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
                && (m_str.len() != 2
                    || day_str.len() != 2
                    || (year_str.len() > 4 && year_str.starts_with('0'))
                    || (strict_no_trim
                        && !tz_part.is_empty()
                        && (tz_part.trim().is_empty() || tz_part.ends_with(char::is_whitespace))))
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                ));
            }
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
            let mut y_val = year_str.parse::<i32>().unwrap_or(1970);
            if !neg_sign.is_empty() {
                if y_val == 0 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                    ));
                }
                y_val = y_val.saturating_neg();
            }
            let m_norm = m as usize;
            let d_norm = i64::from(d);
            let is_valid = (1..=12).contains(&m) && (1..=days_in_month(i64::from(y_val), m_norm)).contains(&d_norm);
            if !is_valid && check_policy != crate::schema::types::CalendarCheckPolicy::Lax {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}' (date value not in valid range)", s),
                ));
            }
            let (res_y, res_m, res_d) = if !is_valid {
                let total_days = ymd_to_days(i64::from(y_val), m_norm, d_norm);
                days_to_ymd(total_days)
            } else {
                (i64::from(y_val), m_norm, d_norm)
            };
            let tz_out = if tz_part.trim().is_empty() {
                default_tz_norm(res_y, res_m, res_d, 12, 0, 0, opts.calendar_observe_dst, false)?
            } else {
                normalize_timezone_suffix(tz_part, check_policy).ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                    )
                })?
            };
            let y_fmt = format_iso_year(i32::try_from(res_y).unwrap_or(1970));
            Ok(alloc::format!("{}-{:02}-{:02}{}", y_fmt, res_m, res_d, tz_out))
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
            let (date_str, time_str) = if check_policy == crate::schema::types::CalendarCheckPolicy::Strict {
                clean.split_once('T')
            } else {
                clean.split_once('T').or_else(|| clean.split_once(' '))
            }
            .ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}'", s),
                )
            })?;
            // Reject any timezone suffix attached to the date component before 'T' (DFDL §13.11 / P1-34).
            let date_no_lead = date_str.strip_prefix('-').unwrap_or(date_str);
            let mut date_parts = date_no_lead.split('-');
            let date_valid_3_parts = matches!(
                (date_parts.next(), date_parts.next(), date_parts.next(), date_parts.next()),
                (Some(y), Some(m), Some(d), None)
                    if !y.is_empty()
                        && y.bytes().all(|b| b.is_ascii_digit())
                        && !m.is_empty()
                        && m.bytes().all(|b| b.is_ascii_digit())
                        && !d.is_empty()
                        && d.bytes().all(|b| b.is_ascii_digit())
            );
            if !date_valid_3_parts {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' (unexpected timezone before 'T')", s),
                ));
            }
            let date_only_opts = CalendarParseOpts {
                default_tz: None,
                days_in_first_week: opts.days_in_first_week,
                century_start: opts.century_start,
                calendar_language: opts.calendar_language,
                calendar_observe_dst: opts.calendar_observe_dst,
                trim_kind: crate::schema::types::TextTrimKind::None,
            };
            let date_parsed = parse_calendar_from_text_with_opts(
                date_str,
                None,
                None,
                crate::schema::types::TextTrimKind::None,
                DfdlSimpleType::Date,
                check_policy,
                first_day_of_week,
                date_only_opts,
            )
            .map_err(|e| {
                if e.code == Some(crate::error::DFDLErrorCode::TunableLimitExceeded) {
                    e
                } else {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' ({})", s, e),
                    )
                }
            })?;
            let (time_only_str, extra_days, had_explicit_tz) =
                parse_implicit_time_with_rollover(time_str, s, check_policy, opts).map_err(|e| {
                    DFDLError::new(
                        e.kind,
                        &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' ({})", s, e),
                    )
                })?;
            let (final_date, dy, dm, dd) = {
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
                if extra_days > 0 {
                    let total_days = ymd_to_days(dy, dm, dd).saturating_add(i64::from(extra_days));
                    let (ry, rm, rd) = days_to_ymd(total_days);
                    let y_fmt = format_iso_year(i32::try_from(ry).unwrap_or(1970));
                    (alloc::format!("{}-{:02}-{:02}", y_fmt, rm, rd), ry, rm, rd)
                } else {
                    (date_parsed, dy, dm, dd)
                }
            };
            let tz_append = if !had_explicit_tz {
                let dt_hour = time_only_str
                    .get(..2)
                    .and_then(|hs| hs.parse::<u32>().ok())
                    .unwrap_or(12);
                let dt_min = time_only_str
                    .get(3..5)
                    .and_then(|ms| ms.parse::<u32>().ok())
                    .unwrap_or(0);
                let dt_sec = time_only_str
                    .get(6..8)
                    .and_then(|ss| ss.parse::<u32>().ok())
                    .unwrap_or(0);
                default_tz_norm(
                    dy,
                    dm,
                    dd,
                    dt_hour,
                    dt_min,
                    dt_sec,
                    opts.calendar_observe_dst,
                    check_policy == crate::schema::types::CalendarCheckPolicy::Strict,
                )?
            } else {
                String::new()
            };
            Ok(alloc::format!("{}T{}{}", final_date, time_only_str, tz_append))
        }
        DfdlSimpleType::Time => {
            let (time_only_str, _, had_explicit_tz) =
                parse_implicit_time_with_rollover(clean, s, check_policy, opts)?;
            let tz_append = if !had_explicit_tz {
                default_tz_norm(2020, 1, 1, 12, 0, 0, false, false)?
            } else {
                String::new()
            };
            Ok(alloc::format!("{}{}", time_only_str, tz_append))
        }
        _ => Ok(clean.to_string()),
    }
}

fn parse_implicit_time_with_rollover(
    clean: &str,
    orig: &str,
    check_policy: crate::schema::types::CalendarCheckPolicy,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<(String, u32, bool)> {
    if (clean.ends_with("-00:00") || clean.ends_with("-0000") || clean.ends_with("-00"))
        && check_policy != crate::schema::types::CalendarCheckPolicy::Lax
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
    let strict_no_trim = check_policy == crate::schema::types::CalendarCheckPolicy::Strict
        && opts.trim_kind == crate::schema::types::TextTrimKind::None;
    if strict_no_trim
        && !tz_suffix.is_empty()
        && (tz_suffix.trim().is_empty() || tz_suffix.ends_with(char::is_whitespace))
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    let norm_tz = normalize_timezone_suffix(tz_suffix, check_policy).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
        )
    })?;
    let had_explicit_tz = !norm_tz.is_empty();
    let time_parts: Vec<&str> = time_no_tz.split(':').collect();
    if time_parts.len() < 2
        || time_parts.len() > 3
        || (check_policy == crate::schema::types::CalendarCheckPolicy::Strict
            && time_parts.len() != 3)
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    let h_str = time_parts.first().copied().unwrap_or("");
    let m_str = time_parts.get(1).copied().unwrap_or("");
    if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
        && (h_str.len() != 2 || m_str.len() != 2)
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    let h_res = if h_str.bytes().all(|b| b.is_ascii_digit()) {
        h_str.parse::<u32>().ok()
    } else {
        None
    };
    let m_res = if m_str.bytes().all(|b| b.is_ascii_digit()) {
        m_str.parse::<u32>().ok()
    } else {
        None
    };
    let (s_res, frac_str) = if time_parts.len() >= 3 {
        let sec_part = time_parts.get(2).copied().unwrap_or("0");
        if let Some((s_sec, frac)) = sec_part.split_once('.') {
            if check_policy == crate::schema::types::CalendarCheckPolicy::Strict && s_sec.len() != 2 {
                (None, String::new())
            } else if !frac.is_empty()
                && frac.bytes().all(|b| b.is_ascii_digit())
                && s_sec.bytes().all(|b| b.is_ascii_digit())
            {
                let trimmed_frac = frac.trim_end_matches('0');
                let canon_frac = if trimmed_frac.is_empty() {
                    String::new()
                } else {
                    alloc::format!(".{}", trimmed_frac)
                };
                (s_sec.parse::<u32>().ok(), canon_frac)
            } else {
                (None, String::new())
            }
        } else if check_policy == crate::schema::types::CalendarCheckPolicy::Strict
            && sec_part.len() != 2
        {
            (None, String::new())
        } else if sec_part.bytes().all(|b| b.is_ascii_digit()) {
            (sec_part.parse::<u32>().ok(), String::new())
        } else {
            (None, String::new())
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
    let frac_all_zero = frac_str.trim_start_matches('.').bytes().all(|b| b == b'0');
    if h == 24 && min == 0 && sec == 0 && frac_all_zero {
        return Ok((
            alloc::format!("00:00:00{}{}", frac_str, norm_tz),
            1,
            had_explicit_tz,
        ));
    }
    if h > 23 || min > 59 || sec > 59 {
        if check_policy == crate::schema::types::CalendarCheckPolicy::Lax {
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
                had_explicit_tz,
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
        had_explicit_tz,
    ))
}
