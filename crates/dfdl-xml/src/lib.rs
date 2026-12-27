//! `dfdl-xml`: Panic-free, `#![no_std]` + `alloc` XML 1.0 streaming parser foundation.
//!
//! Provides streaming XML pull-parsing, tokenization, entity/character-reference
//! decoding, and XML Namespace 1.0 resolution required by DFDL schema compilation
//! and test suites without pulling in `std` or panicking on malformed input.
//!
//! # Architecture
//!
//! - [`error`]: Zero-std diagnostic types ([`XmlError`], [`XmlErrorKind`],
//!   [`SourceLocation`], [`XmlResult`]).
//! - [`event`]: Streaming pull events ([`XmlEvent`]) and dual owned/borrowed
//!   qualified-name types ([`XmlQName`], [`QNameRef`], [`Attribute`]).
//! - [`limits`]: Defensive resource ceilings ([`XmlReaderLimits`]) guarding
//!   against stack exhaustion, oversized tokens, and entity expansion attacks.
//! - [`reader`]: Stateful pull-parser ([`XmlReader`]) enforcing XML 1.0 and
//!   Namespaces in XML 1.0 rules while rejecting `<!DOCTYPE>` / `<!ENTITY>`.
//!
//! # Normative References
//!
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

/// XML error types, categories, and 0-based/1-based source locations.
pub mod error;
/// Streaming XML event variants, attributes, and qualified-name representations.
pub mod event;
/// Configurable resource limits and namespace-strictness settings for [`XmlReader`].
pub mod limits;
/// Streaming pull-parser implementation for XML 1.0 with Namespaces 1.0 support.
pub mod reader;

pub use error::{SourceLocation, XmlError, XmlErrorKind, XmlErrorMessage, XmlResult};
pub use event::{Attribute, QNameRef, XmlEvent, XmlQName};
pub use limits::XmlReaderLimits;
pub use reader::{validate_well_formed_xml_document, XmlReader};
