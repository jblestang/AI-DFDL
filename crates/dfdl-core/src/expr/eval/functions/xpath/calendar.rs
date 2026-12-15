//! XPath 2.0 calendar constructor and component extraction functions (`fn:dateTime`, `fn:*-from-*`).
//!
//! Normative reference: [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/).

extern crate alloc;
use alloc::format;

use super::super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::helpers::*;
use crate::infoset::value::DfdlValue;
use crate::kernel::shared::iso_calendar::{parse_xsd_tz_offset_minutes, split_xsd_tz_suffix};
use crate::util::get_checked;

pub(super) fn eval(call: &FnCallCtx<'_>, args: &[DfdlValue]) -> Option<DFDLResult<DfdlValue>> {
    let proc_kind = call.proc_kind;
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            "dateTime" => {
                let d_arg = get_checked(args, 0)?;
                let t_arg = get_checked(args, 1)?;
                let d_str = extract_date_str(d_arg, "Date")?;
                let t_str = extract_date_str(t_arg, "Time")?;
                let (d_base, d_tz_raw) = split_xsd_tz_suffix(d_str.trim());
                let (t_base, t_tz_raw) = split_xsd_tz_suffix(t_str.trim());
                let d_tz = (!d_tz_raw.is_empty()).then_some(d_tz_raw);
                let t_tz = (!t_tz_raw.is_empty()).then_some(t_tz_raw);
                let tz = match (d_tz, t_tz) {
                    (Some(dt), Some(tt)) => {
                        let d_off = parse_xsd_tz_offset_minutes(dt.trim());
                        let t_off = parse_xsd_tz_offset_minutes(tt.trim());
                        if d_off != t_off || d_off.is_none() {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Runtime Schema Definition Error: The two arguments to fn:dateTime have inconsistent timezones",
                            ));
                        }
                        dt
                    }
                    (Some(dt), None) => dt,
                    (None, Some(tt)) => tt,
                    (None, None) => "",
                };
                Ok(DfdlValue::DateTime(format!("{}T{}{}", d_base, t_base, tz)))
            }
            "year-from-date" => {
                let s = extract_date_str(get_checked(args, 0)?, "Date")?;
                let (y, _, _) = parse_date_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid date format"))?;
                Ok(DfdlValue::Long(y))
            }
            "month-from-date" => {
                let s = extract_date_str(get_checked(args, 0)?, "Date")?;
                let (_, m, _) = parse_date_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid date format"))?;
                Ok(DfdlValue::Long(m))
            }
            "day-from-date" => {
                let s = extract_date_str(get_checked(args, 0)?, "Date")?;
                let (_, _, d) = parse_date_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid date format"))?;
                Ok(DfdlValue::Long(d))
            }
            "year-from-dateTime" => {
                let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
                let (y, _, _, _, _, _) = parse_datetime_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid dateTime format"))?;
                Ok(DfdlValue::Long(y))
            }
            "month-from-dateTime" => {
                let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
                let (_, m, _, _, _, _) = parse_datetime_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid dateTime format"))?;
                Ok(DfdlValue::Long(m))
            }
            "day-from-dateTime" => {
                let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
                let (_, _, d, _, _, _) = parse_datetime_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid dateTime format"))?;
                Ok(DfdlValue::Long(d))
            }
            "hours-from-dateTime" => {
                let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
                let (_, _, _, hh, _, _) = parse_datetime_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid dateTime format"))?;
                Ok(DfdlValue::Long(hh))
            }
            "minutes-from-dateTime" => {
                let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
                let (_, _, _, _, mm, _) = parse_datetime_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid dateTime format"))?;
                Ok(DfdlValue::Long(mm))
            }
            "seconds-from-dateTime" => {
                let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
                let (_, _, _, _, _, ss) = parse_datetime_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid dateTime format"))?;
                Ok(ss)
            }
            "hours-from-time" => {
                let s = extract_date_str(get_checked(args, 0)?, "Time")?;
                let (hh, _, _) = parse_time_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid time format"))?;
                Ok(DfdlValue::Long(hh))
            }
            "minutes-from-time" => {
                let s = extract_date_str(get_checked(args, 0)?, "Time")?;
                let (_, mm, _) = parse_time_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid time format"))?;
                Ok(DfdlValue::Long(mm))
            }
            "seconds-from-time" => {
                let s = extract_date_str(get_checked(args, 0)?, "Time")?;
                let (_, _, ss) = parse_time_components(s)
                    .ok_or_else(|| DFDLError::new(proc_kind, "Invalid time format"))?;
                Ok(ss)
            }
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    inner().transpose()
}
