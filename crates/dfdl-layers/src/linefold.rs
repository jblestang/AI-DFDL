//! RFC 2822 / RFC 5322 Internet Message Format (IMF) line folding layer (`lineFolded_IMF`).
//!
//! Provides transparent unfolding of wrapped header and body fields during parsing
//! and re-folding of overlong lines during unparsing where CRLF (or bare LF/CR)
//! is followed by linear whitespace (`SP` `0x20` or `HTAB` `0x09`).
//!
//! # Architecture Role
//!
//! Exposes `LineFoldedImfLayer`, which implements `Layer` for the `dfdl-core`
//! layer pipeline, along with standalone helpers (`try_unfold_imf`, `unfold_imf`,
//! `try_fold_imf_lines`, and `fold_imf_lines`):
//!
//! - **Parse (`parse_wrap`)**: produces a `LayerParseInput::Transformed` stream
//!   with folding line breaks stripped and an `orig_byte_offsets` vector mapping
//!   each unfolded byte index back to its 0-based byte offset in the raw input.
//! - **Unparse (`unparse_transform`)**: inserts `\r\n` before existing whitespace
//!   so logical lines remain within `MAX_IMF_LINE_OCTETS` (78 octets) whenever a
//!   whitespace break opportunity exists.
//!
//! # Key Invariants
//!
//! - Only the line-break sequence (`\r\n`, bare `\r`, or bare `\n`) immediately
//!   preceding `SP` or `HTAB` is removed when unfolding; the whitespace octet itself
//!   is retained per RFC 5322 §2.2.3.
//! - `orig_offsets.len() == unfolded.len() + 1`, ending with an EOF sentinel equal
//!   to `input.len()`.
//! - Folding never synthesizes whitespace; it inserts `\r\n` only immediately
//!   before an existing `SP` or `HTAB` so round-trip unfolding preserves the exact
//!   original payload bytes.
//! - Buffer pre-allocations use `Vec::try_reserve` and map allocation failures to
//!   `DFDLErrorKind::ImplementationLimit`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
//! - [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Maximum allowed input size in bytes for `lineFolded_IMF` unfolding/folding (`AUD-009`).
///
/// Caps `orig_offsets: Vec<usize>` (8 bytes per entry on 64-bit) at `128 MiB`.
pub const MAX_LINEFOLD_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Unfolds input bytes according to RFC 2822 / RFC 5322 section 2.2.3 with checked allocation.
///
/// Scans `input` from index 0 and strips any line-break sequence (`\r\n`, bare `\r`,
/// or bare `\n`) that is immediately followed by an IMF folding whitespace byte
/// (`b' '` or `b'\t'`). The whitespace byte itself is preserved in the unfolded output,
/// and non-folding line breaks (not followed by `SP` or `HTAB`) are left intact.
///
/// # Arguments
///
/// * `input` - Raw folded byte slice to unfold (0-based byte indexing).
///
/// # Returns
///
/// `Ok((unfolded_bytes, orig_offsets_mapping))` where:
/// - `unfolded_bytes` contains the unfolded octets.
/// - `orig_offsets_mapping` has length `unfolded_bytes.len() + 1`: entry `k` gives
///   the 0-based byte offset in `input` corresponding to `unfolded_bytes[k]`, and
///   the trailing sentinel entry equals `input.len()`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `try_reserve` fails for either
/// the output buffer or the offset mapping table.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322)
pub fn try_unfold_imf(input: &[u8]) -> DFDLResult<(Vec<u8>, Vec<usize>)> {
    if input.len() > MAX_LINEFOLD_INPUT_BYTES {
        return Err(DFDLError::limit_static(
            dfdl_core::LimitKind::LayerBufferLen,
            "Implementation Limit: lineFolded_IMF input exceeded maximum byte limit",
        ));
    }
    // Upper-bound capacity: unfolding never increases byte count.
    let mut unfolded = Vec::new();
    unfolded.try_reserve(input.len()).map_err(|_| {
        DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: Memory allocation failed unfolding lineFolded_IMF layer",
        )
    })?;
    // Reserve one slot per possible unfolded byte plus the trailing EOF offset sentinel.
    let mut orig_offsets = Vec::new();
    orig_offsets
        .try_reserve(input.len().saturating_add(1))
        .map_err(|_| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::OutOfMemory,
                "Implementation Limit: Memory allocation failed tracking lineFolded_IMF offsets",
            )
        })?;
    let mut i = 0;
    while i < input.len() {
        // Bounds-checked read avoids unchecked slice indexing.
        let b = match input.get(i).copied() {
            Some(byte) => byte,
            None => break,
        };
        if b == b'\r' {
            if input.get(i.saturating_add(1)).copied() == Some(b'\n') {
                // Canonical CRLF: strip the 2-byte break only when followed by SP or HTAB.
                if matches!(input.get(i.saturating_add(2)).copied(), Some(b' ' | b'\t')) {
                    // Advance past `\r\n` so the following WSP octet is emitted on the next iteration.
                    i = i.saturating_add(2);
                    continue;
                }
            } else if matches!(input.get(i.saturating_add(1)).copied(), Some(b' ' | b'\t')) {
                // Tolerate bare CR followed by WSP by stripping only the CR octet.
                i = i.saturating_add(1);
                continue;
            }
        } else if b == b'\n'
            && matches!(input.get(i.saturating_add(1)).copied(), Some(b' ' | b'\t'))
        {
            // Tolerate bare LF followed by WSP by stripping only the LF octet.
            i = i.saturating_add(1);
            continue;
        }
        // Record the source byte offset before appending the retained octet.
        orig_offsets.push(i);
        unfolded.push(b);
        i = i.saturating_add(1);
    }
    // Trailing sentinel maps total unfolded length to total consumed raw input bytes.
    orig_offsets.push(input.len());
    Ok((unfolded, orig_offsets))
}

/// Unfolds input bytes according to RFC 2822 / RFC 5322 section 2.2.3.
///
/// Infallible convenience wrapper around `try_unfold_imf`. Returns
/// `(unfolded_bytes, orig_offsets_mapping)`, falling back to empty vectors if
/// memory reservation fails.
///
/// # Arguments
///
/// * `input` - Raw folded byte slice to unfold (0-based byte indexing).
///
/// # Returns
///
/// `(unfolded_bytes, orig_offsets_mapping)` as produced by `try_unfold_imf`, or
/// `(Vec::new(), Vec::new())` on allocation failure.
///
/// # Normative References
///
/// - [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322)
#[must_use]
pub fn unfold_imf(input: &[u8]) -> (Vec<u8>, Vec<usize>) {
    try_unfold_imf(input).unwrap_or_default()
}

/// Maximum octets per line before RFC 2822 / 5322 IMF line folding inserts `\r\n`.
///
/// Reflects the 78-character recommended line limit in RFC 5322 §2.1.1 (excluding
/// the trailing CRLF line ending).
///
/// # Normative References
///
/// - [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322)
pub const MAX_IMF_LINE_OCTETS: usize = 78;

/// Folds lines longer than 78 octets according to RFC 2822 / RFC 5322 section 2.2.3 with checked allocation.
///
/// Processes `input` one logical line at a time (delimited by `\r\n`, `\r`, or `\n`)
/// and preserves each original line-terminator sequence verbatim. When a logical line
/// exceeds `MAX_IMF_LINE_OCTETS` (78 bytes), this function inserts `\r\n` right
/// before an existing whitespace byte (`b' '` or `b'\t'`) so that a subsequent call to
/// `try_unfold_imf` reconstructs the exact original bytes:
///
/// 1. First searches backward within `(seg_start + 1 .. seg_start + 78)` for the
///    rightmost whitespace break opportunity.
/// 2. If none exists within the 78-octet window, scans forward from `seg_start + 78`
///    for the next whitespace byte to avoid splitting an unbroken token.
/// 3. If no whitespace exists anywhere in the remainder of the line, emits the
///    remainder unmodified.
///
/// # Arguments
///
/// * `input` - Unfolded byte slice to wrap into IMF-folded lines.
///
/// # Returns
///
/// `Ok(folded_bytes)` containing the line-folded byte sequence with original line
/// terminators preserved.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `try_reserve` fails for the
/// output buffer.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322)
pub fn try_fold_imf_lines(input: &[u8]) -> DFDLResult<Vec<u8>> {
    if input.len() > MAX_LINEFOLD_INPUT_BYTES {
        return Err(DFDLError::limit_static(
            dfdl_core::LimitKind::OutOfMemory,
            "Implementation Limit: lineFolded_IMF input exceeded maximum byte limit",
        ));
    }
    // Estimate ~2 extra bytes (`\r\n`) per 78-octet line with slight slack (`* 3`).
    let extra = (input.len() / MAX_IMF_LINE_OCTETS).saturating_mul(3);
    let mut out = Vec::new();
    out.try_reserve(input.len().saturating_add(extra))
        .map_err(|_| {
            DFDLError::limit_static(
                dfdl_core::LimitKind::OutOfMemory,
                "Implementation Limit: Memory allocation failed folding lineFolded_IMF layer",
            )
        })?;
    let mut i = 0usize;
    while i < input.len() {
        // Find end of logical line (stopping before \r\n or \n or \r).
        let mut line_end = i;
        while line_end < input.len() {
            let b = input.get(line_end).copied().unwrap_or(0);
            if b == b'\r' || b == b'\n' {
                break;
            }
            line_end = line_end.saturating_add(1);
        }

        let mut seg_start = i;
        while seg_start < line_end {
            let rem = line_end.saturating_sub(seg_start);
            // Remaining segment already fits within the 78-octet limit; emit directly.
            if rem <= MAX_IMF_LINE_OCTETS {
                if let Some(slice) = input.get(seg_start..line_end) {
                    out.extend_from_slice(slice);
                }
                break;
            }

            // Search backward inside `(seg_start + 1 .. seg_start + MAX_IMF_LINE_OCTETS)`.
            // Stopping above `seg_start` guarantees we do not re-split at the leading WSP
            // of the previous fold, ensuring strictly positive forward progress.
            let window_end = seg_start.saturating_add(MAX_IMF_LINE_OCTETS);
            let mut split_at: Option<usize> = None;
            let mut scan = window_end;
            while scan > seg_start.saturating_add(1) {
                scan = scan.saturating_sub(1);
                if matches!(input.get(scan).copied(), Some(b' ' | b'\t')) {
                    split_at = Some(scan);
                    break;
                }
            }

            if let Some(sp) = split_at {
                // Emit up to `sp`, then CRLF before the existing whitespace byte so unfolding strips CRLF only.
                if let Some(head) = input.get(seg_start..sp) {
                    out.extend_from_slice(head);
                }
                out.extend_from_slice(b"\r\n");
                seg_start = sp;
            } else {
                // No WSP in the 78-octet window; scan forward past MAX_IMF_LINE_OCTETS for the next break opportunity.
                let mut forward_split: Option<usize> = None;
                let mut scan_fwd = window_end;
                while scan_fwd < line_end {
                    if matches!(input.get(scan_fwd).copied(), Some(b' ' | b'\t')) {
                        forward_split = Some(scan_fwd);
                        break;
                    }
                    scan_fwd = scan_fwd.saturating_add(1);
                }
                if let Some(sp) = forward_split {
                    // Fold before the next WSP even though this segment exceeds 78 octets.
                    if let Some(head) = input.get(seg_start..sp) {
                        out.extend_from_slice(head);
                    }
                    out.extend_from_slice(b"\r\n");
                    seg_start = sp;
                } else {
                    // No whitespace break opportunity in remaining line: emit unmodified so unfold preserves bytes.
                    if let Some(tail) = input.get(seg_start..line_end) {
                        out.extend_from_slice(tail);
                    }
                    break;
                }
            }
        }

        // Preserve original line terminator sequence (`\r\n`, `\r`, or `\n`).
        if let Some(&b) = input.get(line_end) {
            if b == b'\r' && input.get(line_end.saturating_add(1)).copied() == Some(b'\n') {
                out.extend_from_slice(b"\r\n");
                i = line_end.saturating_add(2);
            } else {
                out.push(b);
                i = line_end.saturating_add(1);
            }
        } else {
            // Reached end of input without a trailing line terminator.
            break;
        }
    }
    Ok(out)
}

/// Folds lines longer than 78 octets according to RFC 2822 / RFC 5322 section 2.2.3.
///
/// Infallible convenience wrapper around `try_fold_imf_lines`. Returns an empty
/// `Vec<u8>` if memory reservation fails.
///
/// # Arguments
///
/// * `input` - Unfolded byte slice to wrap into IMF-folded lines.
///
/// # Returns
///
/// Folded byte vector from `try_fold_imf_lines`, or `Vec::new()` on allocation failure.
///
/// # Normative References
///
/// - [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322)
#[must_use]
pub fn fold_imf_lines(input: &[u8]) -> Vec<u8> {
    try_fold_imf_lines(input).unwrap_or_default()
}

/// Stateless `Layer` implementation for RFC 2822 / RFC 5322 IMF line folding (`lineFolded_IMF`).
///
/// During parsing, unfolds folded lines into a transformed sub-stream with exact
/// raw-byte offset tracking. During unparsing, re-folds the serialized buffer so
/// logical lines adhere to the 78-octet IMF folding rule wherever whitespace exists.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322)
#[derive(Default)]
pub struct LineFoldedImfLayer;

impl Layer for LineFoldedImfLayer {
    /// Returns the canonical DFDL layer name `"lineFolded_IMF"`.
    fn name(&self) -> &'static str {
        "lineFolded_IMF"
    }

    /// Matches `"lineFolded_IMF"` case-insensitively after stripping any optional XML QName prefix.
    ///
    /// # Arguments
    ///
    /// * `name` - Unqualified layer name or `prefix:local` QName from `dfdlx:layer`.
    fn matches_name(&self, name: &str) -> bool {
        // Strip namespace prefix if present so prefixed QNames (e.g. `dfdlx:lineFolded_IMF`) match.
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("linefolded_imf")
    }

    /// Unfolds `raw_bytes` into a transformed parse stream with original-offset mapping.
    ///
    /// # Arguments
    ///
    /// * `raw_bytes` - Folded raw layer payload extracted from the input stream.
    /// * `_ctx` - Layer parse context (unused; IMF unfolding is stateless).
    ///
    /// # Returns
    ///
    /// `LayerParseInput::Transformed` containing the unfolded bytes, the per-byte
    /// offset back-map (`orig_byte_offsets`), and `None` for `orig_consumed_bytes`
    /// and `data_bit_limit`.
    ///
    /// # Errors
    ///
    /// Propagates `DFDLErrorKind::ImplementationLimit` if unfolding fails to
    /// reserve memory.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        _ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let (unfolded, orig_offsets) = try_unfold_imf(raw_bytes)?;
        Ok(LayerParseInput::Transformed {
            data: unfolded,
            orig_byte_offsets: Some(orig_offsets),
            orig_consumed_bytes: None,
            data_bit_limit: None,
        })
    }

    /// Re-folds `buffer` in place after unparsing the inner DFDL sequence.
    ///
    /// # Arguments
    ///
    /// * `buffer` - Mutable unparsed payload bytes to replace with IMF-folded output.
    /// * `_ctx` - Layer unparse context (unused; folding relies solely on byte content).
    ///
    /// # Errors
    ///
    /// Propagates `DFDLErrorKind::ImplementationLimit` if folding fails to reserve
    /// memory, leaving `buffer` untouched on error.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        *buffer = try_fold_imf_lines(buffer)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use dfdl_core::error::DFDLErrorKind;
    /// Regression test for `AUD-009`: `lineFolded_IMF` rejects oversized inputs cleanly.
    #[test]
    fn test_aud009_linefold_input_limit() {
        let oversized = alloc::vec![b'a'; MAX_LINEFOLD_INPUT_BYTES + 1];
        assert!(matches!(
            try_unfold_imf(&oversized),
            Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit
        ));
        assert!(matches!(
            try_fold_imf_lines(&oversized),
            Err(ref e) if e.kind == DFDLErrorKind::ImplementationLimit
        ));
    }
}
