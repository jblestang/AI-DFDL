//! DFDL §13.2–§13.3: Properties Common to All Simple Types with Text Representation,
//! `dfdl:escapeScheme` (§13.2.1), and Bidirectional Support (§13.3).

use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    CompiledEscapeScheme, EscapeKind, GenerateEscapeBlock, TextJustification, TextPadKind,
    TextTrimKind,
};

use super::super::entities::decode_dfdl_character_entities;
use super::super::store::PropertyStore;

/// Shared parser for DFDL text justification properties (§13.2).
pub(super) fn parse_justification(prop_name: &str, val_str: &str) -> DFDLResult<TextJustification> {
    match val_str {
        "left" => Ok(TextJustification::Left),
        "right" => Ok(TextJustification::Right),
        "center" => Ok(TextJustification::Center),
        "none" => Ok(TextJustification::None),
        _ => {
            let msg = alloc::format!("Invalid {} property: {}", prop_name, val_str);
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }
}

/// Intermediate resolved properties for §13.2–§13.3 Text Common & Escape Schemes.
pub(super) struct TextCommonProps {
    pub text_trim_kind: TextTrimKind,
    pub text_pad_kind: TextPadKind,
    pub text_output_min_length: usize,
    pub escape_scheme: Option<CompiledEscapeScheme>,
}

/// Resolves §13.3 `textBidi` check, §13.2 `textTrimKind` / `textPadKind` / `textOutputMinLength`,
/// and §13.2.1 `escapeScheme`.
pub(super) fn resolve_text_common(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<TextCommonProps> {
    let text_bidi = store.resolve_property(parent, "textBidi", "no");
    if text_bidi == "yes" {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: textBidi='yes' is not supported",
        ));
    }

    let ttk_str = store.resolve_property(parent, "textTrimKind", "none");
    let text_trim_kind = match ttk_str {
        "none" => TextTrimKind::None,
        "head" => TextTrimKind::Head,
        "tail" => TextTrimKind::Tail,
        "both" => TextTrimKind::Both,
        "padChar" => TextTrimKind::PadChar,
        _ => {
            let msg = alloc::format!("Invalid textTrimKind property: {}", ttk_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let text_pad_kind = {
        let s = store
            .get_property("textPadKind")
            .or_else(|| parent.and_then(|p| p.get_property("textPadKind")))
            .unwrap_or("none");
        match s {
            "none" => TextPadKind::None,
            "padChar" => TextPadKind::PadChar,
            _ => {
                let msg = alloc::format!("Invalid textPadKind property: {}", s);
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    };

    let text_output_min_length = {
        let toml = store
            .get_property("textOutputMinLength")
            .or_else(|| parent.and_then(|p| p.get_property("textOutputMinLength")))
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let facet_min = store
            .get_property("minLength")
            .or_else(|| store.get_property("length"))
            .or_else(|| parent.and_then(|p| p.get_property("minLength").or_else(|| p.get_property("length"))))
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        toml.max(facet_min)
    };

    let escape_scheme = {
        let es_ref = store
            .get_property("escapeSchemeRef")
            .or_else(|| parent.and_then(|p| p.get_property("escapeSchemeRef")));
        if es_ref == Some("") {
            None
        } else {
            let escape_kind_str = store
                .get_property("escapeKind")
                .or_else(|| parent.and_then(|p| p.get_property("escapeKind")));
            let escape_char = store
                .get_property("escapeCharacter")
                .or_else(|| parent.and_then(|p| p.get_property("escapeCharacter")));
            let escape_block_start = store
                .get_property("escapeBlockStart")
                .or_else(|| parent.and_then(|p| p.get_property("escapeBlockStart")));

            if escape_kind_str.is_some() || escape_char.is_some() || escape_block_start.is_some() {
                let escape_kind = match escape_kind_str.unwrap_or("escapeCharacter") {
                    "escapeBlock" => EscapeKind::EscapeBlock,
                    _ => EscapeKind::EscapeCharacter,
                };
                let escape_character = escape_char.map(decode_dfdl_character_entities);
                let escape_escape_char_raw = store
                    .get_property("escapeEscapeCharacter")
                    .or_else(|| parent.and_then(|p| p.get_property("escapeEscapeCharacter")));
                let escape_escape_character = escape_escape_char_raw
                    .map(decode_dfdl_character_entities)
                    .filter(|s| !s.is_empty());
                let escape_block_start = escape_block_start.map(decode_dfdl_character_entities);
                let escape_block_end = store
                    .get_property("escapeBlockEnd")
                    .or_else(|| parent.and_then(|p| p.get_property("escapeBlockEnd")))
                    .map(decode_dfdl_character_entities);
                let extra_escaped_characters = store
                    .get_property("extraEscapedCharacters")
                    .or_else(|| parent.and_then(|p| p.get_property("extraEscapedCharacters")))
                    .map(|s| {
                        s.split_whitespace()
                            .flat_map(|item| decode_dfdl_character_entities(item).chars().collect::<Vec<_>>())
                            .collect()
                    })
                    .unwrap_or_default();
                let gen_block_str = store
                    .get_property("generateEscapeBlock")
                    .or_else(|| parent.and_then(|p| p.get_property("generateEscapeBlock")))
                    .unwrap_or("whenNeeded");
                let generate_escape_block = match gen_block_str {
                    "always" => GenerateEscapeBlock::Always,
                    _ => GenerateEscapeBlock::WhenNeeded,
                };
                Some(CompiledEscapeScheme {
                    escape_kind,
                    escape_character,
                    escape_escape_character,
                    escape_block_start,
                    escape_block_end,
                    extra_escaped_characters,
                    generate_escape_block,
                })
            } else {
                None
            }
        }
    };

    Ok(TextCommonProps {
        text_trim_kind,
        text_pad_kind,
        text_output_min_length,
        escape_scheme,
    })
}
