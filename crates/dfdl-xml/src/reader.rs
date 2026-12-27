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

use xmlparser::{ElementEnd, Token, Tokenizer};

use crate::error::{SourceLocation, XmlError, XmlErrorKind, XmlResult};
use crate::event::{Attribute, QNameRef, XmlEvent, XmlQName};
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
fn get_checked<T>(slice: &[T], index: usize) -> XmlResult<&T> {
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
fn try_push<T>(vec: &mut Vec<T>, item: T) -> XmlResult<()> {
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
fn format_num_commas(mut n: usize) -> String {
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
struct NamespaceFrame<'a> {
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
struct StartElementState<'a> {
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
    tokenizer: Tokenizer<'a>,
    /// Configured resource bounds and strict-namespace policy.
    limits: XmlReaderLimits,
    /// Active stack of lexical namespace frames, ordered from outermost to innermost element.
    ns_stack: Vec<NamespaceFrame<'a>>,
    /// Ambient outer namespace prefix bindings `(prefix, uri)` consulted after `ns_stack`.
    initial_bindings: Vec<(&'a str, &'a str)>,
    /// Stack of currently open element [`XmlQName`]s used to verify matching end tags.
    tag_stack: Vec<XmlQName>,
    /// Start tag currently accumulating attributes before `Token::ElementEnd` is reached.
    pending_start: Option<StartElementState<'a>>,
    /// LIFO buffer of deferred `(event, pop_ns)` pairs returned before polling `tokenizer`.
    ///
    /// When `pop_ns` is `true`, popping the event also pops the topmost [`NamespaceFrame`]
    /// from `ns_stack` (used for synthetic [`XmlEvent::EndElement`] emitted for `<tag/>`).
    pending_events: Vec<(XmlEvent<'a>, bool)>,
    /// Whether at least one XML declaration (`<?xml ...?>`) has been seen (XML 1.0 §2.8).
    seen_decl: bool,
    /// Whether at least one root start element has been seen (XML 1.0 §2.1).
    seen_root: bool,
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
    fn byte_offset_at(&self, target_row: u32, target_col: u32) -> usize {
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
    fn resolve_prefix_cow(&self, prefix: &str) -> Option<Cow<'a, str>> {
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

    /// Returns `true` if `cp` is a valid XML 1.0 §2.2 character code point.
    ///
    /// Permits `#x9 | #xA | #xD | [#x20-#xD7FF] | [#xE000-#xFFFD] | [#x10000-#x10FFFF]`,
    /// rejecting NUL (`0x0`), disallowed C0 controls, UTF-16 surrogates (`0xD800..=0xDFFF`),
    /// and non-characters `0xFFFE` / `0xFFFF`.
    ///
    /// # Arguments
    ///
    /// * `cp` - Raw Unicode code point parsed from a numeric character reference.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 2.2, Characters `Char`)
    #[inline]
    const fn is_valid_xml10_char(cp: u32) -> bool {
        matches!(
            cp,
            0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
        )
    }

    /// Parses a numeric character reference (`#N` or `#xH`) strictly per XML 1.0 §2.2 / §4.1.
    ///
    /// # Arguments
    ///
    /// * `code_str` - Substring after `&#` and before `;` (e.g. `"65"` or `"x41"`).
    ///
    /// # Returns
    ///
    /// The decoded Unicode [`char`] when the reference is syntactically valid and satisfies
    /// XML 1.0 `Char`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] if the digits are empty/malformed, overflow `u32`, fall
    /// outside XML 1.0 `Char` (such as `&#0;` or `&#xD800;`), or fail `char::from_u32`.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 4.1, Character and Entity References)
    fn parse_char_ref(code_str: &str) -> XmlResult<char> {
        // Distinguish hexadecimal (`#xH`) from decimal (`#N`) character references.
        // XML 1.0 §4.1 `[66] CharRef` allows ASCII hex/decimal digits only (no `+`/`-` signs).
        let ch_code = if let Some(hex) = code_str.strip_prefix('x') {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Invalid hex entity code",
                ));
            }
            u32::from_str_radix(hex, 16)
                .map_err(|_| XmlError::new_static(XmlErrorKind::Parse, "Invalid hex entity code"))?
        } else {
            if code_str.is_empty() || !code_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Invalid decimal entity code",
                ));
            }
            code_str.parse::<u32>().map_err(|_| {
                XmlError::new_static(XmlErrorKind::Parse, "Invalid decimal entity code")
            })?
        };
        // Reject code points forbidden by XML 1.0 §2.2 (e.g. NUL, C0 controls, 0xFFFE/0xFFFF).
        if !Self::is_valid_xml10_char(ch_code) {
            return Err(XmlError::new_static(
                XmlErrorKind::Parse,
                "Numeric character reference is not a valid XML 1.0 character",
            ));
        }
        char::from_u32(ch_code).ok_or_else(|| {
            XmlError::new_static(
                XmlErrorKind::Parse,
                "Numeric entity code points to invalid Unicode scalar",
            )
        })
    }

    /// Validates that every literal scalar value in `slice` satisfies XML 1.0 §2.2 `Char`.
    #[inline]
    fn validate_literal_xml10_chars(slice: &str, loc: SourceLocation) -> XmlResult<()> {
        for ch in slice.chars() {
            if !Self::is_valid_xml10_char(ch as u32) {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Literal character is not a valid XML 1.0 character",
                )
                .with_location(loc));
            }
        }
        Ok(())
    }

    /// Appends one decoded entity character to `out` while charging only decoded entity bytes
    /// against `max_bytes` and reserving memory fallibly (`AUD-M08`).
    #[inline]
    fn try_push_entity_char_bounded(
        out: &mut String,
        ch: char,
        expanded_entity_bytes: &mut usize,
        max_bytes: usize,
    ) -> XmlResult<()> {
        let add = ch.len_utf8();
        let new_expanded = expanded_entity_bytes.checked_add(add).ok_or_else(|| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "XML entity expansion byte limit exceeded",
            )
        })?;
        if new_expanded > max_bytes {
            return Err(XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "XML entity expansion byte limit exceeded",
            ));
        }
        out.try_reserve(add).map_err(|_| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "Out of memory while expanding XML text",
            )
        })?;
        out.push(ch);
        *expanded_entity_bytes = new_expanded;
        Ok(())
    }

    /// Normalizes literal XML 1.0 §2.11 line endings (`\r\n` and `\r` -> `\n`) into `out`
    /// with fallible string growth.
    ///
    /// Applied to literal character data and CDATA text; numeric character references such as
    /// `&#xD;` are decoded separately and are not collapsed by this pass.
    ///
    /// # Arguments
    ///
    /// * `slice` - Raw literal XML text slice.
    /// * `out` - Destination buffer appended with EOL-normalized characters.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 2.11, End-of-Line Handling)
    fn normalize_xml_eol(slice: &str, out: &mut String, _max_bytes: usize) -> XmlResult<()> {
        // EOL normalization (`\r\n` -> `\n`, `\r` -> `\n`) never expands length; do not charge
        // `max_entity_expansion_bytes` (`AUD-M02`). Still reserve fallibly to prevent OOM panics.
        out.try_reserve(slice.len()).map_err(|_| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "Memory allocation failed normalizing XML line endings",
            )
        })?;
        let mut chars = slice.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\r' {
                // Consume a paired '\n' so CRLF becomes a single LF rather than two newlines.
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            } else {
                out.push(ch);
            }
        }
        Ok(())
    }

    /// Normalizes literal XML 1.0 §3.3.3 attribute whitespace (`\r\n`, `\r`, `\n`, `\t` -> `' '`) into `out`
    /// with fallible string growth.
    ///
    /// Literal attribute slices never expand byte length, so they are not charged against
    /// `max_entity_expansion_bytes` (`AUD-M08`); only decoded entity bytes are counted.
    ///
    /// # Arguments
    ///
    /// * `slice` - Raw literal segment of an attribute value (containing no `&...;` references).
    /// * `out` - Destination buffer appended with whitespace-normalized characters.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 3.3.3, Attribute-Value Normalization)
    fn normalize_attr_whitespace(slice: &str, out: &mut String) -> XmlResult<()> {
        out.try_reserve(slice.len()).map_err(|_| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "Out of memory while normalizing XML attribute value",
            )
        })?;
        let mut chars = slice.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    // Collapse CRLF into a single space per EOL normalization + space substitution.
                    if chars.peek() == Some(&'\n') {
                        let _ = chars.next();
                    }
                    out.push(' ');
                }
                '\t' | '\n' => out.push(' '),
                other => out.push(other),
            }
        }
        Ok(())
    }

    /// Decodes one XML entity reference (`amp`, `lt`, `gt`, `quot`, `apos`, `#...`) into `out`
    /// while charging only the expanded entity bytes against `max_bytes` and reserving fallibly.
    ///
    /// Custom/DTD named entities are rejected unconditionally because `<!DOCTYPE>` and
    /// `<!ENTITY>` declarations are prohibited.
    ///
    /// # Arguments
    ///
    /// * `entity_str` - Entity body between `&` and `;` (e.g. `"amp"`, `"#10"`, or `"#xA"`).
    /// * `out` - Destination string buffer appended with the decoded character.
    /// * `expanded_entity_bytes` - Running count of decoded entity UTF-8 bytes (`AUD-M08`).
    /// * `max_bytes` - Upper bound on `expanded_entity_bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] if `entity_str` is an unknown named entity or an invalid
    /// numeric character reference, or [`XmlErrorKind::LimitExceeded`] if `max_bytes` is exceeded.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 4.1, Character and Entity References)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 4.6, Predefined Entities)
    fn push_decoded_entity(
        entity_str: &str,
        out: &mut String,
        expanded_entity_bytes: &mut usize,
        max_bytes: usize,
    ) -> XmlResult<()> {
        let ch = match entity_str {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ if entity_str.starts_with('#') => {
                // Strip leading '#' and validate numeric decimal/hex character reference.
                let code_str = entity_str.get(1..).unwrap_or("");
                Self::parse_char_ref(code_str)?
            }
            _ => {
                // Reject arbitrary DTD entities (e.g., `&foo;`) since DTDs are forbidden.
                let preview: alloc::string::String = entity_str.chars().take(64).collect();
                let msg = alloc::format!(
                    "Unsupported or custom DTD entity reference '&{};' prohibited",
                    preview
                );
                return Err(XmlError::new(XmlErrorKind::Parse, &msg));
            }
        };
        Self::try_push_entity_char_bounded(out, ch, expanded_entity_bytes, max_bytes)
    }

    /// Decodes XML entities and normalizes literal EOLs in character content.
    ///
    /// Returns [`Cow::Borrowed`] with zero allocations whenever `text` contains neither `'&'`
    /// nor `'\r'`. Otherwise scans chunk-by-chunk, decoding `&...;` references and normalizing
    /// literal `\r\n` / `\r` sequences in surrounding UTF-8 slices.
    ///
    /// # Arguments
    ///
    /// * `text` - Raw character data slice from `Token::Text`.
    ///
    /// # Returns
    ///
    /// Decoded and EOL-normalized text as `Cow::Borrowed` or `Cow::Owned`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] on unterminated `&...` references, invalid slices, or
    /// disallowed/invalid entity codes, or [`XmlErrorKind::LimitExceeded`] when decoded entity
    /// bytes exceed `self.limits.max_entity_expansion_bytes`.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 2.11 & Section 4.1)
    fn decode_entities(&self, text: &'a str) -> XmlResult<Cow<'a, str>> {
        let max_bytes = self.limits.max_entity_expansion_bytes;
        // Zero-copy fast path when no entities or CR characters exist.
        if !text.contains('&') && !text.contains('\r') {
            return Ok(Cow::Borrowed(text));
        }

        let mut out = String::new();
        let mut expanded_entity_bytes = 0usize;
        let bytes = text.as_bytes();
        let mut idx = 0;

        while idx < bytes.len() {
            let b = *get_checked(bytes, idx)?;
            if b == b'&' {
                // Locate the closing ';' for this entity or character reference.
                let remaining = bytes.get(idx..).unwrap_or_default();

                let semi_pos = remaining.iter().position(|&c| c == b';').ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Unterminated entity reference")
                })?;

                let entity_end = idx.saturating_add(semi_pos);
                let entity_start = idx.saturating_add(1);

                let entity_str = text.get(entity_start..entity_end).ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Invalid entity slice")
                })?;
                Self::push_decoded_entity(
                    entity_str,
                    &mut out,
                    &mut expanded_entity_bytes,
                    max_bytes,
                )?;

                idx = entity_end.saturating_add(1);
            } else {
                // Copy/normalize the UTF-8 chunk up to the next '&' to avoid splitting multi-byte chars.
                let rest = text.get(idx..).unwrap_or_default();
                let next_amp = rest.find('&').unwrap_or(rest.len());
                let chunk_end = idx.saturating_add(next_amp);
                if let Some(chunk) = text.get(idx..chunk_end) {
                    Self::normalize_xml_eol(chunk, &mut out, max_bytes)?;
                }
                idx = chunk_end;
            }
        }

        Ok(Cow::Owned(out))
    }

    /// Decodes character and predefined entity references in an attribute value and
    /// normalizes literal whitespace characters (`#x9`, `#xA`, `#xD`, `#xD#xA`) to space (`#x20`)
    /// in accordance with W3C XML 1.0 §3.3.3.
    ///
    /// Returns [`Cow::Borrowed`] with zero allocations when `text` contains no `'&'`, `'\t'`,
    /// `'\r'`, or `'\n'`.
    ///
    /// # Arguments
    ///
    /// * `text` - Raw unescaped attribute value slice inside quotes from `Token::Attribute`.
    ///
    /// # Returns
    ///
    /// Normalized and decoded attribute value as `Cow::Borrowed` or `Cow::Owned`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] on unterminated `&...` references or invalid entities,
    /// or [`XmlErrorKind::LimitExceeded`] when decoded entity bytes exceed
    /// `self.limits.max_entity_expansion_bytes`.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 3.3.3, Attribute-Value Normalization)
    fn decode_attribute_value(&self, text: &'a str) -> XmlResult<Cow<'a, str>> {
        let max_bytes = self.limits.max_entity_expansion_bytes;
        // Zero-copy fast path when no entities or non-space whitespace appear in the attribute.
        if !text.contains('&') && !text.contains(['\t', '\r', '\n']) {
            return Ok(Cow::Borrowed(text));
        }

        let mut out = String::new();
        let mut expanded_entity_bytes = 0usize;
        let mut idx = 0;

        while idx < text.len() {
            if let Some(amp_rel) = text.get(idx..).and_then(|s| s.find('&')) {
                // Normalize literal whitespace only on the slice preceding '&'.
                let literal_end = idx.saturating_add(amp_rel);
                if let Some(prefix_slice) = text.get(idx..literal_end) {
                    Self::normalize_attr_whitespace(prefix_slice, &mut out)?;
                }

                // Extract the entity name/code between '&' and ';'.
                let entity_start = literal_end.saturating_add(1);
                let semi_rel = text
                    .get(entity_start..)
                    .and_then(|s| s.find(';'))
                    .ok_or_else(|| {
                        XmlError::new_static(
                            XmlErrorKind::Parse,
                            "Unterminated XML entity reference in attribute value",
                        )
                    })?;
                let entity_end = entity_start.saturating_add(semi_rel);

                let entity_str = text.get(entity_start..entity_end).ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Invalid entity slice")
                })?;
                // Character references are appended verbatim without attribute whitespace normalization (XML 1.0 §3.3.3).
                Self::push_decoded_entity(
                    entity_str,
                    &mut out,
                    &mut expanded_entity_bytes,
                    max_bytes,
                )?;

                idx = entity_end.saturating_add(1);
            } else {
                // Normalize any trailing literal segment after the final entity reference.
                if let Some(remaining) = text.get(idx..) {
                    Self::normalize_attr_whitespace(remaining, &mut out)?;
                }
                break;
            }
        }

        Ok(Cow::Owned(out))
    }

    /// Validates `xmlparser`'s `VersionNum` against XML 1.0 §2.8 (`'1.' [0-9]+`).
    #[inline]
    fn is_valid_xml_version_num(version: &str) -> bool {
        let Some(rest) = version.strip_prefix("1.") else {
            return false;
        };
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    }

    /// Checks whether a raw `xmlparser` `EncName` satisfies XML 1.0 §4.3.3.
    #[inline]
    fn is_valid_xml_enc_name(enc: &str) -> bool {
        let mut bytes = enc.bytes();
        let Some(first) = bytes.next() else {
            return false;
        };
        first.is_ascii_alphabetic()
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    }

    /// Resolves a raw element prefix and local name to an owned [`XmlQName`].
    ///
    /// Prefixed names look up the URI via [`resolve_prefix`](Self::resolve_prefix), falling back
    /// to using the prefix string itself as the namespace URI only when `strict_namespaces` is
    /// `false`. Unprefixed element names inherit the active default namespace from
    /// [`resolve_default_ns`](Self::resolve_default_ns).
    ///
    /// # Arguments
    ///
    /// * `prefix` - Optional lexical prefix (already stripped of empty strings).
    /// * `local` - Local name of the element.
    ///
    /// # Returns
    ///
    /// A resolved [`XmlQName`] carrying namespace URI, local name, and lexical prefix.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] if `prefix` is `Some` and undeclared while
    /// `self.limits.strict_namespaces` is `true`.
    ///
    /// # Normative References
    ///
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/) (Section 6.2, Namespace Defaulting)
    fn resolve_qname(&self, prefix: Option<&str>, local: &str) -> XmlResult<XmlQName> {
        if let Some(pref) = prefix {
            // Namespaces in XML 1.0 §3: `xmlns` may never be used as an element name prefix.
            if pref == "xmlns" {
                return Err(XmlError::new_static(
                    XmlErrorKind::NamespaceViolation,
                    "The prefix \"xmlns\" cannot be used as an element prefix",
                ));
            }
            // Resolve prefixed element name against active scope; error or fallback if undeclared.
            let uri = match self.resolve_prefix(pref) {
                Some(u) => u,
                None => {
                    if self.limits.strict_namespaces {
                        let msg =
                            alloc::format!("Undeclared XML namespace prefix reference: '{}'", pref);
                        return Err(XmlError::new(XmlErrorKind::Parse, &msg));
                    } else {
                        pref
                    }
                }
            };
            Ok(XmlQName::with_namespace(uri, local, Some(pref)))
        } else {
            // Unprefixed elements belong to the active default namespace, if any.
            let default_ns = self.resolve_default_ns();
            match default_ns {
                Some(ns) => Ok(XmlQName::with_namespace(ns, local, None)),
                None => Ok(XmlQName::local(local)),
            }
        }
    }

    /// Finalizes building a pending start element tag once `Token::ElementEnd` is reached.
    ///
    /// Pushes the element's [`NamespaceFrame`] onto `ns_stack` first so the element's own
    /// `xmlns` / `xmlns:prefix` declarations govern both the element name and all attributes on
    /// the tag. If any validation step fails (e.g., undeclared attribute prefix, attribute count
    /// limit, duplicate expanded attribute name, or OOM), the pushed frame is popped back off
    /// `ns_stack` before returning the error.
    ///
    /// # Arguments
    ///
    /// * `is_self_closing` - `true` for empty-element tags (`<tag/>`), which also synthesizes
    ///   a matching [`XmlEvent::EndElement`] without pushing onto `tag_stack`.
    ///
    /// # Returns
    ///
    /// `(start_event, optional_end_event)` where `optional_end_event` is `Some` iff
    /// `is_self_closing` is `true`.
    ///
    /// # Errors
    ///
    /// - [`XmlErrorKind::InternalInvariant`] if `pending_start` is `None`.
    /// - [`XmlErrorKind::LimitExceeded`] if attribute count exceeds `limits.max_attributes` or
    ///   allocation fails.
    /// - [`XmlErrorKind::Parse`] if a prefix is undeclared (in strict mode) or two attributes
    ///   resolve to the same `(namespace, local_name)` expanded name.
    ///
    /// # Normative References
    ///
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/) (Section 6.2 & Section 6.3, Uniqueness of Attributes)
    fn finalize_start_element(
        &mut self,
        is_self_closing: bool,
    ) -> XmlResult<(XmlEvent<'a>, Option<XmlEvent<'a>>)> {
        let state = self.pending_start.take().ok_or_else(|| {
            XmlError::new_static(XmlErrorKind::InternalInvariant, "No pending start element")
        })?;

        // Compute total attribute count (including `xmlns` declarations) BEFORE moving `state.frame`.
        let total_attrs = state
            .raw_attrs
            .len()
            .saturating_add(state.frame.bindings.len())
            .saturating_add(usize::from(state.has_default_ns));

        // Push namespace frame before resolving element/attribute QNames so local `xmlns` attrs apply.
        try_push(&mut self.ns_stack, state.frame)?;

        let post_push = || -> XmlResult<(XmlEvent<'a>, Option<XmlEvent<'a>>)> {
            let elem_qname = self.resolve_qname(state.raw_prefix, state.raw_local)?;
            let mut attributes = Vec::new();

            // Enforce configured per-element attribute count limit (including `xmlns` declarations).
            if !self.limits.check_attribute_count(total_attrs) {
                return Err(XmlError::new_static(
                    XmlErrorKind::LimitExceeded,
                    "Attribute count limit exceeded",
                )
                .with_location(state.location));
            }

            for (aprefix, alocal, aval, aloc) in state.raw_attrs {
                let aqname = if let Some(pref) = aprefix {
                    // Namespaces in XML 1.0 §3: `xmlns` is reserved for namespace declarations only.
                    if pref == "xmlns" {
                        return Err(XmlError::new_static(
                            XmlErrorKind::NamespaceViolation,
                            "The prefix \"xmlns\" cannot be used on a regular attribute",
                        )
                        .with_location(aloc));
                    }
                    // Prefixed attributes resolve via `resolve_prefix_cow`; unprefixed stay in no namespace.
                    let auri = match self.resolve_prefix_cow(pref) {
                        Some(u) => u,
                        None if !self.limits.strict_namespaces => Cow::Borrowed(pref),
                        None => {
                            return Err(XmlError::new_static(
                                XmlErrorKind::Parse,
                                "Undeclared XML attribute namespace prefix reference",
                            )
                            .with_location(aloc));
                        }
                    };
                    QNameRef::with_namespace_cow(auri, alocal, Some(pref))
                } else {
                    // Per Namespaces in XML 1.0 §6.2, default namespaces do not apply to attributes.
                    QNameRef::local(alocal)
                };

                // Reject duplicate expanded attribute names `(namespace, local_name)` per XML Namespaces §6.3.
                if attributes.iter().any(|a: &Attribute| {
                    a.name.namespace == aqname.namespace && a.name.local_name == aqname.local_name
                }) {
                    return Err(XmlError::new_static(
                        XmlErrorKind::Parse,
                        "Duplicate attribute declared on element",
                    )
                    .with_location(aloc));
                }

                try_push(
                    &mut attributes,
                    Attribute {
                        name: aqname,
                        value: aval,
                        location: aloc,
                    },
                )?;
            }

            // Self-closing tags synthesize an EndElement immediately; open tags push onto `tag_stack`.
            let end_event = if is_self_closing {
                Some(XmlEvent::EndElement {
                    name: elem_qname.clone(),
                    location: state.location,
                })
            } else {
                try_push(&mut self.tag_stack, elem_qname.clone())?;
                None
            };

            Ok((
                XmlEvent::StartElement {
                    name: elem_qname,
                    attributes,
                    location: state.location,
                },
                end_event,
            ))
        };

        let res = post_push();
        if res.is_err() {
            // Roll back the pushed namespace frame so failed tags never leak bindings.
            let _ = self.ns_stack.pop();
        }
        res
    }

    /// Reads and returns the next streaming [`XmlEvent`] from the XML input.
    ///
    /// Drains any buffered event in `pending_events` first (popping `ns_stack` when emitting a
    /// deferred synthetic self-closing [`XmlEvent::EndElement`]), then advances the underlying
    /// `xmlparser::Tokenizer` until a complete high-level event is ready or EOF is reached.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(event))` for the next XML declaration, element start/end, text, CDATA,
    ///   comment, or processing instruction event.
    /// - `Ok(None)` cleanly at EOF once all open elements have been closed.
    ///
    /// # Errors
    ///
    /// - [`XmlErrorKind::Parse`] on malformed XML tokens, unclosed start/end tags at EOF,
    ///   mismatched end-tag QNames, invalid/unterminated entity references, undeclared prefixes
    ///   (under strict namespaces), duplicate attributes, or oversized tag/attribute names.
    /// - [`XmlErrorKind::LimitExceeded`] if nesting depth or attribute count exceeds
    ///   [`XmlReaderLimits`], or on vector allocation failure.
    /// - [`XmlErrorKind::NamespaceViolation`] if `xmlns` is bound explicitly or a prefix is
    ///   bound to `http://www.w3.org/2000/xmlns/`.
    /// - [`XmlErrorKind::DisallowedDtd`] if a `<!DOCTYPE>` or `<!ENTITY>` declaration is encountered.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    /// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Security Considerations)
    pub fn next_event(&mut self) -> XmlResult<Option<XmlEvent<'a>>> {
        // Return any pushed-back or deferred synthetic event (e.g. `EndElement` for `<tag/>`).
        if let Some((ev, pop_ns)) = self.pending_events.pop() {
            if pop_ns {
                self.ns_stack.pop();
            }
            return Ok(Some(ev));
        }

        loop {
            // Pull next low-level token from `xmlparser`, enriching parse diagnostics with location.
            let next_token = match self.tokenizer.next() {
                Some(res) => res.map_err(|e| {
                    let raw = alloc::format!("{}", e);
                    // Add explicit context for common SAX/XML failure modes (`<` in attr, invalid QName).
                    let detail = if raw.contains("not '<'")
                        || (raw.contains("invalid attribute") && raw.contains("expected '\"'"))
                    {
                        alloc::format!(
                            "XML tokenization error: {} (Unexpected character '<' not allowed in attrib value)",
                            raw
                        )
                    } else if raw.contains("invalid name") {
                        alloc::format!(
                            "XML tokenization error: {} (Element or attribute do not match QName production: QName::=(NCName':')?NCName)",
                            raw
                        )
                    } else {
                        alloc::format!("XML tokenization error: {}", raw)
                    };
                    let byte_off = self.byte_offset_at(e.pos().row, e.pos().col);
                    XmlError::new(XmlErrorKind::Parse, &detail).with_location(
                        SourceLocation::at_offset(byte_off)
                            .with_line_col(e.pos().row as usize, e.pos().col as usize),
                    )
                })?,
                None => {
                    // Reject EOF if a start tag header or any open element remains unclosed.
                    if self.pending_start.is_some() {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "XML document ended inside unclosed start tag",
                        ));
                    }
                    if !self.tag_stack.is_empty() {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "XML document ended with unclosed tags",
                        ));
                    }
                    if !self.seen_root {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "XML document must contain a root element",
                        ));
                    }
                    return Ok(None);
                }
            };

            match next_token {
                Token::Declaration {
                    version,
                    encoding,
                    span,
                    ..
                } => {
                    let loc = SourceLocation::at_offset(span.start());
                    // XML 1.0 §2.8: XML declaration must appear at offset 0 (after optional BOM),
                    // before the root element, and at most once per document (`AUD-15`).
                    if self.seen_decl || span.start() != 0 || self.seen_root {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "XML declaration must appear only once at the start of the document",
                        )
                        .with_location(loc));
                    }
                    self.seen_decl = true;
                    let ver_str = version.as_str();
                    if !Self::is_valid_xml_version_num(ver_str) {
                        return Err(XmlError::new(
                            XmlErrorKind::Parse,
                            &alloc::format!("Invalid XML version number '{}'", ver_str),
                        )
                        .with_location(loc));
                    }
                    // Reject XML 1.1 declarations in this XML 1.0 parser (`AUD-M02`).
                    if ver_str != "1.0" {
                        return Err(XmlError::new(
                            XmlErrorKind::Parse,
                            &alloc::format!(
                                "Unsupported XML version '{}'; only XML 1.0 is supported",
                                ver_str
                            ),
                        )
                        .with_location(loc));
                    }
                    // XML 1.0 §4.3.3: an explicit `encoding` attribute must be a valid EncName.
                    let enc_str = match encoding {
                        Some(s) => {
                            let e = s.as_str();
                            if !Self::is_valid_xml_enc_name(e) {
                                return Err(XmlError::new(
                                    XmlErrorKind::Parse,
                                    &alloc::format!("Invalid XML encoding name '{}'", e),
                                )
                                .with_location(loc));
                            }
                            e
                        }
                        None => "UTF-8",
                    };
                    return Ok(Some(XmlEvent::StartDocument {
                        encoding: enc_str,
                        location: loc,
                    }));
                }
                Token::ElementStart {
                    prefix,
                    local,
                    span,
                } => {
                    let loc = SourceLocation::at_offset(span.start());
                    // Namespaces in XML 1.0 §4: reject leading-colon QNames (`<:foo/>`).
                    if prefix.as_str().is_empty() && span.as_str().starts_with("<:") {
                        return Err(XmlError::new_static(
                            XmlErrorKind::NamespaceViolation,
                            "Invalid leading colon in XML element QName",
                        )
                        .with_location(loc));
                    }
                    // XML 1.0 §2.1: a well-formed document contains exactly one root element.
                    if self.root_closed {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "XML document cannot contain multiple root elements",
                        )
                        .with_location(loc));
                    }
                    self.seen_root = true;

                    // Enforce `max_token_length` against the element's prefix and local name lengths.
                    let max_name_len = prefix.as_str().len().max(local.as_str().len());
                    if max_name_len > self.limits.max_token_length {
                        let msg = alloc::format!(
                            "XML parse error: length of entity {} exceeds maximum limit {}",
                            format_num_commas(max_name_len),
                            format_num_commas(self.limits.max_token_length)
                        );
                        return Err(
                            XmlError::new(XmlErrorKind::LimitExceeded, &msg).with_location(loc)
                        );
                    }

                    // Prospective depth includes this newly opened element before its frame is pushed.
                    let current_depth = self.ns_stack.len().saturating_add(1);

                    if !self.limits.check_depth(current_depth) {
                        return Err(XmlError::new_static(
                            XmlErrorKind::LimitExceeded,
                            "XML element nesting depth limit exceeded",
                        )
                        .with_location(loc));
                    }

                    // Buffer raw tag name and collect attributes/namespaces until `Token::ElementEnd`.
                    self.pending_start = Some(StartElementState {
                        raw_prefix: if prefix.as_str().is_empty() {
                            None
                        } else {
                            Some(prefix.as_str())
                        },
                        raw_local: local.as_str(),
                        raw_attrs: Vec::new(),
                        frame: NamespaceFrame::default(),
                        has_default_ns: false,
                        location: loc,
                    });
                }
                Token::Attribute {
                    prefix,
                    local,
                    value,
                    span,
                } => {
                    let loc = SourceLocation::at_offset(span.start());
                    // Namespaces in XML 1.0 §4: reject leading-colon attribute QNames (`:a="1"`).
                    if prefix.as_str().is_empty() && span.as_str().starts_with(':') {
                        return Err(XmlError::new_static(
                            XmlErrorKind::NamespaceViolation,
                            "Invalid leading colon in XML attribute QName",
                        )
                        .with_location(loc));
                    }

                    // Enforce `max_token_length` on attribute prefix and local name lengths.
                    let max_attr_len = prefix.as_str().len().max(local.as_str().len());
                    if max_attr_len > self.limits.max_token_length {
                        let msg = alloc::format!(
                            "XML parse error: length of entity {} exceeds maximum limit {}",
                            format_num_commas(max_attr_len),
                            format_num_commas(self.limits.max_token_length)
                        );
                        return Err(
                            XmlError::new(XmlErrorKind::LimitExceeded, &msg).with_location(loc)
                        );
                    }

                    // Validate literal XML 1.0 `Char` range before decoding entities.
                    Self::validate_literal_xml10_chars(value.as_str(), loc)?;

                    // Decode entities and normalize literal attribute whitespace per XML 1.0 §3.3.3.
                    let decoded = self.decode_attribute_value(value.as_str())?;

                    // Enforce `max_token_length` on decoded attribute values as well as names.
                    if decoded.len() > self.limits.max_token_length {
                        let msg = alloc::format!(
                            "XML parse error: length of attribute value {} exceeds maximum limit {}",
                            format_num_commas(decoded.len()),
                            format_num_commas(self.limits.max_token_length)
                        );
                        return Err(
                            XmlError::new(XmlErrorKind::LimitExceeded, &msg).with_location(loc)
                        );
                    }

                    let state = match self.pending_start.as_mut() {
                        Some(s) => s,
                        None => continue,
                    };

                    let p_str = prefix.as_str();
                    let l_str = local.as_str();

                    // Reserved namespace URI binding rules (Namespaces in XML 1.0 §3) apply ONLY
                    // to namespace declaration attributes (`xmlns` / `xmlns:*`), not regular
                    // attributes such as `<xs:import namespace="http://www.w3.org/XML/1998/namespace"/>`.
                    let is_ns_decl = (p_str.is_empty() && l_str == "xmlns") || p_str == "xmlns";
                    if is_ns_decl {
                        if (p_str == "xmlns" && l_str == "xmlns")
                            || decoded.as_ref() == "http://www.w3.org/2000/xmlns/"
                        {
                            return Err(XmlError::new_static(
                                XmlErrorKind::NamespaceViolation,
                                "Schema Definition Error: The prefix \"xmlns\" cannot be bound to any namespace explicitly; neither can the namespace for \"xmlns\" be bound to any prefix explicitly",
                            ).with_location(loc));
                        }
                        const XML_NS_URI: &str = "http://www.w3.org/XML/1998/namespace";
                        if p_str == "xmlns" && l_str == "xml" && decoded.as_ref() != XML_NS_URI {
                            return Err(XmlError::new_static(
                                XmlErrorKind::NamespaceViolation,
                                "The prefix \"xml\" must be bound to \"http://www.w3.org/XML/1998/namespace\"",
                            ).with_location(loc));
                        }
                        if decoded.as_ref() == XML_NS_URI && !(p_str == "xmlns" && l_str == "xml") {
                            return Err(XmlError::new_static(
                                XmlErrorKind::NamespaceViolation,
                                "The namespace \"http://www.w3.org/XML/1998/namespace\" may only be bound to the prefix \"xml\"",
                            ).with_location(loc));
                        }
                    }

                    // Enforce `max_attributes` across BOTH regular attributes and `xmlns`/`xmlns:*`
                    // declarations BEFORE duplicate-prefix scanning to prevent O(N^2) DoS (`AUD-03`).
                    let total_attrs = state
                        .raw_attrs
                        .len()
                        .saturating_add(state.frame.bindings.len())
                        .saturating_add(usize::from(state.has_default_ns));
                    if !self
                        .limits
                        .check_attribute_count(total_attrs.saturating_add(1))
                    {
                        return Err(XmlError::new_static(
                            XmlErrorKind::LimitExceeded,
                            "Attribute count limit exceeded",
                        )
                        .with_location(loc));
                    }

                    // Partition `xmlns="..."` / `xmlns:prefix="..."` declarations from regular attributes.
                    if p_str.is_empty() && l_str == "xmlns" {
                        if state.has_default_ns {
                            return Err(XmlError::new_static(
                                XmlErrorKind::Parse,
                                "Duplicate default namespace declaration 'xmlns' on element",
                            )
                            .with_location(loc));
                        }
                        state.has_default_ns = true;
                        state.frame.default_ns = Some(decoded);
                    } else if p_str == "xmlns" {
                        // Namespaces in XML 1.0 §2–§3: prefixed declarations may not be empty (`xmlns:p=""`).
                        if decoded.is_empty() {
                            return Err(XmlError::new_static(
                                XmlErrorKind::NamespaceViolation,
                                "Prefixed namespace declaration cannot have an empty URI in Namespaces in XML 1.0",
                            )
                            .with_location(loc));
                        }
                        // XML 1.0 §3.1 WFC: Unique Att Spec for `xmlns:prefix`.
                        if state.frame.bindings.iter().any(|(k, _)| *k == l_str) {
                            return Err(XmlError::new(
                                XmlErrorKind::Parse,
                                &alloc::format!(
                                    "Duplicate namespace declaration 'xmlns:{}' on element",
                                    l_str
                                ),
                            )
                            .with_location(loc));
                        }
                        try_push(&mut state.frame.bindings, (l_str, decoded))?;
                    } else {
                        let pref_opt = if p_str.is_empty() { None } else { Some(p_str) };
                        try_push(&mut state.raw_attrs, (pref_opt, l_str, decoded, loc))?;
                    }
                }
                Token::ElementEnd { end, span } => {
                    match end {
                        ElementEnd::Open => {
                            // Finish tag header, stay open
                            let (start_ev, _) = self.finalize_start_element(false)?;
                            return Ok(Some(start_ev));
                        }
                        ElementEnd::Empty => {
                            // Self-closing element `<foo/>`: return StartElement now and queue EndElement
                            // with `pop_ns = true` so `ns_stack` remains active while consumer inspects StartElement.
                            let (start_ev, end_ev_opt) = self.finalize_start_element(true)?;
                            if self.tag_stack.is_empty() {
                                self.root_closed = true;
                            }
                            if let Some(end_ev) = end_ev_opt {
                                try_push(&mut self.pending_events, (end_ev, true))?;
                            }
                            return Ok(Some(start_ev));
                        }
                        ElementEnd::Close(prefix, local) => {
                            let loc = SourceLocation::at_offset(span.start());
                            // Namespaces in XML 1.0 §4: reject leading-colon closing tag QNames (`</:foo>`).
                            if prefix.as_str().is_empty() && span.as_str().starts_with("</:") {
                                return Err(XmlError::new_static(
                                    XmlErrorKind::NamespaceViolation,
                                    "Invalid leading colon in XML end-tag QName",
                                )
                                .with_location(loc));
                            }
                            let p_opt = if prefix.as_str().is_empty() {
                                None
                            } else {
                                Some(prefix.as_str())
                            };

                            // Resolve closing tag QName under the element's own active scope before popping `ns_stack`.
                            let end_qname = self.resolve_qname(p_opt, local.as_str())?;
                            let expected = self.tag_stack.pop().ok_or_else(|| {
                                XmlError::new_static(
                                    XmlErrorKind::Parse,
                                    "Unexpected end element tag",
                                )
                                .with_location(loc)
                            })?;

                            // Verify both expanded QName and lexical prefix match per XML 1.0 §3.1 WFC: Element Type Match.
                            if expected != end_qname || expected.prefix != end_qname.prefix {
                                return Err(XmlError::new(
                                    XmlErrorKind::Parse,
                                    &alloc::format!(
                                        "Mismatched XML end tag (expected closing tag </{}>, found </{}>)",
                                        expected.prefixed_name(),
                                        end_qname.prefixed_name()
                                    ),
                                )
                                .with_location(loc));
                            }

                            // Pop the lexical namespace scope belonging to the closed element.
                            self.ns_stack.pop();
                            if self.tag_stack.is_empty() {
                                self.root_closed = true;
                            }

                            return Ok(Some(XmlEvent::EndElement {
                                name: end_qname,
                                location: loc,
                            }));
                        }
                    }
                }
                Token::Text { text } => {
                    let loc = SourceLocation::at_offset(text.start());
                    let raw = text.as_str();
                    // XML 1.0 §2.4: literal `]]>` is forbidden in character content.
                    if raw.contains("]]>") {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "Literal ']]>' sequence is forbidden in XML character data",
                        )
                        .with_location(loc));
                    }
                    // XML 1.0 §2.1: non-whitespace text is prohibited outside the root element.
                    if (!self.seen_root || self.root_closed)
                        && !raw
                            .bytes()
                            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                    {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "Non-whitespace text is not permitted outside the XML root element",
                        )
                        .with_location(loc));
                    }
                    Self::validate_literal_xml10_chars(raw, loc)?;
                    let decoded = self.decode_entities(raw)?;
                    return Ok(Some(XmlEvent::Text {
                        content: decoded,
                        location: loc,
                    }));
                }
                Token::Cdata { text, span } => {
                    let loc = SourceLocation::at_offset(span.start());
                    // XML 1.0 §2.7: CDATA sections are only valid inside element content.
                    if !self.seen_root || self.root_closed {
                        return Err(XmlError::new_static(
                            XmlErrorKind::Parse,
                            "CDATA section is not permitted outside the XML root element",
                        )
                        .with_location(loc));
                    }
                    let raw = text.as_str();
                    Self::validate_literal_xml10_chars(raw, loc)?;
                    // CDATA sections suppress entity decoding, but XML 1.0 §2.11 EOL normalization still applies.
                    let content = if !raw.contains('\r') {
                        Cow::Borrowed(raw)
                    } else {
                        let mut out = String::new();
                        Self::normalize_xml_eol(
                            raw,
                            &mut out,
                            self.limits.max_entity_expansion_bytes,
                        )?;
                        Cow::Owned(out)
                    };
                    return Ok(Some(XmlEvent::CData {
                        content,
                        location: loc,
                    }));
                }
                Token::Comment { text, span } => {
                    let loc = SourceLocation::at_offset(span.start());
                    let raw = text.as_str();
                    Self::validate_literal_xml10_chars(raw, loc)?;
                    // Normalize `\r\n` and `\r` to `\n` per XML 1.0 §2.11.
                    let content = if !raw.contains('\r') {
                        Cow::Borrowed(raw)
                    } else {
                        let mut out = String::new();
                        Self::normalize_xml_eol(
                            raw,
                            &mut out,
                            self.limits.max_entity_expansion_bytes,
                        )?;
                        Cow::Owned(out)
                    };
                    return Ok(Some(XmlEvent::Comment {
                        content,
                        location: loc,
                    }));
                }
                Token::ProcessingInstruction {
                    target,
                    content,
                    span,
                } => {
                    let loc = SourceLocation::at_offset(span.start());
                    let tgt = target.as_str();
                    // XML 1.0 §2.6 [17]: PITarget may not match `xml` case-insensitively.
                    if tgt.eq_ignore_ascii_case("xml") {
                        return Err(XmlError::new(
                            XmlErrorKind::Parse,
                            &alloc::format!("Reserved XML processing instruction target '{}'", tgt),
                        )
                        .with_location(loc));
                    }
                    // Namespaces in XML 1.0 §6: PITarget must not contain colons.
                    if tgt.contains(':') {
                        return Err(XmlError::new(
                            XmlErrorKind::NamespaceViolation,
                            &alloc::format!(
                                "Processing instruction target '{}' must not contain ':'",
                                tgt
                            ),
                        )
                        .with_location(loc));
                    }
                    // XML 1.0 §2.6 [16]: non-empty PI content must be separated from PITarget by whitespace.
                    let norm_content = if let Some(c) = content {
                        let after_prefix = span
                            .as_str()
                            .strip_prefix("<?")
                            .and_then(|s| s.strip_prefix(tgt));
                        if let Some(after_tgt) = after_prefix {
                            if !matches!(
                                after_tgt.as_bytes().first(),
                                Some(b' ' | b'\t' | b'\r' | b'\n')
                            ) {
                                return Err(XmlError::new_static(
                                    XmlErrorKind::Parse,
                                    "Processing instruction requires whitespace between target and data",
                                )
                                .with_location(loc));
                            }
                        }
                        let raw = c.as_str();
                        Self::validate_literal_xml10_chars(raw, loc)?;
                        if !raw.contains('\r') {
                            Some(Cow::Borrowed(raw))
                        } else {
                            let mut out = String::new();
                            Self::normalize_xml_eol(
                                raw,
                                &mut out,
                                self.limits.max_entity_expansion_bytes,
                            )?;
                            Some(Cow::Owned(out))
                        }
                    } else {
                        None
                    };
                    return Ok(Some(XmlEvent::ProcessingInstruction {
                        target: tgt,
                        content: norm_content,
                        location: loc,
                    }));
                }
                Token::DtdStart { span, .. }
                | Token::EmptyDtd { span, .. }
                | Token::EntityDeclaration { span, .. } => {
                    // Reject DOCTYPE / DTD entity declarations unconditionally for anti-XXE safety.
                    return Err(XmlError::new_static(
                        XmlErrorKind::DisallowedDtd,
                        "Schema Definition Error: org.xml.sax.SAXParseException: DOCTYPE is disallowed (DTD declarations (<!DOCTYPE) are prohibited for security (anti-XXE))",
                    )
                    .with_location(SourceLocation::at_offset(span.start())));
                }
                // Ignore remaining non-event tokens (such as DTD end/whitespace outside root).
                _ => {}
            }
        }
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
#[path = "reader_tests.rs"]
mod tests;
