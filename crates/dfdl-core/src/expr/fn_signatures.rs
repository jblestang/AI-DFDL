//! Pure static function namespace classification, built-in arity tables, and
//! variable QName scope resolution.
//!
//! Lives in `dfdl-core` so compile-time schema validation (`path_validation`,
//! `expr_plan`) never depends upward on the `dfdl-expression` runtime evaluator.

extern crate alloc;
use alloc::format;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::types::QName;

/// Standard XPath 2.0 Functions & Operators namespace URI (`fn:` / `xpath:`).
pub const FN_NS: &str = "http://www.w3.org/2005/xpath-functions";
/// Standard W3C XML Schema namespace URI (`xs:` / `xsd:`).
pub const XSD_NS: &str = "http://www.w3.org/2001/XMLSchema";
/// Standard OGF DFDL 1.0 namespace URI (`dfdl:`).
pub const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
/// Standard OGF DFDL 1.0 extension functions namespace URI (`dfdlx:`).
pub const DFDLX_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/extensions";
/// Legacy Apache Daffodil extension namespace URI (`daf:`), mapped to `FnNamespace::Dfdlx`.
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
    /// Classifies an XML namespace URI into a `FnNamespace`.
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

    /// Returns the canonical namespace URI for this variant, or `None` when `Self::Unresolved`.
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

    /// Returns the conventional diagnostic prefix for built-in namespaces.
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
/// falling back to standard DFDL/XPath prefixes when undeclared in scope.
#[must_use]
pub fn resolve_fn_uri<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
) -> Option<&'a str> {
    if let Some(ref ns) = name.namespace {
        return Some(ns.as_str());
    }
    if let Some(pfx) = name.prefix.as_deref().filter(|p| !p.is_empty()) {
        if let Some((_, uri)) = in_scope_namespaces.iter().rev().find(|(p, _)| p == pfx) {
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

/// Resolves both the classified `FnNamespace` and raw URI of a function call using a
/// caller-supplied default-namespace UDF predicate `has_udf(uri, local_name)`.
#[must_use]
pub fn resolve_fn_target_with<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
    has_udf: impl Fn(&str, &str) -> bool,
) -> (FnNamespace<'a>, Option<&'a str>) {
    if name.namespace.is_none() && name.prefix.as_deref().is_none_or(str::is_empty) {
        if let Some((_, default_uri)) = in_scope_namespaces.iter().rev().find(|(p, _)| p.is_empty())
        {
            if !default_uri.is_empty() && has_udf(default_uri.as_str(), &name.local_name) {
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

/// Static variant of `resolve_fn_target_with` with no runtime UDF registry attached.
#[must_use]
pub fn resolve_fn_target_static<'a>(
    name: &'a QName,
    in_scope_namespaces: &'a [(String, String)],
) -> (FnNamespace<'a>, Option<&'a str>) {
    resolve_fn_target_with(name, in_scope_namespaces, |_, _| false)
}

/// Formats a function `QName` for Schema Definition Error messages.
#[must_use]
pub fn format_fn_display_name(name: &QName, ns: FnNamespace<'_>) -> String {
    if let Some(pfx) = name.prefix.as_deref().filter(|p| !p.is_empty()) {
        format!("{}:{}", pfx, name.local_name)
    } else if let Some(pfx) = ns.canonical_prefix() {
        format!("{}:{}", pfx, name.local_name)
    } else {
        String::from(name.local_name.as_str())
    }
}

/// Returns inclusive `(min_args, max_args)` arity bounds for `dfdl:*` built-in functions.
#[must_use]
pub fn dfdl_arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "occursIndex" => Some((0, 0)),
        "checkConstraints" => Some((0, 1)),
        "containsDFDLEntities"
        | "decodeDFDLEntities"
        | "encodeDFDLEntities"
        | "timeZoneFromDateTime"
        | "timeZoneFromTime"
        | "timeZoneFromDate"
        | "int"
        | "long"
        | "short"
        | "byte"
        | "unsignedLong"
        | "unsignedInt"
        | "unsignedShort"
        | "unsignedByte"
        | "hexBinary"
        | "property" => Some((1, 1)),
        "valueLength" | "contentLength" | "testBit" => Some((2, 2)),
        "checkRangeInclusive" | "checkRangeExclusive" => Some((3, 3)),
        "setBits" => Some((8, 8)),
        _ => None,
    }
}

/// Returns inclusive `(min_args, max_args)` arity bounds for `dfdlx:*` / `daf:*` extensions.
#[must_use]
pub fn dfdlx_arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "currentPosition" => Some((0, 1)),
        "bitNot" | "doubleFromRawLong" | "doubleToRawLong" => Some((1, 1)),
        "trace" | "roundHalfToEven" => Some((1, 2)),
        "lookAhead" | "bitAnd" | "bitOr" | "bitXor" | "leftShift" | "rightShift" => Some((2, 2)),
        _ => None,
    }
}

/// Returns inclusive `(min_args, max_args)` arity bounds for `math:*` functions.
#[must_use]
pub fn math_arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "pow" => Some((2, 2)),
        _ => None,
    }
}

/// Returns inclusive `(min_args, max_args)` arity bounds for `fn:*` XPath 2.0 functions.
#[must_use]
pub fn xpath_arity(local: &str) -> Option<(usize, usize)> {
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

/// Returns inclusive `(min_args, max_args)` arity bounds for `xs:*` / `xsd:*` constructors.
#[must_use]
pub fn xsd_arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "string" | "boolean" | "double" | "float" | "decimal" | "integer"
        | "nonNegativeInteger" | "int" | "long" | "short" | "byte" | "unsignedLong"
        | "unsignedInt" | "unsignedShort" | "unsignedByte" | "date" | "time" | "dateTime"
        | "hexBinary" => Some((1, 1)),
        _ => None,
    }
}

/// Returns inclusive `(min_args, max_args)` runtime arity bounds for built-in functions.
#[must_use]
pub fn builtin_fn_arity(ns: FnNamespace<'_>, local: &str) -> Option<(usize, usize)> {
    match ns {
        FnNamespace::Fn => xpath_arity(local),
        FnNamespace::Xsd => xsd_arity(local),
        FnNamespace::Dfdl => dfdl_arity(local),
        FnNamespace::Dfdlx => dfdlx_arity(local),
        FnNamespace::Math => math_arity(local),
        FnNamespace::Custom(_) | FnNamespace::Unresolved => None,
    }
}

/// Returns inclusive `(min_args, max_args)` arity bounds enforced during static schema compilation.
#[must_use]
pub fn static_builtin_fn_arity(ns: FnNamespace<'_>, local: &str) -> Option<(usize, usize)> {
    if ns == FnNamespace::Fn && local == "string-length" {
        return Some((1, 1));
    }
    builtin_fn_arity(ns, local)
}

/// Formats a consistent Schema Definition Error message for a function arity mismatch.
#[must_use]
pub fn format_arity_error(display_name: &str, min_args: usize, max_args: usize) -> String {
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

/// Resolves a variable `QName` against active lexical `(prefix, uri)` bindings.
pub fn resolve_var_qname_in_scope(
    name: &QName,
    in_scope_namespaces: &[(String, String)],
) -> DFDLResult<(QName, bool)> {
    if name.namespace.is_some() {
        return Ok((name.clone(), true));
    }
    if let Some(ref pfx) = name.prefix {
        if let Some((_, uri)) = in_scope_namespaces.iter().rev().find(|(p, _)| p == pfx) {
            return Ok((
                QName::with_namespace(uri.as_str(), name.local_name.as_str(), Some(pfx.as_str())),
                true,
            ));
        }
        if !in_scope_namespaces.is_empty() {
            let msg = format!(
                "Schema Definition Error: Unbound namespace prefix '{}' in variable '${}:{}'",
                pfx, pfx, name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if pfx == "dfdl" {
            return Ok((
                QName::with_namespace(DFDL_NS, name.local_name.as_str(), Some("dfdl")),
                true,
            ));
        }
        return Ok((name.clone(), false));
    }
    if let Some((_, uri)) = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .filter(|(_, u)| !u.is_empty() && u.as_str() != XSD_NS)
    {
        return Ok((
            QName::with_namespace(uri.as_str(), name.local_name.as_str(), None),
            true,
        ));
    }
    Ok((name.clone(), false))
}
