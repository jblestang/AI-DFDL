//! Function namespace classification, prefix resolution, and unified arity metadata.
//!
//! Centralizes XML namespace URIs for XPath 2.0 (`fn`), XML Schema (`xs`), DFDL (`dfdl`),
//! DFDL extensions (`dfdlx` / `daf`), and XPath math (`math`), along with single-source
//! resolution and built-in function arity tables shared by static validation and runtime
//! evaluation.
//!
//! Normative reference: [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069), [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [Apache Daffodil UDFs](https://daffodil.apache.org/udf/).

extern crate alloc;

use alloc::format;
use alloc::string::String;

use super::registry::FunctionRegistry;
use crate::types::QName;

/// Standard XPath 2.0 Functions & Operators namespace URI (`fn:`).
pub const FN_NS: &str = "http://www.w3.org/2005/xpath-functions";
/// Standard W3C XML Schema namespace URI (`xs:` / `xsd:`).
pub const XSD_NS: &str = "http://www.w3.org/2001/XMLSchema";
/// Standard OGF DFDL 1.0 namespace URI (`dfdl:`).
pub const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
/// Standard OGF DFDL 1.0 extension functions namespace URI (`dfdlx:`).
pub const DFDLX_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/extensions";
/// Legacy Apache Daffodil extension namespace URI (`daf:`), mapped to [`FnNamespace::Dfdlx`].
pub const DAFFODIL_EXT_NS: &str = "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext";
/// Standard XPath 3.0 / DFDL math functions namespace URI (`math:`).
pub const MATH_NS: &str = "http://www.w3.org/2005/xpath-functions/math";

/// Canonical classification of a resolved function namespace URI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FnNamespace<'a> {
    /// XPath 2.0 standard functions (`http://www.w3.org/2005/xpath-functions`).
    Fn,
    /// XML Schema constructor functions (`http://www.w3.org/2001/XMLSchema`).
    Xsd,
    /// DFDL 1.0 standard functions (`http://www.ogf.org/dfdl/dfdl-1.0/`).
    Dfdl,
    /// DFDL / Daffodil extension functions (`dfdlx:` or `daf:`).
    Dfdlx,
    /// XPath math functions (`http://www.w3.org/2005/xpath-functions/math`).
    Math,
    /// Any declared non-builtin namespace URI (e.g., user-defined function namespaces).
    Custom(&'a str),
    /// Function call whose prefix is undeclared and not a recognized built-in prefix.
    Unresolved,
}

impl<'a> FnNamespace<'a> {
    /// Classifies an XML namespace URI into a [`FnNamespace`].
    #[inline]
    #[must_use]
    pub fn from_uri(uri: &'a str) -> Self {
        match uri {
            FN_NS => Self::Fn,
            XSD_NS => Self::Xsd,
            DFDL_NS => Self::Dfdl,
            DFDLX_NS | DAFFODIL_EXT_NS => Self::Dfdlx,
            MATH_NS => Self::Math,
            other => Self::Custom(other),
        }
    }

    /// Returns the canonical namespace URI for this variant, or `None` when [`Self::Unresolved`].
    #[inline]
    #[must_use]
    pub const fn canonical_uri(&self) -> Option<&'a str> {
        match *self {
            Self::Fn => Some(FN_NS),
            Self::Xsd => Some(XSD_NS),
            Self::Dfdl => Some(DFDL_NS),
            Self::Dfdlx => Some(DFDLX_NS),
            Self::Math => Some(MATH_NS),
            Self::Custom(uri) => Some(uri),
            Self::Unresolved => None,
        }
    }

    /// Returns the conventional diagnostic prefix for built-in namespaces, or `None` for custom/unresolved.
    #[inline]
    #[must_use]
    pub const fn canonical_prefix(&self) -> Option<&'static str> {
        match *self {
            Self::Fn => Some("fn"),
            Self::Xsd => Some("xs"),
            Self::Dfdl => Some("dfdl"),
            Self::Dfdlx => Some("dfdlx"),
            Self::Math => Some("math"),
            Self::Custom(_) | Self::Unresolved => None,
        }
    }

    /// Returns `true` for built-in DFDL/XPath/XSD/Math namespaces.
    #[inline]
    #[must_use]
    pub const fn is_builtin(&self) -> bool {
        matches!(
            *self,
            Self::Fn | Self::Xsd | Self::Dfdl | Self::Dfdlx | Self::Math
        )
    }
}

/// Resolves the XML namespace URI of a function [`QName`] against `in_scope_namespaces`,
/// falling back to standard DFDL/XPath prefixes when the prefix is undeclared in scope.
///
/// Unprefixed function names default to [`FN_NS`] unless resolved as a default-namespace
/// user-defined function via `resolve_fn_target`.
#[must_use]
pub fn resolve_fn_uri<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
) -> Option<&'a str> {
    if let Some(ref ns) = name.namespace {
        return Some(ns.as_str());
    }
    if let Some(pfx) = name.prefix.as_deref().filter(|p| !p.is_empty()) {
        if let Some((_, uri)) = in_scope_namespaces
            .iter()
            .rev()
            .find(|(p, _)| p == pfx)
        {
            return Some(uri.as_str());
        }
        return match pfx {
            "fn" | "xpath" => Some(FN_NS),
            "xs" | "xsd" => Some(XSD_NS),
            "dfdl" => Some(DFDL_NS),
            "dfdlx" | "daf" => Some(DFDLX_NS),
            "math" => Some(MATH_NS),
            _ => None,
        };
    }
    Some(FN_NS)
}

/// Resolves both the classified [`FnNamespace`] and raw URI of a function call, taking
/// into account default-namespace (`xmlns="..."`) bindings for registered user-defined functions.
///
/// When an unprefixed call matches a function registered in `registry` under the active
/// default namespace (`""`), that namespace takes precedence; otherwise it falls back to
/// standard XPath default function namespace resolution ([`FN_NS`]).
#[must_use]
pub(crate) fn resolve_fn_target<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
    registry: Option<&FunctionRegistry>,
) -> (FnNamespace<'a>, Option<&'a str>) {
    if name.namespace.is_none() && name.prefix.as_deref().is_none_or(str::is_empty) {
        if let Some((_, default_uri)) = in_scope_namespaces.iter().rev().find(|(p, _)| p.is_empty())
        {
            if !default_uri.is_empty()
                && registry.is_some_and(|reg| reg.contains(default_uri, &name.local_name))
            {
                let uri = default_uri.as_str();
                return (FnNamespace::from_uri(uri), Some(uri));
            }
        }
    }
    match resolve_fn_uri(name, in_scope_namespaces) {
        Some(uri) => (FnNamespace::from_uri(uri), Some(uri)),
        None => (FnNamespace::Unresolved, None),
    }
}

/// Formats a function [`QName`] for Schema Definition Error messages, preserving the caller's
/// prefix when present or synthesizing the canonical built-in prefix.
#[must_use]
pub(crate) fn format_fn_display_name(name: &QName, ns: FnNamespace<'_>) -> String {
    if let Some(pfx) = name.prefix.as_deref().filter(|p| !p.is_empty()) {
        format!("{}:{}", pfx, name.local_name)
    } else if let Some(pfx) = ns.canonical_prefix() {
        format!("{}:{}", pfx, name.local_name)
    } else {
        name.local_name.clone()
    }
}

/// Returns the inclusive `(min_args, max_args)` arity bounds for built-in functions
/// evaluated at runtime, or `None` when the function is custom or unknown.
///
/// Uses `usize::MAX` for unbounded variadic functions such as `fn:concat`.
#[must_use]
pub(crate) fn builtin_fn_arity(ns: FnNamespace<'_>, local: &str) -> Option<(usize, usize)> {
    match ns {
        FnNamespace::Fn => super::xpath::arity(local),
        FnNamespace::Xsd => super::xsd::arity(local),
        FnNamespace::Dfdl => super::dfdl::arity(local),
        FnNamespace::Dfdlx => super::dfdlx::arity(local),
        FnNamespace::Math => super::math::arity(local),
        FnNamespace::Custom(_) | FnNamespace::Unresolved => None,
    }
}

/// Returns the inclusive `(min_args, max_args)` arity bounds enforced during static
/// schema compilation.
///
/// Differs from [`builtin_fn_arity`] for `fn:string-length`, which requires 1 argument per
/// DFDL 1.0 §18.5.2 static expression rules while runtime evaluation retains 0-arg context support.
#[must_use]
#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub(crate) fn static_builtin_fn_arity(ns: FnNamespace<'_>, local: &str) -> Option<(usize, usize)> {
    if ns == FnNamespace::Fn && local == "string-length" {
        return Some((1, 1));
    }
    builtin_fn_arity(ns, local)
}

/// Formats a consistent Schema Definition Error message for a function arity mismatch.
#[must_use]
pub(crate) fn format_arity_error(display_name: &str, min_args: usize, max_args: usize) -> String {
    if min_args == max_args {
        format!(
            "Schema Definition Error: The {} function requires {} argument(s).",
            display_name, min_args
        )
    } else if max_args == usize::MAX {
        format!(
            "Schema Definition Error: The {} function requires at least {} argument(s).",
            display_name, min_args
        )
    } else {
        format!(
            "Schema Definition Error: The {} function requires {} to {} argument(s).",
            display_name, min_args, max_args
        )
    }
}
