//! Framing, delimiters, padding, escape schemes, and prefixed-length unparsing for DFDL 1.0.
//!
//! This module implements the wire-framing primitives used by `UnparserEngine` while serializing
//! elements, sequences, and choices:
//! - **Fill-byte resolution and sub-byte padding** (`fill_byte_value_sir`, `write_fill_padding`):
//!   validates `dfdl:fillByte` presence and encoding representability, then streams alignment and
//!   unused-region fill bits across MSBF and LSBF bit orders.
//! - **Delimiter decoding, evaluation, and emission** (`decode_unparse_delimiter_pieces`,
//!   `eval_delimiter_spec`, `write_delimiter_first_alt_with_mta`, `emit_term_delimiter`): resolves
//!   static and dynamic `initiator`/`terminator`/`separator` properties, selects the first
//!   whitespace-separated alternative for unparsing, applies Mandatory Text Alignment (MTA), and
//!   streams plain literals or `%NL;`/`%#rXX;` entity sequences.
//! - **Escape-scheme application** (`eval_escape_char_prop`, `apply_escape_scheme_with_delims`):
//!   evaluates dynamic escape characters and escapes data against active enclosing delimiters.
//! - **Prefixed-length framing** (`write_prefix_length`, `write_prefix_length_desc`,
//!   `resolve_prefix_raw_value_and_bounds`): solves fixed-point widths for
//!   `dfdl:prefixIncludesPrefixLength="yes"`, handles nested `prefixLengthType` descriptors, and
//!   emits text, packed/BCD, or binary integer length prefixes.
//!
//! # Architecture & Fast Paths
//! - Static delimiters without `%NL;` or `%#rXX;` are pre-decoded once during schema lowering into
//!   `CompiledStaticDelimiter::unparse_decoded_text`, allowing `emit_term_delimiter` to align and
//!   stream UTF-8/ASCII bytes without scanning or allocating.
//! - Standalone `%NL;` delimiters borrow static line-ending slices via `resolve_output_new_line_cow`
//!   when `dfdl:outputNewLine` is constant.
//! - Active delimiter stacks (`self.active_delimiters`) track enclosing `initiator`/`separator`/
//!   `terminator` tokens and `ignoreCase` flags so `apply_escape_scheme_with_delims` only escapes
//!   delimiters currently in scope.
//! - Prefixed lengths execute a two-phase pipeline: `resolve_prefix_raw_value_and_bounds` computes
//!   the self-inclusive integer value and enforces `minInclusive`/`maxInclusive`, then
//!   `emit_nested_prefix_length` and payload emitters serialize inner-to-outer wire headers.
//!
//! ```text
//! Delimiter Emission (emit_term_delimiter / write_delimiter_first_alt_with_mta):
//!   Static(sd_id) --[pre-decoded text]--> align_for_delimiter + write_delimiter_text_bytes
//!                 \-[%NL; / %#rXX;]-----> resolve_output_new_line_cow + decode pieces
//!   Dynamic       --[eval AST / raw]----> first_delimiter_alternative -> fast or entity path
//!
//! Prefixed Length Pipeline (write_prefix_length -> write_prefix_length_desc):
//!   val_len -> resolve_prefix_raw_value_and_bounds (fixed-point + min/maxInclusive)
//!           -> emit_nested_prefix_length (recursive inner header, if nested)
//!           -> MTA + bitOrder switch -> text / binary / packed / BCD payload -> restore bitOrder
//! ```
//!
//! # Key Invariants
//! - `%ES;` (empty string) alternatives emit zero bytes and never trigger Mandatory Text Alignment.
//! - `%#rXX;` raw-byte entities bypass character encoding and are emitted verbatim as 8-bit octets.
//! - Sub-byte encodings temporarily switch the bit writer to their required bit order (typically
//!   MSBF) and restore the prior bit order only when returning to a byte boundary or after success.
//!
//! # Error Handling & Suspensions
//! - **Schema Definition Errors (`DFDLErrorKind::SchemaDefinition`)**: missing or unmappable
//!   `dfdl:fillByte` when padding is emitted, invalid `dfdl:outputNewLine` values, non-single-char
//!   `escapeCharacter`/`escapeEscapeCharacter`, invalid nibble-packed widths, or non-integer
//!   prefix units under `dfdl:prefixIncludesPrefixLength="yes"`.
//! - **Unparse Errors (`DFDLErrorKind::Unparse`)**: `UnmappableCharacterException` under
//!   `dfdl:encodingErrorPolicy="error"`, `NotByteAligned` under manual alignment, prefix values
//!   exceeding field bit/byte/char width or `minInclusive`/`maxInclusive` facets, and
//!   non-convergent `prefixIncludesPrefixLength="yes"` fixed-point iterations.
//! - **Retryable Suspensions**: dynamic delimiter/escape XPath expressions that reference
//!   as-yet-unwritten infoset items propagate suspension errors unless `allow_defer` is enabled.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and character entities
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte order and bit order
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and `dfdl:fillByte`
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment (MTA)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters and `dfdl:outputNewLine`
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed lengths (`dfdl:prefixLengthType`)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::bitstream::BitWriter;
use crate::io::traits::{ByteOrder, ByteSink};
use crate::schema::semantic::{DelimiterKind, ExprOrigin, SemanticSchema, SemanticTerm};
use super::{value_into_string, UnparserEngine};

/// Resolves and validates `dfdl:fillByte` for unit tests operating without a lowered `SemanticSchema`.
///
/// Validates both presence (`fill_byte_defined`) and character-set representability when
/// `fill_byte_raw` is a character literal or non-raw DFDL entity under a static encoding. Raw-byte
/// entities (`%#rXX;`) bypass encoding representability checks per DFDL 1.0.
///
/// # Arguments
/// - `fill_byte_defined`: Whether `dfdl:fillByte` is defined in scope.
/// - `fill_byte`: Pre-resolved fill byte octet.
/// - `fill_byte_raw`: Optional raw DFDL property string used to check character representability.
/// - `has_dynamic_encoding`: Whether `dfdl:encoding` is a runtime expression (skips static check).
/// - `encoding`: Target `EncodingKind` used for representability validation.
///
/// # Returns
/// `Ok(u64::from(fill_byte))` when defined and valid.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `dfdl:fillByte` is undefined or if a non-raw
/// character in `fill_byte_raw` cannot be encoded in `encoding`.
///
/// # Edge Cases
/// - Dynamic `dfdl:encoding` defers representability checking until runtime text emission.
/// - Single `%#rXX;` raw-byte entities (having exactly one `';'`) bypass charset checks.
///
/// # Normative References
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — `dfdl:fillByte`
#[cfg(test)]
pub(crate) fn fill_byte_value_core(
    fill_byte_defined: bool,
    fill_byte: u8,
    fill_byte_raw: Option<&str>,
    has_dynamic_encoding: bool,
    encoding: &crate::encoding::EncodingKind,
) -> DFDLResult<u64> {
    if fill_byte_defined {
        // When a raw literal is available under a static encoding, ensure non-raw-byte entities
        // can actually be represented in the target character set.
        if let Some(raw) = fill_byte_raw {
            // `%#rXX;` specifies a single encoding-independent byte and requires no charset check.
            let is_raw =
                raw.starts_with("%#r") && raw.ends_with(';') && raw.matches(';').count() == 1;
            if !is_raw && !has_dynamic_encoding {
                // Decode character entities (e.g., `%SP;`, `%#x20;`) before checking representability.
                let decoded =
                    crate::expr::properties::entities::decode_dfdl_character_entities(raw);
                // Any unrepresentable character in `decoded` is a Schema Definition Error.
                if let Some(unmapped) = crate::encoding::find_unmappable_char(&decoded, encoding) {
                    let msg = alloc::format!(
                        "Schema Definition Error: fillByte character '{}' is not representable in encoding '{}'",
                        unmapped,
                        encoding.as_str()
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }
        // Promote resolved octet to `u64` for `BitWriter::write_bits` compatibility.
        Ok(u64::from(fill_byte))
    } else {
        // Fill bytes are required lazily only when padding/alignment bits are actually emitted.
        Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Property fillByte is not defined.",
        ))
    }
}

/// Validates presence and encoding representability of `dfdl:fillByte` on a `SemanticTerm`.
///
/// Called lazily when alignment, mandatory text alignment, or padding bytes must actually be
/// emitted during unparsing; schemas without padding never trigger this check even if `fillByte`
/// is undefined or unmappable.
///
/// # Arguments
/// - `schema`: Compiled `SemanticSchema` containing the encoding table referenced by `term`.
/// - `term`: `SemanticTerm` whose `framing.fill_byte*` metadata is inspected.
///
/// # Returns
/// The resolved `dfdl:fillByte` octet promoted to `u64` for `BitWriter::write_bits`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `fill_byte_defined` is `false` or if schema
/// lowering recorded an unmappable `fill_byte_unmappable` character for `term`'s encoding.
///
/// # Implementation Notes
/// Semantic lowering precomputes `fill_byte_defined`, `fill_byte`, and `fill_byte_unmappable` on
/// `FramingProps`, so runtime padding avoids re-decoding DFDL entities or scanning the string.
///
/// # Normative References
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — `dfdl:fillByte`
#[inline]
pub(crate) fn fill_byte_value_sir(
    schema: &SemanticSchema,
    term: &SemanticTerm,
) -> DFDLResult<u64> {
    let f = &term.framing;
    // Reject missing `dfdl:fillByte` at the point padding is required.
    if !f.fill_byte_defined {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Property fillByte is not defined.",
        ));
    }
    // Surface precomputed charset-unmappability detected during semantic lowering.
    if let Some(unmapped) = f.fill_byte_unmappable {
        let msg = alloc::format!(
            "Schema Definition Error: fillByte character '{}' is not representable in encoding '{}'",
            unmapped,
            schema.encoding(f.encoding_id).as_str()
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    // Return the pre-resolved byte promoted to `u64` for `BitWriter`.
    Ok(u64::from(f.fill_byte))
}

/// Test-only `dfdl:fillByte` resolver for hand-built `ResolvedProperties` unit tests.
///
/// Delegates directly to `fill_byte_value_core` using the properties stored on `props`.
///
/// # Arguments
/// - `props`: Resolved property bag from the pre-SIR schema IR.
///
/// # Returns
/// The fill byte value as a `u64`, or a `SchemaDefinition` error if missing/unmappable.
///
/// # Errors
/// Propagates `SchemaDefinition` errors from `fill_byte_value_core` when `fillByte` is missing
/// or unmappable in `props.encoding`.
#[cfg(test)]
pub(crate) fn fill_byte_value(props: &crate::schema::ir::ResolvedProperties) -> DFDLResult<u64> {
    fill_byte_value_core(
        props.fill_byte_defined,
        props.fill_byte,
        props.fill_byte_raw(),
        props.encoding_prop.is_expression(),
        &props.encoding,
    )
}

/// Extracts the low `count` bits of `fill_byte` for sub-byte alignment and unused fill regions.
///
/// Matches Apache Daffodil `DataOutputStreamImplMixin::skip` across both MSBF and LSBF bit orders:
/// for `count` in `0..8`, masks out bits above `count` without shifting.
///
/// # Arguments
/// - `fill_byte`: 8-bit `dfdl:fillByte` value.
/// - `count`: Number of fill bits to extract (caller supplies `1..8`).
///
/// # Returns
/// An 8-bit integer whose low `count` bits match `fill_byte` and upper bits are zeroed.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and fill bits
#[inline]
fn fill_low_bits(fill_byte: u8, count: usize) -> u8 {
    // Compute `(1 << count) - 1` safely in `u16` so `count == 8` never overflows `u8`.
    let mask = ((1u16 << count).saturating_sub(1)) as u8;
    fill_byte & mask
}

/// Writes `pad_bits` bits of `fillByte` padding to `writer`, aligning to byte boundaries first.
///
/// Splits the emission into three phases:
/// 1. Leading sub-byte head bits (if `writer.position().0 % 8 != 0`) to reach a byte boundary.
/// 2. Full bytes streamed in 64-byte stack chunks via `BitWriter::write_bytes`.
/// 3. Trailing sub-byte tail bits (`remaining % 8`) when `pad_bits` ends off a byte boundary.
///
/// ```text
/// |<-- head (0..7 bits) -->|<--- full_bytes (64B chunks) --->|<-- rem_bits (0..7 bits) -->|
///   fill_low_bits(fill)      [fill_byte; 64]                    fill_low_bits(fill)
/// ```
///
/// # Arguments
/// - `writer`: Target bitstream writer positioned at the start of the padding/alignment region.
/// - `fill`: `dfdl:fillByte` value (only the low 8 bits `fill & 0xFF` are used).
/// - `pad_bits`: Number of padding bits to emit (`0` is a no-op).
///
/// # Returns
/// `Ok(())` once all `pad_bits` bits are written.
///
/// # Errors
/// Propagates any `ByteSink` I/O or bitstream write error from `writer`.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment fill
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — `dfdl:fillByte`
pub(crate) fn write_fill_padding<BS: ByteSink + ?Sized>(
    writer: &mut BitWriter<BS>,
    fill: u64,
    pad_bits: usize,
) -> DFDLResult<()> {
    // Fast return when no padding bits are needed.
    if pad_bits == 0 {
        return Ok(());
    }
    let fill_byte = (fill & 0xFF) as u8;
    let mut remaining = pad_bits;

    // Phase 1: If currently mid-byte, emit just enough bits to reach the next byte boundary
    // (or satisfy `pad_bits` if fewer bits remain).
    let byte_bit_off = writer.position().0 % 8;
    if byte_bit_off != 0 {
        let head = remaining.min(8usize.saturating_sub(byte_bit_off));
        // Mask the low `head` bits of `fill_byte` to match Daffodil's sub-byte skip semantics.
        let val = fill_low_bits(fill_byte, head);
        writer.write_bits(u64::from(val), head)?;
        remaining = remaining.saturating_sub(head);
    }

    // Phase 2: Stream whole bytes in 64-byte stack-allocated chunks to avoid heap allocation.
    let mut full_bytes = remaining / 8;
    if full_bytes > 0 {
        let buf = [fill_byte; 64];
        while full_bytes > 0 {
            let chunk = full_bytes.min(buf.len());
            // Use `.get(..chunk)` for panic-free slicing before writing whole octets.
            if let Some(slice) = buf.get(..chunk) {
                writer.write_bytes(slice)?;
            }
            full_bytes = full_bytes.saturating_sub(chunk);
        }
    }

    // Phase 3: Emit any leftover sub-byte tail bits (`0..8`) at the end of the padding span.
    let rem_bits = remaining % 8;
    if rem_bits > 0 {
        // Mask the low `rem_bits` bits of `fill_byte` for the trailing partial byte.
        let val = fill_low_bits(fill_byte, rem_bits);
        writer.write_bits(u64::from(val), rem_bits)?;
    }
    Ok(())
}

/// Decoded segment of an unparsed DFDL string literal (encoded text or raw byte).
///
/// Separates character data that must be encoded using the term's effective `dfdl:encoding`
/// from `%#rXX;` raw-byte entities that emit an exact byte independent of character encoding.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Raw byte entities (`%#rXX;`)
pub(crate) enum UnparseDelimPiece {
    /// Decoded Unicode text run to be encoded in the term's effective character encoding.
    Text(String),
    /// Single raw byte from a `%#rXX;` entity emitted directly regardless of character encoding.
    RawByte(u8),
}

/// Decodes DFDL character and raw-byte (`%#rXX;`) entities in a delimiter string for unparsing.
///
/// Scans `val` with `parse_delim_alt_tokens`, coalescing contiguous text segments into
/// `UnparseDelimPiece::Text` and splitting out `%#rXX;` tokens into `UnparseDelimPiece::RawByte`.
/// Follows DFDL unparse entity semantics:
/// - `%NL;` expands to `output_new_line`.
/// - `%ES;` and `%WSP*;` expand to the empty string (0 characters).
/// - `%WSP;` and `%WSP+;` expand to a single ASCII space (`' '`).
/// - `%%` and `%,` unescape to `'%'` and `','`.
/// - Unknown named/numeric entities are preserved verbatim (`%name;`) when `decode_char` returns `None`.
///
/// # Entity Mapping Summary
/// - `%NL;` -> `output_new_line` (from `dfdl:outputNewLine`)
/// - `%ES;`, `%WSP*;` -> `""` (empty string; skips MTA when alone)
/// - `%WSP;`, `%WSP+;` -> `" "` (single space)
/// - `%%`, `%,` -> `"%"`, `","`
/// - `%#rXX;` -> `UnparseDelimPiece::RawByte(0xXX)` (bypasses charset encoding)
///
/// # Arguments
/// - `val`: Single delimiter alternative (already split from whitespace-separated list).
/// - `output_new_line`: Resolved `dfdl:outputNewLine` string substituted for `%NL;`.
///
/// # Returns
/// Ordered `Vec<UnparseDelimPiece>` representing the decoded delimiter segments.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Character and raw byte entities
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — Whitespace and newline entities
pub(crate) fn decode_unparse_delimiter_pieces(val: &str, output_new_line: &str) -> Vec<UnparseDelimPiece> {
    use crate::expr::properties::entity_parser::{RawEntityToken, parse_delim_alt_tokens};

    let mut pieces: Vec<UnparseDelimPiece> = Vec::new();
    // `text_buf` accumulates contiguous character data between `%#rXX;` raw-byte tokens.
    let mut text_buf = String::new();
    // Flush accumulated text before emitting a raw byte or returning the final piece list.
    let flush_text = |pieces: &mut Vec<UnparseDelimPiece>, buf: &mut String| {
        // Avoid pushing empty `Text("")` pieces when raw bytes appear back-to-back or at boundaries.
        if !buf.is_empty() {
            pieces.push(UnparseDelimPiece::Text(core::mem::take(buf)));
        }
    };

    for tok in parse_delim_alt_tokens(val) {
        match tok {
            // Plain literal segments pass straight into the character buffer.
            RawEntityToken::Plain(s) => text_buf.push_str(s),
            // Both `%%` and a trailing single `%` emit a literal `'%'`.
            RawEntityToken::EscapedPercent | RawEntityToken::DanglingPercent { .. } => {
                text_buf.push('%')
            }
            // `%,` unescapes to a literal comma inside delimiter alternatives.
            RawEntityToken::EscapedComma => text_buf.push(','),
            // `%NL;` expands to the term's resolved `dfdl:outputNewLine` sequence.
            RawEntityToken::Named("NL") => text_buf.push_str(output_new_line),
            // `%ES;` and `%WSP*;` unparse to zero characters per DFDL §6.3.2.
            RawEntityToken::Named("ES" | "WSP*") => {}
            // `%WSP;` and `%WSP+;` unparse to a single space character per DFDL §6.3.2.
            RawEntityToken::Named("WSP" | "WSP+") => text_buf.push(' '),
            RawEntityToken::RawByte { byte, .. } => {
                // Flush pending character text so ordering between text and raw bytes is exact.
                flush_text(&mut pieces, &mut text_buf);
                pieces.push(UnparseDelimPiece::RawByte(byte));
            }
            RawEntityToken::HexChar { raw_body, .. } | RawEntityToken::DecChar { raw_body, .. } => {
                // Decode hex (`%#x...;`) or decimal (`%#...;`) Unicode scalar values in unparse mode.
                if let Some(ch) = tok.decode_char(true) {
                    text_buf.push(ch);
                } else {
                    // Preserve unrecognized numeric character entity text verbatim.
                    text_buf.push('%');
                    text_buf.push_str(raw_body);
                    text_buf.push(';');
                }
            }
            RawEntityToken::Named(name) => {
                // Decode standard ASCII/XML named entities (`%SP;`, `%HT;`, `%CR;`, `%LF;`, `%NUL;`, etc.).
                if let Some(ch) = tok.decode_char(true) {
                    text_buf.push(ch);
                } else {
                    // Preserve unrecognized named entity text verbatim.
                    text_buf.push('%');
                    text_buf.push_str(name);
                    text_buf.push(';');
                }
            }
        }
    }

    flush_text(&mut pieces, &mut text_buf);
    pieces
}

/// Returns `true` when delimiter alternative `alt` contains an unescaped `%#rXX;` raw-byte entity.
///
/// Performs a quick substring guard on `"%#r"` before invoking `decode_unparse_delimiter_pieces`,
/// ensuring escaped sequences like `%%#r0A;` return `false`.
///
/// # Arguments
/// - `alt`: Single delimiter alternative string.
///
/// # Returns
/// `true` if at least one `UnparseDelimPiece::RawByte` token is present.
#[inline]
pub(super) fn delimiter_has_raw_byte_entity(alt: &str) -> bool {
    // Fast rejection when the `%#r` prefix cannot appear anywhere in `alt`.
    if !alt.contains("%#r") {
        return false;
    }
    // Parse entities properly so escaped `%%#rXX;` does not falsely report a raw byte.
    decode_unparse_delimiter_pieces(alt, "\n")
        .into_iter()
        .any(|p| matches!(p, UnparseDelimPiece::RawByte(_)))
}

/// Decodes DFDL character entities in a delimiter string into a flat `Cow<'a, str>` for unparsing.
///
/// Borrows `val` directly without allocation when no `'%'` character is present. Note that any
/// `RawByte(b)` piece is mapped via `char::from(b)` (Latin-1 code point); callers that must emit
/// raw bytes verbatim in non-Latin-1/multi-byte encodings should use `decode_unparse_delimiter_pieces`.
///
/// # Arguments
/// - `val`: Delimiter alternative string to decode.
/// - `output_new_line`: Resolved `dfdl:outputNewLine` string for `%NL;` expansion.
///
/// # Returns
/// `Cow::Borrowed(val)` if no `'%'` appears; otherwise a `Cow::Owned` decoded string.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals
pub fn decode_unparse_delimiter<'a>(val: &'a str, output_new_line: &str) -> Cow<'a, str> {
    // Zero-allocation fast path when no entity delimiter `'%'` occurs.
    if !val.contains('%') {
        return Cow::Borrowed(val);
    }
    // Pre-size output buffer to `val.len()` since entity decoding usually shrinks or preserves length.
    let mut out = String::with_capacity(val.len());
    // Flatten decoded pieces into a single `String`; raw bytes map 1:1 to U+0000..=U+00FF.
    for piece in decode_unparse_delimiter_pieces(val, output_new_line) {
        match piece {
            UnparseDelimPiece::Text(t) => out.push_str(&t),
            UnparseDelimPiece::RawByte(b) => out.push(char::from(b)),
        }
    }
    Cow::Owned(out)
}

impl<'a> UnparserEngine<'a> {
    /// Resolves a term's delimiter specification (`separator`, `initiator`, or `terminator`),
    /// evaluating precompiled or dynamically parsed DFDL expressions when required.
    ///
    /// Identifies which delimiter property `raw_delim` belongs to (using `prop_hint` when known or
    /// matching against `term`'s static/dynamic introspection metadata), evaluates any runtime
    /// expression AST, and validates DFDL character entities in evaluated expression results.
    ///
    /// # Arguments
    /// - `prop_hint`: Known property name (`"separator"`, `"initiator"`, `"terminator"`) or `""` to auto-detect.
    /// - `raw_delim`: Raw property literal or `{expr}` string from schema metadata.
    /// - `term`: `SemanticTerm` owning the delimiter property.
    ///
    /// # Returns
    /// A tuple `(evaluated_or_literal, prop_name)` where `prop_name` is `"separator"`, `"initiator"`,
    /// `"terminator"`, or `"delimiter"`.
    ///
    /// # Errors
    /// Returns `SchemaDefinition` or expression evaluation / suspension errors if parsing or
    /// evaluating a dynamic delimiter expression fails or yields invalid DFDL entities.
    ///
    /// # Implementation Notes
    /// - `prop_hint` is supplied by `emit_term_delimiter` and `push_term_active_delimiters` when the
    ///   originating property (`"initiator"`, `"separator"`, or `"terminator"`) is already known,
    ///   skipping `term_property_introspection` lookups on the hot path.
    /// - When `prop_hint` is `""` (e.g., `eval_first_delimiter_alt`), introspection metadata resolves
    ///   which property `raw_delim` belongs to before falling back to ad-hoc `PropertySyntax::parse`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression evaluation
    fn eval_delimiter_spec<'d>(
        &mut self,
        prop_hint: &str,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<(Cow<'d, str>, &'d str)> {
        // Helper matching `raw_delim` against a term's compiled static literal or dynamic expression string.
        let match_raw_or_dyn = |kind: DelimiterKind, dyn_raw: Option<&str>| -> bool {
            self.schema.static_delim_raw(kind) == Some(raw_delim) || dyn_raw == Some(raw_delim)
        };
        // Only query property introspection when the caller did not supply a property name hint.
        let pi = if prop_hint.is_empty() {
            self.schema.term_property_introspection(term.id)
        } else {
            None
        };

        let ep = self.schema.expr_plan(term.id);
        // Determine property name, whether it is dynamic, and any precompiled AST.
        // When `prop_hint` is empty, match `raw_delim` against separator, initiator, then terminator
        // in priority order so dynamic AST lookup uses the corresponding `ExprPlan` slot.
        let (matched_known, prop_name, is_dyn, ast_id) = match prop_hint {
            // Fast path when caller knows the delimiter property is `separator`.
            "separator" => (
                true,
                "separator",
                term.framing.separator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.separator_expr),
            ),
            // Fast path when caller knows the delimiter property is `initiator`.
            "initiator" => (
                true,
                "initiator",
                term.framing.initiator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.initiator_expr),
            ),
            // Fast path when caller knows the delimiter property is `terminator`.
            "terminator" => (
                true,
                "terminator",
                term.framing.terminator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.terminator_expr),
            ),
            // Auto-detect `separator` via static raw string or dynamic introspection raw text.
            _ if match_raw_or_dyn(
                term.framing.separator,
                pi.and_then(|p| p.separator_dyn_raw.as_deref()),
            ) =>
            {
                (
                    true,
                    "separator",
                    term.framing.separator == DelimiterKind::Dynamic,
                    ep.and_then(|p| p.separator_expr),
                )
            }
            // Auto-detect `initiator` via static raw string or dynamic introspection raw text.
            _ if match_raw_or_dyn(
                term.framing.initiator,
                pi.and_then(|p| p.initiator_dyn_raw.as_deref()),
            ) =>
            {
                (
                    true,
                    "initiator",
                    term.framing.initiator == DelimiterKind::Dynamic,
                    ep.and_then(|p| p.initiator_expr),
                )
            }
            // Auto-detect `terminator` via static raw string or dynamic introspection raw text.
            _ if match_raw_or_dyn(
                term.framing.terminator,
                pi.and_then(|p| p.terminator_dyn_raw.as_deref()),
            ) =>
            {
                (
                    true,
                    "terminator",
                    term.framing.terminator == DelimiterKind::Dynamic,
                    ep.and_then(|p| p.terminator_expr),
                )
            }
            // Unknown/unmatched delimiter literal or ad-hoc expression (e.g., `nilValue` or custom test input).
            _ => (false, "delimiter", false, None),
        };

        let (eval_str, was_expr): (Cow<'d, str>, bool) = if is_dyn {
            // Prefer precompiled AST from the schema expression plan; fall back to parsing `raw_delim`
            // on demand when an ad-hoc or uncompiled dynamic expression string is supplied.
            let ast = if let Some(a) = ast_id
                .and_then(|eid| self.schema.expr_entry(eid))
                .and_then(|e| e.ast.as_ref())
            {
                a
            } else {
                // Dynamic expression fallback when no compiled AST exists in `ExprPlan`.
                let inner = match crate::expr::PropertySyntax::parse(raw_delim) {
                    crate::expr::PropertySyntax::Expression(body) => body,
                    crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                        return Err(crate::expr::PropertySyntax::unterminated_error(u));
                    }
                    // Guard against mismatched dynamic metadata when `raw_delim` is actually a literal.
                    crate::expr::PropertySyntax::Literal(lit) => {
                        return Ok((Cow::Borrowed(lit), prop_name));
                    }
                };
                let parsed = crate::expr::parse_expr(inner)?;
                // Only materialize full current infoset path when the expression references `.` / `..`.
                let mut ctx = self.try_make_expr_context_opt(parsed.needs_full_current_path())?;
                let val = crate::expr::eval_expr(&parsed, &mut ctx)?;
                let s = value_into_string(val);
                // Runtime-evaluated delimiter strings must still satisfy DFDL entity syntax rules.
                crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    prop_name, &s,
                )?;
                return Ok((Cow::Owned(s), prop_name));
            };
            // Only allocate full path segments if the precompiled AST requires them.
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            (Cow::Owned(value_into_string(val)), true)
        } else if matched_known {
            // Static delimiter property known to be literal: return without reparsing `{...}`.
            (Cow::Borrowed(raw_delim), false)
        } else {
            // Unrecognized/ad-hoc raw delimiter string: inspect `PropertySyntax` in case it is an expression.
            match crate::expr::PropertySyntax::parse(raw_delim) {
                crate::expr::PropertySyntax::Expression(body) => {
                    let ast = crate::expr::parse_expr(body).map_err(|e| {
                        // Preserve explicit SDEs and retryable suspensions; wrap other parse errors as SDE.
                        if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() {
                            e
                        } else {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid delimiter expression '{}': {}",
                                    raw_delim, e
                                ),
                            )
                        }
                    })?;
                    // Ad-hoc delimiter expression: construct full expression context before evaluating.
                    let mut ctx = self.try_make_expr_context()?;
                    let val = crate::expr::eval_expr(&ast, &mut ctx)?;
                    (Cow::Owned(value_into_string(val)), true)
                }
                // Non-expression literal: return the unescaped literal directly.
                crate::expr::PropertySyntax::Literal(lit) => (Cow::Borrowed(lit), false),
                // Missing closing `}` in `{...}` expression syntax is a Schema Definition Error.
                crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                    return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
                }
            }
        };
        // Validate any DFDL entities produced dynamically by an expression.
        if was_expr {
            crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                prop_name,
                eval_str.as_ref(),
            )?;
        }
        Ok((eval_str, prop_name))
    }

    /// Evaluates a delimiter expression (unless `raw_delim` matches `term`'s literal-only `nilValue`)
    /// and selects its first whitespace-separated alternative for unparsing.
    ///
    /// # Implementation Notes
    /// Preserves `Cow::Borrowed` when the delimiter comes from a static literal so callers can run
    /// fast paths without allocating a temporary `String`.
    ///
    /// # Arguments
    /// - `raw_delim`: Raw DFDL delimiter or `nilValue` specification string.
    /// - `term`: `SemanticTerm` providing expression and nil-plan context.
    ///
    /// # Returns
    /// The first alternative token (still containing any DFDL `%...;` entities) as a `Cow<'d, str>`.
    ///
    /// # Errors
    /// Propagates any error from evaluating a dynamic delimiter expression via `eval_delimiter_spec`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Delimiter alternatives during unparsing
    pub(crate) fn eval_first_delimiter_alt<'d>(
        &mut self,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<Cow<'d, str>> {
        // Empty delimiter property yields empty slice immediately.
        if raw_delim.is_empty() {
            return Ok(Cow::Borrowed(""));
        }
        // `dfdl:nilValue` is literal-only (not a DFDL expression) — skip expression parsing if matched.
        if self
            .schema
            .term_nil_plan(term.id)
            .and_then(|n| n.nil_value.as_deref())
            == Some(raw_delim)
        {
            return Ok(Cow::Borrowed(
                crate::kernel::shared::delimiters::first_delimiter_alternative(raw_delim),
            ));
        }
        let (eval_str, _) = self.eval_delimiter_spec("", raw_delim, term)?;

        // If delimiter contains alternatives, choose the first alternative for unparsing (DFDL §12.3)
        match eval_str {
            // Borrow subslice directly when `eval_delimiter_spec` returned a static literal.
            Cow::Borrowed(borrowed_str) => Ok(Cow::Borrowed(
                crate::kernel::shared::delimiters::first_delimiter_alternative(borrowed_str),
            )),
            // Extract owned string when `eval_delimiter_spec` evaluated a dynamic expression.
            Cow::Owned(ref owned_str) => Ok(Cow::Owned(alloc::string::ToString::to_string(
                crate::kernel::shared::delimiters::first_delimiter_alternative(owned_str.as_str()),
            ))),
        }
    }

/// Returns `true` if `s` contains an unescaped `%NL;` entity, skipping `%%` literal percent pairs.
///
/// Used to avoid resolving `dfdl:outputNewLine` (which can be a runtime expression) when `%NL;`
/// does not actually appear in a delimiter alternative.
///
/// # Implementation Notes
/// Runs in `O(n)` single pass over `s.as_bytes()`, avoiding regex or full entity-parser allocation.
///
/// # Arguments
/// - `s`: Single delimiter alternative string to scan.
///
/// # Returns
/// `true` when an unescaped `%NL;` sequence is found anywhere in `s`.
fn contains_unescaped_nl_entity(s: &str) -> bool {
    // Scan raw UTF-8 bytes; `%` (0x25) cannot appear as a continuation byte in multi-byte UTF-8.
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            // Skip `%%` so `%%NL;` is recognized as literal `%NL;` text rather than a newline entity.
            if bytes.get(i.saturating_add(1)) == Some(&b'%') {
                i = i.saturating_add(2);
                continue;
            }
            // Match exact `%NL;` token starting at byte offset `i`.
            if s.get(i..).is_some_and(|rest| rest.starts_with("%NL;")) {
                return true;
            }
        }
        i = i.saturating_add(1);
    }
    false
}

    /// Resolves a delimiter property to its decoded first alternative string for unparsing.
    ///
    /// Evaluates any dynamic delimiter expression, selects the first whitespace-separated
    /// alternative, resolves `dfdl:outputNewLine` if `%NL;` appears unescaped, and decodes DFDL
    /// character entities (`%SP;`, `%HT;`, etc.).
    ///
    /// # Arguments
    /// - `raw_delim`: Raw DFDL delimiter property string or expression.
    /// - `term`: `SemanticTerm` providing encoding/newline and expression context.
    ///
    /// # Returns
    /// Decoded delimiter text (`Cow::Borrowed` when static and entity-free).
    ///
    /// # Errors
    /// Propagates dynamic delimiter or `outputNewLine` expression evaluation and validation errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Unparse first-alternative rule
    pub(crate) fn resolve_delimiter_string<'d>(
        &mut self,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<Cow<'d, str>> {
        let first_alt = self.eval_first_delimiter_alt(raw_delim, term)?;
        match first_alt {
            Cow::Borrowed(s) => {
                // Only resolve `dfdl:outputNewLine` when `%NL;` actually appears unescaped.
                if Self::contains_unescaped_nl_entity(s) {
                    let nl_replacement = self.resolve_output_new_line(term)?;
                    Ok(Cow::Owned(decode_unparse_delimiter(s, &nl_replacement).into_owned()))
                } else if s.contains('%') {
                    // Any other `%` entity (e.g. `%SP;`, `%HT;`, `%%`) decodes without needing `outputNewLine`.
                    Ok(Cow::Owned(decode_unparse_delimiter(s, "\n").into_owned()))
                } else {
                    // Pure literal without `%`: zero-copy borrow.
                    Ok(Cow::Borrowed(s))
                }
            }
            Cow::Owned(ref s) => {
                // Same `%NL;` / entity / plain-literal dispatch for dynamically evaluated delimiters.
                if Self::contains_unescaped_nl_entity(s) {
                    let nl_replacement = self.resolve_output_new_line(term)?;
                    Ok(Cow::Owned(decode_unparse_delimiter(s.as_str(), &nl_replacement).into_owned()))
                } else if s.contains('%') {
                    Ok(Cow::Owned(decode_unparse_delimiter(s.as_str(), "\n").into_owned()))
                } else {
                    Ok(Cow::Owned(s.clone()))
                }
            }
        }
    }

    /// Borrows a static UTF-8 representation for standard `dfdl:outputNewLine` values without
    /// heap allocation, falling back to `Self::resolve_output_new_line` for dynamic expressions.
    ///
    /// Defaults to `"\n"` (`%LF;`) when `dfdl:outputNewLine` is unspecified on `term`.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` whose `outputNewLine` property or dynamic AST is consulted.
    ///
    /// # Returns
    /// `Cow::Borrowed` static line-ending slice for standard literals (`%LF;`, `%CR;%LF;`, `%CR;`,
    /// `%NEL;`, `%LS;`), or `Cow::Owned` when dynamically evaluated.
    ///
    /// # Errors
    /// Propagates errors from `Self::resolve_output_new_line` on dynamic or non-standard values.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — `dfdl:outputNewLine`
    pub(crate) fn resolve_output_new_line_cow(
        &mut self,
        term: &SemanticTerm,
    ) -> DFDLResult<Cow<'static, str>> {
        // Dynamic `outputNewLine` expressions must be evaluated per-term at runtime.
        if self
            .schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("outputNewLine"))
            .is_some()
        {
            return self.resolve_output_new_line(term).map(Cow::Owned);
        }
        // Fast path for the five DFDL-permitted static `outputNewLine` values (and default `%LF;`).
        match self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.output_new_line.as_deref())
        {
            // `%LF;` (and unspecified default) maps to Unix LF (U+000A).
            Some("%LF;" | "\n") | None => Ok(Cow::Borrowed("\n")),
            // `%CR;%LF;` maps to Windows/Internet CRLF.
            Some("%CR;%LF;" | "\r\n") => Ok(Cow::Borrowed("\r\n")),
            // `%CR;` maps to bare Carriage Return (U+000D).
            Some("%CR;" | "\r") => Ok(Cow::Borrowed("\r")),
            // `%NEL;` maps to EBCDIC/Unicode Next Line (U+0085).
            Some("%NEL;" | "\u{0085}") => Ok(Cow::Borrowed("\u{0085}")),
            // `%LS;` maps to Unicode Line Separator (U+2028).
            Some("%LS;" | "\u{2028}") => Ok(Cow::Borrowed("\u{2028}")),
            // Delegate non-canonical or invalid static literals to `resolve_output_new_line` for SDE reporting.
            Some(_) => self.resolve_output_new_line(term).map(Cow::Owned),
        }
    }

    /// Resolves and validates the target newline string from `dfdl:outputNewLine`.
    ///
    /// Evaluates a dynamic `outputNewLine` expression when present, decodes DFDL character entities,
    /// rejects disallowed entities (`%NL;`, `%ES;`, `%#rXX;`), and enforces that the decoded string
    /// is one of `\r`, `\n`, `\r\n`, U+0085 (`%NEL;`), or U+2028 (`%LS;`).
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` owning the `outputNewLine` property.
    ///
    /// # Returns
    /// The validated line-ending string (defaults to `"\n"` if unspecified).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` when `outputNewLine` contains disallowed entities or
    /// decodes to an invalid newline sequence, or propagates expression evaluation errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — `dfdl:outputNewLine`
    pub(crate) fn resolve_output_new_line(&mut self, term: &SemanticTerm) -> DFDLResult<String> {
        let eval_str: Cow<'_, str> = if let Some(ast) = self
            .schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("outputNewLine"))
        {
            // Dynamic `outputNewLine` expression: evaluate against the current infoset context.
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            Cow::Owned(value_into_string(val))
        } else if let Some(raw) = self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.output_new_line.as_deref())
        {
            // Static `dfdl:outputNewLine` literal from extended framing metadata.
            Cow::Borrowed(raw)
        } else {
            // DFDL §12.2 default when `outputNewLine` is unspecified: LF (`\n`).
            return Ok(String::from("\n"));
        };

        let decoded = crate::expr::properties::decode_dfdl_character_entities(eval_str.as_ref());
        // DFDL forbids recursive `%NL;`, empty `%ES;`, and raw-byte `%#rXX;` entities in `outputNewLine`.
        let has_disallowed =
            eval_str.contains("%NL;") || eval_str.contains("%ES;") || eval_str.contains("%#r");
        // Verify the decoded string matches one of the 5 spec-allowed line-ending sequences.
        if !has_disallowed
            && matches!(decoded.as_str(), "\r" | "\n" | "\r\n" | "\u{0085}" | "\u{2028}")
        {
            Ok(decoded)
        } else {
            // Report invalid runtime or static `outputNewLine` values as a Schema Definition Error.
            Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Runtime Schema Definition Error: Invalid value '{}' for property 'outputNewLine'. Must be %CR;, %LF;, %CR;%LF;, %NEL;, or %LS;.",
                    eval_str
                ),
            ))
        }
    }

    /// Encodes a single delimiter text segment into bytes using `term`'s effective encoding.
    ///
    /// Enforces `dfdl:encodingErrorPolicy="error"` by checking `find_unmappable_char` before
    /// encoding, and avoids encoder dispatch for UTF-8 or pure-ASCII on ASCII-superset encodings.
    ///
    /// # Arguments
    /// - `text`: Decoded Unicode delimiter text segment.
    /// - `term`: `SemanticTerm` providing effective encoding and `encodingErrorPolicy`.
    ///
    /// # Returns
    /// Encoded byte vector ready to emit or append.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` (`UnmappableCharacterException`) when
    /// `encoding_error_policy_error` is `true` and `text` contains a character unrepresentable in
    /// `term`'s effective encoding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) — `dfdl:encodingErrorPolicy`
    fn encode_delimiter_text_bytes(
        &self,
        text: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        let eff_encoding = self.eff_encoding_ref(term);
        // Check representability of the delimiter/digit string before encoding under strict policy.
        if term.framing.encoding_error_policy_error {
            if let Some(ch) = crate::encoding::find_unmappable_char(text, eff_encoding) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_encoding
                    ),
                ));
            }
        }
        // UTF-8 and ASCII-only text on ASCII-superset encodings map 1:1 to `text.as_bytes()`.
        if eff_encoding.is_utf8() || (text.is_ascii() && eff_encoding.is_ascii_superset()) {
            Ok(text.as_bytes().to_vec())
        } else {
            // Non-ASCII or non-ASCII-superset (e.g., UTF-16, EBCDIC, ISO-8859-1) uses the full encoder.
            Ok(crate::encoding::encode_text_string(text, eff_encoding))
        }
    }

    /// Writes `text` directly to `self.writer`, bypassing heap allocation for byte-aligned UTF-8
    /// or ASCII-compatible text and delegating sub-byte encodings to `write_sub_byte_text`.
    ///
    /// # Arguments
    /// - `text`: Decoded delimiter text segment to write.
    /// - `term`: `SemanticTerm` providing encoding and `encodingErrorPolicy`.
    /// - `eff_char_bits`: `Some(bits)` for sub-byte fixed-width encodings (e.g., 7-bit ASCII), or
    ///   `None` for byte-aligned encodings.
    ///
    /// # Returns
    /// `Ok(())` once the encoded text is written to `self.writer`.
    ///
    /// # Errors
    /// Returns unparse errors on unmappable characters (when `encodingErrorPolicy="error"`) or I/O
    /// errors from `self.writer`.
    fn write_delimiter_text_bytes(
        &mut self,
        text: &str,
        term: &SemanticTerm,
        eff_char_bits: Option<usize>,
    ) -> DFDLResult<()> {
        // Sub-byte character sets (e.g. 5/6/7-bit encodings) must emit bit-by-bit via `write_sub_byte_text`.
        if let Some(cb) = eff_char_bits {
            let eff_encoding = self.eff_encoding(term);
            return self.write_sub_byte_text(
                text,
                &eff_encoding,
                cb,
                term.framing.encoding_error_policy_error,
            );
        }
        let eff_encoding = self.eff_encoding_ref(term);
        // Zero-allocation direct write for UTF-8 or ASCII text in an ASCII-superset charset.
        if eff_encoding.is_utf8() || (text.is_ascii() && eff_encoding.is_ascii_superset()) {
            // When `encodingErrorPolicy="error"` is active, all ASCII/UTF-8 scalars are representable.
            return self.writer.write_bytes(text.as_bytes());
        }
        // Non-UTF-8 / non-ASCII text: encode (with `encodingErrorPolicy` check) then emit octets.
        let encoded = self.encode_delimiter_text_bytes(text, term)?;
        self.writer.write_bytes(&encoded)
    }

    /// Encodes a single DFDL string literal (preserving `%#rXX;` raw bytes verbatim) into wire bytes.
    ///
    /// Primarily used by nil-payload unparsing (`unparse_nil_payload`) when encoding the first
    /// `dfdl:nilValue` alternative into a standalone byte buffer.
    ///
    /// # Arguments
    /// - `first_alt`: Single delimiter/nil alternative containing DFDL character or raw-byte entities.
    /// - `term`: `SemanticTerm` supplying effective encoding, `outputNewLine`, and `encodingErrorPolicy`.
    ///
    /// # Returns
    /// Wire byte sequence combining verbatim raw bytes and character-encoded text runs.
    ///
    /// # Errors
    /// Propagates `outputNewLine` errors or `UnmappableCharacterException` unparse errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Raw byte entities
    pub(crate) fn encode_unparse_delimiter_bytes(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        // Resolve `outputNewLine` lazily only if `%NL;` appears unescaped in `first_alt`.
        let nl = if Self::contains_unescaped_nl_entity(first_alt) {
            self.resolve_output_new_line(term)?
        } else {
            String::from("\n")
        };
        let mut out = Vec::new();
        // Emit each decoded piece in sequence: verbatim octets for raw bytes, encoded bytes for text.
        for piece in decode_unparse_delimiter_pieces(first_alt, &nl) {
            match piece {
                UnparseDelimPiece::RawByte(b) => {
                    // Preserve raw byte octets without running them through character encoding.
                    let _ = crate::util::try_push(&mut out, b);
                }
                UnparseDelimPiece::Text(t) if !t.is_empty() => {
                    // Encode non-empty text runs in the term's effective charset (with error policy).
                    let enc_bytes = self.encode_delimiter_text_bytes(&t, term)?;
                    let _ = crate::util::try_extend_from_slice(&mut out, &enc_bytes);
                }
                UnparseDelimPiece::Text(_) => {}
            }
        }
        Ok(out)
    }

    /// Evaluates a delimiter specification and emits its first alternative without Mandatory Text Alignment.
    ///
    /// Empty specifications and empty first alternatives (e.g., `%ES;`) are no-ops.
    ///
    /// # Arguments
    /// - `raw_delim`: Raw DFDL delimiter specification or expression.
    /// - `term`: `SemanticTerm` providing expression, encoding, and newline context.
    ///
    /// # Returns
    /// `Ok(())` on success or when the delimiter resolves to empty.
    ///
    /// # Errors
    /// Propagates expression evaluation, entity validation, and writer errors.
    pub(crate) fn write_evaluated_delimiter(
        &mut self,
        raw_delim: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // Empty property string cannot produce any delimiter bytes.
        if raw_delim.is_empty() {
            return Ok(());
        }
        // Evaluate expression (if dynamic) and extract the first alternative per DFDL §12.3.
        let first_alt = self.eval_first_delimiter_alt(raw_delim, term)?.into_owned();
        // Skip emission if the first delimiter alternative is `%ES;` / empty.
        if first_alt.is_empty() {
            return Ok(());
        }
        self.write_delimiter_first_alt(&first_alt, term)
    }

    /// Encodes and writes a single already-resolved delimiter alternative without applying MTA.
    ///
    /// Used for delimiters/nil literals where Mandatory Text Alignment has already been applied by
    /// the caller or is intentionally omitted.
    ///
    /// # Arguments
    /// - `first_alt`: First whitespace-separated delimiter alternative (entity-encoded).
    /// - `term`: `SemanticTerm` providing encoding and `outputNewLine` context.
    ///
    /// # Returns
    /// `Ok(())` once written (or immediately if `first_alt` decodes to empty).
    ///
    /// # Errors
    /// Propagates encoding, `outputNewLine`, and writer errors.
    pub(super) fn write_delimiter_first_alt(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // Delegate with `apply_mta = false` so callers control alignment timing explicitly.
        self.write_delimiter_first_alt_with_mta(first_alt, term, false)
    }

    /// Single-pass delimiter encoder with optional Mandatory Text Alignment (`apply_mta`).
    ///
    /// Preserves DFDL `%ES;` and `%WSP*;` semantics: an empty decoded result emits zero bits and
    /// never triggers `align_for_delimiter` or `ensure_bit_order`. Provides zero-allocation fast
    /// paths for plain literals (no `'%'`) and standalone `"%NL;"`, handles mixed `%#rXX;` raw
    /// bytes by writing 8-bit octets directly, and falls back to full entity decoding otherwise.
    ///
    /// # Arguments
    /// - `first_alt`: First whitespace-separated delimiter alternative.
    /// - `term`: `SemanticTerm` owning the delimiter and alignment/bit-order properties.
    /// - `apply_mta`: When `true`, runs `align_for_delimiter` and `ensure_bit_order` before writing
    ///   any non-empty delimiter bytes.
    ///
    /// # Returns
    /// `Ok(())` when written or skipped due to empty decoded output.
    ///
    /// # Errors
    /// Propagates alignment (`NotByteAligned`), `outputNewLine`, character encoding, or I/O errors.
    ///
    /// # Edge Cases
    /// - Empty `first_alt` or `%ES;` / `%WSP*;` returns immediately without calling `align_for_delimiter`
    ///   or `ensure_bit_order`, preventing spurious alignment fill bytes on absent delimiters.
    /// - `%#rXX;` raw-byte entities bypass character encoding and `encodingErrorPolicy` checks and write
    ///   8 raw bits directly via `BitWriter::write_bits`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Raw byte entities (`%#rXX;`)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    pub(super) fn write_delimiter_first_alt_with_mta(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
        apply_mta: bool,
    ) -> DFDLResult<()> {
        if first_alt.is_empty() {
            return Ok(());
        }
        // Cache whether the term's charset is sub-byte (e.g. 5/6/7-bit) vs byte-aligned.
        let eff_char_bits = self.eff_encoding_char_bits(term);

        // Zero-allocation fast path for plain literals (e.g. `,`) without `%` entities.
        if !first_alt.contains('%') {
            if apply_mta {
                // Align to mandatory text boundary and switch to term bit order before emitting bytes.
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            return self.write_delimiter_text_bytes(first_alt, term, eff_char_bits);
        }
        // Fast path for standalone `%NL;` using `resolve_output_new_line_cow`.
        if first_alt == "%NL;" {
            let nl = self.resolve_output_new_line_cow(term)?;
            // Never trigger MTA or bit-order change if `nl` resolved to empty.
            if nl.is_empty() {
                return Ok(());
            }
            if apply_mta {
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            return self.write_delimiter_text_bytes(nl.as_ref(), term, eff_char_bits);
        }

        // Mixed text + `%#rXX;` raw-byte path: emit raw bytes verbatim without charset encoding.
        if delimiter_has_raw_byte_entity(first_alt) {
            // Lazily resolve `outputNewLine` only if `%NL;` also appears alongside `%#rXX;`.
            let nl: Cow<'static, str> = if Self::contains_unescaped_nl_entity(first_alt) {
                self.resolve_output_new_line_cow(term)?
            } else {
                Cow::Borrowed("\n")
            };
            let pieces = decode_unparse_delimiter_pieces(first_alt, nl.as_ref());
            // Do not apply MTA if all pieces vanished (e.g. `%ES;` / `%WSP*;`).
            if pieces.is_empty() {
                return Ok(());
            }
            if apply_mta {
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            for piece in pieces {
                match piece {
                    UnparseDelimPiece::RawByte(b) => {
                        // DFDL §6.3.1.3: %#rXX; emits raw byte XX independent of encoding.
                        self.writer.write_bits(u64::from(b), 8)?;
                    }
                    UnparseDelimPiece::Text(t) if !t.is_empty() => {
                        // Encode adjacent text segments in the term's effective charset.
                        self.write_delimiter_text_bytes(&t, term, eff_char_bits)?;
                    }
                    UnparseDelimPiece::Text(_) => {}
                }
            }
            return Ok(());
        }

        // General entity-decoding path (no raw bytes): decode to Unicode, skip MTA if empty.
        let nl: Cow<'static, str> = if Self::contains_unescaped_nl_entity(first_alt) {
            self.resolve_output_new_line_cow(term)?
        } else {
            Cow::Borrowed("\n")
        };
        let decoded = decode_unparse_delimiter(first_alt, nl.as_ref());
        // `%ES;` and `%WSP*;` decode to `""`: emit nothing and avoid shifting alignment/bit order.
        if decoded.is_empty() {
            return Ok(());
        }
        if apply_mta {
            self.align_for_delimiter(term)?;
            self.ensure_bit_order(term.framing.bit_order)?;
        }
        self.write_delimiter_text_bytes(decoded.as_ref(), term, eff_char_bits)
    }

    /// Emits `term`'s `initiator`, `terminator`, or `separator` delimiter using precompiled static
    /// metadata when constant or runtime AST evaluation when dynamic.
    ///
    /// Applies Mandatory Text Alignment (`align_for_delimiter`) and `ensure_bit_order` whenever a
    /// non-empty delimiter is actually written.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` owning the delimiter.
    /// - `prop_name`: Static property name (`"initiator"`, `"terminator"`, or `"separator"`).
    /// - `kind`: Precompiled `DelimiterKind` (`None`, `Static(id)`, or `Dynamic`).
    ///
    /// # Returns
    /// `Ok(())` when the delimiter is `None`, empty, or successfully written.
    ///
    /// # Errors
    /// Propagates expression evaluation, entity validation, alignment, encoding, or I/O errors.
    ///
    /// # Implementation Notes
    /// - `DelimiterKind::Static`: consults `CompiledStaticDelimiter::unparse_decoded_text` first to
    ///   skip entity decoding and `%NL;` scanning at runtime.
    /// - `DelimiterKind::Dynamic`: prefers the precompiled `ExprOrigin::DynamicProperty(prop_name)` AST
    ///   from `Schema` before falling back to `term_property_introspection` raw text.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
    pub(crate) fn emit_term_delimiter(
        &mut self,
        term: &SemanticTerm,
        prop_name: &'static str,
        kind: DelimiterKind,
    ) -> DFDLResult<()> {
        match kind {
            // No delimiter configured on this term.
            DelimiterKind::None => Ok(()),
            DelimiterKind::Static(sd_id) => {
                // Look up the precompiled static delimiter entry; absent IDs are treated as empty.
                let Some(sd) = self.schema.static_delim(sd_id) else {
                    return Ok(());
                };
                // Fast path: static delimiter without `%NL;` or `%#rXX;` was pre-decoded at compile time.
                if let Some(decoded) = sd.unparse_decoded_text.as_deref() {
                    // Empty decoded delimiter (`%ES;` or whitespace-only) emits nothing and skips MTA.
                    if decoded.is_empty() {
                        return Ok(());
                    }
                    self.align_for_delimiter(term)?;
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let eff_char_bits = self.eff_encoding_char_bits(term);
                    return self.write_delimiter_text_bytes(decoded, term, eff_char_bits);
                }
                // Static delimiter contains `%NL;` or `%#rXX;`: decode at runtime with MTA enabled.
                self.write_delimiter_first_alt_with_mta(&sd.unparse_first_alt, term, true)
            }
            DelimiterKind::Dynamic => {
                let origin = ExprOrigin::DynamicProperty(prop_name);
                // Evaluate precompiled dynamic AST when available; otherwise fall back to `eval_delimiter_spec`.
                let evaluated = if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
                    let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                    let val = crate::expr::eval_expr(ast, &mut ctx)?;
                    let s = value_into_string(val);
                    // Validate DFDL entity syntax on the dynamically evaluated delimiter string.
                    crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                        prop_name, &s,
                    )?;
                    s
                } else {
                    // Fall back to raw dynamic property string from introspection if AST was not cached.
                    let pi = self.schema.term_property_introspection(term.id);
                    let raw = match prop_name {
                        "initiator" => pi.and_then(|p| p.initiator_dyn_raw.as_deref()),
                        "terminator" => pi.and_then(|p| p.terminator_dyn_raw.as_deref()),
                        "separator" => pi.and_then(|p| p.separator_dyn_raw.as_deref()),
                        _ => None,
                    };
                    let Some(raw_str) = raw.filter(|s| !s.is_empty()) else {
                        return Ok(());
                    };
                    let (s, _) = self.eval_delimiter_spec(prop_name, raw_str, term)?;
                    s.into_owned()
                };
                // Empty evaluated expression emits nothing and skips Mandatory Text Alignment.
                if evaluated.is_empty() {
                    return Ok(());
                }
                // DFDL §12.3: unparsing always emits only the first whitespace-separated alternative.
                let first_alt =
                    crate::kernel::shared::delimiters::first_delimiter_alternative(&evaluated);
                self.write_delimiter_first_alt_with_mta(first_alt, term, true)
            }
        }
    }

    /// Evaluates `kind` for `term` and pushes its non-empty delimiter alternatives onto
    /// `self.active_delimiters` for escape-scheme awareness during child unparsing.
    ///
    /// Filters out empty tokens and `%ES;`, preserving `term.framing.ignore_case` and tagging each
    /// entry with whether it came from a dynamic expression (`true`) or static literal (`false`).
    ///
    /// # Arguments
    /// - `prop_name`: Delimiter property name (`"separator"`, `"terminator"`, or `"initiator"`).
    /// - `kind`: Precompiled `DelimiterKind` for the property.
    /// - `term`: `SemanticTerm` introducing the delimiter into scope.
    /// - `allow_defer`: When `true`, retryable suspension errors on dynamic delimiter expressions are
    ///   silently ignored so unparsing can proceed (e.g., forward-referenced separator expressions).
    ///
    /// # Returns
    /// `Ok(())` after pushing active delimiter tokens (or deferring if `allow_defer` is set).
    ///
    /// # Errors
    /// Propagates non-deferrable expression evaluation or validation errors.
    ///
    /// # Implementation Notes
    /// Callers typically snapshot `self.active_delimiters.len()` before pushing a term's delimiters and
    /// truncate back to that length upon exiting the term scope. Dynamic delimiters with forward
    /// references can be deferred (`allow_defer = true`) when a retryable suspension is raised.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes and enclosing delimiters
    pub(crate) fn push_term_active_delimiters(
        &mut self,
        prop_name: &'static str,
        kind: DelimiterKind,
        term: &SemanticTerm,
        allow_defer: bool,
    ) -> DFDLResult<()> {
        match kind {
            DelimiterKind::None => Ok(()),
            DelimiterKind::Static(sd_id) => {
                let Some(sd) = self.schema.static_delim(sd_id) else {
                    return Ok(());
                };
                if !sd.raw.is_empty() {
                    // Split whitespace-separated alternatives so every alternative can trigger escaping.
                    let alts = crate::kernel::shared::delimiters::split_delimiter_alternatives(
                        &sd.raw,
                    );
                    let ic = term.framing.ignore_case;
                    for alt in alts {
                        // `%ES;` matches empty string and never needs escaping in element text.
                        if !alt.is_empty() && alt != "%ES;" {
                            // Tag static entries with `false` (non-dynamic).
                            self.active_delimiters.push((alt, ic, false));
                        }
                    }
                }
                Ok(())
            }
            DelimiterKind::Dynamic => {
                // Retrieve raw dynamic expression text from property introspection for fallback parsing.
                let pi = self.schema.term_property_introspection(term.id);
                let raw = match prop_name {
                    "separator" => pi.and_then(|p| p.separator_dyn_raw.as_deref()),
                    "terminator" => pi.and_then(|p| p.terminator_dyn_raw.as_deref()),
                    "initiator" => pi.and_then(|p| p.initiator_dyn_raw.as_deref()),
                    _ => None,
                };
                // Use `"{}"` placeholder when raw introspection is absent so `eval_delimiter_spec`
                // still locates and evaluates the compiled `expr_plan` AST.
                let raw_or_placeholder = raw.unwrap_or("{}");
                match self.extract_delimiter_tokens(prop_name, raw_or_placeholder, term) {
                    Ok(tokens) => {
                        // Tag dynamically evaluated alternatives with `true`.
                        self.active_delimiters
                            .extend(tokens.into_iter().map(|(tok, ic)| (tok, ic, true)));
                        Ok(())
                    }
                    // Allow callers (e.g. sequences with forward-referenced delimiters) to proceed
                    // when evaluation must suspend for an as-yet-unwritten infoset node.
                    Err(e) if allow_defer && e.is_suspension_retryable() => Ok(()),
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// Evaluates a delimiter property and returns non-empty alternatives paired with `ignore_case`.
    ///
    /// Splits whitespace-separated alternatives after evaluating any dynamic expression and excludes
    /// empty tokens and `%ES;`.
    ///
    /// # Arguments
    /// - `prop_name`: Delimiter property name (`"separator"`, `"terminator"`, `"initiator"`, or `""`).
    /// - `raw_delim`: Raw property string or expression.
    /// - `term`: `SemanticTerm` owning the delimiter property.
    ///
    /// # Returns
    /// `Vec<(String, bool)>` of `(delimiter_alternative, ignore_case)` pairs.
    ///
    /// # Errors
    /// Propagates errors from `eval_delimiter_spec`.
    pub(crate) fn extract_delimiter_tokens(
        &mut self,
        prop_name: &str,
        raw_delim: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<(String, bool)>> {
        if raw_delim.is_empty() {
            return Ok(Vec::new());
        }
        // Evaluate any dynamic delimiter expression before splitting alternatives.
        let (eval_str, _) = self.eval_delimiter_spec(prop_name, raw_delim, term)?;

        let alts = crate::kernel::shared::delimiters::split_delimiter_alternatives(eval_str.as_ref());
        let mut tokens = Vec::with_capacity(alts.len());
        // Retain every non-empty, non-`%ES;` alternative paired with the term's `ignoreCase` flag.
        for alt in alts {
            if !alt.is_empty() && alt != "%ES;" {
                tokens.push((alt, term.framing.ignore_case));
            }
        }
        Ok(tokens)
    }

    /// Evaluates, entity-validates, decodes, and checks character length for an escape character property.
    ///
    /// Used for dynamic `dfdl:escapeCharacter` and `dfdl:escapeEscapeCharacter` properties. Static
    /// literals are returned immediately without expression evaluation; dynamic expressions are
    /// evaluated (with escape-scheme in-scope namespaces when `current_term_id` is set), entity-
    /// validated, decoded, and checked to yield 1 character (or `<= 1` when `allow_empty` is `true`).
    ///
    /// # Arguments
    /// - `raw`: Raw DFDL property string or `{expr}`.
    /// - `precompiled_ast`: Optional precompiled `ExprAst` stored on the `CompiledEscapeScheme`.
    /// - `key`: Property name (`"escapeCharacter"` or `"escapeEscapeCharacter"`).
    /// - `allow_empty`: `true` for optional `escapeEscapeCharacter`, `false` for `escapeCharacter`.
    ///
    /// # Returns
    /// Decoded single-character string (or `""` when `allow_empty` is `true` and expression evaluates empty).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if the evaluated string has invalid DFDL entities or
    /// violates the single-character cardinality requirement, or propagates expression errors.
    ///
    /// # Implementation Notes
    /// Uses `ExprOrigin::EscapeScheme(key)` to recover the `defineEscapeScheme` definition's in-scope
    /// XML namespace bindings when evaluating precompiled ASTs, ensuring prefix lookups in XPath
    /// expressions resolve against the escape scheme rather than the referencing element.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape scheme properties
    pub(crate) fn eval_escape_char_prop(
        &mut self,
        raw: &str,
        precompiled_ast: Option<&crate::expr::ExprAst>,
        key: &'static str,
        allow_empty: bool,
    ) -> DFDLResult<String> {
        // Static literals were already validated and entity-decoded during escape-scheme compilation.
        if !crate::expr::is_expression(raw) {
            let lit = match crate::expr::PropertySyntax::parse(raw) {
                crate::expr::PropertySyntax::Literal(l) => l,
                _ => raw,
            };
            return Ok(String::from(lit));
        }
        // Look up precompiled AST first from the escape scheme, then from the current term's `ExprPlan`.
        let esc_origin = crate::schema::semantic::ExprOrigin::EscapeScheme(key);
        let ast_opt = precompiled_ast.or_else(|| {
            self.current_term_id
                .and_then(|tid| self.schema.term_expr_ast(tid, esc_origin))
        });
        let evaluated: alloc::borrow::Cow<'_, str> = if let Some(ast) = ast_opt {
            // Preserve the defineEscapeScheme's XML namespace bindings when evaluating the expression.
            let ns_override = self
                .current_term_id
                .map(|tid| self.schema.term_origin_namespaces(tid, esc_origin));
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            if let Some(ns) = ns_override {
                ctx.in_scope_namespaces = ns;
            }
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            alloc::borrow::Cow::Owned(alloc::format!("{}", val))
        } else {
            // Fallback when no compiled AST is available: parse and evaluate `raw` dynamically.
            self.eval_runtime_prop_str(raw)?
        };
        // Validate any DFDL character entities returned by the evaluated expression.
        crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
            key,
            &evaluated,
        )?;
        let decoded = crate::expr::properties::decode_dfdl_character_entities(&evaluated);
        // DFDL §13.2.1 requires `escapeCharacter` to be exactly 1 char and `escapeEscapeCharacter` <= 1 char.
        let char_len = decoded.chars().count();
        if (!allow_empty && char_len != 1) || (allow_empty && char_len > 1) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Property '{}' must evaluate to a single character, got '{}'",
                    key, decoded
                ),
            ));
        }
        Ok(decoded)
    }

    /// Escapes `text` using `scheme` against all currently active enclosing delimiters.
    ///
    /// Convenience wrapper around `apply_escape_scheme_with_delims` with `use_active_delims = true`
    /// and `encoding = None`.
    ///
    /// # Arguments
    /// - `text`: Logical element text to escape.
    /// - `scheme`: Compiled `dfdl:escapeScheme` definition.
    ///
    /// # Returns
    /// Escaped wire text string ready for character encoding.
    ///
    /// # Errors
    /// Propagates errors from evaluating escape character expressions or applying `scheme`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes
    #[allow(dead_code)]
    pub(crate) fn apply_escape_scheme(
        &mut self,
        text: &str,
        scheme: &crate::schema::semantic::CompiledEscapeScheme,
    ) -> DFDLResult<String> {
        // Default to using all active enclosing delimiters without encoding-specific overrides.
        self.apply_escape_scheme_with_delims(text, scheme, true, None)
    }

    /// Evaluates dynamic escape-scheme characters and escapes `text` for unparsing.
    ///
    /// Resolves `escapeCharacter` and optional `escapeEscapeCharacter` (treating an empty dynamic
    /// `escapeEscapeCharacter` as `None`), passes pre-decoded `escapeBlockStart`/`escapeBlockEnd`,
    /// and optionally supplies `self.active_delimiters` so occurrences of in-scope delimiters in
    /// `text` are escaped or block-quoted per `scheme`.
    ///
    /// # Arguments
    /// - `text`: Logical element string to escape.
    /// - `scheme`: Compiled escape scheme descriptor.
    /// - `use_active_delims`: When `true`, passes non-empty entries from `self.active_delimiters`.
    /// - `encoding`: Optional `EncodingKind` used by `scheme.escape_text_with_encoding` for
    ///   charset-aware delimiter/padding decisions.
    ///
    /// # Returns
    /// Escaped string ready for wire encoding.
    ///
    /// # Errors
    /// Propagates dynamic escape property evaluation/validation errors and escape-scheme errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes
    pub(crate) fn apply_escape_scheme_with_delims(
        &mut self,
        text: &str,
        scheme: &crate::schema::semantic::CompiledEscapeScheme,
        use_active_delims: bool,
        encoding: Option<&crate::encoding::EncodingKind>,
    ) -> DFDLResult<String> {
        // Resolve `dfdl:escapeCharacter` (required for escapeCharacter schemes; must be 1 char).
        let eval_ec = match scheme.escape_character.as_deref() {
            Some(s) => Some(self.eval_escape_char_prop(
                s,
                scheme.escape_character_ast.as_deref(),
                "escapeCharacter",
                false,
            )?),
            None => None,
        };
        // Empty evaluated `escapeEscapeCharacter` disables escape-escaping (`None`).
        let eval_eec = match scheme.escape_escape_character.as_deref() {
            Some(s) => Some(self.eval_escape_char_prop(
                s,
                scheme.escape_escape_character_ast.as_deref(),
                "escapeEscapeCharacter",
                true,
            )?)
            .filter(|v| !v.is_empty()),
            None => None,
        };
        // escapeBlockStart and escapeBlockEnd are DFDL string literals decoded once at resolution.
        let eval_bs = scheme.escape_block_start.as_deref();
        let eval_be = scheme.escape_block_end.as_deref();

        // Collect in-scope enclosing delimiters (ignoring empty entries) when requested.
        // Active delimiters determine when `escapeBlock` quoting triggers and which delimiter
        // characters/prefixes must be escaped by `escapeCharacter`.
        let delims: Vec<(&str, bool)> = if use_active_delims {
            self.active_delimiters
                .iter()
                .filter(|(s, _, _)| !s.is_empty())
                .map(|(s, ic, _)| (s.as_str(), *ic))
                .collect()
        } else {
            Vec::new()
        };

        // Delegate actual character/block escaping and `extraEscapedCharacters` handling to `scheme`.
        scheme.escape_text_with_encoding(
            text,
            eval_ec.as_deref(),
            eval_eec.as_deref(),
            eval_bs,
            eval_be,
            &delims,
            encoding,
        )
    }

    /// Writes the length prefix for a `dfdl:lengthKind="prefixed"` `SemanticTerm`.
    ///
    /// Uses `term`'s resolved `prefixLengthType` descriptor (falling back to builtin
    /// `"xs:unsignedShort"` when absent) and forwards `term`'s `prefixIncludesPrefixLength`,
    /// `lengthUnits`, and effective encoding to `write_prefix_length_desc`.
    ///
    /// # Arguments
    /// - `val_len`: Serialized payload length in `term.framing.length_units` (excluding the prefix).
    /// - `term`: `SemanticTerm` with `dfdl:lengthKind="prefixed"`.
    ///
    /// # Returns
    /// `Ok(())` once the prefix (and any nested prefixes) have been written.
    ///
    /// # Errors
    /// Propagates schema definition, facet-bound, encoding, alignment, or writer errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length
    pub(crate) fn write_prefix_length(
        &mut self,
        val_len: usize,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // Fetch `ExtendedFramingProps` carrying `prefixLengthType` and `prefixIncludesPrefixLength`.
        let ext_framing = self.schema.term_extended_framing(term.id);
        let owned_fallback;
        let desc = if let Some(d) = ext_framing.and_then(|e| e.prefix_length_type.as_deref()) {
            d
        } else {
            // Default to `xs:unsignedShort` if no explicit `prefixLengthType` descriptor was compiled.
            owned_fallback =
                crate::schema::semantic::PrefixLengthDescriptor::for_builtin("xs:unsignedShort");
            &owned_fallback
        };
        // Snapshot the parent element's effective encoding and self-inclusion flag for unit conversion.
        let parent_enc = *self.eff_encoding_ref(term);
        let include_prefix_len = ext_framing.is_some_and(|e| e.prefix_includes_prefix_length);
        self.write_prefix_length_desc(
            val_len,
            desc,
            term,
            include_prefix_len,
            term.framing.length_units,
            &parent_enc,
        )
    }

    /// Writes sub-byte encoded text (`cb` bits per character), temporarily switching to the
    /// encoding's required bit order (e.g., MSBF) and restoring the prior bit order at byte boundaries.
    ///
    /// # Arguments
    /// - `text`: Unicode text to encode and emit.
    /// - `eff_enc`: Sub-byte `EncodingKind` (such as 5/6/7-bit encodings).
    /// - `cb`: Bit width per character (`1..=8`).
    /// - `encoding_error_policy_error`: When `true`, unmappable characters fail with an Unparse
    ///   Error (`UnmappableCharacterException`); when `false`, `sub_byte_replacement_code` is emitted.
    ///
    /// # Returns
    /// `Ok(())` once all characters in `text` are written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` for unmappable characters under `encodingErrorPolicy="error"`,
    /// or propagates bit-order / bitstream write errors.
    ///
    /// # Implementation Notes
    /// Sub-byte encodings such as 7-bit packed ASCII or 5/6-bit encodings require MSBF bit order on the
    /// wire. If the current writer bit order differs, `ensure_bit_order` switches temporarily and
    /// `set_bit_order(prev_bit_order)` restores it once the position returns to a byte boundary.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) — `dfdl:encodingErrorPolicy`
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Bit order
    pub(crate) fn write_sub_byte_text(
        &mut self,
        text: &str,
        eff_enc: &crate::encoding::EncodingKind,
        cb: usize,
        encoding_error_policy_error: bool,
    ) -> DFDLResult<()> {
        // Query the encoding's inherent bit order (e.g., MSBF for 5/6/7-bit packed charsets).
        let req_bo = crate::encoding::encoding_required_bit_order(eff_enc);
        let prev_bit_order = self.writer.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            // Flush/align bit order transition via `ensure_bit_order` before emitting sub-byte codes.
            self.ensure_bit_order(bo)?;
        }
        // Emit characters in a closure so the bit-order restoration check runs on both `Ok` and `Err`.
        let write_res = (|| -> DFDLResult<()> {
            for ch in text.chars() {
                let code = match crate::encoding::strict_sub_byte_code(ch, eff_enc) {
                    Some(c) => c,
                    None if encoding_error_policy_error => {
                        // Fail immediately under `encodingErrorPolicy="error"` on unrepresentable chars.
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                ch,
                                ch as u32,
                                eff_enc
                            ),
                        ));
                    }
                    // Substitute the encoding's replacement code under `encodingErrorPolicy="replace"`.
                    None => crate::encoding::sub_byte_replacement_code(eff_enc),
                };
                self.writer.write_bits(code, cb)?;
            }
            Ok(())
        })();
        // Only restore bit order cleanly without `ensure_bit_order` when aligned on a byte boundary.
        if switched_bo && self.writer.position().0.is_multiple_of(8) {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Encodes and writes a text prefix-length string, supporting both sub-byte and byte-aligned
    /// character sets and enforcing `dfdl:encodingErrorPolicy="error"`.
    ///
    /// # Arguments
    /// - `s`: Formatted (and optionally padded) prefix text string.
    /// - `eff_enc`: Effective `EncodingKind` of the prefix length type.
    /// - `encoding_error_policy_error`: Whether unmappable characters raise an Unparse Error.
    ///
    /// # Returns
    /// `Ok(())` once `s` is written to `self.writer`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` on unmappable characters (when enabled) or writer I/O errors.
    fn write_prefix_text_segment(
        &mut self,
        s: &str,
        eff_enc: &crate::encoding::EncodingKind,
        encoding_error_policy_error: bool,
    ) -> DFDLResult<()> {
        // Dispatch sub-byte character encodings bit-by-bit; byte-aligned encodings write full octets.
        if let Some(cb) = eff_enc.char_bits() {
            return self.write_sub_byte_text(s, eff_enc, cb, encoding_error_policy_error);
        }
        // Validate every character against `eff_enc` before encoding when error policy is strict.
        if encoding_error_policy_error {
            if let Some(ch) = crate::encoding::find_unmappable_char(s, eff_enc) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_enc
                    ),
                ));
            }
        }
        let encoded = crate::encoding::encode_text_string(s, eff_enc);
        self.writer.write_bytes(&encoded)
    }

    /// Formats a prefix length integer into its unpadded text representation according to `desc`.
    ///
    /// Uses binary/octal/hex formatting when `desc.text_standard_base` is `2`, `8`, or `16`, or
    /// formats decimal integers using `desc.text_number_pattern` and `term`'s rounding mode when a
    /// pattern is present.
    ///
    /// # Arguments
    /// - `raw_val`: Non-negative integer length value to format.
    /// - `desc`: Prefix length descriptor supplying base and pattern settings.
    /// - `schema`: Compiled `SemanticSchema` used to look up `term`'s `text_format`.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    ///
    /// # Returns
    /// Unpadded numeric string ready for justification/padding and encoding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text numbers
    fn format_prefix_text(
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        schema: &SemanticSchema,
        term: &SemanticTerm,
    ) -> String {
        match desc.text_standard_base {
            // Non-decimal integer bases format without grouping separators or ICU patterns.
            Some(2) => alloc::format!("{:b}", raw_val),
            Some(8) => alloc::format!("{:o}", raw_val),
            Some(16) => alloc::format!("{:x}", raw_val),
            _ => {
                // Decimal base: apply ICU/DFDL `textNumberPattern` when specified on `prefixLengthType`.
                if let Some(ref pat) = desc.text_number_pattern {
                    crate::kernel::shared::numbers::format_text_number(
                        &crate::infoset::value::DfdlValue::UnsignedLong(raw_val),
                        Some(pat.as_str()),
                        ".",
                        ",",
                        None,
                        crate::kernel::shared::rounding::NumberRounding::from_text_format(
                            schema.term_text_format(term.id),
                        ),
                    )
                } else {
                    // Plain unpatterned base-10 integer string.
                    alloc::format!("{}", raw_val)
                }
            }
        }
    }

    /// Computes the actual encoded `(bits, chars)` wire footprint of a non-nested text prefix value.
    ///
    /// Used by the fixed-point solver in `resolve_prefix_raw_value_and_bounds` when
    /// `dfdl:prefixIncludesPrefixLength="yes"` and the prefix is text-represented (whose width can
    /// depend on padding, multi-byte encoding of digits/pad characters, or sub-byte fill bits).
    ///
    /// # Arguments
    /// - `raw_val`: Candidate prefix integer value (including prefix length).
    /// - `desc`: Text `PrefixLengthDescriptor` specifying units, pad kind, and pad character.
    /// - `schema`: Compiled `SemanticSchema` for `format_prefix_text`.
    /// - `term`: `SemanticTerm` owning the prefix.
    /// - `eff_enc`: Effective `EncodingKind` of the prefix type.
    /// - `prefix_bits`: Nominal fixed width of the prefix field in bits.
    ///
    /// # Returns
    /// Tuple `(wire_bits, wire_chars)` emitted on the wire for `raw_val`.
    ///
    /// # Edge Cases
    /// - Under `lengthUnits="characters"` with `textPadKind="none"`, `wire_bits` is at least
    ///   `prefix_bits` because unused trailing bits are filled with `dfdl:fillByte`.
    /// - Multi-byte pad characters under `lengthUnits="characters"` can produce `wire_bits > prefix_bits`
    ///   when `pad_len * pad_b` exceeds `prefix_bits / 8`.
    /// - Under `lengthUnits="bytes"`, any byte remainder `rem % pad_b` smaller than one encoded `pad_char`
    ///   is filled with 1-byte `fillByte` octets, each counted as 1 character in `wire_chars`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:prefixIncludesPrefixLength`
    fn measure_prefix_text_wire_len(
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        schema: &SemanticSchema,
        term: &SemanticTerm,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> (usize, usize) {
        let s = Self::format_prefix_text(raw_val, desc, schema, term);
        let is_pad_none = desc.text_pad_kind == Some(crate::schema::types::TextPadKind::None);
        let pad_c = desc.pad_char.unwrap_or(' ');
        let is_sub_byte = eff_enc.char_bits().is_some();
        if desc.length_units == crate::schema::types::LengthUnits::Characters || is_sub_byte {
            // Compute nominal character count `target_chars` from `prefix_bits` and character width.
            let cb = eff_enc
                .char_bits()
                .unwrap_or_else(|| crate::encoding::encoding_char_width_bits(eff_enc))
                .max(1);
            let target_chars = prefix_bits.checked_div(cb).unwrap_or_else(|| prefix_bits.div_ceil(8));
            let s_chars = s.chars().count();
            if is_pad_none {
                // `textPadKind="none"` fills remaining bits with `fillByte`, keeping total bits >= `prefix_bits`.
                let written_bits = if is_sub_byte {
                    s_chars.saturating_mul(cb)
                } else {
                    crate::encoding::encode_text_string(&s, eff_enc)
                        .len()
                        .saturating_mul(8)
                };
                (prefix_bits.max(written_bits), target_chars.max(s_chars))
            } else if is_sub_byte {
                // Sub-byte encodings emit fixed `cb`-bit codes per character plus any trailing fill bits.
                let total_chars = target_chars.max(s_chars);
                (prefix_bits.max(total_chars.saturating_mul(cb)), total_chars)
            } else {
                // Multi-byte pad characters can expand `total_b` beyond `prefix_bits`.
                let pad_len = target_chars.saturating_sub(s_chars);
                let mut pb = [0u8; 4];
                let pad_b = crate::encoding::encode_text_string(pad_c.encode_utf8(&mut pb), eff_enc).len();
                let total_b = crate::encoding::encode_text_string(&s, eff_enc)
                    .len()
                    .saturating_add(pad_len.saturating_mul(pad_b));
                (total_b.saturating_mul(8), target_chars.max(s_chars))
            }
        } else {
            // Byte-length text prefix: fill/pad to `target_bytes = prefix_bits / 8`.
            let target_bytes = prefix_bits / 8;
            let s_bytes = crate::encoding::encode_text_string(&s, eff_enc).len();
            let actual_chars = if is_pad_none {
                // Under `textPadKind="none"`, each remaining byte is a 1-byte `fillByte`.
                s.chars().count().saturating_add(target_bytes.saturating_sub(s_bytes))
            } else {
                // Encode `pad_c` to count how many full pad characters fit in `target_bytes - s_bytes`.
                let mut pb = [0u8; 4];
                let pad_b = crate::encoding::encode_text_string(pad_c.encode_utf8(&mut pb), eff_enc)
                    .len()
                    .max(1);
                let rem = target_bytes.saturating_sub(s_bytes);
                let pad_slots = rem.checked_div(pad_b).unwrap_or(0);
                // Any leftover bytes smaller than one `pad_char` are emitted as 1-byte `fillByte`s.
                let fill_bytes = rem.checked_rem(pad_b).unwrap_or(0);
                s.chars()
                    .count()
                    .saturating_add(pad_slots)
                    .saturating_add(fill_bytes)
            };
            (prefix_bits, actual_chars)
        }
    }

    /// Emits a prefixed-length field (and any nested prefix-length header) according to `desc`.
    ///
    /// Orchestrates the full prefixed-length pipeline:
    /// 1. Resolves effective encoding, byte order, nominal `prefix_bits`, and `raw_val` (adding the
    ///    prefix's own width when `include_prefix_len` is `true` and validating `minInclusive`/
    ///    `maxInclusive` facets).
    /// 2. Recursively emits any nested `desc.nested` prefix header first.
    /// 3. Applies Mandatory Text Alignment (automatic fill or manual `NotByteAligned` check) and
    ///    temporarily switches to `desc.bit_order` when overridden on the prefix simpleType.
    /// 4. Emits either the pre-formatted nested text payload (plus sub-byte byte-rounding fill if
    ///    needed), a padded/justified text prefix, or a binary/packed/BCD prefix integer.
    /// 5. Restores the prior bit order cleanly on completion or failure.
    ///
    /// # Arguments
    /// - `val_len`: Payload length in `parent_units`.
    /// - `desc`: Resolved `PrefixLengthDescriptor` for the prefix simpleType.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    /// - `include_prefix_len`: Whether `dfdl:prefixIncludesPrefixLength="yes"` adds the prefix's
    ///   own length to `raw_val`.
    /// - `parent_units`: `dfdl:lengthUnits` of the prefixed element (`term` or outer prefix).
    /// - `parent_enc`: Effective `EncodingKind` of the prefixed element.
    ///
    /// # Returns
    /// `Ok(())` once the prefix (and any nested prefix) has been written.
    ///
    /// # Errors
    /// Propagates schema definition, facet-bound, alignment (`NotByteAligned`), encoding,
    /// implementation-limit, or bitstream write errors.
    ///
    /// # Edge Cases & Bit-Order Semantics
    /// - If `desc.bit_order` overrides the writer's current bit order, `ensure_bit_order` aligns/flushes
    ///   the transition before emitting the prefix and restores `prev_bit_order` afterward.
    /// - On error paths, `set_bit_order` is only called when `writer.position().0` is byte-aligned so a
    ///   partial byte is never corrupted during error unwinding.
    /// - Nested text prefixes emit their exact pre-formatted `prefix_text` without extra padding; if
    ///   `desc.length_units == Bytes` on a sub-byte charset, trailing bits to the next byte boundary are
    ///   padded with `desc.fill_byte` (falling back to `term`'s effective `fillByte`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
    fn write_prefix_length_desc(
        &mut self,
        val_len: usize,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        include_prefix_len: bool,
        parent_units: crate::schema::types::LengthUnits,
        parent_enc: &crate::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        let is_text = desc.is_text();
        // Prefix simpleType properties (`encoding`, `byteOrder`) override the parent element when present.
        let eff_enc = *desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref(term));
        let eff_bo = desc.byte_order.unwrap_or_else(|| self.eff_byte_order(term));
        let prefix_bits = desc.prefix_bits_for_encoding(&eff_enc);
        // Compute the numeric prefix value (including self-width if requested) and verify facets.
        let raw_val = self.resolve_prefix_raw_value_and_bounds(
            val_len,
            desc,
            term,
            include_prefix_len,
            parent_units,
            parent_enc,
            &eff_enc,
            prefix_bits,
        )?;
        // Emit any nested prefix-of-prefix before applying alignment or writing this prefix.
        let nested_text = self.emit_nested_prefix_length(raw_val, desc, term, &eff_enc, prefix_bits)?;

        // Apply automatic Mandatory Text Alignment before text-represented prefixes.
        if is_text && term.framing.alignment_kind == crate::schema::types::AlignmentKind::Automatic {
            let mta_bits = crate::encoding::encoding_mandatory_alignment_bits(eff_enc);
            if mta_bits > 1 {
                let rem = self.writer.position().0.checked_rem(mta_bits).unwrap_or(0);
                // Emit `mta_bits - rem` fill bits only when the writer is not yet MTA-aligned.
                if rem > 0 {
                    let fill = self.eff_fill_byte_value(term)?;
                    write_fill_padding(self.writer, fill, mta_bits.saturating_sub(rem))?;
                }
            }
        }
        let prev_bit_order = self.writer.bit_order();
        // Temporarily switch bit order when the prefix simpleType specifies an explicit override.
        let switched_bit_order = if let Some(pfx_bo) = desc.bit_order {
            if pfx_bo != prev_bit_order {
                self.ensure_bit_order(pfx_bo)?;
                true
            } else {
                false
            }
        } else {
            false
        };
        // Under manual alignment, reject unaligned text-prefix positions with `NotByteAligned`.
        if is_text && term.framing.alignment_kind == crate::schema::types::AlignmentKind::Manual {
            let mta_bits = crate::encoding::encoding_mandatory_alignment_bits(eff_enc);
            if mta_bits > 1 {
                let pos = self.writer.position().0;
                if !pos.is_multiple_of(mta_bits) {
                    // Restore `prev_bit_order` before returning the error if byte-aligned.
                    if switched_bit_order && self.writer.is_byte_aligned() {
                        self.writer.set_bit_order(prev_bit_order);
                    }
                    // DFDL diagnostics report 1-based bit positions (`pos + 1`).
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: charset not byte aligned: current bit position is {}",
                            pos.saturating_add(1)
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::NotByteAligned));
                }
            }
        }
        // Emit the prefix payload inside a closure so bit-order restoration executes unconditionally.
        let write_res: DFDLResult<()> = (|| {
            if let Some(ref prefix_text) = nested_text {
                // Nested text prefixes already computed the exact unpadded text string; emit it directly.
                self.write_prefix_text_segment(
                    prefix_text,
                    &eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                // When the outer prefix measures its own text in bytes under a sub-byte charset,
                // pad trailing bits up to the next full byte boundary with `fillByte`.
                if desc.length_units == crate::schema::types::LengthUnits::Bytes {
                    if let Some(cb) = eff_enc.char_bits() {
                        let written_bits = prefix_text.chars().count().saturating_mul(cb.max(1));
                        let rem = written_bits
                            .div_ceil(8)
                            .saturating_mul(8)
                            .saturating_sub(written_bits);
                        if rem > 0 {
                            // Prefer the prefix descriptor's own `fillByte` over the parent term's.
                            let fill = desc
                                .fill_byte
                                .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                            write_fill_padding(self.writer, fill, rem)?;
                        }
                    }
                }
            } else if is_text {
                // Non-nested text prefix: format, pad/justify, and encode.
                self.emit_prefix_text_payload(raw_val, desc, term, &eff_enc, prefix_bits)?;
            } else {
                // Binary prefix (`Binary`, `Packed`, `Bcd`, or `Ibm4690Packed`).
                self.emit_prefix_binary_payload(raw_val, desc, term, eff_bo, prefix_bits)?;
            }
            Ok(())
        })();
        // Restore previous bit order after writing; on error only touch `set_bit_order` at byte boundaries.
        if switched_bit_order {
            if write_res.is_ok() {
                self.ensure_bit_order(prev_bit_order)?;
            } else if self.writer.position().0.is_multiple_of(8) {
                self.writer.set_bit_order(prev_bit_order);
            }
        } else if is_text
            && eff_enc.required_bit_order().is_some()
            && self.writer.bit_order() != prev_bit_order
            && self.writer.position().0.is_multiple_of(8)
        {
            // Also restore if `write_sub_byte_text` switched bit order implicitly for the charset.
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Computes the raw integer value to write into a prefix field and checks its XSD facet bounds.
    ///
    /// When `include_prefix_len` (`dfdl:prefixIncludesPrefixLength="yes"`) is `true`:
    /// - For nested prefixes, runs up to 4 fixed-point iterations summing the nested prefix width
    ///   and the outer prefix's formatted wire width converted into `parent_units`.
    /// - For non-nested text prefixes, runs up to 6 fixed-point iterations using
    ///   `measure_prefix_text_wire_len` (because variable-width/unpadded text digits can change the
    ///   prefix's own length), failing with an Unparse Error if the length does not converge.
    /// - For non-nested binary prefixes, converts fixed `prefix_bits` directly to `parent_units`.
    ///
    /// Finally validates `raw_val` against `desc.max_inclusive` and `desc.min_inclusive`.
    ///
    /// # Arguments
    /// - `val_len`: Payload length in `parent_units` excluding the prefix.
    /// - `desc`: Prefix length descriptor.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    /// - `include_prefix_len`: Whether the prefix includes its own length.
    /// - `parent_units`: `dfdl:lengthUnits` of the prefixed term.
    /// - `parent_enc`: Effective `EncodingKind` of the prefixed term.
    /// - `eff_enc`: Effective `EncodingKind` of the prefix itself.
    /// - `prefix_bits`: Nominal prefix field width in bits.
    ///
    /// # Returns
    /// Validated non-negative integer length to encode into the prefix field.
    ///
    /// # Errors
    /// Returns `SchemaDefinition` if `prefixIncludesPrefixLength="yes"` requires non-integer
    /// bytes/characters in `parent_units`, or `Unparse` if the fixed-point fails to converge or
    /// `raw_val` violates `minInclusive`/`maxInclusive`.
    ///
    /// # Edge Cases & Convergence
    /// - Variable-width encodings (`UTF-8` and variable `UTF-16`) use exact character counts rather than
    ///   dividing bit widths when `parent_units == LengthUnits::Characters` and `*eff_enc == *parent_enc`.
    /// - Non-nested text fixed-point solver starts at `total_val = val_len` and iterates up to 6 times
    ///   until `val_len + self_units == total_val`; non-convergence yields an `Unparse` error.
    /// - `minInclusive` and `maxInclusive` are checked in `i128` to avoid signed/unsigned boundary
    ///   truncation when comparing `u64` lengths against `i64` facets.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:prefixIncludesPrefixLength`
    #[allow(clippy::too_many_arguments)]
    fn resolve_prefix_raw_value_and_bounds(
        &self,
        val_len: usize,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        include_prefix_len: bool,
        parent_units: crate::schema::types::LengthUnits,
        parent_enc: &crate::encoding::EncodingKind,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> DFDLResult<u64> {
        let is_text = desc.is_text();
        let parent_cb = crate::encoding::encoding_char_width_bits(parent_enc);
        // Variable-width character encodings (`UTF-8`, variable `UTF-16`) must count characters
        // directly when `parent_units == Characters` and the prefix shares `parent_enc`.
        let parent_is_var_chars = *parent_enc == crate::encoding::EncodingKind::Utf8
            || (matches!(
                parent_enc,
                crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
            ) && term.framing.utf16_width == crate::schema::types::Utf16Width::Variable);
        // Converts a bit width to `parent_units`, rejecting non-exact byte or character multiples.
        let units_from_bits = |bits: usize| -> DFDLResult<usize> {
            match parent_units {
                // Bit-measured elements accept any bit count directly.
                crate::schema::types::LengthUnits::Bits => Ok(bits),
                crate::schema::types::LengthUnits::Bytes => {
                    // `prefixIncludesPrefixLength="yes"` requires a whole-byte prefix when parent units are bytes.
                    if !bits.is_multiple_of(8) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of 8 bits for dfdl:lengthUnits=\"bytes\" (prefixLengthType '{}')",
                                bits, desc.name
                            ),
                        ));
                    }
                    Ok(bits / 8)
                }
                crate::schema::types::LengthUnits::Characters => {
                    // `prefixIncludesPrefixLength="yes"` requires an exact multiple of the parent character width.
                    if parent_cb == 0 || !bits.is_multiple_of(parent_cb) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                                bits, parent_cb, desc.name
                            ),
                        ));
                    }
                    Ok(bits.checked_div(parent_cb).unwrap_or(0))
                }
            }
        };
        // Uses exact character counts for variable-width charsets when encodings match; otherwise uses `units_from_bits`.
        let units_from_wire = |bits: usize, chars: Option<usize>| -> DFDLResult<usize> {
            // In UTF-8 or variable UTF-16, a 2-byte character still counts as 1 unit under `Characters`.
            if parent_units == crate::schema::types::LengthUnits::Characters
                && parent_is_var_chars
                && *eff_enc == *parent_enc
            {
                if let Some(ch) = chars {
                    return Ok(ch);
                }
            }
            units_from_bits(bits)
        };
        let raw_val = if include_prefix_len {
            if let Some(ref nested_desc) = desc.nested {
                // Nested prefix case: solve fixed-point across nested header + outer prefix width.
                let nested_enc = nested_desc.encoding.as_ref().unwrap_or(eff_enc);
                let nested_bits = nested_desc.prefix_bits_for_encoding(nested_enc);
                // Minimum 1-bit guard avoids division-by-zero on synthetic encodings.
                let cb = eff_enc
                    .char_bits()
                    .unwrap_or_else(|| crate::encoding::encoding_char_width_bits(eff_enc))
                    .max(1);
                let mut total_val = val_len;
                // Up to 4 iterations suffice for nested decimal prefix digit-count stabilization.
                // Measure outer prefix length and iterate until `total_val == val_len + self_units`.
                for _ in 0..4 {
                    let (outer_bits, total_chars) = if is_text {
                        // Measure outer text prefix width for the current candidate `total_val`.
                        let outer_txt = Self::format_prefix_text(total_val as u64, desc, self.schema, term);
                        let (ob, oc) = if eff_enc.char_bits().is_some() {
                            let c = outer_txt.chars().count();
                            let raw_bits = c.saturating_mul(cb);
                            // Byte-length sub-byte outer prefixes pad to a full byte boundary.
                            let ob = if desc.length_units == crate::schema::types::LengthUnits::Bytes {
                                raw_bits.div_ceil(8).saturating_mul(8)
                            } else {
                                raw_bits
                            };
                            (ob, c)
                        } else {
                            // Byte-aligned charset: encode text to determine exact byte * 8 bit width.
                            (
                                crate::encoding::encode_text_string(&outer_txt, eff_enc)
                                    .len()
                                    .saturating_mul(8),
                                outer_txt.chars().count(),
                            )
                        };
                        // When both nested and outer prefixes share `parent_enc`, sum exact char counts.
                        let n_chars = if nested_desc.is_text()
                            && *nested_enc == *parent_enc
                            && *eff_enc == *parent_enc
                        {
                            Some(
                                nested_bits
                                    .checked_div(parent_cb.max(1))
                                    .unwrap_or(0)
                                    .saturating_add(oc),
                            )
                        } else {
                            None
                        };
                        (ob, n_chars)
                    } else {
                        // Binary outer prefix has constant bit width `prefix_bits`.
                        (prefix_bits, None)
                    };
                    // Sum nested inner header bits + outer prefix bits, then convert to `parent_units`.
                    let total_outer_bits = nested_bits.saturating_add(outer_bits);
                    let self_units = units_from_wire(total_outer_bits, total_chars)?;
                    let next_total = val_len.saturating_add(self_units);
                    // Stop as soon as adding the computed prefix width yields the same total.
                    if next_total == total_val {
                        break;
                    }
                    total_val = next_total;
                }
                total_val as u64
            } else if is_text {
                // Non-nested text prefix: iterate until `total_val == val_len + self_units` converges.
                let mut total_val = val_len;
                let mut converged = false;
                // Six iterations accommodate up to 10^(10^...) digit-count growth in text prefixes.
                for _ in 0..6 {
                    let (actual_bits, actual_chars) = Self::measure_prefix_text_wire_len(
                        total_val as u64,
                        desc,
                        self.schema,
                        term,
                        eff_enc,
                        prefix_bits,
                    );
                    let self_units = units_from_wire(actual_bits, Some(actual_chars))?;
                    let next_total = val_len.saturating_add(self_units);
                    // Fixed point reached when the candidate length equals payload + its own wire width.
                    if next_total == total_val {
                        converged = true;
                        break;
                    }
                    total_val = next_total;
                }
                // Guard against pathological patterns/charsets that oscillate across digit counts.
                if !converged {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Non-convergent prefixIncludesPrefixLength='yes' length for prefixLengthType '{}'",
                            desc.name
                        ),
                    ));
                }
                total_val as u64
            } else {
                // Non-nested fixed-width binary prefix: add `prefix_bits` converted to `parent_units`.
                let prefix_units = units_from_bits(prefix_bits)?;
                (val_len as u64).saturating_add(prefix_units as u64)
            }
        } else {
            val_len as u64
        };
        // Enforce XSD `maxInclusive` facet if declared on the `prefixLengthType` simpleType.
        if let Some(max) = desc.max_inclusive {
            if i128::from(raw_val) > i128::from(max) {
                // Prefer the live runtime `path_stack` element name over static `current_path`.
                let name = self
                    .path_stack
                    .last()
                    .map(|(seg, _, _)| *seg)
                    .or_else(|| self.current_path.last_step().map(|s| s.raw_target()))
                    .unwrap_or("element");
                let msg = alloc::format!("Unparse Error: failed check {name} ({raw_val}) facet maxInclusive ({max})");
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
        }
        // Enforce XSD `minInclusive` facet if declared on the `prefixLengthType` simpleType.
        if let Some(min) = desc.min_inclusive {
            if i128::from(raw_val) < i128::from(min) {
                // Prefer the live runtime `path_stack` element name over static `current_path`.
                let name = self
                    .path_stack
                    .last()
                    .map(|(seg, _, _)| *seg)
                    .or_else(|| self.current_path.last_step().map(|s| s.raw_target()))
                    .unwrap_or("element");
                let msg = alloc::format!("Unparse Error: failed check {name} ({raw_val}) facet minInclusive ({min})");
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
        }
        // All bounds and self-inclusion fixed points satisfied.
        Ok(raw_val)
    }

    /// Emits a nested `prefixLengthType` header when `desc.nested` is `Some`.
    ///
    /// Rejects unsupported bit-unit or binary-over-binary nested configurations, formats any outer
    /// text prefix (checking character representability under `encodingErrorPolicy="error"`),
    /// computes the outer prefix's own length in `desc.length_units`, and recursively calls
    /// `write_prefix_length_desc` for `nested_desc`.
    ///
    /// # Arguments
    /// - `raw_val`: Resolved outer prefix integer value.
    /// - `desc`: Outer `PrefixLengthDescriptor` whose `nested` field is inspected.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    /// - `eff_enc`: Effective `EncodingKind` of the outer prefix.
    /// - `prefix_bits`: Nominal bit width of the outer prefix.
    ///
    /// # Returns
    /// `Ok(Some(formatted_outer_text))` when `desc` is text-represented and nested (so the caller
    /// writes that exact string without reformatting), or `Ok(None)` when binary or non-nested.
    ///
    /// # Errors
    /// Returns `Unparse` for unsupported nested combinations or unmappable characters, or
    /// `SchemaDefinition` when binary outer prefixes specify `lengthUnits="characters"` or
    /// non-byte-aligned `lengthUnits="bytes"`.
    ///
    /// # Edge Cases
    /// - Nested binary-in-binary (`!is_text && !nested_desc.is_text()`) and any `LengthUnits::Bits`
    ///   configuration on outer, nested, or parent term are rejected with an `Unparse` error.
    /// - Binary outer prefixes with `LengthUnits::Characters` or non-byte-aligned `LengthUnits::Bytes`
    ///   fail with `SchemaDefinition`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Nested prefix length types
    fn emit_nested_prefix_length(
        &mut self,
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> DFDLResult<Option<String>> {
        let is_text = desc.is_text();
        let mut nested_text: Option<String> = None;
        if let Some(ref nested_desc) = desc.nested {
            // Nested binary-in-binary and any `lengthUnits="bits"` nesting are unsupported.
            if (!is_text && !nested_desc.is_text())
                || desc.length_units == crate::schema::types::LengthUnits::Bits
                || nested_desc.length_units == crate::schema::types::LengthUnits::Bits
                || term.framing.length_units == crate::schema::types::LengthUnits::Bits
            {
                let msg = alloc::format!(
                    "Unparse Error: Nested dfdl:lengthKind='prefixed' is not supported (prefixLengthType '{}')",
                    desc.name
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
            if is_text {
                let prefix_text = Self::format_prefix_text(raw_val, desc, self.schema, term);
                // Check representability of the formatted outer prefix text before emitting the nested header.
                if term.framing.encoding_error_policy_error {
                    if eff_enc.char_bits().is_some() {
                        // Sub-byte encodings validate each character against `strict_sub_byte_code`.
                        if let Some(ch) = prefix_text
                            .chars()
                            .find(|&c| crate::encoding::strict_sub_byte_code(c, eff_enc).is_none())
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                    ch,
                                    ch as u32,
                                    eff_enc
                                ),
                            ));
                        }
                    } else if let Some(ch) =
                        crate::encoding::find_unmappable_char(&prefix_text, eff_enc)
                    {
                        // Byte-aligned encodings validate via `find_unmappable_char`.
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                ch,
                                ch as u32,
                                eff_enc
                            ),
                        ));
                    }
                }
                // Measure the outer text prefix's encoded size in `desc.length_units` for the nested prefix.
                let inner_len = if let Some(cb) = eff_enc.char_bits() {
                    let cb = cb.max(1);
                    match desc.length_units {
                        crate::schema::types::LengthUnits::Characters => prefix_text.chars().count(),
                        // Sub-byte byte-length prefixes round up partial trailing bits to whole bytes.
                        crate::schema::types::LengthUnits::Bytes => {
                            prefix_text.chars().count().saturating_mul(cb).div_ceil(8)
                        }
                        crate::schema::types::LengthUnits::Bits => {
                            prefix_text.chars().count().saturating_mul(cb)
                        }
                    }
                } else {
                    let encoded = crate::encoding::encode_text_string(&prefix_text, eff_enc);
                    match desc.length_units {
                        crate::schema::types::LengthUnits::Characters => prefix_text.chars().count(),
                        crate::schema::types::LengthUnits::Bytes => encoded.len(),
                        crate::schema::types::LengthUnits::Bits => encoded.len().saturating_mul(8),
                    }
                };
                // Emit the nested inner prefix first, passing outer `prefixIncludesPrefixLength` and units.
                self.write_prefix_length_desc(
                    inner_len,
                    nested_desc,
                    term,
                    desc.prefix_includes_prefix_length,
                    desc.length_units,
                    eff_enc,
                )?;
                // Return formatted outer text so `write_prefix_length_desc` writes the exact measured string.
                nested_text = Some(prefix_text);
            } else {
                // Binary outer prefix with a text nested prefix: pass outer `prefix_bits` in `desc.length_units`.
                let inner_len = match desc.length_units {
                    crate::schema::types::LengthUnits::Bits => prefix_bits,
                    crate::schema::types::LengthUnits::Bytes => {
                        // Byte-measured binary outer prefixes must have a multiple-of-8 bit width.
                        if !prefix_bits.is_multiple_of(8) {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Binary prefix length ({} bits) is not byte-aligned for dfdl:lengthUnits='bytes' (prefixLengthType '{}')",
                                    prefix_bits, desc.name
                                ),
                            ));
                        }
                        prefix_bits / 8
                    }
                    crate::schema::types::LengthUnits::Characters => {
                        // Binary prefixes have no character width; `lengthUnits="characters"` is an SDE.
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Binary prefixLengthType '{}' cannot use dfdl:lengthUnits='characters'",
                                desc.name
                            ),
                        ));
                    }
                };
                // Recurse to write the nested text prefix describing the binary outer prefix's length.
                self.write_prefix_length_desc(
                    inner_len,
                    nested_desc,
                    term,
                    desc.prefix_includes_prefix_length,
                    desc.length_units,
                    eff_enc,
                )?;
            }
        }
        Ok(nested_text)
    }

    /// Formats, pads/justifies, and writes a text-represented `prefixLengthType` payload.
    ///
    /// Handles both character-unit / sub-byte prefixes (padding with `pad_char` or trailing
    /// `fillByte` bits under `textPadKind="none"`) and byte-unit prefixes (justifying `pad_bytes`
    /// slots and trailing `fillByte` bits up to `prefix_bits`).
    ///
    /// # Arguments
    /// - `raw_val`: Non-negative length value to format as text.
    /// - `desc`: Text `PrefixLengthDescriptor` supplying padding, justification, and base/pattern.
    /// - `term`: `SemanticTerm` owning the prefixed element.
    /// - `eff_enc`: Effective `EncodingKind` of the prefix field.
    /// - `prefix_bits`: Target fixed width of the prefix field in bits.
    ///
    /// # Returns
    /// `Ok(())` once the text prefix and any padding/fill bits are written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if the formatted value exceeds `target_chars` or
    /// `target_bytes`, or if `encodingErrorPolicy="error"` rejects an unmappable digit or pad char.
    ///
    /// # Implementation Notes & Edge Cases
    /// - When `desc.length_units == Characters` or `eff_enc` is sub-byte, padding is computed in
    ///   character counts (`target_chars`) and `TextJustification::Center` places `ceil(pad_len / 2)`
    ///   characters on the left.
    /// - When `desc.length_units == Bytes` on a byte-aligned encoding, padding inserts whole encoded
    ///   `pad_char` byte sequences (`pad_slots = rem / pad_bytes.len()`); any sub-character remainder
    ///   plus `textPadKind="none"` shortfall is filled with `fillByte`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text padding and justification
    fn emit_prefix_text_payload(
        &mut self,
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> DFDLResult<()> {
        let s = Self::format_prefix_text(raw_val, desc, self.schema, term);
        // Resolve padding policy, default space pad char, and right-aligned text-number justification.
        let is_pad_none = desc.text_pad_kind == Some(crate::schema::types::TextPadKind::None);
        let pad_c = desc.pad_char.unwrap_or(' ');
        let just = desc
            .text_number_justification
            .unwrap_or(crate::schema::types::TextJustification::Right);
        let is_sub_byte = eff_enc.char_bits().is_some();
        // Character-unit or sub-byte prefix path.
        if desc.length_units == crate::schema::types::LengthUnits::Characters || is_sub_byte {
            // Character bit width `cb` determines how many characters fit into `prefix_bits`.
            let cb = eff_enc
                .char_bits()
                .unwrap_or_else(|| crate::encoding::encoding_char_width_bits(eff_enc))
                .max(1);
            let target_chars =
                prefix_bits.checked_div(cb).unwrap_or_else(|| prefix_bits.div_ceil(8));
            let s_chars = s.chars().count();
            // Reject formatted prefix numbers wider than the declared character width.
            if s_chars > target_chars {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Prefixed length value {} ({} chars) exceeds prefixLengthType '{}' width ({} chars)",
                        raw_val, s_chars, desc.name, target_chars
                    ),
                ));
            }
            if is_pad_none {
                // Without `padChar` padding, write raw digits and fill remaining bits with `fillByte`.
                self.write_prefix_text_segment(
                    &s,
                    eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                let written_bits = if is_sub_byte {
                    s_chars.saturating_mul(cb)
                } else {
                    crate::encoding::encode_text_string(&s, eff_enc)
                        .len()
                        .saturating_mul(8)
                };
                // Emit trailing `fillByte` bits when the unpadded digits occupy fewer than `prefix_bits`.
                if prefix_bits > written_bits {
                    let fill = desc
                        .fill_byte
                        .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                    write_fill_padding(
                        self.writer,
                        fill,
                        prefix_bits.saturating_sub(written_bits),
                    )?;
                }
            } else {
                // Apply Left / Center / Right justification with `pad_c` up to `target_chars`.
                let out = if s_chars < target_chars {
                    let pad_len = target_chars.saturating_sub(s_chars);
                    let (left_pad, right_pad) = match just {
                        crate::schema::types::TextJustification::Left => (0, pad_len),
                        crate::schema::types::TextJustification::Center => {
                            // Center justification biases odd remainder toward left padding via `div_ceil(2)`.
                            let l = pad_len.div_ceil(2);
                            (l, pad_len.saturating_sub(l))
                        }
                        crate::schema::types::TextJustification::Right
                        | crate::schema::types::TextJustification::None => (pad_len, 0),
                    };
                    let mut padded = String::with_capacity(s.len().saturating_add(pad_len));
                    // Emit leading padding characters (Right/Center/None justification).
                    for _ in 0..left_pad {
                        padded.push(pad_c);
                    }
                    padded.push_str(&s);
                    // Emit trailing padding characters (Left/Center justification).
                    for _ in 0..right_pad {
                        padded.push(pad_c);
                    }
                    padded
                } else {
                    // Formatted value already fills `target_chars` exactly.
                    s
                };
                let out_chars = out.chars().count();
                self.write_prefix_text_segment(
                    &out,
                    eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                // Sub-byte `lengthUnits="bytes"` prefixes may need trailing fill bits after the last char.
                if is_sub_byte {
                    let written_bits = out_chars.saturating_mul(cb);
                    if prefix_bits > written_bits {
                        let fill = desc
                            .fill_byte
                            .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                        write_fill_padding(
                            self.writer,
                            fill,
                            prefix_bits.saturating_sub(written_bits),
                        )?;
                    }
                }
            }
            return Ok(());
        }

        // Byte-unit byte-aligned text prefix path.
        let target_bytes = prefix_bits / 8;
        // Validate digit characters against `eff_enc` before encoding if `encodingErrorPolicy="error"`.
        if term.framing.encoding_error_policy_error {
            if let Some(ch) = crate::encoding::find_unmappable_char(&s, eff_enc) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_enc
                    ),
                ));
            }
        }
        let mut encoded_s = crate::encoding::encode_text_string(&s, eff_enc);
        // Reject encoded prefix numbers wider than `target_bytes`.
        if encoded_s.len() > target_bytes {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Prefixed length value {} ({} bytes) exceeds prefixLengthType '{}' width ({} bytes)",
                    raw_val,
                    encoded_s.len(),
                    desc.name,
                    target_bytes
                ),
            ));
        }
        // Pad with whole encoded `pad_c` slots when padding is enabled and space remains.
        if !is_pad_none && encoded_s.len() < target_bytes {
            let mut pad_str = String::new();
            pad_str.push(pad_c);
            // Validate `pad_char` representability as well when `encodingErrorPolicy="error"`.
            if term.framing.encoding_error_policy_error {
                if let Some(ch) = crate::encoding::find_unmappable_char(&pad_str, eff_enc) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                            ch,
                            ch as u32,
                            eff_enc
                        ),
                    ));
                }
            }
            let pad_bytes = crate::encoding::encode_text_string(&pad_str, eff_enc);
            if !pad_bytes.is_empty() {
                let rem = target_bytes.saturating_sub(encoded_s.len());
                // Only insert whole encoded `pad_char` units; sub-char leftover bytes use `fillByte`.
                let pad_slots = rem.checked_div(pad_bytes.len()).unwrap_or(0);
                let (left_slots, right_slots) = match just {
                    crate::schema::types::TextJustification::Left => (0, pad_slots),
                    crate::schema::types::TextJustification::Center => {
                        // Bias odd pad slot count toward left padding for Center justification.
                        let l = pad_slots.div_ceil(2);
                        (l, pad_slots.saturating_sub(l))
                    }
                    crate::schema::types::TextJustification::Right
                    | crate::schema::types::TextJustification::None => (pad_slots, 0),
                };
                let mut full = Vec::with_capacity(target_bytes);
                // Assemble `[left_pad_bytes][encoded_digits][right_pad_bytes]`.
                for _ in 0..left_slots {
                    full.extend_from_slice(&pad_bytes);
                }
                full.extend_from_slice(&encoded_s);
                for _ in 0..right_slots {
                    full.extend_from_slice(&pad_bytes);
                }
                encoded_s = full;
            }
        }
        self.writer.write_bytes(&encoded_s)?;
        // Emit trailing `fillByte` bits under `textPadKind="none"` or partial multi-byte pad remainder.
        // `desc.fill_byte` takes precedence over the parent element's `dfdl:fillByte` when defined.
        let written_bits = encoded_s.len().saturating_mul(8);
        if prefix_bits > written_bits {
            // Resolve the fill byte lazily only when `prefix_bits` actually exceeds `written_bits`.
            let fill = desc
                .fill_byte
                .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
            write_fill_padding(
                self.writer,
                fill,
                prefix_bits.saturating_sub(written_bits),
            )?;
        }
        Ok(())
    }

    /// Encodes and writes a binary-represented `prefixLengthType` integer (`Packed`, `Bcd`,
    /// `Ibm4690Packed`, or `Binary`).
    ///
    /// For `BinaryNumberRep::Binary`, checks `raw_val` against the signed/unsigned maximum
    /// representable in `prefix_bits`, supports `<= 64`-bit prefixes via `order_prefix_bits_with_bo`
    /// + `write_bits`, and supports `65..=8192`-bit prefixes by zero-extending in `eff_bo`.
    ///
    /// # Arguments
    /// - `raw_val`: Non-negative integer length value to encode.
    /// - `desc`: Binary `PrefixLengthDescriptor` specifying representation, signedness, and sign codes.
    /// - `term`: `SemanticTerm` owning the prefixed element (consulted for `binary_packed_sign_codes`).
    /// - `eff_bo`: Effective `ByteOrder` for binary integer emission.
    /// - `prefix_bits`: Target bit width of the prefix field.
    ///
    /// # Returns
    /// `Ok(())` once the binary prefix bits/bytes are written.
    ///
    /// # Errors
    /// Returns `Unparse` if `raw_val` overflows `prefix_bits`, `SchemaDefinition` for invalid
    /// nibble-packed widths, or `ImplementationLimit` if `prefix_bits` exceeds 8192 bits.
    ///
    /// # Edge Cases & Limits
    /// - `Packed` enforces a minimum width of 8 bits (1 digit + 1 sign nibble) with `0x00` high padding.
    /// - `Bcd` enforces a minimum width of 4 bits with `0x00` high padding.
    /// - `Ibm4690Packed` enforces a minimum width of 4 bits and pads unused high bytes/nibbles with
    ///   `0xFF` / `0x0F`.
    /// - `Binary` rejects `prefix_bits > 8192` (`1024` bytes) with `DFDLErrorKind::ImplementationLimit`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Binary integer representation
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Packed / BCD / IBM4690 packed
    fn emit_prefix_binary_payload(
        &mut self,
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_bo: crate::io::traits::ByteOrder,
        prefix_bits: usize,
    ) -> DFDLResult<()> {
        match desc.binary_number_rep {
            crate::schema::types::BinaryNumberRep::Packed => {
                // Packed decimal requires at least 8 bits (1 digit + 1 sign nibble) and `0x00` high padding.
                let digits = alloc::format!("{}", raw_val);
                // Inherit `binaryPackedSignCodes` from the prefix descriptor or fall back to `term`.
                let bytes = crate::util::encode_packed_decimal_with_signs(
                    &digits,
                    false,
                    desc.binary_packed_sign_codes.as_deref().or_else(|| {
                        self.schema
                            .term_binary_format(term.id)
                            .and_then(|b| b.binary_packed_sign_codes.as_deref())
                    }),
                    desc.is_signed,
                )?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    Some(prefix_bits),
                    8,
                    0x00,
                    0x00,
                    "packed decimal",
                    DFDLErrorKind::SchemaDefinition,
                )
            }
            crate::schema::types::BinaryNumberRep::Bcd => {
                // Unsigned BCD requires at least 4 bits (1 nibble) and zero-fills unused high nibbles.
                let bytes = crate::util::encode_bcd(raw_val, None)?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    Some(prefix_bits),
                    4,
                    0x00,
                    0x00,
                    "BCD",
                    DFDLErrorKind::SchemaDefinition,
                )
            }
            crate::schema::types::BinaryNumberRep::Ibm4690Packed => {
                // IBM 4690 packed decimal pads unused high bytes/nibbles with `0xFF` / `0x0F`.
                let digits = alloc::format!("{}", raw_val);
                let bytes = crate::util::encode_ibm4690_packed_digits(&digits, false);
                self.write_nibble_packed_bytes(
                    &bytes,
                    Some(prefix_bits),
                    4,
                    0xFF,
                    0x0F,
                    "IBM 4690 packed decimal",
                    DFDLErrorKind::SchemaDefinition,
                )
            }
            crate::schema::types::BinaryNumberRep::Binary => {
                // Compute signed or unsigned representable upper bound for `prefix_bits`.
                let max_val = if desc.is_signed {
                    if prefix_bits == 0 {
                        // Zero-bit signed prefix can only hold `0`.
                        0
                    } else if prefix_bits == 64 {
                        // 64-bit signed integer maximum (`2^63 - 1`).
                        i64::MAX as u64
                    } else if prefix_bits > 64 {
                        // `raw_val` is `u64`, so any signed integer wider than 64 bits fits all `u64` values.
                        u64::MAX
                    } else {
                        // Positive signed range in `N` bits is `2^(N-1) - 1`.
                        (1_u64 << prefix_bits.saturating_sub(1)).saturating_sub(1)
                    }
                } else if prefix_bits == 0 {
                    // Zero-bit unsigned prefix can only hold `0`.
                    0
                } else if prefix_bits >= 64 {
                    // 64-bit or wider unsigned prefix accepts every `u64` length.
                    u64::MAX
                } else {
                    // Unsigned range in `N` bits is `2^N - 1`.
                    (1_u64 << prefix_bits).saturating_sub(1)
                };
                // Reject lengths that cannot be represented in `prefix_bits`.
                if raw_val > max_val {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Prefix length value {} exceeds maximum for '{}' ({} bits)",
                            raw_val, desc.name, prefix_bits
                        ),
                    ));
                }
                if prefix_bits <= 64 {
                    // Standard <= 64-bit integer: reorder bytes if LE+MSBF and emit via `write_bits`.
                    let prefix_val_u64 =
                        self.order_prefix_bits_with_bo(raw_val, prefix_bits, eff_bo);
                    self.writer.write_bits(prefix_val_u64, prefix_bits)
                } else {
                    // Wide binary integer (> 64 bits): enforce 1024-byte (8192-bit) cap and zero-pad.
                    // `div_ceil(8)` ensures non-byte-multiple widths count the final partial byte toward the cap.
                    let total_bytes = prefix_bits.div_ceil(8);
                    if total_bytes > 1024 {
                        // Reject oversized bit widths to bound stack/loop work cleanly.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: Binary prefix length bit width exceeds 8192-bit limit",
                        ));
                    }
                    // Split `prefix_bits` into whole bytes (`full_bytes`) and trailing partial bits (`rem8`).
                    let rem8 = prefix_bits % 8;
                    let full_bytes = prefix_bits / 8;
                    // Number of extra zero-extension full bytes beyond the 8 bytes of `raw_val`.
                    let zero_full_bytes = full_bytes.saturating_sub(8);
                    if eff_bo == crate::io::traits::ByteOrder::LittleEndian {
                        // Little-endian: low 8 value bytes first, then high zero bytes and partial bits.
                        for b in raw_val.to_le_bytes() {
                            self.writer.write_bits(u64::from(b), 8)?;
                        }
                        // Zero-extend the high-order full bytes.
                        for _ in 0..zero_full_bytes {
                            self.writer.write_bits(0, 8)?;
                        }
                        // Trailing partial bits sit at the most-significant end after full bytes.
                        if rem8 > 0 {
                            self.writer.write_bits(0, rem8)?;
                        }
                    } else {
                        // Big-endian: high partial bits and zero bytes first, then 8 big-endian value bytes.
                        if rem8 > 0 {
                            self.writer.write_bits(0, rem8)?;
                        }
                        // Zero-extend the high-order full bytes before the 64-bit value payload.
                        for _ in 0..zero_full_bytes {
                            self.writer.write_bits(0, 8)?;
                        }
                        for b in raw_val.to_be_bytes() {
                            self.writer.write_bits(u64::from(b), 8)?;
                        }
                    }
                    Ok(())
                }
            }
        }
    }

    /// Reorders `raw_val` bytes for `prefix_bits <= 64` when `byte_order` is `LittleEndian` under
    /// MSBF bit order.
    ///
    /// Under `BitOrder::LeastSignificantBitFirst`, `BitWriter` naturally streams bits low-to-high
    /// across byte boundaries in little-endian order, so no byte swap is performed.
    ///
    /// # Implementation Notes
    /// Delegates to `crate::util::order_integer_bytes_unparse`, which handles both full-byte
    /// widths (`8k`) and non-byte-multiple bit widths (`8k + r`) without altering partial-byte tail
    /// bit placement.
    ///
    /// # Arguments
    /// - `raw_val`: Unparsed integer prefix value.
    /// - `prefix_bits`: Bit width (`<= 64`).
    /// - `byte_order`: Target `ByteOrder`.
    ///
    /// # Returns
    /// Reordered `u64` ready for `BitWriter::write_bits`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) — Byte order and bit order interaction
    fn order_prefix_bits_with_bo(
        &mut self,
        raw_val: u64,
        prefix_bits: usize,
        byte_order: ByteOrder,
    ) -> u64 {
        // Under MSBF, little-endian multi-byte integers require byte reversal before `write_bits`.
        if byte_order == ByteOrder::LittleEndian
            && self.writer.bit_order() != crate::io::traits::BitOrder::LeastSignificantBitFirst
        {
            crate::util::order_integer_bytes_unparse(raw_val, prefix_bits, ByteOrder::LittleEndian)
        } else {
            // Big-endian or LSBF: `BitWriter::write_bits` consumes `raw_val` directly without swapping.
            raw_val
        }
    }
}
