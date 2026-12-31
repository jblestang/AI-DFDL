//! Streaming pull-event decoding (`resolve_qname`, `finalize_start_element`, `next_event`).

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use xmlparser::{ElementEnd, Token};

use super::{format_num_commas, try_push, NamespaceFrame, StartElementState, XmlReader};
use crate::error::{SourceLocation, XmlError, XmlErrorKind, XmlResult};
use crate::event::{Attribute, QNameRef, XmlEvent, XmlQName};

impl<'a> XmlReader<'a> {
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
    pub(super) fn finalize_start_element(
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
                } => return self.handle_declaration_token(version, encoding, span),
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
                } => self.handle_attribute_token(prefix, local, value, span)?,
                Token::ElementEnd { end, span } => {
                    return self.handle_element_end_token(end, span);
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
                } => return self.handle_pi_token(target, content, span),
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

    /// Handles an XML declaration token (`<?xml ...?>`).
    fn handle_declaration_token(
        &mut self,
        version: xmlparser::StrSpan<'a>,
        encoding: Option<xmlparser::StrSpan<'a>>,
        span: xmlparser::StrSpan<'a>,
    ) -> XmlResult<Option<XmlEvent<'a>>> {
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
        Ok(Some(XmlEvent::StartDocument {
            encoding: enc_str,
            location: loc,
        }))
    }

    /// Handles an attribute token attached to the currently open start element.
    fn handle_attribute_token(
        &mut self,
        prefix: xmlparser::StrSpan<'a>,
        local: xmlparser::StrSpan<'a>,
        value: xmlparser::StrSpan<'a>,
        span: xmlparser::StrSpan<'a>,
    ) -> XmlResult<()> {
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
            None => return Ok(()),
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
        Ok(())
    }

    /// Handles an element-end token (`>`, `/>`, or `</tag>`).
    fn handle_element_end_token(
        &mut self,
        end: ElementEnd<'a>,
        span: xmlparser::StrSpan<'a>,
    ) -> XmlResult<Option<XmlEvent<'a>>> {
        match end {
            ElementEnd::Open => {
                // Finish tag header, stay open
                let (start_ev, _) = self.finalize_start_element(false)?;
                Ok(Some(start_ev))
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
                Ok(Some(start_ev))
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

                Ok(Some(XmlEvent::EndElement {
                    name: end_qname,
                    location: loc,
                }))
            }
        }
    }

    /// Handles a processing-instruction token (`<?target data?>`).
    fn handle_pi_token(
        &mut self,
        target: xmlparser::StrSpan<'a>,
        content: Option<xmlparser::StrSpan<'a>>,
        span: xmlparser::StrSpan<'a>,
    ) -> XmlResult<Option<XmlEvent<'a>>> {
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
        Ok(Some(XmlEvent::ProcessingInstruction {
            target: tgt,
            content: norm_content,
            location: loc,
        }))
    }
}
