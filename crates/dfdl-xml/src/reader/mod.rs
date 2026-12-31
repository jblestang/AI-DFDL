//! Panic-free, streaming XML 1.0 tokenizer and namespace resolver powered by `xmlparser`.
//!
//! # Architecture Role
//!
//! This module implements the pull-based [`XmlReader`] event stream for `dfdl-xml` under
//! `#![no_std]` + `alloc`. It wraps `xmlparser::Tokenizer` with:
//!
//! - **Namespace Scope Resolution**: Tracks `xmlns` and `xmlns:prefix` declarations in a lexical
//!   stack (`ns_stack`) alongside an open-element tag stack (`tag_stack`) and optional ambient
//!   bindings (`initial_bindings`).
//! - **Entity & Whitespace Normalization**: Decodes XML predefined entities (`&amp;`, `&lt;`,
//!   `&gt;`, `&quot;`, `&apos;`) and numeric character references (`&#...;`, `&#x...;`), normalizes
//!   XML 1.0 end-of-line sequences (`\r\n` and `\r` to `\n`), and applies XML 1.0 attribute-value
//!   whitespace normalization without normalizing decoded character references.
//! - **Security & Resource Limits**: Enforces configurable bounds via [`XmlReaderLimits`]
//!   (nesting depth, attribute count, and token length) and unconditionally rejects `<!DOCTYPE>`
//!   and `<!ENTITY>` declarations to prevent XXE and entity-expansion attacks.
//! - **Zero-Panic Invariants**: All slice lookups use checked `.get(...)` indexing, all vector
//!   insertions reserve fallibly via `try_reserve(1)`, and all integer counters use checked or
//!   saturating arithmetic.
//!
//! # Normative References
//!
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset)
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Security Considerations)

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::str;

use xmlparser::Tokenizer;

use crate::error::{SourceLocation, XmlError, XmlErrorKind, XmlResult};
use crate::event::{XmlEvent, XmlQName};
use crate::limits::XmlReaderLimits;

/// Performs a bounds-checked slice lookup without panicking.
///
/// Replaces direct `slice[index]` indexing so out-of-bounds positions always surface as a
/// structured [`XmlError`] rather than unwinding or aborting.
///
/// # Arguments
///
/// * `slice` - Slice to inspect.
/// * `index` - 0-based element index into `slice`.
///
/// # Returns
///
/// A shared reference to the element at `index`.
///
/// # Errors
///
/// Returns [`XmlErrorKind::Parse`] if `index >= slice.len()`.
#[inline]
pub(super) fn get_checked<T>(slice: &[T], index: usize) -> XmlResult<&T> {
    slice.get(index).ok_or_else(|| {
        XmlError::new_static(
            XmlErrorKind::Parse,
            "Index out of bounds in safe slice lookup",
        )
    })
}

/// Appends `item` to `vec` after fallibly reserving capacity for one additional element.
///
/// Uses [`Vec::try_reserve`] so allocator exhaustion in `#![no_std]` + `alloc` environments
/// surfaces as [`XmlErrorKind::LimitExceeded`] instead of aborting the process.
///
/// # Arguments
///
/// * `vec` - Target vector to grow by one slot.
/// * `item` - Value to append after reservation succeeds.
///
/// # Errors
///
/// Returns [`XmlErrorKind::LimitExceeded`] if memory allocation for the extra element fails.
#[inline]
pub(super) fn try_push<T>(vec: &mut Vec<T>, item: T) -> XmlResult<()> {
    // Reserve one slot fallibly before pushing so OOM never panics.
    vec.try_reserve(1).map_err(|_| {
        XmlError::new_static(
            XmlErrorKind::LimitExceeded,
            "Allocation failure pushing element into vector",
        )
    })?;
    vec.push(item);
    Ok(())
}

/// Formats a `usize` with ASCII thousands comma separators without intermediate heap allocations.
///
/// Implemented per RUST-XML-03 using checked and saturating arithmetic to eliminate
/// all arithmetic side-effects without requiring compiler lint suppressions.
///
/// # Arguments
///
/// * `n` - Non-negative integer to format in base 10 (e.g., `5000` -> `"5,000"`).
///
/// # Returns
///
/// An owned [`String`] containing the comma-grouped decimal representation of `n`.
pub(super) fn format_num_commas(mut n: usize) -> String {
    // Fast-path zero so the extraction loop can assume `n > 0`.
    if n == 0 {
        return String::from("0");
    }
    // 32 ASCII bytes suffice for any `usize` up to 128-bit (64-bit `usize::MAX` is 20 digits).
    let mut digits = [0u8; 32];
    let mut count = 0;
    // Extract decimal digits from least-significant to most-significant.
    while n > 0 && count < digits.len() {
        let digit = (n.checked_rem(10).unwrap_or(0)) as u8;
        if let Some(slot) = digits.get_mut(count) {
            *slot = b'0'.saturating_add(digit);
        }
        n = n.checked_div(10).unwrap_or(0);
        count = count.saturating_add(1);
    }
    // Precompute exact output length (`count` digits + `floor((count - 1) / 3)` commas).
    let commas = count.saturating_sub(1).checked_div(3).unwrap_or(0);
    let mut out = String::with_capacity(count.saturating_add(commas));
    // Leading group size modulo 3 determines where the first comma falls when walking MSD-first.
    let rem = count.checked_rem(3).unwrap_or(0);
    if let Some(slice) = digits.get(..count) {
        for (i, &d) in slice.iter().rev().enumerate() {
            let i_rem = i.checked_rem(3).unwrap_or(0);
            // Insert a comma before every 3-digit boundary after the leading group.
            if i > 0 && (i_rem == rem || (rem == 0 && i_rem == 0)) {
                out.push(',');
            }
            out.push(d as char);
        }
    }
    out
}

/// Lexical stack frame maintaining namespace declarations introduced on a single XML element.
///
/// Frames are pushed onto [`XmlReader::ns_stack`] when a start tag is finalized and popped when
/// the matching end tag (or queued self-closing end event) is emitted.
///
/// # Normative References
///
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/) (Section 6.1, Namespace Scoping)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct NamespaceFrame<'a> {
    /// Default namespace URI declared in this scope (`xmlns="..."`).
    ///
    /// `Some("")` records an explicit `xmlns=""` undeclaration that shadows any outer default
    /// namespace, whereas `None` leaves the enclosing default namespace intact.
    default_ns: Option<Cow<'a, str>>,
    /// Prefixed namespace bindings declared in this scope (`xmlns:prefix="..."`).
    ///
    /// Each entry stores `(prefix, namespace_uri)` where `namespace_uri` may be owned if
    /// decoded from XML character/entity references.
    bindings: Vec<(&'a str, Cow<'a, str>)>,
}

/// Transient builder state accumulated while scanning attributes of a single start tag.
///
/// In XML with Namespaces, namespace declarations (`xmlns` / `xmlns:prefix`) may appear in any
/// order on a start tag and apply to the element name itself as well as to preceding attributes.
/// Buffering raw tokens here until `Token::ElementEnd` lets [`XmlReader::finalize_start_element`]
/// push the complete [`NamespaceFrame`] before resolving any [`XmlQName`] or [`QNameRef`].
#[derive(Debug)]
pub(super) struct StartElementState<'a> {
    /// Raw optional prefix of the element tag name, or `None` if unprefixed.
    raw_prefix: Option<&'a str>,
    /// Raw local name of the element tag.
    raw_local: &'a str,
    /// Non-namespace attributes `(prefix, local_name, decoded_value, location)` awaiting prefix resolution.
    raw_attrs: Vec<(Option<&'a str>, &'a str, Cow<'a, str>, SourceLocation)>,
    /// Namespace declarations (`xmlns` / `xmlns:prefix`) collected on this start tag.
    frame: NamespaceFrame<'a>,
    /// Tracks whether a default `xmlns="..."` declaration was already seen on this start tag.
    has_default_ns: bool,
    /// Byte-offset source location of the opening `<` of this start tag.
    location: SourceLocation,
}

/// Streaming, panic-free XML 1.0 reader and namespace resolver backed by `xmlparser`.
///
/// Produces [`XmlEvent`] values on demand via [`XmlReader::next_event`], enforcing
/// [`XmlReaderLimits`], rejecting DTD/entity declarations, decoding predefined and numeric
/// entities, and validating balanced element tags and namespace prefix scoping.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[derive(Debug)]
pub struct XmlReader<'a> {
    /// Original XML input slice (after stripping any leading UTF-8 BOM).
    source: &'a str,
    /// Underlying streaming `xmlparser` tokenizer operating over `source`.
    pub(super) tokenizer: Tokenizer<'a>,
    /// Configured resource bounds and strict-namespace policy.
    pub(super) limits: XmlReaderLimits,
    /// Active stack of lexical namespace frames, ordered from outermost to innermost element.
    pub(super) ns_stack: Vec<NamespaceFrame<'a>>,
    /// Ambient outer namespace prefix bindings `(prefix, uri)` consulted after `ns_stack`.
    pub(super) initial_bindings: Vec<(&'a str, &'a str)>,
    /// Stack of currently open element [`XmlQName`]s used to verify matching end tags.
    pub(super) tag_stack: Vec<XmlQName>,
    /// Start tag currently accumulating attributes before `Token::ElementEnd` is reached.
    pending_start: Option<StartElementState<'a>>,
    /// LIFO buffer of deferred `(event, pop_ns)` pairs returned before polling `tokenizer`.
    ///
    /// When `pop_ns` is `true`, popping the event also pops the topmost [`NamespaceFrame`]
    /// from `ns_stack` (used for synthetic [`XmlEvent::EndElement`] emitted for `<tag/>`).
    pub(super) pending_events: Vec<(XmlEvent<'a>, bool)>,
    /// Whether at least one XML declaration (`<?xml ...?>`) has been seen (XML 1.0 §2.8).
    seen_decl: bool,
    /// Whether at least one root start element has been seen (XML 1.0 §2.1).
    pub(super) seen_root: bool,
    /// Whether the single root element has been closed (rejects multiple roots per XML 1.0 §2.1).
    root_closed: bool,
}

impl<'a> XmlReader<'a> {
    /// Constructs a new [`XmlReader`] with default [`XmlReaderLimits`].
    ///
    /// # Arguments
    ///
    /// * `input` - Complete UTF-8 XML document (or fragment) slice to parse.
    ///
    /// # Returns
    ///
    /// A ready-to-poll [`XmlReader`] initialized at the start of `input` (past any UTF-8 BOM).
    #[inline]
    #[must_use]
    pub fn new(input: &'a str) -> Self {
        Self::with_limits(input, XmlReaderLimits::default())
    }

    /// Constructs a new [`XmlReader`] with custom resource limits.
    ///
    /// Strips a leading UTF-8 Byte Order Mark (`0xEF 0xBB 0xBF`) if present so `xmlparser`
    /// begins directly on the XML declaration or root markup, and initializes empty namespace
    /// and tag stacks.
    ///
    /// # Arguments
    ///
    /// * `input` - UTF-8 XML input slice.
    /// * `limits` - Resource and namespace enforcement bounds to apply during parsing.
    ///
    /// # Returns
    ///
    /// A configured [`XmlReader`] over `input`.
    #[inline]
    #[must_use]
    pub fn with_limits(mut input: &'a str, limits: XmlReaderLimits) -> Self {
        // Strip UTF-8 BOM if present so byte offsets and token starts align with XML markup.
        if input.as_bytes().starts_with(&[0xEF, 0xBB, 0xBF]) {
            if let Some(rest) = input.get(3..) {
                input = rest;
            }
        }

        Self {
            source: input,
            tokenizer: Tokenizer::from(input),
            limits,
            ns_stack: Vec::new(),
            initial_bindings: Vec::new(),
            tag_stack: Vec::new(),
            pending_start: None,
            pending_events: Vec::new(),
            seen_decl: false,
            seen_root: false,
            root_closed: false,
        }
    }

    /// Computes 1-based `(line, column)` at `byte_offset` in the XML source.
    ///
    /// When `byte_offset` points to `<` of a start tag (as produced by `xmlparser::Token::ElementStart`),
    /// reports the column immediately after `<` (matching SAX element-name start columns).
    ///
    /// # Arguments
    ///
    /// * `byte_offset` - 0-based byte offset into the BOM-stripped XML source. Clamped to
    ///   `self.source.len()` and backed off to the nearest preceding UTF-8 character boundary if
    ///   it falls mid-codepoint.
    ///
    /// # Returns
    ///
    /// A `(line, column)` tuple using 1-based indexing.
    #[must_use]
    pub fn line_col_at(&self, byte_offset: usize) -> (usize, usize) {
        // Clamp offset to source length and align down to a valid UTF-8 char boundary.
        let clamped = byte_offset.min(self.source.len());
        let mut prefix = self.source.get(..clamped).unwrap_or("");
        while !prefix.is_empty() && !self.source.is_char_boundary(prefix.len()) {
            prefix = self
                .source
                .get(..prefix.len().saturating_sub(1))
                .unwrap_or("");
        }
        // Scan characters up to `clamped`, counting '\n' boundaries for 1-based line/column.
        let mut line = 1usize;
        let mut col = 1usize;
        for ch in prefix.chars() {
            if ch == '\n' {
                line = line.saturating_add(1);
                col = 1;
            } else {
                col = col.saturating_add(1);
            }
        }
        // Advance past '<' so start-tag diagnostics align with SAX element-name columns.
        if self.source.as_bytes().get(clamped) == Some(&b'<') {
            col = col.saturating_add(1);
        }
        (line, col)
    }

    /// Computes a best-effort 0-based UTF-8 byte offset from a 1-based `(row, col)` text position.
    ///
    /// Used to populate [`SourceLocation::byte_offset`] when `xmlparser` reports an error that
    /// carries only `(row, col)` line/column coordinates.
    ///
    /// # Arguments
    ///
    /// * `target_row` - 1-based target line number.
    /// * `target_col` - 1-based target character column on `target_row`.
    ///
    /// # Returns
    ///
    /// The 0-based byte offset of the matching character, or `self.source.len()` if the
    /// position lies at or past EOF.
    pub(super) fn byte_offset_at(&self, target_row: u32, target_col: u32) -> usize {
        let mut row: u32 = 1;
        let mut col: u32 = 1;
        // Walk Unicode scalar positions until reaching or passing (target_row, target_col).
        for (byte_idx, ch) in self.source.char_indices() {
            if row > target_row || (row == target_row && col >= target_col) {
                return byte_idx;
            }
            if ch == '\n' {
                row = row.saturating_add(1);
                col = 1;
            } else {
                col = col.saturating_add(1);
            }
        }
        self.source.len()
    }

    /// Registers an outer/ambient namespace prefix binding (e.g. from an enclosing test suite).
    ///
    /// Ambient bindings serve as a fallback when a prefix is not bound in any active element
    /// frame on `ns_stack`. If registered multiple times for the same prefix, earlier entries
    /// win in [`resolve_prefix`](Self::resolve_prefix).
    ///
    /// # Arguments
    ///
    /// * `prefix` - Non-empty namespace prefix string (e.g. `"dfdl"`).
    /// * `uri` - Target namespace URI associated with `prefix`.
    pub fn add_namespace_binding(&mut self, prefix: &'a str, uri: &'a str) {
        self.initial_bindings.push((prefix, uri));
    }

    /// Sets whether namespace prefix resolution is permissive (fallback to prefix string if undeclared).
    ///
    /// Controls `self.limits.strict_namespaces`: when `permissive` is `true`, undeclared prefixes
    /// resolve to themselves instead of raising [`XmlErrorKind::Parse`].
    ///
    /// # Arguments
    ///
    /// * `permissive` - `true` to tolerate undeclared prefixes; `false` for strict XML Namespaces mode.
    pub fn set_permissive_namespaces(&mut self, permissive: bool) {
        self.limits.strict_namespaces = !permissive;
    }

    /// Pushes back an unconsumed [`XmlEvent`] to be returned by the next call to [`next_event`](Self::next_event).
    ///
    /// Events pushed back are returned in LIFO order before polling the underlying tokenizer
    /// again, and do not pop a namespace frame (`pop_ns = false`).
    ///
    /// # Arguments
    ///
    /// * `event` - Previously pulled [`XmlEvent`] to re-queue for the next consumer read.
    pub fn push_back(&mut self, event: XmlEvent<'a>) {
        self.pending_events.push((event, false));
    }

    /// Resolves the namespace URI for a given prefix string in the active lexical scope.
    ///
    /// Built-in XML prefixes `"xml"` and `"xmlns"` always resolve to their normative W3C URIs.
    /// All other prefixes search `ns_stack` from innermost to outermost element, then fall back
    /// to [`initial_bindings`](Self::add_namespace_binding).
    ///
    /// # Arguments
    ///
    /// * `prefix` - Namespace prefix to resolve (without colon).
    ///
    /// # Returns
    ///
    /// `Some(uri)` if bound in scope or reserved, or `None` if undeclared.
    ///
    /// # Normative References
    ///
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/) (Section 3, Declaring Namespaces)
    #[inline]
    #[must_use]
    pub fn resolve_prefix(&self, prefix: &str) -> Option<&str> {
        // Reserved W3C prefixes always resolve regardless of explicit declarations.
        if prefix == "xml" {
            return Some("http://www.w3.org/XML/1998/namespace");
        }
        if prefix == "xmlns" {
            return Some("http://www.w3.org/2000/xmlns/");
        }

        // Search lexical frames from innermost element outward so inner rebindings shadow outer ones.
        for frame in self.ns_stack.iter().rev() {
            for (p, uri) in &frame.bindings {
                if *p == prefix {
                    return Some(uri.as_ref());
                }
            }
        }
        // Fall back to ambient outer bindings (e.g., TDML suite-level namespace declarations).
        for &(p, uri) in &self.initial_bindings {
            if p == prefix {
                return Some(uri);
            }
        }
        None
    }

    /// Resolves namespace URI as a [`Cow`] preserving entity-decoded URIs beyond `&self`.
    ///
    /// Follows the exact precedence of [`resolve_prefix`](Self::resolve_prefix), but clones the
    /// underlying [`Cow<'a, str>`](Cow) so callers can build [`QNameRef<'a>`] values that outlive
    /// `&self` even when the namespace URI required entity decoding.
    ///
    /// # Arguments
    ///
    /// * `prefix` - Namespace prefix to resolve (without colon).
    ///
    /// # Returns
    ///
    /// `Some(Cow::Borrowed | Cow::Owned)` if bound or reserved, or `None` if undeclared.
    #[inline]
    pub(super) fn resolve_prefix_cow(&self, prefix: &str) -> Option<Cow<'a, str>> {
        // Reserved W3C prefixes resolve to static borrowed URIs.
        if prefix == "xml" {
            return Some(Cow::Borrowed("http://www.w3.org/XML/1998/namespace"));
        }
        if prefix == "xmlns" {
            return Some(Cow::Borrowed("http://www.w3.org/2000/xmlns/"));
        }

        // Search lexical frames from innermost to outermost, cloning the Cow URI on match.
        for frame in self.ns_stack.iter().rev() {
            for (p, uri) in &frame.bindings {
                if *p == prefix {
                    return Some(uri.clone());
                }
            }
        }
        // Fall back to ambient bindings as zero-copy borrowed slices.
        for &(p, uri) in &self.initial_bindings {
            if p == prefix {
                return Some(Cow::Borrowed(uri));
            }
        }
        None
    }

    /// Resolves the active default namespace URI (`xmlns="..."`) in the current scope.
    ///
    /// Walks `ns_stack` from innermost to outermost frame. An explicit `xmlns=""` declaration
    /// (`Some("")`) terminates the search and returns `None`, unbinding any outer default
    /// namespace per Namespaces in XML 1.0 §6.2.
    ///
    /// # Returns
    ///
    /// `Some(uri)` if a non-empty default namespace is active, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/) (Section 6.2, Namespace Defaulting)
    #[inline]
    #[must_use]
    pub fn resolve_default_ns(&self) -> Option<&str> {
        for frame in self.ns_stack.iter().rev() {
            if let Some(ref uri) = frame.default_ns {
                // An empty `xmlns=""` declaration undeclares the default namespace for this subtree.
                return if uri.is_empty() {
                    None
                } else {
                    Some(uri.as_ref())
                };
            }
        }
        // Fall back to ambient `initial_bindings` default namespace (`""`) so
        // `resolve_default_ns()` matches `in_scope_namespace_bindings()` (`AUD-15`).
        for &(p, u) in &self.initial_bindings {
            if p.is_empty() {
                return if u.is_empty() { None } else { Some(u) };
            }
        }
        None
    }

    /// Returns all prefixes currently mapped to the given namespace URI.
    ///
    /// Searches `ns_stack` (including default namespace declarations, represented as `""`) and
    /// `initial_bindings`, returning each matching prefix at most once. Note that outer shadowed
    /// frames are inspected as well; callers needing only currently active prefixes should inspect
    /// [`in_scope_namespace_bindings`](Self::in_scope_namespace_bindings).
    ///
    /// # Arguments
    ///
    /// * `uri` - Namespace URI to match against bound prefixes.
    ///
    /// # Returns
    ///
    /// A list of prefix strings (with `""` denoting the default namespace) mapped to `uri`.
    #[must_use]
    pub fn find_prefixes_for_uri(&self, uri: &str) -> Vec<String> {
        // Reuse innermost-to-outermost `in_scope_namespace_bindings` so shadowed outer
        // prefixes rebound to a different URI are never returned. Preserve the existing
        // preference for named prefixes (`"ex"`) before the default namespace (`""`).
        let mut res = Vec::new();
        let mut has_default = false;
        for (prefix, bound_uri) in self.in_scope_namespace_bindings() {
            if bound_uri == uri {
                if prefix.is_empty() {
                    has_default = true;
                } else {
                    res.push(prefix);
                }
            }
        }
        if has_default {
            res.push(String::new());
        }
        res
    }

    /// Returns all prefix-to-URI bindings currently in active scope as owned strings.
    ///
    /// Includes the active default namespace (keyed by `""`) if non-empty, followed by each
    /// active prefixed binding ordered from innermost scope outward, plus any unshadowed
    /// ambient bindings. Innermost declarations take precedence when a prefix is shadowed.
    ///
    /// # Returns
    ///
    /// A vector of `(prefix, namespace_uri)` pairs representing the effective namespace map.
    #[must_use]
    pub fn in_scope_namespace_bindings(&self) -> Vec<(String, String)> {
        let mut res = Vec::new();
        // Emit active default namespace first (if not undeclared via `xmlns=""`).
        if let Some(def_ns) = self.resolve_default_ns() {
            res.push((String::new(), alloc::string::ToString::to_string(def_ns)));
        }
        // Walk innermost-to-outermost so shadowed outer bindings are skipped.
        for frame in self.ns_stack.iter().rev() {
            for (p, u) in &frame.bindings {
                if !res.iter().any(|(existing_p, _)| existing_p == *p) {
                    res.push((
                        alloc::string::ToString::to_string(*p),
                        alloc::string::ToString::to_string(u.as_ref()),
                    ));
                }
            }
        }
        // Append unshadowed ambient bindings (skipping `""`, already resolved by `resolve_default_ns`, `AUD-M02`).
        for &(p, u) in &self.initial_bindings {
            if !p.is_empty() && !res.iter().any(|(existing_p, _)| existing_p == p) {
                res.push((
                    alloc::string::ToString::to_string(p),
                    alloc::string::ToString::to_string(u),
                ));
            }
        }
        res
    }

    /// Returns all prefix-to-URI bindings currently in active scope without per-entry `String` allocations.
    ///
    /// Mirrors [`in_scope_namespace_bindings`](Self::in_scope_namespace_bindings), returning
    /// borrowed `(&'a str, &str)` pairs directly referencing the source buffer or owned `Cow` URIs
    /// held inside `self.ns_stack`.
    ///
    /// # Returns
    ///
    /// A vector of borrowed `(prefix, namespace_uri)` slices for the effective namespace map.
    #[must_use]
    pub fn in_scope_namespace_bindings_ref(&self) -> Vec<(&'a str, &str)> {
        let mut res = Vec::new();
        // Emit active default namespace first under the empty prefix key `""`.
        if let Some(def_ns) = self.resolve_default_ns() {
            res.push(("", def_ns));
        }
        // Walk innermost-to-outermost so inner bindings shadow outer ones.
        for frame in self.ns_stack.iter().rev() {
            for (p, u) in &frame.bindings {
                if !res.iter().any(|(existing_p, _)| *existing_p == *p) {
                    res.push((*p, u.as_ref()));
                }
            }
        }
        // Append unshadowed ambient bindings (skipping `""`, already resolved by `resolve_default_ns`, `AUD-M02`).
        for &(p, u) in &self.initial_bindings {
            if !p.is_empty() && !res.iter().any(|(existing_p, _)| *existing_p == p) {
                res.push((p, u));
            }
        }
        res
    }

    /// Returns prefix-to-URI bindings declared explicitly on the current element.
    ///
    /// This reflects only the XML namespace attributes (`xmlns` and `xmlns:prefix`)
    /// defined directly on the topmost element of the current reader scope, without
    /// outer ancestor namespaces.
    ///
    /// # Returns
    ///
    /// A vector of `(prefix, namespace_uri)` pairs declared on the innermost open element,
    /// where `""` represents `xmlns="..."`. Returns an empty vector if no element is open.
    /// Returns prefix-to-URI bindings declared explicitly on the current element,
    /// propagating allocation failures as `XmlError` (`SF-11`).
    pub fn try_current_element_namespace_bindings(&self) -> XmlResult<Vec<(String, String)>> {
        let mut res = Vec::new();
        if let Some(frame) = self.ns_stack.last() {
            if let Some(ref def_uri) = frame.default_ns {
                try_push(
                    &mut res,
                    (
                        String::new(),
                        alloc::string::ToString::to_string(def_uri.as_ref()),
                    ),
                )?;
            }
            for (p, u) in &frame.bindings {
                try_push(
                    &mut res,
                    (
                        alloc::string::ToString::to_string(*p),
                        alloc::string::ToString::to_string(u.as_ref()),
                    ),
                )?;
            }
        }
        Ok(res)
    }

    /// Infallible convenience wrapper over [`Self::try_current_element_namespace_bindings`].
    #[must_use]
    pub fn current_element_namespace_bindings(&self) -> Vec<(String, String)> {
        self.try_current_element_namespace_bindings()
            .unwrap_or_default()
    }

}

/// Validates that `input` is a single well-formed XML 1.0 document under `limits`.
///
/// Drives [`XmlReader::with_limits`] in a single streaming pass while enforcing
/// document-level well-formedness rules that a pull tokenizer alone does not reject:
///
/// - Rejects `<!DOCTYPE>` and `<!ENTITY>` declarations (anti-XXE).
/// - Rejects duplicate attributes, undeclared/unterminated entities, invalid XML 1.0
///   characters, mismatched start/end tag names or prefixes, and (when
///   `limits.strict_namespaces` is `true`) unbound namespace prefixes.
/// - Enforces `limits.max_depth`, `limits.max_attributes`, `limits.max_token_length`,
///   and `limits.max_entity_expansion_bytes`, returning [`XmlErrorKind::LimitExceeded`]
///   without downgrading to a parse error.
/// - Requires **exactly one** root element (`root_count == 1`), rejecting empty input,
///   multiple root elements (`<a/><b/>`), non-whitespace character data outside the root,
///   and CDATA sections outside the root element.
///
/// # Arguments
///
/// * `input` - Candidate XML 1.0 document text.
/// * `limits` - Defensive resource limits and namespace-strictness configuration.
///
/// # Errors
///
/// Returns [`XmlError`] with [`XmlErrorKind::LimitExceeded`] when any resource limit
/// or fallible allocation bound is exceeded, [`XmlErrorKind::DisallowedDtd`] on
/// `<!DOCTYPE>`/`<!ENTITY>`, [`XmlErrorKind::NamespaceViolation`] on illegal namespace
/// declarations, or [`XmlErrorKind::Parse`] on any XML 1.0 well-formedness violation.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (§2.1 Well-Formed XML Documents)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
pub fn validate_well_formed_xml_document(input: &str, limits: XmlReaderLimits) -> XmlResult<()> {
    let mut reader = XmlReader::with_limits(input, limits);
    let mut depth: usize = 0;
    let mut root_count: usize = 0;

    while let Some(ev) = reader.next_event()? {
        match ev {
            XmlEvent::StartElement { location, .. } => {
                if depth == 0 {
                    root_count = root_count.saturating_add(1);
                    if root_count > 1 {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "XML document must not contain multiple root elements",
                        )
                        .with_location(location));
                    }
                }
                depth = depth.saturating_add(1);
            }
            XmlEvent::EndElement { .. } => {
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Text {
                ref content,
                location,
            } => {
                if depth == 0
                    && !content
                        .chars()
                        .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
                {
                    return Err(XmlError::new_static(
                        XmlErrorKind::Parse,
                        "Unexpected character data outside root XML element",
                    )
                    .with_location(location));
                }
            }
            XmlEvent::CData { location, .. } => {
                if depth == 0 {
                    return Err(XmlError::new_static(
                        XmlErrorKind::Parse,
                        "CDATA section not allowed outside root XML element",
                    )
                    .with_location(location));
                }
            }
            XmlEvent::StartDocument { .. }
            | XmlEvent::Comment { .. }
            | XmlEvent::ProcessingInstruction { .. } => {}
        }
    }

    if depth != 0 {
        return Err(XmlError::new_static(
            XmlErrorKind::Parse,
            "XML document ended with unclosed tags",
        ));
    }
    if root_count == 0 {
        return Err(XmlError::new_static(
            XmlErrorKind::Parse,
            "XML document must contain at least one element",
        ));
    }
    Ok(())
}

// Unit test suite located in `reader_tests.rs`.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
#[path = "../reader_tests.rs"]
mod tests;

/// XML 1.0 character validation, entity decoding, and EOL/attribute whitespace normalization.
mod entities;
/// Streaming pull-event decoding (`resolve_qname`, `finalize_start_element`, `next_event`).
mod events;
