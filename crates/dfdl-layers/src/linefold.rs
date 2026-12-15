//! RFC 2822 / RFC 5322 Internet Message Format (IMF) line folding layer (`lineFolded_IMF`).
//!
//! Provides transparent unfolding of wrapped header/body fields where CRLF or bare LF/CR
//! is followed by whitespace (SP or HTAB).
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/), [RFC 5322 (IMF)](https://www.rfc-editor.org/rfc/rfc5322).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Unfolds input bytes according to RFC 2822 / RFC 5322 section 2.2.3 with checked allocation.
///
/// Returns `(unfolded_bytes, orig_offsets_mapping)`.
pub fn try_unfold_imf(input: &[u8]) -> DFDLResult<(Vec<u8>, Vec<usize>)> {
    let mut unfolded = Vec::new();
    unfolded.try_reserve(input.len()).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: Memory allocation failed unfolding lineFolded_IMF layer",
        )
    })?;
    let mut orig_offsets = Vec::new();
    orig_offsets
        .try_reserve(input.len().saturating_add(1))
        .map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: Memory allocation failed tracking lineFolded_IMF offsets",
            )
        })?;
    let mut i = 0;
    while i < input.len() {
        let b = match input.get(i).copied() {
            Some(byte) => byte,
            None => break,
        };
        if b == b'\r' {
            if input.get(i.saturating_add(1)).copied() == Some(b'\n') {
                // CRLF
                if matches!(input.get(i.saturating_add(2)).copied(), Some(b' ' | b'\t')) {
                    // CRLF followed by WSP: skip CRLF
                    i = i.saturating_add(2);
                    continue;
                }
            } else if matches!(input.get(i.saturating_add(1)).copied(), Some(b' ' | b'\t')) {
                // Bare CR followed by WSP: skip CR
                i = i.saturating_add(1);
                continue;
            }
        } else if b == b'\n' && matches!(input.get(i.saturating_add(1)).copied(), Some(b' ' | b'\t')) {
            // Bare LF followed by WSP: skip LF
            i = i.saturating_add(1);
            continue;
        }
        orig_offsets.push(i);
        unfolded.push(b);
        i = i.saturating_add(1);
    }
    orig_offsets.push(input.len());
    Ok((unfolded, orig_offsets))
}

/// Unfolds input bytes according to RFC 2822 / RFC 5322 section 2.2.3.
///
/// Returns `(unfolded_bytes, orig_offsets_mapping)`.
#[must_use]
pub fn unfold_imf(input: &[u8]) -> (Vec<u8>, Vec<usize>) {
    try_unfold_imf(input).unwrap_or_default()
}

/// Maximum octets per line before RFC 2822 / 5322 IMF line folding inserts `\r\n `.
pub const MAX_IMF_LINE_OCTETS: usize = 78;

/// Folds lines longer than 78 octets according to RFC 2822 / RFC 5322 section 2.2.3 with checked allocation.
pub fn try_fold_imf_lines(input: &[u8]) -> DFDLResult<Vec<u8>> {
    let extra = (input.len() / MAX_IMF_LINE_OCTETS).saturating_mul(3);
    let mut out = Vec::new();
    out.try_reserve(input.len().saturating_add(extra))
        .map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: Memory allocation failed folding lineFolded_IMF layer",
            )
        })?;
    let mut i = 0usize;
    while i < input.len() {
        // Find end of logical line (stopping before \r\n or \n or \r)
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
            if rem <= MAX_IMF_LINE_OCTETS {
                if let Some(slice) = input.get(seg_start..line_end) {
                    out.extend_from_slice(slice);
                }
                break;
            }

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
                // Scan forward past MAX_IMF_LINE_OCTETS for the next whitespace break opportunity.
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

        // Preserve original line terminator sequence
        if let Some(&b) = input.get(line_end) {
            if b == b'\r' && input.get(line_end.saturating_add(1)).copied() == Some(b'\n') {
                out.extend_from_slice(b"\r\n");
                i = line_end.saturating_add(2);
            } else {
                out.push(b);
                i = line_end.saturating_add(1);
            }
        } else {
            break;
        }
    }
    Ok(out)
}

/// Folds lines longer than 78 octets according to RFC 2822 / RFC 5322 section 2.2.3.
#[must_use]
pub fn fold_imf_lines(input: &[u8]) -> Vec<u8> {
    try_fold_imf_lines(input).unwrap_or_default()
}

/// Layer implementation for IMF line folding.
#[derive(Default)]
pub struct LineFoldedImfLayer;

impl Layer for LineFoldedImfLayer {
    fn name(&self) -> &'static str {
        "lineFolded_IMF"
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("linefolded_imf")
    }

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

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        *buffer = try_fold_imf_lines(buffer)?;
        Ok(())
    }
}
