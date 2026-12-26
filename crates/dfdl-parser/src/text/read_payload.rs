//! Raw text byte and character payload extraction for the DFDL parser engine.
//!
//! This module implements the physical text extraction stage invoked prior to
//! lexical-to-value conversion (`parse_scalar`). It handles:
//! - Mandatory charset bit-alignment verification before reading text units.
//! - Dispatch between sub-byte character encodings (1-7 bits per character,
//!   such as 5-bit/6-bit/7-bit packed charsets) and byte-oriented encodings
//!   (`UTF-8`, `UTF-16`, `UTF-32`, `ASCII`, `ISO-8859-1`, and `EBCDIC`).
//! - Framing modes: `lengthKind='explicit'` / `'prefixed'` / `'pattern'`
//!   (bounded reads in bits, bytes, or characters), `lengthKind='endOfParent'`,
//!   and `lengthKind='delimited'` (plain and escape-scheme-framed scanning).
//! - High-throughput 256-entry stop-byte table scanning over `BitReader` peek
//!   slices with atomic multi-byte UTF-8 and variable-width UTF-16 surrogate
//!   consumption so delimiters in another encoding or `%#rXX;` raw bytes cannot
//!   split a multi-byte character mid-sequence.
//! - Raw-byte (`%#rXX;`) pad trimming, escape-scheme unescaping coordination,
//!   and `encodingErrorPolicy` enforcement during decoding.
//!
//! # Extraction Pipeline
//!
//! ```text
//! read_text_payload
//!   ├─► check_mandatory_alignment + resolve TextReadLayout (unit bytes, pad, trim)
//!   ├─► [sub_byte_bits = Some(cb)] ──► read_sub_byte_text_payload
//!   │      ├─ bounded (raw_len)       ──► read cb-bit units + skip unused_bits + decode
//!   │      ├─ delimited + escape      ──► read_sub_byte_delimited_escaped
//!   │      └─ delimited plain         ──► peek delimiters + read cb-bit units + decode
//!   └─► [byte-oriented]
//!          ├─ EndOfParent             ──► read_end_of_parent_text_bytes
//!          ├─ bounded (raw_len)       ──► read_explicit_text_bytes
//!          ├─ delimited + escape      ──► read_byte_delimited_escaped
//!          └─ delimited plain         ──► read_byte_delimited_plain (Tier 1 / 2 / 3)
//!          └─► trim_and_decode_text_bytes (raw-byte pad trim + charset decode)
//!   └─► post-decode unescaping
//!          ├─ bounded                 ──► unescape_bounded_text
//!          └─ delimited EscapeChar    ──► unescape_escape_character_text
//! ```
//!
//! # Architecture & Key Invariants
//! - **Single-pass trimming (`already_trimmed`)**: All delimited and escape-scheme
//!   readers track `already_trimmed` so pad stripping is applied at most once and
//!   never strips pad characters that were protected inside an `escapeBlock` or
//!   escaped by an `escapeCharacter`.
//! - **Sub-byte bit-order scoping**: Sub-byte encodings (`1..=7` bits/char) switch
//!   the `BitReader` bit order only if required by the encoding and differing from
//!   the current order, restoring the prior bit order only when returning on a byte
//!   boundary so adjacent packed sub-byte siblings share a consistent bit stream.
//! - **Numeric all-zero pad preservation**: When a non-empty numeric field is
//!   padded exclusively with raw bytes (`%#rXX;`) that decode to `"0"`, trimming
//!   retains a single `"0"` byte rather than collapsing the field to `""`.
//! - **Atomic multi-byte character units**: Delimited scanning reads complete
//!   `UTF-8` sequences and variable-width `UTF-16` surrogate pairs atomically so
//!   raw-byte (`%#rXX;`) or differing-encoding delimiters cannot split a character
//!   mid-sequence.
//! - **Delimiter suppression**: `self.suppress_own_terminator` prevents an element
//!   from consuming a terminator that belongs to an enclosing array or delimited
//!   group frame.
//!
//! # Normative References
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Calculations)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Implicit Length & `DFDL-12-054R`)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Explicit Length)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Delimited Length)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`endOfParent` Length)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types with Text Representation)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text Representation Properties)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::InfosetBuilder;
use dfdl_core::util::{try_extend_from_slice, try_push};
use dfdl_sir::semantic::{SemanticTerm, TextFormatPlan};
use dfdl_sir::types::{LengthUnits, TextTrimKind, Utf16Width};

use super::super::ParserEngine;
use super::escape::{
    decode_trimmed_sub_byte_codes, unescape_escape_character_text, BoundedUnescapeReq,
    ByteDelimitedEscapeResult, ByteEscapedDelimReq, EscapeCharTextOpts, EscapeDelimSpec,
    SubByteDecodeOpts, SubByteEscapedDelimReq,
};

/// Precomputed physical text layout, code-unit geometry, and padding configuration
/// for a single `read_text_payload` invocation.
///
/// Captures encoding family flags, fixed code-unit dimensions, trimming rules
/// resolved for the element's simple type, and both raw-byte (`%#rXX;`) and
/// decoded character representations of the active pad character.
///
/// Keeping these derived properties in a stack-allocated layout struct avoids
/// recomputing encoding queries and trim-policy lookups across bounded, delimited,
/// sub-byte, and escape-scheme helper methods.
struct TextReadLayout {
    /// Whether the effective payload encoding is `UTF-8`.
    /// Controls variable-length UTF-8 character counting, atomic continuation-byte
    /// consumption, and the zero-copy `String::from_utf8` decode fast path.
    is_utf8: bool,
    /// Whether the effective payload encoding is `UTF-16BE` or `UTF-16LE`.
    /// Selects 2-byte code-unit framing and optional surrogate-pair handling.
    is_utf16: bool,
    /// Whether a `UTF-16` payload uses big-endian byte order (`false` for `UTF-16LE` or non-UTF-16).
    /// Used to assemble 16-bit code units when detecting `0xD800..=0xDBFF` / `0xDC00..=0xDFFF` surrogates.
    is_utf16_be: bool,
    /// Whether the effective payload encoding is `UTF-32BE` or `UTF-32LE`.
    /// Selects 4-byte code-unit framing in explicit character-length reads.
    is_utf32: bool,
    /// Minimum fixed code-unit size in bytes (`1` for UTF-8/SBCS, `2` for UTF-16, `4` for UTF-32).
    /// Gates stop-table eligibility (which requires `unit_bytes == 1`).
    unit_bytes: usize,
    /// Minimum fixed code-unit size in bits (`unit_bytes * 8`).
    /// Used to detect partial EOF tail fragments (`available_bits() < unit_bits`) during delimited scans.
    unit_bits: usize,
    /// Whether `UTF-16` surrogate pairs (`dfdl:utf16Width="variable"`) are treated as single characters.
    /// When `false` (`utf16Width="fixed"`), every 16-bit code unit counts as one DFDL character.
    utf16_var: bool,
    /// Whether leading pad bytes or characters should be trimmed for this term.
    /// Derived from `TextFormatPlan::effective_trim_kind` (`Head`, `Both`, or `PadChar`).
    trim_leading: bool,
    /// Whether trailing pad bytes or characters should be trimmed for this term.
    /// Derived from `TextFormatPlan::effective_trim_kind` (`Tail`, `Both`, or `PadChar`).
    trim_trailing: bool,
    /// Raw byte value when `textPadChar` (or type-specific pad) is a `%#rXX;` entity, if any.
    /// When `Some(rb)`, padding is stripped directly from the raw byte/code buffer prior to decoding.
    pad_raw_byte: Option<u8>,
    /// Decoded pad character string used when an escape scheme handles character-level trimming.
    /// Empty when `pad_raw_byte` is `Some(_)` or no escape scheme is active.
    pad_decoded: String,
}

/// Bundled request parameters passed to `ParserEngine::read_sub_byte_text_payload`.
///
/// Used when the effective encoding specifies fewer than 8 bits per character
/// (`cb` in `1..=7`), grouping schema term metadata, resolved layout, optional
/// bounded length, and evaluated delimiter strings without exceeding argument limits.
struct SubByteReadReq<'a> {
    /// Character width in bits for the sub-byte encoding (typically 5, 6, or 7).
    /// Determines how many bits are read per character code unit from `BitReader`.
    cb: usize,
    /// Target DFDL simple type being parsed from the extracted text payload.
    /// Passed to sub-byte decoding for numeric `"0"` pad preservation and `EscapeBlock` eligibility.
    simple_type: dfdl_core::infoset::DfdlSimpleType,
    /// Compiled semantic term carrying framing, encoding, and escape-scheme properties.
    /// Used to query escape schemes, `lengthKind`, `lengthUnits`, and `encodingErrorPolicy`.
    term: &'a SemanticTerm,
    /// Precomputed encoding and padding layout derived in `read_text_payload`.
    /// Supplies `pad_raw_byte`, `pad_decoded`, `trim_leading`, and `trim_trailing`.
    layout: &'a TextReadLayout,
    /// Optional resolved length in `term.framing.length_units` (`None` for delimited reads).
    /// For `Pattern` and `EndOfParent`, the caller supplies the bit length regardless of schema `lengthUnits`.
    raw_len: Option<usize>,
    /// Infoset builder context used for dynamic DFDL expression evaluation inside escape schemes.
    /// Passed through to `read_sub_byte_delimited_escaped` for dynamic `escapeCharacter` / `escapeBlockStart`.
    builder: &'a InfosetBuilder,
    /// Optional element name used in diagnostics and expression context.
    /// Propagated to expression evaluation when dynamic delimiter or escape properties are evaluated.
    elem_name: Option<&'a str>,
    /// Evaluated active separator string, if any non-empty separator applies.
    /// Checked before consuming each `cb`-bit code unit in plain and escaped sub-byte delimited loops.
    sep_str: Option<&'a str>,
    /// Evaluated active terminator string, if any non-empty non-suppressed terminator applies.
    /// Checked immediately after `sep_str` and before enclosing `in_scope_delimiters`.
    term_str: Option<&'a str>,
}

/// Text payload extraction helpers on `ParserEngine`.
///
/// All methods operate on `self.reader` in the current framing scope (respecting
/// enclosing parent bit limits, in-scope delimiters, and active bit order) and
/// return raw decoded text plus unconsumed/retained byte slices without mutating
/// the `InfosetBuilder`.
impl<'a> ParserEngine<'a> {
    /// Reads one complete character unit during delimited scanning so raw-byte
    /// (`%#rXX;`) or differing-encoding delimiters cannot split a multi-byte
    /// character mid-sequence.
    ///
    /// For `UTF-8`, reads the lead byte and consumes up to 3 trailing continuation
    /// bytes (`10xxxxxx`), rolling back if a non-continuation byte is encountered
    /// or fewer than 8 bits remain. For variable-width `UTF-16` (`utf16Width="variable"`),
    /// reads a 2-byte code unit and, when it is a high surrogate (`0xD800..=0xDBFF`),
    /// speculatively reads the next 2 bytes and appends them only if they form a
    /// valid low surrogate (`0xDC00..=0xDFFF`). All other encodings read `unit_bytes`
    /// raw bytes.
    ///
    /// # Arguments
    /// - `is_utf8`: Whether the payload encoding is `UTF-8`.
    /// - `utf16_var`: Whether variable-width `UTF-16` surrogate pairing is active.
    /// - `is_utf16_be`: Byte order flag for `UTF-16` (`true` = big-endian, `false` = little-endian).
    /// - `unit_bytes`: Fixed code-unit byte count for fallback encodings (`1`, `2`, or `4`).
    /// - `bytes`: Output byte buffer appended with the consumed character unit bytes.
    ///
    /// # Errors
    /// Returns a `DFDLError` if the underlying `BitReader` encounters EOF or an I/O
    /// error while reading a mandatory unit byte, or if `try_push` exceeds memory limits.
    ///
    /// # Edge Cases & Framing Notes
    /// - **Partial EOF fragments**: If `available_bits() < 8` mid-UTF-8-sequence or
    ///   `available_bits() < 16` after a UTF-16 high surrogate, the function stops
    ///   without returning an error so downstream charset decoding can apply
    ///   `encodingErrorPolicy` (`error` vs `replace`).
    /// - **Invalid UTF-8 lead bytes**: Bytes `0x80..=0xBF` or `0xF5..=0xFF` fall
    ///   through with `extra = 0` and are emitted as 1-byte units for downstream
    ///   replacement or error reporting.
    /// - **Unpaired UTF-16 high surrogates**: When the 16-bit unit following a
    ///   high surrogate is not in `0xDC00..=0xDFFF`, the reader rolls back so an
    ///   immediately following delimiter in another encoding is not consumed.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Delimited Length)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`utf16Width`, `encodingErrorPolicy`, and Encoding Units)
    pub(super) fn read_one_delimited_char_unit(
        &mut self,
        is_utf8: bool,
        utf16_var: bool,
        is_utf16_be: bool,
        unit_bytes: usize,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<()> {
        if is_utf8 {
            self.read_utf8_char_bytes(bytes, None)?;
        } else if utf16_var && self.reader.available_bits() >= 16 {
            // Read the first 16-bit UTF-16 code unit in stream order.
            let b0 = self.reader.read_bits(8)? as u8;
            let b1 = self.reader.read_bits(8)? as u8;
            try_push(bytes, b0)?;
            try_push(bytes, b1)?;
            // Decode code unit according to `UTF-16BE` vs `UTF-16LE` endianness.
            let u1 = if is_utf16_be {
                u16::from_be_bytes([b0, b1])
            } else {
                u16::from_le_bytes([b0, b1])
            };
            // High surrogate (`0xD800..=0xDBFF`): speculatively inspect the following 16-bit unit.
            // If fewer than 16 bits remain, leave the lone high surrogate for downstream error policy handling.
            if (0xD800..=0xDBFF).contains(&u1) && self.reader.available_bits() >= 16 {
                let cp_surr = self.reader.checkpoint();
                let b2 = self.reader.read_bits(8)? as u8;
                let b3 = self.reader.read_bits(8)? as u8;
                let u2 = if is_utf16_be {
                    u16::from_be_bytes([b2, b3])
                } else {
                    u16::from_le_bytes([b2, b3])
                };
                // Commit the second unit only if it is a matching low surrogate (`0xDC00..=0xDFFF`);
                // an unpaired high surrogate leaves the stream positioned right after `u1` so any
                // immediately following delimiter is not accidentally consumed.
                if (0xDC00..=0xDFFF).contains(&u2) {
                    try_push(bytes, b2)?;
                    try_push(bytes, b3)?;
                } else {
                    let _ = self.reader.rollback(cp_surr);
                }
            }
        } else {
            // Fixed-width encoding (SBCS, fixed UTF-16, or UTF-32): consume exact code-unit bytes.
            for _ in 0..unit_bytes {
                let b = self.reader.read_bits(8)? as u8;
                try_push(bytes, b)?;
            }
        }
        Ok(())
    }

    /// Reads, trims, decodes, and unescapes the raw text payload for a simple-type element.
    ///
    /// Orchestrates the entire physical text extraction pipeline:
    /// 1. Resolves the effective charset encoding, enforces mandatory bit alignment,
    ///    and rejects `xs:string` with `lengthKind='implicit'` and no resolved length.
    /// 2. Evaluates dynamic `separator` and non-suppressed `terminator` properties.
    /// 3. Computes effective pad-trimming rules (`TextReadLayout`) for `simple_type`.
    /// 4. Dispatches to sub-byte (`read_sub_byte_text_payload`) or byte-oriented
    ///    (`EndOfParent`, explicit length, delimited-escaped, or delimited-plain)
    ///    extraction, followed by raw-byte pad trimming and charset decoding.
    /// 5. Applies post-read escape-scheme unescaping (`unescape_bounded_text` for
    ///    bounded payloads, or `unescape_escape_character_text` for delimited
    ///    `escapeCharacter` payloads).
    ///
    /// # Arguments
    /// - `simple_type`: Target DFDL simple type (controls trim defaults, `EscapeBlock`
    ///   eligibility, and numeric `"0"` pad preservation).
    /// - `term`: Compiled semantic term providing framing, encoding, and escape scheme.
    /// - `dynamic_len`: Pre-resolved payload length in `term.framing.length_units` for
    ///   bounded length kinds (`explicit`, `prefixed`, `implicit` with facet, `pattern`),
    ///   or `None` for `delimited` / `endOfParent`.
    /// - `builder`: Infoset builder passed to dynamic DFDL expression evaluation.
    /// - `elem_name`: Optional element name used in diagnostics and expression context.
    ///
    /// # Returns
    /// A tuple `(raw_val_string, bytes, already_trimmed)`:
    /// - `raw_val_string`: Decoded (and unescaped, if applicable) text payload.
    /// - `bytes`: Raw payload bytes retained for `xs:hexBinary` or downstream diagnostics
    ///   (empty on sub-byte or UTF-8 zero-copy move paths).
    /// - `already_trimmed`: `true` if pad trimming has already been performed during
    ///   extraction/unescaping so `parse_scalar` will not trim protected pad characters again.
    ///
    /// # Errors
    /// Returns a `DFDLError` on mandatory alignment violation, `DFDL-12-054R` schema
    /// definition errors, insufficient bits/bytes, delimiter/escape expression errors,
    /// or malformed charset input when `encodingErrorPolicy` is `'error'`.
    ///
    /// # Edge Cases & Framing Interactions
    /// - **`suppress_own_terminator`**: When an enclosing array or sequence owns the
    ///   terminator, `self.suppress_own_terminator` suppresses evaluating `term.framing.terminator`
    ///   so the element stops at the delimiter without consuming it prematurely.
    /// - **`EscapeBlock` vs `EscapeCharacter`**: Per [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161),
    ///   `escapeKind="escapeBlock"` applies strictly to `xs:string`, whereas
    ///   `escapeKind="escapeCharacter"` is also allowed on non-string simple types.
    /// - **Raw-byte vs character padding**: `%#rXX;` pads (`pad_raw_byte`) are stripped
    ///   from raw bytes/sub-byte codes before charset decoding, whereas character-entity
    ///   pads (`pad_decoded`) are stripped after decoding or inside escape-scheme handlers.
    /// - **Bounded vs delimited unescaping**: Bounded reads (`EndOfParent`, `explicit`,
    ///   `prefixed`, `pattern`, faceted `implicit`) run `unescape_bounded_text`, while
    ///   delimited `EscapeCharacter` reads defer unescaping until after byte decoding so
    ///   escaped delimiter/pad positions can be evaluated in character space.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Mandatory Charset Alignment)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Kinds & Units)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Implicit Length & `DFDL-12-054R`)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Padding & Trimming)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text Encoding & Error Policy)
    pub(super) fn read_text_payload(
        &mut self,
        simple_type: dfdl_core::infoset::DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<(String, Vec<u8>, bool)> {
        // Resolve effective unit and sub-byte character bit widths (accounting for SIR dynamic encoding).
        // `eff_unit_bits` is the encoding's storage unit (e.g. 8 for UTF-8, 16 for UTF-16);
        // `eff_char_bits` is `Some(1..=7)` only for packed sub-byte character encodings
        // (such as 5-bit ITA2, 6-bit BCD/FIELDDATA, or 7-bit packed ASCII).
        let eff_unit_bits = self.eff_encoding_unit_bits_sir(term);
        let eff_char_bits = self.eff_encoding_char_bits_sir(term);
        // Verify mandatory byte/charset alignment before inspecting any payload bits, and
        // extract encoding flags inside a block so the immutable borrow of `self` ends cleanly
        // before calling `&mut self` reader methods below.
        let (is_utf8, is_utf16, is_utf16_be, is_utf32, default_char_bits) = {
            let enc = self.eff_encoding_ref_sir(term);
            self.check_mandatory_alignment(enc)?;
            (
                *enc == dfdl_core::encoding::EncodingKind::Utf8,
                enc.is_utf16(),
                enc.is_big_endian_multibyte(),
                enc.is_utf32(),
                enc.char_bits(),
            )
        };
        let raw_len = dynamic_len;
        // DFDL §12.3.1 (DFDL-12-054R): xs:string with lengthKind='implicit' requires an
        // xs:length or xs:maxLength facet (resolved into `dynamic_len`); unbounded implicit
        // strings are illegal in DFDL.
        if raw_len.is_none()
            && term.framing.length_kind == dfdl_sir::types::LengthKind::Implicit
            && simple_type == dfdl_core::infoset::DfdlSimpleType::String
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
            ));
        }
        // Compute fixed code-unit dimensions (`1` for UTF-8/SBCS, `2` for UTF-16, `4` for UTF-32).
        let unit_bytes: usize = if is_utf16 {
            2
        } else if is_utf32 {
            4
        } else {
            1
        };
        let unit_bits = unit_bytes.saturating_mul(8);
        // Variable-width UTF-16 pairs surrogates into a single DFDL character unit; fixed treats
        // every 16-bit code unit as one character.
        let utf16_var = is_utf16 && term.framing.utf16_width == Utf16Width::Variable;
        // Convert bounded length to an initial byte-buffer capacity hint and byte-length count
        // (using ceiling division `(bits + 7) / 8` when bits are not byte-aligned; `eff_unit_bits`
        // accounts for multi-byte units like 16-bit UTF-16 or 32-bit UTF-32 in `Characters` mode).
        let byte_len = raw_len.map(|l| match term.framing.length_units {
            LengthUnits::Bits => l.saturating_add(7) / 8,
            LengthUnits::Characters => l.saturating_mul(eff_unit_bits).saturating_add(7) / 8,
            LengthUnits::Bytes => l,
        });
        // Cap preallocation at 1024 bytes so huge bogus explicit lengths fail on read before OOM.
        let mut bytes = if let Some(l) = byte_len {
            Vec::with_capacity(l.min(1024))
        } else {
            Vec::new()
        };

        // Evaluate optional dynamic separator expression; empty strings disable separator matching
        // because an empty DFDL delimiter cannot terminate a field.
        let eval_sep = if term.framing.separator.is_none() {
            None
        } else {
            let static_sep = self.schema.static_delim_raw(term.framing.separator);
            self.eval_sir_string_prop_opt(term, "separator", static_sep, builder, elem_name)?
                .filter(|s| !s.is_empty())
        };
        // Borrow as `&str` so downstream scanning helpers avoid cloning owned delimiter strings.
        let sep_str = eval_sep.as_deref();

        // Evaluate optional terminator unless suppressed by an enclosing delimited/array frame
        // (for instance, when the parent container owns and consumes the shared terminator).
        let eval_term = if self.suppress_own_terminator || term.framing.terminator.is_none() {
            None
        } else {
            let static_term = self.schema.static_delim_raw(term.framing.terminator);
            self.eval_sir_string_prop_opt(term, "terminator", static_term, builder, elem_name)?
                .filter(|s| !s.is_empty())
        };
        // Borrow terminator as `&str` alongside `sep_str`.
        let term_str = eval_term.as_deref();

        // Resolve effective pad trimming flags based on `textTrimKind` and simple-type rules
        // (e.g. numeric/calendar/boolean defaults vs string preservation).
        let eff_trim = TextFormatPlan::effective_trim_kind(
            term.framing.text_trim_kind,
            term.text_format(self.schema),
            term.calendar_plan(self.schema),
            simple_type,
        );
        // `Head`, `Both`, and `PadChar` trim leading pad characters; `Tail`, `Both`, and `PadChar` trim trailing ones.
        let trim_leading = matches!(
            eff_trim,
            TextTrimKind::Head | TextTrimKind::Both | TextTrimKind::PadChar
        );
        let trim_trailing = matches!(
            eff_trim,
            TextTrimKind::Tail | TextTrimKind::Both | TextTrimKind::PadChar
        );
        // Resolve type-specific pad character from SIR's pre-decoded `DecodedPadChar` cache,
        // falling back to runtime parsing only when the raw pad string is not single-char/raw-byte.
        let esc_scheme = term.escape_scheme(self.schema);
        let pad_decoded_opt = super::decoded_pad_char_for_type(simple_type, self.schema, term);
        let pad_raw_byte =
            match pad_decoded_opt {
                Some(dfdl_sir::semantic::DecodedPadChar::RawByte(b)) => Some(b),
                Some(dfdl_sir::semantic::DecodedPadChar::Char(_)) => None,
                None => dfdl_core::expr::properties::parse_raw_byte_entity(
                    super::pad_char_for_type(simple_type, self.schema, term),
                ),
            };
        // Decoded pad string is only needed when an escape scheme performs character-level trimming
        // (raw-byte pads trim before decoding; plain reads without escape schemes trim in `parse_scalar`).
        let pad_decoded = if pad_raw_byte.is_some() || esc_scheme.is_none() {
            String::new()
        } else if let Some(dfdl_sir::semantic::DecodedPadChar::Char(ch)) = pad_decoded_opt {
            let mut s = String::with_capacity(ch.len_utf8());
            s.push(ch);
            s
        } else {
            let pad_raw_str = super::pad_char_for_type(simple_type, self.schema, term);
            dfdl_core::expr::properties::decode_dfdl_character_entities(pad_raw_str)
        };
        // Bundle derived encoding flags, unit sizes, and padding/trim settings for helper methods.
        let layout = TextReadLayout {
            is_utf8,
            is_utf16,
            is_utf16_be,
            is_utf32,
            unit_bytes,
            unit_bits,
            utf16_var,
            trim_leading,
            trim_trailing,
            pad_raw_byte,
            pad_decoded,
        };

        // Track whether pad trimming has already occurred (prevents double-trimming inside `parse_scalar`).
        let mut already_trimmed = false;
        // Track whether length was externally bounded (`EndOfParent` or explicit `raw_len`).
        let mut used_bounded_read = false;
        // Stores `(escapeCharacter, escapeEscapeCharacter, active_delimiters)` when delimited
        // EscapeCharacter scanning defers unescaping until after byte decoding.
        let mut delimited_escape_char_pair: Option<(
            Option<String>,
            Option<String>,
            Vec<EscapeDelimSpec>,
        )> = None;
        // Sub-byte encodings (1..=7 bits per char) must read packed bit-level code units directly;
        // SIR-overridden character width takes precedence over the static encoding's default.
        let sub_byte_bits = eff_char_bits.or(default_char_bits);
        let mut raw_val_string = if let Some(cb) = sub_byte_bits {
            // Sub-byte path performs its own framing, raw-byte pad trimming, and character decoding.
            let (s, bounded, trimmed) = self.read_sub_byte_text_payload(&SubByteReadReq {
                cb,
                simple_type,
                term,
                layout: &layout,
                raw_len,
                builder,
                elem_name,
                sep_str,
                term_str,
            })?;
            used_bounded_read = bounded;
            already_trimmed = trimmed;
            s
        } else {
            // Byte-oriented extraction path: choose framing strategy by `lengthKind` and escape scheme.
            if term.framing.length_kind == dfdl_sir::types::LengthKind::EndOfParent {
                // `endOfParent` is bounded by the enclosing parent's bit length, so post-read
                // escape unescaping applies just like explicit/pattern bounded reads.
                used_bounded_read = true;
                self.read_end_of_parent_text_bytes(&mut bytes)?;
            } else if let Some(char_or_byte_len) = raw_len {
                // Explicit, prefixed, pattern, or faceted implicit length: read exact byte/char count.
                used_bounded_read = true;
                self.read_explicit_text_bytes(
                    term,
                    &layout,
                    char_or_byte_len,
                    byte_len,
                    &mut bytes,
                )?;
            } else if let Some(scheme) = esc_scheme.filter(|s| {
                // DFDL §13.2.1: EscapeBlock is strictly xs:string; EscapeCharacter is preserved
                // on non-string simple types for parser tolerance (e.g. assert.tdml::assertPatternMatch e9).
                simple_type == dfdl_core::infoset::DfdlSimpleType::String
                    || s.escape_kind != dfdl_sir::types::EscapeKind::EscapeBlock
            }) {
                // Delimited read with active escape scheme: `EscapeBlock` trims/unescapes inline,
                // whereas `EscapeCharacter` returns active delimiter specs for post-decode unescaping.
                // Note that `pad_decoded` and `pad_raw_byte` are passed through so escape-aware
                // trimming never strips pad characters that were protected by escaping.
                let ByteDelimitedEscapeResult {
                    already_trimmed: esc_trimmed,
                    ec_opt,
                    eec_opt,
                    escape_char_delims,
                } = self.read_byte_delimited_escaped(
                    &ByteEscapedDelimReq {
                        scheme,
                        term,
                        pad_decoded: &layout.pad_decoded,
                        pad_raw_byte: layout.pad_raw_byte,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        builder,
                        elem_name,
                        sep_str,
                        term_str,
                        is_utf8: layout.is_utf8,
                        utf16_var: layout.utf16_var,
                        is_utf16_be: layout.is_utf16_be,
                        unit_bytes: layout.unit_bytes,
                        unit_bits: layout.unit_bits,
                    },
                    &mut bytes,
                )?;
                already_trimmed = esc_trimmed;
                // Record delimiter specs when `escapeKind="escapeCharacter"` defers unescaping.
                if let Some(delims) = escape_char_delims {
                    delimited_escape_char_pair = Some((ec_opt, eec_opt, delims));
                }
            } else {
                // Unescaped delimited read using stop-table fast paths or unit-by-unit lookahead.
                self.read_byte_delimited_plain(term, &layout, sep_str, term_str, &mut bytes)?;
            }

            // Trim `%#rXX;` raw-byte padding (unless already trimmed) and decode bytes into UTF-8 String.
            self.trim_and_decode_text_bytes(
                simple_type,
                term,
                &layout,
                &mut bytes,
                &mut already_trimmed,
            )?
        };

        // Post-decode unescaping: bounded reads unescape the extracted string directly, while
        // delimited `EscapeCharacter` reads unescape against the active delimiter set before trimming.
        if used_bounded_read {
            if let Some(scheme) = esc_scheme.filter(|s| {
                // Apply the same xs:string-only gate for EscapeBlock on bounded payloads.
                simple_type == dfdl_core::infoset::DfdlSimpleType::String
                    || s.escape_kind != dfdl_sir::types::EscapeKind::EscapeBlock
            }) {
                // Unescape bounded payload (`EscapeBlock` strips outer start/end tokens;
                // `EscapeCharacter` removes unescaped escape markers) and update trim status.
                let (unescaped, trimmed) = self.unescape_bounded_text(
                    &raw_val_string,
                    &BoundedUnescapeReq {
                        scheme,
                        term,
                        pad_decoded: &layout.pad_decoded,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        builder,
                        elem_name,
                    },
                )?;
                raw_val_string = unescaped;
                // Preserve `already_trimmed` if raw-byte trimming already ran before unescaping.
                already_trimmed = already_trimmed || trimmed;
            }
        } else if let Some((ec_opt, eec_opt, ref delim_specs)) = delimited_escape_char_pair {
            if let Some(scheme) = esc_scheme {
                // Unescape `escapeCharacter` / `escapeEscapeCharacter` sequences and trim pad chars
                // while respecting escaped delimiter/pad sequences and `extra_escaped_characters`.
                let eff_enc = self.eff_encoding_sir(term);
                raw_val_string = unescape_escape_character_text(
                    &raw_val_string,
                    &EscapeCharTextOpts {
                        ec: ec_opt.as_deref(),
                        eec: eec_opt.as_deref(),
                        extra_escaped: &scheme.extra_escaped_characters,
                        policy: scheme.escape_character_policy,
                        delimiters: delim_specs,
                        pad_decoded: &layout.pad_decoded,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        encoding: Some(&eff_enc),
                    },
                );
                // `unescape_escape_character_text` handles character-level pad trimming internally.
                already_trimmed = true;
            }
        }

        Ok((raw_val_string, bytes, already_trimmed))
    }

    /// Reads, trims, and decodes a text payload using a sub-byte character encoding
    /// (fewer than 8 bits per character, e.g., 5-bit, 6-bit, or 7-bit packed charsets).
    ///
    /// Temporarily switches the `BitReader` bit order when the sub-byte encoding mandates
    /// a specific bit order (such as `leastSignificantBitFirst`), reads either a bounded
    /// count of `cb`-bit code units, a delimited escape-scheme payload, or a plain
    /// delimited stream, and decodes the collected codes via `decode_trimmed_sub_byte_codes`.
    /// Restores the previous bit order only if the reader finishes on a byte boundary
    /// so adjacent packed sub-byte elements preserve their shared bit-order context.
    ///
    /// # Arguments
    /// - `req`: Bundled `SubByteReadReq` containing bit width `cb`, `simple_type`, `term`,
    ///   `layout`, optional `raw_len`, expression context, and active delimiter literals.
    ///
    /// # Returns
    /// A tuple `(decoded_string, used_bounded_read, already_trimmed)`:
    /// - `decoded_string`: Decoded text payload.
    /// - `used_bounded_read`: `true` when `raw_len` bounded the read.
    /// - `already_trimmed`: `true` if raw-byte or escape-scheme trimming ran inside this call.
    ///
    /// # Errors
    /// Returns a `DFDLError` if bit-order switching fails, explicit bit/character length
    /// exceeds remaining data, or `decode_trimmed_sub_byte_codes` detects malformed codes.
    ///
    /// # Edge Cases & Bit-Order Semantics
    /// - **Bit-order restoration**: When `req_bo` switched the active bit order (e.g. from
    ///   `MSBF` to `LSBF` for a packed charset), `prev_bit_order` is restored only if
    ///   `alignment_bit_position().is_multiple_of(8)`. Leaving the reader on a sub-byte
    ///   offset preserves the packed stream's bit order across adjacent sub-byte elements.
    /// - **Length-unit overrides**: `Pattern` and `EndOfParent` always resolve `raw_len`
    ///   in bits; `unused_bits` (`len % cb`) are skipped so the stream lands on the exact
    ///   declared boundary.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Explicit Length in Bits/Characters/Bytes)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Sub-Byte Text Encodings)
    fn read_sub_byte_text_payload(
        &mut self,
        req: &SubByteReadReq<'_>,
    ) -> DFDLResult<(String, bool, bool)> {
        // Destructure request fields to avoid borrowing `req` across `&mut self` calls.
        let SubByteReadReq {
            cb,
            simple_type,
            term,
            layout,
            raw_len,
            builder,
            elem_name,
            sep_str,
            term_str,
        } = *req;
        // Resolve encoding and check whether it requires a specific bit order (MSBF vs LSBF).
        let sub_byte_encoding = self.eff_encoding_sir(term);
        let req_bo = dfdl_core::encoding::encoding_required_bit_order(sub_byte_encoding);
        let prev_bit_order = self.reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        // Only issue `ensure_bit_order` when the encoding mandates a different order than active.
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            self.ensure_bit_order(bo)?;
        }
        let mut used_bounded_read = false;
        let mut already_trimmed = false;
        // Run extraction in a closure so bit-order restoration runs even if `read_res` is `Err`.
        let read_res: DFDLResult<String> = (|| {
            if let Some(char_or_byte_len) = raw_len {
                used_bounded_read = true;
                // Pattern and EndOfParent lengths are always resolved in bits by the caller,
                // overriding whatever `dfdl:lengthUnits` is declared on the schema term.
                let effective_units = if matches!(
                    term.framing.length_kind,
                    dfdl_sir::types::LengthKind::Pattern | dfdl_sir::types::LengthKind::EndOfParent
                ) {
                    LengthUnits::Bits
                } else {
                    term.framing.length_units
                };
                // Convert length in bits/bytes/characters into whole `cb`-bit character units,
                // using `checked_div` to stay safe against zero bit widths.
                let num_chars = match effective_units {
                    LengthUnits::Bits => char_or_byte_len.checked_div(cb).unwrap_or(0),
                    LengthUnits::Characters => char_or_byte_len,
                    LengthUnits::Bytes => (char_or_byte_len.saturating_mul(8))
                        .checked_div(cb)
                        .unwrap_or(0),
                };
                // Reject wire-driven lengths exceeding available bits before preallocating (`AUD-F04`).
                let Some(needed_bits) = num_chars.checked_mul(cb) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Sub-byte text length overflow",
                    ));
                };
                if needed_bits > self.reader.available_bits() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Insufficient text data for explicit length scalar (needed {} bits, available {})",
                            needed_bits,
                            self.reader.available_bits()
                        ),
                    )
                    .with_processing_kind(dfdl_core::ProcessingKind::InsufficientData));
                }
                let mut codes: Vec<u64> = Vec::with_capacity(num_chars.min(1024));
                // Read exact count of `cb`-bit code units; fail fast if stream hits EOF early.
                for _ in 0..num_chars {
                    if self.reader.is_eof() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                num_chars
                            ),
                        )
                        .with_processing_kind(dfdl_core::ProcessingKind::InsufficientData));
                    }
                    dfdl_core::util::try_push(&mut codes, self.reader.read_bits(cb)?)?;
                }
                // Consume any trailing remainder bits when bit/byte length is not divisible by `cb`
                // so the reader advances to the exact end of the element's declared bit box.
                let unused_bits = match effective_units {
                    LengthUnits::Bits => char_or_byte_len.checked_rem(cb).unwrap_or(0),
                    LengthUnits::Bytes => (char_or_byte_len.saturating_mul(8))
                        .checked_rem(cb)
                        .unwrap_or(0),
                    LengthUnits::Characters => 0,
                };
                if unused_bits > 0 {
                    self.reader.skip_bits(unused_bits)?;
                }
                // Trim raw-byte pad codes (masked to `cb` bits) and decode code points to UTF-8.
                // `raw_trimmed` is true when `pad_raw_byte` trimming executed so `parse_scalar`
                // will not strip decoded characters a second time.
                let (decoded_s, raw_trimmed) = decode_trimmed_sub_byte_codes(
                    &codes,
                    &SubByteDecodeOpts {
                        encoding: &sub_byte_encoding,
                        char_bits: cb,
                        pad_raw_byte: layout.pad_raw_byte,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        simple_type,
                        encoding_error_policy_error: term.framing.encoding_error_policy_error,
                    },
                )?;
                already_trimmed = raw_trimmed;
                Ok(decoded_s)
            } else if let Some(scheme) = term.escape_scheme(self.schema).filter(|s| {
                // DFDL §13.2.1: EscapeBlock applies only to xs:string; EscapeCharacter is tolerated elsewhere.
                simple_type == dfdl_core::infoset::DfdlSimpleType::String
                    || s.escape_kind != dfdl_sir::types::EscapeKind::EscapeBlock
            }) {
                // Delimited sub-byte payload with escape scheme handling: delegates both
                // `cb`-bit delimiter/escape scanning and pad trimming to `read_sub_byte_delimited_escaped`.
                let mut s = String::new();
                already_trimmed = self.read_sub_byte_delimited_escaped(
                    &mut s,
                    &SubByteEscapedDelimReq {
                        cb,
                        sub_byte_encoding: &sub_byte_encoding,
                        scheme,
                        term,
                        pad_decoded: &layout.pad_decoded,
                        pad_raw_byte: layout.pad_raw_byte,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        simple_type,
                        builder,
                        elem_name,
                        sep_str,
                        term_str,
                    },
                )?;
                Ok(s)
            } else {
                // Delimited plain sub-byte scan: peek active delimiters before each `cb`-bit read.
                let mut codes: Vec<u64> = Vec::new();
                while !self.reader.is_eof() {
                    // Check local separator first, then local terminator, then enclosing in-scope delimiters.
                    if let Some(sep) = sep_str {
                        if !sep.is_empty() && self.peek_literal_delimiter(sep) {
                            break;
                        }
                    }
                    if let Some(term_lit) = term_str {
                        if !term_lit.is_empty() && self.peek_literal_delimiter(term_lit) {
                            break;
                        }
                    }
                    if self.peek_any_in_scope_delimiter() {
                        break;
                    }
                    // Stop cleanly if fewer than `cb` bits remain before EOF/endOfParent.
                    if let Ok(code) = self.reader.read_bits(cb) {
                        codes.push(code);
                    } else {
                        break;
                    }
                }
                // Trim raw-byte pad codes (if configured) and decode `cb`-bit codes into UTF-8.
                let (decoded_s, raw_trimmed) = decode_trimmed_sub_byte_codes(
                    &codes,
                    &SubByteDecodeOpts {
                        encoding: &sub_byte_encoding,
                        char_bits: cb,
                        pad_raw_byte: layout.pad_raw_byte,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        simple_type,
                        encoding_error_policy_error: term.framing.encoding_error_policy_error,
                    },
                )?;
                already_trimmed = raw_trimmed;
                Ok(decoded_s)
            }
        })();
        // Only restore prior bit order when ending on a byte boundary to avoid corrupting mid-byte packed fields.
        if switched_bo && self.alignment_bit_position().is_multiple_of(8) {
            self.reader.set_bit_order(prev_bit_order);
        }
        Ok((read_res?, used_bounded_read, already_trimmed))
    }

    /// Consumes all remaining bits up to the enclosing parent boundary (`dfdl:lengthKind="endOfParent"`).
    ///
    /// Reads whole bytes into `bytes` (using bulk `read_bytes` when byte-aligned or
    /// bit-shifted `read_bits(8)` otherwise) and skips any trailing sub-byte remainder
    /// (`available_bits() % 8`) so the parent frame ends cleanly at the exact bit limit.
    ///
    /// # Arguments
    /// - `bytes`: Output buffer populated with all remaining whole bytes in the parent scope.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if `try_reserve_exact` fails to allocate
    /// `rem_bytes`, or propagates `BitReader` I/O errors.
    ///
    /// # Edge Cases
    /// - **Unaligned parent bounds**: Even if the reader starts mid-byte (e.g., following
    ///   packed binary fields), `read_end_of_parent_text_bytes` reads `avail_bits / 8`
    ///   8-bit bytes across bit boundaries and discards any `avail_bits % 8` trailing
    ///   fractional bits so the parent container's bit box is fully consumed.
    /// - **Empty parent remainder**: When `avail_bits == 0`, no bytes are pushed and
    ///   downstream decoding produces an empty string `""`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`lengthKind="endOfParent"`)
    fn read_end_of_parent_text_bytes(&mut self, bytes: &mut Vec<u8>) -> DFDLResult<()> {
        // Query total remaining bits within the enclosing parent's bit limit.
        let avail_bits = self.reader.available_bits();
        let rem_bytes = avail_bits / 8;
        let rem_bits = avail_bits % 8;
        if rem_bytes > 0 {
            if self.reader.is_byte_aligned() {
                // Fast path: reserve exact capacity and bulk-copy aligned bytes from the reader.
                bytes.try_reserve_exact(rem_bytes).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: Memory allocation failed for endOfParent text scalar",
                    )
                })?;
                bytes.resize(rem_bytes, 0);
                self.reader.read_bytes(bytes)?;
            } else {
                // Unaligned fallback: extract each 8-bit byte across bit boundaries.
                for _ in 0..rem_bytes {
                    let b = self.reader.read_bits(8)? as u8;
                    try_push(bytes, b)?;
                }
            }
        }
        // Discard any trailing sub-byte fragment (`< 8` bits) at the parent boundary.
        if rem_bits > 0 {
            self.reader.skip_bits(rem_bits)?;
        }
        Ok(())
    }

    /// Reads an exact bounded byte sequence for `explicit`, `prefixed`, `pattern`, or faceted
    /// `implicit` length text elements.
    ///
    /// Dispatches according to `term.framing.length_units` and the encoding family:
    /// - `Characters` + `UTF-8`: consumes `char_or_byte_len` UTF-8 character sequences via
    ///   `read_utf8_char_bytes`.
    /// - `Characters` + `UTF-16`: consumes `char_or_byte_len` 16-bit code units (pairing
    ///   high/low surrogates into a single character when `utf16Width="variable"`).
    /// - `Characters` + `UTF-32`: consumes `char_or_byte_len` 32-bit code units.
    /// - `Bits`: validates `available_bits()`, reads whole bytes, and skips `rem_bits`.
    /// - `Bytes` (and fixed-width `Characters` pre-converted into `byte_len`): checks
    ///   `remaining_bytes()` and bulk-reads when byte-aligned or reads bit-aligned bytes.
    ///
    /// # Arguments
    /// - `term`: Semantic term supplying `length_units`, `utf16_width`, and `encoding_error_policy_error`.
    /// - `layout`: Precomputed `TextReadLayout` with encoding flags.
    /// - `char_or_byte_len`: Resolved length in the term's declared `LengthUnits`.
    /// - `byte_len`: Precomputed byte-length equivalent for byte-oriented/fixed-width units.
    /// - `bytes`: Output buffer appended with the extracted payload bytes.
    ///
    /// # Errors
    /// Returns a `DFDLErrorKind::Parse` error (with shortage bit count when length is in
    /// bits or bytes) if the input ends prematurely, or `DFDLErrorKind::ImplementationLimit`
    /// if memory reservation fails.
    ///
    /// # Edge Cases & Unit Semantics
    /// - **`Characters` in variable-width charsets**: `UTF-8` and `utf16Width="variable"`
    ///   `UTF-16` cannot use a fixed byte count upfront; each character advances by 1-4 bytes
    ///   (`read_utf8_char_bytes`) or 2/4 bytes (surrogate pairing).
    /// - **Partial code-unit truncation at EOF**: For `UTF-16` and `UTF-32` character reads,
    ///   a partial code unit (`1` byte of `UTF-16` or `1..=3` bytes of `UTF-32`) returns a
    ///   `Parse` error when `encodingErrorPolicy="error"`, or breaks cleanly so replacement
    ///   decoding handles the incomplete sequence when `encodingErrorPolicy="replace"`.
    /// - **`Bits` remainder**: When `LengthUnits::Bits` is not a multiple of 8, `full_bytes`
    ///   are decoded and `rem_bits` are skipped to honor the exact bit-length boundary.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Explicit Length)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`utf16Width` and `encodingErrorPolicy`)
    fn read_explicit_text_bytes(
        &mut self,
        term: &SemanticTerm,
        layout: &TextReadLayout,
        char_or_byte_len: usize,
        byte_len: Option<usize>,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<()> {
        if term.framing.length_units == LengthUnits::Characters && layout.is_utf8 {
            // Variable-length UTF-8 character count: advance one full UTF-8 sequence per character.
            // Pass `Some(char_or_byte_len)` so EOF diagnostics report the full requested character count.
            for _ in 0..char_or_byte_len {
                self.read_utf8_char_bytes(bytes, Some(char_or_byte_len))?;
            }
        } else if term.framing.length_units == LengthUnits::Characters && layout.is_utf16 {
            // UTF-16 character count: each character consumes 2 bytes (fixed) or 2/4 bytes (variable surrogate pairs).
            let is_be = layout.is_utf16_be;
            let is_variable_utf16 = term.framing.utf16_width == Utf16Width::Variable;
            for _ in 0..char_or_byte_len {
                let mut pair = [0u8; 2];
                let mut got = 0usize;
                for slot in &mut pair {
                    if self.reader.available_bits() < 8 {
                        // Under `encodingErrorPolicy="replace"`, keep a partial trailing byte of a
                        // 2-byte UTF-16 unit so downstream decoding emits a replacement character.
                        if got > 0 && !term.framing.encoding_error_policy_error {
                            break;
                        }
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                char_or_byte_len
                            ),
                        )
                        .with_processing_kind(dfdl_core::ProcessingKind::InsufficientData));
                    }
                    let b = self.reader.read_bits(8)? as u8;
                    *slot = b;
                    got = got.saturating_add(1);
                    try_push(bytes, b)?;
                }
                // Under `utf16Width="variable"`, a high+low surrogate pair counts as 1 character.
                if is_variable_utf16 && got == 2 {
                    let u1 = if is_be {
                        u16::from_be_bytes(pair)
                    } else {
                        u16::from_le_bytes(pair)
                    };
                    // Speculatively read 2 more bytes only when `u1` is a high surrogate and >= 16 bits remain.
                    if (0xD800..=0xDBFF).contains(&u1) && self.reader.available_bits() >= 16 {
                        let cp = self.reader.checkpoint();
                        let b2 = self.reader.read_bits(8)? as u8;
                        let b3 = self.reader.read_bits(8)? as u8;
                        let u2 = if is_be {
                            u16::from_be_bytes([b2, b3])
                        } else {
                            u16::from_le_bytes([b2, b3])
                        };
                        // Commit the low surrogate (`0xDC00..=0xDFFF`); otherwise rewind to leave `u1` isolated.
                        if (0xDC00..=0xDFFF).contains(&u2) {
                            try_push(bytes, b2)?;
                            try_push(bytes, b3)?;
                        } else {
                            let _ = self.reader.rollback(cp);
                        }
                    }
                }
            }
        } else if term.framing.length_units == LengthUnits::Characters && layout.is_utf32 {
            // UTF-32 character count: consume 4 bytes per character, preserving partial trailing
            // bytes at EOF only when `encodingErrorPolicy` allows replacement.
            for _ in 0..char_or_byte_len {
                // Track how many bytes of the current 4-byte code unit were read before EOF.
                let mut got = 0usize;
                for _ in 0..4 {
                    if self.reader.available_bits() < 8 {
                        // A truncated 1..=3 byte tail is kept only under `encodingErrorPolicy="replace"`;
                        // 0 bytes read or `"error"` policy signals insufficient explicit-length data.
                        if got > 0 && !term.framing.encoding_error_policy_error {
                            break;
                        }
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                char_or_byte_len
                            ),
                        )
                        .with_processing_kind(dfdl_core::ProcessingKind::InsufficientData));
                    }
                    let b = self.reader.read_bits(8)? as u8;
                    got = got.saturating_add(1);
                    try_push(bytes, b)?;
                }
            }
        } else if term.framing.length_units == LengthUnits::Bits {
            // Bit-length text: verify total bits upfront and record bit shortage for backtracking/diagnostics.
            if char_or_byte_len > self.reader.available_bits() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Insufficient text data for explicit length scalar (needed {}; Insufficient bits in data: Needed {} bit(s))",
                        char_or_byte_len,
                        char_or_byte_len
                    ),
                )
                .with_shortage_bits(char_or_byte_len));
            }
            // Extract complete 8-bit bytes into `bytes`, then skip any sub-byte remainder bits.
            // Sub-byte trailing bits in byte-oriented encodings cannot form a character and are discarded.
            let full_bytes = char_or_byte_len / 8;
            let rem_bits = char_or_byte_len % 8;
            for _ in 0..full_bytes {
                let b = self.reader.read_bits(8)? as u8;
                try_push(bytes, b)?;
            }
            // Advance past any trailing bits that do not form a complete 8-bit byte.
            if rem_bits > 0 {
                self.reader.skip_bits(rem_bits)?;
            }
        } else if let Some(len) = byte_len {
            // Byte-length (or SBCS character-length) text: verify remaining whole bytes first,
            // attaching bit shortage metadata (`len * 8`) for streaming/point-of-uncertainty diagnostics.
            // Note: `byte_len` is `Some(len)` whenever `raw_len` was `Some(_)`, covering SBCS `Characters`
            // and all `Bytes` fields.
            if len > self.reader.remaining_bytes() {
                let needed_bits = len.saturating_mul(8);
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Insufficient text data for explicit length scalar (needed {}; Insufficient bits in data: Needed {} bit(s))",
                        len,
                        needed_bits
                    ),
                )
                .with_shortage_bits(needed_bits));
            }
            if self.reader.is_byte_aligned() {
                // Fast path: reserve exact capacity, zero-fill the target slice, and bulk-read
                // directly from the underlying aligned byte stream.
                // `try_reserve_exact` prevents unbounded allocation panics on malformed explicit lengths.
                bytes.try_reserve_exact(len).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: Memory allocation failed for explicit length text scalar",
                    )
                })?;
                bytes.resize(len, 0);
                self.reader.read_bytes(bytes)?;
            } else {
                // Unaligned path: read `len` bytes one 8-bit chunk at a time across bit boundaries.
                for _ in 0..len {
                    // Guard against truncated sub-byte remainder bits at stream end.
                    if self.reader.is_eof() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                char_or_byte_len
                            ),
                        )
                        .with_processing_kind(dfdl_core::ProcessingKind::InsufficientData));
                    }
                    let b = self.reader.read_bits(8)? as u8;
                    try_push(bytes, b)?;
                }
            }
        }
        Ok(())
    }

    /// Scans a delimited plain-text payload (no active escape scheme) until any active
    /// separator, terminator, or in-scope enclosing delimiter is matched, or EOF is reached.
    ///
    /// Uses a three-tier scanning strategy ordered from fastest to most general:
    /// 1. **Simple ASCII stop-table** (`build_ascii_stop_table`): when `unit_bytes == 1`
    ///    and all active delimiters are simple ASCII literals on a byte-aligned reader,
    ///    scans up to 4096-byte peeked slices for stop bytes and bulk-copies non-stop prefixes.
    /// 2. **Compiled UTF-8/ASCII stop-table** (`build_compiled_stop_table`): precompiles
    ///    `sep_str`/`term_str` (supporting `%NL;`, control entities, and multi-alternative
    ///    delimiters) and scans 4096-byte peeked slices; at stop bytes, verifies full compiled
    ///    delimiters and advances via `read_one_delimited_char_unit` so multi-byte UTF-8
    ///    characters are never split.
    /// 3. **Per-unit fallback loop**: checks `is_at_any_compiled_delimiter` before each
    ///    character unit for multi-byte (`UTF-16`/`UTF-32`), EBCDIC, or unaligned streams.
    ///
    /// # Arguments
    /// - `term`: Semantic term used to resolve delimiter encoding.
    /// - `layout`: Precomputed `TextReadLayout` providing unit sizes and UTF flags.
    /// - `sep_str`: Evaluated local separator literal, if active.
    /// - `term_str`: Evaluated local terminator literal, if active and unsuppressed.
    /// - `bytes`: Output byte buffer appended with payload bytes (excluding the delimiter).
    ///
    /// # Errors
    /// Returns a `DFDLError` if reading from `BitReader` or appending to `bytes` fails.
    ///
    /// # Edge Cases & Performance Invariants
    /// - **Multi-byte delimiter prefixes**: Stop tables index only the *first* byte of each
    ///   active delimiter; if a stop byte does not start a full delimiter match, only one
    ///   byte (Tier 1) or one character unit (Tier 2) is consumed before resuming bulk scans.
    /// - **UTF-8 character integrity**: Tier 2 calls `read_one_delimited_char_unit` on stop
    ///   bytes so multi-byte UTF-8 sequences whose lead byte collides with a stop byte are
    ///   never split mid-character.
    /// - **Sub-unit EOF tails**: When fewer than `unit_bits` remain before EOF/endOfParent,
    ///   any remaining whole bytes (`available_bits() / 8`) are flushed into `bytes` so
    ///   downstream `encodingErrorPolicy` can diagnose or replace the truncated unit.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and Scope)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Delimited Scanning)
    fn read_byte_delimited_plain(
        &mut self,
        term: &SemanticTerm,
        layout: &TextReadLayout,
        sep_str: Option<&str>,
        term_str: Option<&str>,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<()> {
        // Tier 1: Zero-allocation 256-entry ASCII first-byte stop table for 1-byte units.
        // Eligible only when all active delimiters are simple literal ASCII strings on an aligned stream.
        if let Some(stop_table) = (layout.unit_bytes == 1)
            .then(|| self.build_ascii_stop_table(sep_str, term_str))
            .flatten()
        {
            while !self.reader.is_eof() {
                // Peek up to 4 KiB of contiguous bytes to scan without per-byte bit-reader overhead.
                let rem = self.reader.remaining_bytes();
                let chunk = if rem > 0 {
                    self.reader.peek_bytes(rem.min(4096))
                } else {
                    None
                };
                if let Some(slice) = chunk {
                    if !slice.is_empty() {
                        // Search the peeked window for any byte marked in the first-byte stop table.
                        if let Some(stop_idx) = slice
                            .iter()
                            .position(|&b| stop_table.get(b as usize).copied().unwrap_or(false))
                        {
                            // Bulk-copy all guaranteed non-delimiter bytes preceding `stop_idx`.
                            if let Some(prefix) = slice.get(..stop_idx) {
                                if !prefix.is_empty() {
                                    try_extend_from_slice(bytes, prefix)?;
                                    self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                }
                            }
                            // Stop scanning without consuming the delimiter if a full match starts here.
                            // Delimiter consumption is handled by the enclosing element/sequence parser.
                            if self.is_at_any_simple_ascii_delimiter(sep_str, term_str) {
                                break;
                            }
                            // False-positive first-byte match (e.g. first byte of a multi-byte delimiter):
                            // consume this single byte and continue scanning.
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                            continue;
                        }
                        // No stop byte in this 4 KiB window: bulk-copy the entire slice and advance.
                        try_extend_from_slice(bytes, slice)?;
                        self.reader.skip_bits(slice.len().saturating_mul(8))?;
                        continue;
                    }
                }

                // Streaming/unpeekable fallback when `peek_bytes` cannot return a contiguous slice.
                if self.is_at_any_simple_ascii_delimiter(sep_str, term_str) {
                    break;
                }
                // Stop if fewer than 8 bits remain before EOF/endOfParent.
                if self.reader.available_bits() < 8 {
                    break;
                }
                let b = self.reader.read_bits(8)? as u8;
                try_push(bytes, b)?;
            }
        } else {
            // Resolve precompiled separator/terminator matchers for the effective delimiter
            // encoding (reusing SIR / active-stack caches before falling back to runtime compile).
            let eff_delim_enc = self.eff_encoding_sir(term);
            let lookup_compiled = |delim_raw: &str,
                                   static_kind: dfdl_sir::semantic::DelimiterKind|
             -> Option<
                alloc::sync::Arc<dfdl_sir::semantic::CompiledDelimiter>,
            > {
                if let Some(sd) = self.schema.delimiter_static(static_kind) {
                    if sd.raw.as_ref() == delim_raw {
                        if let Some(arc) = sd.compiled_arc_for_encoding(&eff_delim_enc) {
                            return Some(arc);
                        }
                    }
                }
                self.delim_scope
                    .in_scope_delimiters
                    .iter()
                    .rev()
                    .find(|d| d.text == delim_raw && d.encoding == eff_delim_enc)
                    .and_then(|d| d.compiled.clone())
                    .or_else(|| {
                        dfdl_sir::semantic::CompiledDelimiter::compile(delim_raw, &eff_delim_enc)
                            .map(alloc::sync::Arc::new)
                    })
            };
            let compiled_sep = sep_str
                .filter(|s| !s.is_empty())
                .and_then(|s| lookup_compiled(s, dfdl_sir::semantic::DelimiterKind::None));
            let compiled_term = term_str
                .filter(|t| !t.is_empty())
                .and_then(|t| lookup_compiled(t, term.framing.terminator));
            // Both delimiters must compile cleanly (absent or empty counts as ok) to guarantee
            // Tier 2 stop-table completeness; otherwise Tier 3 handles every character unit.
            let sep_compiled_ok = sep_str.is_none_or(|s| s.is_empty() || compiled_sep.is_some());
            let term_compiled_ok = term_str.is_none_or(|t| t.is_empty() || compiled_term.is_some());
            // Tier 2: Compiled stop-table scan supporting `%NL;`, entities, and multi-alternative UTF-8/ASCII delimiters.
            // Passing `layout.is_utf8` prevents UTF-8 continuation bytes (`0x80..=0xBF`) from entering the stop table.
            if let Some(stop_table) =
                (layout.unit_bytes == 1 && sep_compiled_ok && term_compiled_ok)
                    .then(|| {
                        self.build_compiled_stop_table(
                            compiled_sep.as_deref(),
                            compiled_term.as_deref(),
                            layout.is_utf8,
                        )
                    })
                    .flatten()
            {
                while !self.reader.is_eof() {
                    // Peek up to 4 KiB to locate the next candidate stop byte in bulk.
                    let rem = self.reader.remaining_bytes();
                    let chunk = if rem > 0 {
                        self.reader.peek_bytes(rem.min(4096))
                    } else {
                        None
                    };
                    if let Some(slice) = chunk {
                        if !slice.is_empty() {
                            if let Some(stop_idx) = slice
                                .iter()
                                .position(|&b| stop_table.get(b as usize).copied().unwrap_or(false))
                            {
                                // Copy non-stop prefix before checking full compiled delimiter at `stop_idx`.
                                if let Some(prefix) = slice.get(..stop_idx) {
                                    if !prefix.is_empty() {
                                        try_extend_from_slice(bytes, prefix)?;
                                        self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                    }
                                }
                                // Confirm whether the byte(s) at `stop_idx` actually begin an active delimiter.
                                if self.is_at_any_compiled_delimiter(
                                    compiled_sep.as_deref(),
                                    compiled_term.as_deref(),
                                ) {
                                    break;
                                }
                                // Fewer than `unit_bits` remain: flush whole tail bytes and stop.
                                if self.reader.available_bits() < layout.unit_bits {
                                    let tail_bytes = self.reader.available_bits() / 8;
                                    for _ in 0..tail_bytes {
                                        let b = self.reader.read_bits(8)? as u8;
                                        try_push(bytes, b)?;
                                    }
                                    break;
                                }
                                // Consume one atomic character unit so multi-byte UTF-8 sequences stay intact
                                // (for example, when a stop byte is the lead byte of a multi-byte character).
                                self.read_one_delimited_char_unit(
                                    layout.is_utf8,
                                    layout.utf16_var,
                                    layout.is_utf16_be,
                                    layout.unit_bytes,
                                    bytes,
                                )?;
                                continue;
                            }
                            // Entire peeked slice is delimiter-free: append and advance in bulk.
                            try_extend_from_slice(bytes, slice)?;
                            self.reader.skip_bits(slice.len().saturating_mul(8))?;
                            continue;
                        }
                    }

                    // Non-slice fallback for Tier 2 when `peek_bytes` yields nothing.
                    if self.is_at_any_compiled_delimiter(
                        compiled_sep.as_deref(),
                        compiled_term.as_deref(),
                    ) {
                        break;
                    }
                    // Handle partial tail at EOF when remaining bits are smaller than one unit.
                    if self.reader.available_bits() < layout.unit_bits {
                        let tail_bytes = self.reader.available_bits() / 8;
                        for _ in 0..tail_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                        break;
                    }
                    // Advance one character unit at a time in the unpeekable fallback path.
                    self.read_one_delimited_char_unit(
                        layout.is_utf8,
                        layout.utf16_var,
                        layout.is_utf16_be,
                        layout.unit_bytes,
                        bytes,
                    )?;
                }
            } else {
                // Tier 3: General per-character-unit loop for multi-byte (`UTF-16`/`UTF-32`),
                // EBCDIC, unaligned readers, or delimiters outside stop-table coverage.
                while !self.reader.is_eof() {
                    // Check local and in-scope delimiters before consuming the next character unit.
                    if self.is_at_any_compiled_delimiter(
                        compiled_sep.as_deref(),
                        compiled_term.as_deref(),
                    ) {
                        break;
                    }
                    // Flush remaining whole bytes and exit if fewer bits than `unit_bits` remain.
                    // Any trailing sub-byte bits (< 8) are left unread on the stream.
                    if self.reader.available_bits() < layout.unit_bits {
                        let tail_bytes = self.reader.available_bits() / 8;
                        for _ in 0..tail_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                        break;
                    }
                    // Advance by one complete character unit (preserving UTF-8 sequences and UTF-16 surrogates).
                    self.read_one_delimited_char_unit(
                        layout.is_utf8,
                        layout.utf16_var,
                        layout.is_utf16_be,
                        layout.unit_bytes,
                        bytes,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Trims optional raw-byte (`%#rXX;`) padding and decodes `bytes` into a Rust `String`.
    ///
    /// When `layout.pad_raw_byte` is `Some(rb)`:
    /// - Validates that `rb` is legal for the active encoding (`check_raw_byte_pad_encoding`).
    /// - If `*already_trimmed` is `false`, strips leading and/or trailing occurrences of `rb`
    ///   according to `layout.trim_leading` and `layout.trim_trailing`, and marks
    ///   `*already_trimmed = true`.
    /// - If a non-empty numeric field consists solely of `rb` bytes and `rb` decodes to `"0"`,
    ///   retains a single `rb` byte so zero-padded zero values do not become empty.
    ///
    /// For non-`HexBinary` `UTF-8` payloads, attempts a zero-copy `String::from_utf8`
    /// conversion (moving ownership out of `bytes` via `core::mem::take`). Otherwise checks
    /// `has_malformed_input` when `encodingErrorPolicy` is `'error'` and decodes via
    /// `decode_text_bytes`.
    ///
    /// # Arguments
    /// - `simple_type`: Target DFDL simple type (controls numeric `"0"` preservation and `HexBinary` bypass).
    /// - `term`: Semantic term supplying `encodingErrorPolicy` and effective encoding.
    /// - `layout`: Precomputed `TextReadLayout` supplying `pad_raw_byte` and trim flags.
    /// - `bytes`: Mutable raw byte buffer; cleared on the UTF-8 zero-copy fast path.
    /// - `already_trimmed`: Updated to `true` when raw-byte pad trimming runs here.
    ///
    /// # Errors
    /// Returns a `DFDLError` if raw-byte padding violates encoding constraints or if input
    /// bytes are malformed under `encodingErrorPolicy="error"`.
    ///
    /// # Edge Cases & Invariants
    /// - **Zero-padded numeric zeros**: If a non-empty numeric field contains only raw pad
    ///   bytes (`rb`) and `rb` decodes to `"0"` in `eff_enc` (e.g., `0x30` in ASCII/UTF-8 or
    ///   `0xF0` in EBCDIC), trimming keeps `[rb]` so `"000"` evaluates to `"0"` instead of `""`.
    /// - **`xs:hexBinary` preservation**: `HexBinary` skips the `String::from_utf8`
    ///   ownership move so `bytes` remains intact for raw byte inspection by the caller,
    ///   while still honoring `encodingErrorPolicy="error"` if malformed input is checked.
    /// - **Double-trim guard**: When `*already_trimmed` is `true` (e.g., set by an escape
    ///   scheme reader), raw-byte trimming is skipped completely.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Padding & Trimming)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`encodingErrorPolicy`)
    fn trim_and_decode_text_bytes(
        &self,
        simple_type: dfdl_core::infoset::DfdlSimpleType,
        term: &SemanticTerm,
        layout: &TextReadLayout,
        bytes: &mut Vec<u8>,
        already_trimmed: &mut bool,
    ) -> DFDLResult<String> {
        let eff_enc = self.eff_encoding_ref_sir(term);
        if let Some(rb) = layout.pad_raw_byte {
            // Ensure raw-byte padding `%#rXX;` is valid for `eff_enc` (e.g. disallowed on multi-byte encodings
            // where a single byte cannot represent a standalone character unit).
            dfdl_kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
            // Only trim if an escape-scheme reader did not already perform pad stripping.
            if !*already_trimmed {
                // Record whether the untrimmed buffer was non-empty so an empty input (`""`)
                // is not mistaken for an all-zero-padded numeric field (`"000"`).
                let orig_non_empty = !bytes.is_empty();
                // Find first non-pad byte index when leading trim is enabled; if all bytes match `rb`, `start == bytes.len()`.
                let start = if layout.trim_leading {
                    bytes.iter().position(|&b| b != rb).unwrap_or(bytes.len())
                } else {
                    0
                };
                // Find exclusive end index after the last non-pad byte in `bytes[start..]`.
                let end = if layout.trim_trailing {
                    bytes
                        .get(start..)
                        .and_then(|s| {
                            s.iter()
                                .rposition(|&b| b != rb)
                                .map(|i| start.saturating_add(i).saturating_add(1))
                        })
                        .unwrap_or(start)
                } else {
                    bytes.len()
                };
                // Numeric fields padded entirely with `"0"` bytes must preserve one `"0"` rather than trimming to `""`.
                if simple_type.is_numeric()
                    && orig_non_empty
                    && dfdl_core::encoding::decode_text_bytes(&[rb], eff_enc)
                        .is_ok_and(|d| d == "0")
                    && start >= end
                {
                    *bytes = alloc::vec![rb];
                } else {
                    *bytes = bytes.get(start..end).unwrap_or(&[]).to_vec();
                }
                // Mark trimmed so downstream scalar parsing does not strip decoded characters again.
                *already_trimmed = true;
            }
        }
        // Zero-copy UTF-8 fast path for non-HexBinary types; HexBinary preserves raw `bytes`
        // so downstream `parse_scalar` can format the untouched byte buffer.
        if simple_type != dfdl_core::infoset::DfdlSimpleType::HexBinary
            && *eff_enc == dfdl_core::encoding::EncodingKind::Utf8
        {
            // Move `bytes` into `String::from_utf8` without copying; note `bytes` becomes empty on this path.
            let owned = core::mem::take(bytes);
            return match alloc::string::String::from_utf8(owned) {
                Ok(s) => Ok(s),
                Err(e) => {
                    // Reject invalid UTF-8 under `encodingErrorPolicy="error"`, else replace with U+FFFD
                    // using the borrowed byte slice recovered from `FromUtf8Error::as_bytes`.
                    if term.framing.encoding_error_policy_error {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                                eff_enc
                            ),
                        ));
                    }
                    dfdl_core::encoding::decode_text_bytes(e.as_bytes(), eff_enc)
                }
            };
        }
        // Enforce strict malformed-input checking for non-UTF-8 encodings (and HexBinary) when requested.
        // Note: `UTF-8` non-HexBinary payloads already returned or errored via `String::from_utf8` above.
        let utf16_var = term.framing.utf16_width == dfdl_sir::common::Utf16Width::Variable;
        if term.framing.encoding_error_policy_error
            && dfdl_core::encoding::has_malformed_input_with_utf16_width(bytes, eff_enc, utf16_var)
        {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                    eff_enc
                ),
            ));
        }
        // Decode final trimmed bytes into a UTF-8 `String` using the resolved charset codec,
        // preserving lone UTF-16 surrogates via PUA under `utf16Width="fixed"` (`AUD-F10`).
        dfdl_core::encoding::decode_text_bytes_with_utf16_width(bytes, eff_enc, utf16_var)
    }
}
