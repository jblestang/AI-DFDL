//! DFDL statement evaluation: pattern/expression asserts and discriminators.
//!
//! This module implements runtime evaluation of `<dfdl:assert>` and `<dfdl:discriminator>`
//! annotations on `ParserEngine`. It sits in the element-checks stage of the parser kernel
//! and enforces both bitstream-level pattern predicates (`testKind="pattern"`) and infoset-level
//! expression predicates (`testKind="expression"`).
//!
//! # Architecture & Evaluation Order
//!
//! Per DFDL §9.5, statement annotations are evaluated at distinct points around term parsing:
//!
//! ```text
//!   +--------------------------+------------------+-------------------------------------------+
//!   | Evaluator                | Input Domain     | On False / Failure                        |
//!   +--------------------------+------------------+-------------------------------------------+
//!   | evaluate_pattern_asserts | Input bitstream  | Parse error (or Validation if recoverable)|
//!   | evaluate_discriminator   | Bitstream / Info | Parse error (unwinds active PoU)          |
//!   | evaluate_asserts         | InfosetBuilder   | Parse / Runtime SDE (or Validation)       |
//!   +--------------------------+------------------+-------------------------------------------+
//! ```
//!
//! - **Pattern statements (`TestKind::Pattern`)** match directly against the unconsumed input
//!   bitstream via `self.reader` using reader checkpoints and rollbacks so lookahead never
//!   consumes input bits. Pattern asserts run before element content decoding (`evaluate_pattern_asserts`).
//!   Single-character wildcard patterns (`.` and `^.`) dispatch to the lightweight
//!   `peek_first_pattern_char` fast path instead of decoding a full 64 KiB lookahead window.
//! - **Expression statements (`TestKind::Expression`)** evaluate DFDL/XPath expressions against
//!   an `InfosetBuilder` expression context (`with_expr_context`), materializing full element
//!   paths (`try_current_path_for_element`) only when `needs_full_current_path()` is true.
//! - **Points of Uncertainty (`pou_stack`)**: When a discriminator succeeds, the innermost
//!   undiscriminated `PointOfUncertainty` on `self.pou_stack` is marked `is_discriminated = true`,
//!   committing the active choice branch, optional element, or variable-occurrence array element.
//! - **Failure semantics**: `FailureType::RecoverableError` on an assert appends a
//!   `DFDLErrorKind::Validation` diagnostic to `self.validation_errors` and continues parsing;
//!   `FailureType::ProcessingError` (and all failed discriminators) returns a `DFDLErrorKind::Parse`
//!   error (except `MissingNode` on non-recoverable expression asserts, which promotes to a
//!   runtime `DFDLErrorKind::SchemaDefinition` error).
//! - **Encoding error policy**: Under `encodingErrorPolicy="error"`, pattern statements check
//!   for malformed character data only within the matched prefix (or the first character on
//!   a non-match), matching DFDL lazy decoding semantics. Trailing malformed bytes past the
//!   matched token are left uninspected so later elements decide their own encoding validity,
//!   while malformed bytes at index 0 on a mismatch always surface a `DFDLErrorKind::Parse` error.
//! - **Missing-node divergence**: `DFDLErrorCode::MissingNode` on a `TestKind::Expression`
//!   discriminator evaluates the discriminator to `false` (allowing enclosing PoU branches to
//!   backtrack), whereas `MissingNode` on a `FailureType::ProcessingError` expression assert
//!   promotes to a fatal `DFDLErrorKind::SchemaDefinition` error per Daffodil TDML parity.
//!
//! # Key Invariants
//!
//! - Reader position and `bit_order` are always restored via checkpoint/rollback before any
//!   pattern helper returns, even when errors occur after switching bit order for sub-byte encodings.
//! - Only non-zero-length pattern matches (`m_end > 0`) satisfy `testKind="pattern"` predicates.
//! - Fast-path bitflags (`term.stmt_flags`) gate statement-plan lookups so terms without asserts
//!   incur zero map lookup overhead.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (DFDL Statement Annotations)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (DFDL Expression and Pattern Test Kinds)
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert` Statement Annotation)
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator` Statement Annotation)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statement Annotations)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Character Encoding and `encodingErrorPolicy`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Effective Boolean Value and Expression Semantics)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (Diagnostic Formatting and SDE/PE Parity)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

// Kernel parser engine, error/result types, infoset value/builder APIs, and lowered schema IR.
use super::super::super::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, ParseInfosetSink};
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::{FailureType, TestKind};

/// Evaluates the `message` property of a failed `<dfdl:assert>` or `<dfdl:discriminator>` statement.
///
/// The `message` attribute on a DFDL statement may be a static literal string or a DFDL expression
/// enclosed in `{ ... }`. Evaluation failures in the message expression itself are formatted into a
/// descriptive fallback string rather than masking the primary assertion/discriminator failure.
///
/// # Arguments
///
/// - `m_str`: Raw `message` property text from the schema statement.
/// - `precompiled_ast`: Optional pre-lowered expression AST cached on the semantic schema
///   (`ExprOrigin::AssertMessage` or `ExprOrigin::DiscriminatorMessage`).
/// - `ctx`: Active `ExprContext` positioned at the failing term's infoset node.
/// - `label`: Statement kind label used in fallback error text (e.g., `"Assertion"` or `"Discriminator"`).
///
/// # Returns
///
/// The evaluated message string, or a formatted diagnostic describing why evaluating the message
/// expression failed.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert` `message` attribute)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator` `message` attribute)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Syntax)
fn eval_statement_message(
    m_str: &str,
    msg_entry: Option<&dfdl_sir::semantic::CompiledExprEntry>,
    ctx: &mut dfdl_expression::ExprContext,
    label: &str,
) -> DFDLResult<String> {
    // Fast path: evaluate the schema-precompiled AST directly when semantic lowering cached one.
    // Fatal errors (`ImplementationLimit`, `SchemaDefinition`, `InternalInvariant`) propagate
    // instead of being swallowed into diagnostic text (`AUD-M05`).
    if let Some(ast) = msg_entry.and_then(|e| e.ast.as_ref()) {
        return match dfdl_expression::eval_expr(ast, ctx) {
            // Format evaluated scalar via `DfdlValue`'s `Display` implementation.
            Ok(v) => Ok(alloc::format!("{}", v)),
            Err(e) if e.is_fatal() => Err(e),
            // Surface non-fatal message evaluation errors inline without masking the main failure.
            Err(e) => Ok(alloc::format!(
                "{} message expression evaluation failed: {}",
                label,
                e
            )),
        };
    }
    // Surface deferred lowering-time syntax errors inline matching previous behavior (`SIR-01`).
    if let Some(err) = msg_entry.and_then(|e| e.deferred_error.as_deref()) {
        return Ok(alloc::format!(
            "{} message expression evaluation failed: {}",
            label,
            err.message
        ));
    }
    // Static literal message (unescape `{{`/`}}` without calling `parse_expr()`).
    match dfdl_core::expr::PropertySyntax::parse(m_str) {
        dfdl_core::expr::PropertySyntax::Literal(lit) => Ok(String::from(lit)),
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => Ok(alloc::format!(
            "{} message expression evaluation failed: {}",
            label,
            dfdl_core::expr::PropertySyntax::unterminated_error(u)
        )),
        dfdl_core::expr::PropertySyntax::Expression(_) => Ok(alloc::format!(
            "{} message expression evaluation failed: missing compiled message AST",
            label
        )),
    }
}

/// Normalizes a statement failure string into a canonical `DFDLErrorKind::Parse` error.
///
/// Ensures every parse error raised by a failed pattern assert or discriminator carries the
/// `"Parse Error: Assertion failed: ..."` prefix expected by Daffodil/TDML diagnostics without
/// duplicating `"Parse Error:"` or `"Assertion failed"` when the caller already included them.
///
/// Normalization rules:
/// - Contains `"Assertion failed"` and starts with `"Parse Error:"`: kept verbatim.
/// - Contains `"Assertion failed"` without `"Parse Error:"`: prefixed with `"Parse Error: "`.
/// - Otherwise: prefixed with `"Parse Error: Assertion failed: "`.
///
/// # Arguments
///
/// - `msg`: Pre-formatted failure message from the assert or discriminator evaluator.
///
/// # Returns
///
/// A `DFDLError` with kind `DFDLErrorKind::Parse` and the normalized message text.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`ProcessingError` failure behavior)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (Discriminator failure raises processing error)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (Parse error message conventions)
fn format_assertion_parse_error(msg: String) -> DFDLError {
    // Avoid double-prefixing when `msg` already carries `"Assertion failed"` or `"Parse Error:"`.
    let full_msg = if msg.contains("Assertion failed") {
        if msg.starts_with("Parse Error:") {
            // Already fully normalized by upstream message construction.
            msg
        } else {
            // Caller supplied `"Assertion failed..."` without the outer `"Parse Error: "` tag.
            alloc::format!("Parse Error: {}", msg)
        }
    } else {
        // Bare diagnostic string: prepend both standard Daffodil prefixes.
        alloc::format!("Parse Error: Assertion failed: {}", msg)
    };
    DFDLError::parse(dfdl_core::ParseKind::AssertionFailed, &full_msg)
}

// ParserEngine statement-evaluation methods:
// - Bitstream pattern lookahead (`evaluate_pattern_match`, `peek_first_pattern_char`)
// - Pre-parse pattern assertions (`evaluate_pattern_asserts`)
// - Term discriminators and PoU resolution (`evaluate_discriminator`)
// - Post-parse expression assertions (`evaluate_asserts`)
impl<'a> ParserEngine<'a> {
    /// Evaluates a `testKind="pattern"` regex at the current bitstream position without
    /// advancing the reader.
    ///
    /// Peeks up to `MAX_PEEK` (`65536`) characters (for sub-byte encodings) or bytes (for
    /// byte-oriented encodings), decodes them under `encoding`, and runs an anchored prefix match
    /// using `self.regex_scratch`. Only non-zero-length prefix matches (`m_end > 0`) evaluate to
    /// `true`.
    ///
    /// Under `encodingErrorPolicy="error"`, malformed character data is reported as a parse error
    /// only if it occurs within the matched prefix span, or at the first character when the regex
    /// fails to match (so trailing malformed bytes past a valid match are ignored).
    ///
    /// # Arguments
    ///
    /// - `re`: Compiled `DfdlRegex` for the statement's `testPattern`.
    /// - `encoding`: Effective character `EncodingKind` in scope at the current term.
    /// - `error_policy_error`: `true` when `dfdl:encodingErrorPolicy="error"`, `false` for `"replace"`.
    /// - `is_utf16_variable_width`: `true` when `dfdl:utf16Width="variable"`, `false` for `"fixed"`.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if the regex matches a non-empty prefix at the current bitstream position, or
    /// `Ok(false)` on a zero-length match or mismatch.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::ImplementationLimit`: Regex VM execution aborted (e.g., step limit exceeded).
    /// - `DFDLErrorKind::Parse`: Invalid sub-byte code or malformed byte sequence inside the checked
    ///   span when `error_policy_error` is `true`, or bit-order enforcement failure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`testKind="pattern"` anchored non-empty match rules)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy` handling)
    fn evaluate_pattern_match(
        &mut self,
        re: &dfdl_core::pattern::DfdlRegex,
        encoding: &dfdl_core::encoding::EncodingKind,
        error_policy_error: bool,
        is_utf16_variable_width: bool,
    ) -> DFDLResult<bool> {
        // Cap lookahead to 64 KiB/chars to bound speculative memory and decoding cost per check.
        // For sub-byte encodings this caps decoded character count; for byte encodings it caps bytes.
        const MAX_PEEK: usize = 65536;
        // Sub-byte encodings (e.g., 5/6/7-bit packed or DFI) read `cb` bits per character.
        if let Some(cb) = dfdl_core::encoding::encoding_char_bits(encoding) {
            // Save reader position and bit order so lookahead is strictly non-consuming.
            let reader_cp = self.reader.checkpoint();
            // Sub-byte encodings such as 5/6/7-bit packed may require a specific bit order;
            // switch temporarily only if the active reader bit order differs, and remember
            // `switched_bo` so we restore `prev_bo` unconditionally after peeking.
            let req_bo = dfdl_core::encoding::encoding_required_bit_order(encoding);
            let prev_bo = self.reader.bit_order();
            let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
            if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
                self.ensure_bit_order(bo)?;
            }
            let mut sub_byte_text = String::new();
            let mut sub_byte_char_count: usize = 0;
            // Record the 0-based index of the first unmapped sub-byte code rather than failing
            // eagerly, because malformed codes beyond the matched prefix must be ignored.
            let mut first_bad_char: Option<usize> = None;
            for _ in 0..MAX_PEEK {
                // Stop cleanly if fewer than `cb` bits remain before EOF (partial trailing bits
                // do not form a complete sub-byte character).
                if self.reader.available_bits() < cb {
                    break;
                }
                match self.reader.read_bits(cb) {
                    Ok(code) => {
                        // Try strict decoding first so we know whether `code` is valid in `encoding`.
                        if let Some(ch) =
                            dfdl_core::encoding::decode_sub_byte_char_strict(code, encoding)
                        {
                            sub_byte_text.push(ch);
                        } else {
                            // Track only the earliest invalid character index, then substitute U+FFFD
                            // via lossy decoding so prefix matching can finish deterministically.
                            if first_bad_char.is_none() {
                                first_bad_char = Some(sub_byte_char_count);
                            }
                            sub_byte_text
                                .push(dfdl_core::encoding::decode_sub_byte_char(code, encoding));
                        }
                        sub_byte_char_count = sub_byte_char_count.saturating_add(1);
                    }
                    // End-of-stream or read error terminates lookahead without error; regex decides match.
                    Err(_) => break,
                }
            }
            // Capture EOF status before rolling back so we can detect truncated lookahead windows (`AUD-M05`).
            let at_eof = self.reader.available_bits() < cb;
            // Restore reader position and original bit order before running the regex VM.
            let _ = self.reader.rollback(reader_cp);
            if switched_bo {
                self.reader.set_bit_order(prev_bo);
            }
            // Run anchored prefix match at offset 0 with runtime `max_regex_steps` budget (`AUD-F09`)
            // and EOF probe so non-matches touching the 65,536-char ceiling raise `ImplementationLimit`.
            let (match_opt, touched_end) = re
                .try_match_prefix_len_with_scratch_steps_and_eof_probe(
                    &sub_byte_text,
                    &mut self.regex_scratch,
                    self.core.limits.max_regex_steps,
                )
                .map_err(|err| {
                    DFDLError::limit(
                        dfdl_core::LimitKind::RegexSteps,
                        &alloc::format!(
                            "Implementation Limit: Pattern statement evaluation aborted: {}",
                            err
                        ),
                    )
                })?;
            // Reject truncated lookahead matches/non-matches that hit `MAX_PEEK` before EOF (`AUD-M05`).
            if !at_eof && sub_byte_char_count >= MAX_PEEK && touched_end {
                return Err(DFDLError::limit_static(dfdl_core::LimitKind::BacktrackBytes,
                    "Implementation Limit: Pattern statement lookahead exceeded maximum buffer window (65536 chars)",
                ));
            }
            // DFDL §7.4: only non-zero-length matches satisfy pattern assertions/discriminators.
            if let Some(m_end) = match_opt.filter(|&n| n > 0) {
                // Convert UTF-8 byte end offset `m_end` into a 0-based character count for comparison
                // with `first_bad_char`. Because `sub_byte_text` holds 1 Rust `char` per sub-byte
                // code unit, `.chars().count()` yields the exact sub-byte unit count consumed.
                let matched_chars = sub_byte_text.get(..m_end).unwrap_or("").chars().count();
                // Reject only if an unmapped sub-byte code fell strictly inside `[0..matched_chars)`.
                // Invalid codes at or after `matched_chars` lie outside the matched token and are
                // deferred until subsequent elements attempt to decode them.
                if error_policy_error && first_bad_char.is_some_and(|idx| idx < matched_chars) {
                    return Err(DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                        "Parse Error: Invalid sub-byte character in pattern statement under encodingErrorPolicy='error'",
                    ));
                }
                return Ok(true);
            }
            // On mismatch (or zero-length match), fail if the first character itself was invalid.
            // Checking index `0` mirrors Daffodil's single-character failure bound on non-matches.
            if error_policy_error && first_bad_char == Some(0) {
                return Err(DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                    "Parse Error: Invalid sub-byte character in pattern statement under encodingErrorPolicy='error'",
                ));
            }
            return Ok(false);
        }

        // Byte-oriented encoding evaluator: decodes `bytes` with char-to-byte offset tracking
        // so `encodingErrorPolicy="error"` inspects strictly the matched (or first-char) byte range.
        // `at_eof` distinguishes a true stream end from truncation at the `MAX_PEEK` boundary.
        let eval_bytes = |regex_scratch: &mut dfdl_core::pattern::RegexScratch,
                          bytes: &[u8],
                          at_eof: bool|
         -> DFDLResult<bool> {
            // Trim any split trailing multi-byte scalar when cutting before true EOF (`AUD-03`).
            let trimmed = if at_eof {
                bytes
            } else {
                super::trim_incomplete_trailing_char(bytes, *encoding, is_utf16_variable_width)
            };
            // Decode lossily to UTF-8 `text` while recording source byte offsets per decoded char.
            // `offsets[i]` holds the starting byte offset in `trimmed` of decoded character `i`.
            let (text, offsets) =
                dfdl_core::encoding::try_decode_text_bytes_with_offsets_and_utf16_width(
                    trimmed,
                    encoding,
                    is_utf16_variable_width,
                )?;
            // Match anchored at byte offset 0 of `text` with runtime `max_regex_steps` budget (`AUD-F09`).
            let max_steps = self.core.limits.max_regex_steps;
            let (match_opt, touched_end) = re
                .try_match_prefix_len_with_scratch_steps_and_eof_probe(
                    &text,
                    regex_scratch,
                    max_steps,
                )
                .map_err(|err| {
                    DFDLError::limit(
                        dfdl_core::LimitKind::RegexSteps,
                        &alloc::format!(
                            "Implementation Limit: Pattern statement evaluation aborted: {}",
                            err
                        ),
                    )
                })?;
            // If lookahead stopped before EOF and VM evaluation depended on the window boundary,
            // abort instead of silently returning `Ok(false)` or truncating semantics (`AUD-03`).
            if !at_eof && touched_end {
                return Err(DFDLError::limit_static(dfdl_core::LimitKind::BacktrackBytes,
                    "Implementation Limit: Pattern statement lookahead exceeded maximum buffer window (65536 bytes)",
                ));
            }
            // Non-empty prefix match (`m_end > 0`): verify no malformed bytes were consumed.
            if let Some(m_end) = match_opt.filter(|&n| n > 0) {
                if error_policy_error {
                    let matched_chars = text.get(..m_end).unwrap_or("").chars().count();
                    let matched_byte_end = offsets
                        .get(matched_chars)
                        .copied()
                        .unwrap_or(trimmed.len())
                        .min(trimmed.len());
                    let slice = trimmed.get(..matched_byte_end).unwrap_or(&[]);
                    // Re-check strictly over `[0..matched_byte_end)` for invalid encoding sequences.
                    if dfdl_core::encoding::has_malformed_input_with_utf16_width(
                        slice,
                        encoding,
                        is_utf16_variable_width,
                    ) {
                        return Err(DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                            "Parse Error: Malformed character data in pattern statement under encodingErrorPolicy='error'",
                        ));
                    }
                }
                return Ok(true);
            }
            // Pattern did not match (or matched 0 chars): under `encodingErrorPolicy="error"`,
            // validate only the first character's source bytes (`offsets[1]`), since a non-match
            // must still fail if the very first character at the current position is malformed.
            if error_policy_error && !trimmed.is_empty() {
                let first_end = offsets
                    .get(1)
                    .copied()
                    .unwrap_or(trimmed.len())
                    .min(trimmed.len());
                let slice = trimmed.get(..first_end).unwrap_or(&[]);
                // Only inspect `[0..first_end)` so malformed bytes later in the buffer do not
                // turn a legitimate regex mismatch into an encoding error.
                if dfdl_core::encoding::has_malformed_input_with_utf16_width(
                    slice,
                    encoding,
                    is_utf16_variable_width,
                ) {
                    return Err(DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                        "Parse Error: Malformed character data in pattern statement under encodingErrorPolicy='error'",
                    ));
                }
            }
            Ok(false)
        };

        // Zero-copy fast path when the reader is byte-aligned and exposes a contiguous slice.
        // Probe `MAX_PEEK + 1` bytes so an exact 65,536-byte input at EOF is NOT misclassified
        // as truncated (`AUD-03`).
        let probe_len = MAX_PEEK.saturating_add(1);
        if let Some(slice) = self.reader.peek_bytes(probe_len) {
            let is_eof = slice.len() <= MAX_PEEK;
            let window = if is_eof {
                slice
            } else {
                slice.get(..MAX_PEEK).unwrap_or(slice)
            };
            return eval_bytes(&mut self.regex_scratch, window, is_eof);
        }
        // Unaligned or fragmented bitstream fallback: read up to `MAX_PEEK + 1` bytes and roll back.
        let reader_cp = self.reader.checkpoint();
        let mut buf = Vec::new();
        let mut hit_eof = false;
        for _ in 0..probe_len {
            // Stop once the reader hits bit/byte EOF so `hit_eof` accurately reflects end of input.
            if self.reader.is_eof() {
                hit_eof = true;
                break;
            }
            // Read 8 bits per byte via `read_bits(8)` to handle arbitrary bit alignments uniformly.
            if let Ok(b) = self.reader.read_bits(8) {
                if dfdl_core::util::try_push(&mut buf, b as u8).is_err() {
                    let _ = self.reader.rollback(reader_cp);
                    return Err(DFDLError::limit_static(
                        dfdl_core::LimitKind::OutOfMemory,
                        "Implementation Limit: out of memory buffering assertion pattern lookahead",
                    ));
                }
            } else {
                // Fewer than 8 bits left at stream tail also counts as EOF for byte decoding.
                hit_eof = true;
                break;
            }
        }
        // Roll back before running regex/error-policy evaluation so the reader never advances.
        let _ = self.reader.rollback(reader_cp);
        let is_eof = hit_eof || buf.len() <= MAX_PEEK;
        if !is_eof {
            buf.truncate(MAX_PEEK);
        }
        eval_bytes(&mut self.regex_scratch, &buf, is_eof)
    }

    /// Peeks at most one decoded Unicode scalar value from the bitstream without advancing the reader.
    ///
    /// Used as a dedicated fast path for `testPattern="."` and `testPattern="^."` statements,
    /// avoiding the 64 KiB lookahead buffer allocated by `Self::evaluate_pattern_match` when only
    /// EOF / line-terminator status of the next character is needed.
    ///
    /// Supports sub-byte encodings, zero-allocation byte-aligned fast paths via
    /// `EncodingKind::peek_one_char`, and bit-unaligned multi-byte UTF-8/UTF-16/UTF-32/single-byte
    /// reads using a 4-byte stack buffer.
    ///
    /// # Arguments
    ///
    /// - `encoding`: Effective character `EncodingKind` at the current element.
    /// - `error_policy_error`: `true` when `dfdl:encodingErrorPolicy="error"`, failing on invalid
    ///   sub-byte codes or malformed byte sequences instead of returning U+FFFD.
    /// - `is_utf16_variable_width`: `true` when `dfdl:utf16Width="variable"`, `false` for `"fixed"`.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(ch))`: First decoded character at the current position.
    /// - `Ok(None)`: Reader is at EOF or lacks enough bits for a single sub-byte/UTF-16 unit.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when `error_policy_error` is `true` and the peeked character
    /// bytes/bits are malformed, or propagates bit-order / reader errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Pattern test semantics)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Character encoding and error policy)
    fn peek_first_pattern_char(
        &mut self,
        encoding: &dfdl_core::encoding::EncodingKind,
        error_policy_error: bool,
        is_utf16_variable_width: bool,
    ) -> DFDLResult<Option<char>> {
        // Sub-byte encoding path: enforce required bit order temporarily and peek `cb` bits.
        if let Some(cb) = dfdl_core::encoding::encoding_char_bits(encoding) {
            let req_bo = dfdl_core::encoding::encoding_required_bit_order(encoding);
            let prev_bo = self.reader.bit_order();
            let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
            if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
                self.ensure_bit_order(bo)?;
            }
            // Fewer than `cb` bits left means no complete character exists (EOF for `.`).
            if self.reader.available_bits() < cb {
                // Restore caller's bit order before returning `Ok(None)`.
                if switched_bo {
                    self.reader.set_bit_order(prev_bo);
                }
                return Ok(None);
            }
            // Checkpoint, read one `cb`-bit character code, then immediately restore stream state.
            let cp = self.reader.checkpoint();
            let code_res = self.reader.read_bits(cb);
            let _ = self.reader.rollback(cp);
            if switched_bo {
                self.reader.set_bit_order(prev_bo);
            }
            let code = code_res?;
            // Under `encodingErrorPolicy="error"`, reject unmapped sub-byte codes with a Parse error.
            if error_policy_error {
                let ch = dfdl_core::encoding::decode_sub_byte_char_strict(code, encoding).ok_or_else(|| {
                    DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                        "Parse Error: Invalid sub-byte character in pattern statement under encodingErrorPolicy='error'",
                    )
                })?;
                return Ok(Some(ch));
            }
            // Under `encodingErrorPolicy="replace"`, map invalid codes via lossy replacement.
            return Ok(Some(dfdl_core::encoding::decode_sub_byte_char(
                code, encoding,
            )));
        }
        // No bytes remain in the stream.
        if self.reader.is_eof() {
            return Ok(None);
        }
        // Zero-alloc byte-aligned slice fast path delegated to `EncodingKind::peek_one_char_with_utf16_width`.
        // Peeking 4 bytes suffices for the widest single UTF-8 / UTF-16 surrogate / UTF-32 char;
        // guard against empty slices in case `is_eof()` missed a zero-length chunk boundary.
        if self.reader.is_byte_aligned() {
            if let Some(slice) = self.reader.peek_bytes(4) {
                if !slice.is_empty() {
                    return encoding
                        .peek_one_char_with_utf16_width(slice, error_policy_error, is_utf16_variable_width)
                        .map_err(|_| {
                            DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                                "Parse Error: Malformed character data in pattern statement under encodingErrorPolicy='error'",
                            )
                        });
                }
            }
        }
        // Bit-unaligned or non-contiguous fallback: read just enough bytes for one character
        // into a 4-byte stack buffer, then roll back the checkpoint.
        let cp = self.reader.checkpoint();
        let mut stack = [0u8; 4];
        let mut buf_len: usize = 0;
        // Bounded helper pushing up to 4 bytes into `stack` without heap allocation.
        // Out-of-bounds indices are safely ignored via `.get_mut(*len)`.
        let push_stack = |stack: &mut [u8; 4], len: &mut usize, b: u8| {
            if let Some(slot) = stack.get_mut(*len) {
                *slot = b;
                *len = len.saturating_add(1);
            }
        };
        match encoding {
            dfdl_core::encoding::EncodingKind::Utf8 => {
                // Read UTF-8 lead byte and derive expected sequence length (`1..=4` bytes).
                if self.reader.available_bits() >= 8 {
                    let lead = self.reader.read_bits(8)? as u8;
                    push_stack(&mut stack, &mut buf_len, lead);
                    let expected_len = dfdl_core::encoding::utf8_sequence_len(lead);
                    // Consume only valid continuation bytes obeying RFC 3629 maximal-subpart bounds.
                    for cont_idx in 0..expected_len.saturating_sub(1) {
                        if self.reader.available_bits() < 8 {
                            break;
                        }
                        let cont = self.reader.read_bits(8)? as u8;
                        if !dfdl_core::encoding::utf8_is_valid_continuation(lead, cont_idx, cont) {
                            break;
                        }
                        push_stack(&mut stack, &mut buf_len, cont);
                    }
                }
            }
            dfdl_core::encoding::EncodingKind::Utf16Be
            | dfdl_core::encoding::EncodingKind::Utf16Le => {
                // Read the first 16-bit code unit (or single trailing byte if truncated).
                // Integer division by 8 ensures we only read complete bytes.
                let first_units = self.reader.available_bits() / 8;
                if first_units == 0 {
                    // Fewer than 8 bits remain: cannot decode even a partial byte; return EOF.
                    return Ok(None);
                }
                // Read 1 byte (for truncated odd-byte tail) or 2 bytes (one UTF-16 code unit).
                let need = first_units.min(2);
                for _ in 0..need {
                    let b = self.reader.read_bits(8)? as u8;
                    push_stack(&mut stack, &mut buf_len, b);
                }
                // Under `utf16Width="variable"`, if the first code unit is a UTF-16 high surrogate
                // (`0xD800..=0xDBFF`), also read the low-surrogate pair when at least 16 more bits
                // remain. Under `utf16Width="fixed"`, each 16-bit code unit is decoded independently
                // without pairing surrogates (`AUD-M08`).
                if is_utf16_variable_width && buf_len == 2 && self.reader.available_bits() >= 16 {
                    let is_be = *encoding == dfdl_core::encoding::EncodingKind::Utf16Be;
                    let u = if is_be {
                        u16::from_be_bytes([stack[0], stack[1]])
                    } else {
                        u16::from_le_bytes([stack[0], stack[1]])
                    };
                    // Check UTF-16 high-surrogate range; BMP scalars and unpaired surrogates stop at 2 bytes.
                    if (0xD800..=0xDBFF).contains(&u) {
                        for _ in 0..2 {
                            let b = self.reader.read_bits(8)? as u8;
                            push_stack(&mut stack, &mut buf_len, b);
                        }
                    }
                }
            }
            dfdl_core::encoding::EncodingKind::Ucs2Be
            | dfdl_core::encoding::EncodingKind::Ucs2Le => {
                // UCS-2 is strictly fixed 16-bit BMP code units (no surrogate pairs).
                let first_units = self.reader.available_bits() / 8;
                if first_units == 0 {
                    return Ok(None);
                }
                let need = first_units.min(2);
                for _ in 0..need {
                    let b = self.reader.read_bits(8)? as u8;
                    push_stack(&mut stack, &mut buf_len, b);
                }
            }
            dfdl_core::encoding::EncodingKind::Utf32Be
            | dfdl_core::encoding::EncodingKind::Utf32Le => {
                // Read up to one 4-byte UTF-32 code unit (fewer bytes if truncated near EOF).
                let need = (self.reader.available_bits() / 8).min(4);
                for _ in 0..need {
                    let b = self.reader.read_bits(8)? as u8;
                    push_stack(&mut stack, &mut buf_len, b);
                }
            }
            _ => {
                // Fixed 8-bit single-byte encodings (ASCII, ISO-8859-1, EBCDIC variants, etc.).
                if self.reader.available_bits() >= 8 {
                    let b = self.reader.read_bits(8)? as u8;
                    push_stack(&mut stack, &mut buf_len, b);
                }
            }
        }
        // Restore reader position before decoding the stack buffer.
        let _ = self.reader.rollback(cp);
        let buf = stack.get(..buf_len).unwrap_or(&[]);
        // Fewer than 8 bits remained (e.g., sub-byte tail on a byte encoding): treat as EOF.
        if buf.is_empty() {
            return Ok(None);
        }
        // Enforce `encodingErrorPolicy="error"` on the single-character byte buffer,
        // respecting `dfdl:utf16Width` per GFD-R-P.240 §11.2.
        if error_policy_error
            && dfdl_core::encoding::has_malformed_input_with_utf16_width(
                buf,
                encoding,
                is_utf16_variable_width,
            )
        {
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                "Parse Error: Malformed character data in pattern statement under encodingErrorPolicy='error'",
            ));
        }
        // Decode the validated (or lossy-replaced) single character and extract the first scalar.
        let s = dfdl_core::encoding::decode_text_bytes(buf, encoding)?;
        Ok(s.chars().next())
    }

    /// Evaluates all `testKind="pattern"` `<dfdl:assert>` statements attached to `term`.
    ///
    /// Pattern asserts run prior to element value parsing/decoding (DFDL §9.5) and match strictly
    /// against the unconsumed bitstream without advancing the reader. Expression asserts
    /// (`TestKind::Expression`) are skipped here and evaluated later by `Self::evaluate_asserts`.
    ///
    /// Handles `.` / `^.` via `Self::peek_first_pattern_char`, empty patterns as `false`, and
    /// `FailureType::RecoverableError` by recording a `DFDLErrorKind::Validation` error in
    /// `self.validation_errors` while continuing execution.
    ///
    /// # Arguments
    ///
    /// - `term`: Semantic schema term whose pattern assertions are being checked.
    /// - `elem_name`: Active element name when `term` is an element, or `None` for model groups.
    /// - `builder`: In-progress `InfosetBuilder` used only to evaluate failure `message` expressions.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all pattern assertions pass (or fail only with `FailureType::RecoverableError`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on the first failing `FailureType::ProcessingError` pattern
    /// assert, or propagates encoding/implementation-limit/path errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`testKind="pattern"` matching rules)
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert` failure types and messages)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order before element parsing)
    pub(crate) fn evaluate_pattern_asserts(
        &mut self,
        term: &SemanticTerm,
        elem_name: Option<&str>,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<()> {
        // Fast guard: skip schema plan lookup when the term has no pattern asserts.
        // `stmt_flags` summarizes lowered statement kinds on `SemanticTerm` without hash lookups.
        if !term.stmt_flags.has_pattern_asserts() {
            return Ok(());
        }
        // Fetch lowered statement plan; missing plan or empty list means nothing to evaluate.
        let asserts = self
            .core
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.asserts.as_deref())
            .unwrap_or(&[]);
        // Defensive guard in case `stmt_flags` bit is set without populated plan items.
        if asserts.is_empty() {
            return Ok(());
        }
        // Evaluate each pattern assert in schema declaration order.
        for (assert_idx, assert_item) in asserts.iter().enumerate() {
            // Skip expression assertions; they run after value/children parsing in `evaluate_asserts`.
            if assert_item.test_kind != TestKind::Pattern {
                continue;
            }
            let pat = assert_item.test_expr.as_str();
            // Resolve effective encoding (dynamic expression or static property) and
            // `encodingErrorPolicy` at `term` on each pattern assert iteration.
            let enc_for_pattern = self.eff_encoding_sir(term);
            let err_policy = term.framing.encoding_error_policy_error;
            let utf16_var = term.framing.utf16_width == dfdl_sir::common::Utf16Width::Variable;
            // Fetch optional precompiled entry (AST + deferred error + namespace env) for `message`.
            let msg_entry = self.core.schema.term_expr_entry(
                term.id,
                dfdl_sir::semantic::ExprOrigin::AssertMessage(assert_idx),
            );
            let msg_ns_env = msg_entry.and_then(|e| e.ns_env.as_deref());
            // Lazy message evaluator closure invoked only when the assert fails and has a custom message.
            // Forwards `msg_ns_env` so prefixed QNames in pattern assert messages resolve (`AUD-F20`).
            let eval_pat_msg = |this: &mut Self, raw_m: &str| -> DFDLResult<String> {
                let full_path = builder.try_current_path_for_element(elem_name)?;
                this.with_expr_context(builder, &full_path, Some(term.id), msg_ns_env, |msg_ctx| {
                    eval_statement_message(raw_m, msg_entry, msg_ctx, "Assertion")
                })
            };
            // Single-char non-line-terminator optimization for `.` and `^.`:
            // Both `.` and `^.` require at least one non-line-terminator character at the current
            // bitstream offset, so peeking a single decoded character is exact and avoids 64 KiB
            // buffer allocation on high-frequency existence assertions.
            if pat == "." || pat == "^." {
                let first_ch =
                    self.peek_first_pattern_char(&enc_for_pattern, err_policy, utf16_var)?;
                // DFDL regex `.` excludes LF, CR, NEL (U+0085), LS (U+2028), and PS (U+2029).
                let matches_dot = first_ch.is_some_and(|c| {
                    !matches!(c, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
                });
                if !matches_dot {
                    // Build failure message from custom `message` property or standard EOF/newline text.
                    let msg = match assert_item.message.as_deref() {
                        Some(m) => eval_pat_msg(self, m)?,
                        None => String::from("unexpected EOF or line terminator for pattern '.'"),
                    };
                    if assert_item.failure_type == FailureType::RecoverableError {
                        // Record validation diagnostic and track dropped count on overflow (`AUD-F20`).
                        let vmsg = alloc::format!("Validation Error: Assertion failed: {}", msg);
                        self.push_validation_error(DFDLError::validation(
                            dfdl_core::ValidationKind::RecoverableAssert,
                            &vmsg,
                        ));
                        continue;
                    }
                    // ProcessingError failure aborts the current branch/parse immediately.
                    return Err(format_assertion_parse_error(msg));
                }
                continue;
            }

            // General regex evaluation: empty pattern can never produce a non-zero-length match.
            let is_true = if pat.is_empty() {
                false
            } else if let Some(ref re) = assert_item.compiled_regex {
                // Prefer precompiled regex cached during semantic lowering.
                self.evaluate_pattern_match(re, &enc_for_pattern, err_policy, utf16_var)?
            } else {
                // Fallback runtime regex compilation: propagate nesting/compile limits and
                // syntax SDEs instead of silently collapsing them to `false` (`AUD-F08`).
                let re = dfdl_core::pattern::DfdlRegex::with_options(
                    pat,
                    dfdl_core::pattern::CompileOptions::for_work_budget(
                        self.core.limits.max_expression_work,
                    ),
                )
                .map_err(|err| {
                    let kind = match err.kind {
                        dfdl_core::pattern::RegexErrorKind::NestingLimitExceeded
                        | dfdl_core::pattern::RegexErrorKind::CompilationFailed => {
                            DFDLErrorKind::ImplementationLimit
                        }
                        _ => DFDLErrorKind::SchemaDefinition,
                    };
                    DFDLError::from_class(
                        dfdl_core::ErrorClass::SchemaDefinition(dfdl_core::SdeKind::InvalidRegex)
                            .project_to_kind(kind),
                        &alloc::format!("Invalid regex pattern '{}': {}", pat, err),
                    )
                })?;
                self.evaluate_pattern_match(&re, &enc_for_pattern, err_policy, utf16_var)?
            };

            if !is_true {
                // Evaluate custom `message` expression or format the failing pattern string.
                let msg = match assert_item.message.as_deref() {
                    Some(m) => eval_pat_msg(self, m)?,
                    None => alloc::format!("for pattern '{}'", assert_item.test_expr),
                };
                // RecoverableError logs a validation error; ProcessingError aborts parsing immediately.
                // `try_push` bounds stored validation errors without aborting parse execution.
                if assert_item.failure_type == FailureType::RecoverableError {
                    let vmsg = alloc::format!("Validation Error: Assertion failed: {}", msg);
                    self.push_validation_error(DFDLError::validation(
                        dfdl_core::ValidationKind::RecoverableAssert,
                        &vmsg,
                    ));
                    continue;
                }
                return Err(format_assertion_parse_error(msg));
            }
        }
        Ok(())
    }

    /// Evaluates a term's optional `<dfdl:discriminator>` statement and updates `pou_stack`.
    ///
    /// Per DFDL §7.6, at most one discriminator may appear at an annotation point:
    /// - For `TestKind::Expression`, evaluates the precompiled expression entry (or dynamic AST),
    ///   optionally validates strict boolean coercion when `allow_expression_result_coercion` is
    ///   `false`, and derives truthiness via XPath 2.0 Effective Boolean Value (`eval_xpath_ebv`).
    ///   Non-fatal expression errors (or `DFDLErrorCode::MissingNode`) cause the discriminator to
    ///   evaluate to `false` rather than aborting, enabling choice/array backtracking.
    /// - For `TestKind::Pattern`, matches directly against the unconsumed input bitstream.
    ///
    /// When the discriminator evaluates to `true`, the innermost undiscriminated
    /// `PointOfUncertainty` on `self.pou_stack` is marked `is_discriminated = true`. When it
    /// evaluates to `false`, returns a `DFDLErrorKind::Parse` error (using a zero-allocation static
    /// message on hot PoU-backtracking paths when no custom message or diagnostics are needed).
    ///
    /// # Arguments
    ///
    /// - `term`: Semantic schema term whose discriminator (if any) is evaluated.
    /// - `elem_name`: Active element name when `term` is an element, or `None` for model groups.
    /// - `builder`: In-progress `InfosetBuilder` providing infoset context for expressions/messages.
    ///
    /// # Returns
    ///
    /// `Ok(())` if `term` has no discriminator or the discriminator evaluates to `true`.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse`: Discriminator evaluated to `false` (or failed a pattern encoding check).
    /// - `DFDLErrorKind::SchemaDefinition` / fatal errors: Strict coercion violations, invalid syntax,
    ///   or fatal expression errors other than `MissingNode`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator` semantics)
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Resolving Points of Uncertainty)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Effective Boolean Value)
    pub(crate) fn evaluate_discriminator(
        &mut self,
        term: &SemanticTerm,
        elem_name: Option<&str>,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<()> {
        if let Some(disc) = self
            .core
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.discriminator.as_deref())
        {
            let disc_expr = &disc.raw;
            // Pattern discriminators match against the input data stream (reader), not the XML infoset.
            // Only expression discriminators with path navigation require building the active document.
            // Empty expression bodies (`ast_opt == None` for `TestKind::Expression`) evaluate to
            // `true`, whereas empty patterns (`TestKind::Pattern`) fail the non-empty match rule.
            // Resolve precompiled discriminator AST or surface deferred lowering-time SDE (`SIR-01`).
            let ast_opt = if disc.test_kind == TestKind::Expression {
                self.core
                    .schema
                    .resolve_term_expr(term.id, dfdl_sir::semantic::ExprOrigin::Discriminator)?
                    .and_then(|e| e.ast.as_ref())
            } else {
                // Pattern discriminators do not use an expression AST.
                None
            };
            // Avoid computing full element paths unless the expression actually navigates paths.
            // Expressions like `{ fn:true() }` or `{ $var eq 1 }` evaluate safely against root.
            let needs_doc = ast_opt.is_some_and(|a| a.needs_full_current_path());
            let current_path = if needs_doc {
                builder.try_current_path_for_element(elem_name)?
            } else {
                dfdl_core::types::InfosetPath::root()
            };
            // Populated only when an expression evaluates to `false` (with diagnostics enabled)
            // or raises a non-fatal / `MissingNode` evaluation error.
            let mut eval_cause: Option<String> = None;
            let is_true = match disc.test_kind {
                TestKind::Expression => {
                    if let Some(ast) = ast_opt {
                        // Look up `allow_expression_result_coercion` tunable flag before entering
                        // the `&mut self` closure borrow on `with_expr_context`.
                        let allow_coercion = self.options.allow_expression_result_coercion;
                        // Only collect path-value diagnostics when a custom message exists or when
                        // there is no active PoU (so failure is user-visible rather than backtracked).
                        let collect_diag_on_fail = disc.message.is_some() || self.pou.is_empty();
                        // Respect general-interpreter override flags (e.g. for extensions/debugging).
                        let force_general = self.core.fused_telemetry.force_general_exec
                            || self.is_general_expr_eval_forced();
                        // Look up compiled expression entry (including namespace bindings `ns_env`).
                        let disc_entry = self.core.schema.term_expr_entry(
                            term.id,
                            dfdl_sir::semantic::ExprOrigin::Discriminator,
                        );
                        // Lot S1: short-circuit constant-folded `AlwaysTrue` discriminator when
                        // coercion permits or value is already boolean.
                        if !force_general
                            && disc.static_outcome == Some(true)
                            && (allow_coercion
                                || disc_entry
                                    .and_then(|e| e.bound_op.as_ref())
                                    .is_some_and(|op| {
                                        matches!(
                                            op,
                                            dfdl_sir::semantic::BoundExprOp::Literal(
                                                dfdl_core::infoset::DfdlValue::Boolean(true)
                                            )
                                        )
                                    }))
                        {
                            true
                        } else {
                            // Outer `DFDLResult` propagates structural/coercion/EBV errors (SDEs), while
                            // inner `Result<bool, DFDLError>` defers expression evaluation errors so
                            // `MissingNode` and non-fatal errors can backtrack active PoUs cleanly.
                            // Pass `disc_entry`'s lexical XML namespace environment (`ns_env`) so
                            // QName prefixes inside the discriminator expression resolve accurately.
                            let res = self.with_expr_context(
                            builder,
                            &current_path,
                            Some(term.id),
                            disc_entry.and_then(|e| e.ns_env.as_deref()),
                            |ctx| -> DFDLResult<Result<bool, DFDLError>> {
                                // Prefer precompiled/bytecode expression entry when available;
                                // `force_general` bypasses specialized fast paths when requested.
                                let eval_res = match disc_entry {
                                    Some(entry) => {
                                        dfdl_expression::eval_compiled_expr(entry, ctx, force_general)
                                    }
                                    // Dynamic AST fallback for discriminators without a compiled entry.
                                    None => dfdl_expression::eval_expr(ast, ctx),
                                };
                                match eval_res {
                                    Ok(val) => {
                                        if !allow_coercion {
                                            // Enforce explicit boolean typing when coercion is disallowed.
                                            dfdl_kernel::shared::coercion::validate_expression_result_coercion(
                                                &val,
                                                &DfdlSimpleType::Boolean,
                                            )?;
                                        }
                                        // Convert expression result to boolean per XPath 2.0 EBV rules.
                                        let b = dfdl_expression::eval_xpath_ebv(&val)?;
                                        if !b && collect_diag_on_fail {
                                            // Walk the AST to gather unique referenced infoset paths
                                            // and include their evaluated values in the failure cause.
                                            let mut paths = Vec::new();
                                            /// Recursively collects distinct `InfosetPath` references from an
                                            /// `ExprAst` subtree in left-to-right evaluation order.
                                            ///
                                            /// Used solely for post-failure diagnostics so users can inspect
                                            /// the runtime values of referenced nodes when a discriminator fails.
                                            ///
                                            /// # Arguments
                                            ///
                                            /// - `node`: Current AST node being inspected.
                                            /// - `paths`: Accumulator of deduplicated `InfosetPath` references.
                                            fn collect_paths<'a>(
                                                node: &'a dfdl_core::expr::ast::ExprAst,
                                                paths: &mut Vec<&'a dfdl_core::types::InfosetPath>,
                                            ) {
                                                match node {
                                                    // Leaf infoset path reference: record once in encounter order
                                                    // without requiring `Hash` or sorting allocations.
                                                    dfdl_core::expr::ast::ExprAst::Path(p) => {
                                                        if !paths.iter().any(|existing| existing == &p) {
                                                            paths.push(p);
                                                        }
                                                    }
                                                    // Unary expression: descend into the inner operand.
                                                    dfdl_core::expr::ast::ExprAst::Unary { expr, .. } => {
                                                        collect_paths(expr, paths);
                                                    }
                                                    // Binary expression: collect left operand paths before right.
                                                    dfdl_core::expr::ast::ExprAst::Binary {
                                                        left,
                                                        right,
                                                        ..
                                                    } => {
                                                        collect_paths(left, paths);
                                                        collect_paths(right, paths);
                                                    }
                                                    // Conditional expression: inspect condition and both branches.
                                                    dfdl_core::expr::ast::ExprAst::IfThenElse {
                                                        cond,
                                                        then_expr,
                                                        else_expr,
                                                    } => {
                                                        collect_paths(cond, paths);
                                                        collect_paths(then_expr, paths);
                                                        collect_paths(else_expr, paths);
                                                    }
                                                    // Function call: inspect every argument expression in order.
                                                    dfdl_core::expr::ast::ExprAst::FnCall { args, .. } => {
                                                        for a in args {
                                                            collect_paths(a, paths);
                                                        }
                                                    }
                                                    // Literals and variable references have no infoset paths.
                                                    _ => {}
                                                }
                                            }
                                            collect_paths(ast, &mut paths);
                                            // Re-evaluate each referenced path best-effort; missing paths
                                            // are silently omitted from the diagnostic string.
                                            let mut path_vals = Vec::new();
                                            for p in paths {
                                                let path_ast = dfdl_core::expr::ast::ExprAst::Path(p.clone());
                                                if let Ok(v) = dfdl_expression::eval_expr(&path_ast, ctx) {
                                                    path_vals.push(alloc::format!("{} = {}", p, v));
                                                }
                                            }
                                            // Include evaluated operand values when at least one path resolved.
                                            if path_vals.is_empty() {
                                                eval_cause = Some(alloc::string::String::from(
                                                    "expression evaluated to false",
                                                ));
                                            } else {
                                                eval_cause = Some(alloc::format!(
                                                    "expression evaluated to false: {}",
                                                    path_vals.join(", ")
                                                ));
                                            }
                                        }
                                        Ok(Ok(b))
                                    }
                                    // Forward expression evaluation error to outer PoU/fatal classifier.
                                    Err(e) => Ok(Err(e)),
                                }
                            },
                        )?;
                            match res {
                                Ok(b) => b,
                                // Propagate fatal errors immediately, except `MissingNode` which
                                // turns a discriminator false so speculative PoU branches can backtrack.
                                Err(e)
                                    if e.is_fatal()
                                        && e.code
                                            != Some(
                                                dfdl_core::error::DFDLErrorCode::MissingNode,
                                            ) =>
                                {
                                    return Err(e);
                                }
                                Err(e) => {
                                    // Non-fatal expression error (or `MissingNode`): record cause and fail.
                                    eval_cause =
                                        Some(alloc::format!("evaluation error: {}", e.message));
                                    false
                                }
                            }
                        }
                    } else {
                        // DFDL §7.3.1 / §7.4.1 / §18.1: An empty expression body is an SDE, never `true`.
                        return Err(DFDLError::sde_static(
                            dfdl_core::SdeKind::ExpressionSyntax,
                            "Schema Definition Error: Empty expression in dfdl:assert or dfdl:discriminator",
                        ));
                    }
                }
                TestKind::Pattern => {
                    let disc_pat = disc_expr.as_str();
                    if disc_pat.is_empty() {
                        // Empty pattern can never match a non-zero-length prefix.
                        false
                    } else if disc_pat == "." || disc_pat == "^." {
                        // Single-char non-line-terminator fast path matching `.` and `^.`.
                        let enc_for_pattern = self.eff_encoding_sir(term);
                        let utf16_var =
                            term.framing.utf16_width == dfdl_sir::common::Utf16Width::Variable;
                        self.peek_first_pattern_char(
                            &enc_for_pattern,
                            term.framing.encoding_error_policy_error,
                            utf16_var,
                        )?
                        .is_some_and(|c| {
                            !matches!(c, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
                        })
                    } else {
                        // DFDL §7.4: testKind="pattern" matches strictly against the input bitstream.
                        let enc_for_pattern = self.eff_encoding_sir(term);
                        let utf16_var =
                            term.framing.utf16_width == dfdl_sir::common::Utf16Width::Variable;
                        if let Some(ref re) = disc.regex {
                            // Prefer precompiled regex attached to the discriminator plan.
                            self.evaluate_pattern_match(
                                re,
                                &enc_for_pattern,
                                term.framing.encoding_error_policy_error,
                                utf16_var,
                            )?
                        } else {
                            // Fallback runtime compilation: propagate limits and syntax SDEs (`AUD-F08`).
                            let re = dfdl_core::pattern::DfdlRegex::with_options(
                                disc_pat,
                                dfdl_core::pattern::CompileOptions::for_work_budget(
                                    self.core.limits.max_expression_work,
                                ),
                            )
                            .map_err(|err| {
                                let kind = match err.kind {
                                    dfdl_core::pattern::RegexErrorKind::NestingLimitExceeded
                                    | dfdl_core::pattern::RegexErrorKind::CompilationFailed => {
                                        DFDLErrorKind::ImplementationLimit
                                    }
                                    _ => DFDLErrorKind::SchemaDefinition,
                                };
                                DFDLError::from_class(
                                    dfdl_core::ErrorClass::SchemaDefinition(
                                        dfdl_core::SdeKind::InvalidRegex,
                                    )
                                    .project_to_kind(kind),
                                    &alloc::format!(
                                        "Invalid regex pattern '{}': {}",
                                        disc_pat,
                                        err
                                    ),
                                )
                            })?;
                            self.evaluate_pattern_match(
                                &re,
                                &enc_for_pattern,
                                term.framing.encoding_error_policy_error,
                                utf16_var,
                            )?
                        }
                    }
                }
            };

            if !is_true {
                // Fast static error path inside an active PoU when no custom message or cause is needed.
                // Avoids path construction and string allocation during speculative backtracking.
                if disc.message.is_none() && eval_cause.is_none() && !self.pou.is_empty() {
                    return Err(DFDLError::parse_static(dfdl_core::ParseKind::AssertionFailed,
                        "Parse Error: Assertion failed: Discriminator failed (expression evaluated to false)",
                    ));
                }
                // Format custom `message` expression, diagnostic cause, or raw discriminator test.
                let raw_msg = if let Some(ref m_str) = disc.message {
                    // Evaluate custom `message` property against the failing term's full infoset path,
                    // passing the message expression's lexical XML namespace environment (`ns_env`).
                    let msg_entry = self.core.schema.term_expr_entry(
                        term.id,
                        dfdl_sir::semantic::ExprOrigin::DiscriminatorMessage,
                    );
                    let full_path = builder.try_current_path_for_element(elem_name)?;
                    self.with_expr_context(
                        builder,
                        &full_path,
                        Some(term.id),
                        msg_entry.and_then(|e| e.ns_env.as_deref()),
                        |msg_ctx| {
                            eval_statement_message(m_str, msg_entry, msg_ctx, "Discriminator")
                        },
                    )?
                } else if let Some(ref cause) = eval_cause {
                    // Include collected path-value or evaluation-error details for top-level diagnostics.
                    alloc::format!("Discriminator failed for '{}' ({})", disc_expr, cause)
                } else {
                    // Generic pattern or unannotated expression failure message.
                    alloc::format!("Discriminator failed for '{}'", disc_expr)
                };
                return Err(format_assertion_parse_error(raw_msg));
            } else if let Some(pou) = self
                .pou
                .stack
                .iter_mut()
                .rev()
                .find(|p| !p.is_discriminated)
            {
                // Discriminate only the innermost undiscriminated Point of Uncertainty (DFDL §9.3)
                // so backtracking cannot unwind past this branch/occurrence, while any enclosing
                // outer PoUs remain uncommitted unless separately discriminated.
                pou.is_discriminated = true;
            }
        }
        Ok(())
    }

    /// Evaluates all `testKind="expression"` `<dfdl:assert>` statements attached to `term`.
    ///
    /// Expression asserts run after element value decoding or group parsing completes (DFDL §9.5),
    /// skipping pattern asserts (already evaluated by `Self::evaluate_pattern_asserts`).
    ///
    /// Enforces `allow_expression_result_coercion` when `false`, evaluates XPath Effective Boolean
    /// Value via `eval_xpath_ebv`, and promotes `DFDLErrorCode::MissingNode` expression errors on
    /// `FailureType::ProcessingError` asserts to a fatal `DFDLErrorKind::SchemaDefinition` error
    /// (matching Daffodil TDML `assertSDENotPE1`).
    ///
    /// # Arguments
    ///
    /// - `term`: Semantic schema term whose expression assertions are being checked.
    /// - `elem_name`: Active element name when `term` is an element, or `None` for model groups.
    /// - `builder`: In-progress `InfosetBuilder` containing the newly parsed element/children.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all expression assertions pass (or fail only with `FailureType::RecoverableError`).
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse`: On the first failing `FailureType::ProcessingError` assert.
    /// - `DFDLErrorKind::SchemaDefinition`: On missing-node `ProcessingError` asserts or strict
    ///   coercion / EBV type errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert` expression evaluation)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order after element value)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Effective Boolean Value)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (`assertSDENotPE1` runtime SDE behavior)
    pub(crate) fn evaluate_asserts(
        &mut self,
        term: &SemanticTerm,
        elem_name: Option<&str>,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<()> {
        // Fast guard: skip schema lookup when no expression asserts exist on `term`.
        // `stmt_flags` summarizes lowered statement kinds on `SemanticTerm` without hash lookups.
        if !term.stmt_flags.has_expr_asserts() {
            return Ok(());
        }
        // Retrieve lowered statements for `term`; exit early if absent or empty.
        let asserts = self
            .core
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.asserts.as_deref())
            .unwrap_or(&[]);
        // Defensive guard in case `stmt_flags` bit is set without populated plan items.
        if asserts.is_empty() {
            return Ok(());
        }
        // Evaluate each expression assert in schema declaration order.
        for (assert_idx, assert_item) in asserts.iter().enumerate() {
            // Pattern asserts were already checked before element value parsing.
            if assert_item.test_kind == TestKind::Pattern {
                continue;
            }

            // Resolve compiled assertion entry or surface deferred lowering-time SDE (`SIR-01`).
            let assert_entry = self
                .core
                .schema
                .resolve_term_expr(term.id, dfdl_sir::semantic::ExprOrigin::Assert(assert_idx))?;
            let Some(ast) = assert_entry.and_then(|e| e.ast.as_ref()) else {
                continue;
            };
            // Precompiled message entry (and its independent lexical `ns_env`), if any.
            let msg_entry = self.core.schema.term_expr_entry(
                term.id,
                dfdl_sir::semantic::ExprOrigin::AssertMessage(assert_idx),
            );
            let assert_ns_env = assert_entry.and_then(|e| e.ns_env.as_deref());
            let msg_ns_env = msg_entry.and_then(|e| e.ns_env.as_deref());
            // Reuse the assert's `ExprContext` for its failure message only when namespaces match.
            let can_precompute_msg = msg_ns_env.is_none() || msg_ns_env == assert_ns_env;
            let force_general =
                self.core.fused_telemetry.force_general_exec || self.is_general_expr_eval_forced();
            // Snapshot tunable coercion flag prior to borrowing `self` inside `with_expr_context`.
            let allow_coercion = self.options.allow_expression_result_coercion;
            // Lot S1: skip constant-folded `AlwaysTrue` assertion immediately.
            if !force_general
                && assert_item.static_outcome == Some(true)
                && (allow_coercion
                    || assert_entry
                        .and_then(|e| e.bound_op.as_ref())
                        .is_some_and(|op| {
                            matches!(
                                op,
                                dfdl_sir::semantic::BoundExprOp::Literal(
                                    dfdl_core::infoset::DfdlValue::Boolean(true)
                                )
                            )
                        }))
            {
                continue;
            }

            // Materialize the full element path only if the assertion AST navigates paths;
            // path-independent expressions evaluate cleanly against `InfosetPath::root()`.
            let current_path = if ast.needs_full_current_path() {
                builder.try_current_path_for_element(elem_name)?
            } else {
                dfdl_core::types::InfosetPath::root()
            };
            // Evaluate the assertion predicate via `eval_compiled_expr` (honoring `force_general`)
            // using the assertion's own lexical XML namespace environment.
            let (is_true, precomputed_msg) = self.with_expr_context(
                builder,
                &current_path,
                Some(term.id),
                assert_ns_env,
                |ctx| -> DFDLResult<(bool, Option<String>)> {
                    let eval_res = match assert_entry {
                        Some(entry) => {
                            dfdl_expression::eval_compiled_expr(entry, ctx, force_general)
                        }
                        None => dfdl_expression::eval_expr(ast, ctx),
                    };
                    match eval_res {
                        Ok(val) => {
                            // Reject non-boolean result types when strict schema coercion is enforced.
                            if !allow_coercion {
                                dfdl_kernel::shared::coercion::validate_expression_result_coercion(
                                    &val,
                                    &DfdlSimpleType::Boolean,
                                )?;
                            }
                            // Derive truthiness using XPath 2.0 Effective Boolean Value rules.
                            let b = dfdl_expression::eval_xpath_ebv(&val)?;
                            // If the assert failed, the path is full, and `ns_env` matches,
                            // evaluate the custom message immediately to avoid rebuilding `InfosetPath`.
                            let msg = if !b && ast.needs_full_current_path() && can_precompute_msg {
                                if let Some(m_str) = assert_item.message.as_deref() {
                                    Some(eval_statement_message(m_str, msg_entry, ctx, "Assertion")?)
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                            Ok((b, msg))
                        }
                        Err(e) => {
                            // Promote `MissingNode` to fatal Runtime SDE only for `ProcessingError`
                            // asserts when `compat_ivc_infoset_rsde` is enabled (Daffodil TDML parity,
                            // e.g. `discriminator.tdml::assertSDENotPE1`). Under `StrictDfdl10`, missing
                            // infoset nodes remain backtrackable `Parse` Processing Errors per GFD.240
                            // §7.3.1 and §23.5.3 (`AUD-B05`, `R2-M04`).
                            if assert_item.failure_type != FailureType::RecoverableError
                                && e.kind == DFDLErrorKind::ExpressionError
                                && e.code == Some(dfdl_core::error::DFDLErrorCode::MissingNode)
                            {
                                if self.core.schema.compat_ivc_infoset_rsde() {
                                    return Err(DFDLError::sde(
                                        dfdl_core::SdeKind::ExpressionSyntax,
                                        &alloc::format!(
                                            "Runtime Schema Definition Error: {} (Schema context: {})",
                                            e,
                                            elem_name.unwrap_or("assert")
                                        ),
                                    )
                                    .with_schema_context());
                                }
                                let msg = alloc::format!(
                                    "Parse Error: {} (Schema context: {})",
                                    e,
                                    elem_name.unwrap_or("assert")
                                );
                                return Err(e.with_kind_and_message(DFDLErrorKind::Parse, msg));
                            }
                            // Propagate remaining expression errors (or MissingNode on recoverable asserts).
                            Err(e)
                        }
                    }
                },
            )?;

            if !is_true {
                // Resolve failure message: reuse precomputed message, evaluate custom message with
                // full path context, or fall back to a default diagnostic including parsed value.
                let msg = if let Some(pre) = precomputed_msg {
                    // Already evaluated inside the primary `with_expr_context` call above.
                    pre
                } else if let Some(ref m_str) = assert_item.message {
                    // Build full element path lazily since the assert test itself did not need it.
                    let full_path = builder.try_current_path_for_element(elem_name)?;
                    self.with_expr_context(
                        builder,
                        &full_path,
                        Some(term.id),
                        msg_ns_env,
                        |msg_ctx| eval_statement_message(m_str, msg_entry, msg_ctx, "Assertion"),
                    )?
                } else {
                    // Surface the last parsed simple element value when available for clearer diagnostics;
                    // complex elements and model groups fall back to the generic failure message.
                    if let Some(last_elem) = builder
                        .as_tree_builder()
                        .and_then(|b| b.last_child_element())
                    {
                        if let dfdl_core::infoset::state::ElementState::Value(ref v) =
                            last_elem.state
                        {
                            alloc::format!(
                                "dfdl:assert evaluation failed (Parsed value was: {})",
                                v
                            )
                        } else {
                            alloc::string::String::from("dfdl:assert evaluation failed")
                        }
                    } else {
                        alloc::string::String::from("dfdl:assert evaluation failed")
                    }
                };
                // Attach the element name when the assertion is scoped to a named element.
                let with_elem = if let Some(name) = elem_name {
                    alloc::format!("Assertion failed for '{}': {}", name, msg)
                } else {
                    alloc::format!("Assertion failed: {}", msg)
                };
                // RecoverableError logs a validation error and proceeds; ProcessingError aborts parsing.
                // Bounded `try_push` avoids panicking or aborting if `validation_errors` is full.
                if assert_item.failure_type == FailureType::RecoverableError {
                    let vmsg = alloc::format!("Validation Error: {}", with_elem);
                    self.push_validation_error(DFDLError::validation(
                        dfdl_core::ValidationKind::RecoverableAssert,
                        &vmsg,
                    ));
                    continue;
                }
                // Non-recoverable assertion failure aborts the active parse branch with a Parse Error.
                let full_msg = alloc::format!("Parse Error: {}", with_elem);
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::AssertionFailed,
                    &full_msg,
                ));
            }
        }
        Ok(())
    }
}
