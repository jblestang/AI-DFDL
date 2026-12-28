//! Stage 2 calendar field reconciliation, validation/rollover, DST resolution, and ISO formatting.

extern crate alloc;
use alloc::string::String;

use super::pattern_scan::ParsedCalendarFields;
use super::timezone::normalize_calendar_tz_for_date_at_hms;
use super::{
    checked_ymd_to_days, days_in_month, days_to_ymd, first_day_to_iso, format_iso_year,
    is_leap_year, CalendarParseOpts, DfdlSimpleType,
};
use dfdl_sir::types::{CalendarCheckPolicy, CalendarFirstDayOfWeek};

/// Reconciled year/era accumulator produced by Stage 2a ([`reconcile_calendar_year`]).
struct YearContext {
    y: i32,
    week_year: Option<i32>,
    parsed_year_explicit: bool,
    fdow_iso: i64,
    tdow_iso: i64,
    days_first_wk: i64,
}

/// Normalized civil date/time components produced by Stage 2e ([`normalize_and_validate_calendar`]).
struct CivilComponents {
    y: i32,
    m: u32,
    d: u32,
    h: u32,
    min: u32,
    sec: u32,
}

/// Computes the epoch day on which week 1 of `yr` begins under `(fdow_iso, days_first_wk)`.
#[inline]
fn year_week1_start(yr: i64, fdow_iso: i64, days_first_wk: i64) -> Option<i64> {
    let jan1 = checked_ymd_to_days(yr, 1, 1)?;
    let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
    let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
    if 7i64.saturating_sub(offset) >= days_first_wk {
        jan1.checked_sub(offset)
    } else {
        jan1.checked_sub(offset)?.checked_add(7)
    }
}

/// Computes the epoch day on which week 1 of month `(yr, m_val)` begins.
#[inline]
fn month_week1_start(yr: i64, m_val: usize, fdow_iso: i64, days_first_wk: i64) -> Option<i64> {
    let m1 = checked_ymd_to_days(yr, m_val, 1)?;
    let m1_dow = m1.rem_euclid(7).saturating_add(1);
    let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
    if 7i64.saturating_sub(offset) >= days_first_wk {
        m1.checked_sub(offset)
    } else {
        m1.checked_sub(offset)?.checked_add(7)
    }
}

/// Reconciles Stage 1 accumulators into a canonical XML Schema lexical string (Stages 2a–2h).
pub(super) fn resolve_calendar_fields_to_iso(
    fields: ParsedCalendarFields<'_>,
    simple_type: DfdlSimpleType,
    check_policy: CalendarCheckPolicy,
    first_day_of_week: CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    let mut fields = fields;
    // Stage 2a: Reconcile era (`G`), calendar year (`y`), week-year (`Y`), and extended year (`u`).
    let mut yctx = reconcile_calendar_year(&fields, check_policy, first_day_of_week, opts)?;
    // Stages 2b–2c: Apply Julian day (`g`), synthesize missing day from `D`/`w`/`W`/`F`/`E`, and check quarter.
    let derived_from_wom_prev_month =
        resolve_calendar_date_fields(&mut fields, &mut yctx, check_policy)?;

    // Ensure the pattern consumed the entire input (allowing trailing whitespace unless `strict_no_trim`).
    if fields.strict_no_trim {
        if !fields.text.is_empty() {
            return None;
        }
    } else if !fields.text.trim().is_empty() {
        return None;
    }

    // Stage 2d: Resolve AM/PM hour markers and decompose/cross-check milliseconds-in-day (`A`).
    resolve_calendar_time_fields(&mut fields, check_policy)?;

    // Stages 2e–2f: Normalize (Lax) or strictly validate civil/clock bounds and week-based fields.
    let civil =
        normalize_and_validate_calendar(&fields, &yctx, check_policy, derived_from_wom_prev_month)?;

    // Stage 2g: Resolve timezone offset using final civil timestamp and DST settings.
    let tz_str = resolve_calendar_timezone(&fields, &civil, simple_type, check_policy, opts)?;

    // Stage 2h: Format canonical XML Schema lexical representation.
    let y_fmt = format_iso_year(civil.y);
    match simple_type {
        DfdlSimpleType::Date => Some(alloc::format!(
            "{}-{:02}-{:02}{}",
            y_fmt,
            civil.m,
            civil.d,
            tz_str
        )),
        DfdlSimpleType::DateTime => Some(alloc::format!(
            "{}-{:02}-{:02}T{:02}:{:02}:{:02}{}{}",
            y_fmt,
            civil.m,
            civil.d,
            civil.h,
            civil.min,
            civil.sec,
            fields.frac_str,
            tz_str
        )),
        DfdlSimpleType::Time => Some(alloc::format!(
            "{:02}:{:02}:{:02}{}{}",
            civil.h,
            civil.min,
            civil.sec,
            fields.frac_str,
            tz_str
        )),
        _ => None,
    }
}

/// Stage 2a: Reconciles era (`G`), calendar year (`y`/`r`), week-year (`Y`), extended year (`u`),
/// and preliminary quarter bounds.
fn reconcile_calendar_year(
    fields: &ParsedCalendarFields<'_>,
    check_policy: CalendarCheckPolicy,
    first_day_of_week: CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<YearContext> {
    let parsed_year_explicit = fields.year.is_some() || fields.ext_year.is_some();
    if fields.has_era_token
        && check_policy == CalendarCheckPolicy::Strict
        && (fields.year.is_some_and(|yv| yv <= 0) || fields.week_year.is_some_and(|wy| wy <= 0))
    {
        return None;
    }
    // Historical BC has no year 0: 1 BC -> astronomical 0, 2 BC -> -1.
    let era_year = match fields.year {
        Some(yv) if fields.is_bc => Some(1i32.checked_sub(yv)?),
        other => other,
    };
    let week_year = match fields.week_year {
        Some(wy) if fields.is_bc => Some(1i32.checked_sub(wy)?),
        other => other,
    };
    if let Some(uv) = fields.ext_year {
        if fields.has_era_token
            && check_policy == CalendarCheckPolicy::Strict
            && ((fields.is_bc && uv > 0) || (!fields.is_bc && uv <= 0))
        {
            return None;
        }
        if let Some(ey) = era_year {
            if check_policy == CalendarCheckPolicy::Strict && ey != uv {
                return None;
            }
        }
    }
    let y = fields.ext_year.or(era_year).or(week_year).unwrap_or(1970);

    if let Some(q) = fields.quarter {
        if !(1..=4).contains(&q) {
            return None;
        }
        if let Some(pm) = fields.month {
            if check_policy == CalendarCheckPolicy::Strict
                && (1..=12).contains(&pm)
                && pm
                    .saturating_sub(1)
                    .checked_div(3)
                    .unwrap_or(0)
                    .saturating_add(1)
                    != q
            {
                return None;
            }
        }
    }

    let fdow_iso = first_day_to_iso(first_day_of_week);
    let tdow_iso = i64::from(fields.target_dow.unwrap_or(fdow_iso as u32));
    let days_first_wk = i64::from(opts.days_in_first_week.clamp(1, 7));

    Some(YearContext {
        y,
        week_year,
        parsed_year_explicit,
        fdow_iso,
        tdow_iso,
        days_first_wk,
    })
}

/// Stages 2b–2c: Resolves Julian day (`g`), cross-checks explicit `(month, day)` against `D`,
/// synthesizes missing `day` from `D`/`w`/`W`/`F`/`E`, and finalizes quarter (`Q`/`q`).
///
/// Returns `Ok(true)` (`Some(true)`) when `week_of_month == 1` spilled into the preceding month.
fn resolve_calendar_date_fields(
    fields: &mut ParsedCalendarFields<'_>,
    yctx: &mut YearContext,
    check_policy: CalendarCheckPolicy,
) -> Option<bool> {
    // Stage 2b: Convert Modified Julian Day (`g`) into proleptic `(year, month, day)`.
    if let Some(jd) = fields.julian_day {
        const ICU_JULIAN_DAY_OFFSET: i64 = 1_721_426;
        let jd_days = jd.checked_sub(ICU_JULIAN_DAY_OFFSET)?;
        let (jy, jm, jday) = days_to_ymd(jd_days);
        let jy_i32 = i32::try_from(jy).ok()?;
        if yctx.parsed_year_explicit {
            if check_policy == CalendarCheckPolicy::Strict && yctx.y != jy_i32 {
                return None;
            }
        } else {
            yctx.y = jy_i32;
        }
        if let Some(pm) = fields.month {
            if check_policy == CalendarCheckPolicy::Strict && pm != jm as u32 {
                return None;
            }
        } else {
            fields.month = Some(jm as u32);
        }
        if let Some(pd) = fields.day {
            if check_policy == CalendarCheckPolicy::Strict && pd != jday as u32 {
                return None;
            }
        } else {
            fields.day = Some(jday as u32);
        }
    }

    // In Strict mode, verify explicit `(month, day)` agrees with an explicit day-of-year (`D`).
    if let (Some(pd), Some(doy)) = (fields.day, fields.day_of_year) {
        if check_policy == CalendarCheckPolicy::Strict {
            let max_doy = if is_leap_year(i64::from(yctx.y)) {
                366
            } else {
                365
            };
            if !(1..=max_doy).contains(&doy) {
                return None;
            }
            let m_chk = fields.month.unwrap_or(1);
            if !(1..=12).contains(&m_chk)
                || !(1..=days_in_month(i64::from(yctx.y), m_chk as usize)).contains(&i64::from(pd))
            {
                return None;
            }
            let md_days = checked_ymd_to_days(i64::from(yctx.y), m_chk as usize, i64::from(pd))?;
            let jan1_days = checked_ymd_to_days(i64::from(yctx.y), 1, 1)?;
            let actual_doy = md_days.saturating_sub(jan1_days).saturating_add(1);
            if actual_doy != i64::from(doy) {
                return None;
            }
        }
    }

    // Stage 2c: Synthesize missing `day` from `D -> w -> W -> F -> target_dow`.
    let mut derived_from_wom_prev_month = false;
    if fields.day.is_none() {
        let base_month = || {
            fields
                .month
                .or_else(|| {
                    fields
                        .quarter
                        .map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1))
                })
                .unwrap_or(1) as usize
        };
        if let Some(doy) = fields.day_of_year {
            let max_doy = if is_leap_year(i64::from(yctx.y)) {
                366
            } else {
                365
            };
            if check_policy == CalendarCheckPolicy::Strict && !(1..=max_doy).contains(&doy) {
                return None;
            }
            let total_days = checked_ymd_to_days(i64::from(yctx.y), 1, i64::from(doy))?;
            let (dy, dm, dd) = days_to_ymd(total_days);
            if check_policy == CalendarCheckPolicy::Strict {
                if let Some(pm) = fields.month {
                    if pm != dm as u32 {
                        return None;
                    }
                }
            }
            yctx.y = i32::try_from(dy).ok()?;
            fields.month = Some(dm as u32);
            fields.day = Some(dd as u32);
        } else if let Some(wk) = fields.week_of_year {
            if check_policy == CalendarCheckPolicy::Strict && !(1..=53).contains(&wk) {
                return None;
            }
            let anchor_y = yctx.week_year.unwrap_or(yctx.y);
            let week1_start =
                year_week1_start(i64::from(anchor_y), yctx.fdow_iso, yctx.days_first_wk)?;
            if check_policy == CalendarCheckPolicy::Strict && wk == 53 {
                let next_w1_start = year_week1_start(
                    i64::from(anchor_y).saturating_add(1),
                    yctx.fdow_iso,
                    yctx.days_first_wk,
                )?;
                if week1_start.checked_add(52 * 7)? >= next_w1_start {
                    return None;
                }
            }
            let dow_delta = yctx.tdow_iso.saturating_sub(yctx.fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            if check_policy == CalendarCheckPolicy::Strict {
                if yctx.week_year.is_some() && yctx.parsed_year_explicit && i64::from(yctx.y) != wy
                {
                    return None;
                }
                if let Some(pm) = fields.month {
                    if pm != wm as u32 {
                        return None;
                    }
                }
            }
            yctx.y = i32::try_from(wy).ok()?;
            fields.month = Some(wm as u32);
            fields.day = Some(wd as u32);
        } else if let Some(wk) = fields.week_of_month {
            if check_policy == CalendarCheckPolicy::Strict && wk > 6 {
                return None;
            }
            let m_val = base_month();
            let m1 = checked_ymd_to_days(i64::from(yctx.y), m_val, 1)?;
            let week1_start =
                month_week1_start(i64::from(yctx.y), m_val, yctx.fdow_iso, yctx.days_first_wk)?;
            if check_policy == CalendarCheckPolicy::Strict && wk == 0 && week1_start <= m1 {
                return None;
            }
            let dow_delta = yctx.tdow_iso.saturating_sub(yctx.fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            if check_policy == CalendarCheckPolicy::Strict && wm != m_val {
                if fields.target_dow.is_some() || wk != 1 {
                    return None;
                }
                derived_from_wom_prev_month = true;
            }
            yctx.y = i32::try_from(wy).ok()?;
            fields.month = Some(wm as u32);
            fields.day = Some(wd as u32);
        } else if let Some(ordinal) = fields.dow_in_month {
            if check_policy == CalendarCheckPolicy::Strict && !(1..=5).contains(&ordinal) {
                return None;
            }
            let m_val = base_month();
            let m1 = checked_ymd_to_days(i64::from(yctx.y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let first_match =
                1i64.saturating_add(yctx.tdow_iso.saturating_sub(m1_dow).rem_euclid(7));
            let day_num =
                first_match.saturating_add(i64::from(ordinal).saturating_sub(1).checked_mul(7)?);
            if check_policy == CalendarCheckPolicy::Strict
                && day_num > days_in_month(i64::from(yctx.y), m_val)
            {
                return None;
            }
            let target_days = checked_ymd_to_days(i64::from(yctx.y), m_val, day_num)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            if check_policy == CalendarCheckPolicy::Strict {
                if let Some(pm) = fields.month {
                    if pm != wm as u32 {
                        return None;
                    }
                }
            }
            yctx.y = i32::try_from(wy).ok()?;
            fields.month = Some(wm as u32);
            fields.day = Some(wd as u32);
        } else if let Some(tdow) = fields.target_dow {
            let m_val = base_month();
            for d_cand in 1..=7 {
                let days = checked_ymd_to_days(i64::from(yctx.y), m_val, i64::from(d_cand))?;
                let dow = days.rem_euclid(7).saturating_add(1);
                if dow as u32 == tdow {
                    fields.day = Some(d_cand);
                    break;
                }
            }
        }
    }

    // Deferred quarter cross-check / synthesis after `g`/`D`/`w`/`W`/`F` resolved `month`.
    if let Some(q) = fields.quarter {
        if let Some(rm) = fields.month {
            if check_policy == CalendarCheckPolicy::Strict
                && (1..=12).contains(&rm)
                && rm
                    .saturating_sub(1)
                    .checked_div(3)
                    .unwrap_or(0)
                    .saturating_add(1)
                    != q
            {
                return None;
            }
        } else {
            fields.month = Some(q.saturating_sub(1).saturating_mul(3).saturating_add(1));
        }
    }

    Some(derived_from_wom_prev_month)
}

/// Stage 2d: Resolves 12h/24h AM/PM hour markers and decomposes/cross-checks milliseconds-in-day (`A`).
fn resolve_calendar_time_fields(
    fields: &mut ParsedCalendarFields<'_>,
    check_policy: CalendarCheckPolicy,
) -> Option<()> {
    if let Some(mut hh) = fields.hour {
        if fields.has_ampm {
            match fields.hour_kind {
                Some('H') => {
                    if fields.ampm_after_hour {
                        hh = if fields.is_pm { 12 } else { 0 };
                    }
                }
                Some('K') => {
                    if fields.is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                Some('h') => {
                    if hh == 12 {
                        hh = 0;
                    }
                    if fields.is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                _ => {
                    if fields.is_pm && hh < 12 {
                        hh = hh.saturating_add(12);
                    }
                }
            }
        } else if fields.hour_kind == Some('h') && hh == 12 {
            hh = 0;
        }
        fields.hour = Some(hh);
    }

    if let Some(a_ms) = fields.ms_in_day {
        if check_policy == CalendarCheckPolicy::Strict && a_ms >= 86_400_000 {
            return None;
        }
        let ah = a_ms.checked_div(3_600_000).unwrap_or(0);
        let rem_h = a_ms.checked_rem(3_600_000).unwrap_or(0);
        let amin = rem_h.checked_div(60_000).unwrap_or(0);
        let rem_m = rem_h.checked_rem(60_000).unwrap_or(0);
        let asec = rem_m.checked_div(1_000).unwrap_or(0);
        let ams = rem_m.checked_rem(1_000).unwrap_or(0);
        if fields.hour.is_none() {
            if fields.has_ampm
                && check_policy == CalendarCheckPolicy::Strict
                && (ah >= 12) != fields.is_pm
            {
                return None;
            }
            fields.hour = Some(ah);
        } else if check_policy == CalendarCheckPolicy::Strict && fields.hour != Some(ah) {
            return None;
        }
        if fields.minute.is_none() {
            fields.minute = Some(amin);
        } else if check_policy == CalendarCheckPolicy::Strict && fields.minute != Some(amin) {
            return None;
        }
        if fields.second.is_none() {
            fields.second = Some(asec);
        } else if check_policy == CalendarCheckPolicy::Strict && fields.second != Some(asec) {
            return None;
        }
        if !fields.has_frac_sec {
            if ams > 0 {
                fields.frac_str = alloc::format!(".{:03}000", ams);
            }
        } else if check_policy == CalendarCheckPolicy::Strict {
            let f_ms = if fields.frac_str.is_empty() {
                0
            } else {
                fields
                    .frac_str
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
    Some(())
}

/// Stages 2e–2f: Normalizes overflowing components (Lax) or validates civil, clock, weekday, and
/// week-based invariants (Strict).
fn normalize_and_validate_calendar(
    fields: &ParsedCalendarFields<'_>,
    yctx: &YearContext,
    check_policy: CalendarCheckPolicy,
    derived_from_wom_prev_month: bool,
) -> Option<CivilComponents> {
    let m = fields.month.unwrap_or(1);
    let d = fields.day.unwrap_or(1);
    let h = match fields.hour {
        Some(hh) => hh,
        None => {
            if fields.has_ampm && fields.is_pm {
                12
            } else {
                0
            }
        }
    };
    let min = fields.minute.unwrap_or(0);
    let sec = fields.second.unwrap_or(0);

    let civil = if check_policy == CalendarCheckPolicy::Lax {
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
            (yctx.y.checked_add(add_y)?, rem_m)
        } else {
            (yctx.y, m)
        };
        let total_days =
            checked_ymd_to_days(i64::from(y_from_m), m_from_m as usize, i64::from(total_d))?;
        let (ry, rm, rd) = days_to_ymd(total_days);
        CivilComponents {
            y: i32::try_from(ry).ok()?,
            m: rm as u32,
            d: rd as u32,
            h: h_norm,
            min: m_norm,
            sec: s_norm,
        }
    } else {
        if !(1..=12).contains(&m)
            || !(1..=days_in_month(i64::from(yctx.y), m as usize)).contains(&i64::from(d))
        {
            return None;
        }
        if let Some(tdow) = fields.target_dow {
            let actual_days = checked_ymd_to_days(i64::from(yctx.y), m as usize, i64::from(d))?;
            let actual_dow = actual_days.rem_euclid(7).saturating_add(1) as u32;
            if actual_dow != tdow {
                return None;
            }
        }
        if h > 23 || min > 59 || sec > 59 {
            return None;
        }
        CivilComponents {
            y: yctx.y,
            m,
            d,
            h,
            min,
            sec,
        }
    };

    // Stage 2f: Verify week-based fields (`Y`, `w`, `W`, `F`) against resolved date in Strict mode.
    if check_policy == CalendarCheckPolicy::Strict {
        let res_days =
            checked_ymd_to_days(i64::from(civil.y), civil.m as usize, i64::from(civil.d))?;
        let w1_curr = year_week1_start(i64::from(civil.y), yctx.fdow_iso, yctx.days_first_wk)?;
        let w1_next = year_week1_start(
            i64::from(civil.y).saturating_add(1),
            yctx.fdow_iso,
            yctx.days_first_wk,
        )?;
        let (actual_wy, actual_woy) = if res_days >= w1_next {
            (
                i64::from(civil.y).saturating_add(1),
                res_days
                    .saturating_sub(w1_next)
                    .div_euclid(7)
                    .saturating_add(1),
            )
        } else if res_days < w1_curr {
            let w1_prev = year_week1_start(
                i64::from(civil.y).saturating_sub(1),
                yctx.fdow_iso,
                yctx.days_first_wk,
            )?;
            (
                i64::from(civil.y).saturating_sub(1),
                res_days
                    .saturating_sub(w1_prev)
                    .div_euclid(7)
                    .saturating_add(1),
            )
        } else {
            (
                i64::from(civil.y),
                res_days
                    .saturating_sub(w1_curr)
                    .div_euclid(7)
                    .saturating_add(1),
            )
        };
        if let Some(wy_parsed) = yctx.week_year {
            if i64::from(wy_parsed) != actual_wy {
                return None;
            }
        }
        if let Some(wk) = fields.week_of_year {
            if !(1..=53).contains(&wk) || i64::from(wk) != actual_woy {
                return None;
            }
        }
        if let Some(wom) = fields.week_of_month {
            if !derived_from_wom_prev_month {
                let mw1 = month_week1_start(
                    i64::from(civil.y),
                    civil.m as usize,
                    yctx.fdow_iso,
                    yctx.days_first_wk,
                )?;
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
        if let Some(ord) = fields.dow_in_month {
            let actual_ord = i64::from(civil.d)
                .saturating_sub(1)
                .div_euclid(7)
                .saturating_add(1);
            if i64::from(ord) != actual_ord {
                return None;
            }
        }
    }

    Some(civil)
}

/// Stage 2g: Resolves the effective timezone offset at the finalized civil timestamp.
fn resolve_calendar_timezone(
    fields: &ParsedCalendarFields<'_>,
    civil: &CivilComponents,
    simple_type: DfdlSimpleType,
    check_policy: CalendarCheckPolicy,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    let (tz_y, tz_m, tz_d, tz_h, tz_min, tz_sec, tz_obs_dst, tz_reject_gap) = match simple_type {
        DfdlSimpleType::DateTime => (
            i64::from(civil.y),
            civil.m as usize,
            i64::from(civil.d),
            civil.h,
            civil.min,
            civil.sec,
            opts.calendar_observe_dst,
            check_policy == CalendarCheckPolicy::Strict,
        ),
        DfdlSimpleType::Date => (
            i64::from(civil.y),
            civil.m as usize,
            i64::from(civil.d),
            12,
            0,
            0,
            opts.calendar_observe_dst,
            false,
        ),
        _ => (2020, 1, 1, 12, 0, 0, false, false),
    };
    let dt = crate::calendar::tz::CivilDateTime {
        year: tz_y,
        month: tz_m,
        day: tz_d,
        hour: tz_h,
        minute: tz_min,
        second: tz_sec,
    };

    if fields.tz_str.is_empty() {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                return normalize_calendar_tz_for_date_at_hms(
                    dtz,
                    dt,
                    tz_obs_dst,
                    tz_reject_gap,
                    check_policy,
                );
            }
        }
        return Some(String::new());
    }
    if let Some(raw_tok) = fields.tz_raw_token {
        return normalize_calendar_tz_for_date_at_hms(
            raw_tok,
            dt,
            tz_obs_dst,
            tz_reject_gap,
            check_policy,
        );
    }
    Some(fields.tz_str.clone())
}
