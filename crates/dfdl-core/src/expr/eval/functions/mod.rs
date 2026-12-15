//! Standard XPath and DFDL function evaluation.
//!
//! Normative reference: [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/), [Apache Daffodil UDFs](https://daffodil.apache.org/udf/).

pub mod namespace;
pub mod registry;
#[cfg(test)]
mod test_udfs;

mod dfdl;
mod dfdlx;
mod math;
mod shared;
mod xpath;
mod xsd;

pub use namespace::{
    FnNamespace, DAFFODIL_EXT_NS, DFDLX_NS, DFDL_NS, FN_NS, MATH_NS, XSD_NS, resolve_fn_uri,
};
pub use registry::{
    FunctionNamespaceProvider, FunctionRegistry, UserDefinedFunction,
    get_global_function_registry,
};
#[cfg(any(feature = "std", test))]
pub use registry::{FunctionRegistryInitFn, set_default_function_init, set_global_function_registry};

extern crate alloc;

use super::context::ExprContext;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::types::QName;

pub(crate) use dfdl::check_term_constraints;
use namespace::{builtin_fn_arity, format_arity_error, format_fn_display_name};
#[cfg(test)]
use namespace::resolve_fn_target;

/// Shared call metadata and error-kind context for a single built-in function invocation.
pub(super) struct FnCallCtx<'a> {
    pub(super) name: &'a QName,
    pub(super) proc_kind: DFDLErrorKind,
    pub(super) proc_pfx: &'static str,
}

/// Evaluates a DFDL/XPath/UDF function call from already-evaluated argument values.
#[cfg(test)]
pub(crate) fn eval_fn_call(
    name: &QName,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> DFDLResult<DfdlValue> {
    let global_reg = if ctx.function_registry.is_none() {
        get_global_function_registry()
    } else {
        None
    };
    let active_registry = ctx.function_registry.or(global_reg.as_deref());
    let (ns, resolved_uri) = resolve_fn_target(name, ctx.in_scope_namespaces, active_registry);
    eval_fn_call_with_resolved(name, ns, resolved_uri, active_registry, args, ctx)
}

/// Evaluates a function call using an already-resolved namespace and active [`FunctionRegistry`].
pub(super) fn eval_fn_call_with_resolved(
    name: &QName,
    ns: FnNamespace<'_>,
    resolved_uri: Option<&str>,
    active_registry: Option<&FunctionRegistry>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> DFDLResult<DfdlValue> {
    if let (Some(reg), Some(uri)) = (active_registry, resolved_uri) {
        if let Some(res) = reg.evaluate(uri, name, args, ctx) {
            return res;
        }
    }

    if let Some((min_args, max_args)) = builtin_fn_arity(ns, name.local_name.as_str()) {
        if !(min_args..=max_args).contains(&args.len()) {
            let display = format_fn_display_name(name, ns);
            let msg = format_arity_error(&display, min_args, max_args);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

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

    let result = match ns {
        FnNamespace::Fn => xpath::eval(&call, args, ctx),
        FnNamespace::Xsd => xsd::eval(&call, args),
        FnNamespace::Dfdl => dfdl::eval(&call, args, ctx),
        FnNamespace::Dfdlx => dfdlx::eval(&call, args, ctx),
        FnNamespace::Math => math::eval(&call, args),
        FnNamespace::Custom(_) | FnNamespace::Unresolved => None,
    };
    if let Some(res) = result {
        return res;
    }

    let func_name = if let Some(ref pfx) = name.prefix {
        alloc::format!("{}:{}", pfx, name.local_name)
    } else {
        name.local_name.clone()
    };
    let msg = alloc::format!(
        "Schema Definition Error: Unsupported function: {}",
        func_name
    );
    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
}
