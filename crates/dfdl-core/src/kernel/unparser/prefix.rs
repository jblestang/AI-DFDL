//! Prefixed-length estimation, alignment convergence, and scratch-writer unparsing (`DFDL §12.3.4`).
//!
//! Normative reference: [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::bitstream::BitWriter;
use crate::io::traits::ByteSink;
use crate::io::VecByteSink;

use crate::schema::semantic::SemanticTerm;
use super::{is_nested_prefix_alignment_probe_err, suspensions, write_fill_padding, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Estimates the bit position after writing `desc` (including any nested prefixes and MTA).
    fn estimate_prefix_end_bit(
        &self,
        mut pos: usize,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
    ) -> usize {
        if let Some(ref nested) = desc.nested {
            pos = self.estimate_prefix_end_bit(pos, nested, term);
        }
        let eff_enc = desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref(term));
        if desc.is_text()
            && term.framing.alignment_kind == crate::schema::types::AlignmentKind::Automatic
        {
            let pfx_mta = crate::encoding::encoding_mandatory_alignment_bits(eff_enc);
            if pfx_mta > 1 {
                let rem = pos.checked_rem(pfx_mta).unwrap_or(0);
                if rem > 0 {
                    pos = pos.saturating_add(pfx_mta.saturating_sub(rem));
                }
            }
        }
        let own_bits = if desc.nested.is_some() && desc.is_text() {
            // Unpadded nested outer text prefixes are at least 1 digit character wide.
            eff_enc
                .char_bits()
                .unwrap_or_else(|| crate::encoding::encoding_char_width_bits(eff_enc))
                .max(1)
        } else {
            desc.prefix_bits_for_encoding(eff_enc)
        };
        pos.saturating_add(own_bits)
    }

    /// Computes the bit offset after the estimated prefix length (and optional post-prefix
    /// Mandatory Text Alignment) for sub-writer initialization.
    pub(crate) fn prefixed_content_start_bit(
        &self,
        term: &SemanticTerm,
        align_for_simple_text: bool,
    ) -> usize {
        let mut pos = self.writer.position().0;
        let desc_opt = self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.prefix_length_type.as_deref());
        pos = match desc_opt {
            Some(desc) => self.estimate_prefix_end_bit(pos, desc, term),
            None => pos.saturating_add(16),
        };
        if align_for_simple_text
            && term.framing.alignment_kind == crate::schema::types::AlignmentKind::Automatic
        {
            let mta_bits =
                crate::encoding::encoding_mandatory_alignment_bits(self.eff_encoding_ref(term));
            if mta_bits > 1 {
                let rem = pos.checked_rem(mta_bits).unwrap_or(0);
                if rem > 0 {
                    pos = pos.saturating_add(mta_bits.saturating_sub(rem));
                }
            }
        }
        pos
    }

    /// Pads a sub-byte `lengthUnits="bytes"` prefixed element payload to the advertised whole-byte boundary.
    pub(crate) fn pad_sub_byte_prefixed_tail(
        &mut self,
        payload_bits: usize,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        if term.framing.length_units == crate::schema::types::LengthUnits::Bytes
            && !payload_bits.is_multiple_of(8)
        {
            let pad_bits = 8usize.saturating_sub(payload_bits % 8);
            let fill = self.eff_fill_byte_value(term)?;
            write_fill_padding(self.writer, fill, pad_bits)?;
        }
        Ok(())
    }

    /// Forks a scratch [`UnparserEngine`] bound to `sub_writer`, inheriting read-only context
    /// without allocating a fresh [`VariableMap`](crate::expr::variables::VariableMap).
    pub(crate) fn fork_scratch<'b, W: ByteSink + 'b>(
        &self,
        sub_writer: &'b mut BitWriter<W>,
    ) -> UnparserEngine<'b>
    where
        'a: 'b,
    {
        UnparserEngine {
            schema: self.schema,
            writer: sub_writer,
            active_variable_map: None,
            doc: self.doc,
            base_path: self.base_path.clone(),
            current_path: self.current_path.clone(),
            path_stack: self.path_stack.clone(),
            current_occurs_index: self.current_occurs_index,
            in_array_context: self.in_array_context,
            suppress_stop_value_side_effects: self.suppress_stop_value_side_effects,
            child_cursor: 0,
            active_delimiters: Vec::new(),
            current_namespaces: self.current_namespaces,
            ovc_values: crate::kernel::unparser::suspensions::UndoMap::from_map(
                self.ovc_values.clone_map(),
            ),
            unparsed_start_bits: self.unparsed_start_bits.clone(),
            raw_stop_bytes_override: None,
            content_length_cache: core::cell::RefCell::new(self.content_length_cache.borrow().clone()),
            current_term_id: self.current_term_id,
            validation_mode: self.validation_mode,
            validation_errors: Vec::new(),
            validation_errors_dropped: 0,
            dynamic_overrides: self.dynamic_overrides.clone(),
            measure_strip: self.measure_strip,
            measuring_length: self.measuring_length,
            sequence_depth: self.sequence_depth,
            debug_trace: self.debug_trace,
            warnings: Vec::new(),
            skip_next_leading_sep: false,
            function_registry: self.function_registry,
            layer_registry: self.layer_registry,
            force_general_exec: self.force_general_exec,
            fused_sequence_hits: 0,
            fused_sequence_fallbacks: 0,
        }
    }

    /// Executes `unparse_body` inside a fixed-point scratch loop (up to `MAX_PASSES = 4`) so
    /// variable-width or nested prefixes and sub-byte post-prefix `bitOrder` shifts converge
    /// cleanly before emitting the prefix length header and replaying the payload bits.
    pub(crate) fn unparse_with_prefix_length<F>(
        &mut self,
        term: &SemanticTerm,
        is_eff_text: bool,
        unparse_body: F,
    ) -> DFDLResult<()>
    where
        F: FnMut(&mut UnparserEngine<'_>) -> DFDLResult<()>,
    {
        self.unparse_with_prefix_length_exact(term, is_eff_text, None, unparse_body)
    }

    /// Prefix-length unparse driver that bypasses scratch-buffer convergence when semantic
    /// [`TermAnalysis`](crate::schema::semantic::TermAnalysis) proves an exact constant binary
    /// payload bit width (`exact_payload_bits`).
    pub(crate) fn unparse_with_prefix_length_exact<F>(
        &mut self,
        term: &SemanticTerm,
        is_eff_text: bool,
        exact_payload_bits: Option<usize>,
        mut unparse_body: F,
    ) -> DFDLResult<()>
    where
        F: FnMut(&mut UnparserEngine<'_>) -> DFDLResult<()>,
    {
        let has_nested_prefix = self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.prefix_length_type.as_deref())
            .is_some_and(|d| d.nested.is_some());
        if let Some(payload_bits) = exact_payload_bits {
            let can_direct_emit = !is_eff_text
                && self.raw_stop_bytes_override.is_none()
                && !has_nested_prefix
                && match term.framing.length_units {
                    crate::schema::types::LengthUnits::Bits => true,
                    crate::schema::types::LengthUnits::Bytes => payload_bits.is_multiple_of(8),
                    crate::schema::types::LengthUnits::Characters => false,
                };
            if can_direct_emit {
                let val_len = match term.framing.length_units {
                    crate::schema::types::LengthUnits::Bits => payload_bits,
                    crate::schema::types::LengthUnits::Bytes => {
                        payload_bits.checked_div(8).unwrap_or(0)
                    }
                    crate::schema::types::LengthUnits::Characters => 0,
                };
                self.write_prefix_length(val_len, term)?;
                if self.schema.needs_unparsed_start_bits() {
                    let pfx_key = self.try_current_infoset_path_key()?;
                    if !pfx_key.is_empty() && pfx_key != "/" {
                        self.unparsed_start_bits.insert(pfx_key, self.writer.position().0);
                    }
                }
                let body_start = self.writer.position().0;
                unparse_body(self)?;
                debug_assert_eq!(
                    self.writer.position().0.saturating_sub(body_start),
                    payload_bits
                );
                return Ok(());
            }
        }

        let prefix_start_bit = self.writer.position().0;
        let mut est_start_bit = self.prefixed_content_start_bit(term, is_eff_text);
        let init_bo = self.writer.bit_order();
        let mut est_init_bo = init_bo;
        let eff_bo = self.eff_byte_order(term);
        let vmap_cp = self
            .active_variable_map
            .as_ref()
            .map(crate::expr::variables::VariableMap::checkpoint);
        let raw_stop_snap = self.raw_stop_bytes_override.take();

        const MAX_PASSES: usize = 4;
        for pass in 0..MAX_PASSES {
            let sink = VecByteSink::new();
            let mut sub_writer = crate::io::bitstream::BitWriter::with_bit_offset(
                sink,
                est_init_bo,
                eff_bo,
                est_start_bit,
            );
            let mut sub_unparser = self.fork_scratch(&mut sub_writer);
            sub_unparser.active_variable_map = self.active_variable_map.take();
            sub_unparser.raw_stop_bytes_override = raw_stop_snap.clone();

            if let Err(err) = unparse_body(&mut sub_unparser) {
                let mut restored_vm = sub_unparser.active_variable_map.take();
                if let (Some(ref mut vm), Some(cp)) = (&mut restored_vm, vmap_cp) {
                    vm.rollback(cp);
                }
                self.active_variable_map = restored_vm;
                drop(sub_unparser);
                if pass == 0
                    && has_nested_prefix
                    && !est_start_bit.is_multiple_of(8)
                    && is_nested_prefix_alignment_probe_err(&err)
                {
                    est_start_bit = est_start_bit.div_ceil(8).saturating_mul(8);
                    continue;
                }
                self.raw_stop_bytes_override = raw_stop_snap;
                return Err(err);
            }

            let mut sub_vmap = sub_unparser.active_variable_map.take();
            let sub_ovc = core::mem::take(&mut sub_unparser.ovc_values).into_map();
            let sub_start_bits = core::mem::take(&mut sub_unparser.unparsed_start_bits);
            let mut sub_val_errors = core::mem::take(&mut sub_unparser.validation_errors);
            let sub_val_dropped = sub_unparser.validation_errors_dropped;
            let mut sub_warnings = core::mem::take(&mut sub_unparser.warnings);
            let sub_cache = core::mem::take(&mut *sub_unparser.content_length_cache.borrow_mut());
            drop(sub_unparser);

            let payload_bits = sub_writer.position().0.saturating_sub(est_start_bit);
            let src_bit_order = sub_writer.bit_order();
            if payload_bits > 0 {
                if let Err(e) = sub_writer.flush() {
                    if let (Some(ref mut vm), Some(cp)) = (&mut sub_vmap, vmap_cp) {
                        vm.rollback(cp);
                    }
                    self.active_variable_map = sub_vmap;
                    self.raw_stop_bytes_override = raw_stop_snap;
                    return Err(e);
                }
            }
            let payload_bytes = sub_writer.into_sink().into_vec();

            let val_len = self.count_payload_length_units(
                &payload_bytes,
                payload_bits,
                est_start_bit % 8,
                est_init_bo,
                src_bit_order,
                term,
            );

            // Measure the actual prefix end bit and post-prefix bitOrder on a scratch BitWriter
            // so nested/variable-width prefixes and sub-byte prefix bitOrder shifts converge.
            let mut pfx_writer = crate::io::bitstream::BitWriter::with_bit_offset(
                VecByteSink::new(),
                init_bo,
                eff_bo,
                prefix_start_bit,
            );
            let mut pfx_unparser = self.fork_scratch(&mut pfx_writer);
            pfx_unparser.active_variable_map = sub_vmap.take();
            let pfx_res = pfx_unparser.write_prefix_length(val_len, term).and_then(|()| {
                if is_eff_text {
                    pfx_unparser.align_for_delimiter(term)
                } else {
                    Ok(())
                }
            });
            sub_vmap = pfx_unparser.active_variable_map.take();
            drop(pfx_unparser);
            if let Err(e) = pfx_res {
                if let (Some(ref mut vm), Some(cp)) = (&mut sub_vmap, vmap_cp) {
                    vm.rollback(cp);
                }
                self.active_variable_map = sub_vmap;
                self.raw_stop_bytes_override = raw_stop_snap;
                return Err(e);
            }
            let actual_start_bit = pfx_writer.position().0;
            let actual_post_pfx_bo = pfx_writer.bit_order();

            if actual_start_bit == est_start_bit && actual_post_pfx_bo == est_init_bo {
                self.active_variable_map = sub_vmap;
                for (k, v) in sub_ovc {
                    if self.ovc_values.get(&k) != Some(&v) {
                        self.ovc_values.insert(k, v);
                    }
                }
                for (k, v) in sub_start_bits {
                    self.unparsed_start_bits.insert(k, v);
                }
                self.validation_errors.append(&mut sub_val_errors);
                self.validation_errors_dropped =
                    self.validation_errors_dropped.saturating_add(sub_val_dropped);
                self.warnings.append(&mut sub_warnings);
                *self.content_length_cache.borrow_mut() = sub_cache;

                self.write_prefix_length(val_len, term)?;
                if is_eff_text {
                    self.align_for_delimiter(term)?;
                }
                if self.schema.needs_unparsed_start_bits() {
                    let pfx_key = self.try_current_infoset_path_key()?;
                    if !pfx_key.is_empty() && pfx_key != "/" {
                        self.unparsed_start_bits.insert(pfx_key, self.writer.position().0);
                    }
                }
                suspensions::write_bit_chunk(
                    self.writer,
                    &payload_bytes,
                    payload_bits,
                    est_start_bit % 8,
                    est_init_bo,
                    src_bit_order,
                )?;
                return self.pad_sub_byte_prefixed_tail(payload_bits, term);
            }

            if let (Some(ref mut vm), Some(cp)) = (&mut sub_vmap, vmap_cp) {
                vm.rollback(cp);
            }
            self.active_variable_map = sub_vmap;
            est_start_bit = actual_start_bit;
            est_init_bo = actual_post_pfx_bo;
        }

        self.raw_stop_bytes_override = raw_stop_snap;
        Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Nested prefix length alignment failed to converge",
        ))
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use crate::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        AlignmentKind, AlignmentUnits, CompiledElement, CompiledSequence, CompiledType, LengthKind,
        LengthUnits, PrefixLengthDescriptor, Representation, ResolvedProperties, TermKind,
    };
    use crate::types::QName;

    #[test]
    fn test_prefix_direct_fast_path_matches_scratch_and_roundtrips() {
        let bin_leaf = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        let mut pfx_props = bin_leaf.clone();
        pfx_props.length_kind = LengthKind::Prefixed;
        pfx_props.length_units = LengthUnits::Bytes;
        pfx_props.prefix_length_type =
            Some(alloc::boxed::Box::new(PrefixLengthDescriptor::for_builtin("xs:unsignedShort")));

        let mut sb = SchemaBuilder::new();
        let a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Short),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_leaf.clone(),
            )
            .unwrap();
        let b = sb
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_leaf.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, b],
                }),
                bin_leaf,
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("pkt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("pkt"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                pfx_props.clone(),
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert_eq!(
            schema
                .term_analysis(root)
                .and_then(crate::schema::semantic::TermAnalysis::constant_content_and_value_bits),
            Some(48)
        );

        let mut root_el = InfosetElement::complex(QName::local("pkt"));
        root_el
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::Short(-7)),
            )))
            .unwrap();
        root_el
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("b"),
                ElementState::Value(DfdlValue::Int(0x1122_3344)),
            )))
            .unwrap();
        let doc = InfosetDocument::with_root(root_el.clone());

        // Direct fast path via unparse_document
        let mut w_fast = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&schema, &mut w_fast)
            .unparse_document(&doc)
            .unwrap();
        w_fast.flush().unwrap();
        let fast_bytes = w_fast.into_sink().into_vec();

        // Reference scratch-buffer path (`exact_payload_bits = None`)
        let mut w_ref = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        {
            let mut u_ref = UnparserEngine::new(&schema, &mut w_ref);
            u_ref.doc = Some(&doc);
            let root_term = schema.semantic_term(root).unwrap();
            u_ref
                .unparse_with_prefix_length(root_term, false, |sub| {
                    sub.unparse_term(seq, &root_el)
                })
                .unwrap();
        }
        w_ref.flush().unwrap();
        let ref_bytes = w_ref.into_sink().into_vec();

        assert_eq!(fast_bytes, ref_bytes);
        assert_eq!(fast_bytes, vec![0x00, 0x06, 0xFF, 0xF9, 0x11, 0x22, 0x33, 0x44]);

        let mut reader = BitReader::new(
            SliceByteSource::new(&fast_bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let reparsed = ParserEngine::new(&schema, &mut reader)
            .parse_document()
            .unwrap();
        assert_eq!(
            reparsed.root.unwrap().children.len(),
            2
        );
    }
}
