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

mod delimiters;
mod escapes;
mod nibble_packed;
mod prefix;
mod prefix_payload;

pub(crate) use nibble_packed::NibblePackedSpec;

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm};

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
    encoding: &dfdl_core::encoding::EncodingKind,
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
                    dfdl_core::expr::properties::entities::decode_dfdl_character_entities(raw);
                // Any unrepresentable character in `decoded` is a Schema Definition Error.
                if let Some(unmapped) =
                    dfdl_core::encoding::find_unmappable_char(&decoded, encoding)
                {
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
pub(crate) fn fill_byte_value_sir(schema: &SemanticSchema, term: &SemanticTerm) -> DFDLResult<u64> {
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
pub(crate) fn fill_byte_value(props: &dfdl_hir::ir::ResolvedProperties) -> DFDLResult<u64> {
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
pub use dfdl_kernel::shared::delimiters::{decode_unparse_delimiter_pieces, UnparseDelimPiece};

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
