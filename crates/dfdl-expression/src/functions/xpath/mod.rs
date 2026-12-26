//! Standard XPath 2.0 Functions & Operators (`http://www.w3.org/2005/xpath-functions`).
//!
//! # Purpose
//! Implements the DFDL 1.0 subset of standard XPath 2.0 `fn:*` functions, providing both
//! static/runtime arity tables (`arity`) and runtime evaluation (`eval`).
//!
//! # Architecture Role
//! - `super::namespace::builtin_fn_arity` delegates `FnNamespace::Fn` arity queries to
//!   `xpath::arity`.
//! - `super::eval_fn_call_with_resolved` delegates `FnNamespace::Fn` calls to `xpath::eval`,
//!   which handles core boolean, sequence, context, and diagnostic functions directly before
//!   chaining into `string`, `numeric`, and `calendar` submodules.
//!
//! # Key Invariants
//! - Because DFDL 1.0 expressions operate on single items or optional/empty node sets rather
//!   than general XPath sequences, `fn:exists`, `fn:empty`, and `fn:count` inspect the
//!   evaluated argument slice directly.
//! - `fn:not` and `fn:boolean` compute Effective Boolean Value (EBV) via `eval_xpath_ebv`,
//!   raising `DFDLErrorKind::SchemaDefinition` (`FORG0006`) for unsupported value types.
//! - `fn:trace` is explicitly rejected with `DFDLErrorKind::SchemaDefinition` as unsupported in
//!   this runtime.
//!
//! # Normative References
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Standard XPath Functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)

/// Calendar constructor (`fn:dateTime`) and component accessors (`fn:*-from-*`).
mod calendar;
/// Numeric rounding and magnitude functions (`fn:abs`, `fn:ceiling`, `fn:floor`, `fn:round*`).
mod numeric;
/// String manipulation, comparison, and predicate functions (`fn:concat`, `fn:substring`, etc.).
mod string;

extern crate alloc;
use alloc::format;

use super::shared::resolve_zero_arg_context_str;
use super::FnCallCtx;
use crate::context::ExprContext;
use dfdl_core::util::get_checked;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Evaluates a function in the standard XPath 2.0 `fn:` namespace.
///
/// Handles core diagnostic, sequence-cardinality, boolean, context-string, and unsupported-stub
/// functions directly, then delegates remaining names sequentially to `string::eval`,
/// `numeric::eval`, and `calendar::eval`.
///
/// # Arguments
/// - `call`: Shared call metadata containing the `QName` and phase-specific `proc_kind`.
/// - `args`: Slice of already-evaluated positional argument values.
/// - `ctx`: Expression evaluation context for zero-argument `fn:string()` context lookup.
///
/// # Returns
/// - `Some(Ok(DfdlValue))` when a matching handler evaluates successfully.
/// - `Some(Err(DFDLError))` when `fn:error`, `fn:trace`, EBV coercion, or a submodule fails.
/// - `None` if `call.name.local_name` is unknown across all `fn:` handlers.
///
/// # Errors
/// - `call.proc_kind` (`Parse` or `Unparse`): Raised unconditionally by `fn:error`, or by
///   lexical/runtime failures in submodules.
/// - `DFDLErrorKind::ExpressionError`: Raised by zero-argument `fn:string()` when no active
///   context item exists.
/// - `DFDLErrorKind::SchemaDefinition`: Raised by `fn:trace`, missing arguments, or invalid EBV
///   operand types (`FORG0006`).
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    match call.name.local_name.as_str() {
        "error" => {
            // Format `fn:error` diagnostics according to how many of `(code, desc, obj)` were passed.
            let msg = match (args.first(), args.get(1), args.get(2)) {
                (Some(first), Some(second), Some(third)) => {
                    format!("fn:error(): {}: {} ({})", first, second, third)
                }
                (Some(first), Some(second), None) => {
                    format!("fn:error(): {}: {}", first, second)
                }
                (Some(first), None, None) => format!("fn:error(): {}", first),
                // Zero-arg `fn:error()` emits standard XPath `err:FOER0000` identifier.
                _ => alloc::string::String::from(
                    "fn:error() [err:FOER0000] (http://www.w3.org/2005/xqt-errors#FOER0000) raised by expression",
                ),
            };
            let err = match call.proc_kind {
                DFDLErrorKind::Unparse => {
                    DFDLError::unparse(dfdl_types::UnparseKind::FnError, &msg)
                }
                DFDLErrorKind::Parse => DFDLError::parse(dfdl_types::ParseKind::FnError, &msg),
                _ => DFDLError::expr(dfdl_types::ExprKind::FnError, &msg),
            };
            Some(Err(err))
        }
        // Sequence predicates on evaluated argument presence (empty path yields `args = []`).
        "exists" => Some(Ok(DfdlValue::Boolean(!args.is_empty()))),
        "empty" => Some(Ok(DfdlValue::Boolean(args.is_empty()))),
        // Constant `xs:boolean` literals.
        "true" => Some(Ok(DfdlValue::Boolean(true))),
        "false" => Some(Ok(DfdlValue::Boolean(false))),
        // Single-item DFDL cardinality count (`0` for empty, `1` for present item).
        "count" => Some(Ok(DfdlValue::Long(if args.is_empty() { 0 } else { 1 }))),
        "not" => Some((|| {
            // Compute Effective Boolean Value (EBV) of `args[0]` and negate it.
            let arg = get_checked(args, 0)?;
            let b = crate::eval_xpath_ebv(arg)?;
            Ok(DfdlValue::Boolean(!b))
        })()),
        "boolean" => Some((|| {
            // Compute Effective Boolean Value (EBV) of `args[0]` per XPath 2.0 `fn:boolean`.
            let arg = get_checked(args, 0)?;
            Ok(DfdlValue::Boolean(crate::eval_xpath_ebv(arg)?))
        })()),
        "string" => Some((|| {
            // Zero-arg `fn:string()` reads the current infoset context item's string value.
            if args.is_empty() {
                return Ok(DfdlValue::String(resolve_zero_arg_context_str(ctx)?));
            }
            // Unary `fn:string($arg)` converts the evaluated argument via `Display`.
            let arg = get_checked(args, 0)?;
            Ok(DfdlValue::String(format!("{}", arg)))
        })()),
        // `fn:trace` is intentionally disallowed in DFDL schema expressions here.
        "trace" => Some(Err(DFDLError::sde_static(
            dfdl_types::SdeKind::DisallowedExtension,
            "Schema Definition Error: Unsupported function: fn:trace",
        ))),
        // Chain through specialized XPath function-family evaluators in order.
        _ => string::eval(call, args, ctx)
            .or_else(|| numeric::eval(call, args))
            .or_else(|| calendar::eval(call, args)),
    }
}
