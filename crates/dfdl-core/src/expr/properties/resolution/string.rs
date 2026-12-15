//! DFDL §13.4: Properties Specific to String with Text Representation.
//!
//! Normative reference: [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161).

use alloc::string::String;

use crate::error::DFDLResult;
use crate::schema::ir::TextJustification;

use super::super::entities::decode_pad_character;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for §13.4 String.
pub(super) struct StringProps {
    pub text_string_justification: TextJustification,
    pub text_pad_char: String,
    pub truncate_specified_length_string: bool,
}

/// Resolves §13.4 string justification, pad character, and truncation properties.
pub(super) fn resolve_string(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<StringProps> {
    let tsj_str = store.resolve_property(parent, "textStringJustification", "left");
    let text_string_justification = parse_justification("textStringJustification", tsj_str)?;

    let text_pad_char_raw = store.resolve_property(parent, "textStringPadCharacter", " ");
    let text_pad_char = decode_pad_character(text_pad_char_raw);

    let truncate_str = store.resolve_property(parent, "truncateSpecifiedLengthString", "no");
    let truncate_specified_length_string = match truncate_str {
        "yes" => true,
        "no" => false,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'truncateSpecifiedLengthString'. Must be 'yes' or 'no'.",
                other
            );
            return Err(crate::error::DFDLError::new(
                crate::error::DFDLErrorKind::SchemaDefinition,
                &msg,
            ));
        }
    };

    Ok(StringProps {
        text_string_justification,
        text_pad_char,
        truncate_specified_length_string,
    })
}
