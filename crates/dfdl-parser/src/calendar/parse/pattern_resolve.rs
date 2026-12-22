//! Stage 2 calendar field reconciliation, validation/rollover, DST resolution, and ISO formatting.

extern crate alloc;
use alloc::string::String;

use super::pattern_scan::ParsedCalendarFields;
use super::timezone::normalize_calendar_tz_for_date_at_hms;
use super::{
    checked_ymd_to_days, days_in_month, days_to_ymd, first_day_to_iso, format_iso_year,
    is_leap_year, CalendarParseOpts, DfdlSimpleType,
};

/// Reconciles Stage 1 accumulators into a canonical XML Schema lexical string (Stages 2a–2h).
pub(super) fn resolve_calendar_fields_to_iso(
    fields: ParsedCalendarFields<'_>,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_sir::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    let ParsedCalendarFields {
        text,
        year,
        ext_year,
        mut week_year,
        mut month,
        quarter,
        mut day,
        day_of_year,
        week_of_year,
        week_of_month,
        dow_in_month,
        target_dow,
        julian_day,
        mut hour,
        hour_kind,
        mut minute,
        mut second,
        ms_in_day,
        mut frac_str,
        has_frac_sec,
        has_ampm,
        is_pm,
        ampm_after_hour,
        is_bc,
        has_era_token,
        mut tz_str,
        tz_raw_token,
        strict_no_trim,
    } = fields;

    // Stage 2a: Reconcile era (`G`), calendar year (`y`), week-year (`Y`), and extended year (`u`).
    // Tracks whether an explicit calendar/extended year (`y`, `r`, or `u`) was parsed,
    // distinguishing it from week-year (`Y`) or omitted default `1970`.
    let parsed_year_explicit = year.is_some() || ext_year.is_some();
    // In Strict mode, era-based years (`y`, `Y`) must be strictly positive (`>= 1`) because
    // zero or negative values contradict having an explicit `AD`/`BC` era marker.
    if has_era_token
        && check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
        && (year.is_some_and(|yv| yv <= 0) || week_year.is_some_and(|wy| wy <= 0))
    {
        // Years 0 and negative values cannot coexist with an explicit AD/BC era token in Strict mode.
        return None;
    }
    // Convert BC era years into proleptic astronomical years: 1 BC -> 0, 2 BC -> -1.
    // Historical BC numbering has no year 0, whereas proleptic ISO counts 1 BC as year 0000;
    // `checked_sub` prevents signed underflow on pathological inputs near `i32::MIN`.
    let era_year = match year {
        Some(yv) if is_bc => Some(1i32.checked_sub(yv)?),
        other => other,
    };
    // Apply the identical BC conversion to `week_year` when `Y` and `G` coexist.
    week_year = match week_year {
        Some(wy) if is_bc => Some(1i32.checked_sub(wy)?),
        other => other,
    };
    // Cross-check extended proleptic year (`u`) against era (`G`) and era-adjusted `year` in Strict mode.
    if let Some(uv) = ext_year {
        // Under BC, proleptic year `'u'` must be `<= 0` (0 = 1 BC); under AD/CE, `uv >= 1`.
        if has_era_token
            && check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
            && ((is_bc && uv > 0) || (!is_bc && uv <= 0))
        {
            // Reject sign/era contradiction between `'G'` and `'u'`.
            return None;
        }
        // Reject conflicting `y` and `u` values (e.g., `"2020 2021"` with `"y u"`).
        if let Some(ey) = era_year {
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && ey != uv {
                // Reject mismatch between era-adjusted `y` and astronomical `u`.
                return None;
            }
        }
    }
    // Year resolution precedence: extended `'u'` > era-adjusted `'y'`/`'r'` > week-year `'Y'` > default `1970`.
    let mut y = ext_year.or(era_year).or(week_year).unwrap_or(1970);

    // Validate quarter bounds `[1..=4]` and preliminary consistency if `month` is already known
    // (a second check after Stage 2c catches months synthesized from `g`/`D`/`w`/`W`).
    if let Some(q) = quarter {
        // Both Strict and Lax require quarter numbers in `1..=4`.
        if !(1..=4).contains(&q) {
            return None;
        }
        if let Some(pm) = month {
            // Map 1-based month `[1..=12]` to quarter `((m - 1) / 3) + 1`.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && (1..=12).contains(&pm)
                && pm
                    .saturating_sub(1)
                    .checked_div(3)
                    .unwrap_or(0)
                    .saturating_add(1)
                    != q
            {
                // Explicit month falls outside the parsed quarter.
                return None;
            }
        }
    }

    // Stage 2b: Convert Modified Julian Day (`g`) into proleptic `(year, month, day)`.
    // Epoch day 0 in `days_to_ymd` is `0001-01-01`, which corresponds to ICU Julian Day 1,721,426.
    if let Some(jd) = julian_day {
        // Julian Day 1,721,426 == proleptic Gregorian 0001-01-01 (epoch day 0 in `iso_calendar`).
        const ICU_JULIAN_DAY_OFFSET: i64 = 1_721_426;
        // Shift ICU Julian Day into zero-based `iso_calendar` epoch days (`checked_sub` prevents overflow).
        let jd_days = jd.checked_sub(ICU_JULIAN_DAY_OFFSET)?;
        let (jy, jm, jday) = days_to_ymd(jd_days);
        // Narrow resolved 64-bit proleptic year into `i32` (returns `None` on overflow).
        let jy_i32 = i32::try_from(jy).ok()?;
        // Reject conflicts against explicit year/month/day in Strict; fill missing fields otherwise.
        if parsed_year_explicit {
            // Explicit `y`/`u` must agree with Julian-derived year under Strict policy.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && y != jy_i32 {
                return None;
            }
        } else {
            // Adopt Julian-derived year when no explicit year token was parsed (overrides `1970` default).
            y = jy_i32;
        }
        // Store into `month` and `day` accumulators, rejecting Strict contradictions.
        if let Some(pm) = month {
            // Explicit `M`/`L` must agree with Julian-derived month under Strict policy.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && pm != jm as u32 {
                return None;
            }
        } else {
            // Adopt Julian-derived month when omitted from pattern.
            month = Some(jm as u32);
        }
        if let Some(pd) = day {
            // Explicit `d` must agree with Julian-derived day under Strict policy.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && pd != jday as u32 {
                return None;
            }
        } else {
            // Adopt Julian-derived day-of-month when omitted from pattern.
            day = Some(jday as u32);
        }
    }

    // Week numbering helper bounds: `first_day_of_week` rotates week starts, `days_in_first_week` anchors week 1.
    // Precompute ISO weekday parameters for week-of-year, week-of-month, and ordinal weekday math.
    let fdow_iso = first_day_to_iso(first_day_of_week);
    // Target weekday defaults to `fdow_iso` when no weekday token (`E`/`e`/`c`) was parsed.
    let tdow_iso = i64::from(target_dow.unwrap_or(fdow_iso as u32));
    // Clamp `dfdl:calendarDaysInFirstWeek` into `[1..=7]` so week-1 offset math never panics or underflows.
    let days_first_wk = i64::from(opts.days_in_first_week.clamp(1, 7));

    // In Strict mode, verify explicit `(month, day)` agrees with an explicit day-of-year (`D`).
    // Must check `(m_chk, pd)` civil validity *before* calling `checked_ymd_to_days`, because
    // otherwise invalid dates like `2024-02-30` would fold silently onto `D=61` (`2024-03-01`).
    if let (Some(pd), Some(doy)) = (day, day_of_year) {
        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
            // Bound `doy` against 365 (common year) or 366 (leap year).
            let max_doy = if is_leap_year(i64::from(y)) { 366 } else { 365 };
            if !(1..=max_doy).contains(&doy) {
                return None;
            }
            // Validate `(m_chk, pd)` before converting to epoch days so invalid dates fail cleanly.
            let m_chk = month.unwrap_or(1);
            if !(1..=12).contains(&m_chk)
                || !(1..=days_in_month(i64::from(y), m_chk as usize)).contains(&i64::from(pd))
            {
                return None;
            }
            // Compute actual 1-based ordinal day in `y` (`md_days - jan1_days + 1`) and reject mismatches.
            let md_days = checked_ymd_to_days(i64::from(y), m_chk as usize, i64::from(pd))?;
            let jan1_days = checked_ymd_to_days(i64::from(y), 1, 1)?;
            let actual_doy = md_days.saturating_sub(jan1_days).saturating_add(1);
            if actual_doy != i64::from(doy) {
                // Explicit month/day disagrees with the supplied day-of-year (e.g. `2024-02-01` vs `D=1`).
                return None;
            }
        }
    }

    // Stage 2c: Synthesize missing `day` (and possibly `month`/`year`) from secondary date fields
    // in precedence order: `day_of_year` (`D`) -> `week_of_year` (`w`) -> `week_of_month` (`W`)
    // -> `dow_in_month` (`F`) -> `target_dow` (`E`/`e`/`c`).
    // Higher-precedence fields resolve `day` directly while Strict week/ordinal checks in Stage 2f
    // ensure any co-occurring secondary fields remain consistent.
    let had_explicit_day = day.is_some();
    // Tracks when `week_of_month == 1` spilled into the end of the prior month (exempts Stage 2f re-check).
    let mut derived_from_wom_prev_month = false;
    if day.is_none() {
        if let Some(doy) = day_of_year {
            // Compute civil date by adding `doy - 1` days to Jan 1 of `y`.
            // Strict enforces `1..=365/366`; Lax passes `doy` to `checked_ymd_to_days(y, 1, doy)` to roll over years.
            let max_doy = if is_leap_year(i64::from(y)) { 366 } else { 365 };
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && !(1..=max_doy).contains(&doy)
            {
                return None;
            }
            // `checked_ymd_to_days` normalizes `day > days_in_month` across month/year boundaries.
            let total_days = checked_ymd_to_days(i64::from(y), 1, i64::from(doy))?;
            let (dy, dm, dd) = days_to_ymd(total_days);
            // In Strict mode, ensure an explicit month matches the resolved day-of-year month.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
                if let Some(pm) = month {
                    if pm != dm as u32 {
                        return None;
                    }
                }
            }
            // Update year/month/day (in Lax mode, `doy > 365` may advance `dy` into the next year).
            y = i32::try_from(dy).ok()?;
            month = Some(dm as u32);
            day = Some(dd as u32);
        } else if let Some(wk) = week_of_year {
            // Synthesize date from week-of-year (`w`) using `first_day_of_week` and `days_in_first_week`.
            // ISO/Gregorian years have at most 53 weeks, so Strict rejects `w == 0` or `w > 53`.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && !(1..=53).contains(&wk)
            {
                return None;
            }
            // Prefer week-year (`Y`) over calendar year (`y`) when anchoring week 1,
            // since dates near Dec 31 / Jan 1 belong to `Y`'s week numbering rather than `y`'s.
            let anchor_y = week_year.unwrap_or(y);
            // Epoch day of Jan 1 in `anchor_y` (`0001-01-01` = 0 = Monday) and its 1-based ISO weekday (`1..=7`).
            let jan1 = checked_ymd_to_days(i64::from(anchor_y), 1, 1)?;
            let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
            // Days elapsed since the most recent `first_day_of_week` on or before Jan 1 (`0..=6`).
            let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            // The week containing Jan 1 contributes `7 - offset` days to `anchor_y`.
            // If `7 - offset >= days_first_wk`, that partial week is week 1 (`jan1 - offset`);
            // otherwise it belongs to the previous year's final week and week 1 starts `+7` days later.
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                jan1.checked_sub(offset)?
            } else {
                jan1.checked_sub(offset)?.checked_add(7)?
            };
            // In Strict mode, verify week 53 actually exists in `anchor_y` (a common year can have 52 or 53).
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && wk == 53 {
                // Compute week 1 start of `anchor_y + 1`; if week 53 reaches into `next_w1_start`, reject.
                let next_jan1 = checked_ymd_to_days(i64::from(anchor_y).saturating_add(1), 1, 1)?;
                let next_dow = next_jan1.rem_euclid(7).saturating_add(1);
                let next_off = next_dow.saturating_sub(fdow_iso).rem_euclid(7);
                // Apply the identical `days_first_wk` threshold to the following year's Jan 1 week.
                let next_w1_start = if 7i64.saturating_sub(next_off) >= days_first_wk {
                    next_jan1.checked_sub(next_off)?
                } else {
                    next_jan1.checked_sub(next_off)?.checked_add(7)?
                };
                // Week 53 starts at `week1_start + 52 * 7`; if it collides with `next_w1_start`, `anchor_y` has 52 weeks.
                if week1_start.checked_add(52 * 7)? >= next_w1_start {
                    return None;
                }
            }
            // Compute day count of `target_dow` relative to `fdow_iso` in `0..=6`
            // (zero when no explicit weekday was parsed since `tdow_iso` defaulted to `fdow_iso`),
            // then cast `wk` to `i64` *before* subtracting `1` so `wk == 0` in Lax becomes `-1` week.
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            // Offset `(wk - 1)` weeks (or `-1` week when `wk == 0` in Lax mode) from `week1_start`.
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            // Convert resolved epoch day back to proleptic Gregorian `(wy, wm, wd)`.
            let (wy, wm, wd) = days_to_ymd(target_days);
            // Cross-check resolved year/month against explicit `y` and `month` in Strict mode.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
                // Reject when both `Y` and `y` were explicitly supplied and disagree with `wy`
                // (e.g. a calendar date whose week-year shifts by +-1 near Jan 1).
                if week_year.is_some() && parsed_year_explicit && i64::from(y) != wy {
                    return None;
                }
                // Reject when an explicit month `M`/`L` does not contain the synthesized week/day.
                if let Some(pm) = month {
                    if pm != wm as u32 {
                        return None;
                    }
                }
            }
            // Commit synthesized civil year, month, and day.
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(wk) = week_of_month {
            // Synthesize date from week-of-month (`W`), anchored to the 1st of the target month.
            // No month can span more than 6 calendar weeks (max 31 days starting at end of a 7-day week).
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && wk > 6 {
                return None;
            }
            // Resolve base month from explicit `month`, quarter start month, or January.
            let m_val = month
                .or_else(|| {
                    quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1))
                })
                .unwrap_or(1) as usize;
            // Find the start of week 1 relative to the 1st day of `m_val`.
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            // If `7 - offset >= days_first_wk`, the 1st's week qualifies as week 1 and starts at `m1 - offset`;
            // otherwise week 1 starts `+7` days later and days `[m1 .. week1_start)` form week 0.
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                m1.checked_sub(offset)?
            } else {
                m1.checked_sub(offset)?.checked_add(7)?
            };
            // Week 0 only exists in Strict mode when the 1st falls strictly after week 1's prior boundary,
            // i.e. when `week1_start > m1`.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && wk == 0
                && week1_start <= m1
            {
                return None;
            }
            // Step `(wk - 1)` weeks (widening `wk` to `i64` before subtracting `1` so week 0 shifts `-7` days)
            // plus the weekday delta inside that week (`0..=6`).
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            // Week 1 starting before the 1st may spill into the preceding month when no weekday was given.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && wm != m_val {
                // Spillover is only valid for week 1 without an explicit weekday token; explicit `E`
                // combined with an out-of-month `W` indicates a mismatch.
                if target_dow.is_some() || wk != 1 {
                    return None;
                }
                // Remember that `wm` is the prior month so Stage 2f does not re-check `wom == 1` against `wm`.
                derived_from_wom_prev_month = true;
            }
            // Commit synthesized civil year, month, and day.
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(ordinal) = dow_in_month {
            // Synthesize date from Nth weekday in month (`F`, e.g. 2nd Tuesday -> `1 + delta + 7*(N-1)`).
            // Reject `F == 0` or `F >= 6` in Strict mode because any month (`<= 31` days) has at most 5 of each weekday.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && !(1..=5).contains(&ordinal)
            {
                return None;
            }
            // Anchor on explicit month, quarter start month, or January.
            let m_val = month
                .or_else(|| {
                    quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1))
                })
                .unwrap_or(1) as usize;
            // Compute 1-based ISO weekday of day 1 of `m_val`.
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            // Distance from the 1st of the month to the first `tdow_iso` (`0..=6`) yields `first_match` in `1..=7`,
            // then step `(ordinal - 1)` weeks of 7 days to locate the Nth occurrence in the month.
            let first_match = 1i64.saturating_add(tdow_iso.saturating_sub(m1_dow).rem_euclid(7));
            let day_num =
                first_match.saturating_add(i64::from(ordinal).saturating_sub(1).saturating_mul(7));
            // Reject 5th weekday occurrences that exceed the target month's length in Strict mode
            // (e.g. 5th Monday in a 28-day February).
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && day_num > days_in_month(i64::from(y), m_val)
            {
                return None;
            }
            // Convert `(y, m_val, day_num)` via epoch days (allows Lax overflow into next month).
            let target_days = checked_ymd_to_days(i64::from(y), m_val, day_num)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            // In Strict mode, an explicit month must match the resolved month.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
                if let Some(pm) = month {
                    if pm != wm as u32 {
                        // Explicit month contradicted computed Nth-weekday occurrence.
                        return None;
                    }
                }
            }
            // Commit synthesized civil year, month, and day.
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(tdow) = target_dow {
            // When only a weekday is provided without day/week, pick its first occurrence in days `1..=7`.
            let m_val = month
                .or_else(|| {
                    quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1))
                })
                .unwrap_or(1);
            // Scan the first 7 consecutive days of `m_val`; by pigeonhole principle one matches `tdow`.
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

    // Defer quarter cross-check / synthesis until after `g`/`D`/`w`/`W`/`F` have resolved `month`.
    if let Some(q) = quarter {
        if let Some(rm) = month {
            // Verify resolved month belongs to quarter `q` when Strict mode is enabled.
            if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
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
            // Synthesize first month of the quarter (`Q1 -> 1`, `Q2 -> 4`, `Q3 -> 7`, `Q4 -> 10`).
            month = Some(q.saturating_sub(1).saturating_mul(3).saturating_add(1));
        }
    }

    // Ensure the pattern consumed the entire input (allowing trailing whitespace unless `strict_no_trim`).
    if strict_no_trim {
        // Under Strict + `TextTrimKind::None`, even trailing whitespace is rejected.
        if !text.is_empty() {
            return None;
        }
    } else if !text.trim().is_empty() {
        // Otherwise allow trailing whitespace only, rejecting unconsumed content.
        return None;
    }

    // Resolve 12-hour vs 24-hour AM/PM fields before cross-checking against milliseconds-in-day (`A`).
    if let Some(mut hh) = hour {
        if has_ampm {
            match hour_kind {
                Some('H') => {
                    // ICU4J `SimpleDateFormat` parity: if `'a'` appeared *after* 24-hour `'H'`, `'a'`
                    // overwrites `hh` with noon (`12`) or midnight (`0`); earlier `'a'` leaves `'H'` intact.
                    if ampm_after_hour {
                        hh = if is_pm { 12 } else { 0 };
                    }
                }
                Some('K') => {
                    // `K` is 0..=11: add 12 for PM (`0 PM` -> `12`, `11 PM` -> `23`).
                    if is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                Some('h') => {
                    // `h` is 1..=12: normalize `12` to `0` first (`12 AM` -> `00`), then shift `+12` for PM (`12 PM` -> `12`).
                    if hh == 12 {
                        hh = 0;
                    }
                    if is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                _ => {
                    // Fallback (`k` or unspecified): shift hours `< 12` by `+12` when PM is set.
                    if is_pm && hh < 12 {
                        hh = hh.saturating_add(12);
                    }
                }
            }
        } else if hour_kind == Some('h') && hh == 12 {
            // Without an explicit AM/PM marker, ICU `'hh'` defaults `12` to AM (`00:xx`).
            hh = 0;
        }
        // Write back AM/PM-adjusted 24-hour value for Stage 2d/2e.
        hour = Some(hh);
    }

    // Stage 2d: Decompose milliseconds-in-day (`A`) into `(hour, minute, second, ms)` and
    // cross-check against any explicitly parsed time components in Strict mode.
    // In Lax mode, `A >= 86_400_000` produces `ah >= 24` which Stage 2e rolls forward into extra days.
    if let Some(a_ms) = ms_in_day {
        // Strict mode requires `A` to fall within a single 24-hour day (`0..=86_399_999` ms).
        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && a_ms >= 86_400_000 {
            return None;
        }
        // Decompose `a_ms` via integer division by 3,600,000 ms/hr, 60,000 ms/min, and 1,000 ms/sec.
        let ah = a_ms.checked_div(3_600_000).unwrap_or(0);
        let rem_h = a_ms.checked_rem(3_600_000).unwrap_or(0);
        let amin = rem_h.checked_div(60_000).unwrap_or(0);
        let rem_m = rem_h.checked_rem(60_000).unwrap_or(0);
        let asec = rem_m.checked_div(1_000).unwrap_or(0);
        let ams = rem_m.checked_rem(1_000).unwrap_or(0);
        // Reconcile `ah` with explicit `hour` and `is_pm` flag.
        if hour.is_none() {
            // Reject when an explicit AM/PM marker disagrees with the 24-hour half of `ah`.
            if has_ampm
                && check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
                && (ah >= 12) != is_pm
            {
                return None;
            }
            hour = Some(ah);
        } else if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict && hour != Some(ah) {
            // Explicit hour token contradicted milliseconds-in-day (`A`).
            return None;
        }
        // Reconcile `amin` and `asec` against explicit `minute` and `second`.
        if minute.is_none() {
            // Adopt derived minute when no explicit `'m'` field was present.
            minute = Some(amin);
        } else if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
            && minute != Some(amin)
        {
            // Explicit minute token contradicted milliseconds-in-day (`A`).
            return None;
        }
        if second.is_none() {
            // Adopt derived second when no explicit `'s'` field was present.
            second = Some(asec);
        } else if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict
            && second != Some(asec)
        {
            // Explicit second token contradicted milliseconds-in-day (`A`).
            return None;
        }
        // Synthesize fractional seconds from `ams` or verify agreement with parsed `'S'` digits.
        if !has_frac_sec {
            // Only emit `.mmm000` fractional suffix when milliseconds are non-zero.
            if ams > 0 {
                frac_str = alloc::format!(".{:03}000", ams);
            }
        } else if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
            // Extract parsed millisecond prefix from `frac_str` (`".mmm000"`) and compare to `ams`.
            // Note: when `'S'` parsed all zeros (`.000`), `frac_str` was intentionally left empty, so `f_ms == 0`.
            let f_ms = if frac_str.is_empty() {
                0
            } else {
                frac_str
                    .trim_start_matches('.')
                    .get(..3)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0)
            };
            // Reject when explicit `'S'` fractional milliseconds differ from `a_ms % 1000`.
            if f_ms != ams {
                return None;
            }
        }
    }

    // Apply ICU defaults for any omitted date/time components (`1` for month/day, `0`/`12` for hour).
    let m = month.unwrap_or(1);
    let d = day.unwrap_or(1);

    // If only day-period `'a'` appeared without an hour field, PM defaults to `12:00` and AM to `00:00`.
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

    // Stage 2e: Normalize overflowing fields in Lax mode, or strictly validate ranges and weekday.
    let (res_y, res_m, res_d, res_h, res_min, res_sec) =
        if check_policy == dfdl_sir::types::CalendarCheckPolicy::Lax {
            // Carry seconds -> minutes -> hours -> days, and excess months -> years.
            let extra_min = sec.checked_div(60).unwrap_or(0);
            // Remainder seconds in `0..=59`.
            let s_norm = sec.checked_rem(60).unwrap_or(0);

            // Carry minute overflow into hours using checked addition (`None` on `u32` overflow).
            let total_min = min.checked_add(extra_min)?;
            let extra_hr = total_min.checked_div(60).unwrap_or(0);
            // Remainder minutes in `0..=59`.
            let m_norm = total_min.checked_rem(60).unwrap_or(0);

            // Carry hour overflow into full 24-hour days.
            let total_hr = h.checked_add(extra_hr)?;
            let extra_days = total_hr.checked_div(24).unwrap_or(0);
            // Remainder hours in `0..=23`.
            let h_norm = total_hr.checked_rem(24).unwrap_or(0);

            // Fold overflowing months (`> 12`) into years before calling `checked_ymd_to_days`,
            // which validates month range and then folds `total_d` overflow across calendar boundaries.
            let total_d = d.checked_add(extra_days)?;
            let (y_from_m, m_from_m) = if m > 12 {
                // Convert 1-based month into 0-based `m_zero` so `/ 12` and `% 12 + 1` carry cleanly.
                let m_zero = m.saturating_sub(1);
                let add_y = i32::try_from(m_zero.checked_div(12).unwrap_or(0)).ok()?;
                let rem_m = m_zero.checked_rem(12).unwrap_or(0).saturating_add(1);
                (y.checked_add(add_y)?, rem_m)
            } else {
                // Month is `<= 12` (`0` carries back to prior December inside `checked_ymd_to_days`).
                (y, m)
            };

            // Convert normalized `(y_from_m, m_from_m, total_d)` to epoch days and back to fold day overflow.
            let total_days =
                checked_ymd_to_days(i64::from(y_from_m), m_from_m as usize, i64::from(total_d))?;
            let (ry, rm, rd) = days_to_ymd(total_days);
            (
                i32::try_from(ry).ok()?,
                rm as u32,
                rd as u32,
                h_norm,
                m_norm,
                s_norm,
            )
        } else {
            // Strict mode: verify civil calendar bounds, weekday agreement, and HMS bounds.
            if !(1..=12).contains(&m)
                || !(1..=days_in_month(i64::from(y), m as usize)).contains(&i64::from(d))
            {
                // Reject out-of-range month or day-of-month (including Feb 29 in non-leap years).
                return None;
            }
            // If an explicit weekday (`E`/`e`/`c`) was parsed, verify it matches the resolved civil date.
            if let Some(tdow) = target_dow {
                // Epoch day 0 (`0001-01-01`) is Monday (ISO 1), so `rem_euclid(7) + 1` yields ISO weekday.
                let actual_days = checked_ymd_to_days(i64::from(y), m as usize, i64::from(d))?;
                let actual_dow = actual_days.rem_euclid(7).saturating_add(1) as u32;
                if actual_dow != tdow {
                    // Weekday mismatch (e.g. `"Mon 2024-02-29"` when 2024-02-29 is Thursday).
                    return None;
                }
            }
            // Reject non-canonical clock values (`24:00:00` is only valid for `'k'`, already mapped to `0` above).
            if h > 23 || min > 59 || sec > 59 {
                // Reject overflowing hour/minute/second under Strict policy.
                return None;
            }
            // All strict civil and clock bounds succeeded; return components verbatim.
            (y, m, d, h, min, sec)
        };

    // Stage 2f: In Strict mode, verify week-based fields (`Y`, `w`, `W`, `F`) against the resolved date.
    // Recomputing actual week-year and week-of-year catches boundary mismatches near Jan 1 / Dec 31
    // (for example, when both `y` and `Y` or both `d` and `w` are explicitly supplied in one input).
    if check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict {
        // Local helper computing the epoch day on which week 1 of `yr` starts.
        // Uses `rem_euclid(7)` so pre-epoch (BCE / year 0000) negative day counts map cleanly onto `1..=7`.
        let week1_start = |yr: i64| -> Option<i64> {
            let jan1 = checked_ymd_to_days(yr, 1, 1)?;
            let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
            let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            // Apply the schema `days_in_first_week` threshold criterion to Jan 1's week.
            if 7i64.saturating_sub(offset) >= days_first_wk {
                jan1.checked_sub(offset)
            } else {
                jan1.checked_sub(offset)?.checked_add(7)
            }
        };
        // Compute week 1 boundaries for `res_y` and `res_y + 1` to locate `res_days`.
        let res_days = checked_ymd_to_days(i64::from(res_y), res_m as usize, i64::from(res_d))?;
        let w1_curr = week1_start(i64::from(res_y))?;
        let w1_next = week1_start(i64::from(res_y).saturating_add(1))?;
        // Determine whether `res_days` falls into previous, current, or next week-year,
        // then compute 1-based week number via `(res_days - w1_start) / 7 + 1`.
        let (actual_wy, actual_woy) = if res_days >= w1_next {
            // Late-December days belonging to week 1+ of `res_y + 1`.
            (
                i64::from(res_y).saturating_add(1),
                res_days
                    .saturating_sub(w1_next)
                    .div_euclid(7)
                    .saturating_add(1),
            )
        } else if res_days < w1_curr {
            // Early-January days belonging to the final week (52 or 53) of `res_y - 1`.
            let w1_prev = week1_start(i64::from(res_y).saturating_sub(1))?;
            (
                i64::from(res_y).saturating_sub(1),
                res_days
                    .saturating_sub(w1_prev)
                    .div_euclid(7)
                    .saturating_add(1),
            )
        } else {
            // Normal days inside week-year `res_y`.
            (
                i64::from(res_y),
                res_days
                    .saturating_sub(w1_curr)
                    .div_euclid(7)
                    .saturating_add(1),
            )
        };
        // Reject mismatched week-year (`Y`) by comparing against `actual_wy` computed above.
        if let Some(wy_parsed) = week_year {
            if i64::from(wy_parsed) != actual_wy {
                return None;
            }
        }
        // Verify parsed week-of-year (`w`) falls in `[1..=53]` and matches `actual_woy`.
        if let Some(wk) = week_of_year {
            if !(1..=53).contains(&wk) || i64::from(wk) != actual_woy {
                return None;
            }
        }
        // Verify parsed week-of-month (`W`) matches `actual_wom` relative to `res_m`'s week-1 anchor.
        if let Some(wom) = week_of_month {
            // Skip when Stage 2c synthesized `res_d` from `wk == 1` spilling into the preceding month
            // (in that case `res_m` is the prior month, whose own week 1 is ~4 weeks earlier).
            if !derived_from_wom_prev_month {
                // Recompute week 1 start for `res_m` to verify the resolved day's week-of-month.
                let m1 = checked_ymd_to_days(i64::from(res_y), res_m as usize, 1)?;
                let m1_dow = m1.rem_euclid(7).saturating_add(1);
                let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
                let mw1 = if 7i64.saturating_sub(offset) >= days_first_wk {
                    m1.checked_sub(offset)?
                } else {
                    m1.checked_sub(offset)?.checked_add(7)?
                };
                // Days strictly before `mw1` belong to week 0 of `res_m`; days on/after count 1-based weeks.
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
        // Verify day-of-week-in-month (`F`) matches `((day - 1) / 7) + 1` (e.g., day 1..=7 -> 1st, 8..=14 -> 2nd).
        if let Some(ord) = dow_in_month {
            let actual_ord = i64::from(res_d)
                .saturating_sub(1)
                .div_euclid(7)
                .saturating_add(1);
            if i64::from(ord) != actual_ord {
                return None;
            }
        }
        // Retain `had_explicit_day` binding cleanly for future strict-mode diagnostics.
        let _ = had_explicit_day;
    }

    // Stage 2g: Resolve time zone offset using the final civil timestamp and DST settings.
    // DFDL §13.11: dateless `xs:time` anchors at winter date `2020-01-01` with DST disabled so standard time applies.
    let (tz_y, tz_m, tz_d, tz_h, tz_min, tz_sec, tz_obs_dst, tz_reject_gap) = match simple_type {
        DfdlSimpleType::DateTime => (
            // Full civil timestamp: honor `calendar_observe_dst` and reject DST spring-forward gaps in Strict.
            i64::from(res_y),
            res_m as usize,
            i64::from(res_d),
            res_h,
            res_min,
            res_sec,
            opts.calendar_observe_dst,
            check_policy == dfdl_sir::types::CalendarCheckPolicy::Strict,
        ),
        DfdlSimpleType::Date => (
            // Date-only: evaluate DST at noon (`12:00:00`) with gap rejection disabled
            // so midnight DST transitions do not falsely reject valid dates.
            i64::from(res_y),
            res_m as usize,
            i64::from(res_d),
            12,
            0,
            0,
            opts.calendar_observe_dst,
            false,
        ),
        // Time-only (or fallback): anchor at winter date `2020-01-01 12:00:00` with DST disabled.
        _ => (2020, 1, 1, 12, 0, 0, false, false),
    };

    // Apply `dfdl:calendarTimeZone` fallback when no timezone was parsed; otherwise re-evaluate
    // the raw timezone token at the resolved civil date/time (since Stage 1 anchored at winter `2020-01-01`).
    if tz_str.is_empty() {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                // Returns `None` (aborts match) on nonexistent DST spring-forward wall times when `tz_reject_gap`.
                tz_str = normalize_calendar_tz_for_date_at_hms(
                    dtz,
                    crate::calendar::tz::CivilDateTime {
                        year: tz_y,
                        month: tz_m,
                        day: tz_d,
                        hour: tz_h,
                        minute: tz_min,
                        second: tz_sec,
                    },
                    tz_obs_dst,
                    tz_reject_gap,
                    check_policy,
                )?;
            }
        }
    } else if let Some(raw_tok) = tz_raw_token {
        // Re-resolve the parsed raw timezone token against the final `(tz_y..tz_sec)` instant for DST accuracy.
        tz_str = normalize_calendar_tz_for_date_at_hms(
            raw_tok,
            crate::calendar::tz::CivilDateTime {
                year: tz_y,
                month: tz_m,
                day: tz_d,
                hour: tz_h,
                minute: tz_min,
                second: tz_sec,
            },
            tz_obs_dst,
            tz_reject_gap,
            check_policy,
        )?;
    }

    // Stage 2h: Format canonical XML Schema lexical representation for the target simple type.
    // Proleptic years `< 0` get leading `'-'` and zero padding via `format_iso_year`.
    let y_fmt = format_iso_year(res_y);
    // Reject non-calendar `DfdlSimpleType` variants cleanly in the wildcard arm below.
    match simple_type {
        // `xs:date`: `[-]YYYY-MM-DD[±HH:MM]`.
        DfdlSimpleType::Date => Some(alloc::format!(
            "{}-{:02}-{:02}{}",
            y_fmt,
            res_m,
            res_d,
            tz_str
        )),
        // `xs:dateTime`: `[-]YYYY-MM-DDTHH:MM:SS[.mmm000][±HH:MM]`.
        DfdlSimpleType::DateTime => Some(alloc::format!(
            "{}-{:02}-{:02}T{:02}:{:02}:{:02}{}{}",
            y_fmt,
            res_m,
            res_d,
            res_h,
            res_min,
            res_sec,
            frac_str,
            tz_str
        )),
        // `xs:time`: `HH:MM:SS[.mmm000][±HH:MM]`.
        DfdlSimpleType::Time => Some(alloc::format!(
            "{:02}:{:02}:{:02}{}{}",
            res_h,
            res_min,
            res_sec,
            frac_str,
            tz_str
        )),
        // Reject non-calendar `DfdlSimpleType` variants cleanly.
        _ => None,
    }
}
