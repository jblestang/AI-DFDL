//! Well-formed XML string validation for `stringAsXml`.
//!
//! # Purpose
//! Validates string payloads parsed for DFDL simple elements carrying the
//! Daffodil extension `dfdlx:runtimeProperties="stringAsXml=true"`, ensuring
//! the decoded text is well-formed XML before it is stored in the DFDL Infoset.
//!
//! # Architecture Role
//! Invoked from `parse_simple_value_with_resolved_plan` in
//! `crates/dfdl-core/src/kernel/parser/element/checks/mod.rs` immediately after
//! a string simple element's value is decoded from the input bitstream.
//!
//! # Key Invariants
//! - Validation runs in a single streaming pass over `xmlparser::Tokenizer`,
//!   maintaining only a `Vec<String>` stack of open element local names rather
//!   than allocating a DOM tree.
//! - Every opening tag (`ElementStart`) must be balanced by either a
//!   self-closing terminator (`/>`) or a closing tag (`</...>`) with a matching
//!   local name, and no unclosed tags may remain at end-of-input.
//! - At least one XML element must be present (`element_count > 0`); empty or
//!   character-data-only strings are rejected per XML 1.0 document rules.
//! - Attribute values and character data may only reference the five XML 1.0
//!   predefined entities (`amp`, `lt`, `gt`, `quot`, `apos`) or `#`-prefixed
//!   numeric character references; external/DTD entities are not supported.
//!
//! # Normative References
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/)

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLResult};

/// Validates that a string is well-formed XML for `dfdlx:runtimeProperties="stringAsXml=true"`.
///
/// Streams XML tokens from `s` with `xmlparser::Tokenizer`, tracks open element
/// local names on a stack to verify tag nesting, enforces the presence of at
/// least one element, and checks all `&...;` entity references inside
/// attribute values and text nodes via `check_xml_entities`.
///
/// # Arguments
/// - `s`: Decoded UTF-8 string content of a DFDL simple element configured
///   with `stringAsXml=true`.
///
/// # Returns
/// `Ok(())` when `s` is lexically valid XML containing at least one element,
/// properly nested opening and closing tags (matched by local name), and only
/// predefined or numeric character entity references.
///
/// # Errors
/// Returns `DFDLError` with `DFDLErrorKind::Parse` when:
/// - `xmlparser::Tokenizer` reports a lexical/syntax error (formatting
///   unexpected-character stream errors distinctly from structural errors).
/// - An attribute value or text node contains an unterminated or undeclared
///   entity reference.
/// - A closing tag mismatches the current top of the open-tag stack or occurs
///   with an empty stack.
/// - Input ends with unclosed tags remaining on the stack or with zero elements.
///
/// # Normative References
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/)
pub(in crate::element) fn validate_string_as_xml(s: &str) -> DFDLResult<()> {
    // Stack of currently open element local names used to verify LIFO tag nesting.
    let mut tag_stack: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    // Total number of opening element tags seen; XML requires at least one root element.
    let mut element_count: usize = 0;
    // Streaming XML 1.0 tokenizer operating directly on `&str` without building a DOM.
    let tokenizer = xmlparser::Tokenizer::from(s);
    for token_res in tokenizer {
        let token = token_res.map_err(|e| {
            // Distinguish character-level stream failures from higher-level XML syntax
            // errors so parse diagnostics align with Daffodil's error message style.
            let is_unexpected_char = match &e {
                xmlparser::Error::InvalidAttribute(..) => true,
                xmlparser::Error::InvalidDeclaration(cause, _)
                | xmlparser::Error::InvalidComment(cause, _)
                | xmlparser::Error::InvalidPI(cause, _)
                | xmlparser::Error::InvalidDoctype(cause, _)
                | xmlparser::Error::InvalidEntity(cause, _)
                | xmlparser::Error::InvalidElement(cause, _)
                | xmlparser::Error::InvalidCdata(cause, _)
                | xmlparser::Error::InvalidCharData(cause, _) => matches!(
                    cause,
                    xmlparser::StreamError::InvalidChar(..)
                        | xmlparser::StreamError::InvalidCharMultiple(..)
                        | xmlparser::StreamError::InvalidString(..)
                ),
                // UnknownToken is reported as a general XML parsing error.
                xmlparser::Error::UnknownToken(_) => false,
            };
            let msg = if is_unexpected_char {
                alloc::format!(
                    "Parse Error: XML parsing error: Unexpected character: {}",
                    e
                )
            } else {
                alloc::format!("Parse Error: XML parsing error: {}", e)
            };
            DFDLError::parse(dfdl_core::ParseKind::General, &msg)
        })?;
        match token {
            // Record each opening tag's local name; `ElementEnd` determines whether
            // the tag stays open (`>`) or closes immediately (`/>`).
            xmlparser::Token::ElementStart { local, .. } => {
                // Saturate on overflow rather than wrapping on pathological inputs.
                element_count = element_count.saturating_add(1);
                tag_stack.push(alloc::string::String::from(local.as_str()));
            }
            // `xmlparser` does not reject undeclared named entities inside attribute
            // values, so scan the raw attribute value text explicitly.
            xmlparser::Token::Attribute { value, .. } => {
                check_xml_entities(value.as_str())?;
            }
            // Scan character data between tags for undeclared or unterminated `&...;` entities.
            xmlparser::Token::Text { text } => {
                check_xml_entities(text.as_str())?;
            }
            // Handle the three possible element terminators emitted by `xmlparser`.
            xmlparser::Token::ElementEnd { end, .. } => match end {
                // Normal start-tag close (`>`): leave the element on `tag_stack`.
                xmlparser::ElementEnd::Open => {}
                // Self-closing empty element (`/>`): immediately pop the element pushed
                // by the preceding `Token::ElementStart`.
                xmlparser::ElementEnd::Empty => {
                    tag_stack.pop();
                }
                // Explicit end tag (`</...>`): verify it matches the innermost open tag.
                xmlparser::ElementEnd::Close(_, local) => {
                    if let Some(top) = tag_stack.pop() {
                        if top != local.as_str() {
                            return Err(DFDLError::parse(dfdl_core::ParseKind::General,
                                &alloc::format!(
                                    "Parse Error: Mismatched closing tag: expected <{}>, found </{}>",
                                    top,
                                    local.as_str()
                                ),
                            ));
                        }
                    } else {
                        // Closing tag encountered when no elements are currently open.
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::General,
                            &alloc::format!(
                                "Parse Error: Unexpected closing tag </{}>",
                                local.as_str()
                            ),
                        ));
                    }
                }
            },
            // Declarations, comments, processing instructions, CDATA, and doctypes
            // require no stack updates beyond `xmlparser`'s lexical checks.
            _ => {}
        }
    }
    // Reject inputs where an opening tag was never closed before EOF.
    if !tag_stack.is_empty() {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::General,
            "Parse Error: XML document ended with unclosed tags",
        ));
    }
    // XML 1.0 requires at least one element; reject empty, whitespace-only, or prolog-only text.
    if element_count == 0 {
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::General,
            "Parse Error: XML document must contain at least one element",
        ));
    }
    Ok(())
}

/// Validates general entity references within an XML text or attribute slice.
///
/// Scans `text` for every `'&'` and checks that it is terminated by `';'` and
/// resolves to either one of the five XML 1.0 predefined named entities
/// (`amp`, `lt`, `gt`, `quot`, `apos`) or a `#`-prefixed numeric character
/// reference (such as `&#10;` or `&#x0A;`).
///
/// # Arguments
/// - `text`: Raw unescaped slice from an `xmlparser::Token::Attribute` value
///   or `xmlparser::Token::Text` node.
///
/// # Returns
/// `Ok(())` when `text` contains no `'&'` characters or every entity reference
/// is properly terminated and allowed.
///
/// # Errors
/// Returns `DFDLError` with `DFDLErrorKind::Parse` if an `'&'` has no matching
/// `';'` in the remainder of `text` (unterminated entity reference) or if the
/// delimited entity name is not a predefined entity or numeric reference
/// (undeclared general entity).
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn check_xml_entities(text: &str) -> DFDLResult<()> {
    // Remaining unscanned tail of `text`, advanced past each validated entity reference.
    let mut rest = text;
    while let Some(amp_pos) = rest.find('&') {
        // Slice immediately after `'&'`; `saturating_add(1)` is always a valid UTF-8
        // boundary because `'&'` is a 1-byte ASCII character.
        if let Some(after_amp) = rest.get(amp_pos.saturating_add(1)..) {
            if let Some(semi_pos) = after_amp.find(';') {
                if let Some(ent) = after_amp.get(..semi_pos) {
                    // Only the 5 XML 1.0 predefined entities and numeric character references
                    // (`#...`) are permitted without external DTD entity declarations.
                    if ent != "amp"
                        && ent != "lt"
                        && ent != "gt"
                        && ent != "quot"
                        && ent != "apos"
                        && !ent.starts_with('#')
                    {
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::General,
                            &alloc::format!("Parse Error: Undeclared general entity \"{}\"", ent),
                        ));
                    }
                }
                // Advance past `';'` (1-byte ASCII) to inspect any remaining entities in `text`.
                rest = after_amp.get(semi_pos.saturating_add(1)..).unwrap_or("");
            } else {
                // `'&'` lacks a closing `';'` within this attribute value or text node.
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::General,
                    "Parse Error: Unterminated entity reference",
                ));
            }
        } else {
            // Defensive exit if slicing past `'&'` ever returns `None`.
            break;
        }
    }
    Ok(())
}
