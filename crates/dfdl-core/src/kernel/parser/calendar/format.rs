//! Calendar BCP-47 language validation and pattern formatting helpers.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::parse::ymd_to_days;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Validate BCP-47 calendar language syntax according to DFDL §13.13.
pub(crate) fn validate_calendar_language_syntax(lang: &str) -> DFDLResult<()> {
    let trimmed = lang.trim();
    let subtags: Vec<&str> = trimmed.split('-').collect();
    let valid = if subtags.is_empty() || trimmed.is_empty() {
        false
    } else {
        let first = subtags.first().copied().unwrap_or("");
        let first_ok = (first.len() == 2 || first.len() == 3)
            && first.chars().all(|c| c.is_ascii_alphabetic());
        first_ok
            && subtags.iter().skip(1).all(|sub| {
                !sub.is_empty() && sub.len() <= 8 && sub.chars().all(|c| c.is_ascii_alphanumeric())
            })
    };
    if !valid {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: dfdl:calendarLanguage property syntax error: '{}'",
                trimmed
            ),
        ));
    }
    Ok(())
}

pub(crate) fn parse_tz_offset_minutes(s: &str) -> Option<i32> {
    let mut clean = s.trim();
    if let Some(stripped) = clean.strip_prefix("UTC") {
        clean = stripped;
    } else if let Some(stripped) = clean.strip_prefix("GMT") {
        clean = stripped;
    }
    if clean.is_empty() || clean == "Z" {
        return Some(0);
    }
    let (sign, rest): (i32, &str) = if let Some(stripped) = clean.strip_prefix('+') {
        (1, stripped)
    } else if let Some(stripped) = clean.strip_prefix('-') {
        (-1, stripped)
    } else {
        (1, clean)
    };
    if let Some((h_str, m_str)) = rest.split_once(':') {
        let h: i32 = h_str.parse().ok()?;
        let m: i32 = m_str.parse().ok()?;
        Some(sign.saturating_mul(h.saturating_mul(60).saturating_add(m)))
    } else if rest.len() == 4 && rest.chars().all(|c| c.is_ascii_digit()) {
        let h: i32 = rest.get(..2)?.parse().ok()?;
        let m: i32 = rest.get(2..4)?.parse().ok()?;
        Some(sign.saturating_mul(h.saturating_mul(60).saturating_add(m)))
    } else if let Ok(h) = rest.parse::<i32>() {
        Some(sign.saturating_mul(h.saturating_mul(60)))
    } else {
        None
    }
}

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

fn pattern_has_unquoted_char(chars: &[char], target: char) -> bool {
    let mut i = 0;
    let mut in_quote = false;
    while let Some(&c) = chars.get(i) {
        if c == '\'' {
            if chars.get(i.saturating_add(1)).copied() == Some('\'') {
                i = i.saturating_add(2);
                continue;
            }
            in_quote = !in_quote;
        } else if !in_quote && c == target {
            return true;
        }
        i = i.saturating_add(1);
    }
    false
}

/// Formats a calendar value from an XML Infoset string according to a DFDL calendarPattern.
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
    )
}

/// Formats a calendar value with explicit week configuration options (`calendarFirstDayOfWeek` and `calendarDaysInFirstWeek`).
pub(crate) fn format_calendar_with_pattern_opts(
    infoset_str: &str,
    pattern: &str,
    lang_opt: Option<&str>,
    tz_override_opt: Option<&str>,
    first_day_of_week: crate::schema::ir::CalendarFirstDayOfWeek,
    days_in_first_week: u8,
) -> DFDLResult<String> {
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

    if let Some(d_str) = date_candidate {
        let (d_base, d_tz) = if let Some(stripped) = d_str.strip_suffix('Z') {
            (stripped, Some("Z"))
        } else if let Some(idx) = d_str.find('+') {
            let (b, tz) = d_str.split_at(idx);
            (b, Some(tz))
        } else {
            let hyphen_count = d_str.chars().filter(|&c| c == '-').count();
            let is_neg_year = d_str.starts_with('-');
            let min_hyphens = if is_neg_year { 3 } else { 2 };
            if hyphen_count > min_hyphens {
                if let Some(last_dash) = d_str.rfind('-') {
                    let (b, tz) = d_str.split_at(last_dash);
                    (b, Some(tz))
                } else {
                    (d_str, None)
                }
            } else {
                (d_str, None)
            }
        };
        let is_neg = d_base.starts_with('-');
        let abs_d = if is_neg { &d_base[1..] } else { d_base };
        let mut d_iter = abs_d.split('-');
        if let (Some(y_s), Some(m_s), Some(d_s), None) =
            (d_iter.next(), d_iter.next(), d_iter.next(), d_iter.next())
        {
            let raw_y: Option<i64> = y_s.parse().ok();
            year = raw_y.map(|y| if is_neg { y.checked_neg().unwrap_or(y) } else { y });
            month = m_s.parse().ok();
            day = d_s.parse().ok();
        }
        if tz_offset_mins.is_none() {
            if let Some(tz) = d_tz {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }
    }

    if let Some(t_str) = time_candidate {
        let (t_base, t_tz) = if let Some(idx) = t_str.rfind('+').or_else(|| t_str.rfind('-')) {
            let (b, tz) = t_str.split_at(idx);
            (b, Some(tz))
        } else if let Some(stripped) = t_str.strip_suffix('Z') {
            (stripped, Some("Z"))
        } else {
            (t_str, None)
        };

        if tz_offset_mins.is_none() {
            if let Some(tz) = t_tz {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }

        let (clock_part, frac_part) = if let Some((c, f)) = t_base.split_once('.') {
            (c, Some(f))
        } else {
            (t_base, None)
        };
        frac_str = frac_part;

        let mut c_iter = clock_part.split(':');
        if let (Some(h_s), Some(m_s)) = (c_iter.next(), c_iter.next()) {
            hour = h_s.parse().ok();
            minute = m_s.parse().ok();
            if let Some(s_s) = c_iter.next() {
                second = s_s.parse().ok();
            }
        }
    }

    if tz_offset_mins.is_none() {
        if let Some(tz_override) = tz_override_opt {
            tz_offset_mins = parse_tz_offset_minutes(tz_override);
        }
    }

    let y = year.unwrap_or(1970);
    let m = month.unwrap_or(1);
    let d = day.unwrap_or(1);
    let h = hour.unwrap_or(0);
    let min = minute.unwrap_or(0);
    let sec = second.unwrap_or(0);

    let is_german = lang_opt.is_some_and(|l| l.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("de")));
    let is_spanish = lang_opt.is_some_and(|l| l.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("es")));
    let is_russian = lang_opt.is_some_and(|l| l.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("ru")));

    let mut result = String::with_capacity(32);
    let mut stack_chars = ['\0'; 64];
    let heap_chars: Vec<char>;
    let chars: &[char] = if pattern.len() <= 64 {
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
    let fdow_iso = fdow_to_iso(first_day_of_week);
    let days_first_wk = i64::from(days_in_first_week.clamp(1, 7));
    let has_era = pattern_has_unquoted_char(chars, 'G');
    let mut i = 0;
    while i < chars.len() {
        let ch = match chars.get(i) {
            Some(&c) => c,
            None => break,
        };
        if ch == '\'' {
            if chars.get(i.saturating_add(1)).copied() == Some('\'') {
                result.push('\'');
                i = i.saturating_add(2);
                continue;
            }
            i = i.saturating_add(1);
            while i < chars.len() {
                if chars.get(i).copied() == Some('\'') {
                    if chars.get(i.saturating_add(1)).copied() == Some('\'') {
                        result.push('\'');
                        i = i.saturating_add(2);
                    } else {
                        i = i.saturating_add(1);
                        break;
                    }
                } else if let Some(&c) = chars.get(i) {
                    result.push(c);
                    i = i.saturating_add(1);
                } else {
                    break;
                }
            }
        } else if ch.is_ascii_alphabetic() {
            let mut count: usize = 0;
            while i < chars.len() && chars.get(i).copied() == Some(ch) {
                count = count.saturating_add(1);
                i = i.saturating_add(1);
            }
            match ch {
                'y' | 'Y' | 'u' | 'r' => {
                    let display_y = if ch == 'y' && has_era && y <= 0 {
                        1i64.saturating_sub(y)
                    } else {
                        y
                    };
                    if count == 2 {
                        let y2 = (display_y.rem_euclid(100)) as u32;
                        use core::fmt::Write;
                        let _ = write!(result, "{:02}", y2);
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", display_y, width = count);
                    }
                }
                'G' => {
                    result.push_str(if y > 0 { "AD" } else { "BC" });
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
                'M' => {
                    if count == 1 {
                        use core::fmt::Write;
                        let _ = write!(result, "{}", m);
                    } else if count == 2 {
                        use core::fmt::Write;
                        let _ = write!(result, "{:02}", m);
                    } else if count == 3 {
                        // Short month names (3 characters or abbreviation).
                        let names_de = [
                            "Jan", "Feb", "März", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt",
                            "Nov", "Dez",
                        ];
                        let names_es = [
                            "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct",
                            "nov", "dic",
                        ];
                        let names_ru = [
                            "янв.", "февр.", "мар.", "апр.", "мая", "июн.", "июл.", "авг.",
                            "сент.", "окт.", "нояб.", "дек.",
                        ];
                        let names_en = [
                            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct",
                            "Nov", "Dec",
                        ];
                        let idx = m.saturating_sub(1).min(11);
                        let name = if is_german {
                            names_de.get(idx).copied().unwrap_or("")
                        } else if is_spanish {
                            names_es.get(idx).copied().unwrap_or("")
                        } else if is_russian {
                            names_ru.get(idx).copied().unwrap_or("")
                        } else {
                            names_en.get(idx).copied().unwrap_or("")
                        };
                        result.push_str(name);
                    } else {
                        // Full month names.
                        let names_de = [
                            "Januar",
                            "Februar",
                            "März",
                            "April",
                            "Mai",
                            "Juni",
                            "Juli",
                            "August",
                            "September",
                            "Oktober",
                            "November",
                            "Dezember",
                        ];
                        let names_es = [
                            "enero",
                            "febrero",
                            "marzo",
                            "abril",
                            "mayo",
                            "junio",
                            "julio",
                            "agosto",
                            "septiembre",
                            "octubre",
                            "noviembre",
                            "diciembre",
                        ];
                        let names_ru = [
                            "января",
                            "февраля",
                            "марта",
                            "апреля",
                            "мая",
                            "июня",
                            "июля",
                            "августа",
                            "сентября",
                            "октября",
                            "ноября",
                            "декабря",
                        ];
                        let names_en = [
                            "January",
                            "February",
                            "March",
                            "April",
                            "May",
                            "June",
                            "July",
                            "August",
                            "September",
                            "October",
                            "November",
                            "December",
                        ];
                        let idx = m.saturating_sub(1).min(11);
                        let name = if is_german {
                            names_de.get(idx).copied().unwrap_or("")
                        } else if is_spanish {
                            names_es.get(idx).copied().unwrap_or("")
                        } else if is_russian {
                            names_ru.get(idx).copied().unwrap_or("")
                        } else {
                            names_en.get(idx).copied().unwrap_or("")
                        };
                        result.push_str(name);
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
                    // Localized day of week.
                    let days = ymd_to_days(y, m, d);
                    let dow = (days.saturating_add(1)).rem_euclid(7) as usize;
                    let days_de_short = ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"];
                    let days_de_long = [
                        "Sonntag",
                        "Montag",
                        "Dienstag",
                        "Mittwoch",
                        "Donnerstag",
                        "Freitag",
                        "Samstag",
                    ];
                    let days_es_short = ["dom", "lun", "mar", "mié", "jue", "vie", "sáb"];
                    let days_es_long = [
                        "domingo",
                        "lunes",
                        "martes",
                        "miércoles",
                        "jueves",
                        "viernes",
                        "sábado",
                    ];
                    let days_ru_short = ["вс", "пн", "вт", "ср", "чт", "пт", "сб"];
                    let days_ru_long = [
                        "воскресенье",
                        "понедельник",
                        "вторник",
                        "среда",
                        "четверг",
                        "пятница",
                        "суббота",
                    ];
                    let days_en_short = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
                    let days_en_long = [
                        "Sunday",
                        "Monday",
                        "Tuesday",
                        "Wednesday",
                        "Thursday",
                        "Friday",
                        "Saturday",
                    ];
                    let idx = dow % 7;
                    if count <= 3 {
                        let name = if is_german {
                            days_de_short.get(idx).copied().unwrap_or("")
                        } else if is_spanish {
                            days_es_short.get(idx).copied().unwrap_or("")
                        } else if is_russian {
                            days_ru_short.get(idx).copied().unwrap_or("")
                        } else {
                            days_en_short.get(idx).copied().unwrap_or("")
                        };
                        result.push_str(name);
                    } else {
                        let name = if is_german {
                            days_de_long.get(idx).copied().unwrap_or("")
                        } else if is_spanish {
                            days_es_long.get(idx).copied().unwrap_or("")
                        } else if is_russian {
                            days_ru_long.get(idx).copied().unwrap_or("")
                        } else {
                            days_en_long.get(idx).copied().unwrap_or("")
                        };
                        result.push_str(name);
                    }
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
                    result.push_str(if h < 12 { "AM" } else { "PM" });
                }
                'z' | 'v' => {
                    let total_mins = tz_offset_mins.unwrap_or(0);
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
                    let total_mins = tz_offset_mins.unwrap_or(0);
                    if count == 1 {
                        if total_mins == 0 {
                            result.push_str("gmt");
                        } else {
                            result.push_str("unk");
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
                    let total_mins = tz_offset_mins.unwrap_or(0);
                    let abs_mins = total_mins.abs() % 60;
                    let abs_hours = total_mins.abs() / 60;
                    let sign = if total_mins < 0 { '-' } else { '+' };
                    if count < 4 {
                        use core::fmt::Write;
                        let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
                    }
                }
                'X' => {
                    let total_mins = tz_offset_mins.unwrap_or(0);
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
                        } else if count == 2 {
                            let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                        } else {
                            let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                        }
                    }
                }
                'x' => {
                    let total_mins = tz_offset_mins.unwrap_or(0);
                    let abs_mins = total_mins.abs() % 60;
                    let abs_hours = total_mins.abs() / 60;
                    let sign = if total_mins < 0 { '-' } else { '+' };
                    if count == 1 {
                        use core::fmt::Write;
                        let _ = write!(result, "{}{:02}", sign, abs_hours);
                    } else if count == 2 {
                        use core::fmt::Write;
                        let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                    } else {
                        use core::fmt::Write;
                        let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                    }
                }
                _ => {
                    for _ in 0..count {
                        result.push(ch);
                    }
                }
            }
        } else {
            result.push(ch);
            i = i.saturating_add(1);
        }
    }

    Ok(result)
}
