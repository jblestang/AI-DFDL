//! Complex-element bounded-length scoping, delimiter isolation, and model-group dispatch.
//!
//! This module implements `ParserEngine::parse_complex_occurrence`, which parses the
//! content of a single complex-typed DFDL element (`<xs:complexType>`) after framing
//! initiators, nil checks, and occurrence-level discriminators have run.
//!
//! # Architecture Role
//!
//! Complex elements establish both a structural infoset boundary (`StartElement` /
//! `end_element`) and a representation-length boundary over the bit stream:
//!
//! ```text
//! evaluate_length_property_for_term
//!   ├─► push enclosing_complex_elements (if schema uses length fns)
//!   ├─► compute expected_bits (Bits / Bytes*8 / Characters scan)
//!   ├─► push InfosetEvent::StartElement (complex_elem_open = true)
//!   ├─► push unbounded dfdl:terminator onto delimiter stacks (if unbounded)
//!   ├─► with_bounded_scope(limit_bit, has_own_term)
//!   │     ├─► mark escapeScheme { $var } references as ReadDefault
//!   │     └─► parse_term(child_id, builder)
//!   ├─► pop unbounded terminator/delimiter stacks
//!   ├─► reconcile current_bit vs target_bit (skip padding or error on overrun)
//!   ├─► end_element + set_last_element_location(start_bit, bit_len)
//!   └─► truncate enclosing_complex_elements + enrich child errors
//! ```
//!
//! 1. **Length resolution & ancestor tracking**: Evaluates `dfdl:length` / prefix /
//!    pattern / `endOfParent` spans and records enclosing complex element bounds for
//!    descendant `dfdl:contentLength` / `dfdl:valueLength` expressions.
//! 2. **Character-to-bit sizing**: Converts `lengthUnits="characters"` into exact bit
//!    counts by scanning UTF-8 or variable-width UTF-16 code points non-destructively,
//!    or multiplying fixed-width character bit sizes.
//! 3. **Delimiter & bit-limit scoping**: For unbounded complex elements, validates and
//!    pushes `dfdl:terminator` onto the in-scope delimiter stack; for bounded complex
//!    elements, enters `with_bounded_scope` to clamp the reader's `bit_limit` and
//!    shield inner children from outer sibling delimiters.
//! 4. **Trailing-pad reconciliation & error context**: Skips unused trailing bits
//!    within a bounded complex region, rejects overruns, records the element's bit span,
//!    and enriches child parse errors with element QName and bit-shortage diagnostics.
//!
//! # Key Invariants
//!
//! - `enclosing_complex_elements` is always truncated back to its entry depth on exit,
//!   even when parsing fails partway through.
//! - Complex-level `in_scope_terminators` and `in_scope_delimiters` entries pushed for
//!   an unbounded complex element are popped unconditionally once `with_bounded_scope`
//!   returns.
//! - `OccurrenceFrameState::complex_elem_open` is set immediately upon pushing
//!   `InfosetEvent::StartElement` and cleared only after `InfosetBuilder::end_element`
//!   succeeds, allowing caller error recovery to close dangling complex elements.
//! - All bit offsets (`start_bit`, `current_bit`, `target_bit`, `end_bit`) are 0-based
//!   positions in `self.reader`; `expected_bits` is always a count in bits.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Syntax and Semantics of Infoset and Parsing)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Element Absence and Empty/Normal Representation)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Length)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind` and `dfdl:length`)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthUnits`)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Elements of Specified Length with `lengthUnits="characters"`)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression Language Functions)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::OccurrenceFrameState;
use crate::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::events::InfosetEvent;
use dfdl_core::infoset::{InfosetBuilder, InfosetBuilderQueryExt};
use dfdl_core::util::try_push;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::{LengthKind, LengthUnits, NodeId, Utf16Width};

// Complex-element occurrence parsing routines attached to `ParserEngine`.
impl<'a> ParserEngine<'a> {
    /// Parses a complex-typed element's model-group content, manages bounded length and
    /// delimiter scoping, and skips unused trailing padding bits.
    ///
    /// Called once an occurrence of a complex element is known to be present and non-nil.
    /// The method computes any explicit/prefixed/pattern/`endOfParent` length bound in
    /// bits, pushes an ancestor entry onto `enclosing_complex_elements` while children run
    /// (so `dfdl:contentLength` and `dfdl:valueLength` can query enclosing complex lengths
    /// mid-parse), emits `InfosetEvent::StartElement`, isolates the child model group
    /// within `with_bounded_scope` (or pushes an active `dfdl:terminator` when unbounded),
    /// advances over any unconsumed bounded bits after child parsing succeeds, closes the
    /// element in `builder`, and records its finalized bit location.
    ///
    /// On child failure, inner errors that do not already carry `has_populate_context`
    /// are wrapped with `Parse Error: Failed to populate <qname>: ...` so deeply nested
    /// complex failures report the innermost failing complex element without redundant
    /// prefix stacking.
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` for the complex element, carrying framing,
    ///   encoding, escape-scheme, and namespace-environment metadata.
    /// - `child_id`: `NodeId` of the complex type's inner model group (sequence, choice,
    ///   or group reference) dispatched to `ParserEngine::parse_term`.
    /// - `builder`: Mutable `InfosetBuilder` receiving `StartElement`, child infoset
    ///   events, `end_element`, and the final `(start_bit, bit_len)` location.
    /// - `state`: Per-occurrence `OccurrenceFrameState`. Reads `state.is_hidden` when
    ///   pushing `StartElement`, sets `state.complex_elem_open = true` once opened, and
    ///   clears `state.complex_elem_open = false` upon closing `end_element`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when the child model group succeeds, all bounded length bits are
    /// accounted for, and `end_element` closes the complex element in `builder`.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse`: Insufficient input bits during UTF-8/UTF-16 character
    ///   scanning, trailing padding skip, or child parsing; malformed UTF-8/UTF-16 under
    ///   `dfdl:encodingErrorPolicy="error"`; or child reads exceeding `expected_bits`.
    /// - `DFDLErrorKind::SchemaDefinition`: Unsupported variable-width encoding with
    ///   `dfdl:lengthUnits="characters"` on a complex element, or a `dfdl:terminator`
    ///   containing `%ES;` or an empty-matching token (such as `%WSP*;`) when
    ///   `dfdl:lengthKind="delimited"`.
    /// - Propagates expression evaluation, alignment, and child model-group parse errors,
    ///   wrapping inner failures with `Parse Error: Failed to populate <qname>: ...`
    ///   and bit-shortage context when applicable.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Element Representation and Framing)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and Empty-Matching Rules)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind`)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:lengthUnits="characters"` Sizing)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Evaluation)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (`dfdl:contentLength` / `dfdl:valueLength`)
    pub(super) fn parse_complex_occurrence(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        builder: &mut InfosetBuilder,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<()> {
        // Wrap the entire body in an immediately invoked closure so early returns still
        // pass through a single exit point if future cleanup is needed.
        let inner_res = (|| -> DFDLResult<()> {
            // Resolve the element's declared length (explicit expression, prefixed header,
            // regex pattern lookahead, or remaining parent bits). For `Prefixed`, this also
            // consumes the prefix header from `self.reader` before `start_bit` is recorded.
            let complex_len =
                self.evaluate_length_property_for_term(term, Some(&term.name.local_name), builder)?;
            // Snapshot stack depth so `enclosing_complex_elements` can be unconditionally
            // restored via `truncate` even if `run_complex` fails.
            let enc_len_cp = self.enclosing_complex_elements.len();
            // `endOfParent` always evaluates in bits (DFDL §12.3); `pattern` evaluates in
            // bits when the encoding has a fixed sub-byte/char width (`eff_encoding_char_bits_sir`
            // is `Some`), because `evaluate_pattern_length` already returns exact bit counts
            // in that case rather than byte/character counts.
            let complex_len_units = if term.framing.length_kind == LengthKind::EndOfParent
                || (term.framing.length_kind == LengthKind::Pattern
                    && self.eff_encoding_char_bits_sir(term).is_some())
            {
                LengthUnits::Bits
            } else {
                term.framing.length_units
            };
            // Only record enclosing complex bounds when the compiled schema actually uses
            // `dfdl:contentLength` / `dfdl:valueLength`, avoiding path allocation on hot paths.
            if let Some(l) = complex_len {
                if self.schema.capabilities().has_length_fn_exprs() {
                    // Build the namespace-stripped infoset path for this complex element so
                    // descendant XPath expressions can match it by path.
                    let mut enc_path = builder.try_current_path()?;
                    enc_path.try_push(&term.name.local_name)?;
                    let enc_str = dfdl_expression::navigation::strip_path_namespaces(&enc_path);
                    let eff_enc = self.eff_encoding_sir(term);
                    // Store `(path, raw_len, effective_units, encoding)` on the ancestor stack;
                    // bounded stack overflow is ignored because normal parsing still proceeds.
                    let _ = try_push(
                        &mut self.enclosing_complex_elements,
                        (enc_str, l, complex_len_units, eff_enc),
                    );
                }
            }
            // Run the bounded/delimited complex parse inside a closure so we unconditionally
            // pop `enclosing_complex_elements` immediately afterward regardless of `Result`.
            let run_complex = (|| -> DFDLResult<()> {
                // Record the 0-based absolute bit offset at the start of complex content (after
                // any prefix length header was consumed).
                let start_bit = self.reader.position().0;
                // Convert bounded length representations (`Explicit`, `Prefixed`, `Pattern`,
                // `EndOfParent`) into an exact bit width; unbounded kinds (`Delimited`,
                // `Implicit`, `Expression`) leave `expected_bits` as `None`.
                let expected_bits = match (term.framing.length_kind, complex_len) {
                    (
                        LengthKind::Explicit
                        | LengthKind::Prefixed
                        | LengthKind::Pattern
                        | LengthKind::EndOfParent,
                        Some(l),
                    ) => {
                        let bits = match complex_len_units {
                            // Already measured in bits.
                            LengthUnits::Bits => l,
                            // Convert byte count to bits, saturating to avoid `usize` overflow on
                            // extreme schema values (downstream reads will report insufficient bits).
                            LengthUnits::Bytes => l.saturating_mul(8),
                            // Per GFD.240 §12.3.7 (page 104):
                            // "When lengthUnits is 'characters':
                            // For variable-width encodings, the representation length is determined
                            // by scanning characters in the specified encoding until the specified
                            // number of characters is reached."
                            LengthUnits::Characters => {
                                // Resolve dynamic `dfdl:encoding` overrides before selecting the
                                // character-width measurement strategy.
                                let eff_enc = self.eff_encoding_sir(term);
                                if eff_enc == dfdl_core::encoding::EncodingKind::Utf8 {
                                    // Non-destructively scan `l` UTF-8 characters from `start_bit` to
                                    // measure exact byte/bit span, then roll back so children parse
                                    // from the start of the complex element.
                                    let cp = self.reader.checkpoint();
                                    let mut dummy = Vec::new();
                                    let mut ok = true;
                                    for _ in 0..l {
                                        // `Some(l)` supplies the declared character count for error text;
                                        // malformed bytes still count as maximal subparts via `dummy`.
                                        // Propagate fatal errors (e.g., `ImplementationLimit` on `try_push`)
                                        // instead of collapsing them into EOF truncation (`AUD-F08`).
                                        match self.read_utf8_char_bytes(&mut dummy, Some(l)) {
                                            Ok(()) => {}
                                            Err(e) if e.is_fatal() => {
                                                let _ = self.reader.rollback(cp);
                                                return Err(e);
                                            }
                                            Err(_) => {
                                                ok = false;
                                                break;
                                            }
                                        }
                                    }
                                    // Exact bit span covers all UTF-8 lead and continuation bytes read.
                                    let consumed_bits =
                                        self.reader.position().0.saturating_sub(start_bit);
                                    let _ = self.reader.rollback(cp);
                                    // Fewer than `l` UTF-8 characters available before EOF.
                                    if !ok {
                                        return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Insufficient data for complex element character length",
                                ));
                                    }
                                    // Under `encodingErrorPolicy="error"`, reject overlong, surrogate,
                                    // or truncated UTF-8 byte sequences collected during the scan.
                                    if term.framing.encoding_error_policy_error
                                        && dfdl_core::encoding::has_malformed_input(&dummy, eff_enc)
                                    {
                                        return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Parse Error: Malformed character data under encodingErrorPolicy='error'",
                                ));
                                    }
                                    consumed_bits
                                } else if eff_enc.is_utf16()
                                    && term.framing.utf16_width == Utf16Width::Variable
                                {
                                    // Variable-width UTF-16 (`utf16Width="variable"`): each supplementary
                                    // character is a valid high+low surrogate pair (4 bytes), whereas BMP
                                    // characters and unpaired surrogates occupy 2 bytes.
                                    let cp = self.reader.checkpoint();
                                    // Select big-endian vs little-endian byte order for 16-bit code units.
                                    let is_be = eff_enc.is_big_endian_multibyte();
                                    let mut scanned = Vec::new();
                                    let mut ok = true;
                                    // Each iteration advances by one Unicode character: either 2 bytes
                                    // (BMP / unpaired surrogate) or 4 bytes (valid surrogate pair).
                                    for _ in 0..l {
                                        let mut pair = [0u8; 2];
                                        let mut got = 0usize;
                                        // Read up to 2 bytes for the leading 16-bit UTF-16 code unit.
                                        for slot in &mut pair {
                                            if self.reader.available_bits() < 8 {
                                                // A trailing lone byte is tolerated as a replacement
                                                // character under `encodingErrorPolicy="replace"`,
                                                // but fails under `encodingErrorPolicy="error"`.
                                                if got > 0
                                                    && !term.framing.encoding_error_policy_error
                                                {
                                                    break;
                                                }
                                                ok = false;
                                                break;
                                            }
                                            let Ok(b_u64) = self.reader.read_bits(8) else {
                                                ok = false;
                                                break;
                                            };
                                            let b = b_u64 as u8;
                                            *slot = b;
                                            got = got.saturating_add(1);
                                            // Abort early if the bounded buffer cannot retain scanned bytes.
                                            if let Err(e) = try_push(&mut scanned, b) {
                                                if e.is_fatal() {
                                                    let _ = self.reader.rollback(cp);
                                                    return Err(e);
                                                }
                                                ok = false;
                                                break;
                                            }
                                        }
                                        if !ok {
                                            break;
                                        }
                                        // Only inspect surrogate pairs when a full 16-bit code unit was read.
                                        if got == 2 {
                                            // Decode the 16-bit unit using `is_be` so surrogate range
                                            // comparisons work identically for UTF-16BE and UTF-16LE.
                                            let u0 = if is_be {
                                                u16::from_be_bytes(pair)
                                            } else {
                                                u16::from_le_bytes(pair)
                                            };
                                            // If `u0` is a high surrogate (`0xD800..=0xDBFF`), speculatively
                                            // peek the next 16-bit code unit to see if a matching low
                                            // surrogate (`0xDC00..=0xDFFF`) completes a single character.
                                            if (0xD800..=0xDBFF).contains(&u0) {
                                                let surr_cp = self.reader.checkpoint();
                                                // Read the candidate trailing 16-bit code unit; any EOF
                                                // rolls back `surr_cp` below.
                                                if let (Ok(sb0), Ok(sb1)) = (
                                                    self.reader.read_bits(8),
                                                    self.reader.read_bits(8),
                                                ) {
                                                    let sb0 = sb0 as u8;
                                                    let sb1 = sb1 as u8;
                                                    let u1 = if is_be {
                                                        u16::from_be_bytes([sb0, sb1])
                                                    } else {
                                                        u16::from_le_bytes([sb0, sb1])
                                                    };
                                                    if (0xDC00..=0xDFFF).contains(&u1) {
                                                        // Valid surrogate pair: keep both units as 1 char.
                                                        if let Err(e) = try_push(&mut scanned, sb0)
                                                            .and_then(|()| {
                                                                try_push(&mut scanned, sb1)
                                                            })
                                                        {
                                                            if e.is_fatal() {
                                                                let _ = self.reader.rollback(cp);
                                                                return Err(e);
                                                            }
                                                            ok = false;
                                                            break;
                                                        }
                                                    } else {
                                                        // Unpaired high surrogate: rewind so `u1` starts
                                                        // the next character scan.
                                                        let _ = self.reader.rollback(surr_cp);
                                                    }
                                                } else {
                                                    // EOF before a trailing code unit: rewind to stay
                                                    // on a clean boundary for error/replace checks.
                                                    let _ = self.reader.rollback(surr_cp);
                                                }
                                            }
                                        }
                                    }
                                    // Capture total bits spanning `l` UTF-16 code points, then rewind.
                                    let consumed_bits =
                                        self.reader.position().0.saturating_sub(start_bit);
                                    let _ = self.reader.rollback(cp);
                                    // Fewer than `l` UTF-16 code points were present before EOF.
                                    if !ok {
                                        return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Insufficient data for complex element character length",
                                ));
                                    }
                                    // Under `encodingErrorPolicy="error"`, reject lone surrogates or
                                    // truncated odd-byte trailing data collected during the scan.
                                    if term.framing.encoding_error_policy_error
                                        && dfdl_core::encoding::has_malformed_input(
                                            &scanned, eff_enc,
                                        )
                                    {
                                        return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Parse Error: Malformed character data under encodingErrorPolicy='error'",
                                ));
                                    }
                                    consumed_bits
                                } else if dfdl_core::encoding::is_variable_width_encoding(eff_enc) {
                                    // Other variable-width encodings (e.g., multi-byte CJK codepages)
                                    // do not yet support character-counted complex-element bounds.
                                    // Fixed-width UTF-16 (`Utf16Width::Fixed`) intentionally skips this
                                    // branch and falls through to the fixed-width multiplication below.
                                    let msg = alloc::format!(
                                "Runtime Schema Definition Error: Variable width character encoding '{}' with lengthUnits 'characters' is not supported for complex types on element '{}'",
                                eff_enc,
                                term.name.local_name
                            );
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &msg,
                                    )
                                    .with_element_context());
                                } else {
                                    // For fixed-width encodings, character length = length * character width in bits.
                                    l.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(
                                        eff_enc,
                                    ))
                                }
                            }
                        };
                        Some(bits)
                    }
                    // `Delimited`, `Implicit`, `Expression`, or unresolved lengths remain unbounded.
                    _ => None,
                };
                // Emit the complex element opening event before parsing its children so XPath
                // expressions evaluated inside children see the element on the infoset stack.
                // `is_nil` is always `false` here because nil occurrences are handled earlier,
                // and `state.is_hidden` suppresses emission when inside a hidden group ref.
                builder.push_event_with_hidden(
                    InfosetEvent::StartElement {
                        name: term.name.clone(),
                        is_nil: false,
                    },
                    state.is_hidden,
                )?;
                // Mark the complex element open so caller cleanup closes it if a child errors.
                state.complex_elem_open = true;
                // For unbounded complex elements (`expected_bits.is_none()`), evaluate any dynamic
                // or static `dfdl:terminator` and push it onto the in-scope delimiter stack so
                // nested delimited children recognize the parent element's terminator as a stop.
                // Bounded complex elements skip pushing here because `with_bounded_scope` isolates
                // outer delimiters and enforces `limit_bit` directly.
                let static_term_raw = self.schema.static_delim_raw(term.framing.terminator);
                let eval_term = if expected_bits.is_none() && !term.framing.terminator.is_none() {
                    if let Some(evaluated) = self.evaluate_delim_sir_at(
                        term,
                        "terminator",
                        static_term_raw,
                        builder,
                        None,
                    )? {
                        // Per DFDL §12.2 / §12.3.2, a delimited element's terminator cannot match
                        // the empty string (`%ES;` or `%WSP*;`) because scanning would match at
                        // offset 0 without consuming content.
                        if term.framing.length_kind == LengthKind::Delimited
                            && evaluated
                                .split_whitespace()
                                .any(Self::delim_token_matches_empty)
                        {
                            // Distinguish explicit `%ES;` from other zero-width tokens like `%WSP*;`
                            // to produce spec-aligned Schema Definition diagnostics.
                            if evaluated.split_whitespace().any(|t| t == "%ES;") {
                                return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                        ));
                            }
                            return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:terminator cannot match empty string when dfdl:lengthKind=\"delimited\" (%WSP*; can match empty string)",
                    ));
                        }
                        // A dynamic expression evaluating to `""` disables the terminator cleanly.
                        if evaluated.is_empty() {
                            None
                        } else {
                            Some(evaluated)
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                // Track whether we pushed onto `in_scope_terminators` / `in_scope_delimiters` so
                // both stacks are popped symmetrically after `with_bounded_scope`.
                let pushed_complex_term = expected_bits.is_none() && eval_term.is_some();
                if pushed_complex_term {
                    if let Some(ref t) = eval_term {
                        // Pair the evaluated terminator string with the element's case-sensitivity
                        // and effective encoding on both delimiter stacks.
                        let eff_enc = self.eff_encoding_sir(term);
                        let precompiled_term = self
                            .schema
                            .delimiter_static(term.framing.terminator)
                            .and_then(|sd| sd.compiled_arc_for_encoding(&eff_enc));
                        self.push_in_scope_terminator_and_delimiter_compiled(
                            t.clone(),
                            term.framing.ignore_case,
                            eff_enc,
                            precompiled_term,
                        );
                    }
                }
                // Capture remaining bits before child parsing so post-failure diagnostics can
                // report whether the element started with fewer bits than `expected_bits`.
                let avail_at_start = self.reader.available_bits();
                // Compute 0-based exclusive end bit offset when the complex element is bounded.
                let limit_bit = expected_bits.map(|exp_bits| start_bit.saturating_add(exp_bits));
                // Inform `with_bounded_scope` if this element itself defines a terminator so
                // nested EOF-omission checks know an enclosing terminator exists beyond the limit.
                let has_own_term = !term.framing.terminator.is_none();
                // Parse the complex element's inner model group inside `with_bounded_scope`,
                // clamping the reader's `bit_limit` to `limit_bit` and shielding outer
                // enclosing delimiters whenever a bounded bit limit is active.
                let child_res =
                    self.with_bounded_scope(builder, limit_bit, has_own_term, |this, builder| {
                        // If this complex element carries a `dfdl:escapeScheme`, pre-mark any
                        // `{ $var }` references in `escapeCharacter` / `escapeEscapeCharacter` as
                        // read-default so DFDL variable state transitions (`Defined -> ReadDefault`)
                        // catch subsequent illegal `dfdl:setVariable` mutations inside children.
                        if let Some(esc) = term.escape_scheme(this.schema) {
                            let ns_slice = this.schema.namespaces(term.ns_env_id);
                            for raw in [&esc.escape_character, &esc.escape_escape_character]
                                .into_iter()
                                .flatten()
                            {
                                // Extract bare expression body inside `{ ... }`.
                                let trimmed = raw
                                    .trim()
                                    .strip_prefix('{')
                                    .and_then(|s| s.strip_suffix('}'))
                                    .map(str::trim)
                                    .unwrap_or("");
                                // Handle simple variable references `$name` or `$prefix:name` without spaces.
                                if let Some(var_ref) = trimmed.strip_prefix('$') {
                                    if !var_ref.is_empty()
                                        && !var_ref.chars().any(char::is_whitespace)
                                    {
                                        // Split optional namespace prefix from the variable local name.
                                        let raw_qn =
                                            if let Some((pfx, local)) = var_ref.split_once(':') {
                                                dfdl_core::types::QName::new(
                                                    local,
                                                    Some(alloc::string::String::from(pfx)),
                                                    None,
                                                )
                                            } else {
                                                dfdl_core::types::QName::local(var_ref)
                                            };
                                        // Resolve the prefix against the term's active namespace bindings
                                        // and mark the variable as having had its default value read.
                                        if let Ok((resolved_qn, has_explicit)) =
                                            dfdl_expression::resolve_var_qname_in_scope(
                                                &raw_qn, ns_slice,
                                            )
                                        {
                                            let schema_ref = this.schema;
                                            let found = this
                                                .variable_map_mut()
                                                .mark_default_read_if_defined_qname(&resolved_qn);
                                            // Unprefixed variables not found in the default namespace
                                            // may still live in the schema's target namespace.
                                            if !found && !has_explicit && raw_qn.prefix.is_none() {
                                                if let Some(tns) =
                                                    dfdl_expression::schema_target_namespace(
                                                        ns_slice,
                                                        Some(schema_ref),
                                                    )
                                                {
                                                    let tns_qn =
                                                        dfdl_core::types::QName::with_namespace(
                                                            tns,
                                                            raw_qn.local_name.as_str(),
                                                            None,
                                                        );
                                                    let _ = this
                                                        .variable_map_mut()
                                                        .mark_default_read_if_defined_qname(
                                                            &tns_qn,
                                                        );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Dispatch to the inner sequence, choice, or group reference.
                        this.parse_term(child_id, builder)
                    });
                // Always pop the complex element's own terminator/delimiter before checking
                // `child_res` so error paths do not leak stale delimiters onto outer siblings.
                if pushed_complex_term {
                    let _ = self.delim_scope.in_scope_terminators.pop();
                    let _ = self.delim_scope.in_scope_delimiters.pop();
                }
                // Only inspect the remaining complex-element cases when `child_res` succeeded;
                // on error, `map_err` below enriches the failure without closing the element
                // (caller recovery handles `state.complex_elem_open`).
                if child_res.is_ok() {
                    // Reconcile actual bits consumed by children against `expected_bits` using
                    // 0-based absolute bit positions so sub-byte children advance accurately.
                    if let Some(exp_bits) = expected_bits {
                        let current_bit = self.reader.position().0;
                        let target_bit = start_bit.saturating_add(exp_bits);
                        if current_bit < target_bit {
                            // Children consumed fewer bits than declared: honor the element's
                            // bit order and skip trailing unused padding bits up to `target_bit`.
                            self.ensure_bit_order(term.framing.bit_order)?;
                            let to_skip = target_bit.saturating_sub(current_bit);
                            if self.reader.skip_bits(to_skip).is_err() {
                                // Input ended before reaching `target_bit`; report total bits
                                // actually available from `start_bit` alongside `exp_bits`.
                                let avail = self.reader.available_bits();
                                let msg = alloc::format!(
                                "Parse Error: Insufficient bits in data. Needed {} bit(s) but found only {} available for complex element '{}'",
                                exp_bits,
                                current_bit.saturating_sub(start_bit).saturating_add(avail),
                                term.name.local_name
                            );
                                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg)
                                    .with_shortage_bits(exp_bits));
                            }
                        } else if current_bit > target_bit {
                            // Guard invariant: children must never consume past the bounded region.
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Complex element child data exceeded explicit length",
                            ));
                        }
                    }
                    // Close the infoset element and record its bit span `(start_bit, bit_len)`
                    // so subsequent `dfdl:contentLength` / `dfdl:valueLength` calls resolve it.
                    builder.end_element(&term.name)?;
                    state.complex_elem_open = false;
                    let end_bit = self.reader.position().0;
                    builder.set_last_element_location(start_bit, end_bit.saturating_sub(start_bit));
                }
                // Enrich child parse errors with element QName and any undetected bit shortage.
                child_res.map_err(|e| {
                let msg_str = alloc::format!("{}", e);
                // Detect whether the complex element itself started short of `expected_bits`
                // and avoid duplicating the shortage annotation if already attached.
                let shortage = match expected_bits {
                    Some(exp_bits)
                        if avail_at_start < exp_bits && e.shortage_bits() != Some(exp_bits) =>
                    {
                        Some((
                            exp_bits,
                            alloc::format!(
                                " (Insufficient bits in data. Needed {} bit(s) but found only {} available)",
                                exp_bits, avail_at_start
                            ),
                        ))
                    }
                    _ => None,
                };
                // Unpack optional shortage suffix `(Some(exp_bits), suffix)` for message wrapping.
                let (exp_opt, shortage_suffix) = match shortage {
                    Some((bits, text)) => (Some(bits), text),
                    None => (None, String::new()),
                };
                // Avoid double-wrapping errors that already carry an inner populate context;
                // only append the outer shortage suffix when newly discovered here.
                if e.has_populate_context() {
                    if let Some(bits) = exp_opt {
                        // Preserve the inner populate prefix while attaching this outer
                        // element's tighter/newly observed bit shortage.
                        e.wrap_message(alloc::format!("{}{}", msg_str, shortage_suffix))
                            .with_shortage_bits(bits)
                    } else {
                        e
                    }
                } else {
                    // Innermost failing complex element: prepend `Failed to populate <qname>`
                    // (adding `"Parse Error: "` only when `e.kind == Parse` so fatal errors are not
                    // misleadingly prefixed, `AUD-19`) and mark `with_populate_context()`.
                    let qname = self.schema.format_element_qname(term, &term.name);
                    let wrapped_msg = if e.kind == DFDLErrorKind::Parse {
                        alloc::format!(
                            "Parse Error: Failed to populate {}: {}{}",
                            qname, msg_str, shortage_suffix
                        )
                    } else {
                        alloc::format!(
                            "Failed to populate {}: {}{}",
                            qname, msg_str, shortage_suffix
                        )
                    };
                    let wrapped = e.wrap_message(wrapped_msg).with_populate_context();
                    // Attach `shortage_bits` when this level first detected an input shortfall.
                    if let Some(bits) = exp_opt {
                        wrapped.with_shortage_bits(bits)
                    } else {
                        wrapped
                    }
                }
            })
            })();
            // Restore enclosing complex-element length stack on every exit path.
            self.enclosing_complex_elements.truncate(enc_len_cp);
            run_complex
        })();
        inner_res
    }
}
