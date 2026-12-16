//! DFDL §13.2–§13.3: Properties Common to All Simple Types with Text Representation,
//! `dfdl:escapeScheme` (§13.2.1), and Bidirectional Support (§13.3).
//!
//! Normative reference: [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161), [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162).

use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock,
    TextJustification, TextPadKind, TextTrimKind,
};

use super::super::entities::decode_dfdl_character_entities;
use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Shared parser for DFDL text justification properties (§13.2).
pub(super) fn parse_justification(prop_name: &str, val_str: &str) -> DFDLResult<TextJustification> {
    match val_str {
        "left" => Ok(TextJustification::Left),
        "right" => Ok(TextJustification::Right),
        "center" => Ok(TextJustification::Center),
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
    pub escape_scheme_ref: Option<alloc::string::String>,
    pub text_bidi: Option<alloc::boxed::Box<crate::schema::ir::TextBidiProperties>>,
}

/// Resolves §13.3 `textBidi` check, §13.2 `textTrimKind` / `textPadKind` / `textOutputMinLength`,
/// and §13.2.1 `escapeScheme`.
pub(super) fn resolve_text_common(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<TextCommonProps> {
    let text_bidi = store.resolve_property(parent, "textBidi", "no");
    match text_bidi {
        "no" => {}
        "yes" => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: textBidi='yes' is not supported",
            ));
        }
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'textBidi'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

    let ttk_str = store.resolve_property(parent, "textTrimKind", "none");
    let text_trim_kind = match ttk_str {
        "none" => TextTrimKind::None,
        "padChar" => TextTrimKind::PadChar,
        _ => {
            let msg = alloc::format!("Schema Definition Error: Invalid textTrimKind property: {}", ttk_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let text_pad_kind = {
        let s = store.resolve_property(parent, PropertyKey::TextPadKind, "none");
        match s {
            "none" => TextPadKind::None,
            "padChar" => TextPadKind::PadChar,
            _ => {
                let msg = alloc::format!("Invalid textPadKind property: {}", s);
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    };

    // DFDL §13.2.1 / T2-P2-2: Resolve textOutputMinLength independently from XSD minLength/length facets.
    let text_output_min_length =
        match store.get_property_or_inherited(PropertyKey::TextOutputMinLength, parent) {
        Some(raw) => raw.trim().parse::<usize>().map_err(|_| {
            crate::error::DFDLError::new(
                crate::error::DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid textOutputMinLength value: {}",
                    raw
                ),
            )
        })?,
        None => 0,
    };

    let text_bidi_props = {
        let get_opt = |k: PropertyKey| -> Option<alloc::string::String> {
            store
                .get_property_or_inherited(k, parent)
                .map(alloc::string::String::from)
        };
        let text_ordering = get_opt(PropertyKey::TextBidiTextOrdering);
        let orientation = get_opt(PropertyKey::TextBidiOrientation);
        let symmetric = get_opt(PropertyKey::TextBidiSymmetric);
        let text_shaped = get_opt(PropertyKey::TextBidiTextShaped);
        let numeral_shapes = get_opt(PropertyKey::TextBidiNumeralShapes);
        if text_ordering.is_some()
            || orientation.is_some()
            || symmetric.is_some()
            || text_shaped.is_some()
            || numeral_shapes.is_some()
        {
            Some(alloc::boxed::Box::new(crate::schema::ir::TextBidiProperties {
                text_ordering,
                orientation,
                symmetric,
                text_shaped,
                numeral_shapes,
            }))
        } else {
            None
        }
    };

    let escape_scheme_ref = store
        .get_property_or_inherited(PropertyKey::EscapeSchemeRef, parent)
        .map(alloc::string::String::from);

    let escape_scheme = {
        let es_ref = escape_scheme_ref.as_deref();
        if es_ref == Some("") {
            None
        } else {
            let escape_kind_str = store.get_property_or_inherited(PropertyKey::EscapeKind, parent);
            let escape_char = store.get_property_or_inherited(PropertyKey::EscapeCharacter, parent);
            let escape_block_start =
                store.get_property_or_inherited(PropertyKey::EscapeBlockStart, parent);

            if escape_kind_str.is_some() || escape_char.is_some() || escape_block_start.is_some() {
                if escape_block_start.is_some() && escape_kind_str.is_none() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: escapeKind must be specified when escapeBlockStart is defined",
                    ));
                }
                let escape_kind = match escape_kind_str {
                    Some("escapeCharacter") | None => EscapeKind::EscapeCharacter,
                    Some("escapeBlock") => EscapeKind::EscapeBlock,
                    Some(other) => {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid value '{}' for property 'escapeKind'. Must be 'escapeCharacter' or 'escapeBlock'.",
                            other
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                };
                let resolve_escape_char_or_expr = |raw: &str| -> DFDLResult<(
                    alloc::string::String,
                    Option<alloc::boxed::Box<crate::expr::ast::ExprAst>>,
                )> {
                    match crate::expr::PropertySyntax::parse(raw) {
                        crate::expr::PropertySyntax::Expression(body) => {
                            let ast = crate::expr::parse_expr(body)?;
                            Ok((
                                alloc::string::String::from(raw),
                                Some(alloc::boxed::Box::new(ast)),
                            ))
                        }
                        crate::expr::PropertySyntax::Literal(lit) => {
                            Ok((decode_dfdl_character_entities(lit), None))
                        }
                        crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                            Err(crate::expr::PropertySyntax::unterminated_error(unterminated))
                        }
                    }
                };
                let (escape_character, escape_character_ast) = match escape_char
                    .map(resolve_escape_char_or_expr)
                    .transpose()?
                {
                    Some((s, ast)) => (Some(s), ast),
                    None => (None, None),
                };
                let escape_escape_char_raw =
                    store.get_property_or_inherited(PropertyKey::EscapeEscapeCharacter, parent);
                let (escape_escape_character, escape_escape_character_ast) =
                    match escape_escape_char_raw
                        .map(resolve_escape_char_or_expr)
                        .transpose()?
                    {
                        Some((s, ast)) if !s.is_empty() => (Some(s), ast),
                        _ => (None, None),
                    };
                let escape_block_start = escape_block_start.map(decode_dfdl_character_entities);
                let escape_block_end = store
                    .get_property_or_inherited(PropertyKey::EscapeBlockEnd, parent)
                    .map(decode_dfdl_character_entities);
                if escape_kind_str.is_some() {
                    match escape_kind {
                        EscapeKind::EscapeCharacter => {
                            if escape_character.as_deref().is_none_or(str::is_empty) {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: escapeCharacter must be defined and non-empty when escapeKind='escapeCharacter'",
                                ));
                            }
                        }
                        EscapeKind::EscapeBlock => {
                            if escape_block_start.as_deref().is_none_or(str::is_empty)
                                || escape_block_end.as_deref().is_none_or(str::is_empty)
                            {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: escapeBlockStart and escapeBlockEnd must be defined and non-empty when escapeKind='escapeBlock'",
                                ));
                            }
                        }
                    }
                }
                let extra_escaped_characters = store
                    .get_property_or_inherited(PropertyKey::ExtraEscapedCharacters, parent)
                    .map(|s| {
                        s.split_whitespace()
                            .flat_map(|item| decode_dfdl_character_entities(item).chars().collect::<Vec<_>>())
                            .collect()
                    })
                    .unwrap_or_default();
                let escape_policy_str =
                    store.resolve_property(parent, PropertyKey::EscapeCharacterPolicy, "all");
                let escape_character_policy = match escape_policy_str {
                    "all" => EscapeCharacterPolicy::All,
                    "delimiters" => EscapeCharacterPolicy::Delimiters,
                    other => {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid value '{}' for property 'escapeCharacterPolicy'. Must be 'all' or 'delimiters'.",
                            other
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                };
                let gen_block_str =
                    store.resolve_property(parent, PropertyKey::GenerateEscapeBlock, "whenNeeded");
                let generate_escape_block = match gen_block_str {
                    "always" => GenerateEscapeBlock::Always,
                    "whenNeeded" => GenerateEscapeBlock::WhenNeeded,
                    other => {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid value '{}' for property 'generateEscapeBlock'. Must be 'always' or 'whenNeeded'.",
                            other
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                };
                Some(CompiledEscapeScheme {
                    escape_kind,
                    escape_character_policy,
                    escape_character,
                    escape_character_ast,
                    escape_escape_character,
                    escape_escape_character_ast,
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
        escape_scheme_ref,
        text_bidi: text_bidi_props,
    })
}
