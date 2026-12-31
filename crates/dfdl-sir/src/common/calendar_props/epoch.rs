//! ISO-8601 `xs:dateTime` epoch syntax and calendar bounds validation (`dfdl:binaryCalendarEpoch`).
//!
//! Preserves the Pest grammar `common/calendar_props.pest` unchanged (relative to `src/`).

use pest::Parser;

use dfdl_infoset::iso_calendar::{days_in_month, is_valid_tz_hm_range};

/// Private Pest parser wrapper generated from `common/calendar_props.pest`.
///
/// Kept in a nested module with `#![allow(missing_docs)]` because `pest_derive`
/// generates the `Rule` enum and `Parser` trait implementation without docstrings.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Pest PEG parser compiled from `common/calendar_props.pest`.
    #[derive(Parser)]
    #[grammar = "common/calendar_props.pest"]
    pub(super) struct CalendarPropsPestParser;
}

use pest_grammar::{CalendarPropsPestParser, Rule};


/// Extracts signed `(hh, mm)` minutes from a Pest `xs_tz` inner token stream.
///
/// Expects the `xs_tz` branch `tz_sign ~ two_digits ~ ":" ~ two_digits` produced
/// by `calendar_props.pest`. The literal `"Z"` alternative has an empty inner
/// stream and is handled by the caller before invoking this helper.
///
/// # Arguments
///
/// - `inner`: Pest `Pair<'a, Rule>` iterator over the child tokens of `Rule::xs_tz`.
///
/// # Returns
///
/// `Some(signed_minutes)` in `[-840, +840]` east of UTC, or `None` if the token
/// sequence does not match `tz_sign ~ two_digits (~ two_digits)?` or violates
/// `is_valid_tz_hm_range`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn parse_pest_signed_hm<'a>(
    mut inner: impl Iterator<Item = pest::iterators::Pair<'a, Rule>>,
) -> Option<i32> {
    // First token must be the sign (`+` or `-`).
    let sign = match inner.next()?.as_str() {
        "+" => 1i32,
        "-" => -1i32,
        _ => return None,
    };
    // Second token must be a two-digit hour field.
    let hh_pair = inner.next()?;
    if hh_pair.as_rule() != Rule::two_digits {
        return None;
    }
    let hh = hh_pair.as_str().parse::<i32>().ok()?;
    // Third token is a two-digit minute field (or defaults to 0 if omitted).
    let mm = match inner.next() {
        Some(mp) if mp.as_rule() == Rule::two_digits => mp.as_str().parse::<i32>().ok()?,
        Some(_) => return None,
        None => 0,
    };
    // Enforce XSD `xs:dateTime` timezone range (`00:00..=13:59` or `14:00`).
    if !is_valid_tz_hm_range(hh, mm) {
        return None;
    }
    // Convert `(hh, mm)` into signed total minutes using saturating arithmetic.
    Some(sign.saturating_mul(hh.saturating_mul(60).saturating_add(mm)))
}


/// Validates ISO-8601 `xs:dateTime` syntax and calendar bounds for `dfdl:binaryCalendarEpoch` (§13.13).
///
/// Parses `s` using the Pest `xs_date_time` rule and then enforces semantic XSD 1.0
/// constraints that a context-free PEG grammar cannot express cleanly:
/// - Years with more than 4 digits cannot have a leading `'0'`.
/// - Year `0000` is prohibited by XSD 1.0.
/// - Days must lie within `1..=days_in_month(leap_y, month)` under the proleptic
///   Gregorian calendar (shifting negative XSD years by `+1` for leap calculation).
/// - Clock values must be `00:00:00..=23:59:59` (with arbitrary fractional digits)
///   or `24:00:00` with optional `.0*` zero-only fractional digits.
/// - Any signed timezone suffix must satisfy `00:00..=13:59` or `14:00`.
///
/// # Arguments
///
/// - `s`: Candidate `dfdl:binaryCalendarEpoch` lexical value (no outer whitespace trimming).
///
/// # Returns
///
/// `true` if `s` is a valid XSD 1.0 `xs:dateTime` epoch string; `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn is_valid_xs_date_time_epoch(s: &str) -> bool {
    // Bound Pest input length and call budget before parsing (`AUD-F09`).
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    if s.len() > MAX_PEST_INPUT_BYTES {
        return false;
    }
    dfdl_core::util::init_pest_call_limit();
    // Parse against the strict Pest `xs_date_time` PEG rule (`SOI` to `EOI`).
    let Ok(mut pairs) = CalendarPropsPestParser::parse(Rule::xs_date_time, s) else {
        return false;
    };
    let Some(root) = pairs.next() else {
        return false;
    };
    // Collect optional sign, year, fixed 2-digit fields `[MM, DD, hh, mm, ss]`,
    // optional fractional second digits, and optional timezone pair.
    let mut is_neg = false;
    let mut year_str: Option<&str> = None;
    let mut two_digit_parts = [0u32; 5];
    let mut td_idx = 0usize;
    let mut frac: Option<&str> = None;
    let mut tz_pair = None;
    for part in root.into_inner() {
        match part.as_rule() {
            Rule::neg_sign => is_neg = true,
            Rule::year => year_str = Some(part.as_str()),
            Rule::two_digits => {
                // Store each two-digit capture sequentially into `[month, day, hour, minute, second]`.
                if let Some(slot) = two_digit_parts.get_mut(td_idx) {
                    let Ok(val) = part.as_str().parse::<u32>() else {
                        return false;
                    };
                    *slot = val;
                    td_idx = td_idx.saturating_add(1);
                } else {
                    return false;
                }
            }
            Rule::frac_digits => frac = Some(part.as_str()),
            Rule::xs_tz => tz_pair = Some(part),
            _ => {}
        }
    }
    let Some(y_s) = year_str else {
        return false;
    };
    // Reject missing date/time components and XSD-invalid leading zeros on 5+ digit years (e.g. `01970`).
    if td_idx != 5 || (y_s.len() > 4 && y_s.starts_with('0')) {
        return false;
    }
    let Ok(raw_y) = y_s.parse::<i64>() else {
        return false;
    };
    // Year 0000 is disallowed in XML Schema 1.0 `xs:dateTime`.
    if raw_y == 0 {
        return false;
    }
    let Some(year) = (if is_neg {
        raw_y.checked_neg()
    } else {
        Some(raw_y)
    }) else {
        return false;
    };
    let [month_u, day_u, hour, minute, second] = two_digit_parts;
    // Validate 1-based month (`1..=12`).
    let month = month_u as usize;
    if !(1..=12).contains(&month) {
        return false;
    }
    // XSD 1.0 omits year 0, so `-0001` corresponds to astronomical year `0` (leap)
    // and `-0004` corresponds to `-3` (non-leap) when computing `days_in_month`.
    let leap_y = if year < 0 {
        year.saturating_add(1)
    } else {
        year
    };
    let max_d = days_in_month(leap_y, month);
    // Validate 1-based day against the actual month length (accounting for leap Feb 29).
    let day = i64::from(day_u);
    if day < 1 || day > max_d {
        return false;
    }
    // Allow `00:00:00..=23:59:59` with any fractional seconds, or `24:00:00` with zero-only fraction.
    let valid_clock = (hour <= 23 && minute <= 59 && second <= 59)
        || (hour == 24
            && minute == 0
            && second == 0
            && frac.is_none_or(|f| f.bytes().all(|b| b == b'0')));
    if !valid_clock {
        return false;
    }
    // If a timezone was matched, literal `"Z"` has an empty inner iterator; `±HH:MM` must pass bounds.
    if let Some(tz_p) = tz_pair {
        let inner = tz_p.into_inner();
        if inner.peek().is_some() && parse_pest_signed_hm(inner).is_none() {
            return false;
        }
    }
    true
}

