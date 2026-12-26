//! TDML document assembly helpers (text entities, byte/hex/bit parts, external files).
//!
//! Converts parsed `TdmlDocumentPart` entries from a `<tdml:document>` element into a
//! contiguous byte buffer and exact bit count suitable for driving DFDL parser tests and
//! verifying unparser output.
//!
//! # Supported Part Types
//!
//! - `"text"`: Character data in byte-aligned encodings (UTF-8, ASCII, ISO-8859-1, EBCDIC,
//!   UTF-16/32, etc.) or sub-byte bit-stream encodings (e.g., 5/6/7-bit packed or 1-bit flags).
//!   Optionally expands DFDL character entities (`%NL;`, `%ES;`, `%#x...;`), raw-byte
//!   entities (`%#rXX;`), and XML-safe Private Use Area (PUA) control mappings.
//! - `"byte"` / `"hex"`: Whitespace-separated hexadecimal octets with optional `"RTL"` byte
//!   reversal.
//! - `"bits"`: Binary `'0'`/`'1'` digit strings separated by whitespace or `'|'`, supporting
//!   `bit_order` (`"MSBFirst"` vs `"LSBFirst"`) and `byte_order` (`"LTR"` vs `"RTL"`).
//! - `"file"`: External binary or text fixture files resolved relative to a test suite's
//!   base directory or standard Daffodil resource directories.
//!
//! # Key Invariants
//!
//! - Adjacent sub-byte `"text"` and `"bits"` parts share a running bit accumulator
//!   (`pending_byte` / `pending_bit_count` in `0..8`) so bit streams concatenate without
//!   spurious inter-part zero padding.
//! - Any trailing partial byte is zero-padded on flush according to the active bit order,
//!   while the returned `total_bits` preserves the exact unpadded bit length.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Content and framing encoding/order properties).
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Byte order and bit order semantics).
//! - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) (XML infoset PUA control-character mapping).
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Character set encodings).
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance and TDML).
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML `<tdml:documentPart>` specification).
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (XML character legality constraints requiring PUA remapping).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};

use super::parser::resolve_external_file_data;
use super::{TdmlDocumentPart, TdmlRunner};

/// Document byte and bit-stream assembly methods on `TdmlRunner`.
impl TdmlRunner {
    /// Expands TDML DFDL character entities inside a text payload.
    ///
    /// Resolves named DFDL entities (such as `%NL;`, `%ES;`, `%SP;`, `%HT;`) and numeric
    /// Unicode character references (`%#x...;` and `%#...;`), while leaving literal text
    /// and escaped `%%` sequences intact.
    ///
    /// # Arguments
    ///
    /// - `text`: Raw text extracted from a `<tdml:documentPart type="text">` element.
    ///
    /// # Returns
    ///
    /// The decoded UTF-8 `String` with DFDL character entities replaced by their Unicode
    /// characters (or removed for `%ES;`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `text` contains a malformed numeric
    /// hex (`%#x...;` / `%#X...;`) or decimal (`%#...;`) entity reference, or `%#rXX;` raw
    /// byte entities.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and entity syntax).
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (`replaceDFDLEntities` attribute on text parts).
    pub(super) fn replace_dfdl_entities_in_text(text: &str) -> DFDLResult<String> {
        use dfdl_core::expr::properties::entity_parser::{
            lookup_named_single_char_entity, parse_entity_tokens, RawEntityToken,
        };
        // Fast path: return unchanged string when no `%` is present.
        if !text.contains('%') {
            return Ok(String::from(text));
        }
        let mut out = String::with_capacity(text.len());
        for tok in parse_entity_tokens(text) {
            match tok {
                RawEntityToken::Plain(s) => out.push_str(s),
                RawEntityToken::EscapedPercent => out.push('%'),
                RawEntityToken::EscapedComma => out.push_str("%,"),
                RawEntityToken::DanglingPercent { .. } => out.push('%'),
                RawEntityToken::Named("ES") => {}
                RawEntityToken::Named("NL") => out.push('\n'),
                RawEntityToken::Named(name) => {
                    if let Some(ch) = lookup_named_single_char_entity(name) {
                        out.push(ch);
                    } else if name.starts_with("#x") || name.starts_with("#X") {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!("TDML Error: invalid numeric hex entity '%{};'", name),
                        ));
                    } else if name.starts_with('#') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "TDML Error: invalid numeric decimal entity '%{};'",
                                name
                            ),
                        ));
                    } else {
                        out.push('%');
                        out.push_str(name);
                        out.push(';');
                    }
                }
                RawEntityToken::HexChar {
                    digits, raw_body, ..
                } => {
                    let code = u32::from_str_radix(digits, 16)
                        .ok()
                        .and_then(core::char::from_u32)
                        .ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "TDML Error: invalid numeric hex entity '%{};'",
                                    raw_body
                                ),
                            )
                        })?;
                    out.push(code);
                }
                RawEntityToken::DecChar {
                    digits,
                    raw_body,
                    has_d_prefix,
                } => {
                    if has_d_prefix {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "TDML Error: invalid numeric decimal entity '%{};'",
                                raw_body
                            ),
                        ));
                    }
                    let code = digits
                        .parse::<u32>()
                        .ok()
                        .and_then(core::char::from_u32)
                        .ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "TDML Error: invalid numeric decimal entity '%{};'",
                                    raw_body
                                ),
                            )
                        })?;
                    out.push(code);
                }
                RawEntityToken::RawByte { raw_body, .. } => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "TDML Error: invalid numeric decimal entity '%{};'",
                            raw_body
                        ),
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Encodes a byte-aligned TDML `"text"` document part into raw bytes.
    ///
    /// Handles DFDL character entity replacement, raw-byte `%#rXX;` entity injection,
    /// Private Use Area (PUA) unmapping back to raw control bytes, and final character
    /// set encoding.
    ///
    /// Raw-byte entities (`%#rXX;`) must be split out before character encoding because
    /// they denote literal byte values rather than Unicode codepoints; encoding a
    /// byte `>= 0x80` as a character under UTF-8 or multi-byte charsets would otherwise expand
    /// it into multiple encoded bytes instead of emitting the single literal octet.
    ///
    /// # Arguments
    ///
    /// - `raw_content`: Unencoded string content from the TDML `"text"` part.
    /// - `replace_entities`: When `true`, expands DFDL character entities and `%#rXX;`
    ///   raw-byte entities; when `false`, treats `raw_content` literally.
    /// - `encoding`: Optional DFDL encoding name (e.g., `"UTF-8"`, `"US-ASCII"`,
    ///   `"ISO-8859-1"`, `"UTF-16BE"`). `None` keeps UTF-8 bytes directly.
    ///
    /// # Returns
    ///
    /// The encoded byte sequence as `Vec<u8>`.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse`: If a `%#r` raw-byte entity is missing its trailing `';'`,
    ///   does not contain exactly 2 hex digits, or contains non-hexadecimal characters.
    /// - `DFDLErrorKind::SchemaDefinition`: If `replace_dfdl_entities_in_text` encounters
    ///   an invalid numeric DFDL character entity.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL entities and `%#r` raw byte syntax).
    /// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) (PUA-to-raw control character mapping).
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Text character encodings).
    fn encode_tdml_text_part(
        raw_content: &str,
        replace_entities: bool,
        encoding: Option<&str>,
    ) -> DFDLResult<Vec<u8>> {
        // Encodes a contiguous text segment (containing no `%#rXX;` raw-byte tokens) via:
        // 1) optional DFDL entity expansion, 2) PUA-to-raw control unmapping, and
        // 3) target charset encoding (defaulting to raw UTF-8 bytes when `encoding` is `None`).
        let encode_chunk = |chunk: &str| -> DFDLResult<Vec<u8>> {
            let expanded = if replace_entities {
                Self::replace_dfdl_entities_in_text(chunk)?
            } else {
                String::from(chunk)
            };
            // Restore XML-illegal control characters (e.g., `U+E000..=U+E01F`) before byte encoding.
            let mapped = dfdl_core::util::remap_pua_to_raw_chars_legacy(&expanded);
            Ok(match encoding {
                Some(enc) => {
                    let kind = dfdl_core::encoding::EncodingKind::parse_name(enc)
                        .map_err(dfdl_core::encoding::encoding_error_to_dfdl)?;
                    dfdl_core::encoding::encode_text_string(&mapped, kind)
                }
                None => mapped.into_bytes(),
            })
        };

        // Fast path: when entity replacement is disabled or no `%#r` raw-byte token appears,
        // the entire part can be encoded in a single pass.
        if !replace_entities || !raw_content.contains("%#r") {
            return encode_chunk(raw_content);
        }

        // Slow path: split around `%#rXX;` raw-byte entities so text chunks are charset-encoded
        // while `%#rXX;` emits exact single octets without charset re-encoding.
        let mut out = Vec::new();
        let mut remaining = raw_content;
        while let Some(pos) = remaining.find("%#r") {
            // Encode any preceding text segment before the raw-byte entity.
            if let Some(prefix) = remaining.get(..pos) {
                if !prefix.is_empty() {
                    out.extend_from_slice(&encode_chunk(prefix)?);
                }
            }
            // Advance past the 3-byte `"%#r"` prefix and locate the closing `';'`.
            let after_prefix = remaining.get(pos.saturating_add(3)..).unwrap_or("");
            let Some(semi) = after_prefix.find(';') else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Malformed raw byte entity '%#r' in TDML documentPart: missing ';'",
                ));
            };
            // Enforce DFDL's 2-hex-digit raw byte format (`%#r00;` .. `%#rFF;`).
            let hex_digits = after_prefix.get(..semi).unwrap_or("");
            if hex_digits.len() != 2 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Malformed raw byte entity '%#r{};' in TDML documentPart: expected 2 hex digits",
                        hex_digits
                    ),
                ));
            }
            // Parse the two hexadecimal digits as an exact octet and append directly.
            let byte = u8::from_str_radix(hex_digits, 16).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Invalid hex byte '%#r{};' in TDML documentPart", hex_digits),
                )
            })?;
            out.push(byte);
            // Resume scanning immediately after the terminating `';'`.
            remaining = after_prefix.get(semi.saturating_add(1)..).unwrap_or("");
        }
        // Encode any remaining trailing text after the last `%#rXX;` entity.
        if !remaining.is_empty() {
            out.extend_from_slice(&encode_chunk(remaining)?);
        }
        Ok(out)
    }

    /// Assembles document bytes from parsed TDML document parts without a base directory.
    ///
    /// Convenience wrapper around `assemble_document_bytes_with_base_dir` passing
    /// `base_dir = None`. Suitable when the document contains inline parts or paths
    /// resolvable from default test fixture directories.
    ///
    /// # Arguments
    ///
    /// - `parts`: Ordered slice of `TdmlDocumentPart` items representing `<tdml:documentPart>` children.
    ///
    /// # Returns
    ///
    /// The assembled byte vector, or an empty `Vec<u8>` if assembly fails (use
    /// `assemble_document_bytes_and_bits_with_base_dir` to inspect assembly errors or
    /// bit lengths).
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML document assembly).
    pub fn assemble_document_bytes(parts: &[TdmlDocumentPart]) -> Vec<u8> {
        Self::assemble_document_bytes_with_base_dir(parts, None)
    }

    /// Assembles document bytes from parsed TDML document parts with a base directory for file parts.
    ///
    /// Delegates to `assemble_document_bytes_and_bits_with_base_dir`, discarding the exact
    /// bit length and falling back to an empty `Vec<u8>` if an error occurs.
    ///
    /// # Arguments
    ///
    /// - `parts`: Ordered slice of `TdmlDocumentPart` items to concatenate.
    /// - `base_dir`: Optional directory path of the TDML file, used as the primary root
    ///   when resolving relative `"file"` parts.
    ///
    /// # Returns
    ///
    /// The assembled byte buffer padded to a whole-byte boundary.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML `<tdml:documentPart type="file">`).
    pub fn assemble_document_bytes_with_base_dir(
        parts: &[TdmlDocumentPart],
        base_dir: Option<&std::path::Path>,
    ) -> Vec<u8> {
        Self::assemble_document_bytes_and_bits_with_base_dir(parts, base_dir)
            .map(|(b, _)| b)
            .unwrap_or_default()
    }

    /// Assembles document bytes and exact total bit count from parsed TDML document parts.
    ///
    /// Concatenates heterogeneous `TdmlDocumentPart` elements (`"file"`, `"text"`,
    /// `"byte"`/`"hex"`, and `"bits"`) in order while preserving bit-level continuity
    /// across sub-byte text encodings and bit-oriented parts.
    ///
    /// # Bit Packing and Byte/Bit Order Rules
    ///
    /// - A single-byte shift accumulator (`pending_byte`, `pending_bit_count` in `0..8`)
    ///   bridges sub-byte boundaries across consecutive parts.
    /// - When `pending_bit_count > 0` and a byte-oriented `"text"` or `"byte"`/`"hex"` part
    ///   follows, each byte is streamed bit-by-bit into the accumulator using the active
    ///   `pending_is_lsbf` direction so no alignment gap is inserted.
    /// - Before a `"file"` part, any partial pending byte is flushed with zero-padding.
    /// - For `"bits"` parts, tokens are split on whitespace and `'|'`:
    ///   - `LSBFirst` + `RTL`: the concatenated bit string is reversed as a whole and packed
    ///     least-significant bit first.
    ///   - `MSBFirst` + `RTL`: token (byte-group) order is reversed, while bits inside each
    ///     token stay most-significant bit first.
    ///   - `LTR`: tokens and bits are emitted in written order.
    ///
    /// # Arguments
    ///
    /// - `parts`: Ordered slice of `TdmlDocumentPart` definitions from a `<tdml:document>`.
    /// - `base_dir`: Optional directory used to resolve relative `"file"` part paths.
    ///
    /// # Returns
    ///
    /// `Ok((bytes, total_bits))` where `total_bits` is the exact logical bit count across all
    /// parts and `bytes` holds the assembled octets (with the final partial byte, if any,
    /// zero-padded to 8 bits).
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse`: External `"file"` not found, malformed `%#rXX;` entity, odd
    ///   number of hex digits in `"byte"`/`"hex"`, or invalid hex characters.
    /// - `DFDLErrorKind::Unparse`: A character in a sub-byte `"text"` part cannot be
    ///   represented in its declared sub-byte encoding.
    /// - `DFDLErrorKind::SchemaDefinition`: Invalid numeric DFDL entity or unrecognized
    ///   `part_type` value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Content and framing encoding properties).
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Bit order `mostSignificantBitFirst` / `leastSignificantBitFirst` and byte order).
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Character encodings including sub-byte bit encodings).
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (`documentPart` types `text`, `byte`, `hex`, `bits`, `file`).
    pub fn assemble_document_bytes_and_bits_with_base_dir(
        parts: &[TdmlDocumentPart],
        base_dir: Option<&std::path::Path>,
    ) -> DFDLResult<(Vec<u8>, usize)> {
        // Accumulated full octets emitted so far.
        let mut bytes = Vec::new();
        // Exact logical bit length across all processed parts (excludes trailing pad bits).
        let mut total_bits = 0usize;
        // Partial byte accumulator holding `pending_bit_count` bits (`0..8`).
        let mut pending_byte = 0u8;
        let mut pending_bit_count = 0usize;
        // Active bit-packing direction (`true` for `LSBFirst`, `false` for `MSBFirst`).
        let mut pending_is_lsbf = false;

        // Flushes any partial `pending_byte` into `bytes`, zero-padding unused bits.
        // For `MSBFirst`, accumulated bits sit at the LSB end and must be shifted up into
        // the most-significant positions; for `LSBFirst`, bits already fill from bit 0 upward.
        let flush_pending = |bytes: &mut Vec<u8>,
                             pending_byte: &mut u8,
                             pending_bit_count: &mut usize,
                             pending_is_lsbf: bool| {
            if *pending_bit_count > 0 {
                if !pending_is_lsbf {
                    *pending_byte <<= 8usize.saturating_sub(*pending_bit_count);
                }
                bytes.push(*pending_byte);
                *pending_byte = 0;
                *pending_bit_count = 0;
            }
        };

        // Appends one whole byte `b` to the stream, preserving bit alignment when a prior
        // sub-byte or `"bits"` part left `pending_bit_count` in `1..8`.
        let push_byte = |b: u8,
                         bytes: &mut Vec<u8>,
                         pending_byte: &mut u8,
                         pending_bit_count: &mut usize,
                         pending_is_lsbf: bool| {
            if *pending_bit_count == 0 {
                // Byte-aligned fast path: emit the octet directly.
                bytes.push(b);
            } else {
                // Unaligned path: stream the 8 bits of `b` through the shift register.
                for k in 0..8 {
                    let bit = if pending_is_lsbf {
                        (b >> k) & 1
                    } else {
                        (b >> 7usize.saturating_sub(k)) & 1
                    };
                    if pending_is_lsbf {
                        *pending_byte |= bit << *pending_bit_count;
                    } else {
                        *pending_byte = (*pending_byte << 1) | bit;
                    }
                    *pending_bit_count = pending_bit_count.saturating_add(1);
                    // Emit completed byte and reset the partial bit counter.
                    if *pending_bit_count == 8 {
                        bytes.push(*pending_byte);
                        *pending_byte = 0;
                        *pending_bit_count = 0;
                    }
                }
            }
        };

        for part in parts {
            // Text in a sub-byte encoding (e.g. x-dfdl-bits-lsbf, 7-bit packed) is a bit stream.
            let enc_kind = if part.part_type == "text" {
                part.encoding
                    .as_deref()
                    .and_then(dfdl_core::encoding::EncodingKind::try_parse_name)
            } else {
                None
            };
            let sub_byte_bits = enc_kind.and_then(dfdl_core::encoding::encoding_char_bits);
            // External files represent standalone byte sequences, so flush any trailing bits first.
            if part.part_type == "file" && sub_byte_bits.is_none() {
                flush_pending(
                    &mut bytes,
                    &mut pending_byte,
                    &mut pending_bit_count,
                    pending_is_lsbf,
                );
            }
            match part.part_type.as_str() {
                "file" => {
                    // Resolve the external fixture path against `base_dir` and standard Daffodil roots.
                    let trimmed = part.content.trim();
                    let data = resolve_external_file_data(trimmed, base_dir);
                    if let Some(data) = data {
                        total_bits = total_bits.saturating_add(data.len().saturating_mul(8));
                        bytes.extend_from_slice(&data);
                    } else {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("The file '{}' was not found", trimmed),
                        ));
                    }
                }
                "text" => {
                    if let (Some(cb), Some(enc), Some(kind)) =
                        (sub_byte_bits, part.encoding.as_deref(), enc_kind)
                    {
                        // Sub-byte text path: expand DFDL entities and restore PUA-mapped controls.
                        let text = if part.replace_dfdl_entities {
                            Self::replace_dfdl_entities_in_text(&part.content)?
                        } else {
                            part.content.clone()
                        };
                        let text = dfdl_core::util::remap_pua_to_raw_chars_legacy(&text);
                        // Determine bit order (`LSBFirst` vs default `MSBFirst`) for packing `cb` bits/char.
                        let is_lsbf = part.bit_order.as_deref() == Some("LSBFirst");
                        pending_is_lsbf = is_lsbf;
                        for ch in text.chars() {
                            // Map each character strictly to its `cb`-bit code in `enc`.
                            let code = dfdl_core::encoding::strict_sub_byte_code(ch, kind)
                                .ok_or_else(|| {
                                    DFDLError::new(
                                        DFDLErrorKind::Unparse,
                                        &alloc::format!(
                                            "TDML Error: character {:?} cannot be encoded in sub-byte encoding '{}'",
                                            ch,
                                            enc
                                        ),
                                    )
                                })?;
                            // Emit the `cb` bits of `code` in either LSB-first or MSB-first order.
                            for k in 0..cb {
                                let shift = if is_lsbf {
                                    k
                                } else {
                                    cb.saturating_sub(1).saturating_sub(k)
                                };
                                let bit = ((code >> shift) & 1) as u8;
                                total_bits = total_bits.saturating_add(1);
                                if is_lsbf {
                                    pending_byte |= bit << pending_bit_count;
                                } else {
                                    pending_byte = (pending_byte << 1) | bit;
                                }
                                pending_bit_count = pending_bit_count.saturating_add(1);
                                if pending_bit_count == 8 {
                                    bytes.push(pending_byte);
                                    pending_byte = 0;
                                    pending_bit_count = 0;
                                }
                            }
                        }
                        continue;
                    }
                    // Byte-aligned text path: encode string (with optional entities) to octets
                    // and stream via `push_byte` so any prior partial bit offset is honored.
                    let text_bytes = Self::encode_tdml_text_part(
                        &part.content,
                        part.replace_dfdl_entities,
                        part.encoding.as_deref(),
                    )?;
                    total_bits = total_bits.saturating_add(text_bytes.len().saturating_mul(8));
                    for b in text_bytes {
                        push_byte(
                            b,
                            &mut bytes,
                            &mut pending_byte,
                            &mut pending_bit_count,
                            pending_is_lsbf,
                        );
                    }
                }
                "byte" | "hex" => {
                    // Strip all whitespace separating hex pairs before validating length.
                    let clean_hex: String = part
                        .content
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    // Hex parts must describe whole octets (2 hex nibbles per byte).
                    if !clean_hex.len().is_multiple_of(2) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Invalid TDML byte/hex documentPart: odd number of hex digits ({})",
                                clean_hex.len()
                            ),
                        ));
                    }
                    // Decode every 2-character hex slice into a `u8`.
                    let mut parsed_bytes =
                        Vec::with_capacity(clean_hex.len().checked_div(2).unwrap_or(0));
                    let mut i = 0usize;
                    while i < clean_hex.len() {
                        let end_idx = i.saturating_add(2);
                        let sub = clean_hex.get(i..end_idx).unwrap_or("");
                        let b = u8::from_str_radix(sub, 16).map_err(|_| {
                            DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!("Invalid hex byte '{}' in TDML documentPart", sub),
                            )
                        })?;
                        parsed_bytes.push(b);
                        i = end_idx;
                    }
                    // Reverse byte order when TDML specifies right-to-left (`byteOrder="RTL"`).
                    if part.byte_order.as_deref() == Some("RTL") {
                        parsed_bytes.reverse();
                    }
                    // Emit decoded octets while preserving any unaligned bit offset.
                    for b in parsed_bytes {
                        total_bits = total_bits.saturating_add(8);
                        push_byte(
                            b,
                            &mut bytes,
                            &mut pending_byte,
                            &mut pending_bit_count,
                            pending_is_lsbf,
                        );
                    }
                }
                "bits" => {
                    let is_rtl = part.byte_order.as_deref() == Some("RTL");
                    let is_lsbf = part.bit_order.as_deref() == Some("LSBFirst");
                    let pack_lsbf = is_lsbf && is_rtl;
                    pending_is_lsbf = is_lsbf;
                    // Split bit text into groups delimited by whitespace or `'|'`.
                    let tokens: Vec<&str> = part
                        .content
                        .split(|c: char| c.is_whitespace() || c == '|')
                        .filter(|s| !s.is_empty())
                        .collect();
                    // LSBF + RTL: the bit string is written like a number (most significant bit
                    // on the left) and stored right to left, so the whole string is reversed.
                    // MSBF + RTL only reverses the order of the byte groups.
                    let ordered_tokens: Vec<String> = if pack_lsbf {
                        let all: String = tokens.concat();
                        alloc::vec![all.chars().rev().collect()]
                    } else if is_rtl {
                        tokens.into_iter().rev().map(String::from).collect()
                    } else {
                        tokens.into_iter().map(String::from).collect()
                    };

                    // Stream each binary digit (`'0'` or `'1'`) into `pending_byte`, flushing
                    // full 8-bit octets as they fill.
                    for tok in ordered_tokens {
                        for ch in tok.chars().filter(|c| *c == '0' || *c == '1') {
                            let bit = if ch == '1' { 1u8 } else { 0u8 };
                            total_bits = total_bits.saturating_add(1);
                            if pack_lsbf {
                                pending_byte |= bit << pending_bit_count;
                            } else {
                                pending_byte = (pending_byte << 1) | bit;
                            }
                            pending_bit_count = pending_bit_count.saturating_add(1);
                            if pending_bit_count == 8 {
                                bytes.push(pending_byte);
                                pending_byte = 0;
                                pending_bit_count = 0;
                            }
                        }
                    }
                }
                // Reject any unsupported `<tdml:documentPart type="...">` value.
                other => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("TDML Error: unknown documentPart type '{}'", other),
                    ));
                }
            }
        }
        // Zero-pad and emit any remaining partial byte at the end of the document.
        flush_pending(
            &mut bytes,
            &mut pending_byte,
            &mut pending_bit_count,
            pending_is_lsbf,
        );
        Ok((bytes, total_bits))
    }
}
