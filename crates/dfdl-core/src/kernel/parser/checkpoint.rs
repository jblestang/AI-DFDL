//! Transactional backtracking checkpoints and Point-of-Uncertainty (PoU) lifecycle management.
//!
//! Centralizes state capture ([`ParseCheckpoint`]), explicit rollback policies
//! ([`RollbackMode`]), and depth-safe PoU frame acquisition/release ([`ParserEngine::begin_pou`],
//! [`ParserEngine::end_pou`]) per DFDL v1.0 §9.2 and §9.5.2.

use super::{ParserEngine, PointOfUncertainty, PouKind};
use crate::error::DFDLResult;
use crate::infoset::InfosetBuilder;

/// Allocation-free composite checkpoint capturing parser backtracking state across bitstream
/// position/bit-order, infoset builder, variables, diagnostics, delimiter scopes, and PoU depth.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParseCheckpoint {
    /// Bitstream byte/bit position and active bit order.
    pub(crate) reader_cp: crate::io::Checkpoint,
    /// Infoset event/node watermarks.
    pub(crate) builder_cp: crate::infoset::InfosetCheckpoint,
    /// Variable-map stack and mutation log watermark.
    pub(crate) vmap_cp: crate::expr::variables::VariableCheckpoint,
    /// Validation error count watermark.
    pub(crate) val_err_cp: usize,
    /// Dropped validation error count watermark.
    pub(crate) val_err_dropped_cp: usize,
    /// Parser warning count watermark.
    pub(crate) warn_cp: usize,
    /// In-scope delimiter stack depth.
    pub(crate) delims_cp: usize,
    /// In-scope terminator stack depth.
    pub(crate) terms_cp: usize,
    /// Enclosing complex element stack depth.
    pub(crate) enc_cp: usize,
    /// Point-of-Uncertainty stack depth at checkpoint capture time.
    pub(crate) pou_depth: usize,
    /// Saved `suppress_own_terminator` flag.
    pub(crate) suppress_own_terminator: bool,
}

/// Legacy module alias preserving [`ParseCheckpoint`] references across parser submodules and tests.
pub(crate) type ParserCheckpoint = ParseCheckpoint;

/// Opaque token identifying a pushed [`PointOfUncertainty`] frame on [`ParserEngine::pou_stack`].
///
/// Guarantees via [`ParserEngine::end_pou`] that any leaked inner PoU frames are truncated back to
/// `prev_len` even across early error returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PouToken {
    prev_len: usize,
}

/// Explicit backtracking restoration policy applied by [`ParserEngine::rollback_checkpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RollbackMode {
    /// Restore bitstream position (without changing bit order), infoset, variables, diagnostics,
    /// and scope stacks to the checkpoint.
    Full,
    /// Same as [`RollbackMode::Full`], also resetting `reader` bit order to `cp.reader_cp.bit_order`.
    FullResetBitOrder,
    /// Rollback `reader` to an explicit alternate bitstream checkpoint and reset bit order to
    /// `cp.reader_cp.bit_order`, plus restore infoset, variables, diagnostics, and scope stacks.
    ToReaderPosResetBitOrder(crate::io::Checkpoint),
    /// Preserve the current `reader` position/bit-order while restoring infoset, variables,
    /// diagnostics, and scope stacks (used when a consumed separator remains committed).
    KeepReaderPos,
    /// Restore `reader` position, infoset, diagnostics, and scope stacks while keeping variable
    /// mutations intact (e.g., `setVariable` side effects surviving optional occurrence rollback).
    PreserveVariables,
    /// Preserve both `reader` position and variables while restoring infoset, diagnostics, and scope
    /// stacks (used on speculative mandatory scalar fast-path errors).
    KeepReaderAndVariables,
    /// Fatal discriminated PoU error (§9.5.2): reset bit order to `cp.reader_cp.bit_order` and
    /// roll back partial infoset/scope stacks while preserving reader position, variable mutations,
    /// validation errors, and warnings for enclosing error handlers or partial-infoset assertions.
    FatalPreserveDiagnostics,
}

impl<'a> ParserEngine<'a> {
    /// Captures an allocation-free backtracking checkpoint across all mutable parser stacks.
    #[inline]
    pub(crate) fn checkpoint_state(&self, builder: &InfosetBuilder) -> ParseCheckpoint {
        ParseCheckpoint {
            reader_cp: self.reader.checkpoint(),
            builder_cp: builder.checkpoint(),
            vmap_cp: self.checkpoint_variable_map(),
            val_err_cp: self.validation_errors.len(),
            val_err_dropped_cp: self.validation_errors_dropped,
            warn_cp: self.warnings.len(),
            delims_cp: self.in_scope_delimiters.len(),
            terms_cp: self.in_scope_terminators.len(),
            enc_cp: self.enclosing_complex_elements.len(),
            pou_depth: self.pou_stack.len(),
            suppress_own_terminator: self.suppress_own_terminator,
        }
    }

    /// Pushes a new unresolved [`PointOfUncertainty`] onto `pou_stack` and returns its [`PouToken`].
    #[inline]
    pub(crate) fn begin_pou(&mut self, kind: PouKind) -> PouToken {
        let prev_len = self.pou_stack.len();
        self.pou_stack.push(PointOfUncertainty {
            kind,
            is_discriminated: false,
        });
        PouToken { prev_len }
    }

    /// Returns whether the PoU frame referenced by `token` has been discriminated (§9.2).
    #[inline]
    pub(crate) fn is_pou_discriminated(&self, token: PouToken) -> bool {
        self.pou_stack
            .get(token.prev_len)
            .is_some_and(|p| p.is_discriminated)
    }

    /// Pops/truncates `pou_stack` back to `token` and returns whether that PoU frame was discriminated.
    #[inline]
    pub(crate) fn end_pou(&mut self, token: PouToken) -> bool {
        let discriminated = self.is_pou_discriminated(token);
        self.pou_stack.truncate(token.prev_len);
        discriminated
    }

    /// Restores full parser backtracking state using [`RollbackMode::Full`].
    #[inline]
    pub(crate) fn rollback_state(
        &mut self,
        builder: &mut InfosetBuilder,
        cp: &ParseCheckpoint,
    ) -> DFDLResult<()> {
        self.rollback_checkpoint(builder, cp, RollbackMode::Full)
    }

    /// Applies an explicit [`RollbackMode`] against `cp`, keeping bitstream, infoset, variable,
    /// diagnostic, and scope-stack invariants consistent.
    #[inline]
    pub(crate) fn rollback_checkpoint(
        &mut self,
        builder: &mut InfosetBuilder,
        cp: &ParseCheckpoint,
        mode: RollbackMode,
    ) -> DFDLResult<()> {
        match mode {
            RollbackMode::Full => {
                self.reader.rollback(cp.reader_cp)?;
                builder.rollback(cp.builder_cp);
                self.rollback_variable_map(cp.vmap_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            RollbackMode::FullResetBitOrder => {
                self.reader.rollback(cp.reader_cp)?;
                self.reader.set_bit_order(cp.reader_cp.bit_order);
                builder.rollback(cp.builder_cp);
                self.rollback_variable_map(cp.vmap_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            RollbackMode::ToReaderPosResetBitOrder(pos) => {
                self.reader.rollback(pos)?;
                self.reader.set_bit_order(cp.reader_cp.bit_order);
                builder.rollback(cp.builder_cp);
                self.rollback_variable_map(cp.vmap_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            RollbackMode::KeepReaderPos => {
                builder.rollback(cp.builder_cp);
                self.rollback_variable_map(cp.vmap_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            RollbackMode::PreserveVariables => {
                self.reader.rollback(cp.reader_cp)?;
                builder.rollback(cp.builder_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            RollbackMode::KeepReaderAndVariables => {
                builder.rollback(cp.builder_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            RollbackMode::FatalPreserveDiagnostics => {
                self.reader.set_bit_order(cp.reader_cp.bit_order);
                builder.rollback(cp.builder_cp);
                self.rollback_scope_stacks(cp);
            }
        }
        Ok(())
    }

    /// Truncates validation diagnostics and warnings back to `cp`.
    #[inline]
    pub(crate) fn rollback_diagnostics(&mut self, cp: &ParseCheckpoint) {
        self.validation_errors.truncate(cp.val_err_cp);
        self.validation_errors_dropped = cp.val_err_dropped_cp;
        self.warnings.truncate(cp.warn_cp);
    }

    /// Truncates delimiter/terminator/enclosing-complex/PoU scope stacks back to `cp`.
    #[inline]
    pub(crate) fn rollback_scope_stacks(&mut self, cp: &ParseCheckpoint) {
        self.in_scope_delimiters.truncate(cp.delims_cp);
        self.in_scope_terminators.truncate(cp.terms_cp);
        self.enclosing_complex_elements.truncate(cp.enc_cp);
        self.pou_stack.truncate(cp.pou_depth);
        self.suppress_own_terminator = cp.suppress_own_terminator;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::encoding::EncodingKind;
    use crate::error::{DFDLError, DFDLErrorKind};
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::io::bitstream::BitReader;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::tests::SliceByteSource;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledElement, CompiledType, LengthUnits, TermKind};
    use crate::types::QName;

    fn dummy_schema() -> crate::schema::ir::CompiledSchema {
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(r);
        b.build().unwrap()
    }

    fn mutate_engine(
        parser: &mut ParserEngine<'_>,
        builder: &mut InfosetBuilder,
        var_qn: &QName,
    ) -> crate::io::Checkpoint {
        assert_eq!(parser.reader.read_bits(8).unwrap(), 0x11);
        let mid_cp = parser.reader.checkpoint();
        assert_eq!(parser.reader.read_bits(8).unwrap(), 0x22);
        parser.reader.set_bit_order(BitOrder::LeastSignificantBitFirst);
        builder
            .push_simple_value_with_location(QName::local("tmp"), DfdlValue::Int(12), false, None)
            .unwrap();
        if let Some(ref mut vm) = parser.active_variable_map {
            vm.set_variable(var_qn, DfdlValue::Int(99)).unwrap();
        }
        parser.validation_errors.push(DFDLError::new_static(
            DFDLErrorKind::Validation,
            "val",
        ));
        parser.validation_errors_dropped = parser.validation_errors_dropped.saturating_add(3);
        parser.warnings.push("warn".into());
        parser.in_scope_delimiters.push(crate::schema::ir::InScopeDelimiter {
            text: ",".into(),
            ignore_case: false,
            mirrored_in_delimiters: false,
            encoding: EncodingKind::Ascii,
            compiled: None,
        });
        parser.in_scope_terminators.push(crate::schema::ir::InScopeDelimiter {
            text: ";".into(),
            ignore_case: false,
            mirrored_in_delimiters: false,
            encoding: EncodingKind::Ascii,
            compiled: None,
        });
        parser.enclosing_complex_elements.push((
            "p".into(),
            0,
            LengthUnits::Bytes,
            EncodingKind::Ascii,
        ));
        parser.suppress_own_terminator = true;
        parser.pou_stack.push(PointOfUncertainty {
            kind: PouKind::Choice {
                initiated_content: false,
            },
            is_discriminated: true,
        });
        mid_cp
    }

    fn setup_parser<'a>(
        schema: &'a crate::schema::ir::CompiledSchema,
        reader: &'a mut BitReader<SliceByteSource<'a>>,
        var_qn: &QName,
    ) -> ParserEngine<'a> {
        let mut parser = ParserEngine::new(schema, reader);
        if let Some(ref mut vm) = parser.active_variable_map {
            vm.define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(5)));
        }
        parser
    }

    #[test]
    fn test_pou_lifecycle_and_all_rollback_modes() {
        let schema = dummy_schema();
        let data = [0x11, 0x22, 0x33, 0x44];
        let var_qn = QName::local("v");

        // Verify begin_pou / is_pou_discriminated / end_pou truncates nested frames cleanly.
        {
            let src = SliceByteSource::new(&data);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut parser = setup_parser(&schema, &mut reader, &var_qn);
            let tok = parser.begin_pou(PouKind::Choice {
                initiated_content: true,
            });
            assert!(!parser.is_pou_discriminated(tok));
            parser.pou_stack[0].is_discriminated = true;
            let _nested = parser.begin_pou(PouKind::Occurrence {
                initiated_content: false,
            });
            assert!(parser.is_pou_discriminated(tok));
            assert!(parser.end_pou(tok));
            assert!(parser.pou_stack.is_empty());
        }

        let cases = [
            (
                RollbackMode::Full,
                0usize,
                BitOrder::MostSignificantBitFirst,
                5i32,
                0usize,
                0usize,
            ),
            (
                RollbackMode::FullResetBitOrder,
                0,
                BitOrder::MostSignificantBitFirst,
                5,
                0,
                0,
            ),
            (
                RollbackMode::KeepReaderPos,
                16,
                BitOrder::LeastSignificantBitFirst,
                5,
                0,
                0,
            ),
            (
                RollbackMode::PreserveVariables,
                0,
                BitOrder::MostSignificantBitFirst,
                99,
                0,
                0,
            ),
            (
                RollbackMode::KeepReaderAndVariables,
                16,
                BitOrder::LeastSignificantBitFirst,
                99,
                0,
                0,
            ),
            (
                RollbackMode::FatalPreserveDiagnostics,
                16,
                BitOrder::MostSignificantBitFirst,
                99,
                1,
                1,
            ),
        ];

        for (mode, exp_pos, exp_bo, exp_var, exp_val_errs, exp_warns) in cases {
            let src = SliceByteSource::new(&data);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut parser = setup_parser(&schema, &mut reader, &var_qn);
            let mut builder = InfosetBuilder::new();
            let cp = parser.checkpoint_state(&builder);
            let _ = mutate_engine(&mut parser, &mut builder, &var_qn);

            parser.rollback_checkpoint(&mut builder, &cp, mode).unwrap();

            assert_eq!(parser.reader.position().0, exp_pos);
            assert_eq!(parser.reader.bit_order(), exp_bo);
            assert!(builder.document().root.is_none());
            assert_eq!(
                parser
                    .active_variable_map
                    .as_ref()
                    .unwrap()
                    .get_variable_qname(&var_qn),
                Some(&DfdlValue::Int(exp_var))
            );
            assert_eq!(parser.validation_errors.len(), exp_val_errs);
            assert_eq!(
                parser.validation_errors_dropped,
                if exp_val_errs == 0 { 0 } else { 3 }
            );
            assert_eq!(parser.warnings.len(), exp_warns);
            assert!(parser.in_scope_delimiters.is_empty());
            assert!(parser.in_scope_terminators.is_empty());
            assert!(parser.enclosing_complex_elements.is_empty());
            assert!(parser.pou_stack.is_empty());
            assert!(!parser.suppress_own_terminator);
        }

        // ToReaderPosResetBitOrder restores an explicit intermediate reader checkpoint.
        {
            let src = SliceByteSource::new(&data);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut parser = setup_parser(&schema, &mut reader, &var_qn);
            let mut builder = InfosetBuilder::new();
            let cp = parser.checkpoint_state(&builder);
            let mid_cp = mutate_engine(&mut parser, &mut builder, &var_qn);

            parser
                .rollback_checkpoint(
                    &mut builder,
                    &cp,
                    RollbackMode::ToReaderPosResetBitOrder(mid_cp),
                )
                .unwrap();
            assert_eq!(parser.reader.position().0, 8);
            assert_eq!(parser.reader.bit_order(), BitOrder::MostSignificantBitFirst);
            assert!(parser.pou_stack.is_empty());
        }
    }
}
