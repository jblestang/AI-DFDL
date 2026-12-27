//! Well-formed XML string validation for `stringAsXml`.
//!
//! # Purpose
//! Validates string payloads parsed for DFDL simple elements carrying the
//! Daffodil extension `dfdlx:runtimeProperties="stringAsXml=true"`, ensuring
//! the decoded text is a single well-formed XML 1.0 document before it is
//! stored in the DFDL Infoset.
//!
//! # Architecture Role
//! Invoked from `parse_simple_value_with_resolved_plan` in
//! `crates/dfdl-parser/src/element/checks/mod.rs` immediately after a string
//! simple element's value is decoded from the input bitstream. Delegates directly
//! to Layer-0 [`dfdl_xml::validate_well_formed_xml_document`] so `dfdl-parser`
//! enforces identical anti-XXE, single-root, prefix-matching, duplicate-attribute,
//! and nesting-depth protections without depending on `xmlparser` directly (`AUD-B03`).
//!
//! # Normative References
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
//! - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/)

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_xml::{validate_well_formed_xml_document, XmlErrorKind, XmlReaderLimits};

/// Validates that `s` is a single well-formed XML 1.0 document for
/// `dfdlx:runtimeProperties="stringAsXml=true"`, bounded by `max_depth`.
///
/// # Arguments
/// - `s`: Decoded UTF-8 string content of a DFDL simple element configured
///   with `stringAsXml=true`.
/// - `max_depth`: Inclusive maximum element nesting depth taken from
///   `ParserEngine`'s `ResourceLimits::max_nesting_depth`.
///
/// # Errors
/// - `DFDLErrorKind::ImplementationLimit` (`LimitKind::XmlLimit`): When nesting
///   depth, attribute count, token length, entity expansion, or allocation limits
///   are exceeded (never downgraded to a backtrackable `Parse` error).
/// - `DFDLErrorKind::Parse`: On any XML 1.0 / Namespaces 1.0 well-formedness
///   violation, including `<!DOCTYPE>`, multiple roots, mismatched prefixes,
///   duplicate attributes, undeclared/unterminated entities, or unclosed tags.
///
/// # Normative References
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
/// - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/)
pub(in crate::element) fn validate_string_as_xml(s: &str, max_depth: usize) -> DFDLResult<()> {
    let limits = XmlReaderLimits {
        max_depth,
        ..XmlReaderLimits::default()
    };
    validate_well_formed_xml_document(s, limits).map_err(|e| match e.kind {
        XmlErrorKind::LimitExceeded => DFDLError::limit(
            dfdl_core::LimitKind::XmlLimit,
            &alloc::format!("Implementation Limit: XML validation limit exceeded: {}", e),
        ),
        _ => DFDLError::parse(
            dfdl_core::ParseKind::General,
            &alloc::format!("Parse Error: XML parsing error: {}", e),
        ),
    })
}
