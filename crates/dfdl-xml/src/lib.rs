//! `dfdl-xml`: Panic-free, `no_std` + `alloc` XML parser foundation.
//!
//! Provides streaming XML tokenization, event parsing, and namespace resolution required by DFDL schema compilation.
//!
//! Normative reference: [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/), [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/).

#![no_std]
#![warn(missing_docs)]

extern crate alloc;

pub mod error;
pub mod event;
pub mod limits;
pub mod reader;

pub use error::{SourceLocation, XmlError, XmlErrorKind, XmlErrorMessage, XmlResult};
pub use event::{Attribute, QNameRef, XmlEvent, XmlQName};
pub use limits::XmlReaderLimits;
pub use reader::XmlReader;
