//! Escape scheme scanning and unescaping (`escapeBlock` / `escapeCharacter`) for text parsing.
//!
//! # Purpose and Architecture Role
//!
//! This module implements DFDL 1.0 text escape-scheme handling inside `ParserEngine`.
//! When a simple element has an active `dfdl:escapeScheme`, raw text in the bitstream
//! may contain delimiters or escape characters that are protected from normal delimiter
//! termination and must be unescaped before infoset value conversion.
//!
//! Escape processing splits along two axes:
//!
//! 1. **Length kind / framing axis**:
//!    - **Delimited byte-aligned text** (`read_byte_delimited_escaped`): Scans byte units
//!      from `BitReader` until an unescaped active delimiter or EOF. In `EscapeBlock` mode
//!      it strips block markers and unescapes inline; in `EscapeCharacter` mode it preserves
//!      escape markers in the scanned byte buffer and returns metadata so the caller can
//!      decode bytes to UTF-8 first and then call `unescape_escape_character_text`.
//!    - **Delimited sub-byte text** (`read_sub_byte_delimited_escaped`): Scans fixed-width
//!      `cb`-bit character codes (e.g., 5-bit, 6-bit, or 7-bit packed encodings), handles
//!      raw-byte padding (`%#rXX;`), and produces an unescaped `String`.
//!    - **Bounded-length text** (`unescape_bounded_text`): Operates on an already-decoded
//!      `&str` for `explicit`, `prefixed`, `pattern`, or `endOfParent` length kinds, where
//!      in-scope delimiters do not terminate the element.
//! 2. **Escape kind axis** (`EscapeKind`):
//!    - `EscapeBlock`: Delimited by `dfdl:escapeBlockStart` and `dfdl:escapeBlockEnd`, with
//!      optional `dfdl:escapeEscapeCharacter` to escape `escapeBlockEnd` (or itself before
//!      a closing `escapeBlockEnd`).
//!    - `EscapeCharacter`: Single-character prefix `dfdl:escapeCharacter` with optional
//!      `dfdl:escapeEscapeCharacter`, `dfdl:extraEscapedCharacters`, and
//!      `dfdl:escapeCharacterPolicy` (`all` vs `delimiters`).
//!
//! # Caller Contract (`already_trimmed` & Decode Ordering)
//!
//! ```text
//! Entry point                     | Input      | Output         | Who runs unescape_escape_character_text?
//! --------------------------------|------------|----------------|-----------------------------------------
//! read_byte_delimited_escaped     | BitReader  | Vec<u8>        | Caller (post-decode) for EscapeCharacter;
//!                                 |            | + metadata     | inline for EscapeBlock (already_trimmed=true
//!                                 |            |                | iff block opened).
//! read_sub_byte_delimited_escaped | BitReader  | String         | Inline for EscapeCharacter (returns true);
//!                                 |            | + trimmed flag | inline for EscapeBlock if opened (true),
//!                                 |            |                | else raw_trimmed = pad_raw_byte.is_some().
//! unescape_bounded_text           | &str       | String         | Inline for EscapeCharacter (returns true);
//!                                 |            | + trimmed flag | inline for EscapeBlock if opened (true),
//!                                 |            |                | else returns (raw, false).
//! ```
//!
//! # Key Invariants
//!
//! - **Speculative lookahead**: All multi-character/byte peeks use `BitReader::checkpoint`
//!   and `BitReader::rollback` so failed probes leave the bitstream cursor untouched.
//! - **Trimming coordination**: Functions return an `already_trimmed` / `raw_trimmed`
//!   boolean indicating whether leading/trailing padding was already stripped, preventing
//!   callers from double-trimming unescaped content (which could otherwise strip escaped
//!   pad characters).
//! - **Delimiter conflict rule**: Under `EscapeCharacter`, neither `escapeCharacter` nor
//!   `escapeEscapeCharacter` may be the leading character of any active delimiter.
//! - **Strict code preservation**: Unmapped sub-byte codes obey `encodingErrorPolicy`.
//!
//! # Unescaping Rules Summary
//!
//! ```text
//! EscapeBlock (delimiter-agnostic block body):
//!   [pad*] bs  ...body...  be  [pad*]  (delim | EOF)
//!   Inside body (when eec is defined):
//!     - !be.starts_with(eec):
//!         (2k)   * eec + be + [pad*] + (delim|EOF) -> k * eec, then close block
//!         (2k)   * eec + be + <more body>          -> k * eec + literal be, continue
//!         (2k+1) * eec + be                        -> k * eec + literal be, continue
//!         n      * eec + <not be>                  -> n * eec, continue
//!     - be.starts_with(eec) (e.g. eec == "\"" and be == "\""):
//!         eec + eec + be + [pad*] + (delim|EOF)    -> literal eec, next iter closes on be
//!         eec + be                                 -> literal be, continue
//!         be                                       -> close block
//!
//! EscapeCharacter (left-to-right pass after pad trim):
//!   1. eec + ec                         -> literal ec
//!   2. eec (when eec != ec)             -> literal eec
//!   3. ec + extra_escaped               -> literal extra_escaped char
//!   4. ec + active_delim (Delimiters)   -> literal active_delim
//!   5. ec + other (Delimiters)          -> literal ec (except paired eec(ec eec)*ec chain)
//!   6. ec + ec (All, eec is None)       -> literal ec
//!   7. ec + char (All)                  -> literal char (dangling ec at end is dropped)
//! ```
//!
//! # Error Conditions
//!
//! - `DFDLErrorKind::SchemaDefinition`:
//!   - Dynamic `dfdl:escapeCharacter` evaluates to `0` or `> 1` characters, or contains invalid
//!     DFDL property entity syntax.
//!   - Dynamic `dfdl:escapeEscapeCharacter` evaluates to `> 1` characters, or contains invalid
//!     DFDL property entity syntax.
//!   - Under `EscapeKind::EscapeCharacter`, any active `dfdl:separator` or `dfdl:terminator`
//!     starts with `escapeCharacter` or `escapeEscapeCharacter` (per [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)).
//! - `DFDLErrorKind::Parse`:
//!   - An `EscapeBlock` opens with `escapeBlockStart` but reaches EOF or sub-unit remainder
//!     before an unescaped `escapeBlockEnd`.
//!   - An `EscapeBlock` closes with `escapeBlockEnd` followed by non-padding characters before
//!     the next active delimiter or end of bounded region.
//!   - A sub-byte character code is unmapped in the active encoding while
//!     `dfdl:encodingErrorPolicy="error"`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`dfdl:escapeScheme` properties and unescaping semantics)
//! - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Padding and trimming interaction with escape blocks)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Delimited length kind scanning with escape schemes)
//! - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136) (`dfdl:encodingErrorPolicy`)
//! - [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240) (Escape scheme property definitions)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::ParseInfosetSink;
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::traits::ByteSource;
use dfdl_core::util::{try_extend_from_slice, try_push};
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::EscapeKind;

use super::super::ParserEngine;

/// Outcome from scanning byte-aligned delimited text with an active `dfdl:escapeScheme`.
///
/// Because `EscapeBlock` unescapes inline while `EscapeCharacter` defers string-level
/// unescaping until after byte-to-UTF-8 decoding, this struct tells the caller whether
/// trimming already occurred and carries any evaluated escape parameters needed for the
/// post-decode `unescape_escape_character_text` pass.
///
/// # Invariants
///
/// - When `EscapeKind::EscapeBlock` was used: `ec_opt`, `eec_opt`, and `escape_char_delims`
///   are all `None`; `already_trimmed` is `true` iff `escapeBlockStart` opened a block.
/// - When `EscapeKind::EscapeCharacter` was used: `already_trimmed` is `false` and
///   `escape_char_delims` is `Some(...)` so the caller trims and unescapes after decoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
pub(super) struct ByteDelimitedEscapeResult {
    /// `true` when leading/trailing padding was already stripped during escape scanning
    /// (specifically when an `EscapeBlock` opened and closed), so the caller must skip
    /// post-decode trimming.
    pub(super) already_trimmed: bool,
    /// Evaluated `dfdl:escapeCharacter` string when `escapeKind="escapeCharacter"`,
    /// or `None` for `escapeBlock`.
    pub(super) ec_opt: Option<String>,
    /// Evaluated `dfdl:escapeEscapeCharacter` string when `escapeKind="escapeCharacter"`
    /// and a non-empty escape-escape character is configured, or `None` otherwise.
    pub(super) eec_opt: Option<String>,
    /// Ordered list of active delimiters collected for `EscapeCharacterPolicy::Delimiters`
    /// post-decode unescaping, or `None` when scanning under `EscapeBlock`.
    pub(super) escape_char_delims: Option<Vec<EscapeDelimSpec>>,
}

/// Options for trimming and decoding a slice of sub-byte character codes.
///
/// Sub-byte encodings pack one character per `char_bits` bits (`cb`), and DFDL allows
/// raw-byte padding (`%#rXX;`) whose masked code unit may not correspond to a normal
/// printable character. This struct groups all parameters needed to trim pad codes
/// before decoding the remaining code units into a UTF-8 `String`.
///
/// # Invariants
///
/// - `char_bits` matches the bit width of `encoding` (`1..=8`).
/// - Every entry in `codes` is already right-aligned in its low `char_bits` bits.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
pub(super) struct SubByteDecodeOpts<'a> {
    /// Concrete sub-byte character encoding used to map `cb`-bit codes to Unicode `char`s.
    pub(super) encoding: &'a dfdl_core::encoding::EncodingKind,
    /// Bit width of each character code unit in the sub-byte encoding (e.g., 5, 6, or 7 bits).
    pub(super) char_bits: usize,
    /// Optional raw pad byte from `%#rXX;` syntax; masked to `char_bits` bits before
    /// comparing against scanned code units. `None` when padding is character-based.
    pub(super) pad_raw_byte: Option<u8>,
    /// Whether to strip leading pad codes matching `pad_raw_byte` (per `dfdl:textPadKind`
    /// and `dfdl:textTrimKind`).
    pub(super) trim_leading: bool,
    /// Whether to strip trailing pad codes matching `pad_raw_byte`.
    pub(super) trim_trailing: bool,
    /// Target DFDL simple type, used to preserve a single `'0'` when a non-empty numeric
    /// field consists entirely of `'0'` pad codes.
    pub(super) simple_type: dfdl_core::infoset::DfdlSimpleType,
    /// `true` when `dfdl:encodingErrorPolicy="error"`, causing unmapped code units to
    /// fail with a parse error rather than producing a replacement character.
    pub(super) encoding_error_policy_error: bool,
}

/// Request parameters for reading sub-byte delimited text with an escape scheme.
///
/// Bundles the sub-byte framing geometry, compiled escape scheme, padding/trimming
/// settings, expression-evaluation context, and active terminating delimiters for
/// `ParserEngine::read_sub_byte_delimited_escaped`.
///
/// # Invariants
///
/// - `cb` is in `1..=8` (character code bit width for the sub-byte encoding).
/// - When `pad_raw_byte` is `Some(rb)`, `(u64::from(rb) & ((1u64 << cb) - 1))` defines
///   the exact code unit trimmed before decoding rather than `pad_decoded`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
pub(super) struct SubByteEscapedDelimReq<'a> {
    /// Character bit width (`char_bits`) of the sub-byte encoding.
    pub(super) cb: usize,
    /// Sub-byte `EncodingKind` used to decode each `cb`-bit integer code.
    pub(super) sub_byte_encoding: &'a dfdl_core::encoding::EncodingKind,
    /// Compiled `dfdl:escapeScheme` attached to the element being parsed.
    pub(super) scheme: &'a dfdl_sir::semantic::CompiledEscapeScheme,
    /// Semantic term metadata (encoding error policy, expression namespaces, term ID).
    pub(super) term: &'a SemanticTerm,
    /// Decoded character representation of `dfdl:textStringPadCharacter` (or numeric/etc. pad char).
    pub(super) pad_decoded: &'a str,
    /// Optional raw-byte pad value (`%#rXX;`), taking precedence over `pad_decoded` for
    /// code-level trimming when present.
    pub(super) pad_raw_byte: Option<u8>,
    /// Whether leading pad characters/codes should be trimmed.
    pub(super) trim_leading: bool,
    /// Whether trailing pad characters/codes should be trimmed.
    pub(super) trim_trailing: bool,
    /// Target simple type for numeric all-zero-pad preservation.
    pub(super) simple_type: dfdl_core::infoset::DfdlSimpleType,
    /// Infoset builder providing current context for DFDL expression evaluation of
    /// `escapeCharacter` / `escapeEscapeCharacter`.
    pub(super) builder: &'a dyn ParseInfosetSink,
    /// Optional element name used for error diagnostics and expression context.
    pub(super) elem_name: Option<&'a str>,
    /// Active local `dfdl:separator` string if inside a separated sequence, or `None`.
    pub(super) sep_str: Option<&'a str>,
    /// Active local `dfdl:terminator` string if the term defines a terminator, or `None`.
    pub(super) term_str: Option<&'a str>,
}

/// Request parameters for reading byte-aligned delimited text with an escape scheme.
///
/// Passed to `ParserEngine::read_byte_delimited_escaped` to supply the escape scheme,
/// padding rules, expression context, active delimiters, and character-unit sizing
/// (`unit_bytes` / `unit_bits` and UTF-8 / UTF-16 variable-width flags).
///
/// # Invariants
///
/// - `unit_bits == unit_bytes * 8` and `unit_bytes >= 1`.
/// - `is_utf8` and `utf16_var` are mutually exclusive; `is_utf16_be` is meaningful
///   only when `utf16_var` is `true` (or fixed 2-byte UTF-16).
/// - When `pad_raw_byte` is `Some`, raw-byte padding (`%#rXX;`) overrides `pad_decoded`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
pub(super) struct ByteEscapedDelimReq<'a> {
    /// Compiled `dfdl:escapeScheme` attached to the element being parsed.
    pub(super) scheme: &'a dfdl_sir::semantic::CompiledEscapeScheme,
    /// Semantic term metadata (encoding reference, expression namespaces, term ID).
    pub(super) term: &'a SemanticTerm,
    /// Decoded pad character string used when `pad_raw_byte` is `None`.
    pub(super) pad_decoded: &'a str,
    /// Optional raw-byte pad value (`%#rXX;`) overriding character-encoded `pad_decoded`.
    pub(super) pad_raw_byte: Option<u8>,
    /// Whether leading padding should be trimmed around `escapeBlockStart` or raw data.
    pub(super) trim_leading: bool,
    /// Whether trailing padding should be trimmed after `escapeBlockEnd` or raw data.
    pub(super) trim_trailing: bool,
    /// Infoset builder providing runtime context for DFDL escape-character expressions.
    pub(super) builder: &'a dyn ParseInfosetSink,
    /// Optional element name for expression context and diagnostics.
    pub(super) elem_name: Option<&'a str>,
    /// Active local `dfdl:separator` string if inside a separated sequence, or `None`.
    pub(super) sep_str: Option<&'a str>,
    /// Active local `dfdl:terminator` string if the term defines a terminator, or `None`.
    pub(super) term_str: Option<&'a str>,
    /// `true` when the effective encoding is UTF-8 (enables multi-byte scalar reading).
    pub(super) is_utf8: bool,
    /// `true` when the effective encoding is UTF-16 (variable 2- or 4-byte code units).
    pub(super) utf16_var: bool,
    /// `true` for big-endian UTF-16 (`UTF-16BE`), `false` for little-endian (`UTF-16LE`).
    pub(super) is_utf16_be: bool,
    /// Minimum character code-unit size in bytes:
    /// `1` for ASCII/ISO-8859-1/EBCDIC/UTF-8, `2` for UTF-16LE/BE, `4` for UTF-32LE/BE.
    /// Determines fixed-width step size in `EscapeBlock` and fallback loops.
    pub(super) unit_bytes: usize,
    /// Minimum character code-unit size in bits (`unit_bytes * 8`).
    /// Used to guard `available_bits()` before consuming complete character units.
    pub(super) unit_bits: usize,
}

/// Request parameters for unescaping a bounded-length text payload string.
///
/// Used by `ParserEngine::unescape_bounded_text` for `explicit`, `prefixed`, `pattern`,
/// and `endOfParent` length kinds, where the payload boundaries are already known and
/// in-scope delimiters are not active.
///
/// # Invariants
///
/// - Because the bounded payload has already been decoded to `&str`, character-level
///   `pad_decoded` trimming applies directly (raw-byte `%#rXX;` trimming, if any, is
///   handled prior to decoding).
/// - Active delimiters do not terminate or participate in unescaping bounded elements.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
pub(super) struct BoundedUnescapeReq<'a> {
    /// Compiled `dfdl:escapeScheme` attached to the bounded element.
    pub(super) scheme: &'a dfdl_sir::semantic::CompiledEscapeScheme,
    /// Semantic term metadata (encoding reference, expression namespaces, term ID).
    pub(super) term: &'a SemanticTerm,
    /// Decoded pad character string to trim before/after block markers or escape scanning.
    pub(super) pad_decoded: &'a str,
    /// Whether leading pad characters should be trimmed.
    pub(super) trim_leading: bool,
    /// Whether trailing pad characters should be trimmed.
    pub(super) trim_trailing: bool,
    /// Infoset builder providing context for dynamic `escapeCharacter` /
    /// `escapeEscapeCharacter` expressions.
    pub(super) builder: &'a dyn ParseInfosetSink,
    /// Optional element name for diagnostics and expression evaluation.
    pub(super) elem_name: Option<&'a str>,
}

/// Options for unescaping `escapeCharacter`-encoded text payloads.
///
/// Consumed by `unescape_escape_character_text` after raw bytes/codes have been
/// decoded to a UTF-8 `&str`. Encapsulates evaluated escape characters, extra escaped
/// characters, escape policy, active delimiters, and padding/trimming behavior.
///
/// # Invariants
///
/// - `ec` and `eec`, when `Some`, are each validated to a single Unicode scalar (or `None`
///   if `eec` was empty).
/// - `delimiters` is non-empty for delimited elements under `EscapeCharacterPolicy::Delimiters`
///   and empty (`&[]`) for bounded elements (`explicit`, `prefixed`, `pattern`, `endOfParent`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
pub(super) struct EscapeCharTextOpts<'a> {
    /// Evaluated single-character `dfdl:escapeCharacter`, or `None` if absent.
    pub(super) ec: Option<&'a str>,
    /// Evaluated single-character `dfdl:escapeEscapeCharacter`, or `None` if absent/empty.
    pub(super) eec: Option<&'a str>,
    /// Additional characters that `escapeCharacter` escapes even under
    /// `EscapeCharacterPolicy::Delimiters` (`dfdl:extraEscapedCharacters`).
    pub(super) extra_escaped: &'a [char],
    /// Policy governing whether `escapeCharacter` escapes only delimiters/extra chars
    /// (`Delimiters`) or any following character (`All`).
    pub(super) policy: dfdl_sir::types::EscapeCharacterPolicy,
    /// Active delimiters that `escapeCharacter` protects when `policy` is `Delimiters`.
    /// Empty for bounded-length elements.
    pub(super) delimiters: &'a [EscapeDelimSpec],
    /// Decoded pad string stripped from both ends prior to unescaping when non-empty.
    pub(super) pad_decoded: &'a str,
    /// Whether to strip leading `pad_decoded` occurrences before unescaping.
    pub(super) trim_leading: bool,
    /// Whether to strip trailing `pad_decoded` occurrences before unescaping.
    pub(super) trim_trailing: bool,
    /// Effective `EncodingKind` used for encoding-aware delimiter prefix matching
    /// (e.g. DFDL character-class entities like `%WSP*;` or `%NL;`), if available.
    pub(super) encoding: Option<&'a dfdl_core::encoding::EncodingKind>,
}

/// Trims optional raw-byte pad codes (`%#rXX;` masked to `cb` bits) from sub-byte codes
/// and decodes the remaining code units according to `opts.encoding`.
///
/// When `opts.pad_raw_byte` is `Some`, padding is trimmed at the raw code-unit level
/// before decoding so unmapped or control pad bytes do not trigger decoding errors.
/// For numeric simple types padded with `'0'`, an all-pad non-empty input retains one
/// `'0'` code so `"000"` decodes to `"0"` rather than `""`.
///
/// # Arguments
///
/// * `codes` - Slice of raw `cb`-bit sub-byte character codes scanned from the bitstream.
/// * `opts` - Trimming flags, raw pad byte, numeric type hint, and encoding error policy.
///
/// # Returns
///
/// A tuple `(decoded, raw_trimmed)` where `decoded` is the UTF-8 string of retained codes
/// and `raw_trimmed` is `true` iff `opts.pad_raw_byte` was `Some` (meaning raw-level
/// trimming already ran and callers must not perform character-level trimming again).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` if `opts.encoding_error_policy_error` is `true` and
/// any retained code unit has no mapping in `opts.encoding`.
///
/// # Examples
///
/// ```text
/// codes = [0x00, 0x00, 0x41, 0x42, 0x00], pad_raw_byte = Some(0x00), trim_leading = true, trim_trailing = true
///   -> ("AB", true)
/// codes = [0x30, 0x30, 0x30], pad_raw_byte = Some(0x30) ('0'), simple_type = xs:int
///   -> ("0", true)   // single '0' retained for numeric type
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
pub(super) fn decode_trimmed_sub_byte_codes(
    codes: &[u64],
    opts: &SubByteDecodeOpts<'_>,
) -> DFDLResult<(String, bool)> {
    let cb = opts.char_bits;
    let sub_byte_encoding = opts.encoding;
    let pad_raw_byte = opts.pad_raw_byte;
    let trim_leading = opts.trim_leading;
    let trim_trailing = opts.trim_trailing;
    let simple_type = opts.simple_type;
    let encoding_error_policy_error = opts.encoding_error_policy_error;
    // Trim raw pad codes before character decoding so unmapped pad bytes never fail strict decode.
    // Character-based padding (when `pad_raw_byte` is `None`) is left to the caller or
    // `unescape_escape_character_text`.
    let slice = if let Some(rb) = pad_raw_byte {
        // Mask the raw pad byte to the sub-byte character width `cb` (e.g. 5..7 bits).
        // `saturating_sub(1)` safely yields `0` if `cb == 0` without underflow.
        let mask = (1u64 << cb).saturating_sub(1);
        let pad_code = u64::from(rb) & mask;
        // Locate the first non-pad code when leading trimming is active.
        // If every code equals `pad_code`, `start` becomes `codes.len()`.
        let start = if trim_leading {
            codes
                .iter()
                .position(|&c| c != pad_code)
                .unwrap_or(codes.len())
        } else {
            0
        };
        // Locate one past the last non-pad code in `[start..]` when trailing trimming is active.
        // Searching only `codes[start..]` ensures `end >= start` even when all codes are pad codes.
        let end = if trim_trailing {
            codes
                .get(start..)
                .and_then(|s| {
                    s.iter()
                        .rposition(|&c| c != pad_code)
                        .map(|i| start.saturating_add(i).saturating_add(1))
                })
                .unwrap_or(start)
        } else {
            codes.len()
        };
        // Numeric fields composed entirely of `'0'` pad codes must preserve one `'0'` digit
        // so e.g. `"000"` parses as numeric zero instead of an empty string error.
        if simple_type.is_numeric()
            && !codes.is_empty()
            && dfdl_core::encoding::decode_sub_byte_char_strict(pad_code, sub_byte_encoding)
                == Some('0')
            && start >= end
        {
            codes.get(..1).unwrap_or(&[])
        } else {
            codes.get(start..end).unwrap_or(&[])
        }
    } else {
        codes
    };
    // Decode every retained code unit while honoring `encodingErrorPolicy`.
    // Pre-allocating `slice.len()` avoids reallocations in the common ASCII-compatible case.
    let mut out = String::with_capacity(slice.len());
    for &code in slice {
        out.push(decode_sub_byte_with_policy(
            code,
            sub_byte_encoding,
            encoding_error_policy_error,
        )?);
    }
    // Report `raw_trimmed = true` iff `pad_raw_byte` was active so callers skip double-trimming.
    Ok((out, pad_raw_byte.is_some()))
}

/// Escaped delimiter specification preserving delimiter text and case sensitivity.
///
/// Used both to validate that `escapeCharacter` / `escapeEscapeCharacter` do not
/// conflict with active delimiter prefixes and to match escaped delimiters under
/// `EscapeCharacterPolicy::Delimiters`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
pub(super) struct EscapeDelimSpec {
    /// Raw DFDL delimiter pattern text (may include DFDL character/class entities).
    text: String,
    /// `true` when delimiter matching ignores ASCII/Unicode letter case (`dfdl:ignoreCase="yes"`).
    ignore_case: bool,
}

impl<'a> ParserEngine<'a> {
    /// Evaluates `dfdl:escapeCharacter` or `dfdl:escapeEscapeCharacter` for `scheme` at `term`.
    ///
    /// Supports both static literal values (including DFDL character entities already
    /// resolved or literal syntax) and runtime DFDL expressions (`{ ... }`). For dynamic
    /// expressions, resolves term-scoped XML namespaces, evaluates precompiled ASTs when
    /// available, validates and decodes DFDL character entities, and verifies the single-
    /// character constraint.
    ///
    /// # Arguments
    ///
    /// * `scheme` - Compiled `dfdl:escapeScheme` providing the raw property strings and ASTs.
    /// * `is_escape_escape` - `false` to evaluate `escapeCharacter` (must be 1 char);
    ///   `true` to evaluate `escapeEscapeCharacter` (may be empty/0 or 1 char).
    /// * `term` - Semantic term whose ID and namespace bindings scope any DFDL expression.
    /// * `builder` - Infoset builder providing context nodes for XPath expression evaluation.
    /// * `elem_name` - Optional element name for diagnostics and expression context.
    ///
    /// # Returns
    ///
    /// `Ok(None)` if the property is unset or `is_escape_escape` evaluates to `""`;
    /// otherwise `Ok(Some(single_char_string))`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if an evaluated expression produces invalid
    /// DFDL property entities or does not resolve to a single character (for `escapeCharacter`)
    /// or at most one character (for `escapeEscapeCharacter`).
    ///
    /// # Examples
    ///
    /// ```text
    /// escapeCharacter = "\\"             -> Ok(Some("\\"))
    /// escapeEscapeCharacter = ""         -> Ok(None)
    /// escapeCharacter = "{/hdr/escChar}" -> evaluates XPath, decodes entities, verifies len == 1
    /// escapeCharacter = "{ 'ab' }"       -> Err(SchemaDefinition)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    fn eval_escape_char_prop_at(
        &mut self,
        scheme: &dfdl_sir::semantic::CompiledEscapeScheme,
        is_escape_escape: bool,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<Option<String>> {
        // Select property slot, diagnostic key, and emptiness rule based on `is_escape_escape`.
        // `dfdl:escapeEscapeCharacter` may evaluate to `""` (meaning no escape-escape char),
        // whereas `dfdl:escapeCharacter` must always resolve to a single character.
        let (raw_opt, key, allow_empty) = if is_escape_escape {
            (
                scheme.escape_escape_character.as_ref(),
                "escapeEscapeCharacter",
                true,
            )
        } else {
            (scheme.escape_character.as_ref(), "escapeCharacter", false)
        };
        let Some(raw) = raw_opt else {
            return Ok(None);
        };
        // Fast path for static property values (non-expression literals):
        // unwrap literal syntax if wrapped and map empty `escapeEscapeCharacter` to `None`.
        if !dfdl_core::expr::is_expression(raw) {
            let lit = match dfdl_core::expr::PropertySyntax::parse(raw) {
                dfdl_core::expr::PropertySyntax::Literal(l) => l,
                _ => raw.as_str(),
            };
            return Ok((!allow_empty || !lit.is_empty()).then(|| String::from(lit)));
        }
        // Resolve term-scoped namespaces and precompiled expression entry (or deferred SDE, `SIR-01`).
        let prop_key =
            dfdl_sir::semantic::DynamicPropertyKey::from_dfdl_name(key).ok_or_else(|| {
                DFDLError::internal_invariant_static(
                    "Internal SIR invariant error: unknown escape-scheme property key",
                )
            })?;
        let origin = dfdl_sir::semantic::ExprOrigin::DynamicProperty(prop_key);
        let ns = self.core.schema.term_origin_namespaces(term.id, origin);
        let entry_opt = self.core.schema.resolve_term_expr(term.id, origin)?;
        let Some(ast) = entry_opt.and_then(|e| e.ast.as_ref()).or(match key {
            "escapeCharacter" => scheme.escape_character_ast.as_deref(),
            "escapeEscapeCharacter" => scheme.escape_escape_character_ast.as_deref(),
            _ => None,
        }) else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR invariant error: missing precompiled escape-scheme expression AST",
            ));
        };
        let evaluated = self.evaluate_ast_at(
            ast,
            entry_opt.is_none_or(|e| e.needs_infoset_doc),
            builder,
            elem_name,
            Some(ns),
        )?;
        // Validate DFDL entity syntax produced by the expression and decode character entities
        // (e.g., `%SP;`, `%NL;`, `%#x0A;`) before checking character count.
        dfdl_core::properties::entities::validate_dfdl_property_entities_evaluated(
            key, &evaluated,
        )?;
        let decoded = dfdl_core::properties::decode_dfdl_character_entities(&evaluated);
        // Enforce DFDL §13.2.1 length: exactly 1 char for escapeCharacter, 0 or 1 for escapeEscapeCharacter.
        let char_len = decoded.chars().count();
        if (!allow_empty && char_len != 1) || (allow_empty && char_len > 1) {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidEscapeScheme,
                &alloc::format!(
                    "Schema Definition Error: Property '{}' must evaluate to a single character, got '{}'",
                    key, decoded
                ),
            ));
        }
        // Normalize empty `escapeEscapeCharacter` result to `None` so callers only check `Some`.
        Ok((!allow_empty || !decoded.is_empty()).then_some(decoded))
    }

    /// Collects all currently active delimiters in priority order without duplicates.
    ///
    /// Gathers the element's local `term_str` and `sep_str` followed by enclosing
    /// `in_scope_delimiters` and `in_scope_terminators` from innermost to outermost
    /// scope. Empty strings and exact `(text, ignore_case)` duplicates are ignored.
    ///
    /// # Arguments
    ///
    /// * `sep_str` - Local separator delimiter for the current sequence item, if any.
    /// * `term_str` - Local terminator delimiter for the current term, if any.
    ///
    /// # Returns
    ///
    /// Deduplicated `Vec<EscapeDelimSpec>` used both for delimiter-prefix conflict checks
    /// and for `EscapeCharacterPolicy::Delimiters` unescaping.
    ///
    /// # Examples
    ///
    /// ```text
    /// term_str = Some(";"), sep_str = Some(","), enclosing = ["\n", ","]
    ///   -> [EscapeDelimSpec(";"), EscapeDelimSpec(","), EscapeDelimSpec("\n")]
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    fn collect_escape_delimiters(
        &self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> DFDLResult<Vec<EscapeDelimSpec>> {
        let mut delims: Vec<EscapeDelimSpec> = Vec::new();
        // Helper closure to skip empty strings and deduplicate `(text, ignore_case)` pairs.
        let mut push_unique = |spec: EscapeDelimSpec| -> DFDLResult<()> {
            if !spec.text.is_empty()
                && !delims
                    .iter()
                    .any(|e| e.text == spec.text && e.ignore_case == spec.ignore_case)
            {
                try_push(&mut delims, spec)?;
            }
            Ok(())
        };
        if let Some(t) = term_str {
            push_unique(EscapeDelimSpec {
                text: String::from(t),
                ignore_case: self.delim_scope.ignore_case,
            })?;
        }
        if let Some(s) = sep_str {
            push_unique(EscapeDelimSpec {
                text: String::from(s),
                ignore_case: self.delim_scope.ignore_case,
            })?;
        }
        for d in self
            .delim_scope
            .in_scope_delimiters
            .iter()
            .rev()
            .chain(self.delim_scope.in_scope_terminators.iter().rev())
        {
            push_unique(EscapeDelimSpec {
                text: d.text.clone(),
                ignore_case: d.ignore_case,
            })?;
        }
        Ok(delims)
    }

    /// Scans delimited text in sub-byte encodings while honoring `dfdl:escapeScheme`, returning `true` if padding was already trimmed.
    ///
    /// Handles both `EscapeKind::EscapeBlock` and `EscapeKind::EscapeCharacter` at
    /// `req.cb`-bit character granularity:
    /// - Under `EscapeBlock`, optionally skips leading padding to detect `escapeBlockStart`,
    ///   then scans until an unescaped `escapeBlockEnd` followed by optional trailing padding
    ///   and an active delimiter or EOF. When the input does not open with `escapeBlockStart`,
    ///   falls through to raw delimited scanning without block unescaping.
    /// - Under `EscapeCharacter`, validates no escape/delimiter prefix conflicts, collects
    ///   raw `cb`-bit codes while keeping escaped characters/delimiters from terminating the
    ///   scan, trims raw pad codes if configured, and applies `unescape_escape_character_text`.
    ///
    /// # Arguments
    ///
    /// * `out` - Output buffer receiving the decoded (and unescaped) UTF-8 text.
    /// * `req` - Sub-byte encoding, escape scheme, trimming flags, and delimiter context.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if padding was already trimmed (always `true` for active `EscapeBlock`
    /// and `EscapeCharacter`, and equal to `req.pad_raw_byte.is_some()` for unescaped fallback);
    /// `Ok(false)` when the caller still needs character-level padding trim.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on invalid dynamic escape properties or
    /// delimiter conflicts, and `DFDLErrorKind::Parse` on unclosed escape blocks, trailing
    /// data after `escapeBlockEnd`, or unmapped codes under `encodingErrorPolicy="error"`.
    ///
    /// # Examples
    ///
    /// ```text
    /// EscapeBlock (bs="\"", be="\"", eec="\"", sep=","):
    ///   input:  "\"a\"\"b\",next" -> out: "a\"b", returns Ok(true)
    /// EscapeCharacter (ec="\\", eec="%", policy=Delimiters, sep=","):
    ///   input:  "a\\,b%\\c,next" -> out: "a,b\\c", returns Ok(true)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    pub(super) fn read_sub_byte_delimited_escaped(
        &mut self,
        out: &mut String,
        req: &SubByteEscapedDelimReq<'_>,
    ) -> DFDLResult<bool> {
        let cb = req.cb;
        let sub_byte_encoding = req.sub_byte_encoding;
        let scheme = req.scheme;
        let term = req.term;
        let pad_decoded = req.pad_decoded;
        let pad_raw_byte = req.pad_raw_byte;
        let trim_leading = req.trim_leading;
        let trim_trailing = req.trim_trailing;
        let simple_type = req.simple_type;
        let builder = req.builder;
        let elem_name = req.elem_name;
        let sep_str = req.sep_str;
        let term_str = req.term_str;
        // Evaluate static or dynamic `escapeCharacter` and `escapeEscapeCharacter`.
        let ec = self.eval_escape_char_prop_at(scheme, false, term, builder, elem_name)?;
        let eec = self.eval_escape_char_prop_at(scheme, true, term, builder, elem_name)?;
        let bs = scheme.escape_block_start.as_deref();
        let be = scheme.escape_block_end.as_deref();

        // Speculatively checks whether the next `target.chars().count()` `cb`-bit codes
        // decode to `target`, always rolling back the reader checkpoint afterward.
        // Uses lenient `decode_sub_byte_char` during delimiter/escape probing so unmapped
        // codes simply fail equality rather than aborting speculative lookahead.
        let peek_sub_str = |engine: &mut Self, target: &str| -> bool {
            if target.is_empty() {
                return false;
            }
            let cp = engine.reader.checkpoint();
            let mut matched = true;
            for expected in target.chars() {
                match engine.reader.read_bits(cb) {
                    Ok(code)
                        if dfdl_core::encoding::decode_sub_byte_char(code, sub_byte_encoding)
                            == expected => {}
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            // Always restore the reader cursor regardless of match outcome.
            let _ = engine.reader.rollback(cp);
            matched
        };

        // Advances the bitstream by `count` `cb`-bit character units without storing codes.
        // Used after `peek_sub_str` confirms an escape marker (`bs`, `be`, `eec`, or pad).
        let consume_sub_chars = |engine: &mut Self, count: usize| -> DFDLResult<()> {
            for _ in 0..count {
                let _ = engine.reader.read_bits(cb)?;
            }
            Ok(())
        };

        // Consumes `count` `cb`-bit codes and appends them to `codes` for deferred trimming/decoding.
        // Retaining raw `u64` codes preserves `%#rXX;` raw-byte pad identity until trimming runs.
        let consume_sub_codes =
            |engine: &mut Self, count: usize, codes: &mut Vec<u64>| -> DFDLResult<()> {
                for _ in 0..count {
                    let code = engine.reader.read_bits(cb)?;
                    try_push(codes, code)?;
                }
                Ok(())
            };

        // Precompute the masked raw pad code when `%#rXX;` padding is configured.
        // Masking aligns the 8-bit pad literal to the `cb`-bit sub-byte code width.
        let pad_raw_code: Option<u64> = pad_raw_byte.map(|rb| {
            let mask = (1u64 << cb).saturating_sub(1);
            u64::from(rb) & mask
        });
        // Peeks one pad unit using either raw masked code equality or decoded pad string.
        // Leaves the bitstream cursor unchanged via checkpoint/rollback.
        let peek_sub_pad = |engine: &mut Self| -> bool {
            if let Some(pad_code) = pad_raw_code {
                let cp = engine.reader.checkpoint();
                let matched = engine.reader.read_bits(cb).is_ok_and(|c| c == pad_code);
                let _ = engine.reader.rollback(cp);
                matched
            } else {
                peek_sub_str(engine, pad_decoded)
            }
        };
        // Consumes one pad unit (`1` code for raw-byte pad, else `pad_decoded.chars().count()`).
        let consume_sub_pad = |engine: &mut Self| -> DFDLResult<()> {
            if pad_raw_code.is_some() {
                consume_sub_chars(engine, 1)
            } else {
                consume_sub_chars(engine, pad_decoded.chars().count())
            }
        };

        match scheme.escape_kind {
            dfdl_sir::types::EscapeKind::EscapeBlock => {
                let bs_str = bs.unwrap_or("");
                let be_str = be.unwrap_or("");
                // Check whether the field begins directly with `escapeBlockStart`.
                // Note: empty `bs_str` can never open an escape block.
                let mut is_block = !bs_str.is_empty() && peek_sub_str(self, bs_str);
                // If leading padding is trimmed, speculatively skip leading pad units to see if
                // `escapeBlockStart` follows; roll back if no block start is found.
                // Guard `pad_decoded != bs_str` so a pad char identical to `bs_str` is never
                // mistakenly consumed as leading padding instead of opening the escape block.
                if !is_block
                    && !bs_str.is_empty()
                    && trim_leading
                    && (pad_raw_code.is_some()
                        || (!pad_decoded.is_empty() && pad_decoded != bs_str))
                {
                    let cp = self.reader.checkpoint();
                    let mut skipped = false;
                    while !peek_sub_str(self, bs_str) && peek_sub_pad(self) {
                        consume_sub_pad(self)?;
                        skipped = true;
                    }
                    // Commit the skipped padding only when `escapeBlockStart` actually appears.
                    if skipped && peek_sub_str(self, bs_str) {
                        is_block = true;
                    } else {
                        let _ = self.reader.rollback(cp);
                    }
                }

                if is_block {
                    // Consume the opening `escapeBlockStart` marker and scan block body.
                    // Returning `Ok(true)` below informs the caller that leading & trailing pad
                    // trimming were already applied at the block boundaries.
                    consume_sub_chars(self, bs_str.chars().count())?;
                    loop {
                        // A block that reaches EOF/sub-char remainder before `escapeBlockEnd` is a parse error.
                        // Sub-byte framing requires at least `cb` bits to form another character.
                        if self.reader.available_bits() < cb {
                            return Err(DFDLError::parse_static(dfdl_core::ParseKind::EscapeSchemeError,
                                "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                            ));
                        }
                        // Handle `escapeEscapeCharacter` when present inside the block.
                        // Two sub-cases handle prefix overlap between `eec_s` and `be_str`.
                        if let Some(ref eec_s) = eec {
                            if !eec_s.is_empty() && peek_sub_str(self, eec_s) {
                                // Case A: `escapeBlockEnd` does NOT start with `eec_s`.
                                // Count a maximal run of consecutive `eec_s` occurrences to resolve parity:
                                // pairs (`run_len / 2`) yield literal `eec_s`, while an odd remainder
                                // escapes an immediately following `be_str`.
                                if !be_str.is_empty() && !be_str.starts_with(eec_s.as_str()) {
                                    let mut run_len: usize = 0;
                                    // Consume the maximal contiguous run of `eec_s` units.
                                    while peek_sub_str(self, eec_s) {
                                        consume_sub_chars(self, eec_s.chars().count())?;
                                        run_len = run_len.saturating_add(1);
                                    }
                                    if peek_sub_str(self, be_str) {
                                        // Each pair of `eec` unescapes to one literal `eec`.
                                        for _ in 0..(run_len / 2) {
                                            out.push_str(eec_s);
                                        }
                                        // Odd run: the final `eec` escapes the following `escapeBlockEnd`.
                                        if (run_len & 1) == 1 {
                                            consume_sub_chars(self, be_str.chars().count())?;
                                            out.push_str(be_str);
                                            continue;
                                        }
                                        // Even run: `escapeBlockEnd` closes the block ONLY if followed by
                                        // optional trailing padding and EOF or an active delimiter.
                                        // Checkpoint before `be_str`, probe past `be_str` + trailing pad,
                                        // and roll back so the closing check below handles the actual exit
                                        // (and trailing character diagnostics) uniformly.
                                        let cp_close = self.reader.checkpoint();
                                        consume_sub_chars(self, be_str.chars().count())?;
                                        // Skip any trailing padding only when `trim_trailing` is enabled
                                        // and a non-empty pad character or raw-byte pad code is configured.
                                        if trim_trailing
                                            && (pad_raw_code.is_some() || !pad_decoded.is_empty())
                                        {
                                            while !self
                                                .is_at_any_active_delimiter(sep_str, term_str)
                                                && peek_sub_pad(self)
                                            {
                                                consume_sub_pad(self)?;
                                            }
                                        }
                                        // Fewer than `cb` remaining bits counts as EOF at sub-byte granularity.
                                        let closes = self.reader.available_bits() < cb
                                            || self.is_at_any_active_delimiter(sep_str, term_str);
                                        let _ = self.reader.rollback(cp_close);
                                        // If trailing non-pad content follows, `be_str` cannot close the block;
                                        // emit it as literal body text and continue scanning.
                                        if !closes {
                                            consume_sub_chars(self, be_str.chars().count())?;
                                            out.push_str(be_str);
                                            continue;
                                        }
                                    } else {
                                        // Not followed by `escapeBlockEnd`: DFDL §13.2.1 retains all `eec` literally.
                                        for _ in 0..run_len {
                                            out.push_str(eec_s);
                                        }
                                        continue;
                                    }
                                } else {
                                    // Case B: `escapeBlockEnd` starts with `eec_s` (or `be_str` is empty).
                                    // For example, `eec = "\""` and `be = "\""` (or `be = "\"\""`).
                                    // Look ahead for `eec + eec + be + pad* + (delim|EOF)` first so an escaped
                                    // trailing `eec` right before the closing `be` does not prematurely close
                                    // on the middle characters.
                                    // Two-checkpoint probe: `cp` sits before the first `eec`, `cp2` sits after the second `eec`.
                                    // `cp2` speculatively tests whether `be_str` + trailing pad + (delim|EOF) follows
                                    // immediately, then rolls back so `eec` and `be` are consumed cleanly below.
                                    let cp = self.reader.checkpoint();
                                    consume_sub_chars(self, eec_s.chars().count())?;
                                    let is_trailing_eec = if !be_str.is_empty()
                                        && peek_sub_str(self, eec_s)
                                    {
                                        let cp2 = self.reader.checkpoint();
                                        consume_sub_chars(self, eec_s.chars().count())?;
                                        let ok = if peek_sub_str(self, be_str) {
                                            consume_sub_chars(self, be_str.chars().count())?;
                                            if trim_trailing
                                                && (pad_raw_code.is_some()
                                                    || !pad_decoded.is_empty())
                                            {
                                                while !self
                                                    .is_at_any_active_delimiter(sep_str, term_str)
                                                    && peek_sub_pad(self)
                                                {
                                                    consume_sub_pad(self)?;
                                                }
                                            }
                                            self.reader.available_bits() < cb
                                                || self
                                                    .is_at_any_active_delimiter(sep_str, term_str)
                                        } else {
                                            false
                                        };
                                        let _ = self.reader.rollback(cp2);
                                        ok
                                    } else {
                                        false
                                    };
                                    if is_trailing_eec {
                                        // `eec + eec` immediately before closing `escapeBlockEnd`: consume the second
                                        // `eec`, emit one literal `eec`, and let the next iteration close on `be_str`.
                                        consume_sub_chars(self, eec_s.chars().count())?;
                                        out.push_str(eec_s);
                                        continue;
                                    } else if !be_str.is_empty() && peek_sub_str(self, be_str) {
                                        // `eec + be`: escaped `escapeBlockEnd`, emit `be_str` literally.
                                        consume_sub_chars(self, be_str.chars().count())?;
                                        out.push_str(be_str);
                                        continue;
                                    } else if be_str.starts_with(eec_s.as_str()) {
                                        // Roll back so the `be_str` check below can match `escapeBlockEnd` directly.
                                        let _ = self.reader.rollback(cp);
                                    } else {
                                        // Literal `eec` not escaping anything (typically when `be_str` is empty).
                                        out.push_str(eec_s);
                                        continue;
                                    }
                                }
                            }
                        }
                        // Match unescaped closing `escapeBlockEnd`, strip trailing padding, and verify termination.
                        if !be_str.is_empty() && peek_sub_str(self, be_str) {
                            consume_sub_chars(self, be_str.chars().count())?;
                            // Consume any trailing pad units between `escapeBlockEnd` and the enclosing delimiter.
                            if trim_trailing && (pad_raw_code.is_some() || !pad_decoded.is_empty())
                            {
                                while !self.is_at_any_active_delimiter(sep_str, term_str)
                                    && peek_sub_pad(self)
                                {
                                    consume_sub_pad(self)?;
                                }
                            }
                            // Only padding may appear between `escapeBlockEnd` and the enclosing delimiter/EOF;
                            // any remaining character is a DFDL §13.2.1 parse error.
                            if self.reader.available_bits() >= cb
                                && !self.is_at_any_active_delimiter(sep_str, term_str)
                            {
                                return Err(DFDLError::parse_static(dfdl_core::ParseKind::DelimiterMismatch,
                                    "Parse Error: Unexpected trailing characters after escapeBlockEnd",
                                ));
                            }
                            break;
                        }
                        // Read and decode one literal `cb`-bit body character, enforcing `encodingErrorPolicy`.
                        let code = self.reader.read_bits(cb)?;
                        out.push(decode_sub_byte_with_policy(
                            code,
                            sub_byte_encoding,
                            term.framing.encoding_error_policy_error,
                        )?);
                    }
                    // Signal caller that block boundaries & padding were completely handled.
                    return Ok(true);
                }
            }
            EscapeKind::EscapeCharacter => {
                let ec_str = ec.as_deref().unwrap_or("");
                // Gather active delimiters and verify none starts with `ec` or `eec` (DFDL §13.2.1).
                let delims = self.collect_escape_delimiters(sep_str, term_str)?;
                validate_escape_delim_conflicts(
                    ec.as_deref(),
                    eec.as_deref(),
                    &delims,
                    sub_byte_encoding,
                )?;
                // Accumulate raw `cb`-bit codes first so raw-byte pad trimming (`%#rXX;`) runs before
                // character decoding and before string-level `unescape_escape_character_text`.
                let mut codes: Vec<u64> = Vec::new();
                while self.reader.available_bits() >= cb {
                    // Preserve `eec + ec` (or standalone `eec` when `eec != ec`) without letting `ec` escape the delimiter.
                    // Both `eec` and `ec` codes are appended to `codes` so post-decode unescaping removes `eec`.
                    if let Some(ref eec_s) = eec {
                        if !eec_s.is_empty() && peek_sub_str(self, eec_s) {
                            let cp = self.reader.checkpoint();
                            let codes_cp = codes.len();
                            consume_sub_codes(self, eec_s.chars().count(), &mut codes)?;
                            if !ec_str.is_empty() && peek_sub_str(self, ec_str) {
                                // Paired `eec + ec`: consume `ec` as escaped literal so it cannot escape a following delimiter.
                                consume_sub_codes(self, ec_str.chars().count(), &mut codes)?;
                                continue;
                            } else if eec_s.as_str() == ec_str {
                                // When `eec == ec`, roll back both reader and `codes` so the `ec` branch
                                // below handles `ec + ec` or `ec + delimiter` uniformly.
                                let _ = self.reader.rollback(cp);
                                codes.truncate(codes_cp);
                            } else {
                                // Standalone `eec` (`eec != ec`) is already pushed to `codes`; advance loop.
                                continue;
                            }
                        }
                    }
                    // When `escapeCharacter` appears, consume the escaped sequence so delimiters inside are not treated as terminators.
                    if !ec_str.is_empty() && peek_sub_str(self, ec_str) {
                        consume_sub_codes(self, ec_str.chars().count(), &mut codes)?;
                        // First check `dfdl:extraEscapedCharacters` (escaped regardless of `escapeCharacterPolicy`).
                        // Stack-allocate a 4-byte UTF-8 scratch buffer per scalar without heap allocation.
                        if let Some(&extra_ch) =
                            scheme.extra_escaped_characters.iter().find(|&&c| {
                                let mut buf = [0u8; 4];
                                peek_sub_str(self, c.encode_utf8(&mut buf))
                            })
                        {
                            let _ = extra_ch;
                            consume_sub_codes(self, 1, &mut codes)?;
                            continue;
                        }
                        if scheme.escape_character_policy
                            == dfdl_sir::types::EscapeCharacterPolicy::Delimiters
                        {
                            // Under `delimiters` policy, consume a whole active delimiter if present immediately after `ec`
                            // so the outer loop's `is_at_any_active_delimiter` check skips past it.
                            // Convert bit length to sub-byte character count via `checked_div(cb)`.
                            if let Some(delim_bits) = self.peek_active_delim_bits(sep_str, term_str)
                            {
                                let delim_chars = delim_bits.checked_div(cb).unwrap_or(0);
                                for _ in 0..delim_chars {
                                    if self.reader.available_bits() < cb {
                                        break;
                                    }
                                    consume_sub_codes(self, 1, &mut codes)?;
                                }
                            } else if let Some(ref eec_s) = eec {
                                // Look ahead for an alternating `eec (ec eec)* ec` chain so `ec` before `eec`
                                // is kept paired with `eec` consistently with `unescape_escape_character_text`.
                                // `probe_cp` stays anchored after each complete `ec + eec` pair so a trailing
                                // lone `ec` remains unconsumed for the `followed_by_ec` check below.
                                if !eec_s.is_empty()
                                    && eec_s.as_str() != ec_str
                                    && peek_sub_str(self, eec_s)
                                {
                                    let cp = self.reader.checkpoint();
                                    consume_sub_chars(self, eec_s.chars().count())?;
                                    let mut probe_cp = self.reader.checkpoint();
                                    while !ec_str.is_empty() && peek_sub_str(self, ec_str) {
                                        consume_sub_chars(self, ec_str.chars().count())?;
                                        if peek_sub_str(self, eec_s) {
                                            consume_sub_chars(self, eec_s.chars().count())?;
                                            probe_cp = self.reader.checkpoint();
                                        } else {
                                            // Lone `ec` without following `eec`: restore `probe_cp` and stop probing.
                                            let _ = self.reader.rollback(probe_cp);
                                            break;
                                        }
                                    }
                                    let followed_by_ec =
                                        !ec_str.is_empty() && peek_sub_str(self, ec_str);
                                    let _ = self.reader.rollback(cp);
                                    // Commit `eec_s` into `codes` only when the parity probe ends on `ec`.
                                    if followed_by_ec {
                                        consume_sub_codes(self, eec_s.chars().count(), &mut codes)?;
                                    }
                                }
                            }
                            continue;
                        }
                        // Under `all` policy, consume any immediately following active delimiter verbatim
                        // so multi-char delimiters are not split across escape handling (`AUD-H07`).
                        if let Some(delim_bits) = self.peek_active_delim_bits(sep_str, term_str) {
                            let delim_chars = delim_bits.checked_div(cb).unwrap_or(0);
                            for _ in 0..delim_chars {
                                if self.reader.available_bits() < cb {
                                    break;
                                }
                                consume_sub_codes(self, 1, &mut codes)?;
                            }
                            continue;
                        }
                        // Without an `escapeEscapeCharacter`, `ec + ec` escapes `ec` itself.
                        // Both `ec` occurrences remain in `codes` for post-decode reduction.
                        if eec.is_none() && peek_sub_str(self, ec_str) {
                            consume_sub_codes(self, ec_str.chars().count(), &mut codes)?;
                            continue;
                        }
                        // P1-27: ec escapes ONLY the single following character.
                        // Guard `available_bits() >= cb` so a dangling `ec` at EOF does not fail bit read.
                        if self.reader.available_bits() >= cb {
                            consume_sub_codes(self, 1, &mut codes)?;
                        }
                        continue;
                    }
                    // Stop at an unescaped active delimiter without consuming it.
                    if self.is_at_any_active_delimiter(sep_str, term_str) {
                        break;
                    }
                    consume_sub_codes(self, 1, &mut codes)?;
                }
                // Trim raw `%#rXX;` pad codes (if any) and decode to UTF-8, then unescape escape markers.
                // Clear `eff_pad` when `raw_trimmed` is true so `unescape_escape_character_text` does not
                // re-trim decoded characters that happened to match `pad_decoded`.
                let (decoded_raw, raw_trimmed) = decode_trimmed_sub_byte_codes(
                    &codes,
                    &SubByteDecodeOpts {
                        encoding: sub_byte_encoding,
                        char_bits: cb,
                        pad_raw_byte,
                        trim_leading,
                        trim_trailing,
                        simple_type,
                        encoding_error_policy_error: term.framing.encoding_error_policy_error,
                    },
                )?;
                let eff_pad = if raw_trimmed { "" } else { pad_decoded };
                *out = unescape_escape_character_text(
                    &decoded_raw,
                    &EscapeCharTextOpts {
                        ec: ec.as_deref(),
                        eec: eec.as_deref(),
                        extra_escaped: &scheme.extra_escaped_characters,
                        policy: scheme.escape_character_policy,
                        delimiters: &delims,
                        pad_decoded: eff_pad,
                        trim_leading,
                        trim_trailing,
                        encoding: Some(sub_byte_encoding),
                    },
                )?;
                return Ok(true);
            }
        }

        // Reached only for `EscapeBlock` when the input does not begin with `escapeBlockStart`:
        // scan raw sub-byte codes up to an active delimiter (or sub-character EOF remainder) and
        // decode with optional raw-byte pad trimming; character-level pad trimming remains for caller.
        let mut codes: Vec<u64> = Vec::new();
        while !self.reader.is_eof() {
            // Stop before consuming an active separator or terminator.
            if self.is_at_any_active_delimiter(sep_str, term_str) {
                break;
            }
            // Stop cleanly if fewer than `cb` trailing bits remain (no error outside an escape block).
            if self.reader.available_bits() < cb {
                break;
            }
            consume_sub_codes(self, 1, &mut codes)?;
        }
        // Apply raw `%#rXX;` trimming (if configured) and decode retained codes to UTF-8.
        let (decoded_s, raw_trimmed) = decode_trimmed_sub_byte_codes(
            &codes,
            &SubByteDecodeOpts {
                encoding: sub_byte_encoding,
                char_bits: cb,
                pad_raw_byte,
                trim_leading,
                trim_trailing,
                simple_type,
                encoding_error_policy_error: term.framing.encoding_error_policy_error,
            },
        )?;
        *out = decoded_s;
        // Inform caller whether raw-byte pad trimming already ran (`true`) or text-level trim is still needed (`false`).
        Ok(raw_trimmed)
    }

    /// Scans delimited byte-aligned text while honoring `dfdl:escapeScheme` (`EscapeBlock` or `EscapeCharacter`).
    ///
    /// Reads raw bytes into `bytes` up to the element's active terminator/separator or EOF:
    /// - Under `EscapeBlock`, probes for `escapeBlockStart` (optionally skipping leading
    ///   padding). If an escape block opens, unescapes `escapeEscapeCharacter` and
    ///   `escapeBlockEnd` inline into `bytes`, trims trailing padding after the closing
    ///   marker, validates no unexpected trailing bytes precede the delimiter/EOF, and
    ///   marks `already_trimmed = true`. If the input does not begin with `escapeBlockStart`,
    ///   scans unescaped character units up to any active delimiter with `already_trimmed = false`.
    /// - Under `EscapeCharacter`, validates no delimiter prefix conflicts, uses an ASCII stop
    ///   table fast path for single-byte encodings, keeps escaped delimiters/characters from
    ///   terminating the scan while preserving escape sequences in `bytes`, and returns the
    ///   evaluated `ec_opt`, `eec_opt`, and `escape_char_delims` so the caller can decode
    ///   `bytes` and run `unescape_escape_character_text`.
    ///
    /// # Arguments
    ///
    /// * `req` - Byte-aligned encoding geometry, escape scheme, trimming flags, and delimiters.
    /// * `bytes` - Output byte buffer appended with the scanned payload bytes.
    ///
    /// # Returns
    ///
    /// A `ByteDelimitedEscapeResult` indicating whether padding was already trimmed and
    /// carrying `EscapeCharacter` unescaping inputs when applicable.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on invalid dynamic escape properties or
    /// escape/delimiter prefix conflicts, and `DFDLErrorKind::Parse` on unclosed escape
    /// blocks, unexpected trailing characters after `escapeBlockEnd`, or bitstream read errors.
    ///
    /// # Examples
    ///
    /// ```text
    /// EscapeBlock (bs="[", be="]", eec="\\", pad=" ", trim_leading=true, trim_trailing=true, sep=","):
    ///   input: "  [a\\]b]  ,rest" -> bytes: b"a]b", already_trimmed: true
    ///   input: "  plain  ,rest"   -> bytes: b"  plain  ", already_trimmed: false
    /// EscapeCharacter (ec="\\", eec=None, sep=","):
    ///   input: "a\\,b,rest" -> bytes: b"a\\,b", already_trimmed: false, ec_opt: Some("\\")
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    pub(super) fn read_byte_delimited_escaped(
        &mut self,
        req: &ByteEscapedDelimReq<'_>,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<ByteDelimitedEscapeResult> {
        let scheme = req.scheme;
        let term = req.term;
        let pad_decoded = req.pad_decoded;
        let pad_raw_byte = req.pad_raw_byte;
        let trim_leading = req.trim_leading;
        let trim_trailing = req.trim_trailing;
        let builder = req.builder;
        let elem_name = req.elem_name;
        let sep_str = req.sep_str;
        let term_str = req.term_str;
        let is_utf8 = req.is_utf8;
        let utf16_var = req.utf16_var;
        let is_utf16_be = req.is_utf16_be;
        let unit_bytes = req.unit_bytes;
        let unit_bits = req.unit_bits;

        // Speculatively checks whether the next `target.len()` bytes match `target`,
        // rolling back the bitstream cursor in both success and failure cases.
        // Empty slices return `false` so absent/unmappable markers never trigger a match.
        let peek_bytes = |reader: &mut BitReader<dyn ByteSource + '_>, target: &[u8]| -> bool {
            if target.is_empty() {
                return false;
            }
            let cp = reader.checkpoint();
            for &expected in target {
                match reader.read_bits(8) {
                    Ok(b) if (b as u8) == expected => {}
                    _ => {
                        let _ = reader.rollback(cp);
                        return false;
                    }
                }
            }
            // Restore cursor so peeking is strictly side-effect free.
            let _ = reader.rollback(cp);
            true
        };

        // Advances `reader` by `count` bytes, discarding the consumed byte values.
        // Used after `peek_bytes` has already verified the byte sequence.
        let consume_bytes =
            |reader: &mut BitReader<dyn ByteSource + '_>, count: usize| -> DFDLResult<()> {
                for _ in 0..count {
                    let _ = reader.read_bits(8)?;
                }
                Ok(())
            };

        // Evaluate static or dynamic `escapeCharacter` and `escapeEscapeCharacter`.
        let ec_str_opt = self.eval_escape_char_prop_at(scheme, false, term, builder, elem_name)?;
        let eec_str_opt = self.eval_escape_char_prop_at(scheme, true, term, builder, elem_name)?;
        // Pre-encode escape markers and extra-escaped characters into the element's byte encoding.
        // Characters unrepresentable in `eff_enc` become `None` (skipped) so they cannot falsely match.
        // Note: `find_unmappable_char` prevents replacement characters (`'?'`) from ever acting as
        // accidental escape markers or extra-escaped matches.
        let (ec_bytes_opt, eec_bytes_opt, bs_bytes_opt, be_bytes_opt, extra_escaped_bytes) = {
            let eff_enc = self.eff_encoding_ref_sir(term);
            // Encode a UTF-8 marker into `eff_enc` bytes only if every scalar maps cleanly.
            let encode_if_mappable = |s: &str| -> DFDLResult<Option<Vec<u8>>> {
                if dfdl_core::encoding::traits::Encoding::find_unmappable_char(eff_enc, s).is_some()
                {
                    Ok(None)
                } else {
                    Ok(Some(dfdl_core::encoding::try_encode_text_string(
                        s, eff_enc,
                    )?))
                }
            };
            let ec_bytes = match ec_str_opt.as_deref() {
                Some(s) => encode_if_mappable(s)?,
                None => None,
            };
            let eec_bytes = match eec_str_opt.as_deref() {
                Some(s) => encode_if_mappable(s)?,
                None => None,
            };
            let bs_bytes = match scheme.escape_block_start.as_deref() {
                Some(s) => encode_if_mappable(s)?,
                None => None,
            };
            let be_bytes = match scheme.escape_block_end.as_deref() {
                Some(s) => encode_if_mappable(s)?,
                None => None,
            };
            // Convert each extra-escaped Unicode scalar via stack-allocated UTF-8 into wire bytes.
            let mut extra_bytes = Vec::new();
            for &ch in &scheme.extra_escaped_characters {
                let mut buf = [0u8; 4];
                if let Some(enc_ch) = encode_if_mappable(ch.encode_utf8(&mut buf))? {
                    extra_bytes.push(enc_ch);
                }
            }
            (ec_bytes, eec_bytes, bs_bytes, be_bytes, extra_bytes)
        };

        // Under `EscapeCharacter`, collect active delimiters and enforce DFDL §13.2.1 conflict rules.
        // The resulting `all_delimiters` list is also returned to the caller for post-decode unescaping.
        let all_delimiters = if scheme.escape_kind == EscapeKind::EscapeCharacter {
            let delims = self.collect_escape_delimiters(sep_str, term_str)?;
            validate_escape_delim_conflicts(
                ec_str_opt.as_deref(),
                eec_str_opt.as_deref(),
                &delims,
                self.eff_encoding_ref_sir(term),
            )?;
            delims
        } else {
            Vec::new()
        };

        // Encode the pad sequence from `%#rXX;` raw byte if specified, else from `pad_decoded`.
        // Raw-byte padding takes precedence over decoded characters because `%#rXX;` may not
        // map cleanly through text encoding tables.
        let pad_bytes = if let Some(rb) = pad_raw_byte {
            alloc::vec![rb]
        } else {
            dfdl_core::encoding::try_encode_text_string(
                pad_decoded,
                self.eff_encoding_ref_sir(term),
            )?
        };

        let mut already_trimmed = false;
        let mut escape_char_state: Option<(Option<String>, Option<String>, Vec<EscapeDelimSpec>)> =
            None;
        match scheme.escape_kind {
            dfdl_sir::types::EscapeKind::EscapeBlock => {
                let bs_bytes = bs_bytes_opt.as_deref().unwrap_or(&[]);
                let be_bytes = be_bytes_opt.as_deref().unwrap_or(&[]);
                // Check for an immediate `escapeBlockStart`.
                // Empty `bs_bytes` means `escapeBlockStart` cannot open a block.
                let mut is_block = !bs_bytes.is_empty() && peek_bytes(self.reader, bs_bytes);
                // When leading trimming is enabled, probe past leading pad sequences to check
                // if `escapeBlockStart` opens after padding; roll back if not.
                // Guard `pad_bytes != bs_bytes` so padding identical to `escapeBlockStart` is not
                // consumed as padding when it actually begins the escape block.
                if !is_block
                    && !bs_bytes.is_empty()
                    && trim_leading
                    && !pad_bytes.is_empty()
                    && pad_bytes != bs_bytes
                {
                    let pad_cp = self.reader.checkpoint();
                    let mut skipped_pad = false;
                    // Consume leading pad byte sequences while they precede `escapeBlockStart`.
                    while !peek_bytes(self.reader, bs_bytes) && peek_bytes(self.reader, &pad_bytes)
                    {
                        consume_bytes(self.reader, pad_bytes.len())?;
                        skipped_pad = true;
                    }
                    // Commit skipped padding only if `escapeBlockStart` immediately follows;
                    // otherwise restore `pad_cp` so unblocked text keeps its original bytes.
                    if skipped_pad && peek_bytes(self.reader, bs_bytes) {
                        is_block = true;
                    } else {
                        let _ = self.reader.rollback(pad_cp);
                    }
                }

                if is_block {
                    // Escape block opened: block scanner handles both leading and trailing padding,
                    // so inform the caller not to re-trim decoded text (`already_trimmed = true`).
                    already_trimmed = true;
                    consume_bytes(self.reader, bs_bytes.len())?;
                    loop {
                        // EOF inside an open escape block is always a parse error per DFDL §13.2.1.
                        if self.reader.is_eof() {
                            return Err(DFDLError::parse(dfdl_core::ParseKind::EscapeSchemeError,
                                "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                            ));
                        }

                        // Resolve `escapeEscapeCharacter` sequences inside the escape block.
                        if let Some(ref eec_bytes) = eec_bytes_opt {
                            if !eec_bytes.is_empty() && peek_bytes(self.reader, eec_bytes) {
                                // Case A: `be_bytes` does not start with `eec_bytes` — count consecutive `eec_bytes`.
                                // Each pair (`run_len / 2`) emits one literal `eec`, while odd parity escapes `be`.
                                if !be_bytes.is_empty() && !be_bytes.starts_with(eec_bytes) {
                                    let mut run_len: usize = 0;
                                    // Consume the maximal contiguous run of `eec_bytes`.
                                    while peek_bytes(self.reader, eec_bytes) {
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        run_len = run_len.saturating_add(1);
                                    }
                                    if peek_bytes(self.reader, be_bytes) {
                                        // Emit one `eec` per pair in the run.
                                        for _ in 0..(run_len / 2) {
                                            for b in eec_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                        }
                                        // Odd run: final `eec` escapes the immediately following `escapeBlockEnd`.
                                        if (run_len & 1) == 1 {
                                            consume_bytes(self.reader, be_bytes.len())?;
                                            for b in be_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                            continue;
                                        }
                                        // Even run: `be_bytes` closes the block only if followed by optional pad + delim/EOF.
                                        // Speculatively probe past `be_bytes` and trailing pad, then roll back so the
                                        // closing check below performs the real close and trailing-byte validation.
                                        let cp_close = self.reader.checkpoint();
                                        consume_bytes(self.reader, be_bytes.len())?;
                                        // Only skip trailing padding if `trim_trailing` and `pad_bytes` are active.
                                        if trim_trailing && !pad_bytes.is_empty() {
                                            while !self
                                                .is_at_any_active_delimiter(sep_str, term_str)
                                                && peek_bytes(self.reader, &pad_bytes)
                                            {
                                                consume_bytes(self.reader, pad_bytes.len())?;
                                            }
                                        }
                                        let closes = self.reader.is_eof()
                                            || self.is_at_any_active_delimiter(sep_str, term_str);
                                        let _ = self.reader.rollback(cp_close);
                                        // Non-pad body bytes follow `be_bytes`: treat `be_bytes` as literal body content.
                                        if !closes {
                                            consume_bytes(self.reader, be_bytes.len())?;
                                            for b in be_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                            continue;
                                        }
                                    } else {
                                        // Run of `eec` not followed by `escapeBlockEnd`: emit all `eec` literally.
                                        for _ in 0..run_len {
                                            for b in eec_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                        }
                                        continue;
                                    }
                                } else {
                                    // Case B: `be_bytes` starts with `eec_bytes` (or `be_bytes` is empty).
                                    // Disambiguate `eec + eec + be + pad* + (delim|EOF)` from `eec + be` and literal `be`
                                    // so doubled `eec` at the end of a block is not misparsed as closing early.
                                    // Two checkpoints (`cp` before first `eec`, `cp2` after second `eec`) let us
                                    // probe closing conditions cleanly and roll back to whichever interpretation wins.
                                    let cp = self.reader.checkpoint();
                                    consume_bytes(self.reader, eec_bytes.len())?;
                                    let is_trailing_eec = if !be_bytes.is_empty()
                                        && peek_bytes(self.reader, eec_bytes)
                                    {
                                        let cp2 = self.reader.checkpoint();
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        let ok = if peek_bytes(self.reader, be_bytes) {
                                            consume_bytes(self.reader, be_bytes.len())?;
                                            if trim_trailing && !pad_bytes.is_empty() {
                                                while !self
                                                    .is_at_any_active_delimiter(sep_str, term_str)
                                                    && peek_bytes(self.reader, &pad_bytes)
                                                {
                                                    consume_bytes(self.reader, pad_bytes.len())?;
                                                }
                                            }
                                            self.reader.is_eof()
                                                || self
                                                    .is_at_any_active_delimiter(sep_str, term_str)
                                        } else {
                                            false
                                        };
                                        // Always roll back `cp2` so `be_bytes` remains in the stream to close later.
                                        let _ = self.reader.rollback(cp2);
                                        ok
                                    } else {
                                        false
                                    };
                                    if is_trailing_eec {
                                        // Escaped `eec` right before closing `escapeBlockEnd`: emit one `eec`
                                        // and leave `be_bytes` for the closing check on the next loop pass.
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        for b in eec_bytes {
                                            try_push(bytes, *b)?;
                                        }
                                        continue;
                                    } else if !be_bytes.is_empty()
                                        && peek_bytes(self.reader, be_bytes)
                                    {
                                        // Escaped `escapeBlockEnd`: consume and emit `be_bytes` literally.
                                        consume_bytes(self.reader, be_bytes.len())?;
                                        for b in be_bytes {
                                            try_push(bytes, *b)?;
                                        }
                                        continue;
                                    } else if be_bytes.starts_with(eec_bytes) {
                                        // Roll back so `be_bytes` can be matched as closing `escapeBlockEnd` below.
                                        let _ = self.reader.rollback(cp);
                                    } else {
                                        // Standalone literal `eec` (e.g. when `be_bytes` is empty).
                                        for b in eec_bytes {
                                            try_push(bytes, *b)?;
                                        }
                                        continue;
                                    }
                                }
                            }
                        }

                        // Match unescaped closing `escapeBlockEnd`, strip trailing padding, and check delimiter/EOF.
                        if !be_bytes.is_empty() && peek_bytes(self.reader, be_bytes) {
                            consume_bytes(self.reader, be_bytes.len())?;
                            // Strip trailing padding before validating that an active delimiter or EOF follows.
                            if trim_trailing && !pad_bytes.is_empty() {
                                while !self.is_at_any_active_delimiter(sep_str, term_str)
                                    && peek_bytes(self.reader, &pad_bytes)
                                {
                                    consume_bytes(self.reader, pad_bytes.len())?;
                                }
                            }
                            // Only optional padding may appear between `escapeBlockEnd` and the delimiter/EOF.
                            if !self.reader.is_eof()
                                && !self.is_at_any_active_delimiter(sep_str, term_str)
                            {
                                return Err(DFDLError::parse_static(dfdl_core::ParseKind::DelimiterMismatch,
                                    "Parse Error: Unexpected trailing characters after escapeBlockEnd",
                                ));
                            }
                            // Exit loop cleanly with `bytes` holding the unescaped block body.
                            break;
                        }

                        // Require at least one full character code unit (`unit_bits`) before `escapeBlockEnd`.
                        // Trailing partial bits mean `escapeBlockEnd` can never be matched.
                        if self.reader.available_bits() < unit_bits {
                            return Err(DFDLError::parse(dfdl_core::ParseKind::EscapeSchemeError,
                                "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                            ));
                        }
                        // Copy one fixed-size character unit (`unit_bytes`) into `bytes`.
                        // Multi-byte encodings (UTF-16/UTF-32) advance in full code units so `be_bytes`
                        // probes stay aligned to character boundaries.
                        for _ in 0..unit_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                    }
                } else {
                    // Input did not start with `escapeBlockStart`: scan normally until an active delimiter or EOF.
                    // `already_trimmed` stays `false` so the caller trims unblocked payload padding.
                    while !self.reader.is_eof() {
                        if self.is_at_any_active_delimiter(sep_str, term_str) {
                            break;
                        }
                        // Flush any partial trailing bytes smaller than `unit_bits` at EOF.
                        if self.reader.available_bits() < unit_bits {
                            let tail_bytes = self.reader.available_bits() / 8;
                            for _ in 0..tail_bytes {
                                let b = self.reader.read_bits(8)? as u8;
                                try_push(bytes, b)?;
                            }
                            break;
                        }
                        // Read one complete encoding unit (respecting UTF-8 / UTF-16 variable-width scalars)
                        // so multi-byte characters are not split mid-codepoint during delimiter detection.
                        self.read_one_delimited_char_unit(
                            is_utf8,
                            utf16_var,
                            is_utf16_be,
                            unit_bytes,
                            bytes,
                        )?;
                    }
                }
            }
            dfdl_sir::types::EscapeKind::EscapeCharacter => {
                let ec_bytes = ec_bytes_opt.as_deref().unwrap_or(&[]);
                let eec_bytes_opt = eec_bytes_opt.as_deref();
                // For single-byte encodings (`unit_bytes == 1`), build an ASCII stop-byte bitmap
                // covering delimiter starts plus `ec` and `eec` lead bytes to bulk-copy safe spans.
                // Multi-byte encodings (`unit_bytes > 1`) bypass this table so code-unit boundaries stay aligned.
                let mut ec_stop_table = if unit_bytes == 1 {
                    self.build_ascii_stop_table(sep_str, term_str)
                } else {
                    None
                };
                if let Some(ref mut tbl) = ec_stop_table {
                    // Mark `ec` and `eec` lead bytes as stop bytes so fast scanning pauses before escape sequences.
                    // Indexed via `get_mut` over the 256-entry table to avoid unchecked indexing.
                    if let Some(&b0) = ec_bytes.first() {
                        if let Some(slot) = tbl.get_mut(b0 as usize) {
                            *slot = true;
                        }
                    }
                    if let Some(eec_bytes) = eec_bytes_opt {
                        if let Some(&b0) = eec_bytes.first() {
                            if let Some(slot) = tbl.get_mut(b0 as usize) {
                                *slot = true;
                            }
                        }
                    }
                }

                while !self.reader.is_eof() {
                    // Fast path: copy contiguous non-stop bytes (up to 4096 at a time) without per-byte branching.
                    // Bound chunk size to 4096 bytes so peek slices stay bounded on large streams.
                    if let Some(ref tbl) = ec_stop_table {
                        let rem = self.reader.remaining_bytes();
                        if rem > 0 {
                            if let Some(slice) = self.reader.peek_bytes(rem.min(4096)) {
                                // Find the earliest byte whose stop flag is set, or copy the entire slice.
                                let run_len = slice
                                    .iter()
                                    .position(|&b| tbl.get(b as usize).copied().unwrap_or(false))
                                    .unwrap_or(slice.len());
                                if run_len > 0 {
                                    if let Some(prefix) = slice.get(..run_len) {
                                        try_extend_from_slice(bytes, prefix)?;
                                        self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    // Preserve `eec + ec` (or standalone `eec` when `eec != ec`) in `bytes` so `ec` is not treated as escaping the next delimiter.
                    // Actual stripping of `eec` happens post-decode in `unescape_escape_character_text`.
                    if let Some(eec_bytes) = eec_bytes_opt {
                        if !eec_bytes.is_empty() && peek_bytes(self.reader, eec_bytes) {
                            let cp = self.reader.checkpoint();
                            consume_bytes(self.reader, eec_bytes.len())?;
                            if !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes) {
                                // `eec + ec` pair: copy both bytes sequences so delimiter scan skips over `ec`.
                                consume_bytes(self.reader, ec_bytes.len())?;
                                try_extend_from_slice(bytes, eec_bytes)?;
                                try_extend_from_slice(bytes, ec_bytes)?;
                                continue;
                            } else if eec_bytes == ec_bytes {
                                // When `eec == ec`, roll back so the `ec_bytes` branch handles `ec + ec`.
                                let _ = self.reader.rollback(cp);
                            } else {
                                // Standalone `eec` (`eec != ec`): copy verbatim and resume delimiter scanning.
                                try_extend_from_slice(bytes, eec_bytes)?;
                                continue;
                            }
                        }
                    }

                    // Keep `all_delimiters` live across the loop; it is returned in `escape_char_state`
                    // for post-decode `EscapeCharacterPolicy::Delimiters` matching.
                    let _ = &all_delimiters;
                    // Handle `escapeCharacter`: consume and preserve both `ec_bytes` and the escaped unit in `bytes`
                    // so the scanner advances past escaped delimiters and post-decode unescaping can strip `ec`.
                    if !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes) {
                        consume_bytes(self.reader, ec_bytes.len())?;
                        try_extend_from_slice(bytes, ec_bytes)?;

                        // First check `dfdl:extraEscapedCharacters` (always escaped if matched).
                        // Copy the matched byte sequence verbatim into `bytes` so it cannot terminate.
                        let mut matched_extra = None;
                        for extra_b in &extra_escaped_bytes {
                            if !extra_b.is_empty() && peek_bytes(self.reader, extra_b) {
                                matched_extra = Some(extra_b.clone());
                                break;
                            }
                        }
                        if let Some(extra_b) = matched_extra {
                            consume_bytes(self.reader, extra_b.len())?;
                            try_extend_from_slice(bytes, &extra_b)?;
                            continue;
                        }

                        if scheme.escape_character_policy
                            == dfdl_sir::types::EscapeCharacterPolicy::Delimiters
                        {
                            // Under `delimiters` policy, consume any immediately following active delimiter verbatim
                            // so the outer `is_at_any_active_delimiter` check does not terminate on the escaped delimiter.
                            // `delim_bits / 8` yields the exact byte count of the byte-aligned delimiter.
                            if let Some(delim_bits) = self.peek_active_delim_bits(sep_str, term_str)
                            {
                                let delim_bytes = delim_bits / 8;
                                for _ in 0..delim_bytes {
                                    let b = self.reader.read_bits(8)? as u8;
                                    try_push(bytes, b)?;
                                }
                            } else if let Some(eec_bytes) = eec_bytes_opt {
                                // Probe alternating `(ec eec)* ec` sequences so `ec + eec` preceding an `ec` is kept together
                                // to match the string-level unescaping logic in `unescape_escape_character_text`.
                                // `probe_cp` stays after each complete `ec + eec` pair so any final lone `ec` remains
                                // visible to the `followed_by_ec` peek.
                                if !eec_bytes.is_empty()
                                    && eec_bytes != ec_bytes
                                    && peek_bytes(self.reader, eec_bytes)
                                {
                                    let cp = self.reader.checkpoint();
                                    consume_bytes(self.reader, eec_bytes.len())?;
                                    let mut probe_cp = self.reader.checkpoint();
                                    while !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes)
                                    {
                                        consume_bytes(self.reader, ec_bytes.len())?;
                                        if peek_bytes(self.reader, eec_bytes) {
                                            consume_bytes(self.reader, eec_bytes.len())?;
                                            probe_cp = self.reader.checkpoint();
                                        } else {
                                            // Lone `ec` without following `eec`: roll back to `probe_cp` and exit probe.
                                            let _ = self.reader.rollback(probe_cp);
                                            break;
                                        }
                                    }
                                    let followed_by_ec =
                                        !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes);
                                    let _ = self.reader.rollback(cp);
                                    // Append `eec_bytes` only when followed by an odd-parity `ec`.
                                    if followed_by_ec {
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        try_extend_from_slice(bytes, eec_bytes)?;
                                    }
                                }
                            }
                            continue;
                        }

                        // Under `all` policy, consume any immediately following active delimiter verbatim
                        // so multi-char delimiters are not split across escape handling (`AUD-H07`).
                        if let Some(delim_bits) = self.peek_active_delim_bits(sep_str, term_str) {
                            let delim_bytes = delim_bits / 8;
                            for _ in 0..delim_bytes {
                                let b = self.reader.read_bits(8)? as u8;
                                try_push(bytes, b)?;
                            }
                            continue;
                        }
                        // Under `all` policy without `eec`, `ec + ec` escapes `ec` itself.
                        if eec_bytes_opt.is_none() && peek_bytes(self.reader, ec_bytes) {
                            consume_bytes(self.reader, ec_bytes.len())?;
                            try_extend_from_slice(bytes, ec_bytes)?;
                            continue;
                        }

                        // Under `all` policy, `ec` escapes the single following character unit:
                        // for UTF-8, consume a full variable-length scalar (`read_utf8_char_bytes`)
                        // rather than a single byte so multi-byte characters are not split.
                        if self.reader.available_bits() >= unit_bits {
                            self.read_one_delimited_char_unit(
                                is_utf8,
                                utf16_var,
                                is_utf16_be,
                                unit_bytes,
                                bytes,
                            )?;
                            continue;
                        } else {
                            // Dangling `ec` before EOF / incomplete unit: stop scanning.
                            break;
                        }
                    }

                    // Stop when reaching an unescaped active delimiter without consuming it.
                    if self.is_at_any_active_delimiter(sep_str, term_str) {
                        break;
                    }
                    // Flush trailing partial bytes `< unit_bits` at EOF so the decoder can apply
                    // `encodingErrorPolicy` to truncated multi-byte sequences.
                    if self.reader.available_bits() < unit_bits {
                        let tail_bytes = self.reader.available_bits() / 8;
                        for _ in 0..tail_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                        break;
                    }

                    // Consume one normal unescaped character unit into `bytes`.
                    self.read_one_delimited_char_unit(
                        is_utf8,
                        utf16_var,
                        is_utf16_be,
                        unit_bytes,
                        bytes,
                    )?;
                }
                // Return evaluated escape parameters for post-decode `unescape_escape_character_text`.
                // Note: `already_trimmed` remains `false` here because trimming happens after decoding.
                escape_char_state = Some((ec_str_opt, eec_str_opt, all_delimiters));
            }
        }
        // Package `EscapeCharacter` metadata when active, or `None` fields for `EscapeBlock`.
        let (ec_opt, eec_opt, escape_char_delims) = match escape_char_state {
            Some((ec, eec, delims)) => (ec, eec, Some(delims)),
            None => (None, None, None),
        };
        Ok(ByteDelimitedEscapeResult {
            already_trimmed,
            ec_opt,
            eec_opt,
            escape_char_delims,
        })
    }

    /// Removes `dfdl:escapeScheme` escape markup from an already-read bounded payload string
    /// (explicit, prefixed, pattern, or `endOfParent` length kinds per DFDL §13.2.1).
    /// Returns `(unescaped_text, already_trimmed)`.
    ///
    /// Unlike delimited scanning, bounded elements already know their exact payload slice
    /// and do not terminate on active delimiters:
    /// - Under `EscapeKind::EscapeBlock`: if `escapeBlockStart` is non-empty and appears at
    ///   the start of `raw` (optionally preceded by `pad_decoded` when `trim_leading` is set),
    ///   strips the opening/closing markers, resolves `escapeEscapeCharacter` sequences,
    ///   strips trailing padding after `escapeBlockEnd`, rejects non-pad trailing characters,
    ///   and returns `(out, true)`. Otherwise returns `(raw, false)` unmodified.
    /// - Under `EscapeKind::EscapeCharacter`: delegates to `unescape_escape_character_text`
    ///   with an empty delimiter slice (`&[]`) and returns `(unescaped, true)`.
    ///
    /// # Arguments
    ///
    /// * `raw` - Decoded bounded text payload read from the element's length region.
    /// * `req` - Escape scheme, padding/trimming options, and expression-evaluation context.
    ///
    /// # Returns
    ///
    /// `(unescaped_text, already_trimmed)` where `already_trimmed` is `true` whenever
    /// padding was handled internally (active escape block or `EscapeCharacter`), and `false`
    /// when an `EscapeBlock` scheme did not activate on `raw`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if dynamic `escapeCharacter` or
    /// `escapeEscapeCharacter` evaluation fails or violates the single-char constraint, and
    /// `DFDLErrorKind::Parse` if an opened escape block lacks `escapeBlockEnd` or contains
    /// non-padding characters after `escapeBlockEnd`.
    ///
    /// # Examples
    ///
    /// ```text
    /// EscapeBlock (bs="\"", be="\"", eec="\"", pad=" ", trim_leading=true, trim_trailing=true):
    ///   " \"hi\"\"\" "  -> Ok(("hi\"", true))
    ///   " plain "      -> Ok((" plain ", false))
    /// EscapeCharacter (ec="\\", eec=None, policy=All, pad=" "):
    ///   "\\ a\\ b  "    -> Ok((" a b", true))
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
    pub(super) fn unescape_bounded_text(
        &mut self,
        raw: &str,
        req: &BoundedUnescapeReq<'_>,
    ) -> DFDLResult<(String, bool)> {
        let scheme = req.scheme;
        let term = req.term;
        let pad_decoded = req.pad_decoded;
        let trim_leading = req.trim_leading;
        let trim_trailing = req.trim_trailing;
        let builder = req.builder;
        let elem_name = req.elem_name;
        // Evaluate static or dynamic `escapeCharacter` and `escapeEscapeCharacter`.
        let ec = self.eval_escape_char_prop_at(scheme, false, term, builder, elem_name)?;
        let eec = self.eval_escape_char_prop_at(scheme, true, term, builder, elem_name)?;
        let bs = scheme.escape_block_start.as_deref();
        let be = scheme.escape_block_end.as_deref();

        match scheme.escape_kind {
            EscapeKind::EscapeBlock => {
                let bs_str = bs.unwrap_or("");
                let be_str = be.unwrap_or("");
                // Empty `escapeBlockStart` cannot open a block; leave payload untouched for caller trimming.
                // Returning `already_trimmed = false` allows the bounded parser to apply standard pad trim.
                if bs_str.is_empty() {
                    return Ok((String::from(raw), false));
                }
                let mut rest = raw;
                // When leading trimming is enabled, skip leading `pad_decoded` to test if a block opens.
                // Guard `pad_decoded != bs_str` so a pad character identical to `escapeBlockStart` is not
                // mistakenly consumed as leading padding.
                if !rest.starts_with(bs_str)
                    && trim_leading
                    && !pad_decoded.is_empty()
                    && pad_decoded != bs_str
                {
                    let pad_cp = rest;
                    while !rest.starts_with(bs_str) {
                        if let Some(after_pad) = rest.strip_prefix(pad_decoded) {
                            rest = after_pad;
                        } else {
                            break;
                        }
                    }
                    // Restore original slice if no `escapeBlockStart` follows the padding.
                    if !rest.starts_with(bs_str) {
                        rest = pad_cp;
                    }
                }
                // Not an escape block: return original text with `already_trimmed = false`.
                let Some(mut inner) = rest.strip_prefix(bs_str) else {
                    return Ok((String::from(raw), false));
                };

                let mut out = String::with_capacity(inner.len());
                let mut found_end = false;
                while !inner.is_empty() {
                    // Process `escapeEscapeCharacter` sequences inside the block body.
                    if let Some(ref eec_s) = eec {
                        if !eec_s.is_empty() && inner.starts_with(eec_s.as_str()) {
                            // Case A: `be_str` does not start with `eec_s` — count run of consecutive `eec_s`.
                            // Even runs unescape to `run_len / 2` literal `eec_s`, whereas odd runs
                            // escape an immediately following `be_str`.
                            if !be_str.is_empty() && !be_str.starts_with(eec_s.as_str()) {
                                let mut run_len: usize = 0;
                                let mut after_run = inner;
                                while let Some(next) = after_run.strip_prefix(eec_s.as_str()) {
                                    run_len = run_len.saturating_add(1);
                                    after_run = next;
                                }
                                if let Some(after_be) = after_run.strip_prefix(be_str) {
                                    // Each pair of `eec` produces one literal `eec`.
                                    for _ in 0..(run_len / 2) {
                                        out.push_str(eec_s);
                                    }
                                    // Odd run escapes the following `escapeBlockEnd`.
                                    if (run_len & 1) == 1 {
                                        out.push_str(be_str);
                                        inner = after_be;
                                        continue;
                                    }
                                    // Even run: `be_str` closes only if nothing except optional trailing pad remains
                                    // within the bounded payload slice.
                                    let mut probe = after_be;
                                    if trim_trailing && !pad_decoded.is_empty() {
                                        while let Some(a) = probe.strip_prefix(pad_decoded) {
                                            probe = a;
                                        }
                                    }
                                    // If only optional pad remains, leave `be_str` on `after_run` so the closing
                                    // check below sets `found_end = true` and enforces trailing rules.
                                    if probe.is_empty() {
                                        inner = after_run;
                                    } else {
                                        out.push_str(be_str);
                                        inner = after_be;
                                        continue;
                                    }
                                } else {
                                    // `eec` run not followed by `escapeBlockEnd`: emit all `eec` literally.
                                    for _ in 0..run_len {
                                        out.push_str(eec_s);
                                    }
                                    inner = after_run;
                                    continue;
                                }
                            } else if let Some(after_eec) = inner.strip_prefix(eec_s.as_str()) {
                                // Case B: `be_str` shares prefix with `eec_s` (or is empty).
                                // Prefer `eec + eec + be + pad*$` so a trailing `eec` before close is unescaped
                                // rather than closing prematurely on the first `be_str` prefix match.
                                if !be_str.is_empty() {
                                    if let Some(after_eec2) = after_eec.strip_prefix(eec_s.as_str())
                                    {
                                        if let Some(mut after_close) =
                                            after_eec2.strip_prefix(be_str)
                                        {
                                            // Strip optional trailing padding after `be_str` to verify end of bounded slice.
                                            if trim_trailing && !pad_decoded.is_empty() {
                                                while let Some(a) =
                                                    after_close.strip_prefix(pad_decoded)
                                                {
                                                    after_close = a;
                                                }
                                            }
                                            // Closing pattern matched: emit one literal `eec`, then let next iter close on `be_str`.
                                            if after_close.is_empty() {
                                                out.push_str(eec_s);
                                                inner = after_eec2;
                                                continue;
                                            }
                                        }
                                    }
                                    // `eec + be` emits a literal `escapeBlockEnd`.
                                    if let Some(after_be) = after_eec.strip_prefix(be_str) {
                                        out.push_str(be_str);
                                        inner = after_be;
                                        continue;
                                    }
                                }
                                // When `be_str` does not start with `eec_s`, emit standalone `eec_s` literally.
                                // Otherwise fall through to the `be_str` closing check below on `inner`.
                                if !be_str.starts_with(eec_s.as_str()) {
                                    out.push_str(eec_s);
                                    inner = after_eec;
                                    continue;
                                }
                            }
                        }
                    }
                    // Unescaped `escapeBlockEnd` closes the block cleanly; strip trailing padding
                    // inside the bounded slice and reject any leftover non-padding data.
                    if !be_str.is_empty() {
                        if let Some(after_be) = inner.strip_prefix(be_str) {
                            inner = after_be;
                            found_end = true;
                            break;
                        }
                    }
                    // Append one literal UTF-8 scalar from the block body and advance by its UTF-8 byte width.
                    if let Some(ch) = inner.chars().next() {
                        out.push(ch);
                        if let Some(next_slice) = inner.get(ch.len_utf8()..) {
                            inner = next_slice;
                        } else {
                            break;
                        }
                    }
                }
                // Reaching the end of the bounded string without a closing `escapeBlockEnd` is a parse error.
                if !found_end {
                    return Err(DFDLError::parse_static(dfdl_core::ParseKind::EscapeSchemeError,
                        "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                    ));
                }
                // Strip optional trailing pad characters after `escapeBlockEnd`.
                if trim_trailing && !pad_decoded.is_empty() {
                    while let Some(after_pad) = inner.strip_prefix(pad_decoded) {
                        inner = after_pad;
                    }
                }
                // Non-pad characters following `escapeBlockEnd` inside a bounded region are invalid.
                if !inner.is_empty() {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::EscapeSchemeError,
                        "Parse Error: Unexpected trailing characters after escapeBlockEnd",
                    ));
                }
                Ok((out, true))
            }
            EscapeKind::EscapeCharacter => {
                // DFDL §13.2.1: Bounded elements are not delimited by in-scope delimiters, so only
                // ec/eec/extraEscapedCharacters apply (no terminating delimiter unescaping).
                // `unescape_escape_character_text` trims `pad_decoded` first, so return `already_trimmed = true`.
                let eff_enc = self.eff_encoding_sir(term);
                Ok((
                    unescape_escape_character_text(
                        raw,
                        &EscapeCharTextOpts {
                            ec: ec.as_deref(),
                            eec: eec.as_deref(),
                            extra_escaped: &scheme.extra_escaped_characters,
                            policy: scheme.escape_character_policy,
                            delimiters: &[],
                            pad_decoded,
                            trim_leading,
                            trim_trailing,
                            encoding: Some(&eff_enc),
                        },
                    )?,
                    true,
                ))
            }
        }
    }
}

/// Trims raw leading/trailing `pad_decoded` before unescaping `escapeCharacter`/`escapeEscapeCharacter`
/// per TDML-governed DFDL-7-089R (`SimpleTypes.tdml::padding_escape`).
///
/// Scans `raw` (after pad trimming) left-to-right and removes active escape prefixes:
/// 1. `eec + ec` reduces to literal `ec`; standalone `eec` (when `eec != ec`) is kept literally.
/// 2. `ec` followed by a character in `opts.extra_escaped` reduces to that character.
/// 3. Under `EscapeCharacterPolicy::Delimiters`: `ec` followed by a longest-matching active
///    delimiter emits that delimiter; `ec` before an alternating `eec (ec eec)* ec` chain
///    consumes `eec` literally; otherwise `ec` itself is preserved literally.
/// 4. Under `EscapeCharacterPolicy::All` (default): if `eec` is `None`, `ec + ec` reduces to `ec`;
///    otherwise `ec` removes itself and preserves only the single immediately following scalar
///    (or nothing if `ec` is at the end of the string).
///
/// # Arguments
///
/// * `raw` - Decoded text payload containing preserved escape sequences.
/// * `opts` - Evaluated escape characters, policy, active delimiters, and pad trim options.
///
/// # Returns
///
/// Unescaped `String` ready for simple-type value conversion (with no extra post-trim needed).
///
/// # Examples
///
/// ```text
/// ec="\\", eec=None, policy=Delimiters, delimiters=[","], extra_escaped=[], pad=" ":
///   "  a\\,b\\c  " -> "a,b\\c"
/// ec="\\", eec=Some("%"), policy=All, extra_escaped=[], pad=" ":
///   "a%\\b\\x"     -> "a\\bx"
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn unescape_escape_character_text(
    raw: &str,
    opts: &EscapeCharTextOpts<'_>,
) -> DFDLResult<String> {
    let ec = opts.ec;
    let eec = opts.eec;
    let extra_escaped = opts.extra_escaped;
    let policy = opts.policy;
    let delimiters = opts.delimiters;
    let pad_decoded = opts.pad_decoded;
    let trim_leading = opts.trim_leading;
    let trim_trailing = opts.trim_trailing;
    let encoding = opts.encoding;
    // Per DFDL 1.0 §13.2.1, pad characters are trimmed before escape scheme unescaping
    // and without reference to the escape scheme (pad characters are never escaped).
    let mut s = raw;
    if !pad_decoded.is_empty() {
        if trim_leading {
            while let Some(next) = s.strip_prefix(pad_decoded) {
                s = next;
            }
        }
        if trim_trailing {
            while let Some(next) = s.strip_suffix(pad_decoded) {
                s = next;
            }
        }
    }
    let ec_str = ec.unwrap_or("");
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        // Step 1: Resolve `escapeEscapeCharacter` when present at the cursor.
        // Checked before `ec` so `eec + ec` always unescapes to literal `ec` even if `eec != ec`.
        if let Some(eec_s) = eec {
            if !eec_s.is_empty() {
                if let Some(after_eec) = rest.strip_prefix(eec_s) {
                    // `eec + ec` escapes `ec` -> emit literal `ec`.
                    if !ec_str.is_empty() {
                        if let Some(after_ec) = after_eec.strip_prefix(ec_str) {
                            out.push_str(ec_str);
                            rest = after_ec;
                            continue;
                        }
                    }
                    // When `eec != ec`, a lone `eec` does not escape non-`ec` characters and stays literal.
                    // When `eec == ec`, fall through to Step 2 so `ec` handles delimiters/extra chars.
                    if eec_s != ec_str {
                        out.push_str(eec_s);
                        rest = after_eec;
                        continue;
                    }
                }
            }
        }
        // Step 2: Resolve `escapeCharacter` when present at the cursor.
        if !ec_str.is_empty() {
            if let Some(after_ec) = rest.strip_prefix(ec_str) {
                // `dfdl:extraEscapedCharacters` are unescaped regardless of `escapeCharacterPolicy`.
                // Inspect the next scalar after `ec_str`, check membership in `extra_escaped`,
                // and slice past its UTF-8 byte length if matched.
                if let Some((extra_ch, after_extra)) = after_ec
                    .chars()
                    .next()
                    .filter(|c| extra_escaped.contains(c))
                    .and_then(|c| after_ec.get(c.len_utf8()..).map(|n| (c, n)))
                {
                    out.push(extra_ch);
                    rest = after_extra;
                    continue;
                }
                // Under `delimiters` policy, `ec` only strips itself when prefixing an active delimiter
                // or a paired `eec` parity chain; otherwise `ec` is kept literally.
                // Longest-match (`max()`) ensures multi-char delimiters win over shorter prefix matches.
                if policy == dfdl_sir::types::EscapeCharacterPolicy::Delimiters {
                    let mut max_delim: Option<usize> = None;
                    for d in delimiters {
                        if let Some(len) =
                            crate::delimiters::try_match_delim_prefix_str_with_encoding(
                                &d.text,
                                after_ec,
                                d.ignore_case,
                                encoding,
                            )?
                        {
                            if max_delim.is_none_or(|b| len > b) {
                                max_delim = Some(len);
                            }
                        }
                    }
                    if let Some(dlen) = max_delim {
                        // `dlen` is a UTF-8 byte offset on `after_ec`; `get` avoids panic on boundary mismatch.
                        if dlen > 0 {
                            out.push_str(after_ec.get(..dlen).unwrap_or(""));
                            rest = after_ec.get(dlen..).unwrap_or("");
                            continue;
                        }
                    }
                    if let Some(eec_s) = eec {
                        if !eec_s.is_empty() && eec_s != ec_str {
                            if let Some(after_eec) = after_ec.strip_prefix(eec_s) {
                                // Probe `(ec eec)* ec` parity chain so `ec` before `eec` resolves consistently
                                // with the bitstream lookahead during delimited scanning.
                                let mut probe = after_eec;
                                while let Some(p_ec) = probe.strip_prefix(ec_str) {
                                    if let Some(p_eec) = p_ec.strip_prefix(eec_s) {
                                        probe = p_eec;
                                    } else {
                                        // Odd trailing `ec` left on `probe` so `probe.starts_with(ec_str)` sees it.
                                        break;
                                    }
                                }
                                if probe.starts_with(ec_str) {
                                    out.push_str(eec_s);
                                    rest = after_eec;
                                    continue;
                                }
                            }
                        }
                    }
                    // No delimiter or extra char matched: retain `ec_str` literally.
                    out.push_str(ec_str);
                    rest = after_ec;
                    continue;
                }
                // Under `all` policy, match the longest active delimiter before single-char
                // escaping so multi-char delimiters are not split across escape handling (`AUD-H07`).
                let mut max_delim: Option<usize> = None;
                for d in delimiters {
                    if let Some(len) = crate::delimiters::try_match_delim_prefix_str_with_encoding(
                        &d.text,
                        after_ec,
                        d.ignore_case,
                        encoding,
                    )? {
                        if max_delim.is_none_or(|b| len > b) {
                            max_delim = Some(len);
                        }
                    }
                }
                if let Some(dlen) = max_delim {
                    if dlen > 0 {
                        out.push_str(after_ec.get(..dlen).unwrap_or(""));
                        rest = after_ec.get(dlen..).unwrap_or("");
                        continue;
                    }
                }
                // Under `all` policy without `eec`, `ec + ec` emits one literal `ec`.
                // (When `eec` is defined, `eec + ec` was already handled in Step 1.)
                if eec.is_none() {
                    if let Some(after_ec2) = after_ec.strip_prefix(ec_str) {
                        out.push_str(ec_str);
                        rest = after_ec2;
                        continue;
                    }
                }
                // P1-27: ec escapes ONLY the single following character.
                if let Some(ch) = after_ec.chars().next() {
                    out.push(ch);
                    rest = after_ec.get(ch.len_utf8()..).unwrap_or("");
                } else {
                    // Dangling `ec` at end of input drops the escape marker.
                    rest = "";
                }
                continue;
            }
        }
        // Step 3: Ordinary unescaped character — copy verbatim and advance by one UTF-8 scalar.
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = rest.get(ch.len_utf8()..).unwrap_or("");
        } else {
            break;
        }
    }
    Ok(out)
}

/// Validates `escapeCharacter` and `escapeEscapeCharacter` do not prefix any active delimiter (§13.2.1).
///
/// Per DFDL 1.0 §13.2.1, if a `dfdl:terminator` or `dfdl:separator` in scope starts with
/// the `dfdl:escapeCharacter` or `dfdl:escapeEscapeCharacter` (accounting for each delimiter's
/// `ignore_case` flag and `encoding`), delimiter scanning is ambiguous and must raise a
/// `SchemaDefinition` error.
///
/// # Arguments
///
/// * `ec_opt` - Evaluated `dfdl:escapeCharacter`, if configured.
/// * `eec_opt` - Evaluated `dfdl:escapeEscapeCharacter`, if configured and non-empty.
/// * `delims` - Active delimiters collected from local and enclosing scopes.
/// * `encoding` - Effective character encoding used for delimiter prefix checks.
///
/// # Returns
///
/// `Ok(())` when no active delimiter starts with `ec` or `eec`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` naming the conflicting escape property and character.
///
/// # Examples
///
/// ```text
/// ec = Some("\\"), delimiters = ["\\n", ","] -> Err(SchemaDefinition) // "\\n" starts with "\\"
/// ec = Some("\\"), delimiters = [",", ";"]   -> Ok(())
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
fn validate_escape_delim_conflicts(
    ec_opt: Option<&str>,
    eec_opt: Option<&str>,
    delims: &[EscapeDelimSpec],
    encoding: &dfdl_core::encoding::EncodingKind,
) -> DFDLResult<()> {
    // Check both `escapeCharacter` and `escapeEscapeCharacter` against every active delimiter.
    // `delim_starts_with_char` handles DFDL character-class entities (e.g. `%WSP*;`, `%NL;`)
    // as well as case-insensitive delimiter comparison under `d.ignore_case`.
    for (prop_opt, key) in [
        (ec_opt, "escapeCharacter"),
        (eec_opt, "escapeEscapeCharacter"),
    ] {
        let Some(ch_str) = prop_opt else {
            continue;
        };
        // Both properties are single-character strings per DFDL §13.2.1; inspect their scalar char.
        if let Some(ch) = ch_str.chars().next() {
            for d in delims {
                if crate::delimiters::try_delim_starts_with_char(
                    &d.text,
                    ch,
                    d.ignore_case,
                    encoding,
                )? {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:terminator and dfdl:separator may not begin with the dfdl:{} '{}'",
                            key, ch_str
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Decodes one sub-byte character code unit, enforcing `encodingErrorPolicy="error"`
/// when strict lookup fails on an unmapped code point (DFDL §11.2.1).
///
/// # Arguments
///
/// * `code` - Raw `u64` code unit (right-aligned `char_bits` value) read from the bitstream.
/// * `encoding` - Sub-byte `EncodingKind` table used to translate `code` to a Unicode scalar.
/// * `error_policy` - `true` when `dfdl:encodingErrorPolicy="error"`, `false` for `"replace"`.
///
/// # Returns
///
/// Decoded Unicode `char`, falling back to `decode_sub_byte_char`'s replacement character
/// when `error_policy` is `false`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` when `code` is unmapped in `encoding` and `error_policy` is `true`.
///
/// # Examples
///
/// ```text
/// decode_sub_byte_with_policy(code, enc, true)  // unmapped code -> Err(Parse)
/// decode_sub_byte_with_policy(code, enc, false) // unmapped code -> Ok(replacement_char)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136)
fn decode_sub_byte_with_policy(
    code: u64,
    encoding: &dfdl_core::encoding::EncodingKind,
    error_policy: bool,
) -> DFDLResult<char> {
    // Fast path: strict lookup succeeded with a valid mapped scalar.
    if let Some(ch) = dfdl_core::encoding::decode_sub_byte_char_strict(code, encoding) {
        return Ok(ch);
    }
    // Under `encodingErrorPolicy="error"`, unmapped sub-byte code units abort parsing.
    if error_policy {
        let msg = alloc::format!(
            "Parse Error: Unmapped sub-byte code {:#x} for encoding {} with encodingErrorPolicy 'error'",
            code, encoding
        );
        return Err(DFDLError::parse(
            dfdl_core::ParseKind::EscapeSchemeError,
            &msg,
        ));
    }
    // Under `encodingErrorPolicy="replace"`, substitute the encoding's replacement character.
    Ok(dfdl_core::encoding::decode_sub_byte_char(code, encoding))
}

#[cfg(test)]
mod aud05_pad_escape_tests {
    use super::*;

    /// Verifies DFDL 1.0 §13.2.1: pad characters are trimmed before escape scheme unescaping
    /// and without reference to the escape scheme (`padding_escape` parity).
    #[test]
    fn test_aud05_pad_trimmed_before_escape_scheme() {
        let opts = EscapeCharTextOpts {
            ec: Some("/"),
            eec: Some("["),
            extra_escaped: &[],
            policy: dfdl_sir::types::EscapeCharacterPolicy::All,
            delimiters: &[],
            pad_decoded: "\\",
            trim_leading: true,
            trim_trailing: true,
            encoding: None,
        };
        assert_eq!(
            unescape_escape_character_text(r"\\\word/\\\", &opts).as_deref(),
            Ok("word")
        );
    }
}
