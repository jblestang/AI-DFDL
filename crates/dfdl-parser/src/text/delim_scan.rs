//! Delimiter lookahead scanning, 256-entry stop-byte tables, UTF-8 character framing,
//! and mandatory text alignment verification for `ParserEngine` text parsing.
//!
//! # Architecture Role
//!
//! This module serves the hot loops in `text::read_payload` and `text::escape` during
//! delimited and explicit-length text parsing:
//! - **Non-destructive lookahead**: `is_at_any_active_delimiter`,
//!   `is_at_any_simple_ascii_delimiter`, `is_at_any_compiled_delimiter`, and
//!   `peek_active_delim_bits` probe local separators/terminators together with enclosing
//!   in-scope delimiters without advancing `self.reader`.
//! - **Fast stop-byte dispatch**: `build_ascii_stop_table` and
//!   `build_compiled_stop_table` collapse all active delimiter first-byte candidates into a
//!   `[bool; 256]` lookup table so payload loops only run full multi-byte delimiter probes
//!   when the current byte can possibly start an active delimiter.
//! - **Character & alignment primitives**: `read_utf8_char_bytes` frames one UTF-8 scalar
//!   (or maximal invalid subpart) from the bitstream, and `check_mandatory_alignment`
//!   enforces `dfdl:encoding` mandatory text alignment before reading text units.
//!
//! # Key Invariants
//!
//! - Every lookahead method preserves `self.reader`'s bit position on both match and mismatch.
//! - Active delimiter sets always combine local `sep`/`term` candidates with
//!   `self.in_scope_delimiters` and unmirrored `self.in_scope_terminators`
//!   (`!d.mirrored_in_delimiters`) in innermost-first order.
//! - Stop tables are conservative over-approximations: `table[b] == false` guarantees no active
//!   delimiter begins with byte `b`, whereas `table[b] == true` requires full verification.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Mandatory Alignment for Text)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Specifying Delimiters)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimiter Scanning and Longest-Match)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::io::traits::ByteSource;
use dfdl_core::util::try_push;

use super::super::ParserEngine;

impl<'a> ParserEngine<'a> {
    /// Non-destructively checks whether any active local or enclosing delimiter matches at the
    /// current `self.reader` bit position.
    ///
    /// Evaluates local `sep_str` and `term_str` under `self.delim_encoding` and
    /// `self.delim_ignore_case` first, then falls back to `peek_any_in_scope_delimiter` across
    /// `self.in_scope_delimiters` and unmirrored `self.in_scope_terminators`.
    ///
    /// # Arguments
    ///
    /// - `sep_str`: Optional local separator specification (`""` is treated as inactive).
    /// - `term_str`: Optional local terminator specification (`""` is treated as inactive).
    ///
    /// # Returns
    ///
    /// `true` if any active delimiter matches at the cursor (leaving `self.reader` unchanged);
    /// `false` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(super) fn is_at_any_active_delimiter(
        &mut self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> bool {
        // Probe local separator; skip empty strings so inactive defaults never match.
        if let Some(sep) = sep_str {
            if !sep.is_empty() && self.peek_literal_delimiter(sep) {
                return true;
            }
        }
        // Probe local terminator under the same non-empty guard.
        if let Some(term) = term_str {
            if !term.is_empty() && self.peek_literal_delimiter(term) {
                return true;
            }
        }
        // Fall back to enclosing delimiter/terminator stacks.
        self.peek_any_in_scope_delimiter()
    }

    /// Non-destructively measures the longest match bit length across all active local and
    /// in-scope delimiters at `self.reader`'s current position.
    ///
    /// Unlike `is_at_any_active_delimiter`, this evaluates every candidate (`sep_str`,
    /// `term_str`, `self.in_scope_delimiters`, and unmirrored `self.in_scope_terminators`)
    /// instead of short-circuiting so DFDL longest-match preemption is respected when escape
    /// scanning skips an escaped delimiter atomically.
    ///
    /// # Arguments
    ///
    /// - `sep_str`: Optional local separator specification (`""` ignored).
    /// - `term_str`: Optional local terminator specification (`""` ignored).
    ///
    /// # Returns
    ///
    /// `Some(max_bits)` with the greatest matched length in bits (1-bit resolution; may be `0`
    /// for `%ES;`), or `None` if no active delimiter matches at the cursor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    pub(super) fn peek_active_delim_bits(
        &mut self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> Option<usize> {
        let mut max_bits: Option<usize> = None;
        // Measure local separator match length in bits, retaining the longest match seen.
        if let Some(sep) = sep_str {
            if !sep.is_empty() {
                if let Some(bits) = Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &self.delim_scope.encoding,
                    self.delim_scope.ignore_case,
                    sep,
                ) {
                    max_bits = Some(max_bits.map_or(bits, |m| m.max(bits)));
                }
            }
        }
        // Measure local terminator match length and compare against any separator match.
        if let Some(term) = term_str {
            if !term.is_empty() {
                if let Some(bits) = Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &self.delim_scope.encoding,
                    self.delim_scope.ignore_case,
                    term,
                ) {
                    max_bits = Some(max_bits.map_or(bits, |m| m.max(bits)));
                }
            }
        }
        // Reborrow `self.reader` separately so we can iterate `self`'s delimiter stacks cleanly.
        let reader = &mut *self.reader;
        // Probe enclosing delimiters innermost-first, plus unmirrored enclosing terminators;
        // mirrored terminators are already represented in `in_scope_delimiters`.
        for d in self.delim_scope.in_scope_delimiters.iter().rev().chain(
            self.delim_scope.in_scope_terminators
                .iter()
                .rev()
                .filter(|d| !d.mirrored_in_delimiters),
        ) {
            // Dispatch to pre-compiled matcher when available, preserving each scope's encoding/case.
            if let Some(bits) = match d.compiled {
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    reader,
                    &d.encoding,
                    d.ignore_case,
                    compiled,
                ),
                None => Self::peek_literal_delimiter_bits_on(
                    reader,
                    &d.encoding,
                    d.ignore_case,
                    &d.text,
                ),
            } {
                max_bits = Some(max_bits.map_or(bits, |m| m.max(bits)));
            }
        }
        max_bits
    }

    /// Non-destructively peeks a simple literal ASCII delimiter from `reader` without heap
    /// allocation.
    ///
    /// Uses `reader.peek_bytes` for a zero-copy slice comparison when `reader` can expose
    /// contiguous bytes, and falls back to checkpointed 8-bit reads when crossing streaming
    /// chunk boundaries or sub-byte alignments.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the candidate delimiter start (cursor always restored).
    /// - `delim`: Simple literal ASCII/UTF-8 delimiter string (no DFDL entities or alternatives).
    /// - `ignore_case`: Whether ASCII case-insensitive comparison (`dfdl:ignoreCase`) applies.
    ///
    /// # Returns
    ///
    /// `true` if `delim` is non-empty and matches the next `delim.len()` bytes; `false` on empty
    /// `delim`, premature EOF, or mismatch.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    #[inline]
    pub(super) fn peek_simple_ascii_delimiter_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim: &str,
        ignore_case: bool,
    ) -> bool {
        // Guard against empty strings so inactive delimiters never report a zero-byte match.
        if delim.is_empty() {
            return false;
        }
        let target = delim.as_bytes();
        // Fast path: direct contiguous slice inspection without checkpointing or bit reads.
        if let Some(slice) = reader.peek_bytes(target.len()) {
            // Fewer bytes than `target.len()` means EOF was hit before the full delimiter.
            if slice.len() < target.len() {
                return false;
            }
            return if ignore_case {
                slice.eq_ignore_ascii_case(target)
            } else {
                slice == target
            };
        }
        // Streaming / unaligned fallback: probe byte-by-byte and always restore `cp`.
        let cp = reader.checkpoint();
        let mut ok = true;
        for &expected in target {
            match reader.read_bits(8) {
                Ok(b) if ignore_case && (b as u8).eq_ignore_ascii_case(&expected) => {}
                Ok(b) if !ignore_case && (b as u8) == expected => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        let _ = reader.rollback(cp);
        ok
    }

    /// Non-destructively checks all active simple literal ASCII separators, terminators, and
    /// in-scope delimiters with zero heap allocations.
    ///
    /// Intended exclusively for the fast path guarded by `build_ascii_stop_table`, where every
    /// active delimiter has already been verified to be a simple 7-bit ASCII literal in an
    /// ASCII-superset encoding.
    ///
    /// # Arguments
    ///
    /// - `sep_str`: Optional local separator literal (`""` ignored).
    /// - `term_str`: Optional local terminator literal (`""` ignored).
    ///
    /// # Returns
    ///
    /// `true` if `sep_str`, `term_str`, or any enclosing entry in `in_scope_delimiters` or
    /// unmirrored `in_scope_terminators` matches at `self.reader`; `false` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    #[inline]
    pub(super) fn is_at_any_simple_ascii_delimiter(
        &mut self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> bool {
        // Check local separator literal first.
        if let Some(sep) = sep_str {
            if Self::peek_simple_ascii_delimiter_on(self.reader, sep, self.delim_scope.ignore_case) {
                return true;
            }
        }
        // Check local terminator literal second.
        if let Some(term) = term_str {
            if Self::peek_simple_ascii_delimiter_on(self.reader, term, self.delim_scope.ignore_case) {
                return true;
            }
        }
        // Reborrow `self.reader` to scan enclosing stacks innermost-first without borrowing `self`.
        let reader = &mut *self.reader;
        self.delim_scope.in_scope_delimiters
            .iter()
            .rev()
            .chain(
                self.delim_scope.in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            )
            .any(|d| Self::peek_simple_ascii_delimiter_on(reader, &d.text, d.ignore_case))
    }

    /// Non-destructively checks whether any pre-compiled local delimiter or enclosing in-scope
    /// delimiter matches at `self.reader`'s current bit position.
    ///
    /// Probes `compiled_sep` and `compiled_term` with `peek_compiled_delimiter_bits_on` under
    /// `self.delim_encoding` and `self.delim_ignore_case`, then delegates enclosing checks to
    /// `peek_any_in_scope_delimiter`.
    ///
    /// # Arguments
    ///
    /// - `compiled_sep`: Optional pre-compiled local separator (`CompiledDelimiter`).
    /// - `compiled_term`: Optional pre-compiled local terminator (`CompiledDelimiter`).
    ///
    /// # Returns
    ///
    /// `true` if any active compiled or enclosing delimiter matches at the cursor; `false`
    /// otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(super) fn is_at_any_compiled_delimiter(
        &mut self,
        compiled_sep: Option<&dfdl_sir::semantic::CompiledDelimiter>,
        compiled_term: Option<&dfdl_sir::semantic::CompiledDelimiter>,
    ) -> bool {
        // Probe pre-compiled local separator tokens/bytes.
        if let Some(sep) = compiled_sep {
            if Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &self.delim_scope.encoding,
                self.delim_scope.ignore_case,
                sep,
            )
            .is_some()
            {
                return true;
            }
        }
        // Probe pre-compiled local terminator tokens/bytes.
        if let Some(term) = compiled_term {
            if Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &self.delim_scope.encoding,
                self.delim_scope.ignore_case,
                term,
            )
            .is_some()
            {
                return true;
            }
        }
        // Fall back to enclosing in-scope delimiter/terminator stacks.
        self.peek_any_in_scope_delimiter()
    }

    /// Marks `byte` (and its ASCII case counterparts when `ignore_case` is `true`) as a
    /// potential delimiter start byte in a 256-entry stop table.
    ///
    /// # Arguments
    ///
    /// - `table`: 256-element byte-indexed stop lookup table (`true` triggers delimiter check).
    /// - `byte`: First raw byte (`0..=255`) of a delimiter alternative.
    /// - `ignore_case`: Whether ASCII lowercase and uppercase variants must also be marked.
    fn mark_delimiter_stop_byte(table: &mut [bool; 256], byte: u8, ignore_case: bool) {
        if let Some(slot) = table.get_mut(byte as usize) {
            *slot = true;
        }
        // Also flag opposite ASCII cases so case-insensitive delimiters are never skipped.
        if ignore_case {
            if let Some(slot) = table.get_mut(byte.to_ascii_lowercase() as usize) {
                *slot = true;
            }
            if let Some(slot) = table.get_mut(byte.to_ascii_uppercase() as usize) {
                *slot = true;
            }
        }
    }

    /// Builds a 256-entry first-byte stop table when `self.reader` is byte-aligned and every
    /// active delimiter is a simple 7-bit ASCII literal in an ASCII-superset encoding.
    ///
    /// # Arguments
    ///
    /// - `sep_str`: Optional local separator string (`""` ignored).
    /// - `term_str`: Optional local terminator string (`""` ignored).
    ///
    /// # Returns
    ///
    /// `Some(table)` where `table[b]` is `true` iff byte `b` can begin at least one active
    /// simple ASCII delimiter, or `None` if unaligned, non-ASCII-superset, or if any active
    /// delimiter uses DFDL entities, multiple alternatives, or non-ASCII characters.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    pub(super) fn build_ascii_stop_table(
        &self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> Option<[bool; 256]> {
        // Byte-aligned reader and ASCII-superset encoding are required for 1-byte stop indexing.
        if !self.reader.is_byte_aligned() || !self.delim_scope.encoding.is_ascii_superset() {
            return None;
        }

        let mut table = [false; 256];
        // Validate and register first bytes for active local separator and terminator literals.
        for s in [sep_str, term_str].into_iter().flatten() {
            if !s.is_empty() {
                if !Self::is_simple_ascii_delimiter(s) || !s.is_ascii() {
                    return None;
                }
                if let Some(&b0) = s.as_bytes().first() {
                    Self::mark_delimiter_stop_byte(&mut table, b0, self.delim_scope.ignore_case);
                }
            }
        }
        // Validate and register first bytes for all enclosing delimiters and unmirrored terminators.
        for delim in self.delim_scope.in_scope_delimiters.iter().chain(
            self.delim_scope.in_scope_terminators
                .iter()
                .filter(|d| !d.mirrored_in_delimiters),
        ) {
            if !delim.text.is_empty() {
                // Any non-ASCII-superset scope or entity-bearing delimiter disables the ASCII fast path.
                if !delim.encoding.is_ascii_superset()
                    || !Self::is_simple_ascii_delimiter(&delim.text)
                    || !delim.text.is_ascii()
                {
                    return None;
                }
                if let Some(&b0) = delim.text.as_bytes().first() {
                    Self::mark_delimiter_stop_byte(&mut table, b0, delim.ignore_case);
                }
            }
        }
        Some(table)
    }

    /// Populates `table` with every possible leading byte of `compiled`'s alternatives under
    /// `EncodingKind::Utf8` or `EncodingKind::Ascii`.
    ///
    /// Inspects only the first `CompiledDelimToken` of each alternative. Returns `false` if the
    /// encoding is not UTF-8/ASCII, `compiled` has no alternatives, or any alternative starts with
    /// an unbounded or incompatible token (such as `%ES;`, `%WSP;`, `%WSP+;`, `%WSP*;`,
    /// non-ASCII bytes under `ignore_case`, or a UTF-8 continuation byte while scanning a UTF-8
    /// payload character-by-character).
    ///
    /// # Arguments
    ///
    /// - `table`: Mutable 256-entry stop-byte table to update in place.
    /// - `compiled`: Pre-compiled delimiter alternative list (`CompiledDelimiter`).
    /// - `enc`: Encoding associated with `compiled`.
    /// - `ignore_case`: Whether ASCII case-folding applies (`dfdl:ignoreCase`).
    /// - `is_utf8_payload`: `true` when the caller scans UTF-8 scalars atomically via
    ///   `read_utf8_char_bytes` and only checks the stop table on scalar lead bytes.
    ///
    /// # Returns
    ///
    /// `true` if every alternative's leading byte set was safely added to `table`; `false` if the
    /// caller must fall back to full per-unit delimiter probing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    fn mark_compiled_delimiter_stop_bytes(
        table: &mut [bool; 256],
        compiled: &dfdl_sir::semantic::CompiledDelimiter,
        enc: &dfdl_core::encoding::EncodingKind,
        ignore_case: bool,
        is_utf8_payload: bool,
    ) -> bool {
        use dfdl_sir::semantic::{CompiledDelimToken, DelimToken};
        // Only single-byte / UTF-8-lead-byte encodings map cleanly onto the 256-byte stop table.
        if !matches!(
            enc,
            dfdl_core::encoding::EncodingKind::Utf8 | dfdl_core::encoding::EncodingKind::Ascii
        ) || compiled.alternatives.is_empty()
        {
            return false;
        }
        // Every alternative must contribute a statically known leading byte.
        for alt in &compiled.alternatives {
            match alt.first() {
                Some(CompiledDelimToken::PreEncodedBytes(b)) => {
                    let Some(&b0) = b.first() else {
                        return false;
                    };
                    // Non-ASCII Unicode case folding cannot be represented via ASCII case pairs alone.
                    if ignore_case && !b.is_ascii() {
                        return false;
                    }
                    // When scanning full UTF-8 scalars, a delimiter starting with a continuation
                    // byte (`0x80..=0xBF`) would never align with a scalar lead byte check.
                    if is_utf8_payload && b0 >= 0x80 && (b0 & 0xC0) == 0x80 {
                        return false;
                    }
                    Self::mark_delimiter_stop_byte(table, b0, ignore_case);
                }
                // `%NL;` matches CR, LF, CRLF, and under UTF-8 also NEL (U+0085 -> `0xC2 0x85`)
                // and Line Separator (U+2028 -> `0xE2 0x80 0xA8`).
                Some(CompiledDelimToken::Control(DelimToken::NL)) => {
                    Self::mark_delimiter_stop_byte(table, b'\r', false);
                    Self::mark_delimiter_stop_byte(table, b'\n', false);
                    if *enc == dfdl_core::encoding::EncodingKind::Utf8 {
                        Self::mark_delimiter_stop_byte(table, 0xC2, false);
                        Self::mark_delimiter_stop_byte(table, 0xE2, false);
                    }
                }
                // Single-byte C0 control entities (`%CR;`, `%LF;`, `%SP;`, `%HT;`, `%NUL;`, `%FF;`, `%VT;`).
                Some(CompiledDelimToken::Control(DelimToken::CR)) => {
                    Self::mark_delimiter_stop_byte(table, b'\r', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::LF)) => {
                    Self::mark_delimiter_stop_byte(table, b'\n', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::SP)) => {
                    Self::mark_delimiter_stop_byte(table, b' ', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::HT)) => {
                    Self::mark_delimiter_stop_byte(table, b'\t', false);
                }
                Some(CompiledDelimToken::Control(DelimToken::NUL)) => {
                    Self::mark_delimiter_stop_byte(table, 0, false);
                }
                Some(CompiledDelimToken::Control(DelimToken::FF)) => {
                    Self::mark_delimiter_stop_byte(table, 0x0C, false);
                }
                Some(CompiledDelimToken::Control(DelimToken::VT)) => {
                    Self::mark_delimiter_stop_byte(table, 0x0B, false);
                }
                // Raw byte entities `%#rXX;`: only safe under `is_utf8_payload` if ASCII (`< 0x80`).
                Some(CompiledDelimToken::Control(DelimToken::RawByte(rb)))
                    if !is_utf8_payload || *rb < 0x80 =>
                {
                    Self::mark_delimiter_stop_byte(table, *rb, false);
                }
                // Numeric character refs `%#N;` / `%#xN;`: ASCII code points map directly to 1 byte.
                Some(CompiledDelimToken::Control(DelimToken::CharRef(v))) if *v < 0x80 => {
                    Self::mark_delimiter_stop_byte(table, *v as u8, ignore_case);
                }
                // `%ES;`, `%WSP*;`, `%WSP+;`, `%WSP;`, non-ASCII char refs, or unmatchable tokens
                // cannot be gated by a single leading byte.
                _ => return false,
            }
        }
        true
    }

    /// Builds a 256-entry first-byte stop table for pre-compiled UTF-8/ASCII delimiters
    /// (including `%NL;`, fixed control entities, and multi-alternative literals).
    ///
    /// # Arguments
    ///
    /// - `compiled_sep`: Optional pre-compiled local separator (`CompiledDelimiter`).
    /// - `compiled_term`: Optional pre-compiled local terminator (`CompiledDelimiter`).
    /// - `is_utf8_payload`: `true` when the payload scan decodes whole UTF-8 scalars and checks
    ///   the stop table only on scalar start bytes.
    ///
    /// # Returns
    ///
    /// `Some(table)` when `self.reader` is byte-aligned, `self.delim_encoding` is `Utf8` or
    /// `Ascii`, every non-empty in-scope delimiter carries a `CompiledDelimiter`, and all
    /// alternatives can be represented in `table`; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(super) fn build_compiled_stop_table(
        &self,
        compiled_sep: Option<&dfdl_sir::semantic::CompiledDelimiter>,
        compiled_term: Option<&dfdl_sir::semantic::CompiledDelimiter>,
        is_utf8_payload: bool,
    ) -> Option<[bool; 256]> {
        // Require byte alignment and UTF-8/ASCII delimiter encoding before indexing bytes.
        if !self.reader.is_byte_aligned()
            || !matches!(
                self.delim_scope.encoding,
                dfdl_core::encoding::EncodingKind::Utf8 | dfdl_core::encoding::EncodingKind::Ascii
            )
        {
            return None;
        }
        let mut table = [false; 256];
        // Populate stop bytes from local separator and terminator compiled tables.
        for compiled in [compiled_sep, compiled_term].into_iter().flatten() {
            if !Self::mark_compiled_delimiter_stop_bytes(
                &mut table,
                compiled,
                &self.delim_scope.encoding,
                self.delim_scope.ignore_case,
                is_utf8_payload,
            ) {
                return None;
            }
        }
        // Populate stop bytes from all active enclosing delimiters and unmirrored terminators.
        for delim in self.delim_scope.in_scope_delimiters.iter().chain(
            self.delim_scope.in_scope_terminators
                .iter()
                .filter(|d| !d.mirrored_in_delimiters),
        ) {
            if !delim.text.is_empty() {
                // Any uncompiled enclosing entry forces fallback to full lookahead.
                let compiled = delim.compiled.as_deref()?;
                if !Self::mark_compiled_delimiter_stop_bytes(
                    &mut table,
                    compiled,
                    &delim.encoding,
                    delim.ignore_case,
                    is_utf8_payload,
                ) {
                    return None;
                }
            }
        }
        Some(table)
    }

    /// Reads the raw bytes of one UTF-8 character (1–4 bytes) or maximal invalid subpart from
    /// `self.reader` and appends them to `bytes`.
    ///
    /// Expects `self.reader` to be positioned on a byte boundary (verified by callers via
    /// `check_mandatory_alignment`). If a multi-byte lead byte is followed by fewer than the
    /// expected valid continuation bytes (or EOF), stops at the maximal invalid subpart and
    /// rewinds before the offending byte so subsequent reads treat it as a fresh character.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Output byte buffer to append the framed character bytes into.
    /// - `needed_len`: Optional target character count (used only to enrich the EOF diagnostic
    ///   when parsing explicit-length text scalars).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `self.reader` is already at EOF before reading the lead
    /// byte, or propagates reader/allocation errors from `read_bits` and `try_push`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Character Encoding)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Explicit Length Text)
    pub(crate) fn read_utf8_char_bytes(
        &mut self,
        bytes: &mut Vec<u8>,
        needed_len: Option<usize>,
    ) -> DFDLResult<()> {
        // Construct an explicit-length-aware EOF diagnostic lazily only when EOF is hit.
        let eof_err = || {
            if let Some(n) = needed_len {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Insufficient text data for explicit length scalar (needed {})",
                        n
                    ),
                )
            } else {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Insufficient text data for explicit length scalar",
                )
            }
        };
        if self.reader.is_eof() {
            return Err(eof_err());
        }
        // Consume and push the mandatory leading byte first.
        let lead = self.reader.read_bits(8)? as u8;
        try_push(bytes, lead)?;
        // Determine expected continuation count from the UTF-8 lead-byte prefix; stray
        // continuation bytes (`0x80..=0xBF`) and `0xF5..=0xFF` terminate as 1-byte subparts.
        let extra = match lead {
            0x00..=0x7F => 0,
            0xC0..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => 0,
        };
        // Read up to `extra` continuation bytes while enforcing UTF-8 maximal-subpart bounds.
        for pos in 0..extra {
            // Truncated sequence at EOF: return what was read so far as one subpart.
            if self.reader.available_bits() < 8 {
                break;
            }
            let cp = self.reader.checkpoint();
            let b = self.reader.read_bits(8)? as u8;
            // First continuation byte has narrowed valid ranges for `0xE0`, `0xED`, `0xF0`, `0xF4`
            // to reject overlong encodings, UTF-16 surrogates, and code points above U+10FFFF.
            let valid_cont = if pos == 0 {
                match lead {
                    0xC0 | 0xC1 => (0x80..=0xBF).contains(&b),
                    0xE0 => (0xA0..=0xBF).contains(&b),
                    0xED => (0x80..=0x9F).contains(&b),
                    0xF0 => (0x90..=0xBF).contains(&b),
                    0xF4 => (0x80..=0x8F).contains(&b),
                    _ => (0x80..=0xBF).contains(&b),
                }
            } else {
                (0x80..=0xBF).contains(&b)
            };
            if !valid_cont {
                // Malformed UTF-8 maximal subpart: rewind so `b` begins the next character.
                let _ = self.reader.rollback(cp);
                break;
            }
            try_push(bytes, b)?;
        }
        Ok(())
    }

    /// Verifies that the current layer-relative bit position satisfies `encoding`'s mandatory
    /// text alignment requirement.
    ///
    /// Uses `self.alignment_bit_position()` (0-based bit offset relative to `layer_bit_origin`)
    /// and checks divisibility by `encoding.mandatory_alignment_bits()`. Encodings with
    /// `align <= 1` (bit-packed sub-byte encodings) require no alignment check.
    ///
    /// # Arguments
    ///
    /// - `encoding`: Effective `EncodingKind` whose mandatory text alignment is enforced.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` reporting the 1-based bit position (`bit_pos + 1`) when
    /// `align > 1` and `bit_pos` is not a multiple of `align`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Mandatory Alignment for Text)
    pub(crate) fn check_mandatory_alignment(
        &self,
        encoding: &dfdl_core::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        let align = encoding.mandatory_alignment_bits();

        // Only encodings with alignment > 1 bit (typically 8-bit byte alignment) can misalign.
        if align > 1 {
            let bit_pos = self.alignment_bit_position();
            if !bit_pos.is_multiple_of(align) {
                // DFDL diagnostic messages report bit positions using 1-based indexing.
                let bit_in_byte_1based = bit_pos.saturating_add(1);
                let msg = alloc::format!(
                    "Parse Error: charset not byte aligned: current bit position is {}",
                    bit_in_byte_1based
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }
        Ok(())
    }
}
