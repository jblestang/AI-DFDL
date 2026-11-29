//! DFDL §13.4: Properties Specific to String with Text Representation.

use alloc::string::String;

use crate::error::DFDLResult;
use crate::schema::ir::TextJustification;

use super::super::entities::decode_dfdl_character_entities;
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

    let text_pad_char_raw = store
        .get_property("textStringPadCharacter")
        .or_else(|| store.get_property("textPadChar"))
        .or_else(|| parent.and_then(|p| p.get_property("textStringPadCharacter")))
        .or_else(|| parent.and_then(|p| p.get_property("textPadChar")))
        .unwrap_or(" ");
    let text_pad_char = decode_dfdl_character_entities(text_pad_char_raw);

    let truncate_str = store.resolve_property(parent, "truncateSpecifiedLengthString", "no");
    let truncate_specified_length_string = matches!(truncate_str, "yes");

    Ok(StringProps {
        text_string_justification,
        text_pad_char,
        truncate_specified_length_string,
    })
}
