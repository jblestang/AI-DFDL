//! `dfdlx:layer` sequence execution helper for `ParserEngine`.
//!
//! # Architecture Role
//!
//! Sequences annotated with `dfdlx:layer` wrap an inner DFDL sequence inside an external
//! framing/transformation plug-in (`Layer`) registered in the engine's `LayerRegistry`.
//! Depending on what `Layer::parse_wrap` returns, this module dispatches into one of two
//! execution paths:
//!
//! 1. **Transformed layers** (`LayerParseInput::Transformed`): decode/decompress/unfold raw
//!    input bytes into a separate byte buffer, parse the inner sequence in an isolated
//!    sub-engine (`run_sub_engine`) over a `SliceByteSource`, and map the consumed sub-bytes
//!    back to the parent `BitReader` via `orig_byte_offsets`, `orig_consumed_bytes`, or
//!    `raw_len`.
//! 2. **In-place layers** (`LayerParseInput::InPlace`): inspect input or set DFDL variables
//!    without copying the stream, optionally clamping `bit_limit`, overriding
//!    `layer_bit_origin`, isolating enclosing delimiter/terminator stacks, and skipping
//!    remainder or post-layer boundary bits upon completion.
//!
//! # Key Invariants
//!
//! - **Resource bounds**: Input buffering is bounded by active `bit_limit`,
//!   `Layer::max_input_bytes`, and `ResourceLimits::default().max_schema_bytes` before
//!   allocating or borrowing.
//! - **Zero-copy fast path**: Aligned contiguous byte slices are borrowed via
//!   `BitReader::peek_bytes`; unaligned or fragmented streams fall back to a checkpointed
//!   `read_bytes` + `rollback` into a pre-reserved `Vec<u8>`.
//! - **Delimiter isolation**: Enclosing `in_scope_delimiters`, `in_scope_terminators`, and
//!   `has_following_enclosing_sibling` are isolated across the layer boundary and restored on
//!   return (for in-place layers) or fresh in the sub-engine (for transformed layers).
//! - **Variable cache invalidation**: `cached_var_length` is cleared both after `parse_wrap`
//!   and after `post_parse` because layer hooks may mutate DFDL variables.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

extern crate alloc;
use alloc::vec::Vec;

use super::super::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::ParseInfosetSink;
use dfdl_sir::semantic::{
    SemanticSchema, SemanticTerm, SemanticTermKind, SequenceMemberPlan, SequencePlan,
};
use dfdl_sir::types::SeparatorPosition;

/// Finds the local name of the first required leaf element (`min_occurs > 0`) inside
/// `members` up to a bounded recursion depth.
///
/// Used solely to enrich `TwoByteSwapOddLength` layer errors with `"Failed to populate <name>"`
/// diagnostics matching Daffodil's parse-error context when a layer fails before entering the
/// first element of its sequence body.
///
/// # Arguments
///
/// * `schema` - Compiled `SemanticSchema` used to resolve `SequenceMemberPlan::member_id`.
/// * `members` - Slice of sequence member plans to inspect in schema order.
/// * `depth` - Current 0-based recursion depth; traversal stops and returns `None` once
///   `depth > 8` to guard against deeply nested or cyclic group references.
///
/// # Returns
///
/// `Some(local_name)` for the first required simple/complex element encountered in depth-first
/// order, or `None` if all members are optional (`min_occurs == 0`), missing from `schema`,
/// or exceed `depth > 8`.
fn first_required_leaf_name<'b>(
    schema: &'b SemanticSchema,
    members: &[SequenceMemberPlan],
    depth: usize,
) -> Option<&'b str> {
    // Guard against unbounded recursion on deeply nested sequences.
    if depth > 8 {
        return None;
    }
    for m in members {
        let Some(t) = schema.semantic_term(m.member_id) else {
            continue;
        };
        match &t.kind {
            SemanticTermKind::ComplexElement {
                child_id,
                occurrence,
                ..
            } => {
                // Descend into a complex element's inner sequence first so leaf diagnostics point
                // to the innermost required scalar field when available.
                if let Some(ct) = schema.semantic_term(*child_id) {
                    if let SemanticTermKind::Sequence(cseq) = &ct.kind {
                        if let Some(found) =
                            first_required_leaf_name(schema, &cseq.members, depth.saturating_add(1))
                        {
                            return Some(found);
                        }
                    }
                }
                // Fall back to the complex element itself if it is required and has no inner
                // sequence leaf.
                if occurrence.min_occurs > 0 {
                    return Some(t.name.local_name.as_str());
                }
            }
            SemanticTermKind::SimpleElement { occurrence, .. } => {
                // Stop at the first required scalar element encountered in schema order.
                if occurrence.min_occurs > 0 {
                    return Some(t.name.local_name.as_str());
                }
            }
            SemanticTermKind::Sequence(s) => {
                // Recurse into nested model-group sequences at incremented depth.
                if let Some(found) =
                    first_required_leaf_name(schema, &s.members, depth.saturating_add(1))
                {
                    return Some(found);
                }
            }
            // Choices and other term kinds do not guarantee a single required leaf.
            _ => {}
        }
    }
    None
}

/// Borrowed parameters passed from `parse_layered_sequence_body` into
/// `run_transformed_layer_sequence` for `LayerParseInput::Transformed` execution.
struct TransformedLayerPayload<'b> {
    /// Optional evaluated `dfdl:separator` string for the layered sequence.
    sep_opt: Option<&'b str>,
    /// DFDL `dfdl:separatorPosition` (`Infix`, `Prefix`, or `Postfix`).
    sep_pos: SeparatorPosition,
    /// Transformed byte buffer produced by `Layer::parse_wrap` to be parsed by the sub-engine.
    data: &'b [u8],
    /// Optional monotonic table mapping `sub_consumed_bytes` (0-based index into `orig_byte_offsets`)
    /// to the corresponding byte offset consumed in the original input stream.
    orig_byte_offsets: Option<Vec<usize>>,
    /// Optional fixed count of original input bytes consumed by the layer regardless of how
    /// many transformed bytes the inner sequence reads.
    orig_consumed_bytes: Option<usize>,
    /// Optional exact valid bit length of `data` (used to trim trailing padding bits in
    /// sub-byte/bit-packed layers).
    data_bit_limit: Option<usize>,
    /// Number of raw bytes from the original stream passed into `Layer::parse_wrap`.
    raw_len: usize,
}

impl<'a> ParserEngine<'a> {
    /// Executes a `dfdlx:layer`-wrapped sequence body in either transformed-stream or in-place
    /// mode.
    ///
    /// Looks up `layer_name` in the engine's layer registry, determines the available byte window
    /// bounded by `bit_limit`, `Layer::max_input_bytes`, and `ResourceLimits::max_schema_bytes`,
    /// invokes `Layer::parse_wrap` (zero-copy when `peek_bytes` yields an aligned contiguous
    /// slice), and then runs the inner sequence members via either
    /// `run_transformed_layer_sequence` or in-place reader/delimiter scoping followed by
    /// `finalize_layer_post_parse`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `<xs:sequence>` carrying `dfdlx:layer`.
    /// * `seq` - Compiled `SequencePlan` describing sequence members and separator settings.
    /// * `builder` - Active `InfosetBuilder` receiving parsed sequence items.
    /// * `layer_name` - Resolved layer name or QName from `dfdlx:layer`.
    /// * `sep_opt` - Optional evaluated `dfdl:separator` string for the sequence.
    ///
    /// # Returns
    ///
    /// `Ok(Some(consumed))` or `Ok(None)` as returned by `parse_sequence_members` (representing
    /// the inner sequence's optional parsed-item/byte tracking result).
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` - If `layer_name` is not registered.
    /// * `DFDLErrorKind::ImplementationLimit` - If the layer input exceeds `max_schema_bytes`
    ///   or `Vec::try_reserve_exact` fails while buffering unaligned input.
    /// * Propagates any parse or variable error from `Layer::parse_wrap`,
    ///   `parse_sequence_members`, reader bit skipping, or `Layer::post_parse`.
    ///
    /// # Invariants
    ///
    /// * `self.reader` position is never advanced until the inner sequence succeeds; on any
    ///   error inside `parse_wrap` or `parse_sequence_members`, the parent stream remains at
    ///   its entry bit offset (for transformed layers) or is left to caller PoU rollback.
    /// * Enclosing delimiters, terminators, `layer_bit_origin`, and `bit_limit` are always
    ///   restored on exit from an in-place layer, even if `parse_sequence_members` returns `Err`.
    /// * `cached_var_length` is invalidated after both `parse_wrap` and `post_parse` so
    ///   expressions following the layer observe updated layer variables.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Separated Sequences)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    pub(super) fn parse_layered_sequence_body(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        builder: &mut dyn ParseInfosetSink,
        layer_name: &str,
        sep_opt: Option<&str>,
    ) -> DFDLResult<Option<usize>> {
        let sep_pos = seq.separator_position;
        // Resolve the layer plug-in before touching reader state.
        let Some(layer) = self.find_layer(layer_name) else {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::General,
                &alloc::format!(
                    "Schema Definition Error: Layer '{}' is not registered",
                    layer_name
                ),
            ));
        };

        // Snapshot outer limit and 0-based bit position before inspecting the stream.
        let bit_limit = self.reader.bit_limit();
        let current_position = self.reader.position().0;
        // Materialize a per-run variable map before calling `layer.max_input_bytes`
        // so `SemanticSchema` stays strictly immutable and `Sync` (`AUD-H01`).
        let max_input = {
            let active_vmap = self.variable_map_mut();
            layer.max_input_bytes(active_vmap)
        };
        // Determine whether this layer has a statically known upper bound (parent `bit_limit`
        // or layer-reported `max_input_bytes`). Bounded layers pull all needed bytes upfront;
        // unbounded layers on a streaming source pull incrementally until `parse_wrap` succeeds.
        let bounded_want = match (bit_limit, max_input) {
            (Some(limit), Some(mb)) => Some(mb.min(limit.saturating_sub(current_position) / 8)),
            (Some(limit), None) => Some(limit.saturating_sub(current_position) / 8),
            (None, Some(mb)) => Some(mb),
            (None, None) => None,
        };
        let is_unbounded_streaming = self.reader.is_streaming() && bounded_want.is_none();
        let max_layer_bytes = self.core.limits.max_schema_bytes;

        if let Some(want) = bounded_want {
            if want > max_layer_bytes {
                return Err(DFDLError::limit(
                    dfdl_core::LimitKind::OutOfMemory,
                    &alloc::format!(
                        "Implementation Limit: Layer buffer {} bytes exceeds limit ({} bytes)",
                        want,
                        max_layer_bytes
                    ),
                ));
            }
            if self.reader.is_streaming() {
                let _ = self.reader.ensure_bytes(want);
                if self.reader.is_limit_exceeded() {
                    return Err(DFDLError::limit_static(
                        dfdl_core::LimitKind::OutOfMemory,
                        "Implementation Limit: Streaming byte source buffer limit exceeded",
                    ));
                }
            }
        }

        // Compute the maximum whole bytes initially visible to `Layer::parse_wrap`.
        let mut rem_bytes = {
            let source_rem = self.reader.remaining_bytes();
            let mut r = if let Some(limit) = bit_limit {
                let rem_bits = limit.saturating_sub(current_position);
                source_rem.min(rem_bits / 8)
            } else {
                source_rem
            };
            if let Some(max_b) = max_input {
                r = r.min(max_b);
            }
            r
        };
        if is_unbounded_streaming && rem_bytes == 0 {
            rem_bytes = self.reader.ensure_bytes(1);
            if self.reader.is_limit_exceeded() {
                return Err(DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: Streaming byte source buffer limit exceeded",
                ));
            }
        }
        // Enforce caller-configured schema/layer buffer limit to prevent unbounded allocations (`AUD-F09`).
        if rem_bytes > max_layer_bytes {
            return Err(DFDLError::limit(
                dfdl_core::LimitKind::OutOfMemory,
                &alloc::format!(
                    "Implementation Limit: Layer buffer {} bytes exceeds limit ({} bytes)",
                    rem_bytes,
                    max_layer_bytes
                ),
            ));
        }

        // Enrich `TwoByteSwapOddLength` errors with the first required leaf element's name.
        let wrap_layer_err = |err: DFDLError| -> DFDLError {
            if err.code == Some(dfdl_core::error::DFDLErrorCode::TwoByteSwapOddLength) {
                if let Some(elem_name) = first_required_leaf_name(self.core.schema, &seq.members, 0)
                {
                    let msg = alloc::format!(
                        "Parse Error: Failed to populate {}: {}",
                        elem_name,
                        err.message.as_str()
                    );
                    return err.wrap_message(msg).with_populate_context();
                }
            }
            err
        };
        // Invoke `Layer::parse_wrap` without advancing the parent `BitReader` position yet.
        // For unbounded layers on open streams (e.g., `boundaryMark`, `gzip`), pull additional
        // bytes only when `parse_wrap` fails with `InsufficientData` or `DelimiterMismatch`.
        let (layer_input, raw_len) = {
            let (vmap_opt, schema, reader) = (
                &mut self.core.active_variable_map,
                self.core.schema,
                &mut *self.reader,
            );
            // Lazily materialize a mutable copy of the schema's variable map so the layer hook
            // can write output/length variables visible to the inner sequence.
            let vmap = vmap_opt.get_or_insert_with(|| schema.instantiate_variable_map());
            let mut cur_rem = rem_bytes;
            loop {
                if cur_rem > max_layer_bytes {
                    return Err(DFDLError::limit(
                        dfdl_core::LimitKind::OutOfMemory,
                        &alloc::format!(
                            "Implementation Limit: Layer buffer {} bytes exceeds limit ({} bytes)",
                            cur_rem,
                            max_layer_bytes
                        ),
                    ));
                }
                let mut ctx = dfdl_core::kernel::layer::LayerParseContext {
                    variable_map: vmap,
                    bit_limit,
                    current_position,
                };
                let attempt = if cur_rem == 0 {
                    // Skip buffer peek/read when zero bytes are available or requested (`Some(0)`).
                    layer.parse_wrap(&[], &mut ctx)
                } else if let Some(peeked) =
                    reader.peek_bytes(cur_rem).filter(|s| s.len() == cur_rem)
                {
                    // Zero-copy path: borrow aligned contiguous slice directly from BitReader.
                    layer.parse_wrap(peeked, &mut ctx)
                } else {
                    // Fallback for unaligned or non-contiguous streams: read into a pre-reserved buffer
                    // and roll back the reader checkpoint so layer positioning starts at `current_position`.
                    let mut raw_bytes = Vec::new();
                    if raw_bytes.try_reserve_exact(cur_rem).is_err() {
                        return Err(DFDLError::limit_static(
                            dfdl_core::LimitKind::OutOfMemory,
                            "Implementation Limit: Memory allocation failed buffering layer input",
                        ));
                    }
                    raw_bytes.resize(cur_rem, 0);
                    let cp = reader.checkpoint();
                    reader.read_bytes(&mut raw_bytes)?;
                    reader.rollback(cp)?;
                    layer.parse_wrap(&raw_bytes, &mut ctx)
                };
                match attempt {
                    Ok(input) => break (input, cur_rem),
                    Err(err) => {
                        let retryable = is_unbounded_streaming
                            && matches!(
                                err.class(),
                                dfdl_core::error::ErrorClass::Parse(
                                    dfdl_core::ParseKind::InsufficientData
                                        | dfdl_core::ParseKind::DelimiterMismatch
                                )
                            );
                        if retryable && !reader.is_limit_exceeded() {
                            let next_rem = reader.ensure_bytes(cur_rem.saturating_add(1));
                            if next_rem > cur_rem {
                                cur_rem = next_rem;
                                continue;
                            }
                            if reader.is_limit_exceeded() {
                                return Err(DFDLError::limit_static(
                                    dfdl_core::LimitKind::OutOfMemory,
                                    "Implementation Limit: Streaming byte source buffer limit exceeded",
                                ));
                            }
                        }
                        return Err(wrap_layer_err(err));
                    }
                }
            }
        };
        // Invalidate cached variable length in case `parse_wrap` modified a DFDL variable.
        self.cached_var_length = None;

        match layer_input {
            dfdl_core::kernel::layer::LayerParseInput::Transformed {
                data,
                orig_byte_offsets,
                orig_consumed_bytes,
                data_bit_limit,
            } => {
                // Enforce byte alignment for octet-oriented transformed layers to match
                // `UnparserEngine::unparse_layered_sequence_term` (`AUD-M12`).
                if !current_position.is_multiple_of(8) {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::LayerError,
                        "Parse Error: Layer input requires byte-aligned stream position",
                    )
                    .with_code(dfdl_core::error::DFDLErrorCode::NotByteAligned));
                }
                self.run_transformed_layer_sequence(
                    term,
                    seq,
                    builder,
                    layer.as_ref(),
                    TransformedLayerPayload {
                        sep_opt,
                        sep_pos,
                        data: &data,
                        orig_byte_offsets,
                        orig_consumed_bytes,
                        data_bit_limit,
                        raw_len,
                    },
                )
            }
            dfdl_core::kernel::layer::LayerParseInput::InPlace {
                bit_limit,
                post_skip_bits,
            } => {
                // In-place path: parse directly from `self.reader`, clamping any layer-supplied
                // relative bit limit against `prev_limit` so it can narrow, never widen, scope.
                let start_pos = self.reader.position().0;
                let prev_limit = self.reader.bit_limit();
                let target_limit = bit_limit.map(|offset| {
                    let limit = start_pos.saturating_add(offset);
                    self.reader.set_bit_limit(Some(match prev_limit {
                        Some(l) => l.min(limit),
                        None => limit,
                    }));
                    limit
                });

                // Reset `layer_bit_origin` to `start_pos` for relative alignment calculations,
                // and isolate delimiter/terminator stacks and sibling state across the layer.
                let saved_layer_origin = self.frame_flags.layer_bit_origin;
                self.frame_flags.layer_bit_origin = start_pos;
                let saved_delims = core::mem::take(&mut self.delim_scope.in_scope_delimiters);
                let saved_terms = core::mem::take(&mut self.delim_scope.in_scope_terminators);
                let saved_following = self.frame_flags.has_following_enclosing_sibling;
                self.frame_flags.has_following_enclosing_sibling = false;
                // Push the sequence's own separator into the freshly isolated delimiter stack so
                // inner elements recognize separator boundaries without leaking outer delimiters.
                // Parse members inside an inner closure so pushing the separator and parsing
                // share the unconditional state restoration below on every exit path.
                let res = (|| -> DFDLResult<Option<usize>> {
                    if let Some(sep) = sep_opt {
                        let seq_enc = self.eff_encoding_sir(term);
                        self.push_in_scope_delimiter(
                            alloc::string::String::from(sep),
                            term.framing.ignore_case,
                            seq_enc,
                        )?;
                    }
                    self.parse_sequence_members(term, seq, builder, sep_opt, sep_pos, 0)
                })();
                // Unconditionally restore saved layer origin and delimiter/sibling state.
                self.frame_flags.layer_bit_origin = saved_layer_origin;
                self.delim_scope.in_scope_delimiters = saved_delims;
                self.delim_scope.in_scope_terminators = saved_terms;
                self.frame_flags.has_following_enclosing_sibling = saved_following;

                // Restore the outer bit limit before advancing past unread layer padding/boundary bits.
                if bit_limit.is_some() {
                    self.reader.set_bit_limit(prev_limit);
                }
                if res.is_ok() {
                    if let Some(limit) = target_limit {
                        // Bounded in-place layer: consume any unread bits up to `target_limit`.
                        let current_pos = self.reader.position().0;
                        if current_pos < limit {
                            let skip = limit.saturating_sub(current_pos);
                            self.reader.skip_bits(skip)?;
                        }
                    } else {
                        // Unbounded in-place layer: pad consumed bits up to the next byte boundary.
                        let consumed_bits = self.reader.position().0.saturating_sub(start_pos);
                        let rem = consumed_bits % 8;
                        if rem != 0 {
                            self.reader.skip_bits(8usize.saturating_sub(rem))?;
                        }
                    }
                    // Skip any explicit trailing boundary bits reported by the layer (e.g., delimiter).
                    if let Some(post_skip) = post_skip_bits {
                        self.reader.skip_bits(post_skip)?;
                    }
                    self.finalize_layer_post_parse(layer.as_ref())?;
                }
                res
            }
        }
    }

    /// Runs a transformed layer's inner sequence over `payload.data` inside an isolated
    /// sub-engine and advances `self.reader` on success.
    ///
    /// Constructs a `BitReader` backed by `SliceByteSource::new(data)` inheriting the parent's
    /// active `bit_order` and effective `byte_order`, applies `payload.data_bit_limit` if set,
    /// propagates `not_document_eof` when the parent stream extends beyond the layer's end byte,
    /// executes `parse_sequence_members` inside `run_sub_engine`, skips the corresponding original
    /// stream bits on success, and invokes `finalize_layer_post_parse`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node for the `<xs:sequence>` carrying `dfdlx:layer`.
    /// * `seq` - Compiled `SequencePlan` for the inner sequence.
    /// * `builder` - Active `InfosetBuilder` shared with the sub-engine.
    /// * `layer` - Reference to the active `Layer` trait object for `post_parse` finalization.
    /// * `payload` - `TransformedLayerPayload` containing decoded bytes, optional bit limit,
    ///   and original-stream byte mapping.
    ///
    /// # Returns
    ///
    /// `Ok(Some(consumed))` or `Ok(None)` propagated from `parse_sequence_members`.
    ///
    /// # Errors
    ///
    /// Propagates parse errors from `parse_sequence_members`, `BitReader::skip_bits`, or
    /// `Layer::post_parse`. On error, `self.reader` remains unadvanced at the layer start.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit Order)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Interaction of `bitOrder` and `byteOrder`)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn run_transformed_layer_sequence(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        builder: &mut dyn ParseInfosetSink,
        layer: &dyn dfdl_core::kernel::layer::Layer,
        payload: TransformedLayerPayload<'_>,
    ) -> DFDLResult<Option<usize>> {
        let TransformedLayerPayload {
            sep_opt,
            sep_pos,
            data,
            orig_byte_offsets,
            orig_consumed_bytes,
            data_bit_limit,
            raw_len,
        } = payload;
        // Create a bit reader over the decoded byte slice inheriting active bit/byte order.
        let sub_source = dfdl_core::io::SliceByteSource::new(data);
        let mut sub_reader = dfdl_core::io::BitReader::new(
            sub_source,
            self.reader.bit_order(),
            self.eff_byte_order_sir(term),
        );
        // Apply sub-byte bit limit when the layer packs non-byte-aligned trailing bits.
        if let Some(bits) = data_bit_limit {
            sub_reader.set_bit_limit(Some(bits));
        }
        // Determine how many original bytes the layer spans so `sub_reader` knows whether
        // reaching the end of `data` coincides with true document EOF.
        let layer_end_orig_bytes = if let Some(ref offsets) = orig_byte_offsets {
            offsets.last().copied().unwrap_or(raw_len)
        } else if let Some(consumed) = orig_consumed_bytes {
            consumed.min(raw_len)
        } else {
            raw_len
        };
        // Prevent `dfdl:documentFinalTerminatorCanBeMissing` from firing inside the layer
        // when unread bytes remain in the enclosing input stream past the layer boundary.
        if !self
            .reader
            .reaches_document_eof_after_bytes(layer_end_orig_bytes)
        {
            sub_reader.set_not_document_eof(true);
        }
        // Execute the inner sequence in an isolated sub-engine with fresh delimiter stacks.
        let res = self.run_sub_engine(&mut sub_reader, |sub| {
            // Re-establish this sequence's separator inside the fresh sub-engine scope.
            if let Some(sep) = sep_opt {
                let seq_enc = sub.eff_encoding_sir(term);
                sub.push_in_scope_delimiter(
                    alloc::string::String::from(sep),
                    term.framing.ignore_case,
                    seq_enc,
                )?;
            }
            sub.parse_sequence_members(term, seq, builder, sep_opt, sep_pos, 0)
        });
        if res.is_ok() {
            // Advance the parent reader by the original-stream bytes corresponding to what the
            // inner sequence consumed (rounding sub-bits up to whole bytes via `(bits + 7) / 8`).
            if let Some(offsets) = orig_byte_offsets {
                // Variable-rate encoding (e.g., line folding): look up exact original byte count
                // for the number of decoded bytes read by `sub_reader`.
                let sub_consumed_bits = sub_reader.position().0;
                let sub_consumed_bytes = (sub_consumed_bits.saturating_add(7)) / 8;
                let orig_consumed = offsets.get(sub_consumed_bytes).copied().unwrap_or(raw_len);
                self.reader.skip_bits(orig_consumed.saturating_mul(8))?;
            } else if let Some(consumed) = orig_consumed_bytes {
                // Fixed-consumption layer (e.g., explicit boundary/header): skip `consumed` bytes,
                // clamped to `raw_len`.
                let skip_bytes = consumed.min(raw_len);
                self.reader.skip_bits(skip_bytes.saturating_mul(8))?;
            } else {
                // Default transformed layer: consume the entire raw slice fed to `parse_wrap`.
                self.reader.skip_bits(raw_len.saturating_mul(8))?;
            }
            self.finalize_layer_post_parse(layer)?;
        }
        res
    }

    /// Invokes `Layer::post_parse` after a layered sequence completes and clears
    /// `cached_var_length`.
    ///
    /// Supplies the layer with the post-sequence `bit_limit`, current bit position, and mutable
    /// `VariableMap` so layers can publish output variables (such as checksums or byte counts)
    /// once the sequence body finishes.
    ///
    /// # Arguments
    ///
    /// * `layer` - Reference to the active `Layer` implementation whose `post_parse` hook
    ///   should run.
    ///
    /// # Returns
    ///
    /// `Ok(())` when `layer.post_parse` succeeds.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by `Layer::post_parse` (e.g., invalid output variable
    /// assignment or layer validation failure).
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn finalize_layer_post_parse(
        &mut self,
        layer: &dyn dfdl_core::kernel::layer::Layer,
    ) -> DFDLResult<()> {
        // Capture post-sequence reader bounds and position for layers that validate or emit
        // byte-count/checksum output variables in `post_parse`.
        let post_bit_limit = self.reader.bit_limit();
        let post_pos = self.reader.position().0;
        let mut post_ctx = dfdl_core::kernel::layer::LayerParseContext {
            variable_map: self.variable_map_mut(),
            bit_limit: post_bit_limit,
            current_position: post_pos,
        };
        layer.post_parse(&mut post_ctx)?;
        // Invalidate cached variable length because `post_parse` may update layer output vars.
        self.cached_var_length = None;
        Ok(())
    }
}
