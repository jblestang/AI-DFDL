//! Binary calendar decoding helpers (packed, BCD, binarySeconds, binaryMilliseconds).

extern crate alloc;
use alloc::string::String;

use super::super::ParserEngine;
use super::parse::{
    CalendarParseOpts, days_to_ymd, parse_calendar_with_pattern_opts, parse_xs_date_time_wall_ms,
};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::DfdlSimpleType;
use crate::io::traits::{ByteOrder, ByteSource};
use crate::schema::ir::ResolvedProperties;

/// Counts expected digit placeholders in a calendar pattern outside quoted literals.
fn count_pattern_digits(pattern: &str) -> usize {
    let chars: alloc::vec::Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    let mut count = 0usize;
    let mut in_quote = false;
    while i < chars.len() {
        let ch = chars.get(i).copied().unwrap_or('\0');
        if ch == '\'' {
            if i.checked_add(1).and_then(|n| chars.get(n)).copied() == Some('\'') {
                i = i.saturating_add(2);
                continue;
            }
            in_quote = !in_quote;
            i = i.saturating_add(1);
            continue;
        }
        if in_quote {
            i = i.saturating_add(1);
            continue;
        }
        if matches!(ch, 'M' | 'L' | 'e' | 'c') {
            let mut run = 0usize;
            while chars.get(i).copied() == Some(ch) {
                run = run.saturating_add(1);
                i = i.saturating_add(1);
            }
            if run < 3 {
                count = count.saturating_add(run);
            }
            continue;
        }
        if matches!(
            ch,
            'y' | 'Y' | 'u' | 'r' | 'd' | 'D' | 'H' | 'h' | 'K' | 'k' | 'm' | 's' | 'S' | 'w' | 'W' | 'F'
        ) {
            count = count.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    count
}

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    pub(crate) fn parse_calendar_from_digits(
        digits: &str,
        props: &ResolvedProperties,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        let type_name = match simple_type {
            DfdlSimpleType::DateTime => "xs:dateTime",
            DfdlSimpleType::Date => "xs:date",
            DfdlSimpleType::Time => "xs:time",
            _ => "calendar",
        };
        let pattern = props
            .calendar_pattern_str()
            .filter(|p| !p.is_empty())
            .unwrap_or(match simple_type {
                DfdlSimpleType::Date => "yyyyMMdd",
                DfdlSimpleType::Time => "HHmmss",
                _ => "yyyyMMddHHmmss",
            });
        let expected_digits = count_pattern_digits(pattern);
        let mut padded;
        let normalized: &str = if expected_digits > 0 && digits.len() < expected_digits {
            padded = String::with_capacity(expected_digits);
            for _ in 0..expected_digits.saturating_sub(digits.len()) {
                padded.push('0');
            }
            padded.push_str(digits);
            &padded
        } else if expected_digits > 0 && digits.len() > expected_digits {
            let excess = digits.len().saturating_sub(expected_digits);
            if digits
                .get(..excess)
                .is_some_and(|prefix| prefix.bytes().all(|b| b == b'0'))
            {
                digits.get(excess..).unwrap_or(digits)
            } else {
                digits
            }
        } else {
            digits
        };
        let default_tz =
            if props.binary_calendar_rep() == crate::schema::ir::BinaryCalendarRep::Packed {
                props.calendar_time_zone_str()
            } else {
                None
            };
        let opts = CalendarParseOpts {
            default_tz,
            days_in_first_week: props.calendar_days_in_first_week(),
            century_start: props.calendar_century_start(),
        };
        if let Some(parsed) = parse_calendar_with_pattern_opts(
            normalized,
            pattern,
            simple_type,
            props.calendar_check_policy(),
            props.calendar_first_day_of_week(),
            opts,
        ) {
            Ok(parsed)
        } else {
            let msg = alloc::format!(
                "Parse Error: Unable to parse {} from digits '{}' with pattern '{}'",
                type_name,
                digits,
                pattern
            );
            Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
        }
    }

    pub(crate) fn parse_binary_seconds_or_millis(
        bytes: &[u8],
        props: &ResolvedProperties,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        let is_be = props.byte_order == ByteOrder::BigEndian;
        let raw_val: i64 = match bytes.len() {
            0 => 0,
            1 => (*bytes.first().unwrap_or(&0) as i8) as i64,
            2 => {
                let mut b = [0u8; 2];
                if let Some(sub) = bytes.get(..2) {
                    b.copy_from_slice(sub);
                }
                if is_be {
                    i16::from_be_bytes(b) as i64
                } else {
                    i16::from_le_bytes(b) as i64
                }
            }
            4 => {
                let mut b = [0u8; 4];
                if let Some(sub) = bytes.get(..4) {
                    b.copy_from_slice(sub);
                }
                if is_be {
                    i32::from_be_bytes(b) as i64
                } else {
                    i32::from_le_bytes(b) as i64
                }
            }
            8 => {
                let mut b = [0u8; 8];
                if let Some(sub) = bytes.get(..8) {
                    b.copy_from_slice(sub);
                }
                if is_be {
                    i64::from_be_bytes(b)
                } else {
                    i64::from_le_bytes(b)
                }
            }
            len if len < 8 => {
                let check_idx = if is_be { 0 } else { len.saturating_sub(1) };
                let is_neg = (*bytes.get(check_idx).unwrap_or(&0) & 0x80) != 0;
                let mut b = if is_neg { [0xFF; 8] } else { [0u8; 8] };
                if is_be {
                    if let Some(dst) = b.get_mut(8usize.saturating_sub(len)..) {
                        dst.copy_from_slice(bytes);
                    }
                    i64::from_be_bytes(b)
                } else {
                    if let Some(dst) = b.get_mut(..len) {
                        dst.copy_from_slice(bytes);
                    }
                    i64::from_le_bytes(b)
                }
            }
            _ => {
                let mut b = [0u8; 8];
                if let Some(sub) = bytes.get(..8) {
                    b.copy_from_slice(sub);
                }
                if is_be {
                    i64::from_be_bytes(b)
                } else {
                    i64::from_le_bytes(b)
                }
            }
        };

        let millis_offset: i64 = match props.binary_calendar_rep() {
            crate::schema::ir::BinaryCalendarRep::BinarySeconds => {
                raw_val.checked_mul(1000).ok_or_else(|| {
                    let msg = if raw_val < 0 {
                        "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar"
                    } else {
                        "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar"
                    };
                    DFDLError::new_static(DFDLErrorKind::Parse, msg)
                })?
            }
            _ => raw_val,
        };

        let (epoch_wall_ms, tz_str) = parse_xs_date_time_wall_ms(
            props
                .binary_calendar_epoch()
                .unwrap_or("1970-01-01T00:00:00+00:00"),
        )?;

        const UNIX_EPOCH_WALL_MS: i64 = 62_135_596_800_000;
        const UPPER_BOUND_MILLIS: i64 = 183_882_168_921_600_000;
        const LOWER_BOUND_MILLIS: i64 = -184_303_902_528_000_000;

        let epoch_unix_ms = epoch_wall_ms.wrapping_sub(UNIX_EPOCH_WALL_MS);
        let target_unix_ms = epoch_unix_ms.wrapping_add(millis_offset);

        if target_unix_ms > UPPER_BOUND_MILLIS {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar",
            ));
        }
        if target_unix_ms < LOWER_BOUND_MILLIS {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar",
            ));
        }
        let target_wall_ms = target_unix_ms.wrapping_add(UNIX_EPOCH_WALL_MS);

        let total_sec = target_wall_ms.div_euclid(1000);
        let frac_ms = target_wall_ms.rem_euclid(1000);
        let days = total_sec.div_euclid(86400);
        let sec_in_day = total_sec.rem_euclid(86400);
        let hour = sec_in_day / 3600;
        let min = (sec_in_day % 3600) / 60;
        let sec = sec_in_day % 60;
        let (year, month, day) = days_to_ymd(days);

        if !(1..=9999).contains(&year) {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Tunable Limit Exceeded Error: Year {} is not within the limits of minValidYear (1) and maxValidYear (9999)",
                    year
                ),
            ));
        }

        let formatted = match simple_type {
            DfdlSimpleType::DateTime => {
                if frac_ms > 0 {
                    alloc::format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}000{}",
                        year,
                        month,
                        day,
                        hour,
                        min,
                        sec,
                        frac_ms,
                        tz_str
                    )
                } else {
                    alloc::format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}",
                        year,
                        month,
                        day,
                        hour,
                        min,
                        sec,
                        tz_str
                    )
                }
            }
            DfdlSimpleType::Date => {
                alloc::format!("{:04}-{:02}-{:02}{}", year, month, day, tz_str)
            }
            _ => {
                if frac_ms > 0 {
                    alloc::format!(
                        "{:02}:{:02}:{:02}.{:03}000{}",
                        hour,
                        min,
                        sec,
                        frac_ms,
                        tz_str
                    )
                } else {
                    alloc::format!("{:02}:{:02}:{:02}{}", hour, min, sec, tz_str)
                }
            }
        };

        Ok(formatted)
    }
}
