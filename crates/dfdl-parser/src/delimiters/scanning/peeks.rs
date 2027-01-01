//! Lookahead delimiter peeking and longer-terminator disambiguation on [`ParserEngine`].

use super::*;

impl<'a> ParserEngine<'a> {
    /// Non-destructively probes a raw DFDL `delimiter` string at `reader`'s current position
    /// under `delim_encoding` and returns the longest matched bit length, leaving `reader`
    /// unchanged.
    ///
    /// Applies fast paths for empty delimiters (`None`), byte-aligned simple ASCII literals
    /// under `Utf8`/`Ascii`, standalone `"%NL;"`, and single-alternative delimiters without
    /// allocating an alternatives `Vec<String>`. For whitespace-separated multi-alternative
    /// strings, evaluates every alternative and returns the maximum matched bit length per
    /// `DFDL 1.0 §12.3.2`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the probe position (cursor always restored).
    /// - `delim_encoding`: Encoding active for the delimiter.
    /// - `delim_ignore_case`: Whether matching ignores case (`dfdl:ignoreCase`).
    /// - `delimiter`: Raw DFDL delimiter specification string.
    ///
    /// # Returns
    ///
    /// `Some(bit_len)` for the longest matching alternative, or `None` if `delimiter` is empty,
    /// invalid, or does not match at the current position.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_literal_delimiter_bits_on(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delim_encoding: &dfdl_core::encoding::EncodingKind,
        delim_ignore_case: bool,
        delimiter: &str,
    ) -> Option<usize> {
        // Empty delimiter specifications cannot act as a lookahead match.
        if delimiter.is_empty() {
            return None;
        }
        // Byte-aligned zero-allocation fast-path for single literal delimiter without % entities or whitespace
        if reader.is_byte_aligned()
            && matches!(
                delim_encoding,
                dfdl_core::encoding::EncodingKind::Utf8 | dfdl_core::encoding::EncodingKind::Ascii
            )
            && (!delim_ignore_case || delimiter.is_ascii())
            && Self::is_simple_ascii_delimiter(delimiter)
        {
            if let Some(slice) = reader.peek_bytes(delimiter.len()) {
                // Compare contiguous slice directly and report exact bit length on match.
                let matched = slice.get(..delimiter.len()).is_some_and(|cand| {
                    if delim_ignore_case {
                        cand.eq_ignore_ascii_case(delimiter.as_bytes())
                    } else {
                        cand == delimiter.as_bytes()
                    }
                });
                return if matched {
                    Some(delimiter.len().saturating_mul(8))
                } else {
                    None
                };
            }
        }

        // Fast path for standalone `%NL;` on byte-aligned standard encodings; avoids parsing
        // tokens unless `peek_nl_bits_fast` returns `None` (unaligned or non-standard encoding).
        if delimiter == "%NL;" {
            if let Some(res) = Self::peek_nl_bits_fast(reader, delim_encoding) {
                return res;
            }
        }
        // Single-alternative path without splitting Vec<String>: absence of ASCII whitespace
        // guarantees a single alternative (spaces inside `%...;` entities are invalid).
        if !delimiter
            .bytes()
            .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        {
            let tokens = parse_single_delim_tokens(delimiter).ok()?;
            let cp = reader.checkpoint();
            let matched = Self::match_single_delim_tokens_on(
                reader,
                delim_encoding,
                &tokens,
                delim_ignore_case,
            )
            .is_ok();
            // Record consumed bit span before restoring `reader` to `cp`.
            let consumed = if matched {
                Some(reader.position().0.saturating_sub(cp.bit_position.0))
            } else {
                None
            };
            let _ = reader.rollback(cp);
            return consumed;
        }

        // Multi-alternative scan: split alternatives and find the longest matching bit length.
        let alternatives = split_delimiter_alternatives(delimiter);
        if alternatives.is_empty() {
            return None;
        }
        let cp = reader.checkpoint();
        let mut best_len: Option<usize> = None;
        for alt in &alternatives {
            let trial_cp = reader.checkpoint();
            // Skip any malformed alternative gracefully during non-destructive lookahead.
            if let Ok(tokens) = parse_single_delim_tokens(alt) {
                if Self::match_single_delim_tokens_on(
                    reader,
                    delim_encoding,
                    &tokens,
                    delim_ignore_case,
                )
                .is_ok()
                {
                    let consumed = reader.position().0.saturating_sub(trial_cp.bit_position.0);
                    // Update longest match (`Some(0)` from `%ES;` is also a valid `Some` result).
                    if best_len.is_none() || Some(consumed) > best_len {
                        best_len = Some(consumed);
                    }
                }
            }
            let _ = reader.rollback(trial_cp);
        }
        let _ = reader.rollback(cp);
        best_len
    }

    /// Non-destructively tests whether `delimiter` matches at `self.reader`'s current position
    /// under `self.delim_encoding` and `self.delim_ignore_case`.
    ///
    /// Leaves `self.reader` unmodified on both match and mismatch. Intended for lookahead guards
    /// before consuming elements, initiators, separators, or terminators.
    ///
    /// # Arguments
    ///
    /// - `delimiter`: Raw DFDL delimiter specification string.
    ///
    /// # Returns
    ///
    /// `true` if `peek_literal_delimiter_bits_on` finds a match (including zero-bit `%ES;`);
    /// `false` if `delimiter` is empty, invalid, or does not match at the cursor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_literal_delimiter(&mut self, delimiter: &str) -> bool {
        Self::peek_literal_delimiter_bits_on(
            self.reader,
            &self.delim_scope.encoding,
            self.delim_scope.ignore_case,
            delimiter,
        )
        .is_some()
    }

    /// Like [`Self::peek_literal_delimiter`], but surfaces fatal `SchemaDefinition` errors
    /// from invalid dynamic delimiter entity syntax (e.g. `"%BOGUS;"`) instead of swallowing
    /// them as non-matches (`AUD-F08`).
    pub(crate) fn try_peek_literal_delimiter(&mut self, delimiter: &str) -> DFDLResult<bool> {
        if delimiter.is_empty() {
            return Ok(false);
        }
        // Validate delimiter token syntax upfront when not on the plain ASCII literal fast path.
        if !Self::is_simple_ascii_delimiter(delimiter) && delimiter != "%NL;" {
            if !delimiter
                .bytes()
                .any(|b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
            {
                let _ = parse_single_delim_tokens(delimiter)?;
            } else {
                let alternatives = split_delimiter_alternatives(delimiter);
                for alt in &alternatives {
                    let _ = parse_single_delim_tokens(alt)?;
                }
            }
        }
        Ok(self.peek_literal_delimiter(delimiter))
    }

    /// Non-destructively measures the longest match length (in bits) of `delimiter` at
    /// `self.reader`'s current position under `self.delim_encoding` and `self.delim_ignore_case`.
    ///
    /// Used when callers need the bit length of a local delimiter to compare against enclosing
    /// delimiters or terminators for `DFDL 1.0 §12.3.2` longest-match preemption.
    ///
    /// # Arguments
    ///
    /// - `delimiter`: Raw DFDL delimiter specification string.
    ///
    /// # Returns
    ///
    /// `Some(bit_len)` for the longest matching alternative (`0` for `%ES;` or empty `%WSP*;`),
    /// or `None` if `delimiter` does not match at the cursor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_delimiter_match_length(&mut self, delimiter: &str) -> Option<usize> {
        Self::peek_literal_delimiter_bits_on(
            self.reader,
            &self.delim_scope.encoding,
            self.delim_scope.ignore_case,
            delimiter,
        )
    }

    /// Searches `delims` in iteration order for any delimiter matching strictly more than
    /// `match_len` bits at `reader`'s current position, returning the first such delimiter's text.
    ///
    /// Uses pre-compiled `CompiledDelimiter` tables when present and falls back to
    /// `peek_literal_delimiter_bits_on` otherwise. Callers typically pass reversed slices so
    /// innermost enclosing scopes are checked first.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `BitReader` at the candidate delimiter boundary (position preserved).
    /// - `delims`: Iterator yielding candidate `InScopeDelimiter` entries to probe.
    /// - `match_len`: Matched bit length of the local separator or terminator being tested for
    ///   preemption.
    ///
    /// # Returns
    ///
    /// `Some(delim.text.clone())` for the first delimiter whose match length strictly exceeds
    /// `match_len`, or `None` if none is strictly longer.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    fn find_longer_in_delim_iter<'b, I>(
        reader: &mut dfdl_core::io::bitstream::BitReader<dyn ByteSource + '_>,
        delims: I,
        match_len: usize,
    ) -> Option<String>
    where
        I: Iterator<Item = &'b dfdl_sir::semantic::InScopeDelimiter>,
    {
        for delim in delims {
            // Prefer the pre-compiled delimiter table when cached on `InScopeDelimiter`.
            let d_len = match delim.compiled {
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                ),
                None => Self::peek_literal_delimiter_bits_on(
                    reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                ),
            };
            // Only strictly longer matches preempt per DFDL longest-match / inner-wins rules;
            // equal-length matches favor the innermost local delimiter.
            if let Some(d_len) = d_len {
                if d_len > match_len {
                    return Some(delim.text.clone());
                }
            }
        }
        None
    }

    /// Searches all in-scope enclosing delimiters and non-mirrored terminators (innermost first)
    /// for a delimiter matching strictly more bits than `sep_match_len`.
    ///
    /// Used during sequence/array separator scanning to detect when an enclosing terminator or
    /// outer delimiter preempts a shorter local separator (e.g., `","` vs `",;"` or `"]"`).
    /// Skips terminators with `mirrored_in_delimiters == true` to avoid probing the same entry
    /// twice.
    ///
    /// # Arguments
    ///
    /// - `sep_match_len`: Bit length matched by the local separator at `self.reader`.
    ///
    /// # Returns
    ///
    /// `Some(text)` of the first strictly longer in-scope delimiter/terminator, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn find_longer_in_scope_terminator(
        &mut self,
        sep_match_len: usize,
    ) -> Option<String> {
        // Skip iteration completely when neither stack holds an enclosing delimiter.
        if self.delim_scope.in_scope_delimiters.is_empty()
            && self.delim_scope.in_scope_terminators.is_empty()
        {
            return None;
        }
        let reader = &mut *self.reader;
        // Iterate innermost-to-outermost across `in_scope_delimiters` then unmirrored terminators
        // (`!mirrored_in_delimiters` avoids re-probing terminators already pushed onto `in_scope_delimiters`).
        Self::find_longer_in_delim_iter(
            reader,
            self.delim_scope.in_scope_delimiters.iter().rev().chain(
                self.delim_scope
                    .in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            ),
            sep_match_len,
        )
    }

    /// Checks only enclosing component terminators (excluding outer sequence separators),
    /// because an outer separator such as ADEXP's `%WSP*;-%WSP*; -` must not preempt a child's
    /// required own terminator (`%WSP+; %SP;`) before a nested `-SUBFIELD`.
    ///
    /// Probes `self.in_scope_terminators` from innermost to outermost and returns the first
    /// terminator whose matched bit length strictly exceeds `term_match_len`.
    ///
    /// # Arguments
    ///
    /// - `term_match_len`: Bit length matched by the component's own terminator at `self.reader`.
    ///
    /// # Returns
    ///
    /// `Some(text)` of the first strictly longer enclosing terminator in `in_scope_terminators`,
    /// or `None` if the component's own terminator is not preempted.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn find_longer_enclosing_terminator(
        &mut self,
        term_match_len: usize,
    ) -> Option<String> {
        // Fast exit when no enclosing component terminators are currently in scope.
        if self.delim_scope.in_scope_terminators.is_empty() {
            return None;
        }
        let reader = &mut *self.reader;
        // Reverse order ensures innermost enclosing terminators are tested before outer ones.
        Self::find_longer_in_delim_iter(
            reader,
            self.delim_scope.in_scope_terminators.iter().rev(),
            term_match_len,
        )
    }

    /// Returns `true` if any in-scope enclosing delimiter or terminator matches strictly more than
    /// `sep_match_len` bits at `self.reader`'s current position.
    ///
    /// Boolean predicate wrapper over `find_longer_in_scope_terminator` used when callers only
    /// need to know whether a local separator is preempted without formatting its text.
    ///
    /// # Arguments
    ///
    /// - `sep_match_len`: Bit length matched by the candidate local separator.
    ///
    /// # Returns
    ///
    /// `true` when `find_longer_in_scope_terminator` finds a strictly longer enclosing match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn is_in_scope_terminator_longer(&mut self, sep_match_len: usize) -> bool {
        self.find_longer_in_scope_terminator(sep_match_len)
            .is_some()
    }

    /// Matches a component's own `terminator`, enforcing `DFDL 1.0 §12.2`/`§12.3.2` longest-match
    /// preemption against strictly longer enclosing terminators.
    ///
    /// Before consuming `terminator`, checks `in_scope_terminators` (deliberately excluding outer
    /// sequence separators via `find_longer_enclosing_terminator`) when `terminator` matches a
    /// positive number of bits (`t_len > 0`). Zero-bit terminators such as `%ES;` skip preemption
    /// here. If a strictly longer enclosing terminator matches at the same position, returns a
    /// parse error without advancing `self.reader`; otherwise consumes `terminator` via
    /// `match_literal_delimiter`.
    ///
    /// # Arguments
    ///
    /// - `terminator`: Raw DFDL `terminator` property string of the current component.
    ///
    /// # Returns
    ///
    /// `Ok(())` after advancing past `terminator`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `terminator` is preempted by a strictly longer enclosing
    /// terminator or if `match_literal_delimiter` fails to match `terminator`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn match_own_terminator(&mut self, terminator: &str) -> DFDLResult<()> {
        if !self.delim_scope.in_scope_terminators.is_empty() {
            // Measure how many bits the component's own terminator matches at the current cursor;
            // if `None`, fall through to `match_literal_delimiter` for standard mismatch reporting.
            if let Some(t_len) = self.peek_delimiter_match_length(terminator) {
                // Zero-length terminators (e.g. `%ES;`) are not subject to length preemption here.
                if t_len > 0 {
                    // Abort if an enclosing component's terminator claims strictly more bits here.
                    if let Some(longer) = self.find_longer_enclosing_terminator(t_len) {
                        let msg = alloc::format!(
                            "Parse Error: Terminator '{}' preempted by longer enclosing delimiter '{}'",
                            terminator, longer
                        );
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::DelimiterMismatch,
                            &msg,
                        ));
                    }
                }
            }
        }
        // Not preempted: consume `terminator` (or report normal mismatch if `t_len` was `None`).
        self.match_literal_delimiter(terminator)
    }

    /// Non-destructively checks whether any enclosing terminator in `self.in_scope_terminators`
    /// matches at `self.reader`'s current position (checked innermost-first).
    ///
    /// Uses pre-compiled `CompiledDelimiter` entries when available and falls back to raw
    /// `peek_literal_delimiter_bits_on` probing, preserving each terminator's own `encoding` and
    /// `ignore_case` settings.
    ///
    /// # Returns
    ///
    /// `true` if at least one in-scope terminator matches at the cursor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_any_in_scope_terminator(&mut self) -> bool {
        // Iterate innermost-to-outermost so common inner terminators short-circuit first.
        self.delim_scope
            .in_scope_terminators
            .iter()
            .rev()
            .any(|delim| match delim.compiled {
                // Fast probe via pre-compiled token table when available on `InScopeDelimiter`.
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                )
                .is_some(),
                // Fallback probe for dynamically built or uncompiled terminator entries.
                None => Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                )
                .is_some(),
            })
    }

    /// Non-destructively checks whether any active in-scope delimiter or non-mirrored terminator
    /// matches at `self.reader`'s current position (checked innermost-first).
    ///
    /// Used by delimited text scanners and empty-element detectors to stop before an enclosing
    /// initiator, separator, or terminator. Terminators flagged `mirrored_in_delimiters == true`
    /// are skipped in the second chain because they are already present in `in_scope_delimiters`.
    ///
    /// # Returns
    ///
    /// `true` if any delimiter in `in_scope_delimiters` or non-mirrored entry in
    /// `in_scope_terminators` matches at the cursor; `false` when both stacks are empty or none
    /// match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_any_in_scope_delimiter(&mut self) -> bool {
        // Fast exit when no enclosing delimiters or terminators are active.
        if self.delim_scope.in_scope_delimiters.is_empty()
            && self.delim_scope.in_scope_terminators.is_empty()
        {
            return false;
        }
        // Probe `in_scope_delimiters` first, then any unmirrored `in_scope_terminators`.
        self.delim_scope
            .in_scope_delimiters
            .iter()
            .rev()
            .chain(
                self.delim_scope
                    .in_scope_terminators
                    .iter()
                    .rev()
                    .filter(|d| !d.mirrored_in_delimiters),
            )
            .any(|delim| match delim.compiled {
                // Probe pre-compiled delimiter bytes/tokens under this entry's own encoding/case.
                Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    compiled,
                )
                .is_some(),
                // Fallback to literal string tokenization when `compiled` is `None`.
                None => Self::peek_literal_delimiter_bits_on(
                    self.reader,
                    &delim.encoding,
                    delim.ignore_case,
                    &delim.text,
                )
                .is_some(),
            })
    }

    /// Non-destructively checks whether any outer in-scope delimiter within the prefix slice
    /// `self.in_scope_delimiters[..outer_delims_len]` matches at `self.reader`'s current position.
    ///
    /// Used by nested constructs to probe only delimiters pushed by enclosing scopes prior to the
    /// current component's own delimiters (`outer_delims_len`), probing from innermost outer scope
    /// (`outer_delims_len - 1`) down to `0`.
    ///
    /// # Arguments
    ///
    /// - `outer_delims_len`: Stack depth prefix length of enclosing `in_scope_delimiters`.
    ///
    /// # Returns
    ///
    /// `true` if any delimiter in the `[0..outer_delims_len]` prefix matches at the cursor;
    /// `false` if `outer_delims_len` exceeds the stack length or none match.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    pub(crate) fn peek_outer_in_scope_delimiter(&mut self, outer_delims_len: usize) -> bool {
        // Guard against out-of-bounds prefix lengths if stack depth changed unexpectedly.
        let Some(outer_delims) = self.delim_scope.in_scope_delimiters.get(..outer_delims_len)
        else {
            return false;
        };
        // Check from nearest outer delimiter backward to the outermost delimiter.
        outer_delims.iter().rev().any(|delim| match delim.compiled {
            // Probe pre-compiled delimiter when present.
            Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                compiled,
            )
            .is_some(),
            // Probe raw delimiter text otherwise.
            None => Self::peek_literal_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                &delim.text,
            )
            .is_some(),
        })
    }

    /// Unified trailing-separator lookahead checking whether at least `min_matches` occurrences of
    /// `delimiter` lead directly to EOF or a distinct non-empty/`%ES;` enclosing delimiter.
    ///
    /// Always restores `self.reader` to entry position before returning. Enforces
    /// `self.core.limits.max_backtrack_bytes` as a fatal `ImplementationLimit` error (`AUD-H03`) and
    /// propagates any fatal `DFDLError` from `match_literal_delimiter` rather than swallowing it
    /// as `false`.
    pub(crate) fn peek_separators_to_group_end(
        &mut self,
        delimiter: &str,
        min_matches: usize,
    ) -> DFDLResult<bool> {
        // An empty delimiter cannot match as a physical separator.
        if delimiter.is_empty() {
            return Ok(false);
        }
        // Save entry position and enforce `max_backtrack_bytes` (`AUD-H03`).
        let cp = self.reader.checkpoint();
        let start_bit = self.reader.position().0;
        let max_bits = self.core.limits.max_backtrack_bytes.saturating_mul(8);
        let mut count: usize = 0;
        while !self.reader.is_at_eof() {
            if self.reader.position().0.saturating_sub(start_bit) > max_bits {
                let _ = self.reader.rollback(cp);
                return Err(DFDLError::limit_static(dfdl_core::LimitKind::BacktrackBytes,
                    "Implementation Limit: Backtrack window exceeded while scanning trailing separators",
                ));
            }
            // Stop successfully once an enclosing delimiter or unmirrored terminator distinct
            // from `delimiter` is reached; ignore empty or `%ES;` entries.
            let at_outer_delim = self
                .delim_scope
                .in_scope_delimiters
                .iter()
                .rev()
                .chain(
                    self.delim_scope
                        .in_scope_terminators
                        .iter()
                        .rev()
                        .filter(|d| !d.mirrored_in_delimiters),
                )
                .any(|d| {
                    !d.text.is_empty()
                        && d.text != "%ES;"
                        && d.text != delimiter
                        && match d.compiled {
                            Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                                self.reader,
                                &d.encoding,
                                d.ignore_case,
                                compiled,
                            )
                            .is_some(),
                            None => Self::peek_literal_delimiter_bits_on(
                                self.reader,
                                &d.encoding,
                                d.ignore_case,
                                &d.text,
                            )
                            .is_some(),
                        }
                });
            if at_outer_delim {
                break;
            }
            // Record pre-match bit offset to detect zero-width separator matches.
            let pre_sep_bit = self.reader.position().0;
            // Propagate fatal errors immediately; non-fatal mismatch disqualifies trailing run.
            if let Err(e) = self.match_literal_delimiter(delimiter) {
                let _ = self.reader.rollback(cp);
                if e.is_fatal() {
                    return Err(e);
                }
                return Ok(false);
            }
            // Only count non-empty physical separators; break on zero-width matches to avoid loops.
            if self.reader.position().0 > pre_sep_bit {
                count = count.saturating_add(1);
            } else {
                break;
            }
        }
        // Always restore entry position; this is a pure lookahead predicate.
        let _ = self.reader.rollback(cp);
        Ok(count >= min_matches)
    }

    /// Returns `Ok(true)` when zero or more occurrences of `delimiter` lead directly to EOF or an
    /// outer enclosing delimiter (other than `delimiter`), used for `trailingEmptyStrict` checks.
    #[inline]
    pub(crate) fn peek_only_separators_to_group_end(
        &mut self,
        delimiter: &str,
    ) -> DFDLResult<bool> {
        self.peek_separators_to_group_end(delimiter, 0)
    }

    /// Returns `Ok(true)` when ONE or more occurrences of `delimiter` lead directly to EOF or an
    /// outer enclosing delimiter (other than `delimiter`), used for `trailingEmpty`/`trailingEmptyStrict`.
    #[inline]
    pub(crate) fn peek_one_or_more_separators_to_group_end(
        &mut self,
        delimiter: &str,
    ) -> DFDLResult<bool> {
        self.peek_separators_to_group_end(delimiter, 1)
    }
}
