//! XML 1.0 / DFDL §22 Private Use Area (PUA) control-character remapping.
//!
//! Normative reference: [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/).

extern crate alloc;

/// Remaps characters disallowed in XML 1.0 Infosets to Unicode Private Use Area (PUA)
/// codepoints per DFDL Section 22.
///
/// Maps C0 control characters disallowed directly in XML 1.0 (`0x00..=0x08`, `0x0B..=0x0C`,
/// `0x0E..=0x1F`) to `U+E000..=U+E01F`, and `U+FFFE`/`U+FFFF` to `U+F0FE`/`U+F0FF`.
/// XML 1.0 legal whitespace (`0x09`, `0x0A`, `0x0D`), `0x7F` (`DEL`), and legal C1 controls
/// (`0x80..=0x9F`) are preserved unmapped.
pub fn remap_raw_chars_to_pua(text: &str) -> alloc::string::String {
    let mut out = alloc::string::String::with_capacity(text.len());
    for c in text.chars() {
        let u = c as u32;
        if u <= 0x1F && u != 0x09 && u != 0x0A && u != 0x0D {
            let mapped = core::char::from_u32(u.saturating_add(0xE000)).unwrap_or(c);
            out.push(mapped);
        } else if u == 0xFFFE {
            out.push('\u{F0FE}');
        } else if u == 0xFFFF {
            out.push('\u{F0FF}');
        } else {
            out.push(c);
        }
    }
    out
}

/// Remaps Unicode Private Use Area (PUA) codepoints representing XML-illegal or protected
/// control characters back to their raw ASCII/control characters per DFDL infoset representation.
pub fn remap_pua_to_raw_chars(text: &str) -> alloc::string::String {
    let mut out = alloc::string::String::with_capacity(text.len());
    for c in text.chars() {
        let u = c as u32;
        if (0xE000..=0xE01F).contains(&u) || (0xE080..=0xE09F).contains(&u) {
            let mapped = core::char::from_u32(u.saturating_sub(0xE000)).unwrap_or(c);
            out.push(mapped);
        } else if u == 0xE07F {
            out.push('\x7F');
        } else if u == 0xF0FE {
            out.push('\u{FFFE}');
        } else if u == 0xF0FF {
            out.push('\u{FFFF}');
        } else {
            out.push(c);
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pua_roundtrip_preserves_legal_whitespace_del_and_c1() {
        // C0 illegal XML controls + non-characters round-trip through PUA
        let raw = "\x00\x07\t\n\x0B\r\x1F\x7F\u{0085}\u{FFFE}\u{FFFF}";
        let pua = remap_raw_chars_to_pua(raw);
        assert_eq!(pua, "\u{E000}\u{E007}\t\n\u{E00B}\r\u{E01F}\x7F\u{0085}\u{F0FE}\u{F0FF}");
        assert_eq!(remap_pua_to_raw_chars(&pua), raw);
        // Legacy explicit PUA mappings for DEL and C1 also decode back symmetrically
        assert_eq!(remap_pua_to_raw_chars("\u{E07F}\u{E080}\u{E09F}"), "\x7F\u{0080}\u{009F}");
    }
}
