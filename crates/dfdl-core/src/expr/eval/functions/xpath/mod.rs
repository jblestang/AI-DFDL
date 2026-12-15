//! Standard XPath 2.0 Functions & Operators (`http://www.w3.org/2005/xpath-functions`).
//!
//! Normative reference: [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/).

mod calendar;
mod numeric;
mod string;

extern crate alloc;
use alloc::format;

use super::shared::resolve_zero_arg_context_str;
use super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Returns the inclusive `(min_args, max_args)` arity bounds for `fn:*` functions.
#[must_use]
pub(super) fn arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "true" | "false" => Some((0, 0)),
        "string" | "string-length" | "local-name" | "nilled" | "namespace-uri" => Some((0, 1)),
        "error" => Some((0, 3)),
        "exists"
        | "empty"
        | "count"
        | "not"
        | "exactly-one"
        | "abs"
        | "ceiling"
        | "floor"
        | "round"
        | "upper-case"
        | "lower-case"
        | "boolean"
        | "year-from-date"
        | "month-from-date"
        | "day-from-date"
        | "year-from-dateTime"
        | "month-from-dateTime"
        | "day-from-dateTime"
        | "hours-from-dateTime"
        | "minutes-from-dateTime"
        | "seconds-from-dateTime"
        | "hours-from-time"
        | "minutes-from-time"
        | "seconds-from-time" => Some((1, 1)),
        "round-half-to-even" => Some((1, 2)),
        "contains" | "starts-with" | "ends-with" | "substring-before" | "substring-after"
        | "compare" | "dateTime" => Some((2, 2)),
        "substring" => Some((2, 3)),
        "concat" => Some((2, usize::MAX)),
        _ => None,
    }
}

/// Evaluates a function in the standard XPath 2.0 `fn:` namespace.
pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    match call.name.local_name.as_str() {
        "error" => {
            let msg = match (args.first(), args.get(1), args.get(2)) {
                (Some(first), Some(second), Some(third)) => {
                    format!("fn:error(): {}: {} ({})", first, second, third)
                }
                (Some(first), Some(second), None) => {
                    format!("fn:error(): {}: {}", first, second)
                }
                (Some(first), None, None) => format!("fn:error(): {}", first),
                _ => alloc::string::String::from(
                    "fn:error() [err:FOER0000] (http://www.w3.org/2005/xqt-errors#FOER0000) raised by expression",
                ),
            };
            Some(Err(DFDLError::new(call.proc_kind, &msg)))
        }
        "exists" => Some(Ok(DfdlValue::Boolean(!args.is_empty()))),
        "empty" => Some(Ok(DfdlValue::Boolean(args.is_empty()))),
        "true" => Some(Ok(DfdlValue::Boolean(true))),
        "false" => Some(Ok(DfdlValue::Boolean(false))),
        "count" => Some(Ok(DfdlValue::Long(if args.is_empty() { 0 } else { 1 }))),
        "not" => Some((|| {
            let arg = get_checked(args, 0)?;
            let b = crate::expr::eval::eval_xpath_ebv(arg)?;
            Ok(DfdlValue::Boolean(!b))
        })()),
        "boolean" => Some((|| {
            let arg = get_checked(args, 0)?;
            Ok(DfdlValue::Boolean(crate::expr::eval::eval_xpath_ebv(arg)?))
        })()),
        "string" => Some((|| {
            if args.is_empty() {
                return Ok(DfdlValue::String(resolve_zero_arg_context_str(ctx)?));
            }
            let arg = get_checked(args, 0)?;
            Ok(DfdlValue::String(format!("{}", arg)))
        })()),
        "trace" => Some(Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Unsupported function: fn:trace",
        ))),
        _ => string::eval(call, args, ctx)
            .or_else(|| numeric::eval(call, args))
            .or_else(|| calendar::eval(call, args)),
    }
}
