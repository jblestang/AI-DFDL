//! Unicode property resolution, POSIX classes, Unicode blocks, and UTS #18 Level 1 helpers.
//!
//! # Architecture Role
//! This module supplies the `#![no_std]` + `alloc` Unicode character-class machinery shared
//! across `parser` (property, POSIX, and block resolution), `compiler` (dot/wildcard and
//! case-folded class construction), and `vm` (runtime `UNICODE_CASE` character comparison
//! and word-boundary classification). It delegates core Unicode Character Database (UCD)
//! General Category, Script, and binary property lookups to `regex_syntax::hir::ClassUnicode`
//! while implementing Java 7 / ICU compatibility layers that `regex_syntax` does not expose
//! directly (such as `\h`, `\v`, `In...`/`Block=...` block names, and UTS #18 POSIX classes).
//!
//! # Key Invariants
//! - Enforces DFDL 1.0 Section 19 behavior where `UNICODE_CASE` and `UNICODE_CHARACTER_CLASS`
//!   are enabled by default for predefined classes (`\d`, `\w`, `\s`, `\h`, `\v`), POSIX
//!   classes (`\p{Alpha}`, `[:alpha:]`), scripts, general categories, and Unicode blocks
//!   (`\p{In...}`, `\p{Block=...}`).
//! - Every [`ClassUnicode`] returned by this module stores sorted, disjoint, inclusive
//!   `char` scalar ranges that strictly exclude UTF-16 surrogate code points (`0xD800..=0xDFFF`).
//! - Disallowed Java-only properties (`\p{java...}`) are explicitly rejected in accordance
//!   with DFDL 1.0 Section 19 Table 68.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — DFDL Regular Expressions
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Regular Expression Syntax & Table 68
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — XML Schema Regular Expressions

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, HirKind};

use crate::error::RegexError;

/// Standard Unicode character blocks `(normalized_or_canonical_name, start_cp, end_cp)`
/// for Java/ICU `\p{InBlockName}` and `\p{Block=BlockName}` resolution.
///
/// # Layout & Invariants
/// - Element `0`: block name normalized via `normalize_block_name` (ASCII lowercased with
///   spaces, underscores `'_'`, and hyphens `'-'` stripped). Includes common aliases such as
///   `"greek"` / `"greekandcoptic"` and `"privateuse"` / `"privateusearea"`.
/// - Element `1` & `2`: inclusive `[start_cp, end_cp]` Unicode code point bounds (`0x0000..=0x10FFFF`).
/// - Surrogate blocks (`0xD800..=0xDFFF`) appear in the table for Java/XSD block-name recognition;
///   `codepoint_span_to_class` safely strips surrogate code points when materializing `char` ranges.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Unicode block escapes
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — `IsBlockName` block escapes
const UNICODE_BLOCKS: &[(&str, u32, u32)] = &[
    // Basic Multilingual Plane: Latin and European alphabetic blocks
    ("basiclatin", 0x0000, 0x007F),
    ("latin1supplement", 0x0080, 0x00FF),
    ("latinextendeda", 0x0100, 0x017F),
    ("latinextendedb", 0x0180, 0x024F),
    ("ipaextensions", 0x0250, 0x02AF),
    ("spacingmodifierletters", 0x02B0, 0x02FF),
    ("combiningdiacriticalmarks", 0x0300, 0x036F),
    // Greek, Cyrillic, Armenian, and Middle Eastern scripts
    ("greek", 0x0370, 0x03FF),
    ("greekandcoptic", 0x0370, 0x03FF),
    ("cyrillic", 0x0400, 0x04FF),
    ("cyrillicsupplement", 0x0500, 0x052F),
    ("armenian", 0x0530, 0x058F),
    ("hebrew", 0x0590, 0x05FF),
    ("arabic", 0x0600, 0x06FF),
    ("syriac", 0x0700, 0x074F),
    ("thaana", 0x0780, 0x07BF),
    // South and Southeast Asian scripts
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
    // Myanmar, Georgian, Hangul Jamo, Ethiopic, Indigenous American, and Runic scripts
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
    // Punctuation, superscripts/subscripts, currency, and technical symbols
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
    // East Asian CJK radicals, Kana, Bopomofo, Hangul, and unified ideographs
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
    // UTF-16 surrogate ranges (recognized by name, yielding empty scalar sets) and Private Use Area
    ("highsurrogates", 0xD800, 0xDB7F),
    ("highprivateusesurrogates", 0xDB80, 0xDBFF),
    ("lowsurrogates", 0xDC00, 0xDFFF),
    ("privateusearea", 0xE000, 0xF8FF),
    ("privateuse", 0xE000, 0xF8FF),
    // Compatibility ideographs, presentation forms, halfwidth/fullwidth forms, and BMP Specials
    ("cjkcompatibilityideographs", 0xF900, 0xFAFF),
    ("alphabeticpresentationforms", 0xFB00, 0xFB4F),
    ("arabicpresentationformsa", 0xFB50, 0xFDFF),
    ("combininghalfmarks", 0xFE20, 0xFE2F),
    ("cjkcompatibilityforms", 0xFE30, 0xFE4F),
    ("smallformvariants", 0xFE50, 0xFE6F),
    ("arabicpresentationformsb", 0xFE70, 0xFEFF),
    ("halfwidthandfullwidthforms", 0xFF00, 0xFFEF),
    ("specials", 0xFFF0, 0xFFFF),
    // Astral planes (SMP Emoticons and Planes 15-16 Supplementary Private Use Areas)
    ("emoticons", 0x1F600, 0x1F64F),
    ("supplementaryprivateuseareaa", 0xF0000, 0xFFFFF),
    ("supplementaryprivateuseareab", 0x100000, 0x10FFFF),
];

/// Returns `true` if `ch` is recognized as a line terminator under Java 7 & ICU default rules.
///
/// Matches LF (`'\n'`, `U+000A`), CR (`'\r'`, `U+000D`), Next Line (`U+0085`), Line Separator
/// (`U+2028`), and Paragraph Separator (`U+2029`). Note that DFDL 1.0 Section 19 disallows
/// `(?d)` Unix-lines mode, so all five Unicode line terminators are always active when
/// `DOTALL` (`(?s)`) is disabled.
///
/// # Arguments
/// * `ch` - Unicode scalar value to test.
///
/// # Returns
/// `true` if `ch` is one of the five default line terminators, `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Line-terminator and `(?d)` exclusion rules
#[inline]
#[must_use]
pub const fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
}

/// Builds a [`ClassUnicode`] representing `.` (all scalar values when `dotall` is true, or
/// everything except line terminators when `dotall` is false).
///
/// Used both during AST compilation of `.` and by VM anchor/boundary evaluation. When `dotall`
/// is `false`, `.` excludes the exact five characters matched by [`is_line_terminator`].
///
/// # Arguments
/// * `dotall` - Whether the `(?s)` (`DOTALL`) flag is active at this pattern position.
///
/// # Returns
/// A [`ClassUnicode`] matching either all valid Unicode scalar values or the complement of
/// the five line terminators.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Wildcard `.` and `(?s)` flag semantics
#[must_use]
pub fn dot_class(dotall: bool) -> ClassUnicode {
    // Construct the five-character line terminator set matching `is_line_terminator`.
    let mut cls = ClassUnicode::new([
        ClassUnicodeRange::new('\n', '\n'),
        ClassUnicodeRange::new('\r', '\r'),
        ClassUnicodeRange::new('\u{0085}', '\u{0085}'),
        ClassUnicodeRange::new('\u{2028}', '\u{2028}'),
        ClassUnicodeRange::new('\u{2029}', '\u{2029}'),
    ]);
    // Standard mode: complement the terminator set to accept all other scalar values.
    if !dotall {
        cls.negate();
        return cls;
    }
    // DOTALL mode (`(?s)`): match every valid Unicode scalar value.
    full_unicode_class()
}

/// Builds a [`ClassUnicode`] matching every valid Unicode scalar value (`U+0000..=U+10FFFF`).
///
/// Splits the range into `U+0000..=U+D7FF` and `U+E000..=U+10FFFF` so UTF-16 surrogate code
/// points (`U+D800..=U+DFFF`), which are not representable as Rust `char` values, are omitted.
///
/// # Returns
/// A [`ClassUnicode`] covering all 1,112,064 Unicode scalar values.
#[must_use]
pub fn full_unicode_class() -> ClassUnicode {
    ClassUnicode::new([
        // BMP scalar values before the UTF-16 surrogate block.
        ClassUnicodeRange::new('\u{0000}', '\u{D7FF}'),
        // BMP scalar values after the surrogate block plus all 16 astral planes.
        ClassUnicodeRange::new('\u{E000}', '\u{10FFFF}'),
    ])
}

/// Builds a [`ClassUnicode`] from a single character.
///
/// Wraps `ch` in an inclusive single-element range `[ch, ch]`, useful for set operations
/// and simple case-folding closure expansion.
///
/// # Arguments
/// * `ch` - The sole Unicode scalar value included in the resulting class.
///
/// # Returns
/// A [`ClassUnicode`] containing only `ch`.
#[must_use]
pub fn single_char_class(ch: char) -> ClassUnicode {
    ClassUnicode::new([ClassUnicodeRange::new(ch, ch)])
}

/// Resolves a regex-syntax shorthand or property snippet (e.g. `"\\d"`, `"\\p{Nd}"`) into a
/// [`ClassUnicode`].
/// Maximum byte length allowed for a raw `\p{...}` / `\P{...}` property name (`AUD-F18`).
const MAX_UNICODE_PROP_NAME_BYTES: usize = 64;

/// Maximum byte length allowed for internal snippets passed to `regex_syntax` (`AUD-F18`).
const MAX_REGEX_SYNTAX_SNIPPET_BYTES: usize = 72;

/// Delegates UCD table lookup to `regex_syntax::ParserBuilder` in default Unicode mode with
/// strict length and nesting bounds, ensuring zero duplicated Unicode tables and `#![no_std]`
/// compatibility.
///
/// # Arguments
/// * `snippet` - Self-contained `regex_syntax` class expression (such as `r"\d"` or `r"\p{Lu}"`).
///
/// # Returns
/// `Some(ClassUnicode)` if `snippet` parses as a single Unicode character class, or `None`
/// if it exceeds length limits, fails parsing, or produces a non-Unicode-class HIR node.
fn resolve_regex_syntax_class(snippet: &str) -> Option<ClassUnicode> {
    if snippet.len() > MAX_REGEX_SYNTAX_SNIPPET_BYTES {
        return None;
    }
    // Parse with `regex_syntax` default flags (Unicode mode enabled) and tight nesting cap.
    let hir = regex_syntax::ParserBuilder::new()
        .nest_limit(4)
        .build()
        .parse(snippet)
        .ok()?;
    // Accept only single-class HIR nodes to guard against unexpected multi-node parses.
    match hir.into_kind() {
        HirKind::Class(Class::Unicode(cls)) => Some(cls),
        _ => None,
    }
}

/// Returns the Unicode decimal digit class (`\d` with `UNICODE_CHARACTER_CLASS` enabled).
///
/// Resolves `\p{Nd}` (Decimal_Number) via `regex_syntax`, falling back to ASCII `'0'..='9'`
/// if UCD tables are unavailable.
///
/// # Returns
/// A [`ClassUnicode`] matching all Unicode decimal digits.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Predefined character classes (`\d`)
#[must_use]
pub fn perl_digit() -> ClassUnicode {
    // Delegate to `regex_syntax` `\d` (Unicode `\p{Nd}`), falling back to ASCII digits.
    resolve_regex_syntax_class(r"\d")
        .unwrap_or_else(|| ClassUnicode::new([ClassUnicodeRange::new('0', '9')]))
}

/// Returns the Unicode whitespace class (`\s` with `UNICODE_CHARACTER_CLASS` enabled).
///
/// Resolves `\p{White_Space}` via `regex_syntax`, falling back to [`vertical_space`] if the
/// UCD lookup fails.
///
/// # Returns
/// A [`ClassUnicode`] matching all Unicode whitespace scalar values.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Predefined character classes (`\s`)
#[must_use]
pub fn perl_space() -> ClassUnicode {
    // Delegate to `regex_syntax` `\s` (`\p{White_Space}`), with vertical whitespace fallback.
    resolve_regex_syntax_class(r"\s").unwrap_or_else(vertical_space)
}

/// Returns the Unicode word character class (`\w` with `UNICODE_CHARACTER_CLASS` enabled).
///
/// Matches UTS #18 word characters (`\p{Alphabetic} + \p{Mark} + \p{Decimal_Number} +
/// \p{Connector_Punctuation} + \p{Join_Control}`), falling back to `[0-9A-Za-z_]` if UCD
/// resolution fails. Note that DFDL 1.0 Section 19 emits a portability warning when `\w` or
/// `\W` is used because Java 7 (without `UNICODE_CHARACTER_CLASS`) and ICU differ unless
/// Unicode mode is forced.
///
/// # Returns
/// A [`ClassUnicode`] matching Unicode word characters.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — `\w` / `\W` Unicode mode and portability warning
#[must_use]
pub fn perl_word() -> ClassUnicode {
    // Delegate to `regex_syntax` `\w` (UTS #18 word class), falling back to ASCII `[0-9A-Za-z_]`.
    resolve_regex_syntax_class(r"\w").unwrap_or_else(|| {
        ClassUnicode::new([
            ClassUnicodeRange::new('0', '9'),
            ClassUnicodeRange::new('A', 'Z'),
            ClassUnicodeRange::new('_', '_'),
            ClassUnicodeRange::new('a', 'z'),
        ])
    })
}

/// Returns the W3C XML Schema 1.0 Appendix F dot class (`.`: `[^\n\r]`) (`AUD-M10`).
#[must_use]
pub fn xsd_dot() -> ClassUnicode {
    let mut c = ClassUnicode::new([
        ClassUnicodeRange::new('\n', '\n'),
        ClassUnicodeRange::new('\r', '\r'),
    ]);
    c.negate();
    c
}

/// Returns the W3C XML Schema 1.0 Appendix F whitespace class (`\s`: `[#x20\t\n\r]`) (`AUD-M10`).
#[must_use]
pub fn xsd_space() -> ClassUnicode {
    ClassUnicode::new([
        ClassUnicodeRange::new('\t', '\n'),
        ClassUnicodeRange::new('\r', '\r'),
        ClassUnicodeRange::new(' ', ' '),
    ])
}

/// Returns the W3C XML Schema 1.0 Appendix F word class (`\w`: `[^\p{P}\p{Z}\p{C}]`) (`AUD-M10`).
#[must_use]
pub fn xsd_word() -> ClassUnicode {
    resolve_regex_syntax_class(r"[^\p{P}\p{Z}\p{C}]").unwrap_or_else(perl_word)
}

/// Returns the W3C XML Schema 1.0 Appendix F initial name character class (`\i`: `Letter | '_' | ':'`) (`AUD-M10`).
#[must_use]
pub fn xsd_name_start_char() -> ClassUnicode {
    resolve_regex_syntax_class(r"[\p{L}_:]").unwrap_or_else(|| {
        ClassUnicode::new([
            ClassUnicodeRange::new(':', ':'),
            ClassUnicodeRange::new('A', 'Z'),
            ClassUnicodeRange::new('_', '_'),
            ClassUnicodeRange::new('a', 'z'),
        ])
    })
}

/// Returns the W3C XML Schema 1.0 Appendix F XML name character class (`\c`) (`AUD-M10`).
#[must_use]
pub fn xsd_name_char() -> ClassUnicode {
    resolve_regex_syntax_class(r"[\p{L}\p{M}\p{Nd}_:\-\.\u{00B7}\u{0387}]").unwrap_or_else(|| {
        ClassUnicode::new([
            ClassUnicodeRange::new('-', '.'),
            ClassUnicodeRange::new('0', '9'),
            ClassUnicodeRange::new(':', ':'),
            ClassUnicodeRange::new('A', 'Z'),
            ClassUnicodeRange::new('_', '_'),
            ClassUnicodeRange::new('a', 'z'),
        ])
    })
}

/// Returns Java/ICU `\h` horizontal whitespace characters.
///
/// Includes ASCII horizontal tab (`'\t'`) and space (`' '`), Latin-1 NBSP (`U+00A0`),
/// Ogham Space Mark (`U+1680`), Mongolian Vowel Separator (`U+180E`, historically `Zs` in
/// Unicode 6.x / Java 7), General Punctuation spaces (`U+2000..=U+200A`, `U+202F`, `U+205F`),
/// and CJK Ideographic Space (`U+3000`).
///
/// # Returns
/// A [`ClassUnicode`] matching all horizontal whitespace code points.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Horizontal whitespace `\h` / `\H`
#[must_use]
pub fn horizontal_space() -> ClassUnicode {
    ClassUnicode::new([
        // ASCII horizontal tab (U+0009) and space (U+0020)
        ClassUnicodeRange::new('\t', '\t'),
        ClassUnicodeRange::new(' ', ' '),
        // Non-breaking space (Latin-1 Supplement)
        ClassUnicodeRange::new('\u{00A0}', '\u{00A0}'),
        // Ogham space mark and legacy Mongolian vowel separator (Java 7 / ICU `\h`)
        ClassUnicodeRange::new('\u{1680}', '\u{1680}'),
        ClassUnicodeRange::new('\u{180E}', '\u{180E}'),
        // General Punctuation space characters (en quad through hair space, narrow NBSP, MMSP)
        ClassUnicodeRange::new('\u{2000}', '\u{200A}'),
        ClassUnicodeRange::new('\u{202F}', '\u{202F}'),
        ClassUnicodeRange::new('\u{205F}', '\u{205F}'),
        // CJK Ideographic space
        ClassUnicodeRange::new('\u{3000}', '\u{3000}'),
    ])
}

/// Returns Java/ICU `\v` vertical whitespace characters.
///
/// Covers the contiguous ASCII vertical whitespace range `U+000A..=U+000D` (LF, VT, FF, CR),
/// Next Line (`U+0085`), Line Separator (`U+2028`), and Paragraph Separator (`U+2029`).
///
/// # Returns
/// A [`ClassUnicode`] matching all seven vertical whitespace code points.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Vertical whitespace `\v` / `\V`
#[must_use]
pub fn vertical_space() -> ClassUnicode {
    ClassUnicode::new([
        // LF (0x0A), VT (0x0B), FF (0x0C), and CR (0x0D)
        ClassUnicodeRange::new('\n', '\r'),
        // Unicode Next Line (NEL)
        ClassUnicodeRange::new('\u{0085}', '\u{0085}'),
        // Line Separator (LS) and Paragraph Separator (PS)
        ClassUnicodeRange::new('\u{2028}', '\u{2029}'),
    ])
}

/// Returns `true` if `ch` belongs to the Unicode word character class (`\w`).
///
/// Used by the VM when evaluating word boundaries (`\b`, `\B`) so boundary classification
/// matches [`perl_word`] without allocating a [`ClassUnicode`] per step. Falls back to ASCII
/// `[0-9A-Za-z_]` if UCD tables are unavailable.
///
/// # Arguments
/// * `ch` - Unicode scalar value adjacent to a candidate word boundary.
///
/// # Returns
/// `true` if `ch` is a Unicode word character, `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Word boundaries `\b` / `\B` in Unicode mode
#[must_use]
pub fn is_unicode_word_char(ch: char) -> bool {
    regex_syntax::try_is_word_character(ch)
        .unwrap_or_else(|_| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Resolves a POSIX class name (such as `"Lower"`, `"lower"`, `"XDigit"`, `"xdigit"`, `"Alnum"`)
/// according to UTS #18 Annex C / Java `UNICODE_CHARACTER_CLASS` semantics.
///
/// Name matching is ASCII case-insensitive to handle both bracketed POSIX syntax (`[:alpha:]`)
/// and Java-style property syntax (`\p{Alpha}`, `\p{IsAlpha}`).
///
/// # Class Mappings (UTS #18 Annex C)
/// - `"lower"`: `\p{Lowercase}`
/// - `"upper"`: `\p{Uppercase}`
/// - `"ascii"`: `U+0000..=U+007F`
/// - `"alpha"`: `\p{Alphabetic}`
/// - `"digit"`: [`perl_digit`] (`\p{Nd}`)
/// - `"alnum"`: `\p{Alphabetic} ∪ \p{Nd}`
/// - `"punct"`: `\p{P}` (Punctuation)
/// - `"blank"`: `\p{Zs} ∪ {'\t'}`
/// - `"cntrl"`: `\p{Cc}` (Control)
/// - `"space"`: [`perl_space`] (`\p{White_Space}`)
/// - `"xdigit"`: `\p{Hex_Digit}`
/// - `"word"`: [`perl_word`]
/// - `"graph"`: `[^\p{White_Space}\p{Cc}\p{Cs}\p{Cn}]` (`Cs` inherently excluded by `char` scalar ranges)
/// - `"print"`: `(Graph ∪ Blank) \ Cntrl`
///
/// # Arguments
/// * `name` - Unprefixed POSIX character class identifier (without `[:` / `:]` or `\p{` / `}`).
///
/// # Returns
/// `Some(ClassUnicode)` if `name` is one of the 14 recognized UTS #18 POSIX classes, or `None`
/// otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — POSIX and Unicode character classes under `UNICODE_CHARACTER_CLASS`
#[must_use]
pub fn resolve_posix_class(name: &str) -> Option<ClassUnicode> {
    // Normalize ASCII casing so both `[:lower:]` and `\p{Lower}` match uniformly.
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "lower" => resolve_regex_syntax_class(r"\p{Lowercase}"),
        "upper" => resolve_regex_syntax_class(r"\p{Uppercase}"),
        "ascii" => Some(ClassUnicode::new([ClassUnicodeRange::new('\x00', '\x7F')])),
        "alpha" => resolve_regex_syntax_class(r"\p{Alphabetic}"),
        "digit" => Some(perl_digit()),
        "alnum" => {
            // Alphanumeric = Alphabetic union Decimal_Number (`\p{Nd}`).
            let mut alpha = resolve_regex_syntax_class(r"\p{Alphabetic}")?;
            alpha.union(&perl_digit());
            Some(alpha)
        }
        "punct" => resolve_regex_syntax_class(r"\p{P}"),
        "blank" => {
            // Blank = Space_Separator (`\p{Zs}`) union horizontal tab (`'\t'`).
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
            // Surrogates (`\p{Cs}`) are already absent from Rust `ClassUnicode` scalar ranges.
            let mut excl = perl_space();
            if let Some(cc) = resolve_regex_syntax_class(r"\p{Cc}") {
                excl.union(&cc);
            }
            if let Some(cn) = resolve_regex_syntax_class(r"\p{Cn}") {
                excl.union(&cn);
            }
            // Complement the excluded set to yield visible graphic characters.
            excl.negate();
            Some(excl)
        }
        "print" => {
            // UTS #18 Annex C: (Graph ∪ Blank) \ Cntrl
            // Combines graphic characters and horizontal blanks while removing control codes.
            let mut g = resolve_posix_class("graph")?;
            if let Some(b) = resolve_posix_class("blank") {
                g.union(&b);
            }
            if let Some(cc) = resolve_regex_syntax_class(r"\p{Cc}") {
                g.difference(&cc);
            }
            Some(g)
        }
        // Unrecognized name: caller falls back to Unicode blocks or UCD properties.
        _ => None,
    }
}

/// Normalizes a Unicode block identifier by lowercasing ASCII and removing spaces, underscores, and hyphens.
///
/// Follows Unicode UAX #44 loose property-value matching rules so forms like `"Basic Latin"`,
/// `"basic_latin"`, and `"Basic-Latin"` all canonicalize to `"basiclatin"` for lookup in
/// [`UNICODE_BLOCKS`].
///
/// # Arguments
/// * `name` - Raw block identifier with any `"In"`, `"Block="`, or `"blk="` prefix removed.
///
/// # Returns
/// Canonicalized lowercase string with `'_'`, `'-'`, and `' '` removed.
fn normalize_block_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    // Strip separator characters and fold ASCII letters to lowercase in a single pass.
    for ch in name.chars() {
        if ch != '_' && ch != '-' && ch != ' ' {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

/// Converts inclusive `[start_cp, end_cp]` code point bounds into valid Unicode scalar ranges
/// (excluding surrogate code points `0xD800..=0xDFFF`).
///
/// Because Rust `char` cannot represent UTF-16 surrogate code points, blocks whose code point
/// span overlaps `0xD800..=0xDFFF` are split into valid pre-surrogate (`<= 0xD7FF`) and
/// post-surrogate (`>= 0xE000`) scalar spans; purely-surrogate blocks yield an empty [`ClassUnicode`].
///
/// # Arguments
/// * `start_cp` - Inclusive starting Unicode code point (`0x0000..=0x10FFFF`).
/// * `end_cp` - Inclusive ending Unicode code point (`start_cp..=0x10FFFF`).
///
/// # Returns
/// A [`ClassUnicode`] containing up to two disjoint scalar value ranges.
fn codepoint_span_to_class(start_cp: u32, end_cp: u32) -> ClassUnicode {
    let mut ranges = Vec::new();
    // Pre-surrogate span: clamp upper bound at U+D7FF.
    if start_cp <= 0xD7FF {
        let hi = end_cp.min(0xD7FF);
        if let (Some(s), Some(e)) = (char::from_u32(start_cp), char::from_u32(hi)) {
            ranges.push(ClassUnicodeRange::new(s, e));
        }
    }
    // Post-surrogate span: clamp lower bound at U+E000.
    if end_cp >= 0xE000 {
        let lo = start_cp.max(0xE000);
        if let (Some(s), Some(e)) = (char::from_u32(lo), char::from_u32(end_cp)) {
            ranges.push(ClassUnicodeRange::new(s, e));
        }
    }
    ClassUnicode::new(ranges)
}

/// Resolves a Unicode block name (after removing `"In"` or `"Block="`/`"blk="` prefix).
///
/// Normalizes `block_name` via `normalize_block_name` and scans `UNICODE_BLOCKS` for a
/// matching entry, converting its inclusive code point bounds into a [`ClassUnicode`].
///
/// # Arguments
/// * `block_name` - Unprefixed Unicode block name (e.g., `"BasicLatin"`, `"Greek_and_Coptic"`).
///
/// # Returns
/// `Some(ClassUnicode)` if `block_name` matches a known Unicode block in `UNICODE_BLOCKS`,
/// or `None` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Unicode block escapes (`\p{In...}`, `\p{Block=...}`)
#[must_use]
pub fn resolve_unicode_block(block_name: &str) -> Option<ClassUnicode> {
    let norm = normalize_block_name(block_name);
    // Linear scan over the static ~90-entry block table.
    for &(name, start_cp, end_cp) in UNICODE_BLOCKS {
        if name == norm {
            return Some(codepoint_span_to_class(start_cp, end_cp));
        }
    }
    None
}

/// Checks whether a `\p{...}` property name is a disallowed Java-specific character property
/// (`\p{javaLowerCase}`, etc.) forbidden by DFDL Section 19 Table 68 (not in ICU).
///
/// Performs a case-insensitive 4-byte prefix check for `"java"` (after slicing safely with
/// `get(..4)` to avoid panicking on multi-byte UTF-8 boundaries or short strings).
///
/// # Arguments
/// * `name` - Trimmed property name (or suffix after stripping `"Is"`).
///
/// # Returns
/// `true` if `name` starts with `"java"` (ASCII case-insensitive), `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Table 68 disallowed `\p{java...}` constructs
#[must_use]
pub fn is_java_only_property(name: &str) -> bool {
    name.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("java"))
}

/// Resolves a `\p{...}` or `\P{...}` Unicode property specification into a [`ClassUnicode`].
///
/// Supports Unicode General Categories, Scripts, Binary properties, POSIX classes (`Lower`, `Alpha`,
/// `Alnum`, `XDigit`, etc.), Java `Is...` prefixes, special aliases (`any`, `all`, `assigned`),
/// and Unicode blocks (`InBasicLatin`, `Block=Greek`, `blk=Cyrillic`).
/// Rejects Java-only `\p{java...}` properties per DFDL Section 19 Table 68.
///
/// # Resolution Order
/// 1. Trim whitespace and reject empty or delimiter-containing names (`{`, `}`, `[`, `]`, `\`).
/// 2. Reject `\p{java...}` with [`crate::RegexErrorKind::DisallowedConstruct`].
/// 3. Match `"any"` / `"all"` -> [`full_unicode_class`], and `"assigned"` -> `!\p{Cn}`.
/// 4. Try [`resolve_posix_class`], then `strip_block_prefix` + [`resolve_unicode_block`].
/// 5. Try direct `regex_syntax` UCD lookup (`\p{...}`).
/// 6. Strip Java `"Is"` prefix (e.g., `IsAlpha`, `IsLatin`) and retry disallowed-java check,
///    `"assigned"`, POSIX, and `regex_syntax` UCD lookup.
/// 7. Complement the resulting class if `negated` is `true` (`\P{...}`).
///
/// # Arguments
/// * `raw` - Raw interior text between `{` and `}` in `\p{...}` or `\P{...}`.
/// * `negated` - `true` for `\P{...}` (negated property), `false` for `\p{...}`.
/// * `offset` - 0-based UTF-8 byte offset of the escape in the source pattern for diagnostics.
///
/// # Returns
/// `Ok(ClassUnicode)` containing the resolved scalar ranges on success.
///
/// # Errors
/// Returns [`RegexError`] with [`crate::RegexErrorKind::DisallowedConstruct`] for `\p{java...}` or
/// [`crate::RegexErrorKind::InvalidUnicodeProperty`] for unknown or malformed properties.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Unicode properties, blocks, and Table 68 exclusions
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/#regexs) — Category and block escapes
pub fn resolve_unicode_property(
    raw: &str,
    negated: bool,
    offset: usize,
) -> Result<ClassUnicode, RegexError> {
    // Reject empty, oversized, or non-allowlisted names before forwarding to `regex_syntax`.
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_UNICODE_PROP_NAME_BYTES
        || !trimmed.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'=' | b':' | b' ' | b'.')
        })
    {
        return Err(RegexError::unicode_property(
            format!("Malformed Unicode character property near index {offset}"),
            offset,
        ));
    }

    // DFDL §19 Table 68: reject Java-only `\p{java...}` properties (not portable with ICU).
    if is_java_only_property(trimmed) {
        return Err(RegexError::disallowed(
            format!("Java-specific property '\\p{{{trimmed}}}' is disallowed by DFDL Section 19 near index {offset}"),
            offset,
        ));
    }

    // Resolve through Java/ICU aliases, POSIX classes, Unicode blocks, UCD properties, and `Is...` forms.
    let mut cls = if trimmed.eq_ignore_ascii_case("any") || trimmed.eq_ignore_ascii_case("all") {
        // Java/ICU `\p{all}` / `\p{any}` matches all Unicode scalar values.
        full_unicode_class()
    } else if trimmed.eq_ignore_ascii_case("assigned") {
        // `\p{assigned}` is the complement of General Category `Cn` (Unassigned).
        let mut cn = resolve_regex_syntax_class(r"\p{Cn}").ok_or_else(|| {
            RegexError::unicode_property(
                format!("Unknown Unicode property '{trimmed}' near index {offset}"),
                offset,
            )
        })?;
        cn.negate();
        cn
    } else if let Some(posix) = resolve_posix_class(trimmed) {
        // UTS #18 Annex C POSIX classes (`\p{Alpha}`, `\p{XDigit}`, etc.).
        posix
    } else if let Some(rest) = strip_block_prefix(trimmed) {
        // Explicit Unicode block syntax (`\p{InBasicLatin}`, `\p{Block=Greek}`, `\p{blk=Greek}`).
        resolve_unicode_block(rest).ok_or_else(|| {
            RegexError::unicode_property(
                format!("Unknown Unicode block '{trimmed}' near index {offset}"),
                offset,
            )
        })?
    } else if let Some(direct) = resolve_regex_syntax_class(&format!("\\p{{{trimmed}}}")) {
        // General Categories, Scripts, and UCD binary properties recognized by `regex_syntax`.
        direct
    } else if let Some(after_is) = trimmed.strip_prefix("Is") {
        // Java `Is...` prefix compatibility (e.g., `\p{IsAlphabetic}`, `\p{IsGreek}`, `\p{IsAssigned}`).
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
        } else if let Some(blk) = resolve_unicode_block(after_is) {
            // Support `\p{Is<Block>}` syntax per XSD 1.0 Appendix F / Java regex (`AUD-H16`).
            blk
        } else if let Some(resolved) = resolve_regex_syntax_class(&format!("\\p{{{after_is}}}")) {
            resolved
        } else {
            return Err(RegexError::unicode_property(
                format!("Unknown character property name {{{trimmed}}} near index {offset}"),
                offset,
            ));
        }
    } else {
        // No matching POSIX class, Unicode block, or UCD property found.
        return Err(RegexError::unicode_property(
            format!("Unknown character property name {{{trimmed}}} near index {offset}"),
            offset,
        ));
    };

    // Invert the resolved scalar set when invoked via `\P{...}`.
    if negated {
        cls.negate();
    }
    Ok(cls)
}

/// Strips `"In"`, `"Block="`, or `"blk="` block prefixes from a property name.
///
/// Handles both key-value syntax (case-insensitive `"block="` / `"blk="` with optional
/// whitespace around `'='`) and Java/ICU `"In"` prefix (requiring at least one character after
/// `"In"` so bare `"In"` is not misclassified as an empty block name).
///
/// # Arguments
/// * `name` - Trimmed property name from `\p{...}` or `\P{...}`.
///
/// # Returns
/// `Some(block_suffix)` if `name` carries a recognized block prefix, or `None` otherwise.
fn strip_block_prefix(name: &str) -> Option<&str> {
    // Key-value syntax: `\p{Block=BasicLatin}` or `\p{blk=BasicLatin}`.
    if let Some(eq_idx) = name.find('=') {
        let key = name.get(..eq_idx)?.trim();
        let val = name.get(eq_idx.saturating_add(1)..)?.trim();
        if key.eq_ignore_ascii_case("block") || key.eq_ignore_ascii_case("blk") {
            return Some(val);
        }
        return None;
    }
    // Java/ICU `In...` block prefix (case-sensitive `"In"`, non-empty suffix required).
    if name.starts_with("In") && name.len() > 2 {
        return name.get(2..);
    }
    None
}

/// Tests whether `ch` is contained in `class` via binary search over its sorted ranges.
///
/// Relies on [`ClassUnicode::ranges`] returning canonicalized, sorted, non-overlapping inclusive
/// `[start, end]` ranges, yielding `O(log R)` membership lookup for `R` ranges.
///
/// # Arguments
/// * `class` - Canonicalized Unicode character class whose ranges are searched.
/// * `ch` - Unicode scalar value to test for membership.
///
/// # Returns
/// `true` if `ch` lies within any inclusive range of `class`, `false` otherwise.
#[inline]
#[must_use]
pub fn class_contains(class: &ClassUnicode, ch: char) -> bool {
    let ranges = class.ranges();
    ranges
        .binary_search_by(|range| {
            // `binary_search_by` expects the ordering of `range` relative to target `ch`.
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
/// Expands every range in `class` to include all Unicode simple case-folding equivalents
/// (1:1 scalar mappings per UTS #18 Level 1, e.g., `'k'`, `'K'`, and Kelvin sign `U+212A`).
///
/// # Arguments
/// * `class` - Mutable [`ClassUnicode`] to expand in-place with simple case-fold equivalents.
///
/// # Returns
/// `Ok(())` on success.
///
/// # Errors
/// Returns [`RegexError`] with [`crate::RegexErrorKind::CompilationFailed`] if Unicode case
/// folding data is unavailable.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Default `UNICODE_CASE` semantics for `(?i)`
pub fn case_fold_class(class: &mut ClassUnicode) -> Result<(), RegexError> {
    class
        .try_case_fold_simple()
        .map_err(|e| RegexError::compilation_failed(format!("Unicode case fold failed: {e}")))
}

/// Tests equality between two Unicode scalar values under `UNICODE_CASE` simple case folding.
///
/// Uses an ASCII fast path when both scalars are ASCII (`<= 0x7F`), and otherwise builds a
/// single-character [`ClassUnicode`] for `a`, applies `try_case_fold_simple`, and tests whether
/// `b` falls within the resulting equivalence class.
///
/// # Arguments
/// * `a` - First Unicode scalar value (e.g., pattern literal or captured character).
/// * `b` - Second Unicode scalar value (e.g., input text character).
///
/// # Returns
/// `true` if `a` and `b` are equal under Unicode simple case folding, `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Case-insensitive matching under `UNICODE_CASE`
#[must_use]
pub fn chars_equal_case_insensitive(a: char, b: char) -> bool {
    // Exact scalar match short-circuits without case-folding tables.
    if a == b {
        return true;
    }
    // Fast path for pure ASCII pairs avoids constructing a `ClassUnicode`.
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(&b);
    }
    // Expand `a` to its Unicode simple case-folding equivalence class and test `b`.
    let mut cls = single_char_class(a);
    if cls.try_case_fold_simple().is_err() {
        return a == b;
    }
    class_contains(&cls, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_property_allowlist_and_bounds() {
        let long_name = "L".repeat(MAX_UNICODE_PROP_NAME_BYTES + 1);
        for bad in [
            "",
            "   ",
            long_name.as_str(),
            "Lu}a{Ll",
            "Lu\\d",
            "Lu;rm",
            "Lu\0",
            "Greek\u{00E9}",
            "L]a[",
        ] {
            assert!(
                resolve_unicode_property(bad, false, 0).is_err(),
                "expected Err for disallowed property name {bad:?}"
            );
        }
        assert!(
            resolve_regex_syntax_class(&"a".repeat(MAX_REGEX_SYNTAX_SNIPPET_BYTES + 1)).is_none()
        );
        assert!(resolve_unicode_property("Lu", false, 0).is_ok());
        assert!(resolve_unicode_property("Alpha", false, 0).is_ok());
        assert!(resolve_unicode_property("InBasicLatin", false, 0).is_ok());
        assert!(resolve_unicode_property("Block=Greek", false, 0).is_ok());
        assert!(resolve_unicode_property("IsAlphabetic", false, 0).is_ok());
    }
}
