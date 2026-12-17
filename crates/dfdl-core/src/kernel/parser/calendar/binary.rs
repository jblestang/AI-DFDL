//! Binary calendar decoding helpers (packed, BCD, binarySeconds, binaryMilliseconds).
//!
//! Normative reference: [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177), [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173).

extern crate alloc;
use alloc::string::String;

use super::super::ParserEngine;
use super::parse::{
    CalendarParseOpts, days_to_ymd, parse_calendar_with_compiled_opts, parse_xs_date_time_wall_ms,
};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::DfdlSimpleType;
use crate::io::traits::ByteOrder;
use crate::schema::semantic::{CalendarPlan, CompiledCalendarPattern, SemanticTerm};

impl<'a> ParserEngine<'a> {
    pub(crate) fn parse_calendar_from_digits_sir(
        &self,
        digits: &str,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        self.parse_calendar_from_digits_plan(digits, term.calendar_plan(self.schema), simple_type)
    }

    pub(crate) fn parse_calendar_from_digits_plan(
        &self,
        digits: &str,
        cal: Option<&CalendarPlan>,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        let pat_explicit = cal.is_some_and(|c| c.pattern_kind_explicit);
        let pat_raw = cal.and_then(|c| c.pattern_raw.as_deref());
        let type_name = match simple_type {
            DfdlSimpleType::DateTime => "xs:dateTime",
            DfdlSimpleType::Date => "xs:date",
            DfdlSimpleType::Time => "xs:time",
            _ => "calendar",
        };
        if pat_explicit && pat_raw.is_none_or(str::is_empty) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        let cal_rep = cal.map_or_else(Default::default, |c| c.binary_rep);
        let eff_tz = self
            .dynamic_overrides
            .calendar_time_zone
            .as_deref()
            .or_else(|| cal.and_then(|c| c.time_zone.as_deref()));
        let default_tz = if cal_rep == crate::schema::types::BinaryCalendarRep::Packed {
            eff_tz
        } else {
            None
        };
        let calendar_language = self
            .dynamic_overrides
            .calendar_language
            .as_deref()
            .or_else(|| cal.and_then(|c| c.language.as_deref()));
        if let Some(lang) = calendar_language {
            if lang != "en" {
                super::validate_calendar_language_syntax(lang)?;
            }
        }

        if simple_type == DfdlSimpleType::Time
            && default_tz.is_none()
            && eff_tz.is_none_or(|tz| tz.is_empty() || tz == "UTC")
            && digits.len() == 6
            && matches!(pat_raw, None | Some("") | Some("HHmmss") | Some("hhmmss"))
            && !(pat_explicit && pat_raw.is_none_or(str::is_empty))
        {
            if let [h1, h2, m1, m2, s1, s2] = *digits.as_bytes() {
                if h1.is_ascii_digit()
                    && h2.is_ascii_digit()
                    && m1.is_ascii_digit()
                    && m2.is_ascii_digit()
                    && s1.is_ascii_digit()
                    && s2.is_ascii_digit()
                {
                    let hh = h1
                        .saturating_sub(b'0')
                        .saturating_mul(10)
                        .saturating_add(h2.saturating_sub(b'0'));
                    let mm = m1
                        .saturating_sub(b'0')
                        .saturating_mul(10)
                        .saturating_add(m2.saturating_sub(b'0'));
                    let ss = s1
                        .saturating_sub(b'0')
                        .saturating_mul(10)
                        .saturating_add(s2.saturating_sub(b'0'));
                    let is_12h = pat_raw == Some("hhmmss");
                    let valid_hms = mm <= 59
                        && ss <= 59
                        && if is_12h {
                            (1..=12).contains(&hh)
                        } else {
                            hh <= 23
                        };
                    if valid_hms {
                        let (out_h1, out_h2) = if is_12h && hh == 12 {
                            (b'0', b'0')
                        } else {
                            (h1, h2)
                        };
                        let mut out = String::with_capacity(8);
                        for &b in &[out_h1, out_h2, b':', m1, m2, b':', s1, s2] {
                            out.push(b as char);
                        }
                        return Ok(out);
                    }
                }
            }
        }

        let compiled_owned: alloc::borrow::Cow<'_, CompiledCalendarPattern>;
        let compiled_cal_pat = cal.and_then(|c| c.compiled_pattern.as_ref());
        let (pattern, compiled_pat): (&str, &CompiledCalendarPattern) =
            if let Some(explicit_pat) = pat_raw.filter(|p| !p.is_empty()) {
                compiled_owned = match compiled_cal_pat {
                    Some(c) if c.raw == explicit_pat => alloc::borrow::Cow::Borrowed(c),
                    _ => alloc::borrow::Cow::Owned(
                        CompiledCalendarPattern::parse_lenient(explicit_pat),
                    ),
                };
                if matches!(
                    cal_rep,
                    crate::schema::types::BinaryCalendarRep::Packed
                        | crate::schema::types::BinaryCalendarRep::Bcd
                        | crate::schema::types::BinaryCalendarRep::Ibm4690Packed
                ) {
                    let rep_name = match cal_rep {
                        crate::schema::types::BinaryCalendarRep::Packed => "packed",
                        crate::schema::types::BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                        _ => "bcd",
                    };
                    compiled_owned.validate_binary_tokens(simple_type, rep_name)?;
                }
                if let Some(c) = compiled_cal_pat.filter(|c| c.raw == explicit_pat)
                {
                    c.validate_for_type(simple_type)?;
                } else {
                    let _ = CompiledCalendarPattern::compile(explicit_pat, Some(simple_type))?;
                }
                (explicit_pat, compiled_owned.as_ref())
            } else {
                let default_pat = match simple_type {
                    DfdlSimpleType::Date => "yyyyMMdd",
                    DfdlSimpleType::Time => "HHmmss",
                    _ => "yyyyMMddHHmmss",
                };
                compiled_owned =
                    alloc::borrow::Cow::Owned(CompiledCalendarPattern::parse_lenient(default_pat));
                (default_pat, compiled_owned.as_ref())
            };
        let expected_digits = compiled_pat.binary_digit_count;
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
        // Apache Daffodil TDML ground truth (SimpleTypes.tdml / TestFakeTDL.tdml):
        // default calendarTimeZone is applied only for packed binary calendars, not bcd/ibm4690Packed.
        let check_policy = cal.map_or_else(Default::default, |c| c.check_policy);
        let opts = CalendarParseOpts {
            default_tz,
            days_in_first_week: cal.map_or(1, |c| c.days_in_first_week),
            century_start: cal.map_or(53, |c| c.century_start),
            calendar_language,
            calendar_observe_dst: cal.is_none_or(|c| c.observe_dst),
            trim_kind: crate::schema::types::TextTrimKind::None,
        };
        if let Some(tz) = eff_tz {
            super::validate_calendar_time_zone(tz)?;
            if !tz.trim().is_empty()
                && super::parse::normalize_calendar_tz_for_date(
                    tz,
                    2000,
                    1,
                    1,
                    opts.calendar_observe_dst,
                    check_policy,
                )
                .is_none()
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", tz),
                ));
            }
        }
        if let Some(parsed) = parse_calendar_with_compiled_opts(
            normalized,
            compiled_pat,
            simple_type,
            check_policy,
            cal.map_or_else(Default::default, |c| c.first_day_of_week),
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

    pub(crate) fn parse_binary_seconds_or_millis_plan(
        bytes: &[u8],
        cal: Option<&CalendarPlan>,
        simple_type: DfdlSimpleType,
        eff_byte_order: ByteOrder,
    ) -> DFDLResult<String> {
        let is_be = eff_byte_order == ByteOrder::BigEndian;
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

        let cal_rep = cal.map_or_else(Default::default, |c| c.binary_rep);
        let millis_offset: i128 = match cal_rep {
            crate::schema::types::BinaryCalendarRep::BinarySeconds => i128::from(raw_val)
                .checked_mul(1000)
                .ok_or_else(|| {
                    let msg = if raw_val < 0 {
                        "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar"
                    } else {
                        "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar"
                    };
                    DFDLError::new_static(DFDLErrorKind::Parse, msg)
                })?,
            _ => i128::from(raw_val),
        };

        let (epoch_wall_ms, tz_str) = parse_xs_date_time_wall_ms(
            cal.and_then(|c| c.binary_epoch.as_deref())
                .unwrap_or("1970-01-01T00:00:00+00:00"),
        )
        .map_err(|e| DFDLError::new(DFDLErrorKind::SchemaDefinition, e.message.as_str()))?;
        let epoch_tz_offset_ms = if tz_str.is_empty() {
            0i64
        } else {
            let mins = super::parse_tz_offset_minutes(tz_str).ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid binaryCalendarEpoch timezone '{}'",
                        tz_str
                    ),
                )
            })?;
            i64::from(mins).saturating_mul(60_000)
        };

        const UNIX_EPOCH_WALL_MS: i128 = 62_135_596_800_000;
        const UPPER_BOUND_MILLIS: i128 = 183_882_168_921_600_000;
        const LOWER_BOUND_MILLIS: i128 = -184_303_902_528_000_000;

        let epoch_unix_ms = i128::from(epoch_wall_ms)
            .checked_sub(UNIX_EPOCH_WALL_MS)
            .and_then(|v| v.checked_sub(i128::from(epoch_tz_offset_ms)))
            .ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values",
                )
            })?;
        let target_unix_ms = epoch_unix_ms.checked_add(millis_offset).ok_or_else(|| {
            let msg = if millis_offset < 0 {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar"
            } else {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar"
            };
            DFDLError::new_static(DFDLErrorKind::Parse, msg)
        })?;

        if target_unix_ms > UPPER_BOUND_MILLIS {
            // TDML parity (SimpleTypes.tdml::dateTimeBin11): JVM Long positive overflow of
            // epoch + i64::MAX (> i64::MAX) is reported as lower-bounds error.
            let msg = if target_unix_ms > i128::from(i64::MAX) {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar"
            } else {
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value greater than upper bounds for a Calendar"
            };
            return Err(DFDLError::new_static(DFDLErrorKind::Parse, msg));
        }
        if target_unix_ms < LOWER_BOUND_MILLIS {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values: millis value less than lower bounds for a Calendar",
            ));
        }
        let target_wall_ms_i128 = target_unix_ms
            .checked_add(UNIX_EPOCH_WALL_MS)
            .and_then(|v| v.checked_add(i128::from(epoch_tz_offset_ms)))
            .ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values",
                )
            })?;
        let target_wall_ms = i64::try_from(target_wall_ms_i128).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: milliseconds from the binaryCalendarEpoch is out of range of valid values",
            )
        })?;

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
