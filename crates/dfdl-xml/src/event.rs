//! XML token event definitions, qualified names, and attribute representations.
//!
//! Represents streaming pull-parser events emitted by [`crate::reader::XmlReader`].
//!
//! # Design & Invariants
//!
//! - **Dual QName model**: [`XmlQName`] owns its strings and implements
//!   prefix-independent `PartialEq`/`Hash` over `(namespace, local_name)`,
//!   matching XML Namespaces 1.0 Infoset identity. [`QNameRef`] borrows slices
//!   directly from the input XML buffer (with `Cow<'a, str>` for potentially
//!   entity-decoded namespace URIs) to avoid per-attribute heap allocations.
//! - **Zero-copy text & attributes**: [`Attribute::value`], [`XmlEvent::Text`],
//!   and [`XmlEvent::CData`] use `Cow<'a, str>` so slices without entity
//!   references or `\r` EOL normalization remain zero-copy borrows.
//! - **Location tracking**: Every [`Attribute`] and [`XmlEvent`] carries a
//!   [`SourceLocation`] pinpointing its start position in the input document.
//!
//! # Normative References
//!
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use core::fmt;

use crate::error::SourceLocation;

/// Owned XML Qualified Name carrying optional namespace URI, local name, and optional prefix.
///
/// Prefix-independent equality and hashing ensure XML namespace matching semantics
/// (`namespace` + `local_name`), matching standard XML Infoset identity even
/// when two elements bind the same namespace URI to different lexical prefixes.
///
/// # Normative References
///
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[derive(Debug, Clone, Eq)]
pub struct XmlQName {
    /// Optional resolved namespace URI (`None` when unnamespaced).
    pub namespace: Option<String>,
    /// Local name without namespace prefix.
    pub local_name: String,
    /// Optional lexical prefix from the source XML document (preserved for diagnostics/serialization).
    pub prefix: Option<String>,
}

impl PartialEq for XmlQName {
    /// Compares two [`XmlQName`] values by `(namespace, local_name)` only,
    /// intentionally ignoring `prefix` per XML Namespaces 1.0 identity rules.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.namespace == other.namespace && self.local_name == other.local_name
    }
}

impl core::hash::Hash for XmlQName {
    /// Hashes `(namespace, local_name)` while excluding `prefix` to uphold the
    /// `PartialEq` / `Hash` consistency contract.
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.namespace.hash(state);
        self.local_name.hash(state);
    }
}

impl XmlQName {
    /// Constructs a new [`XmlQName`] from explicit owned or convertible components.
    ///
    /// # Arguments
    ///
    /// * `local_name` - Unprefixed local name.
    /// * `prefix` - Optional lexical prefix from the XML source.
    /// * `namespace` - Optional resolved namespace URI.
    ///
    /// # Returns
    ///
    /// A newly constructed [`XmlQName`].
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

    /// Creates an unnamespaced local [`XmlQName`] with no namespace URI or prefix.
    ///
    /// # Arguments
    ///
    /// * `local_name` - Unprefixed element or attribute name.
    ///
    /// # Returns
    ///
    /// An [`XmlQName`] with `namespace: None` and `prefix: None`.
    #[inline]
    #[must_use]
    pub fn local(local_name: &str) -> Self {
        Self {
            namespace: None,
            local_name: String::from(local_name),
            prefix: None,
        }
    }

    /// Creates a namespaced [`XmlQName`] with an explicit namespace URI and optional prefix.
    ///
    /// # Arguments
    ///
    /// * `namespace` - Resolved XML namespace URI.
    /// * `local_name` - Local part of the qualified name.
    /// * `prefix` - Optional lexical prefix (e.g., `Some("xs")`).
    ///
    /// # Returns
    ///
    /// A namespaced [`XmlQName`].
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
    ///
    /// # Returns
    ///
    /// `"prefix:local_name"` when `prefix` is `Some` and non-empty; otherwise a
    /// clone of `local_name`.
    #[must_use]
    pub fn prefixed_name(&self) -> String {
        match self.prefix.as_deref() {
            // Only prepend the colon separator when a non-empty prefix is present.
            Some(p) if !p.is_empty() => alloc::format!("{}:{}", p, self.local_name),
            // Empty or absent prefix falls back to the bare local name.
            _ => self.local_name.clone(),
        }
    }
}

impl fmt::Display for XmlQName {
    /// Formats the qualified name in Clark-style notation (`{namespace}:local`
    /// when namespaced, or `local` when unnamespaced).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.namespace.as_deref() {
            Some(ns) => write!(f, "{{{}}}:{}", ns, self.local_name),
            None => write!(f, "{}", self.local_name),
        }
    }
}

/// Borrowed Qualified Name referencing slices of an input XML document without heap allocation.
///
/// Designed per `RUST-XML-01` to eliminate micro-allocations when tokenizing
/// XML attributes. Unlike [`XmlQName`], derived `PartialEq`/`Eq`/`Hash` on
/// `QNameRef` compares all three fields (`namespace`, `local_name`, `prefix`);
/// use [`QNameRef::matches_qname`] for prefix-independent XML Infoset matching.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QNameRef<'a> {
    /// Optional namespace URI (borrowed when literal, owned when entity-decoded).
    pub namespace: Option<Cow<'a, str>>,
    /// Local part of the qualified name borrowed from the input slice.
    pub local_name: &'a str,
    /// Optional lexical prefix used in XML declarations or prefixed attributes.
    pub prefix: Option<&'a str>,
}

impl<'a> QNameRef<'a> {
    /// Creates a borrowed `QNameRef` with a local name only and no namespace or prefix.
    ///
    /// # Arguments
    ///
    /// * `local_name` - Borrowed local name slice.
    ///
    /// # Returns
    ///
    /// A `const`-compatible [`QNameRef`] with `namespace: None` and `prefix: None`.
    #[inline]
    #[must_use]
    pub const fn local(local_name: &'a str) -> Self {
        Self {
            namespace: None,
            local_name,
            prefix: None,
        }
    }

    /// Creates a borrowed `QNameRef` with a literal namespace URI, local name, and optional prefix.
    ///
    /// # Arguments
    ///
    /// * `namespace` - Borrowed namespace URI slice.
    /// * `local_name` - Borrowed local name slice.
    /// * `prefix` - Optional borrowed lexical prefix slice.
    ///
    /// # Returns
    ///
    /// A `const`-compatible [`QNameRef`] wrapping `namespace` in `Cow::Borrowed`.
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

    /// Creates a `QNameRef` with a potentially entity-decoded `Cow<'a, str>` namespace URI.
    ///
    /// # Arguments
    ///
    /// * `namespace` - Namespace URI as `Cow::Borrowed` or `Cow::Owned`.
    /// * `local_name` - Borrowed local name slice.
    /// * `prefix` - Optional borrowed lexical prefix slice.
    ///
    /// # Returns
    ///
    /// A [`QNameRef`] retaining the caller's `Cow` ownership state.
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
    ///
    /// # Returns
    ///
    /// An owned [`XmlQName`] preserving `namespace`, `local_name`, and `prefix`.
    #[must_use]
    pub fn to_qname(&self) -> XmlQName {
        match self.namespace.as_deref() {
            // Allocate owned namespace, local_name, and prefix when namespaced.
            Some(ns) => XmlQName::with_namespace(ns, self.local_name, self.prefix),
            // Unnamespaced path skips namespace String allocation.
            None => XmlQName::new(self.local_name, self.prefix.map(String::from), None),
        }
    }

    /// Returns whether this borrowed QName matches an owned [`XmlQName`] by
    /// namespace URI and local name, ignoring lexical prefixes.
    ///
    /// # Arguments
    ///
    /// * `other` - Owned [`XmlQName`] to compare against.
    ///
    /// # Returns
    ///
    /// `true` if `local_name` and resolved `namespace` both match.
    #[must_use]
    pub fn matches_qname(&self, other: &XmlQName) -> bool {
        // Fast reject when local names differ.
        if self.local_name != other.local_name.as_str() {
            return false;
        }
        // Compare resolved namespace URIs while intentionally ignoring prefix.
        match (self.namespace.as_deref(), &other.namespace) {
            (Some(ns1), Some(ns2)) => ns1 == ns2.as_str(),
            (None, None) => true,
            _ => false,
        }
    }
}

impl<'a> PartialEq<XmlQName> for QNameRef<'a> {
    /// Checks exact lexical and namespace equality (`local_name`, `prefix`, and
    /// `namespace`) between a borrowed [`QNameRef`] and an owned [`XmlQName`].
    #[inline]
    fn eq(&self, other: &XmlQName) -> bool {
        self.local_name == other.local_name.as_str()
            && self.prefix == other.prefix.as_deref()
            && self.namespace.as_deref() == other.namespace.as_deref()
    }
}

impl<'a> PartialEq<QNameRef<'a>> for XmlQName {
    /// Symmetric delegation to `<QNameRef as PartialEq<XmlQName>>::eq`.
    #[inline]
    fn eq(&self, other: &QNameRef<'a>) -> bool {
        other == self
    }
}

impl<'a> From<QNameRef<'a>> for XmlQName {
    /// Converts a borrowed [`QNameRef`] into an owned [`XmlQName`] via [`QNameRef::to_qname`].
    #[inline]
    fn from(r: QNameRef<'a>) -> Self {
        r.to_qname()
    }
}

impl<'a> fmt::Display for QNameRef<'a> {
    /// Formats the borrowed QName in Clark-style notation (`{namespace}:local`
    /// when namespaced, or `local` when unnamespaced).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.namespace.as_deref() {
            Some(ns) => write!(f, "{{{}}}:{}", ns, self.local_name),
            None => write!(f, "{}", self.local_name),
        }
    }
}

/// XML Attribute representation with resolved borrowed QName and string value.
///
/// Produced inside [`XmlEvent::StartElement`] after XML 1.0 attribute-value
/// whitespace normalization, entity decoding, and namespace prefix resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute<'a> {
    /// Resolved Qualified Name reference of the attribute.
    pub name: QNameRef<'a>,
    /// Borrowed or entity-unescaped attribute value string (`Cow::Borrowed`
    /// when no normalization or entity decoding was required).
    pub value: Cow<'a, str>,
    /// Source location where the attribute occurred in the start tag.
    pub location: SourceLocation,
}

impl<'a> Attribute<'a> {
    /// Returns the resolved qualified name as an owned [`XmlQName`].
    ///
    /// # Returns
    ///
    /// Owned [`XmlQName`] cloned from `self.name`.
    #[inline]
    #[must_use]
    pub fn qname(&self) -> XmlQName {
        self.name.to_qname()
    }
}

/// Streaming XML event enumeration emitted by [`crate::reader::XmlReader`].
///
/// Models a depth-first pull stream over a well-formed XML 1.0 document:
/// an optional [`XmlEvent::StartDocument`] followed by balanced
/// [`XmlEvent::StartElement`] / [`XmlEvent::EndElement`] pairs interleaved with
/// [`XmlEvent::Text`], [`XmlEvent::CData`], [`XmlEvent::Comment`], and
/// [`XmlEvent::ProcessingInstruction`] nodes.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlEvent<'a> {
    /// XML declaration / start document (e.g. `<?xml version="1.0" encoding="UTF-8"?>`).
    StartDocument {
        /// Document character encoding string (e.g. `"UTF-8"`).
        encoding: &'a str,
        /// Source location of the XML declaration.
        location: SourceLocation,
    },
    /// Start element tag event with resolved QName and attributes.
    ///
    /// Self-closing tags (`<tag/>`) emit a `StartElement` followed immediately
    /// by a matching `EndElement` on the next pull call.
    StartElement {
        /// Resolved element QName.
        name: XmlQName,
        /// List of non-`xmlns` attributes present on the element.
        attributes: Vec<Attribute<'a>>,
        /// Source location of the element start tag.
        location: SourceLocation,
    },
    /// End element tag event balancing a prior [`XmlEvent::StartElement`].
    EndElement {
        /// Resolved element QName matching the opening element.
        name: XmlQName,
        /// Source location of the element end tag (or self-closing `/>`).
        location: SourceLocation,
    },
    /// Text character data content between markup tokens.
    Text {
        /// Unescaped text content string with XML 1.0 EOL normalization applied.
        content: Cow<'a, str>,
        /// Source location of the text content start.
        location: SourceLocation,
    },
    /// CDATA section content (e.g. `<![CDATA[...]]>`).
    CData {
        /// Raw CDATA content string (with XML 1.0 EOL normalization, no entity decoding).
        content: Cow<'a, str>,
        /// Source location of the CDATA section start.
        location: SourceLocation,
    },
    /// XML Comment (e.g. `<!-- comment -->`).
    Comment {
        /// Comment text content excluding `<!--` and `-->` delimiters (EOL-normalized per XML 1.0 §2.11).
        content: Cow<'a, str>,
        /// Source location of the comment start.
        location: SourceLocation,
    },
    /// Processing Instruction (e.g. `<?target content?>`).
    ProcessingInstruction {
        /// Processing instruction target name.
        target: &'a str,
        /// Optional processing instruction content after target and whitespace (EOL-normalized per XML 1.0 §2.11).
        content: Option<Cow<'a, str>>,
        /// Source location of the processing instruction start.
        location: SourceLocation,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// Verifies QName construction, prefix-independent vs exact equality,
    /// Clark-notation display formatting, and all `XmlEvent` variants.
    #[test]
    fn test_xml_event_construction() {
        // Arrange: build local element QName, location, and borrowed attribute.
        let name = XmlQName::local("root");
        let loc = SourceLocation::at_offset(0);
        let qref = QNameRef::local("attr");
        let attr = Attribute {
            name: qref.clone(),
            value: Cow::Borrowed("val"),
            location: loc,
        };
        // Assert: attribute fields and symmetric QNameRef <-> XmlQName equality.
        assert_eq!(attr.name.local_name, "attr");
        assert_eq!(attr.value, "val");
        assert_eq!(attr.qname(), XmlQName::local("attr"));
        assert_eq!(attr.name, XmlQName::local("attr"));
        assert_eq!(XmlQName::local("attr"), attr.name);

        // Act & Assert: prefix-independent XmlQName equality vs prefixed_name/Display formatting.
        let qref_ns = QNameRef::with_namespace("http://example.com", "elem", Some("p"));
        let owned_p1 = qref_ns.to_qname();
        let owned_p2 = XmlQName::with_namespace("http://example.com", "elem", Some("other"));
        assert_eq!(owned_p1, owned_p2);
        assert_eq!(owned_p1.prefixed_name(), "p:elem");
        assert_eq!(alloc::format!("{owned_p1}"), "{http://example.com}:elem");
        assert_eq!(alloc::format!("{}", qref), "attr");
        assert_eq!(alloc::format!("{}", qref_ns), "{http://example.com}:elem");
        assert!(qref_ns.matches_qname(&XmlQName::with_namespace(
            "http://example.com",
            "elem",
            None
        )));

        // Arrange & Assert: instantiate every XmlEvent variant in a stream sequence.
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
                content: Cow::Borrowed("comment_text"),
                location: loc,
            },
            XmlEvent::ProcessingInstruction {
                target: "target",
                content: Some(Cow::Borrowed("data")),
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
