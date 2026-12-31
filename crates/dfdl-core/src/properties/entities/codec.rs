//! DFDL character, numeric, raw-byte, and TDML entity codecs.

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLResult};
use crate::properties::entity_parser;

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
    for tok in entity_parser::parse_entity_tokens(val) {
        match tok {
            entity_parser::RawEntityToken::Plain(s) => out.push_str(s),
            entity_parser::RawEntityToken::EscapedPercent => out.push('%'),
            // Preserve `%,` as literal `%,` in non-delimiter string contexts.
            entity_parser::RawEntityToken::EscapedComma => out.push_str("%,"),
            entity_parser::RawEntityToken::DanglingPercent { .. } => out.push('%'),
            // `%ES;` denotes the empty string (0 characters).
            entity_parser::RawEntityToken::Named("ES") => {}
            // `%NL;` maps to LF when flattened into a single string.
            entity_parser::RawEntityToken::Named("NL") => out.push('\n'),
            entity_parser::RawEntityToken::Named(name) => {
                if let Some(ch) = entity_parser::lookup_named_single_char_entity(name) {
                    out.push(ch);
                } else {
                    // Leave unrecognized or multi-char class entities (`WSP`, `WSP*`, `WSP+`) intact.
                    out.push('%');
                    out.push_str(name);
                    out.push(';');
                }
            }
            tok @ (entity_parser::RawEntityToken::HexChar { raw_body, .. }
            | entity_parser::RawEntityToken::DecChar { raw_body, .. }) => {
                if let Some(ch) = tok.decode_char(true) {
                    out.push(ch);
                } else {
                    // Preserve out-of-range or malformed numeric references verbatim.
                    out.push('%');
                    out.push_str(raw_body);
                    out.push(';');
                }
            }
            entity_parser::RawEntityToken::RawByte { byte, .. } => {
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
    for tok in entity_parser::parse_entity_tokens(s) {
        match tok {
            entity_parser::RawEntityToken::Named(name) => {
                if matches!(name, "WSP" | "WSP*" | "WSP+" | "ES" | "NL")
                    || entity_parser::lookup_named_single_char_entity(name).is_some()
                {
                    return true;
                }
            }
            entity_parser::RawEntityToken::RawByte { .. } => return true,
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
    for tok in entity_parser::parse_entity_tokens(val) {
        match tok {
            entity_parser::RawEntityToken::Plain(_)
            | entity_parser::RawEntityToken::EscapedPercent => {}
            entity_parser::RawEntityToken::EscapedComma => {
                return Err(DFDLError::sde_static(crate::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: Invalid DFDL entity '%,' in dfdl:decodeDFDLEntities (use literal ',' or '%%')",
                ));
            }
            entity_parser::RawEntityToken::Named(ent) => {
                // Only single-character named entities are legal in `dfdl:decodeDFDLEntities`.
                if entity_parser::lookup_named_single_char_entity(ent).is_none() {
                    return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                        &alloc::format!(
                            "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                            ent
                        ),
                    ));
                }
            }
            tok @ (entity_parser::RawEntityToken::HexChar { raw_body, .. }
            | entity_parser::RawEntityToken::DecChar { raw_body, .. }) => {
                // Must decode to a valid Unicode scalar value (`allow_d_prefix = false` per DFDL §6.3.1).
                if tok.decode_char(false).is_none() {
                    return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                        &alloc::format!(
                            "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                            raw_body
                        ),
                    ));
                }
            }
            entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                // Raw byte entities are forbidden in `dfdl:decodeDFDLEntities` (char-only function).
                return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                    &alloc::format!(
                        "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                        raw_body
                    ),
                ));
            }
            entity_parser::RawEntityToken::DanglingPercent { offset } => {
                let rest = val.get(offset..).unwrap_or("");
                // Report `%...;` when a closing `;` exists; otherwise report an unterminated entity.
                if let Some(semi) = rest.find(';') {
                    let ent = rest.get(1..semi).unwrap_or("");
                    return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                        &alloc::format!(
                            "Schema Definition Error: Invalid DFDL entity '%{};' in dfdl:decodeDFDLEntities",
                            ent
                        ),
                    ));
                }
                return Err(DFDLError::sde(
                    crate::SdeKind::ExpressionSyntax,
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
    for tok in entity_parser::parse_entity_tokens(text) {
        match tok {
            entity_parser::RawEntityToken::Plain(s) => out.push_str(s),
            entity_parser::RawEntityToken::EscapedPercent => out.push('%'),
            entity_parser::RawEntityToken::EscapedComma => out.push_str("%,"),
            entity_parser::RawEntityToken::DanglingPercent { .. } => out.push('%'),
            entity_parser::RawEntityToken::Named("ES") => {}
            entity_parser::RawEntityToken::Named("NL") => out.push('\n'),
            entity_parser::RawEntityToken::Named(name) => {
                if let Some(ch) = entity_parser::lookup_named_single_char_entity(name) {
                    out.push(ch);
                } else if name.starts_with("#x") || name.starts_with("#X") {
                    // Malformed hex digits inside `%#x...;` / `%#X...;` fell through as `Named`.
                    return Err(DFDLError::sde(
                        crate::SdeKind::MalformedSchemaXml,
                        &alloc::format!("TDML Error: invalid numeric hex entity '%{};'", name),
                    ));
                } else if name.starts_with('#') {
                    // Malformed decimal or `#r` entity fell through as `Named`.
                    return Err(DFDLError::sde(
                        crate::SdeKind::MalformedSchemaXml,
                        &alloc::format!("TDML Error: invalid numeric decimal entity '%{};'", name),
                    ));
                } else {
                    // Preserve unknown non-numeric `%NAME;` tokens verbatim.
                    out.push('%');
                    out.push_str(name);
                    out.push(';');
                }
            }
            entity_parser::RawEntityToken::HexChar {
                digits, raw_body, ..
            } => {
                // Convert parsed hex digits (both `#x` and `#X`) to a Unicode scalar value.
                let code = u32::from_str_radix(digits, 16)
                    .ok()
                    .and_then(core::char::from_u32)
                    .ok_or_else(|| {
                        DFDLError::sde(
                            crate::SdeKind::ExpressionSyntax,
                            &alloc::format!(
                                "TDML Error: invalid numeric hex entity '%{};'",
                                raw_body
                            ),
                        )
                    })?;
                out.push(code);
            }
            entity_parser::RawEntityToken::DecChar {
                digits,
                raw_body,
                has_d_prefix,
            } => {
                // TDML disallows `#d` prefix on decimal character entities.
                if has_d_prefix {
                    return Err(DFDLError::sde(
                        crate::SdeKind::ExpressionSyntax,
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
                        DFDLError::sde(
                            crate::SdeKind::ExpressionSyntax,
                            &alloc::format!(
                                "TDML Error: invalid numeric decimal entity '%{};'",
                                raw_body
                            ),
                        )
                    })?;
                out.push(code);
            }
            entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                // `%#rXX;` raw byte entities are invalid inside TDML `type="text"` document parts.
                return Err(DFDLError::sde(
                    crate::SdeKind::ExpressionSyntax,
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

