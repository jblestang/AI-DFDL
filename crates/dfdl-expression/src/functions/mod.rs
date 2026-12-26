//! Standard XPath, XML Schema, DFDL, extension, and user-defined function evaluation.
//!
//! # Architecture Role
//! This module is the dispatch hub between the expression AST evaluator
//! (`dfdl_core::expr::eval`) and individual function-family implementations (`xpath`,
//! `xsd`, `dfdl`, `dfdlx`, `math`), alongside XML namespace classification
//! (`namespace`) and user-defined function registration (`registry`).
//!
//! # Dispatch & Invariants
//! 1. Namespace classification (`FnNamespace`) and raw URI resolution happen before
//!    entering `eval_fn_call_with_resolved` so special forms can inspect unevaluated
//!    path arguments first.
//! 2. Any active `FunctionRegistry` is consulted before built-in handlers, letting
//!    user-defined functions (UDFs) and namespace providers handle custom or
//!    registered namespaces seamlessly.
//! 3. Built-in argument counts are validated against `builtin_fn_arity` prior to
//!    dispatch, producing `DFDLErrorKind::SchemaDefinition` on mismatch.
//! 4. Runtime errors raised by built-in evaluators receive phase-accurate
//!    classification (`DFDLErrorKind::Parse` vs `DFDLErrorKind::Unparse`) via
//!    `FnCallCtx`.
//!
//! # Normative References
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)

/// XML namespace classification, prefix resolution, and static/runtime arity tables.
pub mod namespace;
/// Extensible registry for user-defined functions (`UserDefinedFunction`) and providers.
#[doc(no_inline)]
pub use crate::context::registry;

/// Standard DFDL 1.0 functions (`dfdl:` namespace).
mod dfdl;
/// DFDL and Apache Daffodil extension functions (`dfdlx:` / `daf:` namespaces).
mod dfdlx;
/// XPath math functions (`math:` namespace).
mod math;
/// Shared argument coercion, zero-arg context resolution, and validation helpers.
mod shared;
/// Standard XPath 2.0 Functions & Operators (`fn:` namespace).
mod xpath;
/// W3C XML Schema constructor and casting functions (`xs:` / `xsd:` namespace).
mod xsd;

// Re-export namespace constants, classification enum, and URI resolver for callers.
pub use namespace::{
    resolve_fn_uri, FnNamespace, DAFFODIL_EXT_NS, DFDLX_NS, DFDL_NS, FN_NS, MATH_NS, XSD_NS,
};
// Re-export UDF registry types and global/context lookup helpers.
pub use registry::{
    get_global_function_registry, FunctionNamespaceProvider, FunctionRegistry, UserDefinedFunction,
};
// Re-export global registry initialization hooks when `std` or unit tests are active.
#[cfg(any(feature = "std", test))]
pub use registry::{
    set_default_function_init, set_global_function_registry, FunctionRegistryInitFn,
};

extern crate alloc;

use super::context::ExprContext;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::types::QName;

// Expose term constraint checking (`dfdl:checkConstraints`) to parser/unparser runtime.
pub(crate) use dfdl::check_term_constraints;
use namespace::{builtin_fn_arity, format_arity_error, format_fn_display_name};

/// Shared call metadata and phase-specific error context for a built-in function invocation.
///
/// Constructed once per dispatched built-in call so individual evaluators in `xpath`,
/// `xsd`, `dfdl`, `dfdlx`, and `math` format consistent `Parse` vs `Unparse` diagnostics
/// without duplicating `ExprContext::is_parsing` checks.
pub(super) struct FnCallCtx<'a> {
    /// Qualified function name as parsed from the DFDL expression (preserving any prefix).
    pub(super) name: &'a QName,
    /// Processing error kind derived from the active phase (`Parse` or `Unparse`).
    pub(super) proc_kind: DFDLErrorKind,
    /// Human-readable phase prefix (`"Parse Error"` or `"Unparse Error"`) for messages.
    pub(super) proc_pfx: &'static str,
}

/// Evaluates a DFDL, XPath, XSD, math, or user-defined function call from evaluated arguments.
///
/// Convenience test entry point that resolves the active `FunctionRegistry` (preferring the
/// per-context registry over the global fallback) and resolves the target `FnNamespace` from
/// `ctx.in_scope_namespaces` before delegating to `eval_fn_call_with_resolved`.
///
/// # Arguments
/// - `name`: Qualified function name (`QName`) from the expression AST.
/// - `args`: Slice of already-evaluated argument values in call order.
/// - `ctx`: Expression evaluation context carrying namespaces, phase, and optional registry.
///
/// # Returns
/// `Ok(DfdlValue)` produced by the matching UDF or built-in function evaluator.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` for unsupported functions or arity mismatches,
/// or a phase-appropriate processing/expression error reported by the invoked function.
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
#[doc(hidden)]
pub fn eval_fn_call(
    name: &QName,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> DFDLResult<DfdlValue> {
    // Only acquire the global registry handle when the context does not override it.
    let global_reg = if ctx.function_registry.is_none() {
        get_global_function_registry()
    } else {
        None
    };
    let active_registry = ctx.function_registry.or(global_reg.as_deref());
    // Resolve namespace classification and raw URI using the active UDF registry for default-ns lookup.
    let (ns, resolved_uri) =
        namespace::resolve_fn_target(name, ctx.in_scope_namespaces, active_registry);
    eval_fn_call_with_resolved(name, ns, resolved_uri, active_registry, args, ctx)
}

/// Evaluates a function call using a pre-resolved `FnNamespace`, raw URI, and `FunctionRegistry`.
///
/// Separated from `eval_fn_call` so the main expression evaluator (`dfdl_core::expr::eval`) can
/// resolve the function target once, intercept special forms needing unevaluated path ASTs
/// (such as zero-arg `fn:string()` or `fn:local-name()`), and then pass evaluated `args` here.
///
/// # Arguments
/// - `name`: Qualified function name (`QName`) preserving any caller prefix for diagnostics.
/// - `ns`: Classified `FnNamespace` returned by `resolve_fn_target`.
/// - `resolved_uri`: Raw XML namespace URI associated with `ns`, or `None` if `Unresolved`.
/// - `active_registry`: Optional active `FunctionRegistry` checked before built-in dispatch.
/// - `args`: Slice of already-evaluated argument values in positional order.
/// - `ctx`: Active expression evaluation context (phase, variables, namespaces, infoset).
///
/// # Returns
/// `Ok(DfdlValue)` returned by the first matching UDF provider or built-in evaluator.
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition` if built-in arity bounds fail or no handler matches
///   `(ns, name.local_name)`.
/// - Any `DFDLError` propagated from a registered UDF or built-in function evaluator.
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
pub(super) fn eval_fn_call_with_resolved(
    name: &QName,
    ns: FnNamespace<'_>,
    resolved_uri: Option<&str>,
    active_registry: Option<&FunctionRegistry>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> DFDLResult<DfdlValue> {
    // 1. Check the UDF/extension registry first whenever a concrete namespace URI is available.
    if let (Some(reg), Some(uri)) = (active_registry, resolved_uri) {
        if let Some(res) = reg.evaluate(uri, name, args, ctx) {
            return res;
        }
    }

    // 2. Enforce runtime arity bounds before routing into built-in function evaluators.
    if let Some((min_args, max_args)) = builtin_fn_arity(ns, name.local_name.as_str()) {
        if !(min_args..=max_args).contains(&args.len()) {
            let display = format_fn_display_name(name, ns);
            let msg = format_arity_error(&display, min_args, max_args);
            return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
        }
    }

    // 3. Build phase-aware error metadata shared across all built-in evaluators.
    let proc_kind = ctx.processing_error_kind();
    let proc_pfx = if ctx.is_parsing {
        "Parse Error"
    } else {
        "Unparse Error"
    };
    let call = FnCallCtx {
        name,
        proc_kind,
        proc_pfx,
    };

    // 4. Route built-in namespaces to their family evaluators; custom/unresolved fall through.
    let result = match ns {
        FnNamespace::Fn => xpath::eval(&call, args, ctx),
        FnNamespace::Xsd => xsd::eval(&call, args, ctx),
        FnNamespace::Dfdl => dfdl::eval(&call, args, ctx),
        FnNamespace::Dfdlx => {
            if ctx.disallow_extensions {
                let msg = alloc::format!(
                    "Schema Definition Error: Extension function '{}' is disallowed when disallow_extensions is enabled",
                    name.local_name
                );
                Some(Err(DFDLError::sde(
                    dfdl_types::SdeKind::DisallowedExtension,
                    &msg,
                )))
            } else {
                dfdlx::eval(&call, args, ctx)
            }
        }
        FnNamespace::Math => math::eval(&call, args),
        FnNamespace::Custom(_) | FnNamespace::Unresolved => None,
    };
    if let Some(res) = result {
        return res;
    }

    // 5. Neither the registry nor any built-in evaluator recognized this function.
    let func_name = if let Some(ref pfx) = name.prefix {
        alloc::format!("{}:{}", pfx, name.local_name)
    } else {
        name.local_name.clone()
    };
    let msg = alloc::format!(
        "Schema Definition Error: Unsupported function: {}",
        func_name
    );
    Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg))
}
