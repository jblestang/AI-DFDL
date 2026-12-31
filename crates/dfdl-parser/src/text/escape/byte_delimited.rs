//! Byte-delimited escaped scanning, bounded unescape, and escape-conflict validation.

use super::*;

impl<'a> ParserEngine<'a> {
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
    pub(in crate::text) fn read_byte_delimited_escaped(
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
    pub(in crate::text) fn unescape_bounded_text(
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
pub(in crate::text) fn unescape_escape_character_text(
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
pub(super) fn validate_escape_delim_conflicts(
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
pub(super) fn decode_sub_byte_with_policy(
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
