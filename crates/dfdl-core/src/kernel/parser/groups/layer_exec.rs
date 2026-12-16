//! `dfdlx:layer` sequence execution helper for [`super::super::ParserEngine`].
//!
//! Normative reference: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::vec::Vec;

use super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::schema::ir::ResolvedProperties;
use crate::schema::semantic::{
    SemanticSchema, SemanticTerm, SemanticTermKind, SequenceMemberPlan, SequencePlan,
};
use crate::schema::types::SeparatorPosition;

fn first_required_leaf_name<'b>(
    schema: &'b SemanticSchema,
    members: &[SequenceMemberPlan],
    depth: usize,
) -> Option<&'b str> {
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
                if let Some(ct) = schema.semantic_term(*child_id) {
                    if let SemanticTermKind::Sequence(cseq) = &ct.kind {
                        if let Some(found) = first_required_leaf_name(
                            schema,
                            &cseq.members,
                            depth.saturating_add(1),
                        ) {
                            return Some(found);
                        }
                    }
                }
                if occurrence.min_occurs > 0 {
                    return Some(t.name.local_name.as_str());
                }
            }
            SemanticTermKind::SimpleElement { occurrence, .. } => {
                if occurrence.min_occurs > 0 {
                    return Some(t.name.local_name.as_str());
                }
            }
            SemanticTermKind::Sequence(s) => {
                if let Some(found) =
                    first_required_leaf_name(schema, &s.members, depth.saturating_add(1))
                {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

struct TransformedLayerPayload<'b> {
    sep_opt: Option<&'b str>,
    sep_pos: SeparatorPosition,
    data: &'b [u8],
    orig_byte_offsets: Option<Vec<usize>>,
    orig_consumed_bytes: Option<usize>,
    data_bit_limit: Option<usize>,
    raw_len: usize,
}

impl<'a> ParserEngine<'a> {
    /// Executes a `dfdlx:layer`-wrapped sequence body (transformed or in-place).
    pub(super) fn parse_layered_sequence_body(
        &mut self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        layer_name: &str,
        sep_opt: Option<&str>,
    ) -> DFDLResult<Option<usize>> {
        let sep_pos = props.separator_position;
        let Some(layer) = self.find_layer(layer_name) else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Layer '{}' is not registered", layer_name),
            ));
        };

        let source_rem = self.reader.remaining_bytes();
        let mut rem_bytes = if let Some(limit) = self.reader.bit_limit() {
            let rem_bits = limit.saturating_sub(self.reader.position().0);
            source_rem.min(rem_bits / 8)
        } else {
            source_rem
        };
        let active_vmap = self
            .active_variable_map
            .as_ref()
            .unwrap_or_else(|| self.schema.variable_map());
        if let Some(max_b) = layer.max_input_bytes(active_vmap) {
            rem_bytes = rem_bytes.min(max_b);
        }
        let max_layer_bytes = crate::limits::ResourceLimits::default().max_schema_bytes;
        if rem_bytes > max_layer_bytes {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                &alloc::format!(
                    "Implementation Limit: Layer buffer {} bytes exceeds limit ({} bytes)",
                    rem_bytes, max_layer_bytes
                ),
            ));
        }

        let bit_limit = self.reader.bit_limit();
        let current_position = self.reader.position().0;
        let wrap_layer_err = |err: DFDLError| -> DFDLError {
            if err.code == Some(crate::error::DFDLErrorCode::TwoByteSwapOddLength) {
                if let Some(elem_name) = first_required_leaf_name(self.schema, &seq.members, 0) {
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
        let (layer_input, raw_len) = {
            let (vmap_opt, schema, reader) = (
                &mut self.active_variable_map,
                self.schema,
                &mut *self.reader,
            );
            let vmap = vmap_opt.get_or_insert_with(|| schema.variable_map().fresh_copy());
            let mut ctx = crate::kernel::layer::LayerParseContext {
                variable_map: vmap,
                bit_limit,
                current_position,
            };
            if rem_bytes == 0 {
                (layer.parse_wrap(&[], &mut ctx).map_err(&wrap_layer_err)?, 0usize)
            } else if let Some(peeked) =
                reader.peek_bytes(rem_bytes).filter(|s| s.len() == rem_bytes)
            {
                // Zero-copy path: borrow aligned contiguous slice directly from BitReader
                (
                    layer.parse_wrap(peeked, &mut ctx).map_err(&wrap_layer_err)?,
                    rem_bytes,
                )
            } else {
                let mut raw_bytes = Vec::new();
                if raw_bytes.try_reserve_exact(rem_bytes).is_err() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: Memory allocation failed buffering layer input",
                    ));
                }
                raw_bytes.resize(rem_bytes, 0);
                let cp = reader.checkpoint();
                reader.read_bytes(&mut raw_bytes)?;
                reader.rollback(cp)?;
                (
                    layer
                        .parse_wrap(&raw_bytes, &mut ctx)
                        .map_err(&wrap_layer_err)?,
                    raw_bytes.len(),
                )
            }
        };
        self.cached_var_length = None;

        match layer_input {
            crate::kernel::layer::LayerParseInput::Transformed {
                data,
                orig_byte_offsets,
                orig_consumed_bytes,
                data_bit_limit,
            } => self.run_transformed_layer_sequence(
                term,
                props,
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
            ),
            crate::kernel::layer::LayerParseInput::InPlace {
                bit_limit,
                post_skip_bits,
            } => {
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

                let saved_layer_origin = self.layer_bit_origin;
                self.layer_bit_origin = start_pos;
                let saved_delims = core::mem::take(&mut self.in_scope_delimiters);
                let saved_terms = core::mem::take(&mut self.in_scope_terminators);
                let saved_following = self.has_following_enclosing_sibling;
                self.has_following_enclosing_sibling = false;
                if let Some(sep) = sep_opt {
                    let seq_enc = self.eff_encoding(props);
                    self.push_in_scope_delimiter(
                        alloc::string::String::from(sep),
                        props.ignore_case,
                        seq_enc,
                    );
                }
                let res = self.parse_sequence_members(term, props, seq, builder, sep_opt, sep_pos, 0);
                self.layer_bit_origin = saved_layer_origin;
                self.in_scope_delimiters = saved_delims;
                self.in_scope_terminators = saved_terms;
                self.has_following_enclosing_sibling = saved_following;

                if bit_limit.is_some() {
                    self.reader.set_bit_limit(prev_limit);
                }
                if res.is_ok() {
                    if let Some(limit) = target_limit {
                        let current_pos = self.reader.position().0;
                        if current_pos < limit {
                            let skip = limit.saturating_sub(current_pos);
                            self.reader.skip_bits(skip)?;
                        }
                    } else {
                        let consumed_bits = self.reader.position().0.saturating_sub(start_pos);
                        let rem = consumed_bits % 8;
                        if rem != 0 {
                            self.reader.skip_bits(8usize.saturating_sub(rem))?;
                        }
                    }
                    if let Some(post_skip) = post_skip_bits {
                        self.reader.skip_bits(post_skip)?;
                    }
                    self.finalize_layer_post_parse(layer.as_ref())?;
                }
                res
            }
        }
    }

    fn run_transformed_layer_sequence(
        &mut self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        layer: &dyn crate::kernel::layer::Layer,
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
        let sub_source = crate::io::SliceByteSource::new(data);
        let mut sub_reader = crate::io::BitReader::new(
            sub_source,
            self.reader.bit_order(),
            self.eff_byte_order(props),
        );
        if let Some(bits) = data_bit_limit {
            sub_reader.set_bit_limit(Some(bits));
        }
        let layer_end_orig_bytes = if let Some(ref offsets) = orig_byte_offsets {
            offsets.last().copied().unwrap_or(raw_len)
        } else if let Some(consumed) = orig_consumed_bytes {
            consumed.min(raw_len)
        } else {
            raw_len
        };
        if !self.reader.reaches_document_eof_after_bytes(layer_end_orig_bytes) {
            sub_reader.set_not_document_eof(true);
        }
        let res = self.run_sub_engine(&mut sub_reader, |sub| {
            if let Some(sep) = sep_opt {
                let seq_enc = sub.eff_encoding(props);
                sub.push_in_scope_delimiter(
                    alloc::string::String::from(sep),
                    props.ignore_case,
                    seq_enc,
                );
            }
            sub.parse_sequence_members(term, props, seq, builder, sep_opt, sep_pos, 0)
        });
        if res.is_ok() {
            if let Some(offsets) = orig_byte_offsets {
                let sub_consumed_bits = sub_reader.position().0;
                let sub_consumed_bytes = (sub_consumed_bits.saturating_add(7)) / 8;
                let orig_consumed = offsets
                    .get(sub_consumed_bytes)
                    .copied()
                    .unwrap_or(raw_len);
                self.reader.skip_bits(orig_consumed.saturating_mul(8))?;
            } else if let Some(consumed) = orig_consumed_bytes {
                let skip_bytes = consumed.min(raw_len);
                self.reader.skip_bits(skip_bytes.saturating_mul(8))?;
            } else {
                self.reader.skip_bits(raw_len.saturating_mul(8))?;
            }
            self.finalize_layer_post_parse(layer)?;
        }
        res
    }

    fn finalize_layer_post_parse(
        &mut self,
        layer: &dyn crate::kernel::layer::Layer,
    ) -> DFDLResult<()> {
        let post_bit_limit = self.reader.bit_limit();
        let post_pos = self.reader.position().0;
        let mut post_ctx = crate::kernel::layer::LayerParseContext {
            variable_map: self.variable_map_mut(),
            bit_limit: post_bit_limit,
            current_position: post_pos,
        };
        layer.post_parse(&mut post_ctx)?;
        self.cached_var_length = None;
        Ok(())
    }
}
