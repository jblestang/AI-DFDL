//! DFDL Character and Byte Entities (DFDL 1.0 §6.3.1, Appendix C & §13.2.1).
//!
//! Handles encoding, decoding, syntax validation, and character class restrictions
//! for DFDL String Literal properties.
//!
//! Normative reference: [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161), [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225), [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248).

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Validates whether a DFDL regular expression pattern is syntactically sound under Section 19.
pub(crate) fn is_valid_dfdl_regex(pat: &str) -> bool {
    crate::pattern::is_valid_dfdl_regex(pat)
}

pub(crate) fn is_string_literal_property(key: &str) -> bool {
    let norm_key = key.trim_start_matches("dfdl:");
    matches!(
        norm_key,
        "delimiter"
            | "initiator"
            | "terminator"
            | "separator"
            | "nilValue"
            | "textBooleanTrueRep"
            | "textBooleanFalseRep"
            | "textStandardDecimalSeparator"
            | "textStandardGroupingSeparator"
            | "textStandardExponentRep"
            | "textStandardInfinityRep"
            | "textInfinityRep"
            | "textStandardNaNRep"
            | "textStandardNanRep"
            | "textNanRep"
            | "textStandardZeroRep"
            | "escapeCharacter"
            | "escapeEscapeCharacter"
            | "extraEscapedCharacters"
            | "escapeBlockStart"
            | "escapeBlockEnd"
            | "textPadChar"
            | "textStringPadCharacter"
            | "textNumberPadCharacter"
            | "textBooleanPadCharacter"
            | "textCalendarPadCharacter"
            | "fillByte"
    )
}

pub(crate) fn property_allows_expressions(key: &str) -> bool {
    let norm_key = crate::expr::properties::keys::strip_property_prefix(key);
    norm_key == "delimiter"
        || crate::expr::properties::keys::PropertyKey::parse(norm_key)
            .is_some_and(|pk| pk.allows_expression())
}

pub(crate) fn property_forbids_literal_whitespace(key: &str) -> bool {
    let norm_key = key.trim_start_matches("dfdl:");
    matches!(
        norm_key,
        "escapeCharacter"
            | "escapeEscapeCharacter"
            | "escapeBlockStart"
            | "escapeBlockEnd"
            | "textPadChar"
            | "textStringPadCharacter"
            | "textNumberPadCharacter"
            | "textBooleanPadCharacter"
            | "textCalendarPadCharacter"
    )
}

pub(crate) fn is_standard_dfdl_entity_name(name: &str) -> bool {
    matches!(
        name,
        "ACK"
            | "BEL"
            | "BS"
            | "CAN"
            | "CR"
            | "DC1"
            | "DC2"
            | "DC3"
            | "DC4"
            | "DEL"
            | "DLE"
            | "EM"
            | "ENQ"
            | "EOT"
            | "ESC"
            | "ETB"
            | "ETX"
            | "FF"
            | "FS"
            | "GS"
            | "HT"
            | "LF"
            | "LS"
            | "NAK"
            | "NEL"
            | "NL"
            | "NUL"
            | "RS"
            | "SI"
            | "SO"
            | "SOH"
            | "SP"
            | "STX"
            | "SUB"
            | "SYN"
            | "US"
            | "VT"
            | "ES"
            | "WSP"
            | "WSP*"
            | "WSP+"
            | "NBSP"
    )
}

pub(crate) fn is_single_character_property(key: &str) -> bool {
    let norm_key = key.trim_start_matches("dfdl:");
    matches!(
        norm_key,
        "textStringPadCharacter"
            | "textNumberPadCharacter"
            | "textBooleanPadCharacter"
            | "textCalendarPadCharacter"
            | "textPadChar"
            | "textStandardGroupingSeparator"
            | "textStandardDecimalSeparator"
            | "escapeCharacter"
            | "escapeEscapeCharacter"
    )
}

pub(crate) fn is_character_class_entity(entity: &str) -> bool {
    matches!(entity, "NL" | "WSP" | "WSP*" | "WSP+" | "ES")
}

pub(crate) fn property_disallows_character_classes(key: &str) -> bool {
    let norm = key.trim_start_matches("dfdl:");
    is_single_character_property(norm)
        || norm == "extraEscapedCharacters"
        || matches!(
            norm,
            "textStandardExponentRep"
                | "textStandardNaNRep"
                | "textStandardNanRep"
                | "textNanRep"
                | "textStandardInfinityRep"
                | "textInfinityRep"
                | "textBooleanTrueRep"
                | "textBooleanFalseRep"
                | "escapeBlockStart"
                | "escapeBlockEnd"
                | "fillByte"
        )
}

/// Validates DFDL entities in a schema property string, parsing expression syntax first
/// when `key` permits DFDL expressions.
pub(crate) fn validate_dfdl_property_entities(key: &str, value: &str) -> DFDLResult<()> {
    if !is_string_literal_property(key) {
        return Ok(());
    }
    // Only properties whose DFDL type includes "DFDL Expression" treat `{...}` as an expression.
    let literal: &str = if property_allows_expressions(key) {
        match crate::expr::PropertySyntax::parse(value) {
            crate::expr::PropertySyntax::Expression(_) => return Ok(()),
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
            }
            crate::expr::PropertySyntax::Literal(lit) => lit,
        }
    } else {
        value
    };
    validate_dfdl_property_entities_evaluated(key, literal)
}

/// Validates DFDL entities in an already-evaluated (literal) property value without
/// re-parsing `{...}` expression syntax.
pub(crate) fn validate_dfdl_property_entities_evaluated(key: &str, literal: &str) -> DFDLResult<()> {
    validate_dfdl_property_entities_evaluated_inner(key, literal, true)
}

fn validate_dfdl_property_entities_evaluated_inner(
    key: &str,
    literal: &str,
    check_single_char: bool,
) -> DFDLResult<()> {
    if !is_string_literal_property(key) {
        return Ok(());
    }
    let value = literal;
    if property_forbids_literal_whitespace(key) && literal.chars().any(|c| c.is_ascii_whitespace())
    {
        let msg = alloc::format!(
            "Schema Definition Error: The string ({}) must not contain any whitespace in property '{}' or escapeScheme. Use DFDL Entities for whitespace characters. (Value is not facet-valid with respect to NonEmptyStringLiteral)",
            value, key
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    if literal.as_bytes().iter().any(|&b| b < 0x20 && b != b'\t' && b != b'\r' && b != b'\n') {
        if let Some(&b) = literal
            .as_bytes()
            .iter()
            .find(|&&b| b < 0x20 && b != b'\t' && b != b'\r' && b != b'\n')
        {
            let msg = alloc::format!(
                "Schema Definition Error: Control character (0x{:02X}) not allowed directly in property '{}'. Use DFDL entities.",
                b, key
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    let norm_key = key.trim_start_matches("dfdl:");
    let invalid_entity_err = |entity: &str, err_offset: usize| -> DFDLError {
        let tok_start = literal
            .get(..err_offset)
            .and_then(|s| s.rfind(char::is_whitespace))
            .map_or(0, |ws| ws.saturating_add(1));
        let tok_end = err_offset.saturating_add(
            literal
                .get(err_offset..)
                .and_then(|s| s.find(char::is_whitespace))
                .unwrap_or_else(|| literal.len().saturating_sub(err_offset)),
        );
        let token_ctx = literal.get(tok_start..tok_end).unwrap_or(literal);
        let msg = alloc::format!(
            "Schema Definition Error: Invalid DFDL Entity (%{};) found in \"{}\" (property '{}')",
            entity, token_ctx, key
        );
        DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
    };
    let mut byte_cursor = 0usize;
    for tok in super::entity_parser::parse_entity_tokens(literal) {
        match tok {
            super::entity_parser::RawEntityToken::Plain(s) => {
                byte_cursor = byte_cursor.saturating_add(s.len());
            }
            super::entity_parser::RawEntityToken::EscapedPercent
            | super::entity_parser::RawEntityToken::EscapedComma => {
                byte_cursor = byte_cursor.saturating_add(2);
            }
            super::entity_parser::RawEntityToken::Named(entity) => {
                let err_pos = byte_cursor;
                byte_cursor = byte_cursor.saturating_add(entity.len()).saturating_add(2);
                if property_disallows_character_classes(key) && is_character_class_entity(entity) {
                    let msg = alloc::format!(
                        "Schema Definition Error: {} contains disallowed character class(es): %{};",
                        key, entity
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if norm_key == "textStandardZeroRep" && entity == "NL" {
                    let msg = alloc::format!(
                        "Schema Definition Error: {} contains disallowed character class(es): %{};",
                        key, entity
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if norm_key == "separator" && entity == "ES" {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Separator contains disallowed %ES;",
                    ));
                }
                if !is_standard_dfdl_entity_name(entity) {
                    return Err(invalid_entity_err(entity, err_pos));
                }
            }
            tok @ (super::entity_parser::RawEntityToken::HexChar { raw_body, .. }
            | super::entity_parser::RawEntityToken::DecChar { raw_body, .. }) => {
                let err_pos = byte_cursor;
                byte_cursor = byte_cursor.saturating_add(raw_body.len()).saturating_add(2);
                if tok.decode_char(false).is_none() {
                    return Err(invalid_entity_err(raw_body, err_pos));
                }
            }
            super::entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                byte_cursor = byte_cursor.saturating_add(raw_body.len()).saturating_add(2);
                let allows_byte_entity = matches!(
                    norm_key,
                    "fillByte"
                        | "nilValue"
                        | "delimiter"
                        | "initiator"
                        | "terminator"
                        | "separator"
                        | "textStringPadCharacter"
                        | "textNumberPadCharacter"
                        | "textBooleanPadCharacter"
                        | "textCalendarPadCharacter"
                        | "textPadChar"
                );
                if !allows_byte_entity {
                    let msg = alloc::format!(
                        "Schema Definition Error: DFDL Byte Entity (%{};) is not allowed in property '{}'",
                        raw_body, key
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            super::entity_parser::RawEntityToken::DanglingPercent { offset } => {
                let rest = literal.get(offset..).unwrap_or("");
                if let Some(semi_pos) = rest.find(';') {
                    let entity = rest.get(1..semi_pos).unwrap_or("");
                    return Err(invalid_entity_err(entity, offset));
                }
                let bad_tok = rest
                    .get(1..)
                    .unwrap_or("")
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid DFDL Entity (%) found in property '{}' ({}) (use %% for literal percent)",
                    key, bad_tok
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    // DFDL §6.3.1.4: within a single DFDL string literal (whitespace-separated token),
    // raw byte entities (%#rXX;) cannot be combined with any other text or character entity.
    for tok in literal.split_whitespace() {
        let mut has_raw_byte = false;
        let mut has_non_raw = false;
        for item in super::entity_parser::parse_entity_tokens(tok) {
            match item {
                super::entity_parser::RawEntityToken::RawByte { .. } => has_raw_byte = true,
                _ => has_non_raw = true,
            }
        }
        if has_raw_byte && has_non_raw {
            let msg = alloc::format!(
                "Schema Definition Error: Raw byte entities (%#rXX;) cannot be mixed with other characters or entities in a DFDL string literal: '{}' (property '{}')",
                tok, key
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    if key.trim_start_matches("dfdl:") == "separator"
        && literal
            .split_whitespace()
            .any(crate::kernel::shared::delimiters::delim_token_matches_empty)
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Separator contains disallowed standalone %WSP*;",
        ));
    }
    if key.trim_start_matches("dfdl:") == "extraEscapedCharacters" {
        // Each whitespace-separated item must denote exactly one character.
        for item in literal.split_whitespace() {
            if decode_dfdl_character_entities(item).chars().count() != 1 {
                let msg = alloc::format!(
                    "Schema Definition Error: Length of string must be exactly 1 character for each item of property '{}', got '{}'",
                    key, item
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    if check_single_char && is_single_character_property(key) {
        let norm_key = key.trim_start_matches("dfdl:");
        let decoded = decode_dfdl_character_entities(literal);
        if norm_key == "escapeEscapeCharacter" && decoded.is_empty() {
            // Allowed per DFDL §13.2.1 Table 41: empty string disables escape-escaping
        } else if decoded.chars().count() != 1 {
            let reason = if decoded.is_empty() {
                "cannot be empty"
            } else {
                "cannot have more than one character"
            };
            let msg = alloc::format!(
                "Schema Definition Error: Length of string must be exactly 1 character for {} ({}), got '{}'",
                key, reason, value
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    Ok(())
}

/// Parses an exact DFDL single raw byte entity `%#rXX;` (two hex digits) into its byte value.
pub fn parse_raw_byte_entity(s: &str) -> Option<u8> {
    let hex = s.strip_prefix("%#r")?.strip_suffix(';')?;
    if hex.len() == 2 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        u8::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}

/// Decodes a `text*PadCharacter` property value, preserving an exact `%#rXX;` raw byte entity
/// verbatim so callers handle it at the raw byte level rather than via character decoding.
pub fn decode_pad_character(raw: &str) -> String {
    if parse_raw_byte_entity(raw).is_some() {
        String::from(raw)
    } else {
        decode_dfdl_character_entities(raw)
    }
}

/// Decodes DFDL character entities into standard Unicode characters.
pub fn decode_dfdl_character_entities(val: &str) -> String {
    if !val.contains('%') {
        return String::from(val);
    }
    let mut out = String::with_capacity(val.len());
    for tok in super::entity_parser::parse_entity_tokens(val) {
        match tok {
            super::entity_parser::RawEntityToken::Plain(s) => out.push_str(s),
            super::entity_parser::RawEntityToken::EscapedPercent => out.push('%'),
            super::entity_parser::RawEntityToken::EscapedComma => out.push_str("%,"),
            super::entity_parser::RawEntityToken::DanglingPercent { .. } => out.push('%'),
            super::entity_parser::RawEntityToken::Named("ES") => {}
            super::entity_parser::RawEntityToken::Named("NL") => out.push('\n'),
            super::entity_parser::RawEntityToken::Named(name) => {
                if let Some(ch) = super::entity_parser::lookup_named_single_char_entity(name) {
                    out.push(ch);
                } else {
                    out.push('%');
                    out.push_str(name);
                    out.push(';');
                }
            }
            tok @ (super::entity_parser::RawEntityToken::HexChar { raw_body, .. }
            | super::entity_parser::RawEntityToken::DecChar { raw_body, .. }) => {
                if let Some(ch) = tok.decode_char(true) {
                    out.push(ch);
                } else {
                    out.push('%');
                    out.push_str(raw_body);
                    out.push(';');
                }
            }
            super::entity_parser::RawEntityToken::RawByte { byte, .. } => {
                out.push(byte as char);
            }
        }
    }
    out
}

/// Returns whether `s` contains at least one non-escaped DFDL character entity (`%...;`).
pub fn has_dfdl_entities(s: &str) -> bool {
    if !s.contains('%') {
        return false;
    }
    for tok in super::entity_parser::parse_entity_tokens(s) {
        match tok {
            super::entity_parser::RawEntityToken::Named(name) => {
                if matches!(name, "WSP" | "WSP*" | "WSP+" | "ES" | "NL")
                    || super::entity_parser::lookup_named_single_char_entity(name).is_some()
                {
                    return true;
                }
            }
            super::entity_parser::RawEntityToken::RawByte { .. } => return true,
            tok if tok.decode_char(true).is_some() => return true,
            _ => {}
        }
    }
    false
}

/// Validates that `val` contains only `%%` and single-character DFDL entities allowed by
/// `dfdl:decodeDFDLEntities` (§18.5.3), rejecting `%ES;`, `%NL;`, `%WSP*;`, `%#rXX;`, and unknown entities.
pub fn validate_decode_dfdl_entities(val: &str) -> DFDLResult<()> {
    if !val.contains('%') {
        return Ok(());
    }
    for tok in super::entity_parser::parse_entity_tokens(val) {
        match tok {
            super::entity_parser::RawEntityToken::Plain(_)
            | super::entity_parser::RawEntityToken::EscapedPercent
            | super::entity_parser::RawEntityToken::EscapedComma => {}
            super::entity_parser::RawEntityToken::Named(ent) => {
                if super::entity_parser::lookup_named_single_char_entity(ent).is_none() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                            ent
                        ),
                    ));
                }
            }
            tok @ (super::entity_parser::RawEntityToken::HexChar { raw_body, .. }
            | super::entity_parser::RawEntityToken::DecChar { raw_body, .. }) => {
                if tok.decode_char(true).is_none() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                            raw_body
                        ),
                    ));
                }
            }
            super::entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                        raw_body
                    ),
                ));
            }
            super::entity_parser::RawEntityToken::DanglingPercent { offset } => {
                let rest = val.get(offset..).unwrap_or("");
                if let Some(semi) = rest.find(';') {
                    let ent = rest.get(1..semi).unwrap_or("");
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                            ent
                        ),
                    ));
                }
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Unterminated DFDL character entity in '{}'",
                        val
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Decodes DFDL character entities inside TDML document text parts, failing on invalid
/// numeric hex (`%#x...;` / `%#X...;`) or decimal (`%#...;`) entity references.
pub fn decode_tdml_dfdl_entities(text: &str) -> DFDLResult<String> {
    if !text.contains('%') {
        return Ok(String::from(text));
    }
    let mut out = String::with_capacity(text.len());
    for tok in super::entity_parser::parse_entity_tokens(text) {
        match tok {
            super::entity_parser::RawEntityToken::Plain(s) => out.push_str(s),
            super::entity_parser::RawEntityToken::EscapedPercent => out.push('%'),
            super::entity_parser::RawEntityToken::EscapedComma => out.push_str("%,"),
            super::entity_parser::RawEntityToken::DanglingPercent { .. } => out.push('%'),
            super::entity_parser::RawEntityToken::Named("ES") => {}
            super::entity_parser::RawEntityToken::Named("NL") => out.push('\n'),
            super::entity_parser::RawEntityToken::Named(name) => {
                if let Some(ch) = super::entity_parser::lookup_named_single_char_entity(name) {
                    out.push(ch);
                } else if name.starts_with("#x") || name.starts_with("#X") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("TDML Error: invalid numeric hex entity '%{};'", name),
                    ));
                } else if name.starts_with('#') {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("TDML Error: invalid numeric decimal entity '%{};'", name),
                    ));
                } else {
                    out.push('%');
                    out.push_str(name);
                    out.push(';');
                }
            }
            super::entity_parser::RawEntityToken::HexChar {
                digits, raw_body, ..
            } => {
                let code = u32::from_str_radix(digits, 16)
                    .ok()
                    .and_then(core::char::from_u32)
                    .ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!("TDML Error: invalid numeric hex entity '%{};'", raw_body),
                        )
                    })?;
                out.push(code);
            }
            super::entity_parser::RawEntityToken::DecChar {
                digits,
                raw_body,
                has_d_prefix,
            } => {
                if has_d_prefix {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "TDML Error: invalid numeric decimal entity '%{};'",
                            raw_body
                        ),
                    ));
                }
                let code = digits
                    .parse::<u32>()
                    .ok()
                    .and_then(core::char::from_u32)
                    .ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "TDML Error: invalid numeric decimal entity '%{};'",
                                raw_body
                            ),
                        )
                    })?;
                out.push(code);
            }
            super::entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "TDML Error: invalid numeric decimal entity '%{};'",
                        raw_body
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// Encodes special characters and control characters into DFDL character entity references (DFDL §6.3.1, §18.5.3).
pub fn encode_dfdl_character_entities(val: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < val.len() {
        let rest = val.get(i..).unwrap_or("");
        if rest.starts_with("\r\n") {
            out.push_str("%CR;%LF;");
            i = i.saturating_add(2);
            continue;
        }
        let ch = match rest.chars().next() {
            Some(c) => c,
            None => break,
        };
        match ch {
            '%' => out.push_str("%%"),
            ' ' => out.push_str("%SP;"),
            '\r' => out.push_str("%CR;"),
            '\n' => out.push_str("%LF;"),
            '\u{0085}' => out.push_str("%NEL;"),
            '\u{2028}' => out.push_str("%LS;"),
            '\0' => out.push_str("%NUL;"),
            '\t' => out.push_str("%HT;"),
            '\x7F' => out.push_str("%DEL;"),
            '\x1B' => out.push_str("%ESC;"),
            '\x07' => out.push_str("%BEL;"),
            '\x08' => out.push_str("%BS;"),
            '\x0C' => out.push_str("%FF;"),
            '\x0B' => out.push_str("%VT;"),
            '\x18' => out.push_str("%CAN;"),
            '\x06' => out.push_str("%ACK;"),
            '\x15' => out.push_str("%NAK;"),
            '\x05' => out.push_str("%ENQ;"),
            '\x04' => out.push_str("%EOT;"),
            '\x03' => out.push_str("%ETX;"),
            '\x02' => out.push_str("%STX;"),
            '\x01' => out.push_str("%SOH;"),
            '\x0E' => out.push_str("%SO;"),
            '\x0F' => out.push_str("%SI;"),
            '\x16' => out.push_str("%SYN;"),
            '\x17' => out.push_str("%ETB;"),
            '\x19' => out.push_str("%EM;"),
            '\x1A' => out.push_str("%SUB;"),
            '\x1C' => out.push_str("%FS;"),
            '\x1D' => out.push_str("%GS;"),
            '\x1E' => out.push_str("%RS;"),
            '\x1F' => out.push_str("%US;"),
            '\x10' => out.push_str("%DLE;"),
            '\x11' => out.push_str("%DC1;"),
            '\x12' => out.push_str("%DC2;"),
            '\x13' => out.push_str("%DC3;"),
            '\x14' => out.push_str("%DC4;"),
            c if c.is_control() => {
                use core::fmt::Write;
                let _ = write!(out, "%#x{:02X};", c as u32);
            }
            c => out.push(c),
        }
        i = i.saturating_add(ch.len_utf8());
    }
    out
}

/// Unicode-aware case-insensitive string equality (ASCII fast path + Unicode lowercase fallback).
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

/// Validates and decodes an already-evaluated runtime DFDL number separator or exponent property.
pub(crate) fn decode_and_validate_runtime_number_prop(
    prop_name: &str,
    raw: &str,
    require_single_char: bool,
) -> DFDLResult<String> {
    validate_dfdl_property_entities_evaluated(prop_name, raw)?;
    let decoded = decode_dfdl_character_entities(raw);
    if require_single_char && decoded.chars().count() != 1 {
        let reason = if decoded.is_empty() {
            "cannot be empty"
        } else {
            "cannot have more than one character"
        };
        let msg = alloc::format!(
            "Schema Definition Error: Length of string must be exactly 1 character ({}) for {}, got '{}'",
            reason, prop_name, raw
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    Ok(decoded)
}

/// Returns `true` when fixed-length `textBooleanTrueRep`/`textBooleanFalseRep` tokens must have
/// equal lengths (explicit/implicit length without both padding and trimming enabled, §13.9).
/// Returns `true` if a text boolean requires equal length for true and false representations.
pub(crate) fn text_boolean_requires_equal_length_from_framing(
    framing: &crate::schema::semantic::FramingPlan,
) -> bool {
    matches!(
        framing.length_kind,
        crate::schema::common::LengthKind::Explicit | crate::schema::common::LengthKind::Implicit
    ) && (framing.text_pad_kind == crate::schema::common::TextPadKind::None
        || framing.text_trim_kind == crate::schema::common::TextTrimKind::None)
}

#[cfg(test)]
pub(crate) fn text_boolean_requires_equal_length(
    props: &crate::schema::ir::ResolvedProperties,
) -> bool {
    matches!(
        props.length_kind,
        crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Implicit
    ) && (props.text_pad_kind == crate::schema::ir::TextPadKind::None
        || props.text_trim_kind == crate::schema::ir::TextTrimKind::None)
}

/// Validates and decodes `textBooleanTrueRep` and `textBooleanFalseRep` tokens (DFDL §13.9).
pub(crate) fn validate_and_decode_text_boolean_reps(
    true_raw: Option<&str>,
    false_raw: Option<&str>,
    ignore_case: bool,
    enforce_equal_length: bool,
    length_in_chars: bool,
    encoding: &crate::encoding::EncodingKind,
) -> DFDLResult<(alloc::vec::Vec<String>, alloc::vec::Vec<String>)> {
    let tr = true_raw.ok_or_else(|| {
        DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Property textBooleanTrueRep is not defined.",
        )
    })?;
    let fr = false_raw.ok_or_else(|| {
        DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Property textBooleanFalseRep is not defined.",
        )
    })?;
    validate_dfdl_property_entities_evaluated("textBooleanTrueRep", tr)?;
    validate_dfdl_property_entities_evaluated("textBooleanFalseRep", fr)?;

    let tr_tokens: alloc::vec::Vec<String> = tr
        .split_whitespace()
        .map(decode_dfdl_character_entities)
        .filter(|s| !s.is_empty())
        .collect();
    if tr_tokens.is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:textBooleanTrueRep cannot be empty",
        ));
    }
    let fr_tokens: alloc::vec::Vec<String> = fr
        .split_whitespace()
        .map(decode_dfdl_character_entities)
        .filter(|s| !s.is_empty())
        .collect();
    if fr_tokens.is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:textBooleanFalseRep cannot be empty",
        ));
    }
    for t_tok in &tr_tokens {
        for f_tok in &fr_tokens {
            let overlap = if ignore_case {
                eq_ignore_case(t_tok, f_tok)
            } else {
                t_tok == f_tok
            };
            if overlap {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep cannot contain identical token '{}'",
                    t_tok
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    if enforce_equal_length {
        let measure = |tok: &str| -> usize {
            if length_in_chars {
                tok.chars().count()
            } else {
                encoding.encode_text_string(tok).len()
            }
        };
        if let Some(first_len) = tr_tokens.first().map(|t| measure(t)) {
            if tr_tokens
                .iter()
                .chain(fr_tokens.iter())
                .any(|tok| measure(tok) != first_len)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep must have the same length",
                ));
            }
        }
    }
    Ok((tr_tokens, fr_tokens))
}
