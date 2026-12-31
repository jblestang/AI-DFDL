//! XML 1.0 character validation, entity decoding, and EOL/attribute whitespace normalization.

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;

use super::{get_checked, XmlReader};
use crate::error::{SourceLocation, XmlError, XmlErrorKind, XmlResult};

impl<'a> XmlReader<'a> {
    /// Returns `true` if `cp` is a valid XML 1.0 §2.2 character code point.
    ///
    /// Permits `#x9 | #xA | #xD | [#x20-#xD7FF] | [#xE000-#xFFFD] | [#x10000-#x10FFFF]`,
    /// rejecting NUL (`0x0`), disallowed C0 controls, UTF-16 surrogates (`0xD800..=0xDFFF`),
    /// and non-characters `0xFFFE` / `0xFFFF`.
    ///
    /// # Arguments
    ///
    /// * `cp` - Raw Unicode code point parsed from a numeric character reference.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 2.2, Characters `Char`)
    #[inline]
    const fn is_valid_xml10_char(cp: u32) -> bool {
        matches!(
            cp,
            0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
        )
    }

    /// Parses a numeric character reference (`#N` or `#xH`) strictly per XML 1.0 §2.2 / §4.1.
    ///
    /// # Arguments
    ///
    /// * `code_str` - Substring after `&#` and before `;` (e.g. `"65"` or `"x41"`).
    ///
    /// # Returns
    ///
    /// The decoded Unicode [`char`] when the reference is syntactically valid and satisfies
    /// XML 1.0 `Char`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] if the digits are empty/malformed, overflow `u32`, fall
    /// outside XML 1.0 `Char` (such as `&#0;` or `&#xD800;`), or fail `char::from_u32`.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 4.1, Character and Entity References)
    fn parse_char_ref(code_str: &str) -> XmlResult<char> {
        // Distinguish hexadecimal (`#xH`) from decimal (`#N`) character references.
        // XML 1.0 §4.1 `[66] CharRef` allows ASCII hex/decimal digits only (no `+`/`-` signs).
        let ch_code = if let Some(hex) = code_str.strip_prefix('x') {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Invalid hex entity code",
                ));
            }
            u32::from_str_radix(hex, 16)
                .map_err(|_| XmlError::new_static(XmlErrorKind::Parse, "Invalid hex entity code"))?
        } else {
            if code_str.is_empty() || !code_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Invalid decimal entity code",
                ));
            }
            code_str.parse::<u32>().map_err(|_| {
                XmlError::new_static(XmlErrorKind::Parse, "Invalid decimal entity code")
            })?
        };
        // Reject code points forbidden by XML 1.0 §2.2 (e.g. NUL, C0 controls, 0xFFFE/0xFFFF).
        if !Self::is_valid_xml10_char(ch_code) {
            return Err(XmlError::new_static(
                XmlErrorKind::Parse,
                "Numeric character reference is not a valid XML 1.0 character",
            ));
        }
        char::from_u32(ch_code).ok_or_else(|| {
            XmlError::new_static(
                XmlErrorKind::Parse,
                "Numeric entity code points to invalid Unicode scalar",
            )
        })
    }

    /// Validates that every literal scalar value in `slice` satisfies XML 1.0 §2.2 `Char`.
    #[inline]
    pub(super) fn validate_literal_xml10_chars(slice: &str, loc: SourceLocation) -> XmlResult<()> {
        for ch in slice.chars() {
            if !Self::is_valid_xml10_char(ch as u32) {
                return Err(XmlError::new_static(
                    XmlErrorKind::Parse,
                    "Literal character is not a valid XML 1.0 character",
                )
                .with_location(loc));
            }
        }
        Ok(())
    }

    /// Appends one decoded entity character to `out` while charging only decoded entity bytes
    /// against `max_bytes` and reserving memory fallibly (`AUD-M08`).
    #[inline]
    fn try_push_entity_char_bounded(
        out: &mut String,
        ch: char,
        expanded_entity_bytes: &mut usize,
        max_bytes: usize,
    ) -> XmlResult<()> {
        let add = ch.len_utf8();
        let new_expanded = expanded_entity_bytes.checked_add(add).ok_or_else(|| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "XML entity expansion byte limit exceeded",
            )
        })?;
        if new_expanded > max_bytes {
            return Err(XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "XML entity expansion byte limit exceeded",
            ));
        }
        out.try_reserve(add).map_err(|_| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "Out of memory while expanding XML text",
            )
        })?;
        out.push(ch);
        *expanded_entity_bytes = new_expanded;
        Ok(())
    }

    /// Normalizes literal XML 1.0 §2.11 line endings (`\r\n` and `\r` -> `\n`) into `out`
    /// with fallible string growth.
    ///
    /// Applied to literal character data and CDATA text; numeric character references such as
    /// `&#xD;` are decoded separately and are not collapsed by this pass.
    ///
    /// # Arguments
    ///
    /// * `slice` - Raw literal XML text slice.
    /// * `out` - Destination buffer appended with EOL-normalized characters.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 2.11, End-of-Line Handling)
    pub(super) fn normalize_xml_eol(
        slice: &str,
        out: &mut String,
        _max_bytes: usize,
    ) -> XmlResult<()> {
        // EOL normalization (`\r\n` -> `\n`, `\r` -> `\n`) never expands length; do not charge
        // `max_entity_expansion_bytes` (`AUD-M02`). Still reserve fallibly to prevent OOM panics.
        out.try_reserve(slice.len()).map_err(|_| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "Memory allocation failed normalizing XML line endings",
            )
        })?;
        let mut chars = slice.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\r' {
                // Consume a paired '\n' so CRLF becomes a single LF rather than two newlines.
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            } else {
                out.push(ch);
            }
        }
        Ok(())
    }

    /// Normalizes literal XML 1.0 §3.3.3 attribute whitespace (`\r\n`, `\r`, `\n`, `\t` -> `' '`) into `out`
    /// with fallible string growth.
    ///
    /// Literal attribute slices never expand byte length, so they are not charged against
    /// `max_entity_expansion_bytes` (`AUD-M08`); only decoded entity bytes are counted.
    ///
    /// # Arguments
    ///
    /// * `slice` - Raw literal segment of an attribute value (containing no `&...;` references).
    /// * `out` - Destination buffer appended with whitespace-normalized characters.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 3.3.3, Attribute-Value Normalization)
    fn normalize_attr_whitespace(slice: &str, out: &mut String) -> XmlResult<()> {
        out.try_reserve(slice.len()).map_err(|_| {
            XmlError::new_static(
                XmlErrorKind::LimitExceeded,
                "Out of memory while normalizing XML attribute value",
            )
        })?;
        let mut chars = slice.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    // Collapse CRLF into a single space per EOL normalization + space substitution.
                    if chars.peek() == Some(&'\n') {
                        let _ = chars.next();
                    }
                    out.push(' ');
                }
                '\t' | '\n' => out.push(' '),
                other => out.push(other),
            }
        }
        Ok(())
    }

    /// Decodes one XML entity reference (`amp`, `lt`, `gt`, `quot`, `apos`, `#...`) into `out`
    /// while charging only the expanded entity bytes against `max_bytes` and reserving fallibly.
    ///
    /// Custom/DTD named entities are rejected unconditionally because `<!DOCTYPE>` and
    /// `<!ENTITY>` declarations are prohibited.
    ///
    /// # Arguments
    ///
    /// * `entity_str` - Entity body between `&` and `;` (e.g. `"amp"`, `"#10"`, or `"#xA"`).
    /// * `out` - Destination string buffer appended with the decoded character.
    /// * `expanded_entity_bytes` - Running count of decoded entity UTF-8 bytes (`AUD-M08`).
    /// * `max_bytes` - Upper bound on `expanded_entity_bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] if `entity_str` is an unknown named entity or an invalid
    /// numeric character reference, or [`XmlErrorKind::LimitExceeded`] if `max_bytes` is exceeded.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 4.1, Character and Entity References)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 4.6, Predefined Entities)
    fn push_decoded_entity(
        entity_str: &str,
        out: &mut String,
        expanded_entity_bytes: &mut usize,
        max_bytes: usize,
    ) -> XmlResult<()> {
        let ch = match entity_str {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ if entity_str.starts_with('#') => {
                // Strip leading '#' and validate numeric decimal/hex character reference.
                let code_str = entity_str.get(1..).unwrap_or("");
                Self::parse_char_ref(code_str)?
            }
            _ => {
                // Reject arbitrary DTD entities (e.g., `&foo;`) since DTDs are forbidden.
                let preview: alloc::string::String = entity_str.chars().take(64).collect();
                let msg = alloc::format!(
                    "Unsupported or custom DTD entity reference '&{};' prohibited",
                    preview
                );
                return Err(XmlError::new(XmlErrorKind::Parse, &msg));
            }
        };
        Self::try_push_entity_char_bounded(out, ch, expanded_entity_bytes, max_bytes)
    }

    /// Decodes XML entities and normalizes literal EOLs in character content.
    ///
    /// Returns [`Cow::Borrowed`] with zero allocations whenever `text` contains neither `'&'`
    /// nor `'\r'`. Otherwise scans chunk-by-chunk, decoding `&...;` references and normalizing
    /// literal `\r\n` / `\r` sequences in surrounding UTF-8 slices.
    ///
    /// # Arguments
    ///
    /// * `text` - Raw character data slice from `Token::Text`.
    ///
    /// # Returns
    ///
    /// Decoded and EOL-normalized text as `Cow::Borrowed` or `Cow::Owned`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] on unterminated `&...` references, invalid slices, or
    /// disallowed/invalid entity codes, or [`XmlErrorKind::LimitExceeded`] when decoded entity
    /// bytes exceed `self.limits.max_entity_expansion_bytes`.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 2.11 & Section 4.1)
    pub(super) fn decode_entities(&self, text: &'a str) -> XmlResult<Cow<'a, str>> {
        let max_bytes = self.limits.max_entity_expansion_bytes;
        // Zero-copy fast path when no entities or CR characters exist.
        if !text.contains('&') && !text.contains('\r') {
            return Ok(Cow::Borrowed(text));
        }

        let mut out = String::new();
        let mut expanded_entity_bytes = 0usize;
        let bytes = text.as_bytes();
        let mut idx = 0;

        while idx < bytes.len() {
            let b = *get_checked(bytes, idx)?;
            if b == b'&' {
                // Locate the closing ';' for this entity or character reference.
                let remaining = bytes.get(idx..).unwrap_or_default();

                let semi_pos = remaining.iter().position(|&c| c == b';').ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Unterminated entity reference")
                })?;

                let entity_end = idx.saturating_add(semi_pos);
                let entity_start = idx.saturating_add(1);

                let entity_str = text.get(entity_start..entity_end).ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Invalid entity slice")
                })?;
                Self::push_decoded_entity(
                    entity_str,
                    &mut out,
                    &mut expanded_entity_bytes,
                    max_bytes,
                )?;

                idx = entity_end.saturating_add(1);
            } else {
                // Copy/normalize the UTF-8 chunk up to the next '&' to avoid splitting multi-byte chars.
                let rest = text.get(idx..).unwrap_or_default();
                let next_amp = rest.find('&').unwrap_or(rest.len());
                let chunk_end = idx.saturating_add(next_amp);
                if let Some(chunk) = text.get(idx..chunk_end) {
                    Self::normalize_xml_eol(chunk, &mut out, max_bytes)?;
                }
                idx = chunk_end;
            }
        }

        Ok(Cow::Owned(out))
    }

    /// Decodes character and predefined entity references in an attribute value and
    /// normalizes literal whitespace characters (`#x9`, `#xA`, `#xD`, `#xD#xA`) to space (`#x20`)
    /// in accordance with W3C XML 1.0 §3.3.3.
    ///
    /// Returns [`Cow::Borrowed`] with zero allocations when `text` contains no `'&'`, `'\t'`,
    /// `'\r'`, or `'\n'`.
    ///
    /// # Arguments
    ///
    /// * `text` - Raw unescaped attribute value slice inside quotes from `Token::Attribute`.
    ///
    /// # Returns
    ///
    /// Normalized and decoded attribute value as `Cow::Borrowed` or `Cow::Owned`.
    ///
    /// # Errors
    ///
    /// Returns [`XmlErrorKind::Parse`] on unterminated `&...` references or invalid entities,
    /// or [`XmlErrorKind::LimitExceeded`] when decoded entity bytes exceed
    /// `self.limits.max_entity_expansion_bytes`.
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 3.3.3, Attribute-Value Normalization)
    pub(super) fn decode_attribute_value(&self, text: &'a str) -> XmlResult<Cow<'a, str>> {
        let max_bytes = self.limits.max_entity_expansion_bytes;
        // Zero-copy fast path when no entities or non-space whitespace appear in the attribute.
        if !text.contains('&') && !text.contains(['\t', '\r', '\n']) {
            return Ok(Cow::Borrowed(text));
        }

        let mut out = String::new();
        let mut expanded_entity_bytes = 0usize;
        let mut idx = 0;

        while idx < text.len() {
            if let Some(amp_rel) = text.get(idx..).and_then(|s| s.find('&')) {
                // Normalize literal whitespace only on the slice preceding '&'.
                let literal_end = idx.saturating_add(amp_rel);
                if let Some(prefix_slice) = text.get(idx..literal_end) {
                    Self::normalize_attr_whitespace(prefix_slice, &mut out)?;
                }

                // Extract the entity name/code between '&' and ';'.
                let entity_start = literal_end.saturating_add(1);
                let semi_rel = text
                    .get(entity_start..)
                    .and_then(|s| s.find(';'))
                    .ok_or_else(|| {
                        XmlError::new_static(
                            XmlErrorKind::Parse,
                            "Unterminated XML entity reference in attribute value",
                        )
                    })?;
                let entity_end = entity_start.saturating_add(semi_rel);

                let entity_str = text.get(entity_start..entity_end).ok_or_else(|| {
                    XmlError::new_static(XmlErrorKind::Parse, "Invalid entity slice")
                })?;
                // Character references are appended verbatim without attribute whitespace normalization (XML 1.0 §3.3.3).
                Self::push_decoded_entity(
                    entity_str,
                    &mut out,
                    &mut expanded_entity_bytes,
                    max_bytes,
                )?;

                idx = entity_end.saturating_add(1);
            } else {
                // Normalize any trailing literal segment after the final entity reference.
                if let Some(remaining) = text.get(idx..) {
                    Self::normalize_attr_whitespace(remaining, &mut out)?;
                }
                break;
            }
        }

        Ok(Cow::Owned(out))
    }

    /// Validates `xmlparser`'s `VersionNum` against XML 1.0 §2.8 (`'1.' [0-9]+`).
    #[inline]
    pub(super) fn is_valid_xml_version_num(version: &str) -> bool {
        let Some(rest) = version.strip_prefix("1.") else {
            return false;
        };
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    }

    /// Checks whether a raw `xmlparser` `EncName` satisfies XML 1.0 §4.3.3.
    #[inline]
    pub(super) fn is_valid_xml_enc_name(enc: &str) -> bool {
        let mut bytes = enc.bytes();
        let Some(first) = bytes.next() else {
            return false;
        };
        first.is_ascii_alphabetic()
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    }
}
