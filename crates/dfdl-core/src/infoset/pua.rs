//! XML 1.0 / DFDL §22 Private Use Area (PUA) control-character remapping.
//!
//! DFDL data streams can contain arbitrary C0 control characters and Unicode
//! non-characters (`U+FFFE`, `U+FFFF`) that are forbidden in XML 1.0 text nodes.
//! To preserve lossless round-tripping when Infosets are serialized as XML,
//! disallowed codepoints are bijectively mapped into the Unicode Basic
//! Multilingual Plane (BMP) Private Use Area (`U+E000..=U+F8FF`).
//!
//! # Key Invariants
//!
//! - Forward mapping (`remap_raw_chars_to_pua`) touches only XML 1.0 illegal C0
//!   controls (`0x00..=0x08`, `0x0B..=0x0C`, `0x0E..=0x1F`) and the two BMP
//!   non-characters `U+FFFE` and `U+FFFF`.
//! - Legal XML 1.0 whitespace (`0x09` TAB, `0x0A` LF, `0x0D` CR), `0x7F` (`DEL`),
//!   and C1 control characters (`0x80..=0x9F`) pass through unchanged.
//! - Reverse mapping (`remap_pua_to_raw_chars`) also decodes legacy Daffodil
//!   explicit PUA mappings (`U+E07F` for `DEL` and `U+E080..=U+E09F` for C1).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

extern crate alloc;

/// Remaps characters disallowed in XML 1.0 Infosets to Unicode Private Use Area (PUA)
/// codepoints per DFDL Section 22.
///
/// Maps C0 control characters disallowed directly in XML 1.0 (`0x00..=0x08`, `0x0B..=0x0C`,
/// `0x0E..=0x1F`) to `U+E000..=U+E01F`, and `U+FFFE`/`U+FFFF` to `U+F0FE`/`U+F0FF`.
/// XML 1.0 legal whitespace (`0x09`, `0x0A`, `0x0D`), `0x7F` (`DEL`), and legal C1 controls
/// (`0x80..=0x9F`) are preserved unmapped.
///
/// # Arguments
///
/// * `text` - Raw decoded UTF-8 string that may contain XML-illegal characters.
///
/// # Returns
///
/// An owned `String` safe to serialize inside XML 1.0 character data and
/// attribute values.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
pub fn remap_raw_chars_to_pua(text: &str) -> alloc::string::String {
    // Pre-allocate at least `text.len()` bytes; PUA BMP codepoints are 3 UTF-8 bytes
    // vs 1 byte for C0 controls, so this avoids initial reallocations for normal text.
    let mut out = alloc::string::String::with_capacity(text.len());
    for c in text.chars() {
        let u = c as u32;
        // Shift illegal C0 control characters (excluding TAB=0x09, LF=0x0A, CR=0x0D)
        // into the PUA block starting at U+E000.
        if u <= 0x1F && u != 0x09 && u != 0x0A && u != 0x0D {
            let mapped = core::char::from_u32(u.saturating_add(0xE000)).unwrap_or(c);
            out.push(mapped);
        } else if u == 0xFFFE {
            // U+FFFE is disallowed in XML 1.0 Char; map to U+F0FE.
            out.push('\u{F0FE}');
        } else if u == 0xFFFF {
            // U+FFFF is disallowed in XML 1.0 Char; map to U+F0FF.
            out.push('\u{F0FF}');
        } else {
            // All other Unicode scalars (including legal whitespace, DEL, and C1) pass through.
            out.push(c);
        }
    }
    out
}

/// Remaps Unicode Private Use Area (PUA) codepoints representing XML-illegal or protected
/// control characters back to their raw ASCII/control characters per DFDL infoset representation.
///
/// Decodes `U+E000..=U+E01F` back to `0x00..=0x1F`, `U+F0FE`/`U+F0FF` back to
/// `U+FFFE`/`U+FFFF`, and additionally accepts legacy PUA encodings `U+E07F`
/// (`0x7F` DEL) and `U+E080..=U+E09F` (`0x80..=0x9F` C1 controls).
///
/// # Arguments
///
/// * `text` - XML-safe Infoset string potentially containing PUA-escaped characters.
///
/// # Returns
///
/// An owned `String` with PUA escape codepoints restored to their original
/// raw characters for unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
pub fn remap_pua_to_raw_chars(text: &str) -> alloc::string::String {
    // Result is always at most `text.len()` bytes because 3-byte PUA codepoints
    // shrink to 1-byte C0/C1/DEL or stay 3-byte non-characters.
    let mut out = alloc::string::String::with_capacity(text.len());
    for c in text.chars() {
        let u = c as u32;
        // Restore C0 controls (U+E000..=U+E01F) and legacy C1 controls (U+E080..=U+E09F)
        // by subtracting the 0xE000 PUA base offset.
        if (0xE000..=0xE01F).contains(&u) || (0xE080..=0xE09F).contains(&u) {
            let mapped = core::char::from_u32(u.saturating_sub(0xE000)).unwrap_or(c);
            out.push(mapped);
        } else if u == 0xE07F {
            // Restore legacy PUA-encoded ASCII DEL (0x7F).
            out.push('\x7F');
        } else if u == 0xF0FE {
            // Restore Unicode non-character U+FFFE.
            out.push('\u{FFFE}');
        } else if u == 0xF0FF {
            // Restore Unicode non-character U+FFFF.
            out.push('\u{FFFF}');
        } else {
            // Preserve all unmapped characters verbatim.
            out.push(c);
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies lossless raw-to-PUA-to-raw round-tripping and legacy PUA decoding for DEL/C1.
    #[test]
    fn pua_roundtrip_preserves_legal_whitespace_del_and_c1() {
        // C0 illegal XML controls + non-characters round-trip through PUA
        let raw = "\x00\x07\t\n\x0B\r\x1F\x7F\u{0085}\u{FFFE}\u{FFFF}";
        let pua = remap_raw_chars_to_pua(raw);
        // Verify TAB, LF, CR, DEL, and C1 (U+0085) stay unmapped while illegal chars shift to PUA.
        assert_eq!(pua, "\u{E000}\u{E007}\t\n\u{E00B}\r\u{E01F}\x7F\u{0085}\u{F0FE}\u{F0FF}");
        // Verify inverse mapping reproduces the original raw string byte-for-byte.
        assert_eq!(remap_pua_to_raw_chars(&pua), raw);
        // Legacy explicit PUA mappings for DEL and C1 also decode back symmetrically
        assert_eq!(remap_pua_to_raw_chars("\u{E07F}\u{E080}\u{E09F}"), "\x7F\u{0080}\u{009F}");
    }
}
