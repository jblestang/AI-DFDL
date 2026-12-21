//! Core vocabulary types: QNames, Namespaces, SourceLocations, InfosetPaths, Offsets, and Internal IDs.
//!
//! This module defines the foundational data model primitives shared across schema loading,
//! expression parsing/evaluation, and parser/unparser runtimes in `dfdl-core`.
//!
//! # Architecture Overview
//!
//! - **XML Names and Namespaces**: `Namespace`, `QNameRef`, `QNameInner`, `QName`, and
//!   `resolve_prefix_namespace` model XML qualified names with support for Clark notation
//!   (`{namespace}local`), lexical prefixes (`prefix:local`), zero-copy parsing, and
//!   `Arc`-backed copy-on-write cloning.
//! - **Diagnostic Locations**: `SourceLocation` (re-exported from `dfdl_xml`) records 0-based
//!   byte offsets and optional 1-based line/column coordinates for error reporting.
//! - **Infoset Navigation**: `PathAxis`, `StepTarget`, `PathStep`, `InfosetPath`, and
//!   `UnqualifiedPathStepPolicy` represent structured DFDL path expressions with 1-based
//!   predicate indices and pre-parsed predicate AST caches.
//! - **Stream Offsets & Identifiers**: `BitOffset`, `ByteOffset`, and `SymbolId` provide
//!   strongly-typed, panic-free bit/byte stream addressing and compact symbol handles.
//!
//! # Key Invariants
//!
//! - `QName` equality and hashing are prefix-independent: two `QName` values are equal and
//!   hash identically iff `(namespace, local_name)` match, preserving XML namespace semantics
//!   even when different lexical prefixes bind to the same namespace URI.
//! - `BitOffset` and `ByteOffset` arithmetic is strictly checked (`checked_add`, `checked_sub`,
//!   `checked_mul`) and `BitOffset::to_byte_offset` enforces exact 8-bit byte alignment.
//! - `InfosetPath` growth methods (`try_push_step`, `try_push`, `try_push_raw`) use fallible
//!   allocation (`Vec::try_reserve`) and surface `DFDLErrorKind::ImplementationLimit` on OOM.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (DFDL Schema / Namespaces)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Units)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Expression Language / Paths)
//! - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)

extern crate alloc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Represents an owned XML namespace URI or identifier string.
///
/// Wraps a heap-allocated `String` to distinguish namespace URIs from arbitrary strings
/// in `QName` and schema metadata APIs. Note that `Namespace::new` stores the string verbatim
/// without trimming or empty-string normalization; callers needing empty-URI suppression
/// should use `QName::with_namespace`.
///
/// # Normative References
///
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Namespace {
    /// Raw XML namespace URI string (for example `"http://www.ogf.org/dfdl/dfdl-1.0/"`).
    uri: String,
}

impl Namespace {
    /// Creates a new `Namespace` by copying a URI string slice.
    ///
    /// # Arguments
    ///
    /// * `uri` - Namespace URI slice (stored verbatim without normalization).
    ///
    /// # Returns
    ///
    /// A newly allocated `Namespace` wrapping `uri`.
    #[inline]
    pub fn new(uri: &str) -> Self {
        Self {
            uri: String::from(uri),
        }
    }

    /// Returns the underlying namespace URI as a string slice.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` view of the stored namespace URI.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.uri
    }
}

/// Zero-copy borrowed view of an XML Qualified Name (`{ns}local`, `prefix:local`, or `local`).
///
/// Designed for transient parsing and namespace lookup without heap allocation prior to
/// constructing an owned `QName`.
///
/// # Normative References
///
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QNameRef<'a> {
    /// Optional Clark-notation namespace URI extracted from `{ns}local`.
    ///
    /// Note that `{}local` yields `Some("")` to distinguish explicit empty Clark braces
    /// from an unbraced name (`None`).
    pub namespace: Option<&'a str>,
    /// Optional lexical namespace prefix extracted from `prefix:local`.
    pub prefix: Option<&'a str>,
    /// Local name component of the qualified name (never contains `{ns}` or `prefix:` when well-formed).
    pub local: &'a str,
}

impl<'a> QNameRef<'a> {
    /// Parses a trimmed QName reference without heap allocation.
    ///
    /// Supports Clark notation (`{namespace}local`), prefixed names (`prefix:local`), and
    /// unprefixed local names (`local`). Leading and trailing ASCII/Unicode whitespace is
    /// trimmed before inspection.
    ///
    /// # Arguments
    ///
    /// * `raw` - Raw QName string slice to parse.
    ///
    /// # Returns
    ///
    /// A zero-copy `QNameRef` referencing substrings of `raw`. If `raw` begins with `{`
    /// but has no closing `}`, it falls through to colon-splitting or unprefixed handling.
    #[must_use]
    pub fn parse(raw: &'a str) -> Self {
        // Strip surrounding whitespace common in XML attribute values.
        let trimmed = raw.trim();
        // Clark notation `{uri}local` takes precedence over prefix splitting because URIs
        // routinely contain `:` (e.g. `http://...` or `urn:...`).
        if let Some(after_open) = trimmed.strip_prefix('{') {
            if let Some(close) = after_open.find('}') {
                let ns = after_open.get(..close).unwrap_or("");
                let local = after_open.get(close.saturating_add(1)..).unwrap_or("");
                return Self {
                    namespace: Some(ns),
                    prefix: None,
                    local,
                };
            }
        }
        // Standard lexical QName `prefix:local` split on the first colon.
        if let Some((prefix, local)) = trimmed.split_once(':') {
            return Self {
                namespace: None,
                prefix: Some(prefix),
                local,
            };
        }
        // Bare unprefixed local name.
        Self {
            namespace: None,
            prefix: None,
            local: trimmed,
        }
    }

    /// Returns the namespace override (`namespace` from Clark notation) or lexical `prefix`, if present.
    ///
    /// # Returns
    ///
    /// `Some(uri)` for Clark-notated names, `Some(prefix)` for prefixed names, or `None`
    /// for bare unprefixed names.
    #[inline]
    #[must_use]
    pub fn qualifier(&self) -> Option<&'a str> {
        self.namespace.or(self.prefix)
    }
}

/// Resolves an XML namespace URI from an optional `prefix`, fallback `explicit_ns`, and in-scope bindings.
///
/// Searches `in_scope` from innermost to outermost (`rfind`) so nested `xmlns` declarations
/// properly shadow outer bindings.
///
/// # Arguments
///
/// * `prefix` - Optional lexical namespace prefix (`None` selects the default namespace).
/// * `explicit_ns` - Explicit namespace override (for example from Clark notation or schema context).
/// * `in_scope` - Slice of `(prefix, namespace_uri)` pairs ordered outer-to-inner; `""` denotes
///   the default `xmlns="..."` binding.
///
/// # Returns
///
/// The resolved namespace URI slice, or `None` if neither `in_scope` nor `explicit_ns` supplies one.
///
/// # Normative References
///
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
#[must_use]
pub fn resolve_prefix_namespace<'a>(
    prefix: Option<&str>,
    explicit_ns: Option<&'a str>,
    in_scope: &'a [(String, String)],
) -> Option<&'a str> {
    if let Some(p) = prefix {
        // Explicit prefix: prefer innermost in-scope binding, falling back to `explicit_ns`.
        in_scope
            .iter()
            .rfind(|(k, _)| k == p)
            .map(|(_, uri)| uri.as_str())
            .or(explicit_ns)
    } else {
        // Unprefixed name: prefer explicit override, otherwise check innermost default `xmlns=""` binding.
        explicit_ns.or_else(|| {
            in_scope
                .iter()
                .rfind(|(k, _)| k.is_empty())
                .map(|(_, uri)| uri.as_str())
        })
    }
}

/// Dereferences `Namespace` directly to `&str` for ergonomic string interop.
impl core::ops::Deref for Namespace {
    type Target = str;

    /// Borrows the underlying URI string slice.
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.uri
    }
}

/// Enables passing `&Namespace` anywhere `&str` is expected via `AsRef<str>`.
impl AsRef<str> for Namespace {
    /// Borrows the underlying URI string slice.
    #[inline]
    fn as_ref(&self) -> &str {
        &self.uri
    }
}

/// Inner representation of a qualified name, shared across clones via `Arc`.
///
/// Stores the optional lexical `prefix` for XML serialization and diagnostics, while
/// intentionally excluding `prefix` from `PartialEq` and `Hash` so expanded XML names
/// (`(namespace, local_name)`) compare equal regardless of prefix choice.
///
/// # Normative References
///
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[derive(Debug, Clone, Eq)]
pub struct QNameInner {
    /// Optional resolved namespace URI (`None` indicates no namespace).
    pub namespace: Option<Namespace>,
    /// Local part of the qualified name.
    pub local_name: String,
    /// Optional lexical prefix used in XML declarations (excluded from equality and hashing).
    pub prefix: Option<String>,
    /// Precomputed Clark-notated `{uri}local` when `namespace` is `Some`, avoiding per-step formatting allocations.
    clark_name: Option<String>,
}

/// Computes the preformatted Clark-notation string `{uri}local` when `ns` is `Some`.
///
/// Precomputing this at `QName` construction and mutation time allows `QName::clark_or_local`
/// and `StepTarget::QName` accessors to return `&str` in O(1) without heap allocation.
///
/// # Arguments
///
/// * `ns` - Optional resolved XML `Namespace`.
/// * `local_name` - Local name component of the `QName`.
///
/// # Returns
///
/// `Some("{uri}local")` when `ns` is `Some`, or `None` when unnamespaced.
#[inline]
fn compute_clark_name(ns: Option<&Namespace>, local_name: &str) -> Option<String> {
    ns.map(|uri| alloc::format!("{{{}}}{}", uri.as_str(), local_name))
}

/// Prefix-independent equality: compares only `(namespace, local_name)`.
impl PartialEq for QNameInner {
    /// Returns `true` when both `namespace` and `local_name` are identical.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.namespace == other.namespace && self.local_name == other.local_name
    }
}

/// Prefix-independent hashing matching `PartialEq` to uphold hash-table invariants.
impl core::hash::Hash for QNameInner {
    /// Feeds `namespace` and `local_name` (excluding `prefix`) into `state`.
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.namespace.hash(state);
        self.local_name.hash(state);
    }
}

/// Qualified Name (`QName`) containing optional namespace, local name, and optional lexical prefix.
///
/// Backed by `Arc<QNameInner>` for O(1) zero-allocation cloning during Infoset construction and
/// pointer-equality fast paths during name matching. Mutations use `Arc::make_mut` copy-on-write
/// semantics so shared instances are never mutated in place.
///
/// # Normative References
///
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
#[derive(Debug, Clone, Eq)]
pub struct QName {
    /// Shared reference-counted inner QName payload.
    inner: Arc<QNameInner>,
}

/// Structural equality with an O(1) `Arc::ptr_eq` fast path for shared clones.
impl PartialEq for QName {
    /// Returns `true` if both `QName`s share the same `Arc` or have equal `(namespace, local_name)`.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner) || *self.inner == *other.inner
    }
}

/// Delegates hashing to `QNameInner` so equal `QName`s always produce identical hashes.
impl core::hash::Hash for QName {
    /// Hashes the inner `(namespace, local_name)` pair.
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.inner.hash(state);
    }
}

/// Exposes `QNameInner` fields (`namespace`, `local_name`, `prefix`) directly on `QName`.
impl core::ops::Deref for QName {
    type Target = QNameInner;

    /// Borrows the inner `QNameInner`.
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// Enables generic borrowing of `QName` as `&QNameInner`.
impl AsRef<QNameInner> for QName {
    /// Borrows the inner `QNameInner`.
    #[inline]
    fn as_ref(&self) -> &QNameInner {
        &self.inner
    }
}

impl QName {
    /// Creates a new qualified name from raw components.
    ///
    /// # Arguments
    ///
    /// * `local_name` - Local name string (converted into `String`).
    /// * `prefix` - Optional lexical XML prefix.
    /// * `namespace` - Optional resolved XML `Namespace`.
    ///
    /// # Returns
    ///
    /// A newly allocated `QName` backed by a fresh `Arc<QNameInner>`.
    #[inline]
    pub fn new(local_name: impl Into<String>, prefix: Option<String>, namespace: Option<Namespace>) -> Self {
        let local_name = local_name.into();
        let clark_name = compute_clark_name(namespace.as_ref(), &local_name);
        Self {
            inner: Arc::new(QNameInner {
                namespace,
                local_name,
                prefix,
                clark_name,
            }),
        }
    }

    /// Creates a `QName` with a local name only (`namespace: None`, `prefix: None`).
    ///
    /// # Arguments
    ///
    /// * `local_name` - Local name string slice.
    ///
    /// # Returns
    ///
    /// An unnamespaced, unprefixed `QName`.
    #[inline]
    pub fn local(local_name: &str) -> Self {
        Self::new(local_name, None, None)
    }

    /// Creates a `QName` with an explicit namespace URI, local name, and optional prefix.
    ///
    /// Empty `namespace` strings (`""`) are normalized to `None` to preserve the invariant
    /// that no-namespace elements are represented by `namespace: None`.
    ///
    /// # Arguments
    ///
    /// * `namespace` - Namespace URI slice (`""` normalizes to `None`).
    /// * `local_name` - Local name slice.
    /// * `prefix` - Optional lexical prefix slice.
    ///
    /// # Returns
    ///
    /// A newly constructed `QName`.
    #[inline]
    pub fn with_namespace(namespace: &str, local_name: &str, prefix: Option<&str>) -> Self {
        // Normalize empty namespace URI to `None` so `""` and `None` never diverge in Eq/Hash.
        let ns = if namespace.is_empty() {
            None
        } else {
            Some(Namespace::new(namespace))
        };
        Self::new(local_name, prefix.map(String::from), ns)
    }

    /// Sets the namespace on this `QName`, cloning the inner data only if shared and changed.
    ///
    /// # Arguments
    ///
    /// * `ns` - New optional `Namespace` value.
    #[inline]
    pub fn set_namespace(&mut self, ns: Option<Namespace>) {
        // Avoid detaching a shared `Arc` via `make_mut` when the namespace is already equal.
        if self.inner.namespace != ns {
            let inner = Arc::make_mut(&mut self.inner);
            inner.namespace = ns;
            inner.clark_name = compute_clark_name(inner.namespace.as_ref(), &inner.local_name);
        }
    }

    /// Sets the local name on this `QName`, cloning the inner data via `Arc::make_mut` if shared.
    ///
    /// # Arguments
    ///
    /// * `local_name` - Replacement local name.
    #[inline]
    pub fn set_local_name(&mut self, local_name: impl Into<String>) {
        let inner = Arc::make_mut(&mut self.inner);
        inner.local_name = local_name.into();
        inner.clark_name = compute_clark_name(inner.namespace.as_ref(), &inner.local_name);
    }

    /// Sets the lexical prefix on this `QName`, cloning the inner data via `Arc::make_mut` if shared.
    ///
    /// # Arguments
    ///
    /// * `prefix` - Replacement optional prefix (`None` clears the prefix).
    #[inline]
    pub fn set_prefix(&mut self, prefix: Option<String>) {
        let inner = Arc::make_mut(&mut self.inner);
        inner.prefix = prefix;
    }

    /// Returns a reference to the shared inner `Arc<QNameInner>` handle.
    ///
    /// Useful for identity checks (`Arc::ptr_eq`) and ref-count diagnostics.
    ///
    /// # Returns
    ///
    /// Borrowed `&Arc<QNameInner>` pointing to the shared payload.
    #[inline]
    pub fn inner(&self) -> &Arc<QNameInner> {
        &self.inner
    }

    /// Parses a string into a `QName`, handling Clark notation, `prefix:local_name`, or `local`.
    ///
    /// Delegates directly to `QName::parse`.
    ///
    /// # Arguments
    ///
    /// * `s` - Raw element name string slice.
    ///
    /// # Returns
    ///
    /// Parsed `QName` preserving any namespace URI or lexical prefix present in `s`.
    pub fn parse_element_name(s: &str) -> Self {
        Self::parse(s)
    }

    /// Parses a string into a `QName`, handling Clark notation `{uri}local`, `prefix:local`, or unprefixed `local`.
    ///
    /// Unlike `QNameRef::parse`, this method does not trim surrounding whitespace and
    /// normalizes empty Clark braces (`{}local`) to `namespace: None`.
    ///
    /// # Arguments
    ///
    /// * `s` - Raw QName string slice.
    ///
    /// # Returns
    ///
    /// Parsed `QName`. An unclosed leading `{` is treated as a literal local name.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        if s.starts_with('{') {
            if let Some(end) = s.find('}') {
                let uri = &s[1..end];
                let local = &s[end.saturating_add(1)..];
                // `{}` explicitly indicates no namespace, so store `None` via `Self::local`.
                if uri.is_empty() {
                    Self::local(local)
                } else {
                    Self::with_namespace(uri, local, None)
                }
            } else {
                // Malformed unclosed brace: preserve raw input as local name without panicking.
                Self::local(s)
            }
        } else if let Some((prefix, local)) = s.split_once(':') {
            // Lexical prefix is preserved; namespace URI remains `None` until resolved in scope.
            Self::new(local, Some(String::from(prefix)), None)
        } else {
            Self::local(s)
        }
    }

    /// Returns whether this `QName` leniently matches `other`.
    ///
    /// Matching requires identical `local_name` and, when both `QName`s carry a `Some`
    /// namespace, identical namespace URIs. If either `QName` has `namespace: None`,
    /// namespace comparison succeeds leniently (supporting unqualified path steps).
    ///
    /// # Arguments
    ///
    /// * `other` - Target `QName` to match against.
    ///
    /// # Returns
    ///
    /// `true` if local names match and any present namespaces are compatible.
    #[must_use]
    pub fn matches(&self, other: &QName) -> bool {
        // Fast path when both `QName` handles share the same `Arc` allocation.
        if Arc::ptr_eq(&self.inner, &other.inner) {
            return true;
        }
        if self.local_name != other.local_name {
            return false;
        }
        // Only reject on namespace mismatch when both sides specify a namespace.
        match (&self.namespace, &other.namespace) {
            (Some(ns1), Some(ns2)) => ns1 == ns2,
            _ => true,
        }
    }

    /// Returns whether two `QName`s have identical expanded names (`namespace == other.namespace`
    /// and `local_name == other.local_name`), ignoring lexical XML prefixes.
    ///
    /// # Arguments
    ///
    /// * `other` - Target `QName` to compare strictly against.
    ///
    /// # Normative References
    ///
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
    #[inline]
    #[must_use]
    pub fn matches_strict(&self, other: &QName) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
            || (self.local_name == other.local_name && self.namespace == other.namespace)
    }

    /// Formats this `QName` in canonical Clark notation: `{namespace}local_name` or `{}local_name`.
    ///
    /// Unlike `Display`, `clark_notation` always includes `{}` even when `namespace` is `None`.
    ///
    /// # Returns
    ///
    /// Newly allocated Clark-notation string (`{uri}local` or `{}local`).
    ///
    /// # Normative References
    ///
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
    #[inline]
    #[must_use]
    pub fn clark_notation(&self) -> String {
        match &self.namespace {
            Some(ns) => alloc::format!("{{{}}}{}", ns.as_str(), self.local_name),
            None => alloc::format!("{{}}{}", self.local_name),
        }
    }

    /// Formats this `QName` with its lexical prefix if present: `prefix:local_name` or `local_name`.
    ///
    /// Always allocates a new `String`; prefer `prefixed_name_cow` on hot paths where
    /// unprefixed names are common.
    ///
    /// # Returns
    ///
    /// Newly allocated `prefix:local_name` when `prefix` is `Some`, or `local_name` otherwise.
    #[inline]
    #[must_use]
    pub fn prefixed_name(&self) -> String {
        if let Some(ref p) = self.prefix {
            alloc::format!("{}:{}", p, self.local_name)
        } else {
            self.local_name.clone()
        }
    }

    /// Formats this `QName` with its lexical prefix if present, borrowing `local_name` directly when unprefixed.
    ///
    /// # Returns
    ///
    /// `Cow::Borrowed` when `prefix` is `None` (avoiding allocation), or `Cow::Owned` with
    /// `"prefix:local_name"` when `prefix` is `Some`.
    #[inline]
    #[must_use]
    pub fn prefixed_name_cow(&self) -> alloc::borrow::Cow<'_, str> {
        if let Some(ref p) = self.prefix {
            alloc::borrow::Cow::Owned(alloc::format!("{}:{}", p, self.local_name))
        } else {
            alloc::borrow::Cow::Borrowed(self.local_name.as_str())
        }
    }
    /// Borrows precomputed `{uri}local` when namespaced, or `local_name` when unnamespaced, with zero allocation.
    ///
    /// Falls back to `local_name` directly when `clark_name` is `None` (no namespace),
    /// matching `QName::Display` without emitting empty `{}` braces.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` slice pointing to either `clark_name` or `local_name`.
    #[inline]
    #[must_use]
    pub fn clark_or_local(&self) -> &str {
        self.inner
            .clark_name
            .as_deref()
            .unwrap_or(self.inner.local_name.as_str())
    }
}

/// Formats `QName` as `{namespace}local_name` when namespaced, or bare `local_name` when unnamespaced.
impl fmt::Display for QName {
    /// Writes the expanded QName representation without empty `{}` braces for local names.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.namespace {
            Some(ns) => write!(f, "{{{}}}{}", ns.as_str(), self.local_name),
            None => write!(f, "{}", self.local_name),
        }
    }
}

/// Re-export of `dfdl_xml::SourceLocation` tracking 0-based byte offsets and optional 1-based line/column positions.
pub use dfdl_xml::SourceLocation;

/// Path navigation axis for an XPath / DFDL path step.
///
/// DFDL restricts path expressions to downward child steps, upward parent steps, and
/// self-context references; downward wildcard axes such as `descendant-or-self` (`//`)
/// are prohibited by the DFDL expression subset.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PathAxis {
    /// Default child axis (`child::` or bare element name).
    #[default]
    Child,
    /// Parent axis (`parent::` or `..` / `..(name)`).
    Parent,
    /// Self axis (`self::` or `.` / `.(name)`).
    SelfAxis,
}

/// Target node test in a DFDL / XPath path step.
///
/// Captures the syntactic form of the step target (unprefixed name, prefixed QName,
/// Clark-notated `{uri}local`, wildcard `*`, current node `.`, or parent node `..`)
/// without eagerly resolving XML prefixes against a namespace scope.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[derive(Debug, Clone, Eq)]
pub enum StepTarget {
    /// Unprefixed element name (for example `item`), resolved according to `UnqualifiedPathStepPolicy`.
    Unprefixed(String),
    /// Prefixed element name (for example `ex:item`).
    Prefixed {
        /// Lexical element namespace prefix (for example `"ex"`).
        prefix: String,
        /// Element local name (for example `"item"`).
        local: String,
        /// Full raw target string `prefix:local` preserved for canonical formatting.
        raw: String,
    },
    /// Clark-notated element name (for example `{urn:test}item`) carrying an explicit namespace URI.
    Clark {
        /// Target namespace URI inside `{...}`.
        uri: String,
        /// Target local name following `}`.
        local: String,
        /// Full raw target string `{uri}local` preserved for canonical formatting.
        raw: String,
    },
    /// Shared compiled/infoset `QName` step avoiding per-step `String` allocations (`Arc` clone).
    QName(QName),
    /// Wildcard step (`*`) matching any child element regardless of name.
    Wildcard,
    /// Current element self-reference (`.`).
    SelfNode,
    /// Parent element reference (`..`).
    ParentNode,
}

/// Structural equality on `StepTarget` with cross-representation matching for `StepTarget::QName`.
///
/// Allows compiled `StepTarget::QName` steps to compare equal symmetrically against
/// `StepTarget::Unprefixed` (when `namespace` is `None`) and `StepTarget::Clark` (when
/// `namespace` URI and `local_name` match). `StepTarget::Prefixed` is intentionally not
/// equated with `StepTarget::QName` because lexical prefix equality alone is insufficient
/// without in-scope namespace resolution.
impl PartialEq for StepTarget {
    /// Returns `true` when both step targets represent the same syntactic or expanded node test.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unprefixed(a), Self::Unprefixed(b)) => a == b,
            (Self::QName(a), Self::QName(b)) => a == b,
            // Match unnamespaced `QName` symmetrically with `Unprefixed`.
            (Self::QName(q), Self::Unprefixed(s)) | (Self::Unprefixed(s), Self::QName(q)) => {
                q.namespace.is_none() && q.local_name == *s
            }
            // Match namespaced `QName` symmetrically with explicit Clark `{uri}local`.
            (Self::QName(q), Self::Clark { uri, local, .. })
            | (Self::Clark { uri, local, .. }, Self::QName(q)) => {
                q.namespace.as_deref() == Some(uri.as_str()) && q.local_name == *local
            }
            (
                Self::Prefixed {
                    prefix: p1,
                    local: l1,
                    raw: r1,
                },
                Self::Prefixed {
                    prefix: p2,
                    local: l2,
                    raw: r2,
                },
            ) => p1 == p2 && l1 == l2 && r1 == r2,
            (
                Self::Clark {
                    uri: u1,
                    local: l1,
                    raw: r1,
                },
                Self::Clark {
                    uri: u2,
                    local: l2,
                    raw: r2,
                },
            ) => u1 == u2 && l1 == l2 && r1 == r2,
            (Self::Wildcard, Self::Wildcard)
            | (Self::SelfNode, Self::SelfNode)
            | (Self::ParentNode, Self::ParentNode) => true,
            _ => false,
        }
    }
}

impl StepTarget {
    /// Parses a raw step target string (optionally preceded by an axis prefix) into a structured `StepTarget`.
    ///
    /// Strips any leading `child::`, `parent::`, or `self::` axis specifier before classifying
    /// wildcards, self/parent dots, Clark notation, prefixed QNames, or unprefixed names.
    ///
    /// # Arguments
    ///
    /// * `s` - Raw target segment (without `[predicate]` brackets).
    ///
    /// # Returns
    ///
    /// A classified `StepTarget`. Malformed inputs (such as unclosed `{` or `::` colons) fall
    /// back safely to `StepTarget::Unprefixed`.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        // Remove explicit XPath axis prefix if the caller passed one without separating it first.
        let stripped = s
            .strip_prefix("child::")
            .or_else(|| s.strip_prefix("parent::"))
            .or_else(|| s.strip_prefix("self::"))
            .unwrap_or(s);
        if stripped == "*" {
            Self::Wildcard
        } else if stripped == "." {
            Self::SelfNode
        } else if stripped == ".." {
            Self::ParentNode
        } else if stripped.starts_with('{') {
            // Clark notation `{uri}local`: check closing brace before splitting so URIs containing `:` are preserved.
            if let Some(end) = stripped.find('}') {
                Self::Clark {
                    uri: alloc::string::ToString::to_string(&stripped[1..end]),
                    local: alloc::string::ToString::to_string(&stripped[end.saturating_add(1)..]),
                    raw: alloc::string::ToString::to_string(stripped),
                }
            } else {
                // Unclosed `{`: fall back to unprefixed literal rather than failing.
                Self::Unprefixed(alloc::string::ToString::to_string(stripped))
            }
        } else if let Some((pfx, loc)) = stripped.split_once(':') {
            // Guard against empty prefixes, `::` axis remnants, or dot-prefixed tokens like `.:foo`.
            if !pfx.is_empty() && !loc.starts_with(':') && pfx != "." && pfx != ".." {
                Self::Prefixed {
                    prefix: alloc::string::ToString::to_string(pfx),
                    local: alloc::string::ToString::to_string(loc),
                    raw: alloc::string::ToString::to_string(stripped),
                }
            } else {
                Self::Unprefixed(alloc::string::ToString::to_string(stripped))
            }
        } else {
            Self::Unprefixed(alloc::string::ToString::to_string(stripped))
        }
    }
}

/// A structured step in an `InfosetPath`.
///
/// Combines a navigation `PathAxis`, a `StepTarget` node test, an optional 1-based static
/// integer index predicate (e.g., `[1]`), an optional dynamic predicate expression string,
/// and an optional pre-parsed predicate `ExprAst` cache.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone)]
pub struct PathStep {
    /// Navigation axis (`Child`, `Parent`, or `SelfAxis`).
    pub axis: PathAxis,
    /// Target node test (`Unprefixed`, `Prefixed`, `Clark`, `Wildcard`, `SelfNode`, or `ParentNode`).
    pub target: StepTarget,
    /// Optional 1-based array occurrence index when the predicate is a static integer literal (e.g., `[1]`).
    pub index_predicate: Option<usize>,
    /// Optional raw predicate expression string when present (excluding outer `[` and `]`).
    pub predicate_expr: Option<String>,
    /// Pre-parsed predicate AST populated by `crate::expr::parser::parse_path` to avoid runtime re-parsing.
    ///
    /// Excluded from `PartialEq` because it is a derived cache of `predicate_expr`.
    pub predicate_ast: Option<alloc::boxed::Box<crate::expr::ast::ExprAst>>,
}

/// Structural equality on `PathStep`, ignoring the derived `predicate_ast` cache.
impl PartialEq for PathStep {
    /// Compares `axis`, `target`, `index_predicate`, and `predicate_expr`.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.axis == other.axis
            && self.target == other.target
            && self.index_predicate == other.index_predicate
            && self.predicate_expr == other.predicate_expr
    }
}

/// Marks `PathStep` as a total equivalence relation; reflexivity holds because `PartialEq` ignores `predicate_ast`.
impl Eq for PathStep {}

impl PathStep {
    /// Creates a new `PathStep` with the specified axis, target, index predicate, and expression predicate.
    ///
    /// Initializes `predicate_ast` to `None`; callers needing pre-compiled dynamic predicates
    /// should construct steps via `crate::expr::parser::parse_path`.
    ///
    /// # Arguments
    ///
    /// * `axis` - Step navigation axis.
    /// * `target` - Structured step target.
    /// * `index_predicate` - Optional 1-based integer index predicate.
    /// * `predicate_expr` - Optional raw predicate expression text.
    #[inline]
    #[must_use]
    pub fn new(
        axis: PathAxis,
        target: StepTarget,
        index_predicate: Option<usize>,
        predicate_expr: Option<String>,
    ) -> Self {
        Self {
            axis,
            target,
            index_predicate,
            predicate_expr,
            predicate_ast: None,
        }
    }

    /// Creates a new child-axis `PathStep` from a target name string without predicates.
    ///
    /// # Arguments
    ///
    /// * `name` - Raw target name (unprefixed, `prefix:local`, `{uri}local`, `*`, `.`, or `..`).
    ///
    /// # Returns
    ///
    /// A `PathStep` on `PathAxis::Child` with no index or expression predicates.
    #[inline]
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        let name_str = name.into();
        let target = StepTarget::parse(&name_str);
        Self {
            axis: PathAxis::Child,
            target,
            index_predicate: None,
            predicate_expr: None,
            predicate_ast: None,
        }
    }

    /// Returns the raw target token as a string slice (e.g., `"root"`, `"ex:item"`, `"*"`, `"."`, `".."`).
    ///
    /// Excludes any axis prefix or `[...]` predicate suffix.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` slice corresponding to the full target token.
    #[inline]
    #[must_use]
    pub fn raw_target(&self) -> &str {
        match &self.target {
            StepTarget::Unprefixed(s) => s.as_str(),
            StepTarget::Prefixed { raw, .. } => raw.as_str(),
            StepTarget::Clark { raw, .. } => raw.as_str(),
            StepTarget::QName(q) => q.clark_or_local(),
            StepTarget::Wildcard => "*",
            StepTarget::SelfNode => ".",
            StepTarget::ParentNode => "..",
        }
    }

    /// Returns the local element name without any prefix or namespace (e.g., `"item"` from `"ex:item"` or `"{uri}item"`).
    ///
    /// # Returns
    ///
    /// Local name slice, or `"*"`, `"."`, or `".."` for wildcard/self/parent node tests.
    #[inline]
    #[must_use]
    pub fn local_name(&self) -> &str {
        match &self.target {
            StepTarget::Unprefixed(s) => s.as_str(),
            StepTarget::Prefixed { local, .. } => local.as_str(),
            StepTarget::Clark { local, .. } => local.as_str(),
            StepTarget::QName(q) => q.local_name.as_str(),
            StepTarget::Wildcard => "*",
            StepTarget::SelfNode => ".",
            StepTarget::ParentNode => "..",
        }
    }

    /// Returns the lexical namespace prefix if the target is `StepTarget::Prefixed` (e.g., `Some("ex")` from `"ex:item"`).
    ///
    /// # Returns
    ///
    /// `Some(prefix)` for `StepTarget::Prefixed`, or `None` for all other variants.
    #[inline]
    #[must_use]
    pub fn prefix(&self) -> Option<&str> {
        match &self.target {
            StepTarget::Prefixed { prefix, .. } => Some(prefix.as_str()),
            _ => None,
        }
    }

    /// Returns the Clark namespace URI if the target carries an explicit namespace URI.
    ///
    /// # Returns
    ///
    /// `Some(uri)` for `StepTarget::Clark` or namespaced `StepTarget::QName`, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn clark_uri(&self) -> Option<&str> {
        match &self.target {
            StepTarget::Clark { uri, .. } => Some(uri.as_str()),
            StepTarget::QName(q) => q.namespace.as_deref(),
            _ => None,
        }
    }

    /// Returns `true` if this step navigates to the parent Infoset node (`PathAxis::Parent` or `StepTarget::ParentNode`).
    ///
    /// Checks both `axis` and `target` so hand-constructed `StepTarget::ParentNode` steps are
    /// recognized even if paired with default `PathAxis::Child`.
    #[inline]
    #[must_use]
    pub fn is_parent(&self) -> bool {
        self.axis == PathAxis::Parent || self.target == StepTarget::ParentNode
    }

    /// Returns `true` if this step refers to the current Infoset node (`PathAxis::SelfAxis` or `StepTarget::SelfNode`).
    ///
    /// Checks both `axis` and `target` so `StepTarget::SelfNode` steps are recognized
    /// regardless of how the step was constructed.
    #[inline]
    #[must_use]
    pub fn is_self(&self) -> bool {
        self.axis == PathAxis::SelfAxis || self.target == StepTarget::SelfNode
    }

    /// Parses a single path segment string (such as `"item[1]"`, `".."`, `"."`, `"..(node)[1]"`, or `"parent::bar[1]"`) into a `PathStep`.
    ///
    /// Extracts a trailing `[...]` predicate if `[` precedes `]`; if the trimmed predicate
    /// parses as a `usize`, both `index_predicate` and `predicate_expr` are populated.
    /// Reversed or unpaired brackets (e.g., `"item]reversed["`) are kept as part of the
    /// step name rather than failing.
    ///
    /// # Arguments
    ///
    /// * `seg` - Single `/`-delimited segment string.
    ///
    /// # Returns
    ///
    /// Structured `PathStep` with `predicate_ast: None`.
    pub fn from_segment(seg: &str) -> Self {
        // Split optional `[predicate]` suffix only when `[` appears strictly before `]`.
        let (raw_step, pred_expr, index_pred) = if let (Some(b_open), Some(b_close)) = (seg.find('['), seg.rfind(']')) {
            if b_open < b_close {
                let s_head = &seg[..b_open];
                let s_pred = &seg[b_open.saturating_add(1)..b_close];
                let trimmed = s_pred.trim();
                let idx = trimmed.parse::<usize>().ok();
                (s_head, Some(alloc::string::ToString::to_string(trimmed)), idx)
            } else {
                (seg, None, None)
            }
        } else {
            (seg, None, None)
        };

        // Classify axis shorthand (`..`, `..(target)`, `.`, `.(target)`), explicit XPath axes,
        // wildcard `*`, or default child element step.
        if raw_step == ".." {
            Self {
                axis: PathAxis::Parent,
                target: StepTarget::ParentNode,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(inner) = raw_step.strip_prefix("..(") {
            // Canonical parent-with-target notation `..(name)`.
            let target_name = inner.strip_suffix(')').unwrap_or(inner);
            Self {
                axis: PathAxis::Parent,
                target: StepTarget::parse(target_name),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if raw_step == "." {
            Self {
                axis: PathAxis::SelfAxis,
                target: StepTarget::SelfNode,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(inner) = raw_step.strip_prefix(".(") {
            // Canonical self-with-target notation `.(name)`.
            let target_name = inner.strip_suffix(')').unwrap_or(inner);
            Self {
                axis: PathAxis::SelfAxis,
                target: StepTarget::parse(target_name),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(rest) = raw_step.strip_prefix("parent::") {
            // Explicit XPath `parent::` axis; empty or `node()` maps to `ParentNode`.
            let target = if rest.is_empty() || rest == "node()" {
                StepTarget::ParentNode
            } else {
                StepTarget::parse(rest)
            };
            Self {
                axis: PathAxis::Parent,
                target,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(rest) = raw_step.strip_prefix("self::") {
            // Explicit XPath `self::` axis; empty or `node()` maps to `SelfNode`.
            let target = if rest.is_empty() || rest == "node()" {
                StepTarget::SelfNode
            } else {
                StepTarget::parse(rest)
            };
            Self {
                axis: PathAxis::SelfAxis,
                target,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(rest) = raw_step.strip_prefix("child::") {
            // Explicit XPath `child::` axis strips the prefix and parses the node test.
            Self {
                axis: PathAxis::Child,
                target: StepTarget::parse(rest),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if raw_step == "*" {
            Self {
                axis: PathAxis::Child,
                target: StepTarget::Wildcard,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else {
            Self {
                axis: PathAxis::Child,
                target: StepTarget::parse(raw_step),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        }
    }

    /// Formats this step into its canonical string segment representation.
    ///
    /// Prefers `predicate_expr` over `index_predicate` if both are present so dynamic
    /// expression text is preserved verbatim. Emits shorthand `..` / `.` for bare parent/self
    /// steps, or `..(target)` / `.(target)` when a specific node test is attached.
    ///
    /// # Returns
    ///
    /// Canonical segment string (without surrounding `/` separators).
    pub fn to_segment_string(&self) -> String {
        // Render predicate bracket suffix (`predicate_expr` supersedes `index_predicate`).
        let pred_str = if let Some(ref p) = self.predicate_expr {
            alloc::format!("[{}]", p)
        } else if let Some(idx) = self.index_predicate {
            alloc::format!("[{}]", idx)
        } else {
            String::new()
        };
        let target_str = self.raw_target();
        match self.axis {
            PathAxis::Parent => {
                // Emit bare `..` for untargeted parent steps, or `..(target)` when a node test is attached.
                if target_str.is_empty() || target_str == ".." || target_str == "." {
                    alloc::format!("..{pred_str}")
                } else {
                    alloc::format!("..({target_str}){pred_str}")
                }
            }
            PathAxis::SelfAxis => {
                // Emit bare `.` for untargeted self steps, or `.(target)` when a node test is attached.
                if target_str.is_empty() || target_str == "." {
                    alloc::format!(".{pred_str}")
                } else {
                    alloc::format!(".({target_str}){pred_str}")
                }
            }
            PathAxis::Child => {
                // Child axis is implicit in canonical XPath/DFDL segment formatting.
                alloc::format!("{target_str}{pred_str}")
            }
        }
    }
}

/// Structured path navigating the DFDL Infoset tree.
///
/// Represents either an absolute path rooted at the Document Information Item (`/`) or
/// a relative path evaluated from the current context Element Information Item.
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InfosetPath {
    /// Ordered sequence of path steps from root or context element.
    steps: Vec<PathStep>,
    /// `true` when anchored at the Infoset document root (`/`), `false` when relative.
    is_absolute: bool,
}

impl InfosetPath {
    /// Creates an empty absolute Infoset path representing the document root (`/`).
    ///
    /// # Returns
    ///
    /// A `const`-constructible `InfosetPath` with `is_absolute: true` and no steps.
    #[inline]
    #[must_use]
    pub const fn root() -> Self {
        Self {
            steps: Vec::new(),
            is_absolute: true,
        }
    }

    /// Creates an empty `InfosetPath` with pre-allocated step capacity.
    ///
    /// # Arguments
    ///
    /// * `capacity` - Initial step capacity reserved in the backing `Vec<PathStep>`.
    /// * `is_absolute` - `true` for root-anchored paths (`/`), `false` for relative paths.
    ///
    /// # Returns
    ///
    /// An empty `InfosetPath` capable of holding `capacity` steps before reallocating.
    #[inline]
    #[must_use]
    pub fn with_capacity(capacity: usize, is_absolute: bool) -> Self {
        Self {
            steps: Vec::with_capacity(capacity),
            is_absolute,
        }
    }

    /// Clears all steps in place while retaining the backing vector allocation and setting `is_absolute`.
    ///
    /// Enables hot-path path builders to reuse heap buffers across sibling/element traversals
    /// without repeated `Vec` allocations.
    ///
    /// # Arguments
    ///
    /// * `is_absolute` - New absoluteness flag (`true` for `/`-rooted, `false` for relative).
    #[inline]
    pub fn clear_as(&mut self, is_absolute: bool) {
        self.steps.clear();
        self.is_absolute = is_absolute;
    }

    /// Fallibly reserves capacity for at least `additional` additional steps.
    ///
    /// # Arguments
    ///
    /// * `additional` - Minimum number of extra `PathStep` elements to reserve beyond `len()`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if `Vec::try_reserve` fails under OOM.
    #[inline]
    pub fn try_reserve_steps(&mut self, additional: usize) -> DFDLResult<()> {
        self.steps.try_reserve(additional).map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                "InfosetPath growth allocation failed",
            )
        })
    }

    /// Constructs an `InfosetPath` directly from raw segment strings and an absoluteness flag.
    ///
    /// Each segment string is parsed via `PathStep::from_segment`.
    ///
    /// # Arguments
    ///
    /// * `segments` - Ordered segment strings (e.g., `["root", "item[1]"]`).
    /// * `is_absolute` - `true` for root-anchored paths, `false` for relative paths.
    ///
    /// # Returns
    ///
    /// Newly constructed `InfosetPath` containing parsed `PathStep` entries.
    #[inline]
    #[must_use]
    pub fn from_parts(segments: Vec<String>, is_absolute: bool) -> Self {
        let steps = segments.iter().map(|s| PathStep::from_segment(s.as_str())).collect();
        Self {
            steps,
            is_absolute,
        }
    }

    /// Constructs an `InfosetPath` directly from pre-built `PathStep` items and an absoluteness flag.
    ///
    /// # Arguments
    ///
    /// * `steps` - Structured path steps.
    /// * `is_absolute` - `true` for root-anchored paths, `false` for relative paths.
    ///
    /// # Returns
    ///
    /// Newly constructed `InfosetPath` wrapping `steps`.
    #[inline]
    #[must_use]
    pub fn from_steps(steps: Vec<PathStep>, is_absolute: bool) -> Self {
        Self {
            steps,
            is_absolute,
        }
    }

    /// Parses a path string (e.g., `"/root/header/length"` or `"parent::ex:root/len"`) using the Pest path grammar.
    ///
    /// Delegates to `crate::expr::parser::parse_path` so dynamic predicates are pre-compiled
    /// into `PathStep::predicate_ast`. If parsing fails, falls back to an empty path while
    /// preserving whether `path_str` began with `'/'`.
    ///
    /// # Arguments
    ///
    /// * `path_str` - Raw DFDL / XPath location path string.
    ///
    /// # Returns
    ///
    /// Parsed `InfosetPath`, or an empty fallback path preserving leading-slash absoluteness.
    pub fn parse(path_str: &str) -> Self {
        crate::expr::parser::parse_path(path_str)
            .unwrap_or_else(|_| Self::from_parts(Vec::new(), path_str.starts_with('/')))
    }

    /// Returns `true` if this path is anchored at the Infoset root (`/`).
    ///
    /// # Returns
    ///
    /// `true` for absolute paths, `false` for context-relative paths.
    #[inline]
    #[must_use]
    pub const fn is_absolute(&self) -> bool {
        self.is_absolute
    }

    /// Returns a borrowed slice of all structured `PathStep` items in order.
    ///
    /// # Returns
    ///
    /// Ordered slice `&[PathStep]` from outermost step to target step.
    #[inline]
    #[must_use]
    pub fn steps(&self) -> &[PathStep] {
        &self.steps
    }

    /// Materializes canonical segment strings for every step in the path.
    ///
    /// Allocates a `Vec<String>` using `PathStep::to_segment_string`.
    ///
    /// # Returns
    ///
    /// Owned vector of formatted segment strings in traversal order.
    #[inline]
    #[must_use]
    pub fn segments(&self) -> Vec<String> {
        self.steps.iter().map(|s| s.to_segment_string()).collect()
    }

    /// Pushes a structured `PathStep` onto the path using fallible allocation.
    ///
    /// # Arguments
    ///
    /// * `step` - Structured step to append.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if `Vec::try_reserve(1)` fails under memory pressure.
    pub fn try_push_step(&mut self, step: PathStep) -> DFDLResult<()> {
        // Reserve fallibly before pushing to prevent OOM aborts on deeply nested paths.
        self.steps.try_reserve(1).map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                "InfosetPath growth allocation failed",
            )
        })?;
        self.steps.push(step);
        Ok(())
    }

    /// Pushes a segment onto the path using fallible allocation, stripping any QName prefix while preserving Clark notation and predicates.
    ///
    /// Used when constructing normalized Infoset paths where lexical prefixes (`pfx:item[1]`)
    /// should reduce to `item[1]`, while explicit Clark URIs (`{http://...}elem[2]`) remain intact.
    ///
    /// # Arguments
    ///
    /// * `segment` - Raw segment string, optionally including a QName prefix and/or `[...]` predicate.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if backing storage growth fails.
    pub fn try_push(&mut self, segment: &str) -> DFDLResult<()> {
        /// Strips any `prefix:` from a QName while leaving `{uri}local` Clark notation untouched.
        fn strip_qname_prefix(name_slice: &str) -> &str {
            if name_slice.starts_with('{') && name_slice.contains('}') {
                name_slice
            } else {
                name_slice.split(':').next_back().unwrap_or(name_slice)
            }
        }
        // Only treat `[...]` as a predicate when `[` strictly precedes `]`, leaving reversed brackets intact.
        let clean = if let (Some(open), Some(close)) = (segment.find('['), segment.rfind(']')) {
            if open < close {
                let raw_name = segment.get(..open).unwrap_or("");
                let pred_part = segment.get(open..=close).unwrap_or("");
                alloc::format!("{}{}", strip_qname_prefix(raw_name), pred_part)
            } else {
                alloc::string::ToString::to_string(strip_qname_prefix(segment))
            }
        } else {
            alloc::string::ToString::to_string(strip_qname_prefix(segment))
        };
        let step = PathStep::from_segment(&clean);
        self.try_push_step(step)
    }

    /// Pushes a segment verbatim onto the path using fallible allocation, preserving any QName prefix.
    ///
    /// # Arguments
    ///
    /// * `segment` - Raw segment string parsed directly via `PathStep::from_segment`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if backing storage growth fails.
    pub fn try_push_raw(&mut self, segment: &str) -> DFDLResult<()> {
        let step = PathStep::from_segment(segment);
        self.try_push_step(step)
    }

    /// Pops and returns the last structured step from the path, or `None` if empty.
    ///
    /// # Returns
    ///
    /// Removed trailing `PathStep`, or `None` if `self` has no steps.
    #[inline]
    pub fn pop(&mut self) -> Option<PathStep> {
        self.steps.pop()
    }

    /// Truncates the path in place to at most `len` steps.
    ///
    /// Used when unwinding scope stacks back to a saved path depth checkpoint.
    ///
    /// # Arguments
    ///
    /// * `len` - Maximum number of leading steps to retain.
    #[inline]
    pub fn truncate(&mut self, len: usize) {
        self.steps.truncate(len);
    }

    /// Pops and returns the last structured step from the path, or `None` if empty.
    ///
    /// Equivalent to `InfosetPath::pop`, provided for symmetry with `try_push_step` / `last_step`.
    ///
    /// # Returns
    ///
    /// Removed trailing `PathStep`, or `None` if empty.
    pub fn pop_step(&mut self) -> Option<PathStep> {
        self.steps.pop()
    }

    /// Returns a reference to the final `PathStep` in the path, or `None` if empty.
    ///
    /// # Returns
    ///
    /// `Some(&PathStep)` for non-empty paths, or `None` when empty.
    #[inline]
    #[must_use]
    pub fn last_step(&self) -> Option<&PathStep> {
        self.steps.last()
    }

    /// Returns `true` if this path resolves to the current context node itself (either empty or a single `.` / `self::` step).
    ///
    /// # Returns
    ///
    /// `true` when `steps` is empty or consists solely of a single `self` step.
    #[inline]
    #[must_use]
    pub fn is_self_only(&self) -> bool {
        self.steps.is_empty() || (self.steps.len() == 1 && self.steps.first().is_some_and(|s| s.is_self()))
    }

    /// Returns a cloned path with its final step removed, or `None` if already empty/root.
    ///
    /// # Returns
    ///
    /// `Some(parent)` when at least one step exists; `None` when `steps` is empty.
    #[must_use]
    pub fn parent_path(&self) -> Option<Self> {
        if self.steps.is_empty() {
            None
        } else {
            let mut p = self.clone();
            p.pop_step();
            Some(p)
        }
    }

    /// Normalizes this relative or absolute path against a `base` path using structured steps.
    ///
    /// Absolute paths discard `base` and start from `InfosetPath::root()`. Relative paths
    /// clone `base` and fold each step:
    /// - `self` steps (`.`) are skipped as no-ops.
    /// - `parent` steps (`..`) pop the last step if non-empty (clamping safely at root/empty).
    /// - Child steps are appended in order.
    ///
    /// # Arguments
    ///
    /// * `base` - Context base path used when `self.is_absolute` is `false`.
    ///
    /// # Returns
    ///
    /// Normalized `InfosetPath` with redundant `.` and resolved `..` steps folded.
    #[must_use]
    pub fn normalized_against(&self, base: &InfosetPath) -> Self {
        // Absolute paths ignore `base`; relative paths extend a clone of `base`.
        let mut norm = if self.is_absolute {
            Self::root()
        } else {
            base.clone()
        };
        for step in &self.steps {
            if step.is_self() {
                // `.` leaves the current target unchanged.
                continue;
            } else if step.is_parent() {
                // Clamp `..` at root/empty rather than underflowing or emitting negative steps.
                if !norm.steps.is_empty() {
                    let _ = norm.pop_step();
                }
            } else {
                let _ = norm.try_push_step(step.clone());
            }
        }
        norm
    }
}

/// Formats `InfosetPath` in slash-delimited notation (`/` for root, `/a/b` for absolute, `a/b` for relative).
impl fmt::Display for InfosetPath {
    /// Writes the formatted path string to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_absolute {
            // Empty absolute path represents the root document itself (`/`).
            if self.steps.is_empty() {
                write!(f, "/")
            } else {
                for step in &self.steps {
                    write!(f, "/{}", step.to_segment_string())?;
                }
                Ok(())
            }
        } else {
            // Relative path joins segments with `/` and omits any leading slash (empty => `""`).
            for (i, step) in self.steps.iter().enumerate() {
                if i > 0 {
                    write!(f, "/")?;
                }
                write!(f, "{}", step.to_segment_string())?;
            }
            Ok(())
        }
    }
}

/// Strongly-typed 0-based bit offset into a DFDL input or output bitstream.
///
/// Enforces overflow-checked arithmetic and explicit 8-bit byte alignment checks before
/// converting to `ByteOffset`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BitOffset(pub usize);

impl BitOffset {
    /// Performs overflow-checked addition of two bit offsets.
    ///
    /// # Arguments
    ///
    /// * `rhs` - Bit offset delta to add.
    ///
    /// # Returns
    ///
    /// Returns `Some(BitOffset)` on success, or `None` if `self.0 + rhs.0` overflows `usize`.
    #[inline]
    #[must_use]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        // Explicit match keeps the method `const fn`-compatible without `?` on `Option`.
        match self.0.checked_add(rhs.0) {
            Some(val) => Some(Self(val)),
            None => None,
        }
    }

    /// Performs underflow-checked subtraction of two bit offsets.
    ///
    /// # Arguments
    ///
    /// * `rhs` - Bit offset to subtract.
    ///
    /// # Returns
    ///
    /// `Some(BitOffset)` when `self >= rhs`, or `None` on underflow.
    #[inline]
    #[must_use]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        // Explicit match preserves `const fn` evaluation for compile-time offsets.
        match self.0.checked_sub(rhs.0) {
            Some(val) => Some(Self(val)),
            None => None,
        }
    }

    /// Converts this bit offset to a whole `ByteOffset` if and only if byte-aligned (`self.0 % 8 == 0`).
    ///
    /// # Returns
    ///
    /// `Some(ByteOffset(self.0 / 8))` when aligned on an 8-bit boundary, or `None` if
    /// unaligned trailing bits remain.
    #[inline]
    #[must_use]
    pub const fn to_byte_offset(self) -> Option<ByteOffset> {
        // Reject unaligned bit positions rather than silently truncating sub-byte offsets.
        if self.0.is_multiple_of(8) {
            Some(ByteOffset(self.0 / 8))
        } else {
            None
        }
    }
}

/// Strongly-typed 0-based byte offset into a DFDL input or output stream.
///
/// Enforces overflow-checked addition, subtraction, and conversion to `BitOffset`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ByteOffset(pub usize);

impl ByteOffset {
    /// Performs overflow-checked addition of two byte offsets.
    ///
    /// # Arguments
    ///
    /// * `rhs` - Byte offset delta to add.
    ///
    /// # Returns
    ///
    /// `Some(ByteOffset)` on success, or `None` if `self.0 + rhs.0` overflows `usize`.
    #[inline]
    #[must_use]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        // Explicit match keeps the method `const fn`-compatible.
        match self.0.checked_add(rhs.0) {
            Some(val) => Some(Self(val)),
            None => None,
        }
    }

    /// Performs underflow-checked subtraction of two byte offsets.
    ///
    /// # Arguments
    ///
    /// * `rhs` - Byte offset to subtract.
    ///
    /// # Returns
    ///
    /// `Some(ByteOffset)` when `self >= rhs`, or `None` on underflow.
    #[inline]
    #[must_use]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        // Explicit match keeps the method `const fn`-compatible.
        match self.0.checked_sub(rhs.0) {
            Some(val) => Some(Self(val)),
            None => None,
        }
    }

    /// Converts this byte offset to a `BitOffset` by multiplying by 8 with overflow checking.
    ///
    /// # Returns
    ///
    /// `Some(BitOffset(self.0 * 8))`, or `None` if `self.0 * 8` overflows `usize`.
    #[inline]
    #[must_use]
    pub const fn to_bit_offset(self) -> Option<BitOffset> {
        // Guard against `usize` wraparound for large byte offsets (`> usize::MAX / 8`).
        match self.0.checked_mul(8) {
            Some(bits) => Some(BitOffset(bits)),
            None => None,
        }
    }
}

/// Stable 32-bit internal symbol identifier used in compiled schema and symbol tables.
///
/// Provides compact `Copy` handles for interned schema components, variables, and element
/// declarations without carrying full `QName` allocations in tight runtime structures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(pub u32);

/// Policy for resolving unqualified path steps in DFDL expressions.
///
/// In DFDL expressions, a path step may omit an XML namespace prefix (`StepTarget::Unprefixed`).
/// This policy governs how unqualified step names are matched against candidate elements
/// in the Infoset tree:
/// - `NoNamespace`: An unqualified step only matches elements that reside in no namespace.
/// - `DefaultNamespace`: An unqualified step matches elements in the default namespace (or no namespace if none declared).
/// - `PreferDefaultNamespace`: An unqualified step first attempts to match in the default namespace,
///   falling back to no namespace if not found.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum UnqualifiedPathStepPolicy {
    /// Matches only elements defined without a namespace (default Daffodil policy).
    #[default]
    NoNamespace,
    /// Matches elements defined in the default namespace (`xmlns="..."`).
    DefaultNamespace,
    /// Matches elements in the default namespace, falling back to no namespace if absent.
    PreferDefaultNamespace,
}

/// Unit tests for `QName`, `QNameRef`, `Namespace`, `InfosetPath`, `PathStep`, offsets, and policies.
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    /// Verifies `QName::Display` renders local names bare and namespaced names in `{ns}local` Clark form.
    #[test]
    fn test_qname_display() {
        // Local-only QName omits empty `{}` braces in `Display`.
        let qn_local = QName::local("element");
        assert_eq!(qn_local.to_string(), "element");

        // Namespaced QName formats as `{namespace}local`, ignoring the lexical prefix.
        let qn_ns = QName::with_namespace("http://example.com", "element", Some("ex"));
        assert_eq!(qn_ns.to_string(), "{http://example.com}element");
    }

    /// Verifies `QName::clark_notation` always emits leading `{ns}` braces, including `{}` for no-namespace names.
    #[test]
    fn test_qname_clark_notation() {
        // Unnamespaced QName receives explicit empty braces `{}`.
        let qn_local = QName::local("elem");
        assert_eq!(qn_local.clark_notation(), "{}elem");

        // Namespaced QName includes the namespace URI inside `{...}`.
        let qn_ns = QName::with_namespace("http://example.com", "elem", Some("ex"));
        assert_eq!(qn_ns.clark_notation(), "{http://example.com}elem");
    }

    /// Verifies `ByteOffset::to_bit_offset` and `BitOffset::to_byte_offset` roundtrip and unaligned rejection.
    #[test]
    fn test_bit_byte_offset_conversions() {
        // Exact multiple of 8 bits converts cleanly in both directions.
        let byte_off = ByteOffset(10);
        let bit_off = byte_off.to_bit_offset().unwrap();
        assert_eq!(bit_off, BitOffset(80));
        assert_eq!(bit_off.to_byte_offset(), Some(ByteOffset(10)));

        // Non-byte-aligned bit offsets must return `None` instead of truncating.
        let unaligned_bit = BitOffset(85);
        assert_eq!(unaligned_bit.to_byte_offset(), None);
    }

    /// Verifies `InfosetPath::root`, `try_push`, `pop`, and slash-delimited `Display` formatting.
    #[test]
    fn test_infoset_path() {
        // Arrange: start from root path `/`.
        let mut path = InfosetPath::root();
        assert_eq!(path.to_string(), "/");

        // Act: push two child steps and verify formatted path.
        path.try_push("root").unwrap();
        path.try_push("header").unwrap();
        assert_eq!(path.to_string(), "/root/header");

        // Assert: popping returns `"header"` and leaves `"/root"`.
        assert_eq!(path.pop().as_ref().map(|s| s.raw_target()), Some("header"));
        assert_eq!(path.to_string(), "/root");
    }

    /// Verifies `UnqualifiedPathStepPolicy::default()` selects `NoNamespace` per Daffodil defaults.
    #[test]
    fn test_unqualified_path_step_policy_defaults() {
        // Arrange & Act: obtain the derived `Default` policy variant.
        let default_policy = UnqualifiedPathStepPolicy::default();

        // Assert: default is `NoNamespace` and distinct from the other two variants.
        assert_eq!(default_policy, UnqualifiedPathStepPolicy::NoNamespace);
        assert_ne!(default_policy, UnqualifiedPathStepPolicy::DefaultNamespace);
        assert_ne!(default_policy, UnqualifiedPathStepPolicy::PreferDefaultNamespace);
    }

    /// Verifies `Namespace`, `QName` parsing, `SourceLocation`, `InfosetPath` predicates/fallbacks, and checked offset math.
    #[test]
    fn test_types_extended_coverage() {
        // Namespace `as_str` accessor returns the original URI slice.
        let ns = Namespace::new("urn:test");
        assert_eq!(ns.as_str(), "urn:test");

        // QName `parse_element_name` splits `pfx:elem` and preserves unprefixed names.
        let qn_prefixed = QName::parse_element_name("pfx:elem");
        assert_eq!(qn_prefixed.local_name, "elem");
        assert_eq!(qn_prefixed.prefix.as_deref(), Some("pfx"));
        assert_eq!(qn_prefixed.prefixed_name(), "pfx:elem");

        let qn_noprefix = QName::parse_element_name("elemOnly");
        assert_eq!(qn_noprefix.prefix, None);
        assert_eq!(qn_noprefix.prefixed_name(), "elemOnly");

        // SourceLocation records 0-based byte offset and optional 1-based line/column.
        let loc = SourceLocation::at_offset(42).with_line_col(10, 5);
        assert_eq!(loc.byte_offset, 42);
        assert_eq!(loc.line, Some(10));
        assert_eq!(loc.column, Some(5));

        // InfosetPath root absoluteness and Display formatting.
        let root_path = InfosetPath::root();
        assert!(root_path.is_absolute());
        assert_eq!(alloc::format!("{}", root_path), "/");

        // Relative path construction and `try_push` prefix stripping vs `try_push_raw` retention.
        let mut path = InfosetPath::from_parts(alloc::vec!["root".into()], false);
        assert!(!path.is_absolute());
        assert_eq!(&path.segments()[..], &["root"]);

        // `try_push` strips `pfx:` while preserving `[1]` index predicate.
        path.try_push("pfx:item[1]").unwrap();
        assert_eq!(path.segments()[1], "item[1]");

        // Reversed brackets `]reversed[` are not treated as predicates, only prefix is stripped.
        path.try_push("pfx:item]reversed[").unwrap();
        assert_eq!(path.segments()[2], "item]reversed[");

        // `try_push_raw` retains the `raw:` prefix verbatim.
        path.try_push_raw("raw:segment").unwrap();
        assert_eq!(path.segments()[3], "raw:segment");
        assert_eq!(alloc::format!("{}", path), "root/item[1]/item]reversed[/raw:segment");

        let popped = path.pop();
        assert_eq!(popped.as_ref().map(|s| s.raw_target()), Some("raw:segment"));

        // InfosetPath `parse` uses Pest grammar and preserves leading-slash absoluteness on fallback.
        let parsed = InfosetPath::parse("/root/header");
        assert!(parsed.is_absolute());
        let bad_parsed = InfosetPath::parse("/[invalid]]path");
        assert!(bad_parsed.is_absolute());
        let rel_bad = InfosetPath::parse("[invalid]]rel");
        assert!(!rel_bad.is_absolute());

        // Policy enum variants are distinct.
        let p1 = UnqualifiedPathStepPolicy::DefaultNamespace;
        let p2 = UnqualifiedPathStepPolicy::PreferDefaultNamespace;
        assert_ne!(p1, p2);

        // BitOffset checked arithmetic including underflow and `usize::MAX` overflow.
        let bo1 = BitOffset(10);
        let bo2 = BitOffset(20);
        assert_eq!(bo1.checked_add(bo2), Some(BitOffset(30)));
        assert_eq!(bo2.checked_sub(bo1), Some(BitOffset(10)));
        assert_eq!(bo1.checked_sub(bo2), None);
        assert_eq!(BitOffset(usize::MAX).checked_add(BitOffset(1)), None);

        // ByteOffset checked arithmetic and `to_bit_offset` overflow guard at `usize::MAX`.
        let by1 = ByteOffset(5);
        let by2 = ByteOffset(15);
        assert_eq!(by1.checked_add(by2), Some(ByteOffset(20)));
        assert_eq!(by2.checked_sub(by1), Some(ByteOffset(10)));
        assert_eq!(by1.checked_sub(by2), None);
        assert_eq!(ByteOffset(usize::MAX).checked_add(ByteOffset(1)), None);
        assert_eq!(ByteOffset(usize::MAX).to_bit_offset(), None);

        // SymbolId stores its raw `u32` handle.
        let sym = SymbolId(42);
        assert_eq!(sym.0, 42);
    }

    /// Verifies structured `PathStep` construction, segment roundtripping, Clark/parent/self steps, and `InfosetPath::from_steps`.
    #[test]
    fn test_path_step_structured_and_infoset_path() {
        // Arrange: construct a prefixed child step with 1-based index `[2]`.
        let step = PathStep::new(
            PathAxis::Child,
            StepTarget::Prefixed {
                prefix: "ns".into(),
                local: "field".into(),
                raw: "ns:field".into(),
            },
            Some(2),
            None,
        );
        assert_eq!(step.axis, PathAxis::Child);
        assert_eq!(step.raw_target(), "ns:field");
        assert_eq!(step.prefix(), Some("ns"));
        assert_eq!(step.local_name(), "field");
        assert_eq!(step.index_predicate, Some(2));
        assert!(!step.is_self());
        assert!(!step.is_parent());
        assert_eq!(step.to_segment_string(), "ns:field[2]");

        // Roundtrip parsing from canonical segment string `"ns:field[2]"`.
        let from_seg = PathStep::from_segment("ns:field[2]");
        assert_eq!(from_seg.raw_target(), "ns:field");
        assert_eq!(from_seg.index_predicate, Some(2));
        assert_eq!(from_seg.to_segment_string(), "ns:field[2]");

        // Clark notation target parses URI and local name separately.
        let clark_step = PathStep::from_segment("{urn:test}elem");
        assert_eq!(clark_step.clark_uri(), Some("urn:test"));
        assert_eq!(clark_step.local_name(), "elem");
        assert_eq!(clark_step.raw_target(), "{urn:test}elem");

        // Parent `..` and Self `.` shorthand steps map to their respective axes and node targets.
        let parent_step = PathStep::from_segment("..");
        assert!(parent_step.is_parent());
        assert_eq!(parent_step.axis, PathAxis::Parent);
        assert_eq!(parent_step.target, StepTarget::ParentNode);

        let self_step = PathStep::from_segment(".");
        assert!(self_step.is_self());
        assert_eq!(self_step.axis, PathAxis::SelfAxis);
        assert_eq!(self_step.target, StepTarget::SelfNode);

        // Construct an `InfosetPath` from structured steps and verify `pop_step` / `try_push_step`.
        let mut path = InfosetPath::from_steps(alloc::vec![step, parent_step], true);
        assert!(path.is_absolute());
        assert_eq!(path.steps().len(), 2);
        assert_eq!(&path.segments()[..], &["ns:field[2]", ".."]);

        let popped_step = path.pop_step();
        assert!(popped_step.is_some());
        assert!(popped_step.unwrap().is_parent());
        assert_eq!(path.steps().len(), 1);

        path.try_push_step(self_step).unwrap();
        assert_eq!(path.steps().len(), 2);
        assert!(path.steps()[1].is_self());
    }

    /// Verifies `QName` `Arc` sharing, pointer fast-path equality, Copy-on-Write mutation, and `Hash` equivalence.
    #[test]
    fn test_qname_arc_sharing_and_cow() {
        use core::hash::{Hash, Hasher};

        // 1. Arc sharing on clone avoids allocating a new `QNameInner`.
        let q1 = QName::with_namespace("http://example.com/ns", "FieldA", Some("ex"));
        let q2 = q1.clone();
        assert!(Arc::ptr_eq(q1.inner(), q2.inner()));
        assert_eq!(q1, q2);
        assert!(q1.matches(&q2));

        // 2. Deref access exposes `QNameInner` fields directly.
        assert_eq!(q1.local_name, "FieldA");
        assert_eq!(q1.prefix.as_deref(), Some("ex"));
        assert_eq!(q1.namespace.as_ref().map(|ns| ns.as_str()), Some("http://example.com/ns"));

        // 3. Structural equality holds across distinct `Arc` allocations.
        let q3 = QName::with_namespace("http://example.com/ns", "FieldA", Some("ex"));
        assert!(!Arc::ptr_eq(q1.inner(), q3.inner()));
        assert_eq!(q1, q3);
        assert!(q1.matches(&q3));

        // 4. Hash consistency: `q1 == q3` implies `hash(q1) == hash(q3)`.
        /// Deterministic rolling polynomial hasher used to test `QName` hash equivalence.
        struct TestHasher(u64);
        impl Hasher for TestHasher {
            /// Returns the accumulated 64-bit hash state.
            fn finish(&self) -> u64 { self.0 }
            /// Mixes each input byte into the rolling hash state.
            fn write(&mut self, bytes: &[u8]) {
                for &b in bytes {
                    self.0 = self.0.wrapping_mul(31).wrapping_add(b as u64);
                }
            }
        }
        let mut h1 = TestHasher(0);
        let mut h3 = TestHasher(0);
        q1.hash(&mut h1);
        q3.hash(&mut h3);
        assert_eq!(h1.finish(), h3.finish());

        // 5. Copy-on-Write on shared instance detaches `Arc` without mutating `q1`.
        let mut q_cow = q1.clone();
        assert!(Arc::ptr_eq(q1.inner(), q_cow.inner()));
        q_cow.set_namespace(Some(Namespace::new("http://example.com/other")));
        assert!(!Arc::ptr_eq(q1.inner(), q_cow.inner()));
        assert_eq!(q1.namespace.as_ref().unwrap().as_str(), "http://example.com/ns");
        assert_eq!(q_cow.namespace.as_ref().unwrap().as_str(), "http://example.com/other");

        // 6. In-place mutation on a uniquely owned `Arc` reuses the same allocation.
        let orig_ptr = Arc::as_ptr(q_cow.inner());
        q_cow.set_local_name("FieldB");
        assert_eq!(Arc::as_ptr(q_cow.inner()), orig_ptr);
        assert_eq!(q_cow.local_name, "FieldB");

        q_cow.set_prefix(Some(String::from("pref2")));
        assert_eq!(Arc::as_ptr(q_cow.inner()), orig_ptr);
        assert_eq!(q_cow.prefix.as_deref(), Some("pref2"));
    }

    /// Verifies `QName::parse("{}local")` normalizes empty Clark braces to `namespace: None`.
    #[test]
    fn test_qname_parse_empty_brace_prefix_is_local() {
        // Arrange & Act: parse Clark notation with an empty `{}` namespace URI.
        let q = QName::parse("{}local");

        // Assert: normalized to `namespace: None` and `prefix: None`.
        assert_eq!(q.namespace, None);
        assert_eq!(q.local_name, "local");
        assert_eq!(q.prefix, None);
    }

    /// Verifies prefix-independent `Eq`/`Hash`/`matches_strict`, empty namespace normalization, and Clark `Display`.
    #[test]
    fn test_qname_prefix_independent_eq_hash_and_display() {
        use core::hash::{Hash, Hasher};

        // Different prefixes in the same namespace are equal and hash identically per XML/XSD QName rules.
        let a = QName::with_namespace("urn:example", "field", Some("ns1"));
        let b = QName::with_namespace("urn:example", "field", Some("ns2"));
        assert_eq!(a, b);
        assert!(a.matches_strict(&b));
        assert!(!a.matches_strict(&QName::local("field")));
        assert!(!a.matches_strict(&QName::with_namespace("urn:other", "field", Some("ns1"))));

        // Empty namespace string normalizes to `None`.
        let empty_ns = QName::with_namespace("", "local", Some("p"));
        assert_eq!(empty_ns.namespace, None);

        // Clark notation `Display` uses `{ns}local` without a colon after `}`.
        assert_eq!(alloc::format!("{}", a), "{urn:example}field");

        /// Minimal FNV-style hasher to verify prefix-independent hashing.
        struct Fnv(u64);
        impl Hasher for Fnv {
            /// Returns the final 64-bit hash digest.
            fn finish(&self) -> u64 {
                self.0
            }
            /// Folds input bytes using a wrapping FNV-like multiply-add step.
            fn write(&mut self, bytes: &[u8]) {
                for &byte in bytes {
                    self.0 = self.0.wrapping_mul(16777619).wrapping_add(u64::from(byte));
                }
            }
        }
        let mut h_a = Fnv(0);
        let mut h_b = Fnv(0);
        a.hash(&mut h_a);
        b.hash(&mut h_b);
        assert_eq!(h_a.finish(), h_b.finish());
    }

    /// Verifies `InfosetPath` relative vs absolute `Display` formatting,
    /// Clark URI preservation in `try_push`, and axis prefixes (`child::`/`parent::`/`self::`).
    #[test]
    fn test_wave_c4b_infoset_path_display_clark_and_axis() {
        // Relative paths render empty when empty and omit leading `/` when non-empty.
        let rel_empty = InfosetPath::from_parts(alloc::vec![], false);
        assert_eq!(alloc::format!("{}", rel_empty), "");
        let rel = InfosetPath::from_parts(alloc::vec!["a".into(), "b".into()], false);
        assert_eq!(alloc::format!("{}", rel), "a/b");

        // `try_push` preserves Clark URI even when the URI contains colons (`http://...:8080/...`).
        let mut clark_path = InfosetPath::root();
        clark_path.try_push("{http://example.com:8080/ns}elem[2]").unwrap();
        assert_eq!(
            alloc::format!("{}", clark_path),
            "/{http://example.com:8080/ns}elem[2]"
        );

        // Explicit XPath axes (`child::`, `parent::`, `self::`) resolve to the expected `PathAxis` and `StepTarget`.
        assert_eq!(
            StepTarget::parse("child::foo"),
            StepTarget::Unprefixed("foo".into())
        );
        let p_step = PathStep::from_segment("parent::bar[1]");
        assert_eq!(p_step.axis, PathAxis::Parent);
        assert_eq!(p_step.target, StepTarget::Unprefixed("bar".into()));
        assert_eq!(p_step.index_predicate, Some(1));
        let s_step = PathStep::from_segment("self::baz");
        assert_eq!(s_step.axis, PathAxis::SelfAxis);
        assert_eq!(s_step.target, StepTarget::Unprefixed("baz".into()));
    }

    /// Verifies `QNameRef::parse` zero-copy parsing and `resolve_prefix_namespace` scope lookup.
    #[test]
    fn test_qname_ref_parse_and_resolve_namespace() {
        // Trimmed Clark notation extracts `namespace` URI and `local`.
        assert_eq!(
            QNameRef::parse("  {urn:example}field  "),
            QNameRef {
                namespace: Some("urn:example"),
                prefix: None,
                local: "field",
            }
        );
        // Empty braces `{}` yield `Some("")` in zero-copy `QNameRef` form.
        assert_eq!(
            QNameRef::parse("{}localOnly"),
            QNameRef {
                namespace: Some(""),
                prefix: None,
                local: "localOnly",
            }
        );
        // Prefixed `pfx:item` and bare `bare` parse into `prefix` vs unprefixed `local`.
        assert_eq!(
            QNameRef::parse("pfx:item"),
            QNameRef {
                namespace: None,
                prefix: Some("pfx"),
                local: "item",
            }
        );
        assert_eq!(
            QNameRef::parse("bare"),
            QNameRef {
                namespace: None,
                prefix: None,
                local: "bare",
            }
        );
        // In-scope binding lookup resolves both explicit prefix `"p"` and default `""` namespace.
        let bindings = alloc::vec![
            (String::new(), String::from("urn:default")),
            (String::from("p"), String::from("urn:p")),
        ];
        assert_eq!(
            resolve_prefix_namespace(Some("p"), None, &bindings),
            Some("urn:p")
        );
        assert_eq!(
            resolve_prefix_namespace(None, None, &bindings),
            Some("urn:default")
        );
    }

    /// Verifies `StepTarget::QName` equality/accessor parity and `InfosetPath::clear_as` buffer reuse.
    #[test]
    fn test_step_target_qname_and_infoset_path_reuse() {
        // Arrange: build a namespaced `QName` step and an equivalent parsed Clark step.
        let mut qn_ns = QName::with_namespace("urn:ns", "item", Some("p"));
        assert_eq!(qn_ns.clark_or_local(), "{urn:ns}item");
        let step_qname_ns = PathStep::new(PathAxis::Child, StepTarget::QName(qn_ns.clone()), None, None);
        let step_clark = PathStep::new(PathAxis::Child, StepTarget::parse("{urn:ns}item"), None, None);

        // Assert: `StepTarget::QName` compares equal symmetrically against `StepTarget::Clark` and exposes identical accessors.
        assert_eq!(step_qname_ns, step_clark);
        assert_eq!(step_clark, step_qname_ns);
        assert_eq!(step_qname_ns.raw_target(), "{urn:ns}item");
        assert_eq!(step_qname_ns.local_name(), "item");
        assert_eq!(step_qname_ns.clark_uri(), Some("urn:ns"));
        assert_eq!(step_qname_ns.prefix(), None);

        // Act & Assert: `set_local_name` and `set_namespace` recompute the cached `clark_name`.
        qn_ns.set_local_name("item2");
        assert_eq!(qn_ns.clark_or_local(), "{urn:ns}item2");
        qn_ns.set_namespace(None);
        assert_eq!(qn_ns.clark_or_local(), "item2");

        // Arrange & Assert: unnamespaced `StepTarget::QName` compares equal symmetrically with `StepTarget::Unprefixed`.
        let qn_local = QName::local("plain");
        let step_qname_local = PathStep::new(PathAxis::Child, StepTarget::QName(qn_local), None, None);
        let step_unpref = PathStep::new(PathAxis::Child, StepTarget::Unprefixed(String::from("plain")), None, None);
        assert_eq!(step_qname_local, step_unpref);
        assert_eq!(step_unpref, step_qname_local);
        assert_ne!(step_qname_ns, step_qname_local);
        assert_eq!(step_qname_local.raw_target(), "plain");
        assert_eq!(step_qname_local.clark_uri(), None);

        // Arrange, Act & Assert: `clear_as` retains the backing `Vec` allocation pointer across reuse.
        let mut path = InfosetPath::with_capacity(8, true);
        path.try_push_step(step_clark).unwrap();
        path.try_push_step(step_qname_local).unwrap();
        let cap_before = path.steps().as_ptr();
        path.clear_as(false);
        assert!(!path.is_absolute());
        assert!(path.steps().is_empty());
        path.try_reserve_steps(4).unwrap();
        path.try_push_step(step_unpref).unwrap();
        assert_eq!(path.steps().as_ptr(), cap_before);
    }
}

