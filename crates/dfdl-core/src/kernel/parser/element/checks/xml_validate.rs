//! Well-formed XML string validation for `stringAsXml`.
//!
//! Normative reference: [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/), [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/).

extern crate alloc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Validates that a string is well-formed XML for `dfdlx:runtimeProperties="stringAsXml=true"`.
pub(in crate::kernel::parser::element) fn validate_string_as_xml(s: &str) -> DFDLResult<()> {
    let mut tag_stack: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    let mut element_count: usize = 0;
    let tokenizer = xmlparser::Tokenizer::from(s);
    for token_res in tokenizer {
        let token = token_res.map_err(|e| {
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
                xmlparser::Error::UnknownToken(_) => false,
            };
            let msg = if is_unexpected_char {
                alloc::format!("Parse Error: XML parsing error: Unexpected character: {}", e)
            } else {
                alloc::format!("Parse Error: XML parsing error: {}", e)
            };
            DFDLError::new(DFDLErrorKind::Parse, &msg)
        })?;
        match token {
            xmlparser::Token::ElementStart { local, .. } => {
                element_count = element_count.saturating_add(1);
                tag_stack.push(alloc::string::String::from(local.as_str()));
            }
            xmlparser::Token::Attribute { value, .. } => {
                check_xml_entities(value.as_str())?;
            }
            xmlparser::Token::Text { text } => {
                check_xml_entities(text.as_str())?;
            }
            xmlparser::Token::ElementEnd { end, .. } => match end {
                xmlparser::ElementEnd::Open => {}
                xmlparser::ElementEnd::Empty => {
                    tag_stack.pop();
                }
                xmlparser::ElementEnd::Close(_, local) => {
                    if let Some(top) = tag_stack.pop() {
                        if top != local.as_str() {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Mismatched closing tag: expected <{}>, found </{}>",
                                    top,
                                    local.as_str()
                                ),
                            ));
                        }
                    } else {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Unexpected closing tag </{}>",
                                local.as_str()
                            ),
                        ));
                    }
                }
            },
            _ => {}
        }
    }
    if !tag_stack.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: XML document ended with unclosed tags",
        ));
    }
    if element_count == 0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            "Parse Error: XML document must contain at least one element",
        ));
    }
    Ok(())
}

fn check_xml_entities(text: &str) -> DFDLResult<()> {
    let mut rest = text;
    while let Some(amp_pos) = rest.find('&') {
        if let Some(after_amp) = rest.get(amp_pos.saturating_add(1)..) {
            if let Some(semi_pos) = after_amp.find(';') {
                if let Some(ent) = after_amp.get(..semi_pos) {
                    if ent != "amp"
                        && ent != "lt"
                        && ent != "gt"
                        && ent != "quot"
                        && ent != "apos"
                        && !ent.starts_with('#')
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Undeclared general entity \"{}\"", ent),
                        ));
                    }
                }
                rest = after_amp.get(semi_pos.saturating_add(1)..).unwrap_or("");
            } else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    "Parse Error: Unterminated entity reference",
                ));
            }
        } else {
            break;
        }
    }
    Ok(())
}
