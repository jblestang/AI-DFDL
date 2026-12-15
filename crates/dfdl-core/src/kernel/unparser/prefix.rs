//! Prefixed-length estimation, alignment convergence, and scratch-writer unparsing (`DFDL §12.3.4`).
//!
//! Normative reference: [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::bitstream::BitWriter;
use crate::io::traits::ByteSink;
use crate::io::VecByteSink;

use super::{is_nested_prefix_alignment_probe_err, suspensions, write_fill_padding, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Estimates the bit position after writing `desc` (including any nested prefixes and MTA).
    fn estimate_prefix_end_bit(
        &self,
        mut pos: usize,
        desc: &crate::schema::ir::PrefixLengthDescriptor,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> usize {
        if let Some(ref nested) = desc.nested {
            pos = self.estimate_prefix_end_bit(pos, nested, props);
        }
        let eff_enc = desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref(props));
        if desc.is_text()
            && props.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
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
        props: &crate::schema::ir::ResolvedProperties,
        align_for_simple_text: bool,
    ) -> usize {
        let mut pos = self.writer.position().0;
        pos = match props.prefix_length_type.as_deref() {
            Some(desc) => self.estimate_prefix_end_bit(pos, desc, props),
            None => pos.saturating_add(16),
        };
        if align_for_simple_text
            && props.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
        {
            let mta_bits =
                crate::encoding::encoding_mandatory_alignment_bits(self.eff_encoding_ref(props));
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
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        if props.length_units == crate::schema::ir::LengthUnits::Bytes
            && !payload_bits.is_multiple_of(8)
        {
            let pad_bits = 8usize.saturating_sub(payload_bits % 8);
            let fill = self.eff_fill_byte_value(props)?;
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
            current_props: self.current_props,
            validation_mode: self.validation_mode,
            validation_errors: Vec::new(),
            dynamic_overrides: self.dynamic_overrides.clone(),
            measuring_length: self.measuring_length,
            sequence_depth: self.sequence_depth,
            debug_trace: self.debug_trace,
            warnings: Vec::new(),
            skip_next_leading_sep: false,
            function_registry: self.function_registry,
            layer_registry: self.layer_registry,
        }
    }

    /// Executes `unparse_body` inside a fixed-point scratch loop (up to `MAX_PASSES = 4`) so
    /// variable-width or nested prefixes and sub-byte post-prefix `bitOrder` shifts converge
    /// cleanly before emitting the prefix length header and replaying the payload bits.
    pub(crate) fn unparse_with_prefix_length<F>(
        &mut self,
        props: &crate::schema::ir::ResolvedProperties,
        is_eff_text: bool,
        mut unparse_body: F,
    ) -> DFDLResult<()>
    where
        F: FnMut(&mut UnparserEngine<'_>) -> DFDLResult<()>,
    {
        let prefix_start_bit = self.writer.position().0;
        let mut est_start_bit = self.prefixed_content_start_bit(props, is_eff_text);
        let has_nested_prefix = props
            .prefix_length_type
            .as_deref()
            .is_some_and(|d| d.nested.is_some());
        let init_bo = self.writer.bit_order();
        let mut est_init_bo = init_bo;
        let eff_bo = self.eff_byte_order(props);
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
                props,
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
            let pfx_res = pfx_unparser.write_prefix_length(val_len, props).and_then(|()| {
                if is_eff_text {
                    pfx_unparser.align_for_delimiter(props)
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
                self.warnings.append(&mut sub_warnings);
                *self.content_length_cache.borrow_mut() = sub_cache;

                self.write_prefix_length(val_len, props)?;
                if is_eff_text {
                    self.align_for_delimiter(props)?;
                }
                if self.schema.needs_unparsed_start_bits {
                    let pfx_key = self.current_infoset_path_key();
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
                return self.pad_sub_byte_prefixed_tail(payload_bits, props);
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
