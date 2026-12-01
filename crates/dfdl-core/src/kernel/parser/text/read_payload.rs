//! Raw text byte/character extraction (fixed-length, delimited, and escape-scheme framing).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::io::bitstream::BitReader;
use crate::io::traits::{BitOrder, ByteSource};
use crate::schema::ir::ResolvedProperties;
use crate::util::{try_extend_from_slice, try_push};

use super::super::ParserEngine;

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    pub(super) fn read_text_payload(
        &mut self,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<(String, Vec<u8>)> {
        let eff_unit_bits = self.eff_encoding_unit_bits(props);
        let eff_char_bits = self.eff_encoding_char_bits(props);
        let (is_utf8, is_utf16, is_utf32, default_char_bits) = {
            let enc = self.eff_encoding_ref(props);
            self.check_mandatory_alignment(enc)?;
            (
                *enc == crate::encoding::EncodingKind::Utf8,
                matches!(
                    enc,
                    crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
                ),
                matches!(
                    enc,
                    crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le
                ),
                enc.char_bits(),
            )
        };
        let raw_len = dynamic_len;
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

        let eval_term = match props.terminator_prop.as_ref() {
            Some(prop) if !prop.as_constant().is_some_and(String::is_empty) => {
                Some(self.evaluate_prop_cow(prop, builder, elem_name, Some(&props.in_scope_namespaces))?)
            }
            _ => None,
        };
        let term_str = eval_term.as_deref();

        let sub_byte_bits = eff_char_bits.or(default_char_bits);
        let raw_val_string = if let Some(cb) = sub_byte_bits {
            let sub_byte_encoding = self.eff_encoding(props);
            let force_msbf = sub_byte_encoding.is_inherently_msbf();
            let prev_bit_order = self.reader.bit_order();
            if force_msbf {
                self.reader
                    .set_bit_order(crate::io::traits::BitOrder::MostSignificantBitFirst);
            }
            let read_res: DFDLResult<String> = (|| {
                let mut s = String::new();
                if let Some(char_or_byte_len) = raw_len {
                    let num_chars = match props.length_units {
                        crate::schema::ir::LengthUnits::Bits => {
                            char_or_byte_len.checked_div(cb).unwrap_or(0)
                        }
                        crate::schema::ir::LengthUnits::Characters => char_or_byte_len,
                        crate::schema::ir::LengthUnits::Bytes => (char_or_byte_len.saturating_mul(8))
                            .checked_div(cb)
                            .unwrap_or(0),
                    };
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
                        let code = self.reader.read_bits(cb)?;
                        let ch = crate::encoding::decode_sub_byte_char(code, &sub_byte_encoding);
                        s.push(ch);
                    }
                } else {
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
                            let ch = crate::encoding::decode_sub_byte_char(code, &sub_byte_encoding);
                            s.push(ch);
                        } else {
                            break;
                        }
                    }
                }
                Ok(s)
            })();
            if force_msbf {
                self.reader.set_bit_order(prev_bit_order);
            }
            read_res?
        } else {
            if let Some(char_or_byte_len) = raw_len {
                if props.length_units == crate::schema::ir::LengthUnits::Characters
                    && is_utf8
                {
                    for _ in 0..char_or_byte_len {
                        self.read_utf8_char_bytes(&mut bytes, Some(char_or_byte_len))?;
                    }
                } else if props.length_units == crate::schema::ir::LengthUnits::Characters
                    && is_utf16
                {
                    for _ in 0..char_or_byte_len {
                        for _ in 0..2 {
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
                            try_push(&mut bytes, b)?;
                        }
                    }
                } else if props.length_units == crate::schema::ir::LengthUnits::Characters
                    && is_utf32
                {
                    for _ in 0..char_or_byte_len {
                        for _ in 0..4 {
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
                            try_push(&mut bytes, b)?;
                        }
                    }
                } else if props.length_units == crate::schema::ir::LengthUnits::Bits {
                    let mut bits_left = char_or_byte_len;
                    while bits_left > 0 {
                        let chunk = bits_left.min(8);
                        if self.reader.is_eof() {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                                    char_or_byte_len
                                ),
                            ));
                        }
                        let val = self.reader.read_bits(chunk)? as u8;
                        let shift = 8usize.saturating_sub(chunk);
                        let byte_val = if chunk < 8
                            && self.reader.bit_order() == BitOrder::MostSignificantBitFirst
                        {
                            val.checked_shl(shift as u32).unwrap_or(0)
                        } else {
                            val
                        };
                        try_push(&mut bytes, byte_val)?;
                        bits_left = bits_left.saturating_sub(chunk);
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
                        ));
                    }
                    if self.reader.is_byte_aligned() {
                        bytes.try_reserve_exact(len).map_err(|_| {
                            DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Implementation Limit: Memory allocation failed for explicit length text scalar",
                            )
                        })?;
                        bytes.resize(len, 0);
                        self.reader.read_bytes(&mut bytes)?;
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
                            try_push(&mut bytes, b)?;
                        }
                    }
                }
            } else if let Some(ref scheme) = props.escape_scheme {
                let peek_bytes = |reader: &mut BitReader<S>, target: &[u8]| -> bool {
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
                    let _ = reader.rollback(cp);
                    true
                };

                let consume_bytes = |reader: &mut BitReader<S>, count: usize| -> DFDLResult<()> {
                    for _ in 0..count {
                        let _ = reader.read_bits(8)?;
                    }
                    Ok(())
                };

                let mut decode_scheme_prop = |raw_opt: Option<&String>| -> DFDLResult<Option<Vec<u8>>> {
                    if let Some(raw) = raw_opt {
                        let evaluated = if crate::expr::is_expression(raw) {
                            self.evaluate_property_str_at(raw, builder, elem_name)?
                        } else {
                            raw.clone()
                        };
                        let decoded = crate::expr::properties::decode_dfdl_character_entities(&evaluated);
                        Ok(Some(crate::encoding::encode_text_string(&decoded, self.eff_encoding_ref(props))))
                    } else {
                        Ok(None)
                    }
                };

                let ec_bytes_opt = decode_scheme_prop(scheme.escape_character.as_ref())?;
                let eec_bytes_opt = decode_scheme_prop(scheme.escape_escape_character.as_ref())?;
                let bs_bytes_opt = decode_scheme_prop(scheme.escape_block_start.as_ref())?;
                let be_bytes_opt = decode_scheme_prop(scheme.escape_block_end.as_ref())?;

                let extra_escaped_bytes: Vec<Vec<u8>> = {
                    let eff_enc = self.eff_encoding_ref(props);
                    scheme
                        .extra_escaped_characters
                        .iter()
                        .map(|&ch| {
                            let mut buf = [0u8; 4];
                            let ch_str = ch.encode_utf8(&mut buf);
                            crate::encoding::encode_text_string(ch_str, eff_enc)
                        })
                        .collect()
                };

                let all_delimiters: Vec<String> =
                    if scheme.escape_kind == crate::schema::ir::EscapeKind::EscapeCharacter {
                        let mut delims: Vec<String> = Vec::new();
                        if let Some(t) = term_str {
                            if !t.is_empty() {
                                let _ = try_push(&mut delims, String::from(t));
                            }
                        }
                        if let Some(s) = sep_str {
                            if !s.is_empty() {
                                let _ = try_push(&mut delims, String::from(s));
                            }
                        }
                        for d in &self.in_scope_delimiters {
                            if !d.text.is_empty() && !delims.iter().any(|existing| existing == &d.text) {
                                let _ = try_push(&mut delims, d.text.clone());
                            }
                        }
                        delims
                    } else {
                        Vec::new()
                    };

                match scheme.escape_kind {
                    crate::schema::ir::EscapeKind::EscapeBlock => {
                        let bs_bytes = bs_bytes_opt.as_deref().unwrap_or(&[]);
                        let be_bytes = be_bytes_opt.as_deref().unwrap_or(&[]);
                        let is_block = !bs_bytes.is_empty() && peek_bytes(self.reader, bs_bytes);

                        if is_block {
                            consume_bytes(self.reader, bs_bytes.len())?;
                            loop {
                                if self.reader.is_eof() {
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::Parse,
                                        "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                                    ));
                                }

                                if let Some(ref eec_bytes) = eec_bytes_opt {
                                    if !eec_bytes.is_empty() && peek_bytes(self.reader, eec_bytes) {
                                        let cp = self.reader.checkpoint();
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        if !be_bytes.is_empty() && peek_bytes(self.reader, be_bytes) {
                                            consume_bytes(self.reader, be_bytes.len())?;
                                            for b in be_bytes {
                                                try_push(&mut bytes, *b)?;
                                            }
                                            continue;
                                        } else {
                                            let _ = self.reader.rollback(cp);
                                            consume_bytes(self.reader, eec_bytes.len())?;
                                            for b in eec_bytes {
                                                try_push(&mut bytes, *b)?;
                                            }
                                            continue;
                                        }
                                    }
                                }

                                if !be_bytes.is_empty() && peek_bytes(self.reader, be_bytes) {
                                    consume_bytes(self.reader, be_bytes.len())?;
                                    break;
                                }

                                let b = self.reader.read_bits(8)? as u8;
                                try_push(&mut bytes, b)?;
                            }
                        }

                        while !self.reader.is_eof() {
                            if self.is_at_any_active_delimiter(sep_str, term_str) {
                                break;
                            }
                            if self.reader.available_bits() < 8 {
                                break;
                            }

                            let b = self.reader.read_bits(8)? as u8;
                            try_push(&mut bytes, b)?;
                        }
                    }
                    crate::schema::ir::EscapeKind::EscapeCharacter => {
                        let ec_bytes = ec_bytes_opt.as_deref().unwrap_or(&[]);
                        let eec_bytes_opt = eec_bytes_opt.as_deref();

                        // Precompute escape character stop table for slice fast path
                        let stop_table_opt = self.build_ascii_stop_table(sep_str, term_str);
                        let mut ec_stop_table = stop_table_opt;
                        if let Some(ref mut tbl) = ec_stop_table {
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
                            if let Some(ref tbl) = ec_stop_table {
                                let rem = self.reader.remaining_bytes();
                                if rem > 0 {
                                    if let Some(slice) = self.reader.peek_bytes(rem.min(4096)) {
                                        let run_len = slice
                                            .iter()
                                            .position(|&b| tbl.get(b as usize).copied().unwrap_or(false))
                                            .unwrap_or(slice.len());
                                        if run_len > 0 {
                                            if let Some(prefix) = slice.get(..run_len) {
                                                try_extend_from_slice(&mut bytes, prefix)?;
                                                self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                                continue;
                                            }
                                        }
                                    }
                                }
                            }
                            // 1. Check if escapeEscapeCharacter matches (DFDL Appendix A §31.2: eec only escapes ec).
                            if let Some(eec_bytes) = eec_bytes_opt {
                                if !eec_bytes.is_empty() && peek_bytes(self.reader, eec_bytes) {
                                    let cp = self.reader.checkpoint();
                                    consume_bytes(self.reader, eec_bytes.len())?;
                                    if !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes) {
                                        consume_bytes(self.reader, ec_bytes.len())?;
                                        for b in ec_bytes {
                                            try_push(&mut bytes, *b)?;
                                        }
                                        continue;
                                    } else if eec_bytes == ec_bytes {
                                        // When eec == ec and ec does not follow, this character is escapeCharacter,
                                        // NOT an unescaped eec data character. Roll back so step 2 handles it as escapeCharacter.
                                        let _ = self.reader.rollback(cp);
                                    } else {
                                        let _ = self.reader.rollback(cp);
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        for b in eec_bytes {
                                            try_push(&mut bytes, *b)?;
                                        }
                                        continue;
                                    }
                                }
                            }

                            // 2. Check if escapeCharacter matches
                            if !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes) {
                                consume_bytes(self.reader, ec_bytes.len())?;

                                // a) Escaped delimiter?
                                let mut matched_escaped_delim = None;
                                for d in &all_delimiters {
                                    if !d.is_empty() && self.peek_literal_delimiter(d) {
                                        matched_escaped_delim = Some(d.clone());
                                        break;
                                    }
                                }
                                if let Some(d) = matched_escaped_delim {
                                    let cp_d = self.reader.checkpoint();
                                    let _ = self.match_literal_delimiter(&d);
                                    let num_bits = self.reader.position().0.saturating_sub(cp_d.bit_position.0);
                                    let _ = self.reader.rollback(cp_d);
                                    for _ in 0..(num_bits / 8) {
                                        let b = self.reader.read_bits(8)? as u8;
                                        try_push(&mut bytes, b)?;
                                    }
                                    continue;
                                }

                                // b) Escaped extra character?
                                let mut matched_extra = None;
                                for extra_b in &extra_escaped_bytes {
                                    if !extra_b.is_empty() && peek_bytes(self.reader, extra_b) {
                                        matched_extra = Some(extra_b.clone());
                                        break;
                                    }
                                }
                                if let Some(extra_b) = matched_extra {
                                    consume_bytes(self.reader, extra_b.len())?;
                                    for b in &extra_b {
                                        try_push(&mut bytes, *b)?;
                                    }
                                    continue;
                                }

                                // c) If escapeEscapeCharacter is not defined and ec is followed by ec:
                                if eec_bytes_opt.is_none() && peek_bytes(self.reader, ec_bytes) {
                                    consume_bytes(self.reader, ec_bytes.len())?;
                                    for b in ec_bytes {
                                        try_push(&mut bytes, *b)?;
                                    }
                                    continue;
                                }

                                // d) ec was NOT escaping a delimiter or extra character:
                                // In DFDL §13.2.1: ec is removed from data, and following char is data.
                                if self.reader.available_bits() >= 8 {
                                    let b = self.reader.read_bits(8)? as u8;
                                    try_push(&mut bytes, b)?;
                                    continue;
                                } else {
                                    break;
                                }
                            }

                            // 3. Unescaped in-scope delimiter check
                            if self.is_at_any_active_delimiter(sep_str, term_str) {
                                break;
                            }
                            if self.reader.available_bits() < 8 {
                                break;
                            }

                            // 4. Regular data byte
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(&mut bytes, b)?;
                        }
                    }
                }
            } else if let Some(stop_table) = self.build_ascii_stop_table(sep_str, term_str) {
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
                                        try_extend_from_slice(&mut bytes, prefix)?;
                                        self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                    }
                                }
                                if self.is_at_any_simple_ascii_delimiter(sep_str, term_str) {
                                    break;
                                }
                                let b = self.reader.read_bits(8)? as u8;
                                try_push(&mut bytes, b)?;
                                continue;
                            }
                            try_extend_from_slice(&mut bytes, slice)?;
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
                    try_push(&mut bytes, b)?;
                }
            } else {
                let compiled_sep = sep_str
                    .filter(|s| !s.is_empty())
                    .and_then(|s| crate::schema::ir::CompiledDelimiter::compile(s, &self.delim_encoding));
                let compiled_term = term_str
                    .filter(|t| !t.is_empty())
                    .and_then(|t| crate::schema::ir::CompiledDelimiter::compile(t, &self.delim_encoding));
                while !self.reader.is_eof() {
                    if self.is_at_any_compiled_delimiter(
                        compiled_sep.as_ref(),
                        compiled_term.as_ref(),
                    ) {
                        break;
                    }
                    if self.reader.available_bits() < 8 {
                        break;
                    }

                    let b = self.reader.read_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
            }

            let eff_enc = self.eff_encoding_ref(props);
            if props.encoding_error_policy_error
                && crate::encoding::has_malformed_input(&bytes, eff_enc)
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                        eff_enc
                    ),
                ));
            }
            crate::encoding::decode_text_bytes(&bytes, eff_enc)?
        };

        Ok((raw_val_string, bytes))
    }
}
