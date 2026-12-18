//! Function namespace classification, prefix resolution, and unified arity metadata.
//!
//! # Architecture Role
//! Centralizes XML namespace URIs for XPath 2.0 (`fn`), XML Schema (`xs` / `xsd`),
//! DFDL 1.0 (`dfdl`), DFDL extensions (`dfdlx` / `daf`), and XPath math (`math`),
//! providing single-source prefix resolution and built-in arity tables shared by
//! static schema path validation (`static_builtin_fn_arity`) and runtime evaluation
//! (`builtin_fn_arity`).
//!
//! # Resolution & Arity Invariants
//! - Explicit `QName::namespace` wins over lexical prefix lookup, which in turn searches
//!   `in_scope_namespaces` from innermost to outermost declaration before falling back
//!   to standard built-in prefixes.
//! - Unprefixed calls consult active `xmlns="..."` default-namespace UDF registrations
//!   before defaulting to `FN_NS` (`http://www.w3.org/2005/xpath-functions`).
//! - Static compilation enforces stricter arity for `fn:string-length` (exactly 1 arg
//!   per DFDL 1.0 §18.5.2), while runtime allows 0-arg context coercion.
//!
//! # Normative References
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Standard XPath Functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)

extern crate alloc;

use alloc::format;
use alloc::string::String;

use super::registry::FunctionRegistry;
use crate::types::QName;

/// Standard XPath 2.0 Functions & Operators namespace URI (`fn:` / `xpath:`).
///
/// Also serves as the default function namespace for unprefixed built-in calls.
/// See [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224).
pub const FN_NS: &str = "http://www.w3.org/2005/xpath-functions";
/// Standard W3C XML Schema namespace URI (`xs:` / `xsd:`).
///
/// Used for constructor and type-casting functions such as `xs:int` or `xs:hexBinary`.
/// See [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).
pub const XSD_NS: &str = "http://www.w3.org/2001/XMLSchema";
/// Standard OGF DFDL 1.0 namespace URI (`dfdl:`).
///
/// Covers DFDL-specific runtime functions such as `dfdl:contentLength` and `dfdl:valueLength`.
/// See [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225).
pub const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
/// Standard OGF DFDL 1.0 extension functions namespace URI (`dfdlx:`).
///
/// Canonical URI shared with legacy `DAFFODIL_EXT_NS` (`daf:`) for Daffodil extensions.
pub const DFDLX_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/extensions";
/// Legacy Apache Daffodil extension namespace URI (`daf:`), mapped to `FnNamespace::Dfdlx`.
///
/// Retained for backward compatibility with schemas binding the older `urn:ogf:dfdl:...` URI.
pub const DAFFODIL_EXT_NS: &str = "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext";
/// Standard XPath 3.0 / DFDL math functions namespace URI (`math:`).
///
/// Covers trigonometric, logarithmic, and power functions (e.g., `math:pow`, `math:sqrt`).
pub const MATH_NS: &str = "http://www.w3.org/2005/xpath-functions/math";

/// Canonical classification of a resolved function namespace URI.
///
/// Borrows any non-builtin URI slice (`Custom(&'a str)`) directly from the caller's
/// `QName` or in-scope namespace binding table, and distinguishes declared unknown
/// namespaces (`Custom`) from undeclared prefixes (`Unresolved`).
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
    /// Classifies an XML namespace URI into a `FnNamespace`.
    ///
    /// Both `DFDLX_NS` and the legacy `DAFFODIL_EXT_NS` map to `FnNamespace::Dfdlx` so
    /// downstream evaluators handle both URIs uniformly.
    ///
    /// # Arguments
    /// - `uri`: Concrete XML namespace URI string slice.
    ///
    /// # Returns
    /// The matching built-in `FnNamespace` variant, or `FnNamespace::Custom(uri)` for any
    /// unrecognized URI.
    #[inline]
    #[must_use]
    pub fn from_uri(uri: &'a str) -> Self {
        match uri {
            FN_NS => Self::Fn,
            XSD_NS => Self::Xsd,
            DFDL_NS => Self::Dfdl,
            // Normalize both standard `dfdlx:` and legacy `daf:` extension URIs to `Dfdlx`.
            DFDLX_NS | DAFFODIL_EXT_NS => Self::Dfdlx,
            MATH_NS => Self::Math,
            other => Self::Custom(other),
        }
    }

    /// Returns the canonical namespace URI for this variant, or `None` when `Self::Unresolved`.
    ///
    /// Note that `Self::Dfdlx` always canonicalizes to `DFDLX_NS`, while `Self::Custom(uri)`
    /// returns the borrowed custom URI verbatim.
    ///
    /// # Returns
    /// `Some(uri)` for every resolved built-in or custom namespace, or `None` for `Unresolved`.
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
    ///
    /// Used by `format_fn_display_name` when formatting Schema Definition Error messages
    /// for unprefixed built-in calls (for example, displaying `fn:concat` for `concat`).
    ///
    /// # Returns
    /// Static canonical prefix (`"fn"`, `"xs"`, `"dfdl"`, `"dfdlx"`, `"math"`), or `None`.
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

    /// Returns `true` for built-in DFDL, XPath, XSD, and Math namespaces.
    ///
    /// # Returns
    /// `true` for `Fn`, `Xsd`, `Dfdl`, `Dfdlx`, and `Math`; `false` for `Custom` and `Unresolved`.
    #[inline]
    #[must_use]
    pub const fn is_builtin(&self) -> bool {
        matches!(
            *self,
            Self::Fn | Self::Xsd | Self::Dfdl | Self::Dfdlx | Self::Math
        )
    }
}

/// Resolves the XML namespace URI of a function `QName` against `in_scope_namespaces`,
/// falling back to standard DFDL/XPath prefixes when the prefix is undeclared in scope.
///
/// Resolution follows this precedence order:
/// 1. Pre-resolved `name.namespace` attached to the `QName` (if `Some`).
/// 2. Reverse scan of `in_scope_namespaces` for an explicit non-empty `name.prefix` so
///    innermost shadowed `xmlns:pfx` bindings win.
/// 3. Well-known built-in prefix fallback (`fn`/`xpath`, `xs`/`xsd`, `dfdl`, `dfdlx`/`daf`,
///    `math`) for schemas/tests omitting explicit namespace declarations.
/// 4. Unprefixed calls default to `FN_NS` unless handled as a default-namespace UDF via
///    `resolve_fn_target`.
///
/// # Arguments
/// - `name`: Parsed function `QName` containing optional namespace, optional prefix, and local name.
/// - `in_scope_namespaces`: Active `(prefix, uri)` bindings ordered from outermost to innermost scope.
///
/// # Returns
/// `Some(uri)` when resolved via pre-bound URI, in-scope prefix, built-in fallback, or default
/// XPath namespace; `None` only when an explicit prefix is neither in scope nor built-in.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
#[must_use]
pub fn resolve_fn_uri<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
) -> Option<&'a str> {
    // 1. Trust a namespace URI already resolved on the QName itself.
    if let Some(ref ns) = name.namespace {
        return Some(ns.as_str());
    }
    // 2. When a non-empty prefix is present, search innermost-first in scope, then built-in aliases.
    if let Some(pfx) = name.prefix.as_deref().filter(|p| !p.is_empty()) {
        if let Some((_, uri)) = in_scope_namespaces
            .iter()
            .rev()
            .find(|(p, _)| p == pfx)
        {
            return Some(uri.as_str());
        }
        // Fallback for well-known standard prefixes when omitted from `in_scope_namespaces`.
        return match pfx {
            "fn" | "xpath" => Some(FN_NS),
            "xs" | "xsd" => Some(XSD_NS),
            "dfdl" => Some(DFDL_NS),
            "dfdlx" | "daf" => Some(DFDLX_NS),
            "math" => Some(MATH_NS),
            _ => None,
        };
    }
    // 3. Unprefixed function calls default to XPath 2.0 `fn:` per XPath default function namespace rules.
    Some(FN_NS)
}

/// Resolves both the classified `FnNamespace` and raw URI of a function call, taking
/// into account default-namespace (`xmlns="..."`) bindings for registered user-defined functions.
///
/// When an unprefixed call matches a function registered in `registry` under the active
/// non-empty default namespace (`""`), that namespace takes precedence; otherwise it falls
/// back to standard XPath default function namespace resolution (`FN_NS`) via `resolve_fn_uri`.
///
/// # Arguments
/// - `name`: Function `QName` from the expression AST or test call.
/// - `in_scope_namespaces`: Active `(prefix, uri)` bindings ordered outer-to-inner; `""` denotes `xmlns="..."`.
/// - `registry`: Optional active `FunctionRegistry` used to probe default-namespace UDF ownership.
///
/// # Returns
/// A `(FnNamespace, Option<&str>)` pair containing the classified namespace variant and its
/// raw URI (preserving `DAFFODIL_EXT_NS` if bound so custom UDF overrides can still match), or
/// `(FnNamespace::Unresolved, None)` when an explicit prefix cannot be resolved.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
#[must_use]
pub(crate) fn resolve_fn_target<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
    registry: Option<&FunctionRegistry>,
) -> (FnNamespace<'a>, Option<&'a str>) {
    // Only unprefixed QNames without an explicit URI can be captured by a default `xmlns="..."` UDF.
    if name.namespace.is_none() && name.prefix.as_deref().is_none_or(str::is_empty) {
        if let Some((_, default_uri)) = in_scope_namespaces.iter().rev().find(|(p, _)| p.is_empty())
        {
            // Ignore `xmlns=""` (empty URI unbinds default namespace) and require a matching UDF entry
            // so standard unprefixed XPath calls like `string()` still resolve to `FN_NS`.
            if !default_uri.is_empty()
                && registry.is_some_and(|reg| reg.contains(default_uri, &name.local_name))
            {
                let uri = default_uri.as_str();
                return (FnNamespace::from_uri(uri), Some(uri));
            }
        }
    }
    // Fall back to standard prefix / built-in / XPath-default resolution.
    match resolve_fn_uri(name, in_scope_namespaces) {
        Some(uri) => (FnNamespace::from_uri(uri), Some(uri)),
        None => (FnNamespace::Unresolved, None),
    }
}

/// Formats a function `QName` for Schema Definition Error messages, preserving the caller's
/// prefix when present or synthesizing the canonical built-in prefix.
///
/// # Arguments
/// - `name`: Function `QName` from the failing call site.
/// - `ns`: Resolved `FnNamespace` used to supply a canonical prefix for unprefixed built-in calls.
///
/// # Returns
/// Formatted `"prefix:local_name"` string when either a caller prefix or built-in canonical
/// prefix exists, or bare `local_name` for unprefixed custom/unresolved calls.
#[must_use]
pub(crate) fn format_fn_display_name(name: &QName, ns: FnNamespace<'_>) -> String {
    if let Some(pfx) = name.prefix.as_deref().filter(|p| !p.is_empty()) {
        // Preserve the schema author's chosen prefix (e.g., `xsd:int` or `daf:error`).
        format!("{}:{}", pfx, name.local_name)
    } else if let Some(pfx) = ns.canonical_prefix() {
        // Synthesize canonical prefix (e.g., `fn:concat`) when called unprefixed.
        format!("{}:{}", pfx, name.local_name)
    } else {
        name.local_name.clone()
    }
}

/// Returns the inclusive `(min_args, max_args)` arity bounds for built-in functions
/// evaluated at runtime, or `None` when the function is custom, unresolved, or unknown.
///
/// Uses `usize::MAX` for unbounded variadic functions such as `fn:concat`.
///
/// # Arguments
/// - `ns`: Classified `FnNamespace` of the function call.
/// - `local`: Unprefixed local function name.
///
/// # Returns
/// `Some((min_args, max_args))` inclusive bounds for known built-ins, or `None` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
#[must_use]
pub(crate) fn builtin_fn_arity(ns: FnNamespace<'_>, local: &str) -> Option<(usize, usize)> {
    // Delegate to the single-source arity table owned by each built-in function module.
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
/// Differs from `builtin_fn_arity` for `fn:string-length`, which requires 1 argument per
/// DFDL 1.0 §18.5.2 static expression rules while runtime evaluation retains 0-arg context support.
///
/// # Arguments
/// - `ns`: Classified `FnNamespace` of the function call.
/// - `local`: Unprefixed local function name.
///
/// # Returns
/// `Some((min_args, max_args))` inclusive static bounds, or `None` for custom/unknown functions.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
#[must_use]
#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub(crate) fn static_builtin_fn_arity(ns: FnNamespace<'_>, local: &str) -> Option<(usize, usize)> {
    // DFDL 1.0 §18.5.2 restricts `fn:string-length` to the 1-argument form in schemas.
    if ns == FnNamespace::Fn && local == "string-length" {
        return Some((1, 1));
    }
    builtin_fn_arity(ns, local)
}

/// Formats a consistent Schema Definition Error message for a function arity mismatch.
///
/// Shared across static path validation and runtime dispatch so diagnostics remain uniform
/// regardless of whether the mismatch is caught during schema compilation or expression eval.
///
/// # Arguments
/// - `display_name`: Qualified function name produced by `format_fn_display_name`.
/// - `min_args`: Minimum inclusive argument count required by the function.
/// - `max_args`: Maximum inclusive argument count accepted (`usize::MAX` denotes unbounded).
///
/// # Returns
/// Human-readable `"Schema Definition Error: ..."` string describing the expected arity.
#[must_use]
pub(crate) fn format_arity_error(display_name: &str, min_args: usize, max_args: usize) -> String {
    if min_args == max_args {
        // Fixed-arity function (e.g., `fn:not` requires 1 argument).
        format!(
            "Schema Definition Error: The {} function requires {} argument(s).",
            display_name, min_args
        )
    } else if max_args == usize::MAX {
        // Unbounded variadic function (e.g., `fn:concat` requires at least 2 arguments).
        format!(
            "Schema Definition Error: The {} function requires at least {} argument(s).",
            display_name, min_args
        )
    } else {
        // Bounded variable-arity function (e.g., `fn:substring` requires 2 to 3 arguments).
        format!(
            "Schema Definition Error: The {} function requires {} to {} argument(s).",
            display_name, min_args, max_args
        )
    }
}
