//! DFDL Character and Byte Entities (DFDL 1.0 §6.3.1, Appendix C & §13.2.1).
//!
//! # Architecture Role
//! Provides schema-compile-time and runtime validation, encoding, and decoding for DFDL
//! string literal properties (`DFDL String Literal` and `List of DFDL String Literal`),
//! XPath `dfdl:decodeDFDLEntities` / `dfdl:encodeDFDLEntities` built-in functions, and
//! TDML test-case character-entity expansion.
//!
//! # Key Invariants
//! - All entity tokenization delegates to `super::entity_parser::parse_entity_tokens`, ensuring
//!   consistent recognition of `%%`, `%,`, named entities (`%SP;`, `%NL;`, `%WSP*;`, `%ES;`),
//!   hex/decimal character entities (`%#x...;`, `%#...;`, `%#d...;`), and raw byte entities (`%#rXX;`).
//! - Raw byte entities (`%#rXX;`) may only appear in properties that accept byte-level framing
//!   or fill semantics, and cannot be combined with ordinary characters or character entities
//!   within the same whitespace-separated token (DFDL 1.0 §6.3.1.4).
//! - Properties typed as `"DFDL Expression or DFDL String Literal"` bypass entity validation at
//!   schema compile time when `{...}` expression syntax is present and are re-validated after
//!   runtime evaluation via `validate_dfdl_property_entities_evaluated`.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expression Syntax)
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (DFDL Regular Expressions)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and Separator Rules)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Scheme Properties)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Properties)
//! - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Text Boolean Properties)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:decodeDFDLEntities` / `dfdl:encodeDFDLEntities`)
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (Regular Expressions)
//! - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) (DFDL Character and Byte Entities)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Validates whether a DFDL regular expression pattern is syntactically sound under Section 19.
///
/// Delegates to `crate::pattern::is_valid_dfdl_regex`, which checks the pattern against the
/// DFDL 1.0 Section 19 / Table 68 inclusive regex subset (including disallowed constructs).
///
/// # Arguments
/// - `pat`: Candidate regular expression string (raw pattern without surrounding delimiters).
///
/// # Returns
/// `true` when `pat` compiles cleanly as a DFDL regular expression; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074)
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
pub(crate) fn is_valid_dfdl_regex(pat: &str) -> bool {
    crate::pattern::is_valid_dfdl_regex(pat)
}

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
pub(crate) fn property_allows_expressions(key: &str) -> bool {
    // Strip property namespace prefix consistently with the property key registry.
    let norm_key = crate::expr::properties::keys::strip_property_prefix(key);
    norm_key == "delimiter"
        || crate::expr::properties::keys::PropertyKey::parse(norm_key)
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
pub(crate) fn validate_dfdl_property_entities(key: &str, value: &str) -> DFDLResult<()> {
    // Non-string-literal properties (enums, integers, QNames, etc.) do not use DFDL entities.
    if !is_string_literal_property(key) {
        return Ok(());
    }
    // Only properties whose DFDL type includes "DFDL Expression" treat `{...}` as an expression.
    let literal: &str = if property_allows_expressions(key) {
        match crate::expr::PropertySyntax::parse(value) {
            // Defer entity checks to runtime once the expression evaluates to a string.
            crate::expr::PropertySyntax::Expression(_) => return Ok(()),
            // Surface missing closing `}` as a schema definition error immediately.
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
            }
            // Escaped `{{` or plain literal text: validate the unescaped literal directly.
            crate::expr::PropertySyntax::Literal(lit) => lit,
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
pub(crate) fn validate_dfdl_property_entities_evaluated(key: &str, literal: &str) -> DFDLResult<()> {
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
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    // Reject raw ASCII C0 control bytes (< 0x20) other than XML-permitted `\t`, `\r`, `\n`.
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
        let msg = alloc::format!(
            "Schema Definition Error: Invalid DFDL Entity (%{};) found in \"{}\" (property '{}')",
            entity, token_ctx, key
        );
        DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
    };
    // Track byte offset across parsed tokens so errors can isolate the offending token.
    let mut byte_cursor = 0usize;
    for tok in super::entity_parser::parse_entity_tokens(literal) {
        match tok {
            super::entity_parser::RawEntityToken::Plain(s) => {
                byte_cursor = byte_cursor.saturating_add(s.len());
            }
            super::entity_parser::RawEntityToken::EscapedPercent
            | super::entity_parser::RawEntityToken::EscapedComma => {
                // `%%` and `%,` each occupy 2 ASCII bytes.
                byte_cursor = byte_cursor.saturating_add(2);
            }
            super::entity_parser::RawEntityToken::Named(entity) => {
                let err_pos = byte_cursor;
                // Advance cursor past `%`, entity name, and `;`.
                byte_cursor = byte_cursor.saturating_add(entity.len()).saturating_add(2);
                // Enforce property-level bans on character-class entities (`%NL;`, `%WSP*`, `%ES;`, etc.).
                if property_disallows_character_classes(key) && is_character_class_entity(entity) {
                    let msg = alloc::format!(
                        "Schema Definition Error: {} contains disallowed character class(es): %{};",
                        key, entity
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                // `textStandardZeroRep` allows `%ES;` / `%WSP*;` in DFDL, but forbids `%NL;`.
                if norm_key == "textStandardZeroRep" && entity == "NL" {
                    let msg = alloc::format!(
                        "Schema Definition Error: {} contains disallowed character class(es): %{};",
                        key, entity
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                // `dfdl:separator` cannot match an empty string via `%ES;` (DFDL §12.2).
                if norm_key == "separator" && entity == "ES" {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Separator contains disallowed %ES;",
                    ));
                }
                // Reject any `%NAME;` not present in the standard DFDL entity table.
                if !is_standard_dfdl_entity_name(entity) {
                    return Err(invalid_entity_err(entity, err_pos));
                }
            }
            tok @ (super::entity_parser::RawEntityToken::HexChar { raw_body, .. }
            | super::entity_parser::RawEntityToken::DecChar { raw_body, .. }) => {
                let err_pos = byte_cursor;
                byte_cursor = byte_cursor.saturating_add(raw_body.len()).saturating_add(2);
                // In property literals, `#d` prefix and uppercase `#X` are disallowed (`allow_d_prefix = false`),
                // and the parsed code point must be a valid Unicode scalar value.
                if tok.decode_char(false).is_none() {
                    return Err(invalid_entity_err(raw_body, err_pos));
                }
            }
            super::entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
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
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            super::entity_parser::RawEntityToken::DanglingPercent { offset } => {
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
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    // DFDL §6.3.1.4: within a single DFDL string literal (whitespace-separated token),
    // raw byte entities (%#rXX;) cannot be combined with any other text or character entity.
    for tok in literal.split_whitespace() {
        let mut has_raw_byte = false;
        let mut has_non_raw = false;
        // Multiple `%#rXX;` tokens in one item are allowed, but mixing with text or char entities is not.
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
    // Reject `dfdl:separator` alternatives that match zero characters (e.g., standalone `%WSP*;`).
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
    // Validate `dfdl:extraEscapedCharacters`: space-separated list where every entry is 1 character.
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
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    Ok(())
}

/// Parses an exact DFDL single raw byte entity `%#rXX;` (two hex digits) into its byte value.
///
/// Requires `s` to match `%#r` followed by exactly two ASCII hexadecimal digits and a trailing `;`
/// with no surrounding whitespace or extra characters.
///
/// # Arguments
/// - `s`: Candidate raw byte entity token (e.g., `"%#r0A;"`).
///
/// # Returns
/// `Some(u8)` with the decoded byte value in `[0x00..=0xFF]`, or `None` if `s` is not an exact
/// two-hex-digit raw byte entity.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub fn parse_raw_byte_entity(s: &str) -> Option<u8> {
    // Strip the `%#r` prefix and `;` suffix; bail out if either delimiter is absent.
    let hex = s.strip_prefix("%#r")?.strip_suffix(';')?;
    // Enforce exact 2-digit hex length before parsing into `u8`.
    if hex.len() == 2 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        u8::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}

/// Decodes a `text*PadCharacter` property value, preserving an exact `%#rXX;` raw byte entity
/// verbatim so callers handle it at the raw byte level rather than via character decoding.
///
/// If `raw` is a standalone raw byte entity (`parse_raw_byte_entity(raw).is_some()`), it is
/// returned unchanged; otherwise `decode_dfdl_character_entities` expands character entities.
///
/// # Arguments
/// - `raw`: Evaluated `text*PadCharacter` property string.
///
/// # Returns
/// Either the untouched `%#rXX;` token or the decoded Unicode pad-character string.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
pub fn decode_pad_character(raw: &str) -> String {
    // Keep standalone raw byte entities intact so binary/byte padding uses the exact byte.
    if parse_raw_byte_entity(raw).is_some() {
        String::from(raw)
    } else {
        decode_dfdl_character_entities(raw)
    }
}

/// Decodes DFDL character entities in `val` into standard Unicode characters.
///
/// Performs an O(1)-check fast path when `val` contains no `'%'`. Otherwise tokenizes `val`
/// and expands `%%` to `'%'`, `%ES;` to empty, `%NL;` to `'\n'`, standard named single-char
/// entities to their Unicode scalar values, numeric hex/decimal entities (allowing `%#d...;`),
/// and raw byte entities (`%#rXX;`) via `byte as char`. Unknown named entities, invalid numeric
/// code points, and `%,` are preserved verbatim; dangling `'%'` produces `'%'`.
///
/// # Arguments
/// - `val`: DFDL string literal (already validated or raw input).
///
/// # Returns
/// Newly allocated `String` with recognized DFDL entities expanded.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub fn decode_dfdl_character_entities(val: &str) -> String {
    // Fast path: return a copy immediately when no `%` introducer is present.
    if !val.contains('%') {
        return String::from(val);
    }
    let mut out = String::with_capacity(val.len());
    for tok in super::entity_parser::parse_entity_tokens(val) {
        match tok {
            super::entity_parser::RawEntityToken::Plain(s) => out.push_str(s),
            super::entity_parser::RawEntityToken::EscapedPercent => out.push('%'),
            // Preserve `%,` as literal `%,` in non-delimiter string contexts.
            super::entity_parser::RawEntityToken::EscapedComma => out.push_str("%,"),
            super::entity_parser::RawEntityToken::DanglingPercent { .. } => out.push('%'),
            // `%ES;` denotes the empty string (0 characters).
            super::entity_parser::RawEntityToken::Named("ES") => {}
            // `%NL;` maps to LF when flattened into a single string.
            super::entity_parser::RawEntityToken::Named("NL") => out.push('\n'),
            super::entity_parser::RawEntityToken::Named(name) => {
                if let Some(ch) = super::entity_parser::lookup_named_single_char_entity(name) {
                    out.push(ch);
                } else {
                    // Leave unrecognized or multi-char class entities (`WSP`, `WSP*`, `WSP+`) intact.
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
                    // Preserve out-of-range or malformed numeric references verbatim.
                    out.push('%');
                    out.push_str(raw_body);
                    out.push(';');
                }
            }
            super::entity_parser::RawEntityToken::RawByte { byte, .. } => {
                // Map raw byte 0x00..=0xFF to Unicode Latin-1 scalar U+0000..=U+00FF.
                out.push(byte as char);
            }
        }
    }
    out
}

/// Returns `true` when `s` contains at least one non-escaped DFDL entity (`%...;`).
///
/// Escaped `%%` and `%,` as well as dangling `%` characters and unrecognized `%foo;` tokens
/// do not count as DFDL entities. Recognizes character-class entities (`WSP`, `WSP*`, `WSP+`,
/// `ES`, `NL`), all 37 named single-char entities, raw byte entities (`%#rXX;`), and valid
/// numeric character entities.
///
/// # Arguments
/// - `s`: Input string to inspect.
///
/// # Returns
/// `true` if `s` contains one or more valid DFDL character, class, or byte entities.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
pub fn has_dfdl_entities(s: &str) -> bool {
    // Fast path: no `%` means no DFDL entity can be present.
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
            // Matches valid `%#x...;`, `%#...;`, and `%#d...;` scalar references.
            tok if tok.decode_char(true).is_some() => return true,
            _ => {}
        }
    }
    false
}

/// Validates that `val` contains only `%%` and single-character DFDL entities allowed by
/// `dfdl:decodeDFDLEntities` (§18.5.3).
///
/// Rejects character-class and empty entities (`%ES;`, `%NL;`, `%WSP;`, `%WSP*;`, `%WSP+;`),
/// raw byte entities (`%#rXX;`), invalid numeric character references, unknown named entities,
/// and unterminated `%` sequences.
///
/// # Arguments
/// - `val`: Input string passed to `dfdl:decodeDFDLEntities($str)`.
///
/// # Returns
/// `Ok(())` when `val` is valid for `dfdl:decodeDFDLEntities`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` naming the disallowed or unterminated entity.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub fn validate_decode_dfdl_entities(val: &str) -> DFDLResult<()> {
    // Fast path: plain text without `%` is always valid.
    if !val.contains('%') {
        return Ok(());
    }
    for tok in super::entity_parser::parse_entity_tokens(val) {
        match tok {
            super::entity_parser::RawEntityToken::Plain(_)
            | super::entity_parser::RawEntityToken::EscapedPercent
            | super::entity_parser::RawEntityToken::EscapedComma => {}
            super::entity_parser::RawEntityToken::Named(ent) => {
                // Only single-character named entities are legal in `dfdl:decodeDFDLEntities`.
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
                // Must decode to a valid Unicode scalar value (`allow_d_prefix = true`).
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
                // Raw byte entities are forbidden in `dfdl:decodeDFDLEntities` (char-only function).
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
                // Report `%...;` when a closing `;` exists; otherwise report an unterminated entity.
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

/// Decodes DFDL character entities inside TDML `<tdml:documentPart type="text">` text, failing on
/// invalid numeric hex (`%#x...;` / `%#X...;`) or decimal (`%#...;`) entity references.
///
/// Expands `%%`, named single-char entities, `%ES;` (empty), `%NL;` (`'\n'`), valid `%#x...;` /
/// `%#X...;` hex references, and valid `%#...;` decimal references. Rejects `#d`-prefixed decimals,
/// `%#rXX;` raw byte entities (treated as invalid numeric decimal entities in text documentParts),
/// and out-of-range Unicode code points. Unrecognized non-numeric named entities remain literal.
///
/// # Arguments
/// - `text`: Raw TDML text documentPart content.
///
/// # Returns
/// Decoded `String` ready for encoding into test input bytes.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` with a `"TDML Error: ..."` message on malformed or
/// out-of-range numeric entity references.
///
/// # Normative References
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub fn decode_tdml_dfdl_entities(text: &str) -> DFDLResult<String> {
    // Fast path: return unchanged string when no `%` is present.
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
                    // Malformed hex digits inside `%#x...;` / `%#X...;` fell through as `Named`.
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("TDML Error: invalid numeric hex entity '%{};'", name),
                    ));
                } else if name.starts_with('#') {
                    // Malformed decimal or `#r` entity fell through as `Named`.
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("TDML Error: invalid numeric decimal entity '%{};'", name),
                    ));
                } else {
                    // Preserve unknown non-numeric `%NAME;` tokens verbatim.
                    out.push('%');
                    out.push_str(name);
                    out.push(';');
                }
            }
            super::entity_parser::RawEntityToken::HexChar {
                digits, raw_body, ..
            } => {
                // Convert parsed hex digits (both `#x` and `#X`) to a Unicode scalar value.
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
                // TDML disallows `#d` prefix on decimal character entities.
                if has_d_prefix {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "TDML Error: invalid numeric decimal entity '%{};'",
                            raw_body
                        ),
                    ));
                }
                // Parse decimal digits and verify they form a valid Unicode scalar value.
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
                // `%#rXX;` raw byte entities are invalid inside TDML `type="text"` document parts.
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

/// Encodes special characters and control characters into DFDL character entity references
/// (`dfdl:encodeDFDLEntities` semantics per DFDL §6.3.1, §18.5.3).
///
/// Escapes `'%'` as `"%%"`, ASCII space as `"%SP;"`, `"\r\n"` sequences as `"%CR;%LF;"`,
/// all standard C0 controls, `DEL`, `NEL` (`U+0085`), and `LS` (`U+2028`) to their named DFDL
/// entities, and any remaining Unicode control characters (`c.is_control()`) to uppercase hex
/// `%#xXX;` form. Printable characters are copied verbatim.
///
/// # Arguments
/// - `val`: Plain Unicode string to encode.
///
/// # Returns
/// Newly allocated `String` with special and control characters replaced by DFDL entities.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
pub fn encode_dfdl_character_entities(val: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < val.len() {
        let rest = val.get(i..).unwrap_or("");
        // Coalesce CRLF pairs before single-character dispatch so `\r\n` maps cleanly to `%CR;%LF;`.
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
            // Percent and space.
            '%' => out.push_str("%%"),
            ' ' => out.push_str("%SP;"),
            // Line breaks and Unicode line/paragraph separators.
            '\r' => out.push_str("%CR;"),
            '\n' => out.push_str("%LF;"),
            '\u{0085}' => out.push_str("%NEL;"),
            '\u{2028}' => out.push_str("%LS;"),
            // Named ASCII C0 controls and DEL.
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
            // Fallback for non-ASCII C1/Unicode control characters (e.g., U+0080..=U+009F).
            c if c.is_control() => {
                use core::fmt::Write;
                let _ = write!(out, "%#x{:02X};", c as u32);
            }
            // Ordinary printable character: emit unchanged.
            c => out.push(c),
        }
        i = i.saturating_add(ch.len_utf8());
    }
    out
}

/// Unicode-aware case-insensitive string equality (ASCII fast path + Unicode lowercase fallback).
///
/// Used when matching DFDL delimiters or `textBoolean*Rep` / `textStandard*Rep` tokens under
/// `dfdl:ignoreCase="yes"`.
///
/// # Arguments
/// - `a`: First string slice.
/// - `b`: Second string slice.
///
/// # Returns
/// `true` if `a` and `b` are equal ignoring case.
///
/// # Normative References
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171)
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    // Zero-allocation ASCII fast path when both operands are pure ASCII.
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        // Fallback to full Unicode case folding via `to_lowercase()`.
        a.to_lowercase() == b.to_lowercase()
    }
}

/// Validates and decodes an already-evaluated runtime DFDL number separator or exponent property.
///
/// Runs `validate_dfdl_property_entities_evaluated` on `raw`, decodes DFDL character entities,
/// and optionally enforces that the decoded string contains exactly one Unicode scalar character
/// (used for `textStandardDecimalSeparator` and `textStandardGroupingSeparator`).
///
/// # Arguments
/// - `prop_name`: Name of the DFDL text number property being resolved.
/// - `raw`: Evaluated literal property string.
/// - `require_single_char`: When `true`, rejects decoded strings whose `chars().count() != 1`.
///
/// # Returns
/// The decoded property `String`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if entity validation fails or `require_single_char`
/// is violated.
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
pub(crate) fn decode_and_validate_runtime_number_prop(
    prop_name: &str,
    raw: &str,
    require_single_char: bool,
) -> DFDLResult<String> {
    // Validate entity syntax and property-specific character-class restrictions first.
    validate_dfdl_property_entities_evaluated(prop_name, raw)?;
    let decoded = decode_dfdl_character_entities(raw);
    // Enforce single-character length when validating decimal or grouping separators.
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

/// Returns `true` when fixed-length `textBooleanTrueRep` and `textBooleanFalseRep` tokens must
/// have equal lengths under DFDL 1.0 §13.9.
///
/// Equal length is required whenever `lengthKind` is `explicit` or `implicit` and padding and
/// trimming are not both active (i.e., either `textPadKind == None` or `textTrimKind == None`).
///
/// # Arguments
/// - `framing`: Semantic `FramingPlan` holding the resolved `length_kind`, `text_pad_kind`,
///   and `text_trim_kind` for the boolean element.
///
/// # Returns
/// `true` if all `textBooleanTrueRep` and `textBooleanFalseRep` tokens must share the same length.
///
/// # Normative References
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171)
pub(crate) fn text_boolean_requires_equal_length_from_framing(
    framing: &crate::schema::semantic::FramingPlan,
) -> bool {
    matches!(
        framing.length_kind,
        crate::schema::common::LengthKind::Explicit | crate::schema::common::LengthKind::Implicit
    ) && (framing.text_pad_kind == crate::schema::common::TextPadKind::None
        || framing.text_trim_kind == crate::schema::common::TextTrimKind::None)
}

/// Test-only helper equivalent to `text_boolean_requires_equal_length_from_framing` operating
/// directly on schema IR `ResolvedProperties`.
///
/// # Arguments
/// - `props`: Resolved schema IR properties for a boolean element.
///
/// # Returns
/// `true` when `length_kind` is `Explicit` or `Implicit` and padding/trimming are not both active.
///
/// # Normative References
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171)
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

/// Validates and decodes `textBooleanTrueRep` and `textBooleanFalseRep` token lists (DFDL §13.9).
///
/// Performs the full §13.9 validation pipeline:
/// 1. Ensures both `true_raw` and `false_raw` are defined (`Some`).
/// 2. Validates DFDL entities in each literal (forbidding character classes and raw bytes).
/// 3. Splits each property on whitespace, decodes DFDL entities per token, and verifies neither
///    list is empty after decoding.
/// 4. Rejects any token appearing in both lists (honoring `ignore_case`).
/// 5. When `enforce_equal_length` is `true`, verifies all true and false tokens have identical
///    length measured either in Unicode characters (`length_in_chars == true`) or in encoded
///    bytes under `encoding` (`length_in_chars == false`).
///
/// # Arguments
/// - `true_raw`: Optional raw string for `dfdl:textBooleanTrueRep`.
/// - `false_raw`: Optional raw string for `dfdl:textBooleanFalseRep`.
/// - `ignore_case`: Whether token overlap comparison ignores case (`dfdl:ignoreCase="yes"`).
/// - `enforce_equal_length`: Whether fixed-length framing requires all tokens to have equal length.
/// - `length_in_chars`: `true` for `dfdl:lengthUnits="characters"`, `false` for `"bytes"`.
/// - `encoding`: Character encoding used to measure byte length when `length_in_chars` is `false`.
///
/// # Returns
/// A `(true_tokens, false_tokens)` tuple of decoded non-empty `Vec<String>` token lists.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if either property is undefined, invalid, empty,
/// shares a token with the opposite list, or violates the equal-length constraint.
///
/// # Normative References
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171)
pub(crate) fn validate_and_decode_text_boolean_reps(
    true_raw: Option<&str>,
    false_raw: Option<&str>,
    ignore_case: bool,
    enforce_equal_length: bool,
    length_in_chars: bool,
    encoding: &crate::encoding::EncodingKind,
) -> DFDLResult<(alloc::vec::Vec<String>, alloc::vec::Vec<String>)> {
    // Require both `textBooleanTrueRep` and `textBooleanFalseRep` to be defined.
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
    // Validate DFDL entities in both properties (character classes and raw bytes are forbidden).
    validate_dfdl_property_entities_evaluated("textBooleanTrueRep", tr)?;
    validate_dfdl_property_entities_evaluated("textBooleanFalseRep", fr)?;

    // Split on whitespace, decode DFDL entities per alternative, and drop empty results.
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
    // Disallow overlapping tokens between true and false lists (case-sensitive or insensitive).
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
    // Enforce equal token lengths in characters or encoded bytes for unpadded/untrimmed fixed-length elements.
    if enforce_equal_length {
        // Measure token length in Unicode scalar count or encoded byte length per `dfdl:lengthUnits`.
        let measure = |tok: &str| -> usize {
            if length_in_chars {
                tok.chars().count()
            } else {
                encoding.encode_text_string(tok).len()
            }
        };
        // Compare every token across both true and false lists against the first true token's length.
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
