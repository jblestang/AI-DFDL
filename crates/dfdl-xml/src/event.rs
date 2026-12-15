//! XML token event definitions and attribute representations.
//!
//! Represents streaming XML events produced by [`crate::reader::XmlReader`].
//!
//! Normative reference: [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/), [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/).

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use core::fmt;

use crate::error::SourceLocation;

/// Owned XML Qualified Name carrying optional namespace URI, local name, and optional prefix.
///
/// Prefix-independent equality and hashing ensure XML namespace matching semantics
/// (`namespace` + `local_name`), matching standard XML Infoset identity.
#[derive(Debug, Clone, Eq)]
pub struct XmlQName {
    /// Optional resolved namespace URI.
    pub namespace: Option<String>,
    /// Local name without namespace prefix.
    pub local_name: String,
    /// Optional lexical prefix from the source XML document.
    pub prefix: Option<String>,
}

impl PartialEq for XmlQName {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.namespace == other.namespace && self.local_name == other.local_name
    }
}

impl core::hash::Hash for XmlQName {
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.namespace.hash(state);
        self.local_name.hash(state);
    }
}

impl XmlQName {
    /// Constructs a new [`XmlQName`] from components.
    #[inline]
    #[must_use]
    pub fn new(
        local_name: impl Into<String>,
        prefix: Option<String>,
        namespace: Option<String>,
    ) -> Self {
        Self {
            namespace,
            local_name: local_name.into(),
            prefix,
        }
    }

    /// Creates a local [`XmlQName`] with no namespace or prefix.
    #[inline]
    #[must_use]
    pub fn local(local_name: &str) -> Self {
        Self {
            namespace: None,
            local_name: String::from(local_name),
            prefix: None,
        }
    }

    /// Creates a namespaced [`XmlQName`] with optional prefix.
    #[inline]
    #[must_use]
    pub fn with_namespace(namespace: &str, local_name: &str, prefix: Option<&str>) -> Self {
        Self {
            namespace: Some(String::from(namespace)),
            local_name: String::from(local_name),
            prefix: prefix.map(String::from),
        }
    }

    /// Formats the qualified name using its lexical prefix (`prefix:local`) if present.
    #[must_use]
    pub fn prefixed_name(&self) -> String {
        match self.prefix.as_deref() {
            Some(p) if !p.is_empty() => alloc::format!("{}:{}", p, self.local_name),
            _ => self.local_name.clone(),
        }
    }
}

impl fmt::Display for XmlQName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.namespace.as_deref() {
            Some(ns) => write!(f, "{{{}}}:{}", ns, self.local_name),
            None => write!(f, "{}", self.local_name),
        }
    }
}

/// Borrowed Qualified Name referencing slices of an input XML document without heap allocation.
///
/// Designed per RUST-XML-01 to eliminate micro-allocations when tokenizing XML attributes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QNameRef<'a> {
    /// Optional namespace URI (borrowed when literal, owned when entity-decoded).
    pub namespace: Option<Cow<'a, str>>,
    /// Local part of the qualified name.
    pub local_name: &'a str,
    /// Optional prefix used in XML declarations.
    pub prefix: Option<&'a str>,
}

impl<'a> QNameRef<'a> {
    /// Creates a borrowed QName with local name only and no namespace.
    #[inline]
    #[must_use]
    pub const fn local(local_name: &'a str) -> Self {
        Self {
            namespace: None,
            local_name,
            prefix: None,
        }
    }

    /// Creates a borrowed QName with explicit namespace, local name, and optional prefix.
    #[inline]
    #[must_use]
    pub const fn with_namespace(
        namespace: &'a str,
        local_name: &'a str,
        prefix: Option<&'a str>,
    ) -> Self {
        Self {
            namespace: Some(Cow::Borrowed(namespace)),
            local_name,
            prefix,
        }
    }

    /// Creates a QNameRef with a potentially entity-decoded [`Cow`] namespace URI.
    #[inline]
    #[must_use]
    pub fn with_namespace_cow(
        namespace: Cow<'a, str>,
        local_name: &'a str,
        prefix: Option<&'a str>,
    ) -> Self {
        Self {
            namespace: Some(namespace),
            local_name,
            prefix,
        }
    }

    /// Converts this borrowed qualified name into an owned [`XmlQName`].
    #[must_use]
    pub fn to_qname(&self) -> XmlQName {
        match self.namespace.as_deref() {
            Some(ns) => XmlQName::with_namespace(ns, self.local_name, self.prefix),
            None => XmlQName::new(
                self.local_name,
                self.prefix.map(String::from),
                None,
            ),
        }
    }

    /// Returns whether this borrowed QName matches an owned [`XmlQName`].
    #[must_use]
    pub fn matches_qname(&self, other: &XmlQName) -> bool {
        if self.local_name != other.local_name.as_str() {
            return false;
        }
        match (self.namespace.as_deref(), &other.namespace) {
            (Some(ns1), Some(ns2)) => ns1 == ns2.as_str(),
            (None, None) => true,
            _ => false,
        }
    }
}

impl<'a> PartialEq<XmlQName> for QNameRef<'a> {
    #[inline]
    fn eq(&self, other: &XmlQName) -> bool {
        self.local_name == other.local_name.as_str()
            && self.prefix == other.prefix.as_deref()
            && self.namespace.as_deref() == other.namespace.as_deref()
    }
}

impl<'a> PartialEq<QNameRef<'a>> for XmlQName {
    #[inline]
    fn eq(&self, other: &QNameRef<'a>) -> bool {
        other == self
    }
}

impl<'a> From<QNameRef<'a>> for XmlQName {
    #[inline]
    fn from(r: QNameRef<'a>) -> Self {
        r.to_qname()
    }
}

impl<'a> fmt::Display for QNameRef<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.namespace.as_deref() {
            Some(ns) => write!(f, "{{{}}}:{}", ns, self.local_name),
            None => write!(f, "{}", self.local_name),
        }
    }
}

/// XML Attribute representation with resolved borrowed QName and string value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute<'a> {
    /// Resolved Qualified Name reference of the attribute.
    pub name: QNameRef<'a>,
    /// Raw or unescaped attribute value string.
    pub value: Cow<'a, str>,
    /// Source location where the attribute occurred.
    pub location: SourceLocation,
}

impl<'a> Attribute<'a> {
    /// Returns the resolved qualified name as an owned [`XmlQName`].
    #[inline]
    #[must_use]
    pub fn qname(&self) -> XmlQName {
        self.name.to_qname()
    }
}

/// Streaming XML event enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlEvent<'a> {
    /// XML declaration / start document (e.g. `<?xml version="1.0" encoding="UTF-8"?>`).
    StartDocument {
        /// Document character encoding string (e.g. "UTF-8").
        encoding: &'a str,
        /// Source location of the declaration.
        location: SourceLocation,
    },
    /// Start element tag event with resolved QName and attributes.
    StartElement {
        /// Resolved element QName.
        name: XmlQName,
        /// List of attributes present on the element.
        attributes: Vec<Attribute<'a>>,
        /// Source location of the element start.
        location: SourceLocation,
    },
    /// End element tag event.
    EndElement {
        /// Resolved element QName.
        name: XmlQName,
        /// Source location of the element end.
        location: SourceLocation,
    },
    /// Text character data content.
    Text {
        /// Unescaped text content string.
        content: Cow<'a, str>,
        /// Source location of the text content.
        location: SourceLocation,
    },
    /// CDATA section content (e.g. `<![CDATA[...]]>`).
    CData {
        /// Raw CDATA content string (with XML 1.0 EOL normalization).
        content: Cow<'a, str>,
        /// Source location of the CDATA section.
        location: SourceLocation,
    },
    /// XML Comment (e.g. `<!-- comment -->`).
    Comment {
        /// Comment text content.
        content: &'a str,
        /// Source location of the comment.
        location: SourceLocation,
    },
    /// Processing Instruction (e.g. `<?target content?>`).
    ProcessingInstruction {
        /// Processing instruction target name.
        target: &'a str,
        /// Optional processing instruction content.
        content: Option<&'a str>,
        /// Source location of the processing instruction.
        location: SourceLocation,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn test_xml_event_construction() {
        let name = XmlQName::local("root");
        let loc = SourceLocation::at_offset(0);
        let qref = QNameRef::local("attr");
        let attr = Attribute {
            name: qref.clone(),
            value: Cow::Borrowed("val"),
            location: loc,
        };
        assert_eq!(attr.name.local_name, "attr");
        assert_eq!(attr.value, "val");
        assert_eq!(attr.qname(), XmlQName::local("attr"));
        assert_eq!(attr.name, XmlQName::local("attr"));
        assert_eq!(XmlQName::local("attr"), attr.name);

        let qref_ns = QNameRef::with_namespace("http://example.com", "elem", Some("p"));
        let owned_p1 = qref_ns.to_qname();
        let owned_p2 = XmlQName::with_namespace("http://example.com", "elem", Some("other"));
        assert_eq!(owned_p1, owned_p2);
        assert_eq!(owned_p1.prefixed_name(), "p:elem");
        assert_eq!(alloc::format!("{owned_p1}"), "{http://example.com}:elem");
        assert_eq!(alloc::format!("{}", qref), "attr");
        assert_eq!(alloc::format!("{}", qref_ns), "{http://example.com}:elem");
        assert!(qref_ns.matches_qname(&XmlQName::with_namespace("http://example.com", "elem", None)));

        let events = [
            XmlEvent::StartDocument {
                encoding: "UTF-8",
                location: loc,
            },
            XmlEvent::StartElement {
                name: name.clone(),
                attributes: alloc::vec![attr],
                location: loc,
            },
            XmlEvent::Text {
                content: Cow::Borrowed("hello"),
                location: loc,
            },
            XmlEvent::CData {
                content: Cow::Borrowed("cdata_data"),
                location: loc,
            },
            XmlEvent::Comment {
                content: "comment_text",
                location: loc,
            },
            XmlEvent::ProcessingInstruction {
                target: "target",
                content: Some("data"),
                location: loc,
            },
            XmlEvent::EndElement {
                name,
                location: loc,
            },
        ];

        assert_eq!(events.len(), 7);
    }
}
