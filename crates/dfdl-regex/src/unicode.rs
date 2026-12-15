//! Unicode property resolution, POSIX classes, Unicode blocks, and UTS #18 Level 1 helpers.
//!
//! Ensures DFDL Section 19 behavior where `UNICODE_CASE` and `UNICODE_CHARACTER_CLASS` are enabled
//! by default for predefined classes (`\d`, `\w`, `\s`, `\h`, `\v`), POSIX classes (`\p{Alpha}`,
//! `[:alpha:]`), scripts, general categories, and Unicode blocks (`\p{In...}`, `\p{Block=...}`).
//!
//! Normative reference: [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, HirKind};

use crate::error::RegexError;

/// Standard Unicode character blocks `(normalized_or_canonical_name, start_cp, end_cp)`
/// for Java/ICU `\p{InBlockName}` and `\p{Block=BlockName}` resolution.
const UNICODE_BLOCKS: &[(&str, u32, u32)] = &[
    ("basiclatin", 0x0000, 0x007F),
    ("latin1supplement", 0x0080, 0x00FF),
    ("latinextendeda", 0x0100, 0x017F),
    ("latinextendedb", 0x0180, 0x024F),
    ("ipaextensions", 0x0250, 0x02AF),
    ("spacingmodifierletters", 0x02B0, 0x02FF),
    ("combiningdiacriticalmarks", 0x0300, 0x036F),
    ("greek", 0x0370, 0x03FF),
    ("greekandcoptic", 0x0370, 0x03FF),
    ("cyrillic", 0x0400, 0x04FF),
    ("cyrillicsupplement", 0x0500, 0x052F),
    ("armenian", 0x0530, 0x058F),
    ("hebrew", 0x0590, 0x05FF),
    ("arabic", 0x0600, 0x06FF),
    ("syriac", 0x0700, 0x074F),
    ("thaana", 0x0780, 0x07BF),
    ("devanagari", 0x0900, 0x097F),
    ("bengali", 0x0980, 0x09FF),
    ("gurmukhi", 0x0A00, 0x0A7F),
    ("gujarati", 0x0A80, 0x0AFF),
    ("oriya", 0x0B00, 0x0B7F),
    ("tamil", 0x0B80, 0x0BFF),
    ("telugu", 0x0C00, 0x0C7F),
    ("kannada", 0x0C80, 0x0CFF),
    ("malayalam", 0x0D00, 0x0D7F),
    ("sinhala", 0x0D80, 0x0DFF),
    ("thai", 0x0E00, 0x0E7F),
    ("lao", 0x0E80, 0x0EFF),
    ("tibetan", 0x0F00, 0x0FFF),
    ("myanmar", 0x1000, 0x109F),
    ("georgian", 0x10A0, 0x10FF),
    ("hanguljamo", 0x1100, 0x11FF),
    ("ethiopic", 0x1200, 0x137F),
    ("cherokee", 0x13A0, 0x13FF),
    ("unifiedcanadianaboriginalsyllabics", 0x1400, 0x167F),
    ("ogham", 0x1680, 0x169F),
    ("runic", 0x16A0, 0x16FF),
    ("khmer", 0x1780, 0x17FF),
    ("mongolian", 0x1800, 0x18AF),
    ("latinextendedadditional", 0x1E00, 0x1EFF),
    ("greekextended", 0x1F00, 0x1FFF),
    ("generalpunctuation", 0x2000, 0x206F),
    ("superscriptsandsubscripts", 0x2070, 0x209F),
    ("currencysymbols", 0x20A0, 0x20CF),
    ("combiningdiacriticalmarksforsymbols", 0x20D0, 0x20FF),
    ("combiningmarksforsymbols", 0x20D0, 0x20FF),
    ("letterlikesymbols", 0x2100, 0x214F),
    ("numberforms", 0x2150, 0x218F),
    ("arrows", 0x2190, 0x21FF),
    ("mathematicaloperators", 0x2200, 0x22FF),
    ("miscellaneoustechnical", 0x2300, 0x23FF),
    ("controlpictures", 0x2400, 0x243F),
    ("opticalcharacterrecognition", 0x2440, 0x245F),
    ("enclosedalphanumerics", 0x2460, 0x24FF),
    ("boxdrawing", 0x2500, 0x257F),
    ("blockelements", 0x2580, 0x259F),
    ("geometricshapes", 0x25A0, 0x25FF),
    ("miscellaneoussymbols", 0x2600, 0x26FF),
    ("dingbats", 0x2700, 0x27BF),
    ("braillepatterns", 0x2800, 0x28FF),
    ("cjkradicalssupplement", 0x2E80, 0x2EFF),
    ("kangxiradicals", 0x2F00, 0x2FDF),
    ("cjksymbolsandpunctuation", 0x3000, 0x303F),
    ("hiragana", 0x3040, 0x309F),
    ("katakana", 0x30A0, 0x30FF),
    ("bopomofo", 0x3100, 0x312F),
    ("hangulcompatibilityjamo", 0x3130, 0x318F),
    ("enclosedcjklettersandmonths", 0x3200, 0x32FF),
    ("cjkcompatibility", 0x3300, 0x33FF),
    ("cjkunifiedideographsextensiona", 0x3400, 0x4DBF),
    ("cjkunifiedideographs", 0x4E00, 0x9FFF),
    ("yisyllables", 0xA000, 0xA48F),
    ("yiradicals", 0xA490, 0xA4CF),
    ("hangulsyllables", 0xAC00, 0xD7AF),
    ("highsurrogates", 0xD800, 0xDB7F),
    ("highprivateusesurrogates", 0xDB80, 0xDBFF),
    ("lowsurrogates", 0xDC00, 0xDFFF),
    ("privateusearea", 0xE000, 0xF8FF),
    ("privateuse", 0xE000, 0xF8FF),
    ("cjkcompatibilityideographs", 0xF900, 0xFAFF),
    ("alphabeticpresentationforms", 0xFB00, 0xFB4F),
    ("arabicpresentationformsa", 0xFB50, 0xFDFF),
    ("combininghalfmarks", 0xFE20, 0xFE2F),
    ("cjkcompatibilityforms", 0xFE30, 0xFE4F),
    ("smallformvariants", 0xFE50, 0xFE6F),
    ("arabicpresentationformsb", 0xFE70, 0xFEFF),
    ("halfwidthandfullwidthforms", 0xFF00, 0xFFEF),
    ("specials", 0xFFF0, 0xFFFF),
    ("emoticons", 0x1F600, 0x1F64F),
    ("supplementaryprivateuseareaa", 0xF0000, 0xFFFFF),
    ("supplementaryprivateuseareab", 0x100000, 0x10FFFF),
];

/// Returns `true` if `ch` is recognized as a line terminator under Java 7 & ICU default rules.
#[inline]
#[must_use]
pub const fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
}

/// Builds a [`ClassUnicode`] representing `.` (all scalar values when `dotall` is true, or
/// everything except line terminators when `dotall` is false).
#[must_use]
pub fn dot_class(dotall: bool) -> ClassUnicode {
    let mut cls = ClassUnicode::new([
        ClassUnicodeRange::new('\n', '\n'),
        ClassUnicodeRange::new('\r', '\r'),
        ClassUnicodeRange::new('\u{0085}', '\u{0085}'),
        ClassUnicodeRange::new('\u{2028}', '\u{2028}'),
        ClassUnicodeRange::new('\u{2029}', '\u{2029}'),
    ]);
    if !dotall {
        cls.negate();
        return cls;
    }
    full_unicode_class()
}

/// Builds a [`ClassUnicode`] matching every valid Unicode scalar value (`U+0000..=U+10FFFF`).
#[must_use]
pub fn full_unicode_class() -> ClassUnicode {
    ClassUnicode::new([
        ClassUnicodeRange::new('\u{0000}', '\u{D7FF}'),
        ClassUnicodeRange::new('\u{E000}', '\u{10FFFF}'),
    ])
}

/// Builds a [`ClassUnicode`] from a single character.
#[must_use]
pub fn single_char_class(ch: char) -> ClassUnicode {
    ClassUnicode::new([ClassUnicodeRange::new(ch, ch)])
}

/// Resolves a regex-syntax shorthand or property snippet (e.g. `"\\d"`, `"\\p{Nd}"`) into a
/// [`ClassUnicode`].
fn resolve_regex_syntax_class(snippet: &str) -> Option<ClassUnicode> {
    let hir = regex_syntax::parse(snippet).ok()?;
    match hir.into_kind() {
        HirKind::Class(Class::Unicode(cls)) => Some(cls),
        _ => None,
    }
}

/// Returns the Unicode decimal digit class (`\d` with `UNICODE_CHARACTER_CLASS` enabled).
#[must_use]
pub fn perl_digit() -> ClassUnicode {
    resolve_regex_syntax_class(r"\d").unwrap_or_else(|| {
        ClassUnicode::new([ClassUnicodeRange::new('0', '9')])
    })
}

/// Returns the Unicode whitespace class (`\s` with `UNICODE_CHARACTER_CLASS` enabled).
#[must_use]
pub fn perl_space() -> ClassUnicode {
    resolve_regex_syntax_class(r"\s").unwrap_or_else(vertical_space)
}

/// Returns the Unicode word character class (`\w` with `UNICODE_CHARACTER_CLASS` enabled).
#[must_use]
pub fn perl_word() -> ClassUnicode {
    resolve_regex_syntax_class(r"\w").unwrap_or_else(|| {
        ClassUnicode::new([
            ClassUnicodeRange::new('0', '9'),
            ClassUnicodeRange::new('A', 'Z'),
            ClassUnicodeRange::new('_', '_'),
            ClassUnicodeRange::new('a', 'z'),
        ])
    })
}

/// Returns Java/ICU `\h` horizontal whitespace characters.
#[must_use]
pub fn horizontal_space() -> ClassUnicode {
    ClassUnicode::new([
        ClassUnicodeRange::new('\t', '\t'),
        ClassUnicodeRange::new(' ', ' '),
        ClassUnicodeRange::new('\u{00A0}', '\u{00A0}'),
        ClassUnicodeRange::new('\u{1680}', '\u{1680}'),
        ClassUnicodeRange::new('\u{180E}', '\u{180E}'),
        ClassUnicodeRange::new('\u{2000}', '\u{200A}'),
        ClassUnicodeRange::new('\u{202F}', '\u{202F}'),
        ClassUnicodeRange::new('\u{205F}', '\u{205F}'),
        ClassUnicodeRange::new('\u{3000}', '\u{3000}'),
    ])
}

/// Returns Java/ICU `\v` vertical whitespace characters.
#[must_use]
pub fn vertical_space() -> ClassUnicode {
    ClassUnicode::new([
        ClassUnicodeRange::new('\n', '\r'),
        ClassUnicodeRange::new('\u{0085}', '\u{0085}'),
        ClassUnicodeRange::new('\u{2028}', '\u{2029}'),
    ])
}

/// Returns `true` if `ch` belongs to the Unicode word character class (`\w`).
#[must_use]
pub fn is_unicode_word_char(ch: char) -> bool {
    regex_syntax::try_is_word_character(ch).unwrap_or_else(|_| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Resolves a POSIX class name (such as `"Lower"`, `"lower"`, `"XDigit"`, `"xdigit"`, `"Alnum"`)
/// according to UTS #18 Annex C / Java `UNICODE_CHARACTER_CLASS` semantics.
#[must_use]
pub fn resolve_posix_class(name: &str) -> Option<ClassUnicode> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "lower" => resolve_regex_syntax_class(r"\p{Lowercase}"),
        "upper" => resolve_regex_syntax_class(r"\p{Uppercase}"),
        "ascii" => Some(ClassUnicode::new([ClassUnicodeRange::new('\x00', '\x7F')])),
        "alpha" => resolve_regex_syntax_class(r"\p{Alphabetic}"),
        "digit" => Some(perl_digit()),
        "alnum" => {
            let mut alpha = resolve_regex_syntax_class(r"\p{Alphabetic}")?;
            alpha.union(&perl_digit());
            Some(alpha)
        }
        "punct" => resolve_regex_syntax_class(r"\p{P}"),
        "blank" => {
            let mut zs = resolve_regex_syntax_class(r"\p{Zs}")?;
            zs.push(ClassUnicodeRange::new('\t', '\t'));
            Some(zs)
        }
        "cntrl" => resolve_regex_syntax_class(r"\p{Cc}"),
        "space" => Some(perl_space()),
        "xdigit" => resolve_regex_syntax_class(r"\p{Hex_Digit}"),
        "word" => Some(perl_word()),
        "graph" => {
            // UTS #18 Annex C: [^\p{White_Space}\p{Cc}\p{Cs}\p{Cn}]
            let mut excl = perl_space();
            if let Some(cc) = resolve_regex_syntax_class(r"\p{Cc}") {
                excl.union(&cc);
            }
            if let Some(cn) = resolve_regex_syntax_class(r"\p{Cn}") {
                excl.union(&cn);
            }
            excl.negate();
            Some(excl)
        }
        "print" => {
            // UTS #18 Annex C: (Graph ∪ Blank) \ Cntrl
            let mut g = resolve_posix_class("graph")?;
            if let Some(b) = resolve_posix_class("blank") {
                g.union(&b);
            }
            if let Some(cc) = resolve_regex_syntax_class(r"\p{Cc}") {
                g.difference(&cc);
            }
            Some(g)
        }
        _ => None,
    }
}

/// Normalizes a Unicode block identifier by lowercasing ASCII and removing spaces, underscores, and hyphens.
fn normalize_block_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch != '_' && ch != '-' && ch != ' ' {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

/// Converts inclusive `[start_cp, end_cp]` code point bounds into valid Unicode scalar ranges
/// (excluding surrogate code points `0xD800..=0xDFFF`).
fn codepoint_span_to_class(start_cp: u32, end_cp: u32) -> ClassUnicode {
    let mut ranges = Vec::new();
    // Pre-surrogate span
    if start_cp <= 0xD7FF {
        let hi = end_cp.min(0xD7FF);
        if let (Some(s), Some(e)) = (char::from_u32(start_cp), char::from_u32(hi)) {
            ranges.push(ClassUnicodeRange::new(s, e));
        }
    }
    // Post-surrogate span
    if end_cp >= 0xE000 {
        let lo = start_cp.max(0xE000);
        if let (Some(s), Some(e)) = (char::from_u32(lo), char::from_u32(end_cp)) {
            ranges.push(ClassUnicodeRange::new(s, e));
        }
    }
    ClassUnicode::new(ranges)
}

/// Resolves a Unicode block name (after removing `"In"` or `"Block="`/`"blk="` prefix).
#[must_use]
pub fn resolve_unicode_block(block_name: &str) -> Option<ClassUnicode> {
    let norm = normalize_block_name(block_name);
    for &(name, start_cp, end_cp) in UNICODE_BLOCKS {
        if name == norm {
            return Some(codepoint_span_to_class(start_cp, end_cp));
        }
    }
    None
}

/// Checks whether a `\p{...}` property name is a disallowed Java-specific character property
/// (`\p{javaLowerCase}`, etc.) forbidden by DFDL Section 19 Table 68 (not in ICU).
#[must_use]
pub fn is_java_only_property(name: &str) -> bool {
    name.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("java"))
}

/// Resolves a `\p{...}` or `\P{...}` Unicode property specification into a [`ClassUnicode`].
///
/// Supports Unicode General Categories, Scripts, Binary properties, POSIX classes (`Lower`, `Alpha`,
/// `Alnum`, `XDigit`, etc.), Java `Is...` prefixes, and Unicode blocks (`InBasicLatin`, `Block=Greek`).
/// Rejects Java-only `\p{java...}` properties per DFDL Section 19.
///
/// # Errors
/// Returns [`RegexError`] with [`crate::RegexErrorKind::DisallowedConstruct`] for `\p{java...}` or
/// [`crate::RegexErrorKind::InvalidUnicodeProperty`] for unknown/malformed properties.
pub fn resolve_unicode_property(
    raw: &str,
    negated: bool,
    offset: usize,
) -> Result<ClassUnicode, RegexError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(['{', '}', '[', ']', '\\'])
    {
        return Err(RegexError::unicode_property(
            format!("Malformed Unicode character property near index {offset}"),
            offset,
        ));
    }

    if is_java_only_property(trimmed) {
        return Err(RegexError::disallowed(
            format!("Java-specific property '\\p{{{trimmed}}}' is disallowed by DFDL Section 19 near index {offset}"),
            offset,
        ));
    }

    let mut cls = if trimmed.eq_ignore_ascii_case("any") || trimmed.eq_ignore_ascii_case("all") {
        full_unicode_class()
    } else if trimmed.eq_ignore_ascii_case("assigned") {
        let mut cn = resolve_regex_syntax_class(r"\p{Cn}").ok_or_else(|| {
            RegexError::unicode_property(
                format!("Unknown Unicode property '{trimmed}' near index {offset}"),
                offset,
            )
        })?;
        cn.negate();
        cn
    } else if let Some(posix) = resolve_posix_class(trimmed) {
        posix
    } else if let Some(rest) = strip_block_prefix(trimmed) {
        resolve_unicode_block(rest).ok_or_else(|| {
            RegexError::unicode_property(
                format!("Unknown Unicode block '{trimmed}' near index {offset}"),
                offset,
            )
        })?
    } else if let Some(direct) = resolve_regex_syntax_class(&format!("\\p{{{trimmed}}}")) {
        direct
    } else if let Some(after_is) = trimmed.strip_prefix("Is") {
        if is_java_only_property(after_is) {
            return Err(RegexError::disallowed(
                format!("Java-specific property '\\p{{{trimmed}}}' is disallowed by DFDL Section 19 near index {offset}"),
                offset,
            ));
        }
        if after_is.eq_ignore_ascii_case("assigned") {
            let mut cn = resolve_regex_syntax_class(r"\p{Cn}").ok_or_else(|| {
                RegexError::unicode_property(
                    format!("Unknown Unicode property '{trimmed}' near index {offset}"),
                    offset,
                )
            })?;
            cn.negate();
            cn
        } else if let Some(posix) = resolve_posix_class(after_is) {
            posix
        } else if let Some(resolved) = resolve_regex_syntax_class(&format!("\\p{{{after_is}}}")) {
            resolved
        } else {
            return Err(RegexError::unicode_property(
                format!("Unknown character property name {{{trimmed}}} near index {offset}"),
                offset,
            ));
        }
    } else {
        return Err(RegexError::unicode_property(
            format!("Unknown character property name {{{trimmed}}} near index {offset}"),
            offset,
        ));
    };

    if negated {
        cls.negate();
    }
    Ok(cls)
}

/// Strips `"In"`, `"Block="`, or `"blk="` block prefixes from a property name.
fn strip_block_prefix(name: &str) -> Option<&str> {
    if let Some(eq_idx) = name.find('=') {
        let key = name.get(..eq_idx)?.trim();
        let val = name.get(eq_idx.saturating_add(1)..)?.trim();
        if key.eq_ignore_ascii_case("block") || key.eq_ignore_ascii_case("blk") {
            return Some(val);
        }
        return None;
    }
    if name.starts_with("In") && name.len() > 2 {
        return name.get(2..);
    }
    None
}

/// Tests whether `ch` is contained in `class` via binary search over its sorted ranges.
#[inline]
#[must_use]
pub fn class_contains(class: &ClassUnicode, ch: char) -> bool {
    let ranges = class.ranges();
    ranges
        .binary_search_by(|range| {
            if ch < range.start() {
                core::cmp::Ordering::Greater
            } else if ch > range.end() {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Applies Unicode simple case folding (`UNICODE_CASE`) in-place to `class`.
///
/// # Errors
/// Returns [`RegexError`] if Unicode case folding data is unavailable.
pub fn case_fold_class(class: &mut ClassUnicode) -> Result<(), RegexError> {
    class
        .try_case_fold_simple()
        .map_err(|e| RegexError::compilation_failed(format!("Unicode case fold failed: {e}")))
}

/// Tests equality between two Unicode scalar values under `UNICODE_CASE` simple case folding.
#[must_use]
pub fn chars_equal_case_insensitive(a: char, b: char) -> bool {
    if a == b {
        return true;
    }
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(&b);
    }
    let mut cls = single_char_class(a);
    if cls.try_case_fold_simple().is_err() {
        return a == b;
    }
    class_contains(&cls, b)
}
