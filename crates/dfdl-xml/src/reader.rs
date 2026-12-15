//! Panic-free, streaming XML tokenizer and namespace resolver powered by `xmlparser`.
//!
//! Implements XML 1.0 and Namespaces in XML 1.0 specs under `#![no_std]` + `alloc`.
//!
//! Normative reference: [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/), [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/).

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::str;

use xmlparser::{ElementEnd, Token, Tokenizer};

use crate::error::{SourceLocation, XmlError, XmlErrorKind, XmlResult};
use crate::event::{Attribute, QNameRef, XmlEvent, XmlQName};
use crate::limits::XmlReaderLimits;

#[inline]
fn get_checked<T>(slice: &[T], index: usize) -> XmlResult<&T> {
    slice.get(index).ok_or_else(|| {
        XmlError::new_static(XmlErrorKind::Parse, "Index out of bounds in safe slice lookup")
    })
}

#[inline]
fn try_push<T>(vec: &mut Vec<T>, item: T) -> XmlResult<()> {
    vec.try_reserve(1).map_err(|_| {
        XmlError::new_static(
            XmlErrorKind::LimitExceeded,
            "Allocation failure pushing element into vector",
        )
    })?;
    vec.push(item);
    Ok(())
}

/// Formats a `usize` with comma separators without intermediate heap allocations.
///
/// Implemented per RUST-XML-03 using checked and saturating arithmetic to eliminate
/// all arithmetic side-effects without requiring compiler lint suppressions.
fn format_num_commas(mut n: usize) -> String {
    if n == 0 {
        return String::from("0");
    }
    let mut digits = [0u8; 32];
    let mut count = 0;
    while n > 0 && count < digits.len() {
        let digit = (n.checked_rem(10).unwrap_or(0)) as u8;
        if let Some(slot) = digits.get_mut(count) {
            *slot = b'0'.saturating_add(digit);
        }
        n = n.checked_div(10).unwrap_or(0);
        count = count.saturating_add(1);
    }
    let commas = count.saturating_sub(1).checked_div(3).unwrap_or(0);
    let mut out = String::with_capacity(count.saturating_add(commas));
    let rem = count.checked_rem(3).unwrap_or(0);
    if let Some(slice) = digits.get(..count) {
        for (i, &d) in slice.iter().rev().enumerate() {
            let i_rem = i.checked_rem(3).unwrap_or(0);
            if i > 0 && (i_rem == rem || (rem == 0 && i_rem == 0)) {
                out.push(',');
            }
            out.push(d as char);
        }
    }
    out
}

/// Stack frame maintaining namespace prefix bindings for an element scope.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct NamespaceFrame<'a> {
    /// Default namespace URI declared in this scope (xmlns="...").
    default_ns: Option<Cow<'a, str>>,
    /// Prefixed namespace bindings declared in this scope (xmlns:prefix="...").
    bindings: Vec<(&'a str, Cow<'a, str>)>,
}

/// Pending start element building state during attribute tokenization.
#[derive(Debug)]
struct StartElementState<'a> {
    raw_prefix: Option<&'a str>,
    raw_local: &'a str,
    raw_attrs: Vec<(Option<&'a str>, &'a str, Cow<'a, str>, SourceLocation)>,
    frame: NamespaceFrame<'a>,
    location: SourceLocation,
}

/// Streaming panic-free XML reader backed by `xmlparser`.
#[derive(Debug)]
pub struct XmlReader<'a> {
    source: &'a str,
    tokenizer: Tokenizer<'a>,
    limits: XmlReaderLimits,
    ns_stack: Vec<NamespaceFrame<'a>>,
    initial_bindings: Vec<(&'a str, &'a str)>,
    tag_stack: Vec<XmlQName>,
    pending_start: Option<StartElementState<'a>>,
    pending_events: Vec<(XmlEvent<'a>, bool)>,
}

impl<'a> XmlReader<'a> {
    /// Constructs a new [`XmlReader`] with default limits.
    #[inline]
    #[must_use]
    pub fn new(input: &'a str) -> Self {
        Self::with_limits(input, XmlReaderLimits::default())
    }

    /// Constructs a new [`XmlReader`] with custom resource limits.
    #[inline]
    #[must_use]
    pub fn with_limits(mut input: &'a str, limits: XmlReaderLimits) -> Self {
        // Strip UTF-8 BOM if present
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
        }
    }

    /// Computes 1-based `(line, column)` at `byte_offset` in the XML source.
    ///
    /// When `byte_offset` points to `<` of a start tag (as produced by `xmlparser::Token::ElementStart`),
    /// reports the column immediately after `<` (matching SAX element-name start columns).
    #[must_use]
    pub fn line_col_at(&self, byte_offset: usize) -> (usize, usize) {
        let clamped = byte_offset.min(self.source.len());
        let mut prefix = self.source.get(..clamped).unwrap_or("");
        while !prefix.is_empty() && !self.source.is_char_boundary(prefix.len()) {
            prefix = self.source.get(..prefix.len().saturating_sub(1)).unwrap_or("");
        }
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
        if self.source.as_bytes().get(clamped) == Some(&b'<') {
            col = col.saturating_add(1);
        }
        (line, col)
    }

    /// Computes a best-effort UTF-8 byte offset from a 1-based `(row, col)` text position.
    fn byte_offset_at(&self, target_row: u32, target_col: u32) -> usize {
        let mut row: u32 = 1;
        let mut col: u32 = 1;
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
    pub fn add_namespace_binding(&mut self, prefix: &'a str, uri: &'a str) {
        self.initial_bindings.push((prefix, uri));
    }

    /// Sets whether namespace prefix resolution is permissive (fallback to prefix string if undeclared).
    pub fn set_permissive_namespaces(&mut self, permissive: bool) {
        self.limits.strict_namespaces = !permissive;
    }

    /// Pushes back an unconsumed [`XmlEvent`] to be returned by the next call to [`next_event`](Self::next_event).
    pub fn push_back(&mut self, event: XmlEvent<'a>) {
        self.pending_events.push((event, false));
    }

    /// Resolves namespace URI for a given prefix string in the active scope.
    #[inline]
    #[must_use]
    pub fn resolve_prefix(&self, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            return Some("http://www.w3.org/XML/1998/namespace");
        }
        if prefix == "xmlns" {
            return Some("http://www.w3.org/2000/xmlns/");
        }

        for frame in self.ns_stack.iter().rev() {
            for (p, uri) in &frame.bindings {
                if *p == prefix {
                    return Some(uri.as_ref());
                }
            }
        }
        for &(p, uri) in &self.initial_bindings {
            if p == prefix {
                return Some(uri);
            }
        }
        None
    }

    /// Resolves namespace URI as a [`Cow`] preserving entity-decoded URIs beyond `&self`.
    #[inline]
    fn resolve_prefix_cow(&self, prefix: &str) -> Option<Cow<'a, str>> {
        if prefix == "xml" {
            return Some(Cow::Borrowed("http://www.w3.org/XML/1998/namespace"));
        }
        if prefix == "xmlns" {
            return Some(Cow::Borrowed("http://www.w3.org/2000/xmlns/"));
        }

        for frame in self.ns_stack.iter().rev() {
            for (p, uri) in &frame.bindings {
                if *p == prefix {
                    return Some(uri.clone());
                }
            }
        }
        for &(p, uri) in &self.initial_bindings {
            if p == prefix {
                return Some(Cow::Borrowed(uri));
            }
        }
        None
    }

    /// Resolves default namespace URI in active scope.
    #[inline]
    #[must_use]
    pub fn resolve_default_ns(&self) -> Option<&str> {
        for frame in self.ns_stack.iter().rev() {
            if let Some(ref uri) = frame.default_ns {
                return if uri.is_empty() {
                    None
                } else {
                    Some(uri.as_ref())
                };
            }
        }
        None
    }

    /// Returns all prefixes currently mapped to the given namespace URI.
    #[must_use]
    pub fn find_prefixes_for_uri(&self, uri: &str) -> Vec<String> {
        let mut res = Vec::new();
        for frame in &self.ns_stack {
            for (p, u) in &frame.bindings {
                if u.as_ref() == uri && !res.iter().any(|existing: &String| existing == *p) {
                    res.push(alloc::string::ToString::to_string(*p));
                }
            }
            if let Some(ref def_uri) = frame.default_ns {
                if def_uri.as_ref() == uri && !res.iter().any(|p| p.is_empty()) {
                    res.push(String::new());
                }
            }
        }
        for &(p, u) in &self.initial_bindings {
            if u == uri && !res.iter().any(|existing: &String| existing == p) {
                res.push(alloc::string::ToString::to_string(p));
            }
        }
        res
    }

    /// Returns all prefix-to-URI bindings currently in active scope as owned strings.
    #[must_use]
    pub fn in_scope_namespace_bindings(&self) -> Vec<(String, String)> {
        let mut res = Vec::new();
        if let Some(def_ns) = self.resolve_default_ns() {
            res.push((String::new(), alloc::string::ToString::to_string(def_ns)));
        }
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
        for &(p, u) in &self.initial_bindings {
            if !res.iter().any(|(existing_p, _)| existing_p == p) {
                res.push((alloc::string::ToString::to_string(p), alloc::string::ToString::to_string(u)));
            }
        }
        res
    }

    /// Returns all prefix-to-URI bindings currently in active scope without heap allocation.
    #[must_use]
    pub fn in_scope_namespace_bindings_ref(&self) -> Vec<(&'a str, &str)> {
        let mut res = Vec::new();
        if let Some(def_ns) = self.resolve_default_ns() {
            res.push(("", def_ns));
        }
        for frame in self.ns_stack.iter().rev() {
            for (p, u) in &frame.bindings {
                if !res.iter().any(|(existing_p, _)| *existing_p == *p) {
                    res.push((*p, u.as_ref()));
                }
            }
        }
        for &(p, u) in &self.initial_bindings {
            if !res.iter().any(|(existing_p, _)| *existing_p == p) {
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
    #[must_use]
    pub fn current_element_namespace_bindings(&self) -> Vec<(String, String)> {
        let mut res = Vec::new();
        if let Some(frame) = self.ns_stack.last() {
            if let Some(ref def_uri) = frame.default_ns {
                let _ = try_push(
                    &mut res,
                    (String::new(), alloc::string::ToString::to_string(def_uri.as_ref())),
                );
            }
            for (p, u) in &frame.bindings {
                let _ = try_push(
                    &mut res,
                    (
                        alloc::string::ToString::to_string(*p),
                        alloc::string::ToString::to_string(u.as_ref()),
                    ),
                );
            }
        }
        res
    }

    /// Returns `true` if `cp` is a valid XML 1.0 §2.2 character code point.
    #[inline]
    const fn is_valid_xml10_char(cp: u32) -> bool {
        matches!(
            cp,
            0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
        )
    }

    /// Parses a numeric character reference (`#N` or `#xH`) strictly per XML 1.0 §2.2 / §4.1.
    fn parse_char_ref(code_str: &str) -> XmlResult<char> {
        let ch_code = if let Some(hex) = code_str.strip_prefix('x') {
            if hex.is_empty() {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Invalid hex entity code",
                ));
            }
            u32::from_str_radix(hex, 16)
                .map_err(|_| XmlError::new_static(XmlErrorKind::Parse, "Invalid hex entity code"))?
        } else {
            code_str.parse::<u32>().map_err(|_| {
                XmlError::new_static(XmlErrorKind::Parse, "Invalid decimal entity code")
            })?
        };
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

    /// Normalizes literal XML 1.0 §2.11 line endings (`\r\n` and `\r` -> `\n`) into `out`.
    fn normalize_xml_eol(slice: &str, out: &mut String) {
        let mut chars = slice.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\r' {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            } else {
                out.push(ch);
            }
        }
    }

    /// Normalizes literal XML 1.0 §3.3.3 attribute whitespace (`\r\n`, `\r`, `\n`, `\t` -> `' '`) into `out`.
    fn normalize_attr_whitespace(slice: &str, out: &mut String) {
        let mut chars = slice.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        let _ = chars.next();
                    }
                    out.push(' ');
                }
                '\t' | '\n' => out.push(' '),
                other => out.push(other),
            }
        }
    }

    /// Decodes one XML entity reference (`amp`, `lt`, `gt`, `quot`, `apos`, `#...`) into `out`.
    fn push_decoded_entity(entity_str: &str, out: &mut String) -> XmlResult<()> {
        match entity_str {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity_str.starts_with('#') => {
                let code_str = entity_str.get(1..).unwrap_or("");
                out.push(Self::parse_char_ref(code_str)?);
            }
            _ => {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Unsupported or custom DTD entity reference prohibited",
                ));
            }
        }
        Ok(())
    }

    /// Decodes XML entities and normalizes literal EOLs in character content.
    fn decode_entities(&self, text: &'a str) -> XmlResult<Cow<'a, str>> {
        if !text.contains('&') && !text.contains('\r') {
            return Ok(Cow::Borrowed(text));
        }

        let mut out = String::new();
        let bytes = text.as_bytes();
        let mut idx = 0;

        while idx < bytes.len() {
            let b = *get_checked(bytes, idx)?;
            if b == b'&' {
                let remaining = bytes.get(idx..).unwrap_or_default();

                let semi_pos = remaining.iter().position(|&c| c == b';').ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Unterminated entity reference")
                })?;

                let entity_end = idx.saturating_add(semi_pos);
                let entity_start = idx.saturating_add(1);

                let entity_str = text.get(entity_start..entity_end).ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Invalid entity slice")
                })?;
                Self::push_decoded_entity(entity_str, &mut out)?;

                idx = entity_end.saturating_add(1);
            } else {
                // Copy/normalize the UTF-8 chunk up to the next '&' to avoid splitting multi-byte chars.
                let rest = text.get(idx..).unwrap_or_default();
                let next_amp = rest.find('&').unwrap_or(rest.len());
                let chunk_end = idx.saturating_add(next_amp);
                if let Some(chunk) = text.get(idx..chunk_end) {
                    Self::normalize_xml_eol(chunk, &mut out);
                }
                idx = chunk_end;
            }
        }

        Ok(Cow::Owned(out))
    }

    /// Decodes character and predefined entity references in an attribute value and
    /// normalizes literal whitespace characters (#x9, #xA, #xD, #xD#xA) to space (#x20)
    /// in accordance with W3C XML 1.0 §3.3.3.
    fn decode_attribute_value(&self, text: &'a str) -> XmlResult<Cow<'a, str>> {
        if !text.contains('&') && !text.contains(['\t', '\r', '\n']) {
            return Ok(Cow::Borrowed(text));
        }

        let mut out = String::new();
        let mut idx = 0;

        while idx < text.len() {
            if let Some(amp_rel) = text.get(idx..).and_then(|s| s.find('&')) {
                let literal_end = idx.saturating_add(amp_rel);
                if let Some(prefix_slice) = text.get(idx..literal_end) {
                    Self::normalize_attr_whitespace(prefix_slice, &mut out);
                }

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
                Self::push_decoded_entity(entity_str, &mut out)?;

                idx = entity_end.saturating_add(1);
            } else {
                if let Some(remaining) = text.get(idx..) {
                    Self::normalize_attr_whitespace(remaining, &mut out);
                }
                break;
            }
        }

        Ok(Cow::Owned(out))
    }

    /// Resolves raw prefix and local name to an [`XmlQName`].
    fn resolve_qname(&self, prefix: Option<&str>, local: &str) -> XmlResult<XmlQName> {
        if let Some(pref) = prefix {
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
            let default_ns = self.resolve_default_ns();
            match default_ns {
                Some(ns) => Ok(XmlQName::with_namespace(ns, local, None)),
                None => Ok(XmlQName::local(local)),
            }
        }
    }

    /// Finalizes building pending start element tag.
    fn finalize_start_element(
        &mut self,
        is_self_closing: bool,
    ) -> XmlResult<(XmlEvent<'a>, Option<XmlEvent<'a>>)> {
        let state = self.pending_start.take().ok_or_else(|| {
            XmlError::new_static(XmlErrorKind::InternalInvariant, "No pending start element")
        })?;

        try_push(&mut self.ns_stack, state.frame)?;

        let post_push = || -> XmlResult<(XmlEvent<'a>, Option<XmlEvent<'a>>)> {
            let elem_qname = self.resolve_qname(state.raw_prefix, state.raw_local)?;
            let mut attributes = Vec::new();

            if !self.limits.check_attribute_count(state.raw_attrs.len()) {
                return Err(XmlError::new_static(
                    XmlErrorKind::LimitExceeded,
                    "Attribute count limit exceeded",
                )
                .with_location(state.location));
            }

            for (aprefix, alocal, aval, aloc) in state.raw_attrs {
                let aqname = if let Some(pref) = aprefix {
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
                    QNameRef::local(alocal)
                };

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

    /// Reads next streaming XML event.
    pub fn next_event(&mut self) -> XmlResult<Option<XmlEvent<'a>>> {
        if let Some((ev, pop_ns)) = self.pending_events.pop() {
            if pop_ns {
                self.ns_stack.pop();
            }
            return Ok(Some(ev));
        }

        loop {
            let next_token = match self.tokenizer.next() {
                Some(res) => res.map_err(|e| {
                    let raw = alloc::format!("{}", e);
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
                    return Ok(None);
                }
            };

            match next_token {
                Token::Declaration { encoding, span, .. } => {
                    let loc = SourceLocation::at_offset(span.start());
                    let enc_str = encoding.map(|s| s.as_str()).unwrap_or("UTF-8");
                    return Ok(Some(XmlEvent::StartDocument {
                        encoding: if enc_str.is_empty() { "UTF-8" } else { enc_str },
                        location: loc,
                    }));
                }
                Token::ElementStart {
                    prefix,
                    local,
                    span,
                } => {
                    let loc = SourceLocation::at_offset(span.start());

                    let max_name_len = prefix.as_str().len().max(local.as_str().len());
                    if max_name_len > self.limits.max_token_length {
                        let msg = alloc::format!(
                            "XML parse error: length of entity {} exceeds maximum limit {}",
                            format_num_commas(max_name_len),
                            format_num_commas(self.limits.max_token_length)
                        );
                        return Err(XmlError::new(XmlErrorKind::Parse, &msg).with_location(loc));
                    }

                    let current_depth = self.ns_stack.len().saturating_add(1);

                    if !self.limits.check_depth(current_depth) {
                        return Err(XmlError::new_static(
                            XmlErrorKind::LimitExceeded,
                            "XML element nesting depth limit exceeded",
                        )
                        .with_location(loc));
                    }

                    self.pending_start = Some(StartElementState {
                        raw_prefix: if prefix.as_str().is_empty() {
                            None
                        } else {
                            Some(prefix.as_str())
                        },
                        raw_local: local.as_str(),
                        raw_attrs: Vec::new(),
                        frame: NamespaceFrame::default(),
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

                    let max_attr_len = prefix.as_str().len().max(local.as_str().len());
                    if max_attr_len > self.limits.max_token_length {
                        let msg = alloc::format!(
                            "XML parse error: length of entity {} exceeds maximum limit {}",
                            format_num_commas(max_attr_len),
                            format_num_commas(self.limits.max_token_length)
                        );
                        return Err(XmlError::new(XmlErrorKind::Parse, &msg).with_location(loc));
                    }

                    let decoded = self.decode_attribute_value(value.as_str())?;

                    let state = match self.pending_start.as_mut() {
                        Some(s) => s,
                        None => continue,
                    };

                    let p_str = prefix.as_str();
                    let l_str = local.as_str();

                    if (p_str == "xmlns" && l_str == "xmlns")
                        || decoded.as_ref() == "http://www.w3.org/2000/xmlns/"
                    {
                        return Err(XmlError::new_static(
                            XmlErrorKind::NamespaceViolation,
                            "Schema Definition Error: The prefix \"xmlns\" cannot be bound to any namespace explicitly; neither can the namespace for \"xmlns\" be bound to any prefix explicitly",
                        ).with_location(loc));
                    }

                    if p_str.is_empty() && l_str == "xmlns" {
                        state.frame.default_ns = Some(decoded);
                    } else if p_str == "xmlns" {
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
                            // Self-closing element `<foo/>`
                            let (start_ev, end_ev_opt) = self.finalize_start_element(true)?;
                            if let Some(end_ev) = end_ev_opt {
                                try_push(&mut self.pending_events, (end_ev, true))?;
                            }
                            return Ok(Some(start_ev));
                        }
                        ElementEnd::Close(prefix, local) => {
                            let loc = SourceLocation::at_offset(span.start());
                            let p_opt = if prefix.as_str().is_empty() {
                                None
                            } else {
                                Some(prefix.as_str())
                            };

                            let end_qname = self.resolve_qname(p_opt, local.as_str())?;
                            let expected = self.tag_stack.pop().ok_or_else(|| {
                                XmlError::new_static(
                                    XmlErrorKind::Parse,
                                    "Unexpected end element tag",
                                )
                                .with_location(loc)
                            })?;

                            if expected != end_qname {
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

                            self.ns_stack.pop();

                            return Ok(Some(XmlEvent::EndElement {
                                name: end_qname,
                                location: loc,
                            }));
                        }
                    }
                }
                Token::Text { text } => {
                    let loc = SourceLocation::at_offset(text.start());
                    let decoded = self.decode_entities(text.as_str())?;
                    return Ok(Some(XmlEvent::Text {
                        content: decoded,
                        location: loc,
                    }));
                }
                Token::Cdata { text, span } => {
                    let loc = SourceLocation::at_offset(span.start());
                    let raw = text.as_str();
                    let content = if !raw.contains('\r') {
                        Cow::Borrowed(raw)
                    } else {
                        let mut out = String::with_capacity(raw.len());
                        Self::normalize_xml_eol(raw, &mut out);
                        Cow::Owned(out)
                    };
                    return Ok(Some(XmlEvent::CData { content, location: loc }));
                }
                Token::Comment { text, span } => {
                    let loc = SourceLocation::at_offset(span.start());
                    return Ok(Some(XmlEvent::Comment {
                        content: text.as_str(),
                        location: loc,
                    }));
                }
                Token::ProcessingInstruction {
                    target,
                    content,
                    span,
                } => {
                    let loc = SourceLocation::at_offset(span.start());
                    return Ok(Some(XmlEvent::ProcessingInstruction {
                        target: target.as_str(),
                        content: content.map(|c| c.as_str()),
                        location: loc,
                    }));
                }
                Token::DtdStart { span, .. } | Token::EntityDeclaration { span, .. } => {
                    return Err(XmlError::new_static(
                        XmlErrorKind::DisallowedDtd,
                        "Schema Definition Error: org.xml.sax.SAXParseException: DOCTYPE is disallowed (DTD declarations (<!DOCTYPE) are prohibited for security (anti-XXE))",
                    )
                    .with_location(SourceLocation::at_offset(span.start())));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
#[path = "reader_tests.rs"]
mod tests;
