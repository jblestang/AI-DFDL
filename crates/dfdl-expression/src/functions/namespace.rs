//! Function namespace classification and arity metadata re-exported from `dfdl-core`.

use alloc::string::String;

use crate::context::registry::FunctionRegistry;
pub use dfdl_core::expr::fn_signatures::{
    builtin_fn_arity, format_arity_error, format_fn_display_name, resolve_fn_target_static,
    resolve_fn_target_with, resolve_fn_uri, resolve_var_qname_in_scope, static_builtin_fn_arity,
    FnNamespace, DAFFODIL_EXT_NS, DFDLX_NS, DFDL_NS, FN_NS, MATH_NS, XSD_NS,
};
use dfdl_types::types::QName;

/// Resolves both the classified `FnNamespace` and raw URI of a function call, taking
/// into account default-namespace (`xmlns="..."`) bindings for registered user-defined functions.
#[must_use]
pub fn resolve_fn_target<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
    registry: Option<&FunctionRegistry>,
) -> (FnNamespace<'a>, Option<&'a str>) {
    resolve_fn_target_with(name, in_scope_namespaces, |uri, local| {
        registry.is_some_and(|reg| reg.contains(uri, local))
    })
}
