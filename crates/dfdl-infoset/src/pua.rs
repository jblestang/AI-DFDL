//! XML 1.0 Private Use Area (PUA) control-character remapping (Apache Daffodil convention).
//!
//! Per GFD-R-P.240 §5.1, DFDL `xs:string` values may contain arbitrary Unicode code points
//! including `U+0000` and other C0 controls or non-characters (`U+FFFE`, `U+FFFF`) forbidden
//! in XML 1.0 text nodes. To preserve lossless round-tripping when Infosets are serialized as
//! XML, disallowed code points are bijectively mapped into the BMP Private Use Area
//! (`U+E000..=U+F8FF`).
//!
//! # Key Invariants
//!
//! - Forward mapping (`remap_raw_chars_to_pua` / `try_remap_raw_chars_to_pua`) touches only
//!   XML 1.0 illegal C0 controls (`0x00..=0x08`, `0x0B..=0x0C`, `0x0E..=0x1F`) and the two BMP
//!   non-characters `U+FFFE` and `U+FFFF`.
//! - Legal XML 1.0 whitespace (`0x09` TAB, `0x0A` LF, `0x0D` CR), `0x7F` (`DEL`),
//!   and C1 control characters (`0x80..=0x9F`) pass through unchanged.
//! - Strict inverse mapping (`remap_pua_to_raw_chars` / `try_remap_pua_to_raw_chars`) reverses
//!   only the exact code points produced by forward mapping so literal PUA chars round-trip.
//! - Legacy inverse mapping (`remap_pua_to_raw_chars_legacy` / `try_remap_pua_to_raw_chars_legacy`)
//!   additionally decodes Apache Daffodil TDML fixture mappings (`U+E009`, `U+E00A`, `U+E00D`,
//!   `U+E07F` for `DEL`, and `U+E080..=U+E09F` for C1).
//! - All helpers use fallible `try_reserve` before appending so 3× C0-to-PUA expansion never
//!   panics on allocation failure.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (GFD-R-P.240: unrestricted `xs:string` repertoire)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (`Char` production)

extern crate alloc;
use alloc::string::String;

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Appends `ch` to `out` using fallible `try_reserve` to guarantee panic-free growth.
#[inline]
fn try_push_char(out: &mut String, ch: char) -> DFDLResult<()> {
    out.try_reserve(ch.len_utf8()).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Out of memory during PUA character remapping",
        )
    })?;
    out.push(ch);
    Ok(())
}

/// Fallibly remaps characters disallowed in XML 1.0 Infosets to Unicode PUA code points.
///
/// # Errors
/// Returns `DFDLErrorKind::ImplementationLimit` if buffer allocation fails.
pub fn try_remap_raw_chars_to_pua(text: &str) -> DFDLResult<String> {
    let mut out = String::new();
    let _ = out.try_reserve(text.len());
    for c in text.chars() {
        let u = c as u32;
        let mapped = if u <= 0x1F && u != 0x09 && u != 0x0A && u != 0x0D {
            core::char::from_u32(u.saturating_add(0xE000)).unwrap_or(c)
        } else if u == 0xFFFE {
            '\u{F0FE}'
        } else if u == 0xFFFF {
            '\u{F0FF}'
        } else {
            c
        };
        try_push_char(&mut out, mapped)?;
    }
    Ok(out)
}

/// Remaps characters disallowed in XML 1.0 Infosets to Unicode PUA code points.
///
/// **Warning:** On OOM this infallible wrapper truncates silently rather than panicking.
/// Production code returning `DFDLResult` MUST use [`try_remap_raw_chars_to_pua`] (`AUD-17`).
pub fn remap_raw_chars_to_pua(text: &str) -> String {
    let mut out = String::new();
    let _ = out.try_reserve(text.len());
    for c in text.chars() {
        let u = c as u32;
        let mapped = if u <= 0x1F && u != 0x09 && u != 0x0A && u != 0x0D {
            core::char::from_u32(u.saturating_add(0xE000)).unwrap_or(c)
        } else if u == 0xFFFE {
            '\u{F0FE}'
        } else if u == 0xFFFF {
            '\u{F0FF}'
        } else {
            c
        };
        if try_push_char(&mut out, mapped).is_err() {
            break;
        }
    }
    out
}

/// Fallibly reverses [`try_remap_raw_chars_to_pua`], leaving literal PUA chars untouched.
///
/// # Errors
/// Returns `DFDLErrorKind::ImplementationLimit` if buffer allocation fails.
pub fn try_remap_pua_to_raw_chars(text: &str) -> DFDLResult<String> {
    let mut out = String::new();
    let _ = out.try_reserve(text.len());
    for c in text.chars() {
        let u = c as u32;
        let mapped = if (0xE000..=0xE01F).contains(&u) && u != 0xE009 && u != 0xE00A && u != 0xE00D
        {
            core::char::from_u32(u.saturating_sub(0xE000)).unwrap_or(c)
        } else if u == 0xF0FE {
            '\u{FFFE}'
        } else if u == 0xF0FF {
            '\u{FFFF}'
        } else {
            c
        };
        try_push_char(&mut out, mapped)?;
    }
    Ok(out)
}

/// Remaps Unicode PUA code points strictly symmetric with [`remap_raw_chars_to_pua`] back to
/// their raw control/non-character values without panicking on OOM.
///
/// **Warning:** On OOM this infallible wrapper truncates silently.
/// Production code returning `DFDLResult` MUST use [`try_remap_pua_to_raw_chars`] (`AUD-17`).
///
/// Reverses **only** `U+E000..=U+E008`, `U+E00B..=U+E00C`, `U+E00E..=U+E01F`,
/// `U+F0FE`, and `U+F0FF`. Legal XML 1.0 characters (`U+E009`, `U+E00A`, `U+E00D`,
/// `U+E07F`, and `U+E080..=U+E09F`) are left untouched so literal PUA characters
/// round-trip losslessly (`AUD-020`).
pub fn remap_pua_to_raw_chars(text: &str) -> String {
    let mut out = String::new();
    let _ = out.try_reserve(text.len());
    for c in text.chars() {
        let u = c as u32;
        let mapped = if (0xE000..=0xE01F).contains(&u) && u != 0xE009 && u != 0xE00A && u != 0xE00D
        {
            core::char::from_u32(u.saturating_sub(0xE000)).unwrap_or(c)
        } else if u == 0xF0FE {
            '\u{FFFE}'
        } else if u == 0xF0FF {
            '\u{FFFF}'
        } else {
            c
        };
        if try_push_char(&mut out, mapped).is_err() {
            break;
        }
    }
    out
}

/// Fallible legacy inverse PUA mapping for Apache Daffodil TDML fixtures that encode
/// `DEL` (`U+E07F`), C1 controls (`U+E080..=U+E09F`), or XML whitespace
/// (`U+E009`/`U+E00A`/`U+E00D`) in the PUA block (`AUD-020`).
///
/// # Errors
/// Returns `DFDLErrorKind::ImplementationLimit` if buffer allocation fails.
pub fn try_remap_pua_to_raw_chars_legacy(text: &str) -> DFDLResult<String> {
    let mut out = String::new();
    let _ = out.try_reserve(text.len());
    for c in text.chars() {
        let u = c as u32;
        let mapped = if (0xE000..=0xE01F).contains(&u) || (0xE080..=0xE09F).contains(&u) {
            core::char::from_u32(u.saturating_sub(0xE000)).unwrap_or(c)
        } else if u == 0xE07F {
            '\x7F'
        } else if u == 0xF0FE {
            '\u{FFFE}'
        } else if u == 0xF0FF {
            '\u{FFFF}'
        } else {
            c
        };
        try_push_char(&mut out, mapped)?;
    }
    Ok(out)
}

/// Legacy inverse PUA mapping for Apache Daffodil TDML fixtures without panicking on OOM.
///
/// **Warning:** On OOM this infallible wrapper truncates silently.
/// Production code returning `DFDLResult` MUST use [`try_remap_pua_to_raw_chars_legacy`] (`AUD-17`).
pub fn remap_pua_to_raw_chars_legacy(text: &str) -> String {
    let mut out = String::new();
    let _ = out.try_reserve(text.len());
    for c in text.chars() {
        let u = c as u32;
        let mapped = if (0xE000..=0xE01F).contains(&u) || (0xE080..=0xE09F).contains(&u) {
            core::char::from_u32(u.saturating_sub(0xE000)).unwrap_or(c)
        } else if u == 0xE07F {
            '\x7F'
        } else if u == 0xF0FE {
            '\u{FFFE}'
        } else if u == 0xF0FF {
            '\u{FFFF}'
        } else {
            c
        };
        if try_push_char(&mut out, mapped).is_err() {
            break;
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies strict & fallible raw-to-PUA-to-raw round-tripping and legacy PUA decoding for DEL/C1.
    #[test]
    fn pua_roundtrip_preserves_legal_whitespace_del_and_c1() {
        let raw = "\x00\x07\t\n\x0B\r\x1F\x7F\u{0085}\u{FFFE}\u{FFFF}";
        let pua = remap_raw_chars_to_pua(raw);
        assert_eq!(
            pua,
            "\u{E000}\u{E007}\t\n\u{E00B}\r\u{E01F}\x7F\u{0085}\u{F0FE}\u{F0FF}"
        );
        assert_eq!(try_remap_raw_chars_to_pua(raw).unwrap(), pua);
        assert_eq!(remap_pua_to_raw_chars(&pua), raw);
        assert_eq!(try_remap_pua_to_raw_chars(&pua).unwrap(), raw);

        let lit_pua = "\u{E009}\u{E00A}\u{E00D}\u{E07F}\u{E080}\u{E09F}";
        assert_eq!(remap_pua_to_raw_chars(lit_pua), lit_pua);
        assert_eq!(try_remap_pua_to_raw_chars(lit_pua).unwrap(), lit_pua);

        assert_eq!(
            remap_pua_to_raw_chars_legacy("\u{E07F}\u{E080}\u{E09F}"),
            "\x7F\u{0080}\u{009F}"
        );
        assert_eq!(
            try_remap_pua_to_raw_chars_legacy("\u{E07F}\u{E080}\u{E09F}").unwrap(),
            "\x7F\u{0080}\u{009F}"
        );
    }
}
