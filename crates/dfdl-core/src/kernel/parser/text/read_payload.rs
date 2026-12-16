//! Raw text byte/character extraction (fixed-length, delimited, and escape-scheme framing).
//!
//! Normative reference: [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150), [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::schema::ir::ResolvedProperties;
use crate::util::{try_extend_from_slice, try_push};

use super::super::ParserEngine;
use super::escape::{
    decode_trimmed_sub_byte_codes, unescape_escape_character_text, BoundedUnescapeReq,
    ByteDelimitedEscapeResult, ByteEscapedDelimReq, EscapeCharTextOpts, EscapeDelimSpec,
    SubByteDecodeOpts, SubByteEscapedDelimReq,
};

struct TextReadLayout {
    is_utf8: bool,
    is_utf16: bool,
    is_utf16_be: bool,
    is_utf32: bool,
    unit_bytes: usize,
    unit_bits: usize,
    utf16_var: bool,
    trim_leading: bool,
    trim_trailing: bool,
    pad_raw_byte: Option<u8>,
    pad_decoded: String,
}

struct SubByteReadReq<'a> {
    cb: usize,
    simple_type: crate::infoset::DfdlSimpleType,
    props: &'a ResolvedProperties,
    layout: &'a TextReadLayout,
    raw_len: Option<usize>,
    builder: &'a InfosetBuilder,
    elem_name: Option<&'a str>,
    sep_str: Option<&'a str>,
    term_str: Option<&'a str>,
}

impl<'a> ParserEngine<'a> {
    /// Reads one complete character unit during delimited scanning: valid multi-byte UTF-8
    /// sequences and variable-width UTF-16 surrogate pairs are read atomically so raw-byte
    /// (`%#rXX;`) or differing-encoding delimiters cannot split a character mid-sequence.
    pub(super) fn read_one_delimited_char_unit(
        &mut self,
        is_utf8: bool,
        utf16_var: bool,
        is_utf16_be: bool,
        unit_bytes: usize,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<()> {
        if is_utf8 {
            let b0 = self.reader.read_bits(8)? as u8;
            try_push(bytes, b0)?;
            let extra = if b0 < 0x80 {
                0
            } else if (b0 & 0xE0) == 0xC0 {
                1
            } else if (b0 & 0xF0) == 0xE0 {
                2
            } else if (b0 & 0xF8) == 0xF0 {
                3
            } else {
                0
            };
            for _ in 0..extra {
                if self.reader.available_bits() < 8 {
                    break;
                }
                let cp_cont = self.reader.checkpoint();
                let bx = self.reader.read_bits(8)? as u8;
                if (bx & 0xC0) == 0x80 {
                    try_push(bytes, bx)?;
                } else {
                    let _ = self.reader.rollback(cp_cont);
                    break;
                }
            }
        } else if utf16_var && self.reader.available_bits() >= 16 {
            let b0 = self.reader.read_bits(8)? as u8;
            let b1 = self.reader.read_bits(8)? as u8;
            try_push(bytes, b0)?;
            try_push(bytes, b1)?;
            let u1 = if is_utf16_be {
                u16::from_be_bytes([b0, b1])
            } else {
                u16::from_le_bytes([b0, b1])
            };
            if (0xD800..=0xDBFF).contains(&u1) && self.reader.available_bits() >= 16 {
                let cp_surr = self.reader.checkpoint();
                let b2 = self.reader.read_bits(8)? as u8;
                let b3 = self.reader.read_bits(8)? as u8;
                let u2 = if is_utf16_be {
                    u16::from_be_bytes([b2, b3])
                } else {
                    u16::from_le_bytes([b2, b3])
                };
                if (0xDC00..=0xDFFF).contains(&u2) {
                    try_push(bytes, b2)?;
                    try_push(bytes, b3)?;
                } else {
                    let _ = self.reader.rollback(cp_surr);
                }
            }
        } else {
            for _ in 0..unit_bytes {
                let b = self.reader.read_bits(8)? as u8;
                try_push(bytes, b)?;
            }
        }
        Ok(())
    }

    pub(super) fn read_text_payload(
        &mut self,
        simple_type: crate::infoset::DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<(String, Vec<u8>, bool)> {
        let eff_unit_bits = self.eff_encoding_unit_bits(props);
        let eff_char_bits = self.eff_encoding_char_bits(props);
        let (is_utf8, is_utf16, is_utf16_be, is_utf32, default_char_bits) = {
            let enc = self.eff_encoding_ref(props);
            self.check_mandatory_alignment(enc)?;
            (
                *enc == crate::encoding::EncodingKind::Utf8,
                matches!(
                    enc,
                    crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
                ),
                *enc == crate::encoding::EncodingKind::Utf16Be,
                matches!(
                    enc,
                    crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le
                ),
                enc.char_bits(),
            )
        };
        let raw_len = dynamic_len;
        if raw_len.is_none()
            && props.length_kind == crate::schema::ir::LengthKind::Implicit
            && simple_type == crate::infoset::DfdlSimpleType::String
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
            ));
        }
        let unit_bytes: usize = if is_utf16 {
            2
        } else if is_utf32 {
            4
        } else {
            1
        };
        let unit_bits = unit_bytes.saturating_mul(8);
        let utf16_var =
            is_utf16 && props.utf16_width() == crate::schema::ir::Utf16Width::Variable;
        let byte_len = raw_len.map(|l| match props.length_units {
            crate::schema::ir::LengthUnits::Bits => l.saturating_add(7) / 8,
            crate::schema::ir::LengthUnits::Characters => {
                l.saturating_mul(eff_unit_bits).saturating_add(7) / 8
            }
            crate::schema::ir::LengthUnits::Bytes => l,
        });
        let mut bytes = if let Some(l) = byte_len {
            Vec::with_capacity(l.min(1024))
        } else {
            Vec::new()
        };

        let eval_sep = match props.separator_prop.as_ref() {
            Some(prop) if !prop.as_constant().is_some_and(String::is_empty) => {
                Some(self.evaluate_prop_cow(prop, builder, elem_name, Some(&props.in_scope_namespaces))?)
            }
            _ => None,
        };
        let sep_str = eval_sep.as_deref();

        let eval_term = if self.suppress_own_terminator {
            None
        } else {
            match props.terminator_prop.as_ref() {
                Some(prop) if !prop.as_constant().is_some_and(String::is_empty) => {
                    Some(self.evaluate_prop_cow(prop, builder, elem_name, Some(&props.in_scope_namespaces))?)
                }
                _ => None,
            }
        };
        let term_str = eval_term.as_deref();

        let eff_trim = props.effective_trim_kind(simple_type);
        let trim_leading = matches!(
            eff_trim,
            crate::schema::ir::TextTrimKind::Head
                | crate::schema::ir::TextTrimKind::Both
                | crate::schema::ir::TextTrimKind::PadChar
        );
        let trim_trailing = matches!(
            eff_trim,
            crate::schema::ir::TextTrimKind::Tail
                | crate::schema::ir::TextTrimKind::Both
                | crate::schema::ir::TextTrimKind::PadChar
        );
        let pad_raw_str = super::pad_char_for_type(simple_type, props);
        let pad_raw_byte = crate::expr::properties::parse_raw_byte_entity(pad_raw_str);
        let pad_decoded = if pad_raw_byte.is_some() || props.escape_scheme.is_none() {
            String::new()
        } else {
            crate::expr::properties::decode_dfdl_character_entities(pad_raw_str)
        };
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

        let mut already_trimmed = false;
        let mut used_bounded_read = false;
        let mut delimited_escape_char_pair: Option<(Option<String>, Option<String>, Vec<EscapeDelimSpec>)> = None;
        let sub_byte_bits = eff_char_bits.or(default_char_bits);
        let mut raw_val_string = if let Some(cb) = sub_byte_bits {
            let (s, bounded, trimmed) = self.read_sub_byte_text_payload(&SubByteReadReq {
                cb,
                simple_type,
                props,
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
            if props.length_kind == crate::schema::ir::LengthKind::EndOfParent {
                used_bounded_read = true;
                self.read_end_of_parent_text_bytes(&mut bytes)?;
            } else if let Some(char_or_byte_len) = raw_len {
                used_bounded_read = true;
                self.read_explicit_text_bytes(props, &layout, char_or_byte_len, byte_len, &mut bytes)?;
            } else if let Some(scheme) = props.escape_scheme.as_ref().filter(|s| {
                // DFDL §13.2.1: EscapeBlock is strictly xs:string; EscapeCharacter is preserved
                // on non-string simple types for parser tolerance (e.g. assert.tdml::assertPatternMatch e9).
                simple_type == crate::infoset::DfdlSimpleType::String
                    || s.escape_kind != crate::schema::ir::EscapeKind::EscapeBlock
            }) {
                let ByteDelimitedEscapeResult {
                    already_trimmed: esc_trimmed,
                    ec_opt,
                    eec_opt,
                    escape_char_delims,
                } = self.read_byte_delimited_escaped(
                    &ByteEscapedDelimReq {
                        scheme,
                        props,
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
                if let Some(delims) = escape_char_delims {
                    delimited_escape_char_pair = Some((ec_opt, eec_opt, delims));
                }
            } else {
                self.read_byte_delimited_plain(props, &layout, sep_str, term_str, &mut bytes)?;
            }

            self.trim_and_decode_text_bytes(
                simple_type,
                props,
                &layout,
                &mut bytes,
                &mut already_trimmed,
            )?
        };

        if used_bounded_read {
            if let Some(scheme) = props.escape_scheme.as_ref().filter(|s| {
                simple_type == crate::infoset::DfdlSimpleType::String
                    || s.escape_kind != crate::schema::ir::EscapeKind::EscapeBlock
            }) {
                let (unescaped, trimmed) = self.unescape_bounded_text(
                    &raw_val_string,
                    &BoundedUnescapeReq {
                        scheme,
                        props,
                        pad_decoded: &layout.pad_decoded,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        builder,
                        elem_name,
                    },
                )?;
                raw_val_string = unescaped;
                already_trimmed = already_trimmed || trimmed;
            }
        } else if let Some((ec_opt, eec_opt, ref delim_specs)) = delimited_escape_char_pair {
            if let Some(ref scheme) = props.escape_scheme {
                let eff_enc = self.eff_encoding(props);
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
                already_trimmed = true;
            }
        }

        Ok((raw_val_string, bytes, already_trimmed))
    }

    fn read_sub_byte_text_payload(&mut self, req: &SubByteReadReq<'_>) -> DFDLResult<(String, bool, bool)> {
        let SubByteReadReq {
            cb,
            simple_type,
            props,
            layout,
            raw_len,
            builder,
            elem_name,
            sep_str,
            term_str,
        } = *req;
        let sub_byte_encoding = self.eff_encoding(props);
        let req_bo = sub_byte_encoding.required_bit_order();
        let prev_bit_order = self.reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            self.ensure_bit_order(bo)?;
        }
        let mut used_bounded_read = false;
        let mut already_trimmed = false;
        let read_res: DFDLResult<String> = (|| {
            if let Some(char_or_byte_len) = raw_len {
                used_bounded_read = true;
                let effective_units = if matches!(
                    props.length_kind,
                    crate::schema::ir::LengthKind::Pattern
                        | crate::schema::ir::LengthKind::EndOfParent
                ) {
                    crate::schema::ir::LengthUnits::Bits
                } else {
                    props.length_units
                };
                let num_chars = match effective_units {
                    crate::schema::ir::LengthUnits::Bits => {
                        char_or_byte_len.checked_div(cb).unwrap_or(0)
                    }
                    crate::schema::ir::LengthUnits::Characters => char_or_byte_len,
                    crate::schema::ir::LengthUnits::Bytes => (char_or_byte_len.saturating_mul(8))
                        .checked_div(cb)
                        .unwrap_or(0),
                };
                let mut codes: Vec<u64> = Vec::with_capacity(num_chars);
                for _ in 0..num_chars {
                    if self.reader.is_eof() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                num_chars
                            ),
                        ));
                    }
                    codes.push(self.reader.read_bits(cb)?);
                }
                let unused_bits = match effective_units {
                    crate::schema::ir::LengthUnits::Bits => {
                        char_or_byte_len.checked_rem(cb).unwrap_or(0)
                    }
                    crate::schema::ir::LengthUnits::Bytes => (char_or_byte_len.saturating_mul(8))
                        .checked_rem(cb)
                        .unwrap_or(0),
                    crate::schema::ir::LengthUnits::Characters => 0,
                };
                if unused_bits > 0 {
                    self.reader.skip_bits(unused_bits)?;
                }
                let (decoded_s, raw_trimmed) = decode_trimmed_sub_byte_codes(
                    &codes,
                    &SubByteDecodeOpts {
                        encoding: &sub_byte_encoding,
                        char_bits: cb,
                        pad_raw_byte: layout.pad_raw_byte,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        simple_type,
                        encoding_error_policy_error: props.encoding_error_policy_error,
                    },
                )?;
                already_trimmed = raw_trimmed;
                Ok(decoded_s)
            } else if let Some(scheme) = props.escape_scheme.as_ref().filter(|s| {
                simple_type == crate::infoset::DfdlSimpleType::String
                    || s.escape_kind != crate::schema::ir::EscapeKind::EscapeBlock
            }) {
                let mut s = String::new();
                already_trimmed = self.read_sub_byte_delimited_escaped(
                    &mut s,
                    &SubByteEscapedDelimReq {
                        cb,
                        sub_byte_encoding: &sub_byte_encoding,
                        scheme,
                        props,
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
                let mut codes: Vec<u64> = Vec::new();
                while !self.reader.is_eof() {
                    if let Some(sep) = sep_str {
                        if !sep.is_empty() && self.peek_literal_delimiter(sep) {
                            break;
                        }
                    }
                    if let Some(term) = term_str {
                        if !term.is_empty() && self.peek_literal_delimiter(term) {
                            break;
                        }
                    }
                    if self.peek_any_in_scope_delimiter() {
                        break;
                    }
                    if let Ok(code) = self.reader.read_bits(cb) {
                        codes.push(code);
                    } else {
                        break;
                    }
                }
                let (decoded_s, raw_trimmed) = decode_trimmed_sub_byte_codes(
                    &codes,
                    &SubByteDecodeOpts {
                        encoding: &sub_byte_encoding,
                        char_bits: cb,
                        pad_raw_byte: layout.pad_raw_byte,
                        trim_leading: layout.trim_leading,
                        trim_trailing: layout.trim_trailing,
                        simple_type,
                        encoding_error_policy_error: props.encoding_error_policy_error,
                    },
                )?;
                already_trimmed = raw_trimmed;
                Ok(decoded_s)
            }
        })();
        if switched_bo && self.alignment_bit_position().is_multiple_of(8) {
            self.reader.set_bit_order(prev_bit_order);
        }
        Ok((read_res?, used_bounded_read, already_trimmed))
    }

    fn read_end_of_parent_text_bytes(&mut self, bytes: &mut Vec<u8>) -> DFDLResult<()> {
        let avail_bits = self.reader.available_bits();
        let rem_bytes = avail_bits / 8;
        let rem_bits = avail_bits % 8;
        if rem_bytes > 0 {
            if self.reader.is_byte_aligned() {
                bytes.try_reserve_exact(rem_bytes).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: Memory allocation failed for endOfParent text scalar",
                    )
                })?;
                bytes.resize(rem_bytes, 0);
                self.reader.read_bytes(bytes)?;
            } else {
                for _ in 0..rem_bytes {
                    let b = self.reader.read_bits(8)? as u8;
                    try_push(bytes, b)?;
                }
            }
        }
        if rem_bits > 0 {
            self.reader.skip_bits(rem_bits)?;
        }
        Ok(())
    }

    fn read_explicit_text_bytes(
        &mut self,
        props: &ResolvedProperties,
        layout: &TextReadLayout,
        char_or_byte_len: usize,
        byte_len: Option<usize>,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<()> {
        if props.length_units == crate::schema::ir::LengthUnits::Characters && layout.is_utf8 {
            for _ in 0..char_or_byte_len {
                self.read_utf8_char_bytes(bytes, Some(char_or_byte_len))?;
            }
        } else if props.length_units == crate::schema::ir::LengthUnits::Characters && layout.is_utf16 {
            let is_be = layout.is_utf16_be;
            let is_variable_utf16 = props.utf16_width() == crate::schema::ir::Utf16Width::Variable;
            for _ in 0..char_or_byte_len {
                let mut pair = [0u8; 2];
                let mut got = 0usize;
                for slot in &mut pair {
                    if self.reader.available_bits() < 8 {
                        if got > 0 && !props.encoding_error_policy_error {
                            break;
                        }
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                char_or_byte_len
                            ),
                        ));
                    }
                    let b = self.reader.read_bits(8)? as u8;
                    *slot = b;
                    got = got.saturating_add(1);
                    try_push(bytes, b)?;
                }
                if is_variable_utf16 && got == 2 {
                    let u1 = if is_be {
                        u16::from_be_bytes(pair)
                    } else {
                        u16::from_le_bytes(pair)
                    };
                    if (0xD800..=0xDBFF).contains(&u1) && self.reader.available_bits() >= 16 {
                        let cp = self.reader.checkpoint();
                        let b2 = self.reader.read_bits(8)? as u8;
                        let b3 = self.reader.read_bits(8)? as u8;
                        let u2 = if is_be {
                            u16::from_be_bytes([b2, b3])
                        } else {
                            u16::from_le_bytes([b2, b3])
                        };
                        if (0xDC00..=0xDFFF).contains(&u2) {
                            try_push(bytes, b2)?;
                            try_push(bytes, b3)?;
                        } else {
                            let _ = self.reader.rollback(cp);
                        }
                    }
                }
            }
        } else if props.length_units == crate::schema::ir::LengthUnits::Characters && layout.is_utf32 {
            for _ in 0..char_or_byte_len {
                let mut got = 0usize;
                for _ in 0..4 {
                    if self.reader.available_bits() < 8 {
                        if got > 0 && !props.encoding_error_policy_error {
                            break;
                        }
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                char_or_byte_len
                            ),
                        ));
                    }
                    let b = self.reader.read_bits(8)? as u8;
                    got = got.saturating_add(1);
                    try_push(bytes, b)?;
                }
            }
        } else if props.length_units == crate::schema::ir::LengthUnits::Bits {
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
            let full_bytes = char_or_byte_len / 8;
            let rem_bits = char_or_byte_len % 8;
            for _ in 0..full_bytes {
                let b = self.reader.read_bits(8)? as u8;
                try_push(bytes, b)?;
            }
            if rem_bits > 0 {
                self.reader.skip_bits(rem_bits)?;
            }
        } else if let Some(len) = byte_len {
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
                bytes.try_reserve_exact(len).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: Memory allocation failed for explicit length text scalar",
                    )
                })?;
                bytes.resize(len, 0);
                self.reader.read_bytes(bytes)?;
            } else {
                for _ in 0..len {
                    if self.reader.is_eof() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                char_or_byte_len
                            ),
                        ));
                    }
                    let b = self.reader.read_bits(8)? as u8;
                    try_push(bytes, b)?;
                }
            }
        }
        Ok(())
    }

    fn read_byte_delimited_plain(
        &mut self,
        props: &ResolvedProperties,
        layout: &TextReadLayout,
        sep_str: Option<&str>,
        term_str: Option<&str>,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<()> {
        if let Some(stop_table) = (layout.unit_bytes == 1)
            .then(|| self.build_ascii_stop_table(sep_str, term_str))
            .flatten()
        {
            while !self.reader.is_eof() {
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
                            if let Some(prefix) = slice.get(..stop_idx) {
                                if !prefix.is_empty() {
                                    try_extend_from_slice(bytes, prefix)?;
                                    self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                }
                            }
                            if self.is_at_any_simple_ascii_delimiter(sep_str, term_str) {
                                break;
                            }
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                            continue;
                        }
                        try_extend_from_slice(bytes, slice)?;
                        self.reader.skip_bits(slice.len().saturating_mul(8))?;
                        continue;
                    }
                }

                if self.is_at_any_simple_ascii_delimiter(sep_str, term_str) {
                    break;
                }
                if self.reader.available_bits() < 8 {
                    break;
                }
                let b = self.reader.read_bits(8)? as u8;
                try_push(bytes, b)?;
            }
        } else {
            let eff_delim_enc = self.eff_encoding(props);
            let compiled_sep = sep_str
                .filter(|s| !s.is_empty())
                .and_then(|s| crate::schema::ir::CompiledDelimiter::compile(s, &eff_delim_enc));
            let compiled_term = term_str
                .filter(|t| !t.is_empty())
                .and_then(|t| crate::schema::ir::CompiledDelimiter::compile(t, &eff_delim_enc));
            let sep_compiled_ok = sep_str.is_none_or(|s| s.is_empty() || compiled_sep.is_some());
            let term_compiled_ok = term_str.is_none_or(|t| t.is_empty() || compiled_term.is_some());
            if let Some(stop_table) = (layout.unit_bytes == 1 && sep_compiled_ok && term_compiled_ok)
                .then(|| {
                    self.build_compiled_stop_table(
                        compiled_sep.as_ref(),
                        compiled_term.as_ref(),
                        layout.is_utf8,
                    )
                })
                .flatten()
            {
                while !self.reader.is_eof() {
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
                                if let Some(prefix) = slice.get(..stop_idx) {
                                    if !prefix.is_empty() {
                                        try_extend_from_slice(bytes, prefix)?;
                                        self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                    }
                                }
                                if self.is_at_any_compiled_delimiter(
                                    compiled_sep.as_ref(),
                                    compiled_term.as_ref(),
                                ) {
                                    break;
                                }
                                if self.reader.available_bits() < layout.unit_bits {
                                    let tail_bytes = self.reader.available_bits() / 8;
                                    for _ in 0..tail_bytes {
                                        let b = self.reader.read_bits(8)? as u8;
                                        try_push(bytes, b)?;
                                    }
                                    break;
                                }
                                self.read_one_delimited_char_unit(
                                    layout.is_utf8,
                                    layout.utf16_var,
                                    layout.is_utf16_be,
                                    layout.unit_bytes,
                                    bytes,
                                )?;
                                continue;
                            }
                            try_extend_from_slice(bytes, slice)?;
                            self.reader.skip_bits(slice.len().saturating_mul(8))?;
                            continue;
                        }
                    }

                    if self.is_at_any_compiled_delimiter(
                        compiled_sep.as_ref(),
                        compiled_term.as_ref(),
                    ) {
                        break;
                    }
                    if self.reader.available_bits() < layout.unit_bits {
                        let tail_bytes = self.reader.available_bits() / 8;
                        for _ in 0..tail_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                        break;
                    }
                    self.read_one_delimited_char_unit(
                        layout.is_utf8,
                        layout.utf16_var,
                        layout.is_utf16_be,
                        layout.unit_bytes,
                        bytes,
                    )?;
                }
            } else {
                while !self.reader.is_eof() {
                    if self.is_at_any_compiled_delimiter(compiled_sep.as_ref(), compiled_term.as_ref())
                    {
                        break;
                    }
                    if self.reader.available_bits() < layout.unit_bits {
                        let tail_bytes = self.reader.available_bits() / 8;
                        for _ in 0..tail_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                        break;
                    }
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

    fn trim_and_decode_text_bytes(
        &self,
        simple_type: crate::infoset::DfdlSimpleType,
        props: &ResolvedProperties,
        layout: &TextReadLayout,
        bytes: &mut Vec<u8>,
        already_trimmed: &mut bool,
    ) -> DFDLResult<String> {
        let eff_enc = self.eff_encoding_ref(props);
        if let Some(rb) = layout.pad_raw_byte {
            crate::kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
            if !*already_trimmed {
                let orig_non_empty = !bytes.is_empty();
                let start = if layout.trim_leading {
                    bytes.iter().position(|&b| b != rb).unwrap_or(bytes.len())
                } else {
                    0
                };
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
                if simple_type.is_numeric()
                    && orig_non_empty
                    && crate::encoding::decode_text_bytes(&[rb], eff_enc).is_ok_and(|d| d == "0")
                    && start >= end
                {
                    *bytes = alloc::vec![rb];
                } else {
                    *bytes = bytes.get(start..end).unwrap_or(&[]).to_vec();
                }
                *already_trimmed = true;
            }
        }
        if simple_type != crate::infoset::DfdlSimpleType::HexBinary
            && *eff_enc == crate::encoding::EncodingKind::Utf8
        {
            let owned = core::mem::take(bytes);
            return match alloc::string::String::from_utf8(owned) {
                Ok(s) => Ok(s),
                Err(e) => {
                    if props.encoding_error_policy_error {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                                eff_enc
                            ),
                        ));
                    }
                    crate::encoding::decode_text_bytes(e.as_bytes(), eff_enc)
                }
            };
        }
        if props.encoding_error_policy_error && crate::encoding::has_malformed_input(bytes, eff_enc) {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                    eff_enc
                ),
            ));
        }
        crate::encoding::decode_text_bytes(bytes, eff_enc)
    }
}
