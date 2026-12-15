//! Calendar BCP-47 language validation and pattern formatting helpers.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176), [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html).

extern crate alloc;
use alloc::string::String;

use super::iso::{parse_tz_offset_minutes, parse_xsd_date_str, parse_xsd_time_str};
use super::locale::{
    format_day_period, format_era_name, format_month_name, format_quarter_wide,
    format_weekday_name,
};
use crate::kernel::shared::iso_calendar::{days_to_ymd, ymd_to_days};
use super::tz::effective_tz_offset_minutes_at_hms;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{CalendarPatternToken, CompiledCalendarPattern};

fn fdow_to_iso(first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek) -> i64 {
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

fn week1_start_for_year(yr: i64, fdow_iso: i64, days_first_wk: i64) -> i64 {
    let jan1 = ymd_to_days(yr, 1, 1);
    let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
    let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
    if 7i64.saturating_sub(offset) >= days_first_wk {
        jan1.saturating_sub(offset)
    } else {
        jan1.saturating_sub(offset).saturating_add(7)
    }
}

/// Formats a calendar value from an XML Infoset string according to a DFDL calendarPattern.
#[cfg(test)]
pub(crate) fn format_calendar_with_pattern(
    infoset_str: &str,
    pattern: &str,
    lang_opt: Option<&str>,
    tz_override_opt: Option<&str>,
) -> DFDLResult<String> {
    format_calendar_with_pattern_opts(
        infoset_str,
        pattern,
        lang_opt,
        tz_override_opt,
        crate::schema::ir::CalendarFirstDayOfWeek::Sunday,
        1,
        true,
    )
}

/// Formats a calendar value with explicit week & DST configuration (`calendarFirstDayOfWeek`,
/// `calendarDaysInFirstWeek`, and `calendarObserveDST`).
#[cfg(test)]
pub(crate) fn format_calendar_with_pattern_opts(
    infoset_str: &str,
    pattern: &str,
    lang_opt: Option<&str>,
    tz_override_opt: Option<&str>,
    first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek,
    days_in_first_week: u8,
    observe_dst: bool,
) -> DFDLResult<String> {
    format_calendar_with_compiled_opts(
        infoset_str,
        pattern,
        None,
        lang_opt,
        tz_override_opt,
        first_day_of_week,
        days_in_first_week,
        observe_dst,
    )
}

/// Formats a calendar value using an optional pre-compiled [`CompiledCalendarPattern`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn format_calendar_with_compiled_opts(
    infoset_str: &str,
    pattern: &str,
    compiled_pattern_opt: Option<&CompiledCalendarPattern>,
    lang_opt: Option<&str>,
    tz_override_opt: Option<&str>,
    first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek,
    days_in_first_week: u8,
    observe_dst: bool,
) -> DFDLResult<String> {
    let infoset_str = infoset_str.trim();
    let mut year: Option<i64> = None;
    let mut month: Option<usize> = None;
    let mut day: Option<i64> = None;
    let mut hour: Option<u32> = None;
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    let mut frac_str: Option<&str> = None;
    let mut tz_offset_mins: Option<i32> = None;

    // Classify date vs time: If contains 'T', it is dateTime.
    // If it starts with hh: (index 2 is ':') or has ':' without any hyphens '-', it is time.
    // Otherwise (including dates with timezone like 2013-03-01+00:00), it is a date.
    let (date_candidate, time_candidate) = if let Some((d, t)) = infoset_str.split_once('T') {
        (Some(d), Some(t))
    } else if infoset_str.as_bytes().get(2) == Some(&b':')
        || (infoset_str.contains(':') && !infoset_str.contains('-'))
    {
        (None, Some(infoset_str))
    } else {
        (Some(infoset_str), None)
    };
    let inferred_st = match (date_candidate.is_some(), time_candidate.is_some()) {
        (true, false) => crate::infoset::DfdlSimpleType::Date,
        (false, true) => crate::infoset::DfdlSimpleType::Time,
        _ => crate::infoset::DfdlSimpleType::DateTime,
    };
    let compiled_cow = match compiled_pattern_opt {
        Some(c) if c.raw == pattern => {
            c.validate_for_type(inferred_st)?;
            alloc::borrow::Cow::Borrowed(c)
        }
        _ => alloc::borrow::Cow::Owned(CompiledCalendarPattern::compile(
            pattern,
            Some(inferred_st),
        )?),
    };
    if let Some(tz_override) = tz_override_opt {
        super::iso::validate_calendar_time_zone(tz_override)?;
    }

    let invalid_cal_err = || {
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Invalid calendar value '{}'", infoset_str),
        )
    };

    if let Some(d_str) = date_candidate {
        let (d_parsed, d_tz) = parse_xsd_date_str(d_str, true).ok_or_else(invalid_cal_err)?;
        if let Some(tz) = d_tz {
            if time_candidate.is_some() {
                return Err(invalid_cal_err());
            }
            if tz_offset_mins.is_none() {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }
        year = Some(d_parsed.year);
        month = Some(d_parsed.month);
        day = Some(d_parsed.day);
    }

    if let Some(t_str) = time_candidate {
        let (t_parsed, t_tz) = parse_xsd_time_str(t_str).ok_or_else(invalid_cal_err)?;
        if let Some(tz) = t_tz {
            if tz_offset_mins.is_none() {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }
        frac_str = t_parsed.frac;
        hour = Some(t_parsed.hour);
        minute = Some(t_parsed.minute);
        second = Some(t_parsed.second);
    }

    let has_date = year.is_some();
    let eff_observe_dst = observe_dst && has_date;
    let mut y = year.unwrap_or(2020);
    let mut m = month.unwrap_or(1);
    let mut d = day.unwrap_or(1);
    let mut h = hour.unwrap_or(0);
    let min = minute.unwrap_or(0);
    let sec = second.unwrap_or(0);
    if h == 24 && min == 0 && sec == 0 && frac_str.is_none_or(|f| f.bytes().all(|b| b == b'0')) {
        h = 0;
        if has_date {
            let (ny, nm, nd) = days_to_ymd(ymd_to_days(y, m, d).saturating_add(1));
            y = ny;
            m = nm;
            d = nd;
        }
    }

    if tz_offset_mins.is_none() {
        if let Some(tz_override) = tz_override_opt {
            tz_offset_mins = effective_tz_offset_minutes_at_hms(
                tz_override,
                y,
                m,
                d,
                h,
                min,
                sec,
                eff_observe_dst,
                false,
            );
        }
    }

    let mut result = String::with_capacity(32);
    let fdow_iso = fdow_to_iso(first_day_of_week);
    let days_first_wk = i64::from(days_in_first_week.clamp(1, 7));
    let has_era = compiled_cow.has_era;
    for tok in &compiled_cow.tokens {
        match tok {
            CalendarPatternToken::QuotedLiteral(s) => result.push_str(s),
            CalendarPatternToken::LiteralChar(ch) => result.push(*ch),
            CalendarPatternToken::Field { ch: ch_ref, count: count_ref } => {
                let ch = *ch_ref;
                let count = *count_ref;
                match ch {
                'y' => {
                    let display_y = if ch == 'y' && has_era && y <= 0 {
                        1i64.saturating_sub(y)
                    } else {
                        y
                    };
                    if count == 2 {
                        let y2 = display_y.unsigned_abs().checked_rem(100).unwrap_or(0) as u32;
                        use core::fmt::Write;
                        let _ = write!(result, "{:02}", y2);
                    } else if display_y < 0 {
                        use core::fmt::Write;
                        result.push('-');
                        let _ = write!(result, "{:0width$}", display_y.unsigned_abs(), width = count);
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", display_y, width = count);
                    }
                }
                'Y' => {
                    let days = ymd_to_days(y, m, d);
                    let w1_next = week1_start_for_year(y.saturating_add(1), fdow_iso, days_first_wk);
                    let w1_curr = week1_start_for_year(y, fdow_iso, days_first_wk);
                    let wy = if days >= w1_next {
                        y.saturating_add(1)
                    } else if days < w1_curr {
                        y.saturating_sub(1)
                    } else {
                        y
                    };
                    let display_wy = if has_era && wy <= 0 {
                        1i64.saturating_sub(wy)
                    } else {
                        wy
                    };
                    if count == 2 {
                        let y2 = display_wy.unsigned_abs().checked_rem(100).unwrap_or(0) as u32;
                        use core::fmt::Write;
                        let _ = write!(result, "{:02}", y2);
                    } else if display_wy < 0 {
                        use core::fmt::Write;
                        result.push('-');
                        let _ = write!(
                            result,
                            "{:0width$}",
                            display_wy.unsigned_abs(),
                            width = count
                        );
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", display_wy, width = count);
                    }
                }
                'u' => {
                    use core::fmt::Write;
                    if y < 0 {
                        result.push('-');
                        let _ = write!(result, "{:0width$}", y.unsigned_abs(), width = count);
                    } else {
                        let _ = write!(result, "{:0width$}", y, width = count);
                    }
                }
                'G' => {
                    result.push_str(&format_era_name(lang_opt, y > 0, count));
                }
                'D' => {
                    let is_leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
                    let days_in_months: [u32; 12] = if is_leap {
                        [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
                    } else {
                        [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
                    };
                    let prior_days: u32 = days_in_months.iter().take(m.saturating_sub(1)).sum();
                    let doy = prior_days.saturating_add(d.max(1) as u32);
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", doy, width = count);
                }
                'M' | 'L' => {
                    if count == 1 {
                        use core::fmt::Write;
                        let _ = write!(result, "{}", m);
                    } else if count == 2 {
                        use core::fmt::Write;
                        let _ = write!(result, "{:02}", m);
                    } else {
                        result.push_str(&format_month_name(lang_opt, m, count, ch == 'L'));
                    }
                }
                'd' => {
                    if count == 1 {
                        use core::fmt::Write;
                        let _ = write!(result, "{}", d);
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", d, width = count);
                    }
                }
                'e' | 'c' if count <= 2 => {
                    let days = ymd_to_days(y, m, d);
                    let dow_iso = days.rem_euclid(7).saturating_add(1);
                    let local_dow = dow_iso.saturating_sub(fdow_iso).rem_euclid(7).saturating_add(1);
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", local_dow, width = count);
                }
                'E' | 'e' | 'c' => {
                    let days = ymd_to_days(y, m, d);
                    let dow = (days.saturating_add(1)).rem_euclid(7) as usize;
                    result.push_str(&format_weekday_name(lang_opt, dow, count, ch == 'c'));
                }
                'F' => {
                    let dom_ord = (d.saturating_sub(1).div_euclid(7)).saturating_add(1);
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", dom_ord, width = count);
                }
                'w' => {
                    let days = ymd_to_days(y, m, d);
                    let w1_next = week1_start_for_year(y.saturating_add(1), fdow_iso, days_first_wk);
                    let w1_curr = week1_start_for_year(y, fdow_iso, days_first_wk);
                    let wk = if days >= w1_next {
                        days.saturating_sub(w1_next).div_euclid(7).saturating_add(1)
                    } else if days >= w1_curr {
                        days.saturating_sub(w1_curr).div_euclid(7).saturating_add(1)
                    } else {
                        let w1_prev = week1_start_for_year(y.saturating_sub(1), fdow_iso, days_first_wk);
                        days.saturating_sub(w1_prev).div_euclid(7).saturating_add(1)
                    };
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", wk, width = count);
                }
                'W' => {
                    let days = ymd_to_days(y, m, d);
                    let m1 = ymd_to_days(y, m, 1);
                    let m1_dow = m1.rem_euclid(7).saturating_add(1);
                    let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
                    let w1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                        m1.saturating_sub(offset)
                    } else {
                        m1.saturating_sub(offset).saturating_add(7)
                    };
                    let wk = if days < w1_start {
                        0
                    } else {
                        days.saturating_sub(w1_start).div_euclid(7).saturating_add(1)
                    };
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", wk, width = count);
                }
                'H' => {
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", h, width = count);
                }
                'k' => {
                    let k_val = if h == 0 { 24 } else { h };
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", k_val, width = count);
                }
                'K' => {
                    let k_val = h % 12;
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", k_val, width = count);
                }
                'h' => {
                    let h_val = match h % 12 {
                        0 => 12,
                        val => val,
                    };
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", h_val, width = count);
                }
                'm' => {
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", min, width = count);
                }
                's' => {
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", sec, width = count);
                }
                'Q' | 'q' => {
                    let q = m.saturating_sub(1).checked_div(3).unwrap_or(0).saturating_add(1);
                    if count <= 2 {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", q, width = count);
                    } else if count == 3 {
                        use core::fmt::Write;
                        let _ = write!(result, "Q{}", q);
                    } else {
                        result.push_str(format_quarter_wide(q));
                    }
                }
                'A' => {
                    let ms_digits = frac_str.unwrap_or("");
                    let mut ms_buf = String::with_capacity(3);
                    for c in ms_digits.chars().take(3) {
                        ms_buf.push(c);
                    }
                    while ms_buf.len() < 3 {
                        ms_buf.push('0');
                    }
                    let sub_ms = ms_buf.parse::<u64>().unwrap_or(0);
                    let ms_in_day = u64::from(h)
                        .saturating_mul(3_600_000)
                        .saturating_add(u64::from(min).saturating_mul(60_000))
                        .saturating_add(u64::from(sec).saturating_mul(1_000))
                        .saturating_add(sub_ms);
                    use core::fmt::Write;
                    let _ = write!(result, "{:0width$}", ms_in_day, width = count);
                }
                'S' => {
                    let frac = frac_str.unwrap_or("");
                    let mut s_padded = String::from(frac);
                    while s_padded.len() < count {
                        s_padded.push('0');
                    }
                    if let Some(sub) = s_padded.get(..count) {
                        result.push_str(sub);
                    }
                }
                'a' => {
                    result.push_str(&format_day_period(lang_opt, h >= 12, count));
                }
                'z' | 'v' | 'O' => {
                    let Some(total_mins) = tz_offset_mins else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                    };
                    let abs_mins = total_mins.abs() % 60;
                    let abs_hours = total_mins.abs() / 60;
                    let sign = if total_mins < 0 { '-' } else { '+' };
                    if count < 4 {
                        if total_mins == 0 {
                            result.push_str("GMT");
                        } else if abs_mins == 0 {
                            use core::fmt::Write;
                            let _ = write!(result, "GMT{}{}", sign, abs_hours);
                        } else {
                            use core::fmt::Write;
                            let _ = write!(result, "GMT{}{}:{:02}", sign, abs_hours, abs_mins);
                        }
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
                    }
                }
                'V' => {
                    let Some(total_mins) = tz_offset_mins else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                    };
                    if count == 1 {
                        if total_mins == 0 {
                            result.push_str("gmt");
                        } else {
                            result.push_str("unk");
                        }
                    } else if count == 2 {
                        let iana = tz_override_opt.filter(|t| {
                            let s = t.trim();
                            let looks_iana = s.contains('/')
                                || s.eq_ignore_ascii_case("UTC")
                                || s.eq_ignore_ascii_case("GMT");
                            looks_iana
                                && effective_tz_offset_minutes_at_hms(
                                    s,
                                    y,
                                    m,
                                    d,
                                    h,
                                    min,
                                    sec,
                                    eff_observe_dst,
                                    false,
                                )
                                .is_some_and(|off| off == total_mins)
                        });
                        if let Some(zone_id) = iana {
                            result.push_str(zone_id.trim());
                        } else if total_mins == 0 {
                            result.push_str("Etc/GMT");
                        } else if total_mins % 60 == 0 {
                            let inv_sign = if total_mins < 0 { '+' } else { '-' };
                            let abs_hours = total_mins.abs() / 60;
                            use core::fmt::Write;
                            let _ = write!(result, "Etc/GMT{}{}", inv_sign, abs_hours);
                        } else {
                            result.push_str("Etc/Unknown");
                        }
                    } else {
                        let abs_mins = total_mins.abs() % 60;
                        let abs_hours = total_mins.abs() / 60;
                        let sign = if total_mins < 0 { '-' } else { '+' };
                        use core::fmt::Write;
                        let _ = write!(result, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
                    }
                }
                'Z' => {
                    let Some(total_mins) = tz_offset_mins else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                    };
                    let abs_mins = total_mins.abs() % 60;
                    let abs_hours = total_mins.abs() / 60;
                    let sign = if total_mins < 0 { '-' } else { '+' };
                    if count < 4 {
                        use core::fmt::Write;
                        let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                    } else if count == 4 {
                        use core::fmt::Write;
                        let _ = write!(result, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
                    } else if total_mins == 0 {
                        result.push('Z');
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                    }
                }
                'X' => {
                    let Some(total_mins) = tz_offset_mins else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                    };
                    if total_mins == 0 {
                        result.push('Z');
                    } else {
                        let abs_mins = total_mins.abs() % 60;
                        let abs_hours = total_mins.abs() / 60;
                        let sign = if total_mins < 0 { '-' } else { '+' };
                        use core::fmt::Write;
                        if count == 1 {
                            if abs_mins == 0 {
                                let _ = write!(result, "{}{:02}", sign, abs_hours);
                            } else {
                                let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                            }
                        } else if count == 2 || count == 4 {
                            let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                        } else {
                            let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                        }
                    }
                }
                'x' => {
                    let Some(total_mins) = tz_offset_mins else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                    };
                    let abs_mins = total_mins.abs() % 60;
                    let abs_hours = total_mins.abs() / 60;
                    let sign = if total_mins < 0 { '-' } else { '+' };
                    use core::fmt::Write;
                    if count == 1 {
                        if abs_mins == 0 {
                            let _ = write!(result, "{}{:02}", sign, abs_hours);
                        } else {
                            let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                        }
                    } else if count == 2 || count == 4 {
                        let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                    } else {
                        let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                    }
                }
                'g' => {
                    let jd = ymd_to_days(y, m, d).saturating_add(1_721_426);
                    use core::fmt::Write;
                    if jd < 0 {
                        result.push('-');
                        let _ = write!(result, "{:0width$}", jd.unsigned_abs(), width = count);
                    } else {
                        let _ = write!(result, "{:0width$}", jd, width = count);
                    }
                }
                _ => {
                    for _ in 0..count {
                        result.push(ch);
                    }
                }
                }
            }
        }
    }

    Ok(result)
}
