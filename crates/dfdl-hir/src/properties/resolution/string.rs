//! DFDL §13.4: Properties Specific to String with Text Representation.
//!
//! # Architecture Role
//!
//! Resolves string-specific formatting, padding, and truncation properties from a
//! `PropertyStore` and optional inherited parent `PropertyStore`, producing an
//! intermediate `StringProps` bundle consumed by `resolution::resolve_properties`
//! to populate `ResolvedProperties`.
//!
//! # Key Invariants
//!
//! - `textStringJustification` defaults to `"left"` and is validated via
//!   `text::parse_justification`.
//! - `textStringPadCharacter` defaults to a single ASCII space (`" "`) and is
//!   processed through `decode_pad_character`, which preserves `%#rXX;` raw byte
//!   entities verbatim while decoding standard DFDL character entities.
//! - `truncateSpecifiedLengthString` defaults to `"no"` and accepts only `"yes"`
//!   or `"no"`, rejecting any other token with a `SchemaDefinition` error.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Character Entities)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Properties Common to All Simple Types with Text Representation)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Pad Character Rules)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Properties Specific to String with Text Representation)

use alloc::string::String;

use crate::ir::TextJustification;
use dfdl_types::error::DFDLResult;

use super::super::entities::decode_pad_character;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for DFDL §13.4 string elements.
///
/// Aggregates validated string justification, pad character, and truncation
/// settings prior to final assembly into `ResolvedProperties`.
pub(super) struct StringProps {
    /// Alignment direction used when padding or trimming `xs:string` values
    /// (`dfdl:textStringJustification`: `Left`, `Right`, or `Center`).
    pub text_string_justification: TextJustification,
    /// Decoded pad character string (`dfdl:textStringPadCharacter`), or an
    /// untouched `%#rXX;` raw byte entity literal when byte-level padding applies.
    pub text_pad_char: String,
    /// Whether an unparsed string exceeding a specified `dfdl:length` is
    /// truncated (`true` for `"yes"`) rather than raising an error (`false` for `"no"`).
    pub truncate_specified_length_string: bool,
}

/// Resolves DFDL §13.4 string justification, pad character, and truncation properties.
///
/// Looks up each property in `store` with fallback to `parent`, falling back to
/// Compat-mode fallbacks (`"left"`, `" "`, and `"no"`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
///
/// # Arguments
///
/// * `store` - Local `PropertyStore` for the element or simple type being resolved.
/// * `parent` - Optional inherited or default format `PropertyStore`.
///
/// # Returns
///
/// `Ok(StringProps)` containing the validated justification enum, decoded pad
/// string, and boolean truncation flag.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `textStringJustification` is not
/// `"left"`/`"right"`/`"center"` or if `truncateSpecifiedLengthString` is not
/// `"yes"`/`"no"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (String Properties)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Pad Character Decoding)
pub(super) fn resolve_string(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<StringProps> {
    // Resolve `dfdl:textStringJustification` (Compat-mode fallback `"left"`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
    let tsj_str = store.resolve_property(parent, "textStringJustification", "left");
    let text_string_justification = parse_justification("textStringJustification", tsj_str)?;

    // Resolve `dfdl:textStringPadCharacter` (default ASCII space) while preserving `%#rXX;` byte entities.
    let text_pad_char_raw = store.resolve_property(parent, "textStringPadCharacter", " ");
    let text_pad_char = decode_pad_character(text_pad_char_raw);

    // Resolve `dfdl:truncateSpecifiedLengthString` (default `"no"`) and enforce strict `"yes"`/`"no"` domain.
    let truncate_str = store.resolve_property(parent, "truncateSpecifiedLengthString", "no");
    let truncate_specified_length_string = match truncate_str {
        "yes" => true,
        "no" => false,
        other => {
            // Reject any unrecognized boolean token with a Schema Definition Error.
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'truncateSpecifiedLengthString'. Must be 'yes' or 'no'.",
                other
            );
            return Err(dfdl_types::error::DFDLError::new(
                dfdl_types::error::DFDLErrorKind::SchemaDefinition,
                &msg,
            ));
        }
    };

    // Package all three §13.4 properties into the intermediate `StringProps` struct.
    Ok(StringProps {
        text_string_justification,
        text_pad_char,
        truncate_specified_length_string,
    })
}
