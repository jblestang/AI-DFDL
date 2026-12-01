//! TDML document assembly helpers (text entities, byte/hex/bit parts, external files).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};

use super::parser::resolve_external_file_data;
use super::{TdmlDocumentPart, TdmlRunner};

impl TdmlRunner {
    pub(super) fn replace_dfdl_entities_in_text(text: &str) -> DFDLResult<String> {
        const NAMED_ENTITIES: &[(&str, &str)] = &[
            ("%CR;%LF;", "\r\n"),
            ("%NL;", "\n"),
            ("%LF;", "\n"),
            ("%CR;", "\r"),
            ("%SP;", " "),
            ("%HT;", "\t"),
            ("%NUL;", "\x00"),
            ("%SOH;", "\x01"),
            ("%STX;", "\x02"),
            ("%ETX;", "\x03"),
            ("%EOT;", "\x04"),
            ("%ENQ;", "\x05"),
            ("%ACK;", "\x06"),
            ("%BEL;", "\x07"),
            ("%BS;", "\x08"),
            ("%VT;", "\x0B"),
            ("%FF;", "\x0C"),
            ("%SO;", "\x0E"),
            ("%SI;", "\x0F"),
            ("%DLE;", "\x10"),
            ("%DC1;", "\x11"),
            ("%DC2;", "\x12"),
            ("%DC3;", "\x13"),
            ("%DC4;", "\x14"),
            ("%NAK;", "\x15"),
            ("%SYN;", "\x16"),
            ("%ETB;", "\x17"),
            ("%CAN;", "\x18"),
            ("%EM;", "\x19"),
            ("%SUB;", "\x1A"),
            ("%ESC;", "\x1B"),
            ("%FS;", "\x1C"),
            ("%GS;", "\x1D"),
            ("%RS;", "\x1E"),
            ("%US;", "\x1F"),
            ("%DEL;", "\x7F"),
            ("%NEL;", "\u{0085}"),
            ("%NBSP;", "\u{00A0}"),
            ("%LS;", "\u{2028}"),
            ("%ES;", ""),
            ("%%", "%"),
        ];

        let mut out = String::new();
        let mut remaining = text;
        while !remaining.is_empty() {
            if remaining.starts_with('%') {
                if let Some((_, repl, rest)) = NAMED_ENTITIES
                    .iter()
                    .find_map(|&(pat, repl)| remaining.strip_prefix(pat).map(|r| (pat, repl, r)))
                {
                    out.push_str(repl);
                    remaining = rest;
                    continue;
                }
                if let Some(hex_start) = remaining
                    .strip_prefix("%#x")
                    .or_else(|| remaining.strip_prefix("%#X"))
                {
                    if let Some(semi) = hex_start.find(';') {
                        let hex_part = hex_start.get(..semi).unwrap_or("");
                        let code = u32::from_str_radix(hex_part, 16).ok().and_then(core::char::from_u32).ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!("TDML Error: invalid numeric hex entity '%#x{};'", hex_part),
                            )
                        })?;
                        out.push(code);
                        remaining = hex_start.get(semi.saturating_add(1)..).unwrap_or("");
                        continue;
                    }
                } else if let Some(dec_start) = remaining.strip_prefix("%#") {
                    if let Some(semi) = dec_start.find(';') {
                        let dec_part = dec_start.get(..semi).unwrap_or("");
                        let code = dec_part.parse::<u32>().ok().and_then(core::char::from_u32).ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!("TDML Error: invalid numeric decimal entity '%#{};'", dec_part),
                            )
                        })?;
                        out.push(code);
                        remaining = dec_start.get(semi.saturating_add(1)..).unwrap_or("");
                        continue;
                    }
                }
            }
            let mut chars = remaining.chars();
            if let Some(ch) = chars.next() {
                out.push(ch);
                remaining = chars.as_str();
            } else {
                break;
            }
        }
        Ok(out)
    }

    fn encode_tdml_text_part(
        raw_content: &str,
        replace_entities: bool,
        encoding: Option<&str>,
    ) -> DFDLResult<Vec<u8>> {
        let encode_chunk = |chunk: &str| -> DFDLResult<Vec<u8>> {
            let expanded = if replace_entities {
                Self::replace_dfdl_entities_in_text(chunk)?
            } else {
                String::from(chunk)
            };
            let mapped = dfdl_core::util::remap_pua_to_raw_chars(&expanded);
            Ok(match encoding {
                Some(enc) => dfdl_core::encoding::encode_text_string(&mapped, enc),
                None => mapped.into_bytes(),
            })
        };

        if !replace_entities || !raw_content.contains("%#r") {
            return encode_chunk(raw_content);
        }

        let mut out = Vec::new();
        let mut remaining = raw_content;
        while let Some(pos) = remaining.find("%#r") {
            if let Some(prefix) = remaining.get(..pos) {
                if !prefix.is_empty() {
                    out.extend_from_slice(&encode_chunk(prefix)?);
                }
            }
            let after_prefix = remaining.get(pos.saturating_add(3)..).unwrap_or("");
            let Some(semi) = after_prefix.find(';') else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Malformed raw byte entity '%#r' in TDML documentPart: missing ';'",
                ));
            };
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
            let byte = u8::from_str_radix(hex_digits, 16).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Invalid hex byte '%#r{};' in TDML documentPart",
                        hex_digits
                    ),
                )
            })?;
            out.push(byte);
            remaining = after_prefix.get(semi.saturating_add(1)..).unwrap_or("");
        }
        if !remaining.is_empty() {
            out.extend_from_slice(&encode_chunk(remaining)?);
        }
        Ok(out)
    }

    /// Assembles document bytes from parsed TDML document parts.
    pub fn assemble_document_bytes(parts: &[TdmlDocumentPart]) -> Vec<u8> {
        Self::assemble_document_bytes_with_base_dir(parts, None)
    }

    /// Assembles document bytes from parsed TDML document parts with base directory for file parts.
    pub fn assemble_document_bytes_with_base_dir(
        parts: &[TdmlDocumentPart],
        base_dir: Option<&std::path::Path>,
    ) -> Vec<u8> {
        Self::assemble_document_bytes_and_bits_with_base_dir(parts, base_dir)
            .map(|(b, _)| b)
            .unwrap_or_default()
    }

    /// Assembles document bytes and exact total bit count from parsed TDML document parts.
    pub fn assemble_document_bytes_and_bits_with_base_dir(
        parts: &[TdmlDocumentPart],
        base_dir: Option<&std::path::Path>,
    ) -> DFDLResult<(Vec<u8>, usize)> {
        let mut bytes = Vec::new();
        let mut total_bits = 0usize;
        let mut pending_byte = 0u8;
        let mut pending_bit_count = 0usize;
        let mut pending_is_lsbf = false;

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

        let push_byte = |b: u8,
                         bytes: &mut Vec<u8>,
                         pending_byte: &mut u8,
                         pending_bit_count: &mut usize,
                         pending_is_lsbf: bool| {
            if *pending_bit_count == 0 {
                bytes.push(b);
            } else {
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
            let sub_byte_bits = if part.part_type == "text" {
                part.encoding
                    .as_deref()
                    .and_then(dfdl_core::encoding::encoding_char_bits)
            } else {
                None
            };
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
                    if let (Some(cb), Some(enc)) = (sub_byte_bits, part.encoding.as_deref()) {
                        let text = if part.replace_dfdl_entities {
                            Self::replace_dfdl_entities_in_text(&part.content)?
                        } else {
                            part.content.clone()
                        };
                        let text = dfdl_core::util::remap_pua_to_raw_chars(&text);
                        let is_lsbf = part.bit_order.as_deref() == Some("LSBFirst");
                        pending_is_lsbf = is_lsbf;
                        for ch in text.chars() {
                            let code = dfdl_core::encoding::strict_sub_byte_code(ch, enc)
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
                    let clean_hex: String = part
                        .content
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    if !clean_hex.len().is_multiple_of(2) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Invalid TDML byte/hex documentPart: odd number of hex digits ({})",
                                clean_hex.len()
                            ),
                        ));
                    }
                    let mut parsed_bytes = Vec::with_capacity(clean_hex.len().checked_div(2).unwrap_or(0));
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
                    if part.byte_order.as_deref() == Some("RTL") {
                        parsed_bytes.reverse();
                    }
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
                other => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("TDML Error: unknown documentPart type '{}'", other),
                    ));
                }
            }
        }
        flush_pending(
            &mut bytes,
            &mut pending_byte,
            &mut pending_bit_count,
            pending_is_lsbf,
        );
        Ok((bytes, total_bits))
    }
}
