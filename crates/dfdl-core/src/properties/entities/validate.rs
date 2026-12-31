//! DFDL string-literal property classification and entity validation rules.

extern crate alloc;

use super::codec::decode_dfdl_character_entities;
use crate::error::{DFDLError, DFDLResult};
use crate::properties::entity_parser;

/// Returns `true` if `key` names a DFDL property whose value syntax is a DFDL String Literal
/// (or whitespace-separated list of DFDL String Literals) subject to entity validation.
///
/// Accepts both bare property names (e.g., `"initiator"`) and `dfdl:`-prefixed names
/// (e.g., `"dfdl:initiator"`). Also recognizes legacy/alias names such as `textInfinityRep`,
/// `textStandardNanRep`, `textNanRep`, and `textPadChar`.
///
/// # Arguments
/// - `key`: Schema property attribute or element name.
///
/// # Returns
/// `true` when `key` requires DFDL string literal / entity validation; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
pub(crate) fn is_string_literal_property(key: &str) -> bool {
    // Normalize optional `dfdl:` namespace prefix before matching property names.
    let norm_key = key.trim_start_matches("dfdl:");
    matches!(
        norm_key,
        // Framing delimiters and nil value representations (DFDL §12.2, §13.15).
        "delimiter"
            | "initiator"
            | "terminator"
            | "separator"
            | "nilValue"
            // Text boolean representations (DFDL §13.9).
            | "textBooleanTrueRep"
            | "textBooleanFalseRep"
            // Text number formatting and special value representations (DFDL §13.6).
            | "textStandardDecimalSeparator"
            | "textStandardGroupingSeparator"
            | "textStandardExponentRep"
            | "textStandardInfinityRep"
            | "textInfinityRep"
            | "textStandardNaNRep"
            | "textStandardNanRep"
            | "textNanRep"
            | "textStandardZeroRep"
            // Escape scheme characters and block delimiters (DFDL §13.2.1).
            | "escapeCharacter"
            | "escapeEscapeCharacter"
            | "extraEscapedCharacters"
            | "escapeBlockStart"
            | "escapeBlockEnd"
            // Padding characters and binary fill byte (DFDL §13.2, §13.3).
            | "textPadChar"
            | "textStringPadCharacter"
            | "textNumberPadCharacter"
            | "textBooleanPadCharacter"
            | "textCalendarPadCharacter"
            | "fillByte"
    )
}

/// Returns `true` if `key` is typed in DFDL 1.0 to accept a dynamic `{...}` DFDL Expression
/// in addition to a static string literal.
///
/// Strips any namespace prefix via `keys::strip_property_prefix` and checks `PropertyKey::allows_expression`,
/// with an explicit allowance for the synthetic `"delimiter"` key used internally.
///
/// # Arguments
/// - `key`: Schema property name (with or without `dfdl:` prefix).
///
/// # Returns
/// `true` when `{...}` values on `key` should be parsed as DFDL expressions.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
#[doc(hidden)]
pub fn property_allows_expressions(key: &str) -> bool {
    // Strip property namespace prefix consistently with the property key registry.
    let norm_key = crate::properties::keys::strip_property_prefix(key);
    norm_key == "delimiter"
        || crate::properties::keys::PropertyKey::parse(norm_key)
            .is_some_and(|pk| pk.allows_expression())
}

/// Returns `true` if `key` forbids literal ASCII whitespace characters in its string value.
///
/// Escape scheme properties and pad-character properties require whitespace characters to be
/// expressed via DFDL entities (e.g., `%SP;`, `%HT;`) rather than raw whitespace, matching
/// the `NonEmptyStringLiteral` XML Schema facet in the DFDL schema-for-DFDL.
///
/// # Arguments
/// - `key`: Schema property name (with or without `dfdl:` prefix).
///
/// # Returns
/// `true` when any raw ASCII whitespace in the property value must trigger a Schema Definition Error.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
pub(crate) fn property_forbids_literal_whitespace(key: &str) -> bool {
    let norm_key = key.trim_start_matches("dfdl:");
    matches!(
        norm_key,
        // Escape scheme tokens cannot contain unencoded whitespace.
        "escapeCharacter"
            | "escapeEscapeCharacter"
            | "escapeBlockStart"
            | "escapeBlockEnd"
            // Single-character padding properties cannot contain unencoded whitespace.
            | "textPadChar"
            | "textStringPadCharacter"
            | "textNumberPadCharacter"
            | "textBooleanPadCharacter"
            | "textCalendarPadCharacter"
    )
}

/// Returns `true` if `name` is one of the 42 standard named DFDL character or character-class
/// entities defined in DFDL 1.0 §6.3.1 / Appendix C (without the surrounding `%` and `;`).
///
/// Includes all 37 single-character named entities (ASCII C0 controls, `SP`, `DEL`, `NEL`, `LS`,
/// `NBSP`) plus the 5 character-class / empty entities (`ES`, `NL`, `WSP`, `WSP*`, `WSP+`).
/// Comparison is case-sensitive as required by DFDL 1.0.
///
/// # Arguments
/// - `name`: Entity identifier between `%` and `;` (e.g., `"SP"`, `"WSP*"`, `"NUL"`).
///
/// # Returns
/// `true` if `name` is a normative DFDL named entity; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub(crate) fn is_standard_dfdl_entity_name(name: &str) -> bool {
    matches!(
        name,
        // Standard ASCII C0 control entities, space, DEL, NEL, LS, and NBSP (alphabetical).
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
            // Empty-string and multi-character whitespace class entities.
            | "ES"
            | "WSP"
            | "WSP*"
            | "WSP+"
            | "NBSP"
    )
}

/// Returns `true` if `key` is restricted to a single decoded Unicode character in DFDL 1.0
/// (with the `escapeEscapeCharacter` empty-string exception handled by the validator).
///
/// Covers padding characters (`text*PadCharacter`), text number separators, and escape characters.
///
/// # Arguments
/// - `key`: Schema property name (with or without `dfdl:` prefix).
///
/// # Returns
/// `true` when the property value must decode to a single character.
///
/// # Normative References
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
pub(crate) fn is_single_character_property(key: &str) -> bool {
    let norm_key = key.trim_start_matches("dfdl:");
    matches!(
        norm_key,
        // Padding properties (one character).
        "textStringPadCharacter"
            | "textNumberPadCharacter"
            | "textBooleanPadCharacter"
            | "textCalendarPadCharacter"
            | "textPadChar"
            // Text number separator characters.
            | "textStandardGroupingSeparator"
            | "textStandardDecimalSeparator"
            // Escape scheme single-character properties.
            | "escapeCharacter"
            | "escapeEscapeCharacter"
    )
}

/// Returns `true` if `entity` is one of the five DFDL character-class or empty-string entities
/// (`NL`, `WSP`, `WSP*`, `WSP+`, `ES`) rather than a fixed single-character entity.
///
/// These entities represent sets or zero-length matches and are therefore prohibited in
/// single-character or non-delimiter properties under DFDL 1.0 §6.3.1.
///
/// # Arguments
/// - `entity`: Entity name without surrounding `%` and `;`.
///
/// # Returns
/// `true` for `"NL"`, `"WSP"`, `"WSP*"`, `"WSP+"`, and `"ES"`; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub(crate) fn is_character_class_entity(entity: &str) -> bool {
    matches!(entity, "NL" | "WSP" | "WSP*" | "WSP+" | "ES")
}

/// Returns `true` if `key` forbids all character-class entities (`%NL;`, `%WSP;`, `%WSP*;`, `%WSP+;`, `%ES;`).
///
/// Includes all single-character properties, `extraEscapedCharacters`, text number/boolean
/// representation strings, escape block boundaries, and `fillByte`. Delimiter properties
/// (`initiator`, `terminator`, `separator`, `nilValue`) and `textStandardZeroRep` have more
/// specialized rules enforced directly in `validate_dfdl_property_entities_evaluated_inner`.
///
/// # Arguments
/// - `key`: Schema property name (with or without `dfdl:` prefix).
///
/// # Returns
/// `true` when any character-class entity in `key` must be rejected.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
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
///
/// Non-string-literal properties are ignored and return `Ok(())`. When `key` allows
/// expressions and `value` parses as a valid `{...}` expression, validation succeeds
/// immediately and is deferred until runtime evaluation via
/// `validate_dfdl_property_entities_evaluated`. Unterminated `{...` expressions fail
/// immediately with the expression parser's diagnostic error.
///
/// # Arguments
/// - `key`: Schema property name (with or without `dfdl:` prefix).
/// - `value`: Raw attribute/element text from the DFDL schema.
///
/// # Returns
/// `Ok(())` if `key` is not a string-literal property, holds a valid `{...}` expression, or
/// contains only valid DFDL entities for `key`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` (or expression syntax error) if `value` contains
/// an unterminated expression, forbidden whitespace/control characters, disallowed entity classes,
/// or malformed entity syntax.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
#[doc(hidden)]
pub fn validate_dfdl_property_entities(key: &str, value: &str) -> DFDLResult<()> {
    // Non-string-literal properties (enums, integers, QNames, etc.) do not use DFDL entities.
    if !is_string_literal_property(key) {
        return Ok(());
    }
    // Only properties whose DFDL type includes "DFDL Expression" treat `{...}` as an expression.
    let literal: &str = if property_allows_expressions(key) {
        match crate::properties::PropertySyntax::parse(value) {
            // Defer entity checks to runtime once the expression evaluates to a string.
            crate::properties::PropertySyntax::Expression(_) => return Ok(()),
            // Surface missing closing `}` as a schema definition error immediately.
            crate::properties::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(crate::properties::PropertySyntax::unterminated_error(
                    unterminated,
                ));
            }
            // Escaped `{{` or plain literal text: validate the unescaped literal directly.
            crate::properties::PropertySyntax::Literal(lit) => lit,
        }
    } else {
        value
    };
    validate_dfdl_property_entities_evaluated(key, literal)
}

/// Validates DFDL entities in an already-evaluated (literal) property value without
/// re-parsing `{...}` expression syntax.
///
/// Used both for static literals after `PropertySyntax::parse` and for runtime-evaluated
/// property expressions. Delegates to `validate_dfdl_property_entities_evaluated_inner` with
/// single-character length enforcement enabled.
///
/// # Arguments
/// - `key`: Schema property name (with or without `dfdl:` prefix).
/// - `literal`: Evaluated property string value.
///
/// # Returns
/// `Ok(())` when all entity and length constraints for `key` are satisfied.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` on invalid entities, disallowed character classes
/// or raw bytes, forbidden whitespace/control bytes, or invalid token lengths.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
pub fn validate_dfdl_property_entities_evaluated(key: &str, literal: &str) -> DFDLResult<()> {
    validate_dfdl_property_entities_evaluated_inner(key, literal, true)
}

/// Core implementation of DFDL string-literal entity validation for an evaluated `literal`.
///
/// Checks in order:
/// 1. Literal ASCII whitespace ban on escape-scheme and pad-character properties.
/// 2. Raw ASCII C0 control character ban (excluding XML whitespace `\t`, `\r`, `\n`).
/// 3. Per-token entity syntax, disallowed character classes (`%NL;`, `%ES;`, `%WSP*;`, etc.),
///    numeric character reference validity (`%#x...;`, `%#...;`), raw-byte property eligibility,
///    and dangling `%` detection.
/// 4. DFDL §6.3.1.4 prohibition on mixing `%#rXX;` raw byte entities with any other token within
///    a single whitespace-separated item.
/// 5. `separator` prohibition on standalone `%WSP*;` / empty-matching alternatives.
/// 6. `extraEscapedCharacters` per-item single-character rule and `is_single_character_property`
///    decoded length check (when `check_single_char` is `true`).
///
/// # Arguments
/// - `key`: Schema property name (with or without `dfdl:` prefix).
/// - `literal`: Evaluated string literal value to validate.
/// - `check_single_char`: When `true`, enforces the 1-character length rule for single-char properties.
///
/// # Returns
/// `Ok(())` if `literal` passes all DFDL entity and property-specific checks.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` with context describing the offending token or byte.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
fn validate_dfdl_property_entities_evaluated_inner(
    key: &str,
    literal: &str,
    check_single_char: bool,
) -> DFDLResult<()> {
    // Guard: ignore properties that are not DFDL String Literals.
    if !is_string_literal_property(key) {
        return Ok(());
    }
    let value = literal;
    // Reject raw ASCII whitespace in properties requiring entity-encoded whitespace (`%SP;`, etc.).
    if property_forbids_literal_whitespace(key) && literal.chars().any(|c| c.is_ascii_whitespace())
    {
        let msg = alloc::format!(
            "Schema Definition Error: The string ({}) must not contain any whitespace in property '{}' or escapeScheme. Use DFDL Entities for whitespace characters. (Value is not facet-valid with respect to NonEmptyStringLiteral)",
            value, key
        );
        return Err(DFDLError::sde(crate::SdeKind::InvalidEscapeScheme, &msg));
    }
    // Reject raw ASCII C0 control bytes (< 0x20) other than XML-permitted `\t`, `\r`, `\n`.
    if literal
        .as_bytes()
        .iter()
        .any(|&b| b < 0x20 && b != b'\t' && b != b'\r' && b != b'\n')
    {
        if let Some(&b) = literal
            .as_bytes()
            .iter()
            .find(|&&b| b < 0x20 && b != b'\t' && b != b'\r' && b != b'\n')
        {
            let msg = alloc::format!(
                "Schema Definition Error: Control character (0x{:02X}) not allowed directly in property '{}'. Use DFDL entities.",
                b, key
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
    }
    let norm_key = key.trim_start_matches("dfdl:");
    // Helper closure extracting the surrounding whitespace-delimited token for diagnostics.
    let invalid_entity_err = |entity: &str, err_offset: usize| -> DFDLError {
        // Walk backward from `err_offset` to the start of the enclosing whitespace-separated token.
        let tok_start = literal
            .get(..err_offset)
            .and_then(|s| s.rfind(char::is_whitespace))
            .map_or(0, |ws| ws.saturating_add(1));
        // Walk forward from `err_offset` to the end of the enclosing token (or end of `literal`).
        let tok_end = err_offset.saturating_add(
            literal
                .get(err_offset..)
                .and_then(|s| s.find(char::is_whitespace))
                .unwrap_or_else(|| literal.len().saturating_sub(err_offset)),
        );
        let token_ctx = literal.get(tok_start..tok_end).unwrap_or(literal);
        let msg =
            alloc::format!(
            "Schema Definition Error: Invalid DFDL Entity (%{};) found in \"{}\" (property '{}')",
            entity, token_ctx, key
        );
        DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
    };
    // Track byte offset across parsed tokens so errors can isolate the offending token.
    let mut byte_cursor = 0usize;
    for tok in entity_parser::parse_entity_tokens(literal) {
        match tok {
            entity_parser::RawEntityToken::Plain(s) => {
                byte_cursor = byte_cursor.saturating_add(s.len());
            }
            entity_parser::RawEntityToken::EscapedPercent
            | entity_parser::RawEntityToken::EscapedComma => {
                // `%%` and `%,` each occupy 2 ASCII bytes.
                byte_cursor = byte_cursor.saturating_add(2);
            }
            entity_parser::RawEntityToken::Named(entity) => {
                let err_pos = byte_cursor;
                // Advance cursor past `%`, entity name, and `;`.
                byte_cursor = byte_cursor.saturating_add(entity.len()).saturating_add(2);
                // Enforce property-level bans on character-class entities (`%NL;`, `%WSP*`, `%ES;`, etc.).
                if property_disallows_character_classes(key) && is_character_class_entity(entity) {
                    let msg = alloc::format!(
                        "Schema Definition Error: {} contains disallowed character class(es): %{};",
                        key,
                        entity
                    );
                    return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
                }
                // `textStandardZeroRep` allows `%ES;` / `%WSP*;` in DFDL, but forbids `%NL;`.
                if norm_key == "textStandardZeroRep" && entity == "NL" {
                    let msg = alloc::format!(
                        "Schema Definition Error: {} contains disallowed character class(es): %{};",
                        key,
                        entity
                    );
                    return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
                }
                // `dfdl:separator` cannot match an empty string via `%ES;` (DFDL §12.2).
                if norm_key == "separator" && entity == "ES" {
                    return Err(DFDLError::sde_static(
                        crate::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: Separator contains disallowed %ES;",
                    ));
                }
                // Reject any `%NAME;` not present in the standard DFDL entity table.
                if !is_standard_dfdl_entity_name(entity) {
                    return Err(invalid_entity_err(entity, err_pos));
                }
            }
            tok @ (entity_parser::RawEntityToken::HexChar { raw_body, .. }
            | entity_parser::RawEntityToken::DecChar { raw_body, .. }) => {
                let err_pos = byte_cursor;
                byte_cursor = byte_cursor.saturating_add(raw_body.len()).saturating_add(2);
                // In property literals, `#d` prefix and uppercase `#X` are disallowed (`allow_d_prefix = false`),
                // and the parsed code point must be a valid Unicode scalar value.
                if tok.decode_char(false).is_none() {
                    return Err(invalid_entity_err(raw_body, err_pos));
                }
            }
            entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                byte_cursor = byte_cursor.saturating_add(raw_body.len()).saturating_add(2);
                // Raw byte entities (`%#rXX;`) are restricted to framing, nil, padding, and fillByte properties.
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
                    return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
                }
            }
            entity_parser::RawEntityToken::DanglingPercent { offset } => {
                let rest = literal.get(offset..).unwrap_or("");
                // If a `;` appears later, report the malformed `%...;` span; otherwise report bare `%`.
                if let Some(semi_pos) = rest.find(';') {
                    let entity = rest.get(1..semi_pos).unwrap_or("");
                    return Err(invalid_entity_err(entity, offset));
                }
                // Extract the whitespace-delimited fragment following `%` for clearer diagnostics.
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
                return Err(DFDLError::sde(
                    crate::SdeKind::EmptyNonEmptyStringLiteral,
                    &msg,
                ));
            }
        }
    }
    // Note: standalone `%ES;` restriction is relaxed for Apache Daffodil TDML compatibility
    // (`DelimiterPropertiesUnparse.tdml::unparseMultipleInitiators06` uses `initiator="!%ES;"`).
    // DFDL §6.3.1.4: within a single DFDL string literal (whitespace-separated token),
    // raw byte entities (%#rXX;) cannot be combined with any other text or character entity.
    for tok in literal.split_whitespace() {
        let mut has_raw_byte = false;
        let mut has_non_raw = false;
        // Multiple `%#rXX;` tokens in one item are allowed, but mixing with text or char entities is not.
        for item in entity_parser::parse_entity_tokens(tok) {
            match item {
                entity_parser::RawEntityToken::RawByte { .. } => has_raw_byte = true,
                _ => has_non_raw = true,
            }
        }
        if has_raw_byte && has_non_raw {
            let msg = alloc::format!(
                "Schema Definition Error: Raw byte entities (%#rXX;) cannot be mixed with other characters or entities in a DFDL string literal: '{}' (property '{}')",
                tok, key
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
    }
    // Reject `dfdl:separator` alternatives that match zero characters (e.g., standalone `%WSP*;`).
    if key.trim_start_matches("dfdl:") == "separator"
        && literal
            .split_whitespace()
            .any(entity_parser::is_empty_matching_delim_token)
    {
        return Err(DFDLError::sde_static(
            crate::SdeKind::EmptyNonEmptyStringLiteral,
            "Schema Definition Error: Separator contains disallowed standalone %WSP*;",
        ));
    }
    // Validate `dfdl:extraEscapedCharacters`: space-separated list where every entry is 1 character.
    if key.trim_start_matches("dfdl:") == "extraEscapedCharacters" {
        // Each whitespace-separated item must denote exactly one character.
        for item in literal.split_whitespace() {
            if decode_dfdl_character_entities(item).chars().count() != 1 {
                let msg = alloc::format!(
                    "Schema Definition Error: Length of string must be exactly 1 character for each item of property '{}', got '{}'",
                    key, item
                );
                return Err(DFDLError::sde(
                    crate::SdeKind::EmptyNonEmptyStringLiteral,
                    &msg,
                ));
            }
        }
    }
    // Enforce single-character decoded length for properties like pad chars, separators, and escape chars.
    if check_single_char && is_single_character_property(key) {
        let norm_key = key.trim_start_matches("dfdl:");
        let decoded = decode_dfdl_character_entities(literal);
        if norm_key == "escapeEscapeCharacter" && decoded.is_empty() {
            // Allowed per DFDL §13.2.1 Table 41: empty string disables escape-escaping
        } else if decoded.chars().count() != 1 {
            // Distinguish empty (`%ES;` or `""`) from multi-character values in the error message.
            let reason = if decoded.is_empty() {
                "cannot be empty"
            } else {
                "cannot have more than one character"
            };
            let msg = alloc::format!(
                "Schema Definition Error: Length of string must be exactly 1 character for {} ({}), got '{}'",
                key, reason, value
            );
            return Err(DFDLError::sde(
                crate::SdeKind::IncompatiblePropertyForType,
                &msg,
            ));
        }
    }
    Ok(())
}

