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
use core::fmt;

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
    pub fn new(
        local_name: impl Into<String>,
        prefix: Option<String>,
        namespace: Option<Namespace>,
    ) -> Self {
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

/// Source location in a schema or input stream.
///
/// Tracks the exact 0-based byte offset within the input slice and optionally stores
/// 1-based human-readable line and column numbers for diagnostic display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceLocation {
    /// 1-based line number if available (`None` when only byte offset is recorded).
    pub line: Option<usize>,
    /// 1-based column number (in characters/bytes as reported by the reader) if available.
    pub column: Option<usize>,
    /// 0-based byte offset from the start of the input stream.
    pub byte_offset: usize,
}

impl SourceLocation {
    /// Creates a new [`SourceLocation`] anchored at a 0-based byte offset.
    #[inline]
    #[must_use]
    pub const fn at_offset(byte_offset: usize) -> Self {
        Self {
            line: None,
            column: None,
            byte_offset,
        }
    }

    /// Attaches 1-based line and column numbers to this source location.
    #[inline]
    #[must_use]
    pub const fn with_line_col(mut self, line: usize, column: usize) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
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
#[non_exhaustive]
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

/// DFDL `binaryNumberCheckPolicy` property controlling strictness of packed/BCD sign nibble validation.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Numbers with Binary Representation)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BinaryNumberCheckPolicy {
    /// Lax sign nibble acceptance (e.g., accepts non-preferred sign nibbles when unambiguous).
    #[default]
    Lax,
    /// Strict enforcement of configured packed sign codes and unsigned/zero rules.
    Strict,
}

impl BinaryNumberCheckPolicy {
    /// Parses a DFDL `binaryNumberCheckPolicy` lexical value (`"lax"` or `"strict"`).
    #[must_use]
    pub fn parse_dfdl(s: &str) -> Option<Self> {
        match s {
            "lax" => Some(Self::Lax),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }

    /// Returns the canonical DFDL lexical spelling (`"lax"` or `"strict"`).
    #[inline]
    #[must_use]
    pub const fn as_dfdl_str(self) -> &'static str {
        match self {
            Self::Lax => "lax",
            Self::Strict => "strict",
        }
    }

    /// Alias returning the canonical DFDL lexical spelling (`"lax"` or `"strict"`).
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.as_dfdl_str()
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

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

    /// Verifies `UnqualifiedPathStepPolicy::default()` selects `NoNamespace` per Daffodil defaults.
    #[test]
    fn test_unqualified_path_step_policy_defaults() {
        // Arrange & Act: obtain the derived `Default` policy variant.
        let default_policy = UnqualifiedPathStepPolicy::default();

        // Assert: default is `NoNamespace` and distinct from the other two variants.
        assert_eq!(default_policy, UnqualifiedPathStepPolicy::NoNamespace);
        assert_ne!(default_policy, UnqualifiedPathStepPolicy::DefaultNamespace);
        assert_ne!(
            default_policy,
            UnqualifiedPathStepPolicy::PreferDefaultNamespace
        );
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
        assert_eq!(
            q1.namespace.as_ref().map(|ns| ns.as_str()),
            Some("http://example.com/ns")
        );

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
            fn finish(&self) -> u64 {
                self.0
            }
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
        assert_eq!(
            q1.namespace.as_ref().unwrap().as_str(),
            "http://example.com/ns"
        );
        assert_eq!(
            q_cow.namespace.as_ref().unwrap().as_str(),
            "http://example.com/other"
        );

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
}
