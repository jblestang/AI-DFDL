//! Boundary conversion helpers between standalone `dfdl-xml` types and `dfdl-types`.
//!
//! Keeps `dfdl-types` a pure zero-dependency leaf crate so binary/runtime crates
//! (`dfdl-io`, `dfdl-infoset`, `dfdl-sir`, `dfdl-kernel`, `dfdl-validator`,
//! `dfdl-parser`, `dfdl-unparser`) do not depend on `dfdl-xml`.

use dfdl_core::error::{DFDLError, ErrorClass};
use dfdl_core::types::SourceLocation;
use dfdl_core::{LimitKind, ParseKind, SdeKind};

/// Converts a `dfdl_xml::SourceLocation` into a `dfdl_types::SourceLocation`.
#[inline]
#[must_use]
pub const fn xml_location_to_dfdl(loc: dfdl_xml::SourceLocation) -> SourceLocation {
    SourceLocation {
        line: loc.line,
        column: loc.column,
        byte_offset: loc.byte_offset,
    }
}

/// Converts a `dfdl_xml::XmlError` encountered during XSD/DFDL schema parsing into a
/// [`DFDLError`], classifying `XmlErrorKind::Parse` as fatal `SchemaDefinition` (`AUD-L01`).
#[must_use]
pub fn xml_schema_error_to_dfdl(err: dfdl_xml::XmlError) -> DFDLError {
    let class = match err.kind {
        dfdl_xml::XmlErrorKind::LimitExceeded => {
            ErrorClass::ImplementationLimit(LimitKind::XmlLimit)
        }
        dfdl_xml::XmlErrorKind::InternalInvariant => ErrorClass::InternalInvariant,
        _ => ErrorClass::SchemaDefinition(SdeKind::MalformedSchemaXml),
    };
    build_dfdl_error_from_xml(class, err.message, err.location)
}

/// Converts a general `dfdl_xml::XmlError` into a [`DFDLError`], mapping syntax errors to
/// backtrackable `ParseKind::InputSourceError` and namespace/DTD violations to `SchemaDefinition`.
#[must_use]
pub fn xml_error_to_dfdl(err: dfdl_xml::XmlError) -> DFDLError {
    let class = match err.kind {
        dfdl_xml::XmlErrorKind::Parse => ErrorClass::Parse(ParseKind::InputSourceError),
        dfdl_xml::XmlErrorKind::NamespaceViolation | dfdl_xml::XmlErrorKind::DisallowedDtd => {
            ErrorClass::SchemaDefinition(SdeKind::MalformedSchemaXml)
        }
        dfdl_xml::XmlErrorKind::LimitExceeded => {
            ErrorClass::ImplementationLimit(LimitKind::XmlLimit)
        }
        dfdl_xml::XmlErrorKind::InternalInvariant => ErrorClass::InternalInvariant,
        _ => ErrorClass::Parse(ParseKind::InputSourceError),
    };
    build_dfdl_error_from_xml(class, err.message, err.location)
}

/// Constructs a `DFDLError` from a classified XML error while preserving static vs heap messages.
#[inline]
fn build_dfdl_error_from_xml(
    class: ErrorClass,
    message: dfdl_xml::XmlErrorMessage,
    location: Option<dfdl_xml::SourceLocation>,
) -> DFDLError {
    let mut out = match message {
        dfdl_xml::XmlErrorMessage::Static(s) => DFDLError::from_class_static(class, s),
        dfdl_xml::XmlErrorMessage::Allocated(s) => DFDLError::from_class(class, &s),
    };
    if let Some(loc) = location {
        out = out.with_location(xml_location_to_dfdl(loc));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use dfdl_core::error::{DFDLErrorKind, ErrorMessage};

    /// Verifies `xml_error_to_dfdl` maps every `XmlErrorKind`, message variant, and location accurately.
    #[test]
    fn test_xml_error_to_dfdl_preserves_kinds_messages_and_location() {
        let xml_loc = dfdl_xml::SourceLocation::at_offset(17).with_line_col(2, 4);
        let dfdl_loc = SourceLocation::at_offset(17).with_line_col(2, 4);
        for (xml_kind, dfdl_kind) in [
            (dfdl_xml::XmlErrorKind::Parse, DFDLErrorKind::Parse),
            (
                dfdl_xml::XmlErrorKind::NamespaceViolation,
                DFDLErrorKind::SchemaDefinition,
            ),
            (
                dfdl_xml::XmlErrorKind::DisallowedDtd,
                DFDLErrorKind::SchemaDefinition,
            ),
            (
                dfdl_xml::XmlErrorKind::LimitExceeded,
                DFDLErrorKind::ImplementationLimit,
            ),
            (
                dfdl_xml::XmlErrorKind::InternalInvariant,
                DFDLErrorKind::InternalInvariant,
            ),
        ] {
            let xml_static =
                dfdl_xml::XmlError::new_static(xml_kind, "static msg").with_location(xml_loc);
            let mapped_static = xml_error_to_dfdl(xml_static);
            assert_eq!(mapped_static.kind, dfdl_kind);
            assert_eq!(mapped_static.message, ErrorMessage::Static("static msg"));
            assert_eq!(mapped_static.location, Some(dfdl_loc));
            assert!(!mapped_static.is_suspension_retryable);

            let xml_dyn = dfdl_xml::XmlError::new(xml_kind, "dyn msg").with_location(xml_loc);
            let mapped_dyn = xml_error_to_dfdl(xml_dyn);
            assert_eq!(mapped_dyn.kind, dfdl_kind);
            assert_eq!(
                mapped_dyn.message,
                ErrorMessage::Allocated(String::from("dyn msg"))
            );
            assert_eq!(mapped_dyn.location, Some(dfdl_loc));
        }
    }

    /// Verifies `xml_schema_error_to_dfdl` promotes XML syntax errors to `SdeKind::MalformedSchemaXml`
    /// and preserves `LimitKind::XmlLimit`.
    #[test]
    fn test_xml_schema_error_to_dfdl_classification() {
        let parse_err = xml_schema_error_to_dfdl(dfdl_xml::XmlError::new_static(
            dfdl_xml::XmlErrorKind::Parse,
            "bad xml",
        ));
        assert_eq!(
            parse_err.class(),
            ErrorClass::SchemaDefinition(SdeKind::MalformedSchemaXml)
        );
        let lim_err = xml_schema_error_to_dfdl(dfdl_xml::XmlError::new_static(
            dfdl_xml::XmlErrorKind::LimitExceeded,
            "too deep",
        ));
        assert_eq!(
            lim_err.class(),
            ErrorClass::ImplementationLimit(LimitKind::XmlLimit)
        );
    }
}
