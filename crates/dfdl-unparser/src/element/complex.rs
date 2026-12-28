//! Complex element content unparsing (`dfdl:lengthKind="prefixed"` and `"explicit"`).
//!
//! Extracted from `dfdl-unparser/src/lib.rs` (`AUD-F05`) so complex length buffering,
//! variable-width character counting (`AUD-F01`, `AUD-F06`), and transactional scratch
//! variable/budget management live in one cohesive module.

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::InfosetNodeRef;
use dfdl_core::io::VecByteSink;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::{LengthKind, LengthUnits, NodeId, Utf16Width};

use crate::framing::write_fill_padding;
use crate::{suspensions, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Serializes a complex element's child model group under the nesting-depth guard.
    ///
    /// # Errors
    ///
    /// Returns `ImplementationLimit(NestingDepth)` when `limits.max_nesting_depth` is exceeded,
    /// `Unparse` for unexpected trailing children, explicit length overflow, or encoding errors
    /// under `encodingErrorPolicy="error"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:lengthKind="explicit"` for complex elements)
    pub(crate) fn unparse_complex_element_content(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        let next_depth = self.control.current_nesting_depth.saturating_add(1);
        if !self.core.limits.check_nesting(next_depth) {
            return Err(DFDLError::limit_static(
                dfdl_core::LimitKind::NestingDepth,
                "Unparser nesting depth limit exceeded",
            ));
        }
        self.control.current_nesting_depth = next_depth;
        let inner_res = self.unparse_complex_element_content_inner(term, child_id, elem);
        self.control.current_nesting_depth = self.control.current_nesting_depth.saturating_sub(1);
        inner_res
    }

    /// Inner body of [`Self::unparse_complex_element_content`] run under the nesting-depth guard.
    fn unparse_complex_element_content_inner(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        elem: InfosetNodeRef<'_>,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        let eff_enc_for_len = *self.eff_encoding_ref(term);
        let is_var_width_chars = term.framing.length_units == LengthUnits::Characters
            && (eff_enc_for_len.is_variable_width()
                || (eff_enc_for_len.is_utf16()
                    && term.framing.utf16_width == Utf16Width::Variable));

        if eff_len_kind == LengthKind::Prefixed {
            let exact_bits = if is_var_width_chars {
                None
            } else {
                self.core
                    .schema
                    .term_analysis(term.id)
                    .and_then(dfdl_sir::semantic::TermAnalysis::constant_content_and_value_bits)
            };
            let is_eff_text = term.framing.length_units == LengthUnits::Characters;
            return self.unparse_with_prefix_length_exact(term, is_eff_text, exact_bits, |sub| {
                let prev_cursor = sub.child_cursor;
                let prev_delims = core::mem::take(&mut sub.active_delimiters);
                sub.child_cursor = 0;
                let body_res = (|| {
                    sub.unparse_term(child_id, elem)?;
                    sub.ensure_all_children_consumed(elem, sub.child_cursor)
                })();
                sub.child_cursor = prev_cursor;
                sub.active_delimiters = prev_delims;
                body_res
            });
        }

        if eff_len_kind == LengthKind::Explicit && is_var_width_chars {
            return self.unparse_explicit_var_width_chars_complex(
                term,
                child_id,
                elem,
                eff_enc_for_len,
            );
        }

        let explicit_bits = if eff_len_kind == LengthKind::Explicit {
            self.resolve_explicit_length(term)?
                .map(|l| match term.framing.length_units {
                    LengthUnits::Bits => l,
                    LengthUnits::Bytes => l.saturating_mul(8),
                    LengthUnits::Characters => {
                        let eff_enc = self.eff_encoding_ref(term);
                        l.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(eff_enc))
                    }
                })
        } else {
            None
        };

        let content_start_bit = self.writer.position().0;
        let saved_bounded_delims =
            if matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Pattern) {
                Some(core::mem::take(&mut self.active_delimiters))
            } else {
                None
            };
        let prev_cursor = self.child_cursor;
        self.child_cursor = 0;
        let term_res = self.unparse_term(child_id, elem);
        let inner_cursor = self.child_cursor;
        self.child_cursor = prev_cursor;
        if let Some(d) = saved_bounded_delims {
            self.active_delimiters = d;
        }
        term_res?;
        self.ensure_all_children_consumed(elem, inner_cursor)?;

        if let Some(target_bits) = explicit_bits {
            let consumed_bits = self.writer.position().0.saturating_sub(content_start_bit);
            if consumed_bits > target_bits {
                let msg = alloc::format!(
                    "Unparse Error: Complex element '{}' content length ({} bits) exceeds explicit length ({} bits)",
                    elem.name().map_or("", |n| n.local_name.as_str()), consumed_bits, target_bits
                );
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ValueOutOfRange,
                    &msg,
                ));
            }
            if consumed_bits < target_bits {
                self.ensure_bit_order(term.framing.bit_order)?;
                let pad_bits = target_bits.saturating_sub(consumed_bits);
                let fill = self.eff_fill_byte_value(term)?;
                write_fill_padding(self.writer, fill, pad_bits)?;
            }
        }
        Ok(())
    }

    /// Unparses a variable-width character-counted `dfdl:lengthKind="explicit"` complex element
    /// transactionally, preserving `active_variable_map` and `suspension_replay_budget` (`AUD-F01`)
    /// and enforcing `encodingErrorPolicy="error"` on UTF-16 surrogate fill bytes (`AUD-F06`).
    fn unparse_explicit_var_width_chars_complex(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        elem: InfosetNodeRef<'_>,
        eff_enc_for_len: dfdl_core::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        let target_chars_opt = self.resolve_explicit_length(term)?;
        let content_start_bit = self.writer.position().0;
        let init_bo = self.writer.bit_order();
        let eff_bo = self.eff_byte_order(term);
        let vmap_cp = self
            .core
            .active_variable_map
            .as_ref()
            .map(dfdl_core::expr::variables::VariableMap::checkpoint);

        let sink = VecByteSink::new();
        let mut sub_writer = dfdl_core::io::bitstream::BitWriter::with_bit_offset(
            sink,
            init_bo,
            eff_bo,
            content_start_bit,
        );
        let mut sub = self.fork_scratch(&mut sub_writer);
        sub.child_cursor = 0;
        sub.active_delimiters.clear();
        // Transfer variable map ownership so children see prior/external bindings (`AUD-F01`).
        sub.core.active_variable_map = self.core.active_variable_map.take();
        let term_res = sub.unparse_term(child_id, elem);
        let inner_cursor = sub.child_cursor;
        let outcome = Self::harvest_scratch(sub);

        // Helper closure to roll back variable mutations on any early error.
        let rollback_vmap =
            |this: &mut Self, mut vmap: Option<dfdl_core::expr::variables::VariableMap>| {
                if let (Some(ref mut vm), Some(cp)) = (&mut vmap, vmap_cp) {
                    vm.rollback(cp);
                }
                this.core.active_variable_map = vmap;
            };

        if let Err(err) = term_res {
            rollback_vmap(self, outcome.vmap);
            return Err(err);
        }
        if let Err(err) = self.ensure_all_children_consumed(elem, inner_cursor) {
            rollback_vmap(self, outcome.vmap);
            return Err(err);
        }
        let payload_bits = sub_writer.position().0.saturating_sub(content_start_bit);
        let end_bo = sub_writer.bit_order();
        if payload_bits > 0 {
            if let Err(err) = sub_writer.flush() {
                rollback_vmap(self, outcome.vmap);
                return Err(err);
            }
        }
        let payload_bytes = sub_writer.into_sink().into_vec();
        let emitted_chars = match self.count_payload_length_units(
            &payload_bytes,
            payload_bits,
            content_start_bit % 8,
            init_bo,
            end_bo,
            term,
        ) {
            Ok(n) => n,
            Err(err) => {
                rollback_vmap(self, outcome.vmap);
                return Err(err);
            }
        };
        if let Some(target_chars) = target_chars_opt {
            if emitted_chars > target_chars {
                rollback_vmap(self, outcome.vmap);
                let msg = alloc::format!(
                    "Unparse Error: Complex element '{}' content length ({} characters) exceeds explicit length ({} characters)",
                    elem.name().map_or("", |n| n.local_name.as_str()), emitted_chars, target_chars
                );
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ValueOutOfRange,
                    &msg,
                ));
            }
        }

        // Validate UTF-16 fill byte before committing output bits so encoding errors leave stream untouched (`AUD-F06`).
        let pad_info = if let Some(target_chars) = target_chars_opt {
            if emitted_chars < target_chars {
                let fill = match self.eff_fill_byte_value(term) {
                    Ok(f) => f,
                    Err(err) => {
                        rollback_vmap(self, outcome.vmap);
                        return Err(err);
                    }
                };
                if eff_enc_for_len.is_utf16() && term.framing.encoding_error_policy_error {
                    let fb = (fill & 0xFF) as u8;
                    let unit = u16::from_be_bytes([fb, fb]);
                    if (0xD800..=0xDFFF).contains(&unit) {
                        rollback_vmap(self, outcome.vmap);
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::EncodingError,
                            &alloc::format!(
                                "Unparse Error: UTF-16 fillByte 0x{fill:02X} produces unpaired surrogate code unit 0x{unit:04X} under encodingErrorPolicy='error'"
                            ),
                        ));
                    }
                }
                let unit_bits = if eff_enc_for_len.is_utf16() { 16 } else { 8 };
                let pad_bits = target_chars
                    .saturating_sub(emitted_chars)
                    .saturating_mul(unit_bits);
                Some((fill, pad_bits))
            } else {
                None
            }
        } else {
            None
        };

        // Commit scratch variable state, OVC values, diagnostics, cache, and replay budget atomically.
        self.commit_scratch(outcome);
        if payload_bits > 0 {
            suspensions::write_bit_chunk(
                self.writer,
                &payload_bytes,
                payload_bits,
                content_start_bit % 8,
                init_bo,
                end_bo,
            )?;
        }
        if let Some((fill, pad_bits)) = pad_info {
            self.ensure_bit_order(term.framing.bit_order)?;
            write_fill_padding(self.writer, fill, pad_bits)?;
        }
        Ok(())
    }

    /// Rejects extra infoset children not consumed by a complex element's model group.
    fn ensure_all_children_consumed(
        &self,
        elem: InfosetNodeRef<'_>,
        inner_cursor: usize,
    ) -> DFDLResult<()> {
        if let Some(unconsumed) = self.child_at(elem, inner_cursor) {
            let unconsumed_name = unconsumed
                .name()
                .map_or_else(alloc::string::String::new, |q| q.clark_notation());
            let elem_name = elem
                .name()
                .map_or_else(alloc::string::String::new, |q| q.clark_notation());
            let msg = alloc::format!(
                "Unparse Error: expected element end for '{}', but received element start '{}'",
                elem_name,
                unconsumed_name
            );
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::MissingInfosetElement,
                &msg,
            ));
        }
        Ok(())
    }
}
