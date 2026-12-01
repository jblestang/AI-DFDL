//! Compiled escape scheme representation and unparse text escaping logic (DFDL §13.2).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

/// DFDL escapeKind property (§13.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EscapeKind {
    /// Single escape character escaping.
    #[default]
    EscapeCharacter,
    /// Block delimiters escaping.
    EscapeBlock,
}

/// DFDL generateEscapeBlock property (§13.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GenerateEscapeBlock {
    /// Escape block generated only when needed.
    #[default]
    WhenNeeded,
    /// Escape block generated always.
    Always,
}

/// Compiled DFDL escapeScheme definition (§13.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CompiledEscapeScheme {
    /// Escape kind (escapeCharacter or escapeBlock).
    pub escape_kind: EscapeKind,
    /// Single escape character.
    pub escape_character: Option<String>,
    /// Single escape escape character.
    pub escape_escape_character: Option<String>,
    /// Escape block start string.
    pub escape_block_start: Option<String>,
    /// Escape block end string.
    pub escape_block_end: Option<String>,
    /// Extra characters requiring escaping.
    pub extra_escaped_characters: Vec<char>,
    /// When to generate escape block.
    pub generate_escape_block: GenerateEscapeBlock,
}

impl CompiledEscapeScheme {
    /// Applies this escape scheme to `text` using provided evaluated escape characters and delimiters.
    pub fn escape_text(
        &self,
        text: &str,
        eval_ec: Option<&str>,
        eval_eec: Option<&str>,
        eval_bs: Option<&str>,
        eval_be: Option<&str>,
        delimiters: &[&str],
    ) -> String {
        use alloc::string::ToString;
        match self.escape_kind {
            EscapeKind::EscapeCharacter => {
                let escape_char = match eval_ec.or(self.escape_character.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return text.to_string(),
                };
                let escape_escape = eval_eec
                    .or(self.escape_escape_character.as_deref())
                    .filter(|s| !s.is_empty());
                let extra_escaped = &self.extra_escaped_characters;

                let mut sorted_delims: Vec<&str> = delimiters
                    .iter()
                    .copied()
                    .filter(|s| !s.is_empty())
                    .collect();
                sorted_delims.sort_by_key(|a| core::cmp::Reverse(a.len()));
                sorted_delims.dedup();

                let mut result = String::with_capacity(text.len().saturating_mul(2));
                let mut rest = text;

                while !rest.is_empty() {
                    if let Some(ee) = escape_escape {
                        if rest.starts_with(ee) {
                            result.push_str(ee);
                            result.push_str(ee);
                            let advance = ee.len();
                            rest = &rest[advance..];
                            continue;
                        }
                    }

                    if rest.starts_with(escape_char) {
                        let esc_prefix = escape_escape.unwrap_or(escape_char);
                        result.push_str(esc_prefix);
                        result.push_str(escape_char);
                        let advance = escape_char.len();
                        rest = &rest[advance..];
                        continue;
                    }

                    let mut matched_delim = None;
                    for &d in &sorted_delims {
                        if rest.starts_with(d) {
                            matched_delim = Some(d);
                            break;
                        }
                    }
                    if let Some(d) = matched_delim {
                        result.push_str(escape_char);
                        result.push_str(d);
                        let advance = d.len();
                        rest = &rest[advance..];
                        continue;
                    }

                    let first_ch = match rest.chars().next() {
                        Some(c) => c,
                        None => break,
                    };
                    if extra_escaped.contains(&first_ch) {
                        result.push_str(escape_char);
                        result.push(first_ch);
                        let advance = first_ch.len_utf8();
                        rest = &rest[advance..];
                        continue;
                    }

                    result.push(first_ch);
                    let advance = first_ch.len_utf8();
                    rest = &rest[advance..];
                }
                result
            }
            EscapeKind::EscapeBlock => {
                let block_start = match eval_bs.or(self.escape_block_start.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return text.to_string(),
                };
                let block_end = match eval_be.or(self.escape_block_end.as_deref()) {
                    Some(s) if !s.is_empty() => s,
                    _ => return text.to_string(),
                };
                let escape_escape = eval_eec
                    .or(self.escape_escape_character.as_deref())
                    .filter(|s| !s.is_empty());
                let extra_escaped = &self.extra_escaped_characters;

                let needs_block = match self.generate_escape_block {
                    GenerateEscapeBlock::Always => true,
                    GenerateEscapeBlock::WhenNeeded => {
                        let contains_delim = delimiters
                            .iter()
                            .any(|d| !d.is_empty() && text.contains(d));
                        let starts_with_start = text.starts_with(block_start);
                        let contains_end = text.contains(block_end);
                        let contains_extra = text.chars().any(|c| extra_escaped.contains(&c));
                        contains_delim || starts_with_start || contains_end || contains_extra
                    }
                };

                if !needs_block {
                    return text.to_string();
                }

                let mut result = String::with_capacity(
                    text.len()
                        .saturating_add(block_start.len())
                        .saturating_add(block_end.len())
                        .saturating_add(8),
                );
                result.push_str(block_start);

                let mut rest = text;
                while !rest.is_empty() {
                    if let Some(ee) = escape_escape {
                        if rest.starts_with(ee) {
                            result.push_str(ee);
                            result.push_str(ee);
                            let advance = ee.len();
                            rest = &rest[advance..];
                            continue;
                        }
                    }

                    if rest.starts_with(block_end) {
                        let esc_prefix = escape_escape.unwrap_or(block_end);
                        result.push_str(esc_prefix);
                        result.push_str(block_end);
                        let advance = block_end.len();
                        rest = &rest[advance..];
                        continue;
                    }

                    let first_ch = match rest.chars().next() {
                        Some(c) => c,
                        None => break,
                    };
                    result.push(first_ch);
                    let advance = first_ch.len_utf8();
                    rest = &rest[advance..];
                }
                result.push_str(block_end);
                result
            }
        }
    }
}

// =============================================================================
// §13.6 Properties Specific to Number with Text Representation
// =============================================================================

