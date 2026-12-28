//! Transactional backtracking checkpoints and Point-of-Uncertainty (PoU) lifecycle management.
//!
//! # Architecture Role
//!
//! Centralizes composite state capture (`ParseCheckpoint`), explicit restoration policies
//! (`RollbackMode`), and stack-disciplined PoU frame acquisition/release (`ParserEngine::begin_pou`,
//! `ParserEngine::end_pou`) across all mutable parser subsystems.
//!
//! # Key Invariants
//!
//! - `ParseCheckpoint` is `Copy` and allocation-free: it records lightweight integer watermarks
//!   for vector-backed stacks/logs alongside copyable `io::Checkpoint` and `VariableCheckpoint`
//!   snapshots.
//! - `PouToken` stores the pre-push depth (`prev_len`) of `pou_stack` so `end_pou` always truncates
//!   any nested or leaked inner PoU frames even when speculative parsing returns early via `?`.
//! - `RollbackMode` decouples bitstream cursor/bit-order restoration from infoset, variable,
//!   diagnostic, and scope-stack rollback so speculative alternatives, committed separators,
//!   `setVariable` side effects, and fatal discriminated PoU errors all maintain spec-compliant state.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
//! - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Resolving Points of Uncertainty)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order and Discriminators/Asserts)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)

use super::{ParserEngine, PointOfUncertainty, PouKind};
use dfdl_core::error::{DFDLError, DFDLResult};
#[cfg(test)]
use dfdl_core::infoset::InfosetBuilder;
use dfdl_core::infoset::ParseInfosetSink;

/// Allocation-free composite checkpoint capturing parser backtracking state across bitstream
/// position and bit order, infoset builder, variables, diagnostics, delimiter scopes, and PoU depth.
///
/// Designed to be `Copy` so speculative parsing loops (choices, optional elements, separated
/// array slots, and lookahead branches) can capture and restore checkpoints repeatedly without heap
/// allocation.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Backtracking and State Restoration)
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParseCheckpoint {
    /// Bitstream cursor (0-based bit offset from input origin) and active `BitOrder`
    /// (`MostSignificantBitFirst` or `LeastSignificantBitFirst`) at capture time.
    pub(crate) reader_cp: dfdl_core::io::Checkpoint,
    /// Infoset node tree and event log watermarks used by `InfosetBuilder::rollback`.
    pub(crate) builder_cp: dfdl_core::infoset::SinkCheckpoint,
    /// Variable-map scope stack and mutation-log watermark used to undo speculative
    /// `setVariable` / `newVariableInstance` mutations when rolling back variables.
    pub(crate) vmap_cp: dfdl_core::expr::variables::VariableCheckpoint,
    /// Saved length of `ParserEngine::validation_errors` so speculative validation failures are
    /// truncated on non-fatal rollback.
    pub(crate) val_err_cp: usize,
    /// Saved saturating count of dropped validation errors (`ParserEngine::validation_errors_dropped`)
    /// kept synchronized with `val_err_cp`.
    pub(crate) val_err_dropped_cp: usize,
    /// Saved length of `ParserEngine::warnings` so speculative runtime warnings are truncated
    /// when rolling back a failed alternative.
    pub(crate) warn_cp: usize,
    /// Saved depth of `ParserEngine::in_scope_delimiters` (active separators and mirrored
    /// terminators).
    pub(crate) delims_cp: usize,
    /// Saved depth of `ParserEngine::in_scope_terminators` (active enclosing terminators).
    pub(crate) terms_cp: usize,
    /// Saved depth of `ParserEngine::enclosing_complex_elements` (used by `dfdl:contentLength` and
    /// `dfdl:valueLength`).
    pub(crate) enc_cp: usize,
    /// Saved 0-based length of `ParserEngine::pou_stack` at checkpoint capture time.
    pub(crate) pou_depth: usize,
    /// Saved `ParserEngine::suppress_own_terminator` flag controlling nilled-element terminator
    /// suppression inside `read_text_payload`.
    pub(crate) suppress_own_terminator: bool,
}

/// Legacy module alias preserving `ParseCheckpoint` references across parser submodules and tests.
pub(crate) type ParserCheckpoint = ParseCheckpoint;

/// Opaque token identifying a pushed `PointOfUncertainty` frame on `ParserEngine::pou_stack`.
///
/// Enforces stack discipline: passing this token to `ParserEngine::end_pou` inspects the
/// frame's discrimination bit and truncates `pou_stack` back to `prev_len`, ensuring any leaked
/// inner PoU frames from nested constructs or early `?` returns are cleaned up deterministically.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
/// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PouToken {
    /// 0-based index in `ParserEngine::pou_stack` where the pushed `PointOfUncertainty` resides
    /// while live, and the target length to truncate back to on `end_pou`.
    prev_len: usize,
}

/// Explicit backtracking restoration policy applied by `ParserEngine::rollback_checkpoint`.
///
/// Different DFDL parsing transitions require restoring different subsets of parser state:
/// for instance, separated array occurrence loops sometimes keep a consumed separator's reader
/// position while undoing a speculative element, and discriminated fatal errors preserve
/// diagnostics and variable updates while clearing partial infoset nodes.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RollbackMode {
    /// Restore bitstream position (without changing `BitOrder`), infoset, variables, diagnostics,
    /// and scope stacks to the checkpoint.
    ///
    /// Used for standard backtracking where the active bit order did not diverge from `cp`.
    Full,
    /// Rollback `reader` to an explicit alternate bitstream checkpoint (`dfdl_core::io::Checkpoint`)
    /// and reset bit order to `cp.reader_cp.bit_order`, while restoring infoset, variables,
    /// diagnostics, and scope stacks to `cp`.
    ///
    /// Used in separated array parsing when rolling back to a post-separator `pre_elem_cp` (for
    /// example, keeping a committed separator consumed while discarding the speculative element).
    ToReaderPosResetBitOrder(dfdl_core::io::Checkpoint),
    /// Preserve the current `reader` position and bit order while restoring infoset, variables,
    /// diagnostics, and scope stacks to `cp`.
    ///
    /// Used when input already consumed (such as a committed delimiter or stop-value boundary)
    /// must remain consumed after discarding partial occurrence state.
    KeepReaderPos,
    /// Restore `reader` position, infoset, diagnostics, and scope stacks to `cp` while keeping
    /// runtime variable mutations intact.
    ///
    /// Used when `dfdl:setVariable` side effects executed during an occurrence attempt must survive
    /// rolling back an optional or speculative failure.
    PreserveVariables,
    /// Preserve both `reader` position/bit-order and runtime variables while restoring infoset,
    /// diagnostics, and scope stacks to `cp`.
    ///
    /// Used on speculative mandatory scalar fast-path errors where subsequent error handling
    /// continues from the post-attempt stream state.
    KeepReaderAndVariables,
    /// Fatal discriminated PoU error (DFDL §9.5 / §9.2): reset bit order to
    /// `cp.reader_cp.bit_order` and roll back partial infoset nodes and scope stacks, while
    /// preserving reader position, variable mutations, validation errors, and warnings for
    /// enclosing error handlers or partial-infoset diagnostics.
    FatalPreserveDiagnostics,
}

impl<'a> ParserEngine<'a> {
    /// Captures an allocation-free backtracking checkpoint across all mutable parser stacks.
    ///
    /// Records watermarks for the bitstream reader (bit offset and `BitOrder`), `builder`
    /// (infoset node/event state), runtime variable map, validation errors and dropped count,
    /// warnings, delimiter/terminator/enclosing-complex scope stacks, PoU stack depth, and
    /// `suppress_own_terminator`.
    ///
    /// # Arguments
    ///
    /// - `builder`: Active `InfosetBuilder` whose current node/event watermark is captured.
    ///
    /// # Returns
    ///
    /// A `Copy` `ParseCheckpoint` suitable for later restoration via `rollback_state` or
    /// `rollback_checkpoint`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
    #[inline]
    pub(crate) fn checkpoint_state(&self, builder: &dyn ParseInfosetSink) -> ParseCheckpoint {
        ParseCheckpoint {
            // Snapshot bitstream cursor (bits) and current BitOrder.
            reader_cp: self.reader.checkpoint(),
            // Snapshot infoset tree and event-stream watermarks.
            builder_cp: builder.sink_checkpoint(),
            // Snapshot variable-map stack depth and mutation log cursor.
            vmap_cp: self.checkpoint_variable_map(),
            // Snapshot diagnostic and warning log lengths plus dropped-error counter.
            val_err_cp: self.core.diagnostics.errors.len(),
            val_err_dropped_cp: self.core.diagnostics.errors_dropped,
            warn_cp: self.core.diagnostics.warnings.len(),
            // Snapshot enclosing delimiter, terminator, complex-element, and PoU stack depths.
            delims_cp: self.delim_scope.in_scope_delimiters.len(),
            terms_cp: self.delim_scope.in_scope_terminators.len(),
            enc_cp: self.enclosing_complex_elements.len(),
            pou_depth: self.pou.len(),
            // Snapshot nilled-element terminator suppression flag.
            suppress_own_terminator: self.frame_flags.suppress_own_terminator,
        }
    }

    /// Pushes a new unresolved `PointOfUncertainty` onto `pou_stack` and returns its `PouToken`.
    ///
    /// Every call should be paired with a corresponding `end_pou(token)` call once the speculative
    /// alternative or occurrence completes or fails.
    ///
    /// # Arguments
    ///
    /// - `kind`: Classification of the PoU (`PouKind::Choice` or `PouKind::Occurrence`) and its
    ///   `dfdl:initiatedContent` flag.
    ///
    /// # Returns
    ///
    /// A `PouToken` encoding the pre-push depth `prev_len` of `pou_stack`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    #[inline]
    pub(crate) fn begin_pou(&mut self, kind: PouKind) -> PouToken {
        // Record pre-push depth so end_pou can always restore the exact stack boundary.
        let prev_len = self.pou.len();
        self.pou.push(PointOfUncertainty {
            kind,
            is_discriminated: false,
        });
        PouToken { prev_len }
    }

    /// Returns whether the PoU frame referenced by `token` has been discriminated.
    ///
    /// A PoU becomes discriminated when a `<dfdl:discriminator>` evaluates to `true` or an
    /// `initiatedContent="yes"` initiator matches, preventing backtracking past this frame.
    ///
    /// # Arguments
    ///
    /// - `token`: Token previously returned by `begin_pou`.
    ///
    /// # Returns
    ///
    /// `true` if the frame at `pou_stack[token.prev_len]` exists and has `is_discriminated == true`;
    /// `false` if unresolved or if `pou_stack` was already truncated past `token.prev_len`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
    #[inline]
    pub(crate) fn is_pou_discriminated(&self, token: PouToken) -> bool {
        self.pou
            .stack
            .get(token.prev_len)
            .is_some_and(|p| p.is_discriminated)
    }

    /// Pops and truncates `pou_stack` back to `token` and returns whether that PoU frame was
    /// discriminated.
    ///
    /// Reads the discrimination bit before truncating so inner nested PoU frames leaked by early
    /// returns are discarded cleanly without losing the outer frame's resolution state.
    ///
    /// # Arguments
    ///
    /// - `token`: Token returned by the matching `begin_pou` call.
    ///
    /// # Returns
    ///
    /// `true` if the frame identified by `token` had been discriminated prior to popping.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109)
    #[inline]
    pub(crate) fn end_pou(&mut self, token: PouToken) -> bool {
        // Capture discrimination status before truncating the frame and any nested children.
        let discriminated = self.is_pou_discriminated(token);
        self.pou.truncate(token.prev_len);
        discriminated
    }

    /// Restores full parser backtracking state using `RollbackMode::Full`.
    ///
    /// Convenience wrapper around `rollback_checkpoint(builder, cp, RollbackMode::Full)` for
    /// standard speculative backtracking.
    ///
    /// # Arguments
    ///
    /// - `builder`: Mutable `InfosetBuilder` to roll back to `cp.builder_cp`.
    /// - `cp`: Checkpoint previously captured via `checkpoint_state`.
    ///
    /// # Errors
    ///
    /// Propagates any `BitReader::rollback` seek/stream error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    #[inline]
    pub(crate) fn rollback_state(
        &mut self,
        builder: &mut dyn ParseInfosetSink,
        cp: &ParseCheckpoint,
    ) -> DFDLResult<()> {
        self.rollback_checkpoint(builder, cp, RollbackMode::Full)
    }

    /// Applies an explicit `RollbackMode` against `cp`, keeping bitstream, infoset, variable,
    /// diagnostic, and scope-stack invariants consistent.
    ///
    /// # State Matrix by `RollbackMode`
    ///
    /// - `Full`: restores reader pos, infoset, variables, diagnostics, scope stacks.
    /// - `Full`: restores reader pos, infoset, variables, diagnostics, scope stacks.
    /// - `ToReaderPosResetBitOrder(pos)`: restores reader to `pos` + `cp.reader_cp.bit_order`, infoset, variables, diagnostics, scope stacks.
    /// - `KeepReaderPos`: keeps reader pos + `BitOrder`; restores infoset, variables, diagnostics, scope stacks.
    /// - `PreserveVariables`: keeps variables; restores reader pos, infoset, diagnostics, scope stacks.
    /// - `KeepReaderAndVariables`: keeps reader pos + `BitOrder` and variables; restores infoset, diagnostics, scope stacks.
    /// - `FatalPreserveDiagnostics`: keeps reader pos, variables, and diagnostics; resets `BitOrder` to `cp` and restores infoset + scope stacks.
    ///
    /// # Arguments
    ///
    /// - `builder`: Mutable `InfosetBuilder` whose speculative nodes/events are rolled back.
    /// - `cp`: Baseline `ParseCheckpoint` captured before the speculative attempt.
    /// - `mode`: Explicit `RollbackMode` governing which subsystems are restored vs preserved.
    ///
    /// # Errors
    ///
    /// Propagates any `BitReader::rollback` I/O or seek failure in modes that reposition `self.reader`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
    #[inline]
    pub(crate) fn rollback_checkpoint(
        &mut self,
        builder: &mut dyn ParseInfosetSink,
        cp: &ParseCheckpoint,
        mode: RollbackMode,
    ) -> DFDLResult<()> {
        // Compute rewind distance before moving the reader so `max_backtrack_bytes` is
        // enforced deterministically on every reader-rewinding rollback mode.
        let cur_bit_pos = self.reader.position().0;
        let target_bit_pos = match mode {
            RollbackMode::Full | RollbackMode::PreserveVariables => {
                Some(cp.reader_cp.bit_position.0)
            }
            RollbackMode::ToReaderPosResetBitOrder(pos) => Some(pos.bit_position.0),
            RollbackMode::KeepReaderPos
            | RollbackMode::KeepReaderAndVariables
            | RollbackMode::FatalPreserveDiagnostics => None,
        };
        let backtrack_overflow = target_bit_pos.and_then(|target| {
            if cur_bit_pos > target {
                let rewind_bytes = cur_bit_pos.saturating_sub(target).div_ceil(8);
                if rewind_bytes > self.core.limits.max_backtrack_bytes {
                    return Some(rewind_bytes);
                }
            }
            None
        });
        match mode {
            // Standard full rollback: restore all parser state without altering active BitOrder.
            RollbackMode::Full => {
                self.reader.rollback(cp.reader_cp)?;
                builder.sink_rollback(cp.builder_cp);
                self.rollback_variable_map(cp.vmap_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            // Rollback reader to an explicit intermediate position (e.g. post-separator) while
            // restoring bit order, infoset, variables, diagnostics, and scope stacks from `cp`.
            RollbackMode::ToReaderPosResetBitOrder(pos) => {
                self.reader.rollback(pos)?;
                self.reader.set_bit_order(cp.reader_cp.bit_order);
                builder.sink_rollback(cp.builder_cp);
                self.rollback_variable_map(cp.vmap_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            // Keep consumed bitstream position and bit order; undo infoset, variables, diagnostics, and scopes.
            RollbackMode::KeepReaderPos => {
                builder.sink_rollback(cp.builder_cp);
                self.rollback_variable_map(cp.vmap_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            // Rewind bitstream, infoset, diagnostics, and scopes while retaining `setVariable` mutations.
            RollbackMode::PreserveVariables => {
                self.reader.rollback(cp.reader_cp)?;
                builder.sink_rollback(cp.builder_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            // Keep both reader cursor/bit-order and variable mutations; clear infoset, diagnostics, and scopes.
            RollbackMode::KeepReaderAndVariables => {
                builder.sink_rollback(cp.builder_cp);
                self.rollback_diagnostics(cp);
                self.rollback_scope_stacks(cp);
            }
            // Fatal discriminated PoU failure: preserve reader pos, variables, and diagnostics for
            // reporting/handlers while resetting bit order and cleaning up partial infoset/scopes.
            RollbackMode::FatalPreserveDiagnostics => {
                self.reader.set_bit_order(cp.reader_cp.bit_order);
                builder.sink_rollback(cp.builder_cp);
                self.rollback_scope_stacks(cp);
            }
        }
        // Surface limit violations only after rolling back so parser state remains consistent.
        if let Some(rewind_bytes) = backtrack_overflow {
            let msg = alloc::format!(
                "Implementation Limit: backtracking window of {} bytes exceeds max_backtrack_bytes ({})",
                rewind_bytes,
                self.core.limits.max_backtrack_bytes
            );
            return Err(DFDLError::limit(dfdl_core::LimitKind::BacktrackBytes, &msg));
        }
        Ok(())
    }

    /// Rewinds `self.reader` to `cp` while enforcing `self.core.limits.max_backtrack_bytes` (`AUD-M05`).
    ///
    /// Always restores `self.reader` to `cp` before surfacing `ImplementationLimit` so parser
    /// cursor state remains consistent on limit exhaustion.
    #[inline]
    pub(crate) fn rollback_reader_bounded(
        &mut self,
        cp: dfdl_core::io::traits::Checkpoint,
    ) -> DFDLResult<()> {
        let cur_bit = self.reader.position().0;
        let target_bit = cp.bit_position.0;
        let rewind_bytes = if cur_bit > target_bit {
            cur_bit.saturating_sub(target_bit).div_ceil(8)
        } else {
            0
        };
        let _ = self.reader.rollback(cp);
        if rewind_bytes > self.core.limits.max_backtrack_bytes {
            let msg = alloc::format!(
                "Implementation Limit: speculative lookahead rollback of {} bytes exceeds max_backtrack_bytes ({})",
                rewind_bytes,
                self.core.limits.max_backtrack_bytes
            );
            return Err(DFDLError::limit(dfdl_core::LimitKind::BacktrackBytes, &msg));
        }
        Ok(())
    }

    /// Truncates validation diagnostics, dropped-error count, and runtime warnings back to `cp`.
    ///
    /// Restores `validation_errors_dropped` alongside `validation_errors.len()` so overflow
    /// accounting remains accurate across backtracked branches.
    ///
    /// # Arguments
    ///
    /// - `cp`: Checkpoint whose `val_err_cp`, `val_err_dropped_cp`, and `warn_cp` are applied.
    #[inline]
    pub(crate) fn rollback_diagnostics(&mut self, cp: &ParseCheckpoint) {
        self.core.diagnostics.errors.truncate(cp.val_err_cp);
        self.core.diagnostics.errors_dropped = cp.val_err_dropped_cp;
        self.core.diagnostics.warnings.truncate(cp.warn_cp);
    }

    /// Truncates delimiter, terminator, enclosing-complex-element, and PoU scope stacks back to
    /// `cp`, and restores `suppress_own_terminator`.
    ///
    /// # Arguments
    ///
    /// - `cp`: Checkpoint whose stack depths (`delims_cp`, `terms_cp`, `enc_cp`, `pou_depth`) and
    ///   `suppress_own_terminator` flag are restored.
    #[inline]
    pub(crate) fn rollback_scope_stacks(&mut self, cp: &ParseCheckpoint) {
        self.delim_scope.in_scope_delimiters.truncate(cp.delims_cp);
        self.delim_scope.in_scope_terminators.truncate(cp.terms_cp);
        self.enclosing_complex_elements.truncate(cp.enc_cp);
        self.pou.truncate(cp.pou_depth);
        self.frame_flags.suppress_own_terminator = cp.suppress_own_terminator;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::tests::SliceByteSource;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::{DFDLError, DFDLErrorKind};
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    use dfdl_core::io::bitstream::BitReader;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, TermKind};
    use dfdl_sir::types::LengthUnits;

    /// Builds a minimal single-element `SemanticSchema` fixture (`root: xs:int`) for checkpoint tests.
    fn dummy_schema() -> dfdl_sir::semantic::SemanticSchema {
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
        b.build_semantic().unwrap()
    }

    /// Mutates every parser state domain tracked by `ParseCheckpoint` so rollback tests can verify
    /// restoration vs preservation across all `RollbackMode` variants.
    ///
    /// # Arguments
    ///
    /// - `parser`: Mutable `ParserEngine` to mutate across reader, variables, diagnostics, and scopes.
    /// - `builder`: Mutable `InfosetBuilder` receiving a speculative simple node.
    /// - `var_qn`: Variable QName previously defined on `parser` to mutate from `5` to `99`.
    ///
    /// # Returns
    ///
    /// An intermediate `dfdl_core::io::Checkpoint` captured after reading the first 8 bits (`0x11`),
    /// leaving the reader at bit offset 16 (`0x22` consumed) on return.
    fn mutate_engine(
        parser: &mut ParserEngine<'_>,
        builder: &mut InfosetBuilder,
        var_qn: &QName,
    ) -> dfdl_core::io::Checkpoint {
        // Advance 8 bits, snapshot intermediate reader position, then advance another 8 bits.
        assert_eq!(parser.reader.read_bits(8).unwrap(), 0x11);
        let mid_cp = parser.reader.checkpoint();
        assert_eq!(parser.reader.read_bits(8).unwrap(), 0x22);
        // Flip bit order from MSB-first to LSB-first to test bit-order reset modes.
        parser
            .reader
            .set_bit_order(BitOrder::LeastSignificantBitFirst);
        // Push a speculative infoset node and mutate runtime variable `var_qn`.
        builder
            .push_simple_value_with_location(QName::local("tmp"), DfdlValue::Int(12), false, None)
            .unwrap();
        parser
            .variable_map_mut()
            .set_variable(var_qn, DfdlValue::Int(99))
            .unwrap();
        // Record a validation error, dropped-error count, and runtime warning.
        parser
            .core
            .diagnostics
            .errors
            .push(DFDLError::new_static(DFDLErrorKind::Validation, "val"));
        parser.core.diagnostics.errors_dropped =
            parser.core.diagnostics.errors_dropped.saturating_add(3);
        parser.core.diagnostics.warnings.push("warn".into());
        // Push entries onto all scope stacks (delimiters, terminators, enclosing complex elements).
        parser
            .delim_scope
            .in_scope_delimiters
            .push(dfdl_sir::common::InScopeDelimiter {
                text: ",".into(),
                ignore_case: false,
                mirrored_in_delimiters: false,
                encoding: EncodingKind::Ascii,
                compiled: None,
            });
        parser
            .delim_scope
            .in_scope_terminators
            .push(dfdl_sir::common::InScopeDelimiter {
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
        // Enable terminator suppression and push a discriminated PoU frame.
        parser.frame_flags.suppress_own_terminator = true;
        parser.pou.push(PointOfUncertainty {
            kind: PouKind::Choice {
                initiated_content: false,
            },
            is_discriminated: true,
        });
        mid_cp
    }

    /// Instantiates a `ParserEngine` bound to `schema` and `reader` with integer variable `var_qn`
    /// initialized to `5`.
    fn setup_parser<'a>(
        schema: &'a dfdl_sir::semantic::SemanticSchema,
        reader: &'a mut BitReader<SliceByteSource<'a>>,
        var_qn: &QName,
    ) -> ParserEngine<'a> {
        let mut parser = ParserEngine::new(schema, reader);
        parser.variable_map_mut().define_variable(
            var_qn.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(5)),
        );
        parser
    }

    /// Verifies PoU stack lifecycle (`begin_pou`, `is_pou_discriminated`, `end_pou`) and every
    /// `RollbackMode` policy across bitstream position/bit-order, infoset, variables, diagnostics,
    /// and scope stacks.
    #[test]
    fn test_pou_lifecycle_and_all_rollback_modes() {
        // Arrange shared schema, 4-byte input buffer, and variable QName.
        let schema = dummy_schema();
        let data = [0x11, 0x22, 0x33, 0x44];
        let var_qn = QName::local("v");

        // Phase 1: Verify begin_pou / is_pou_discriminated / end_pou truncates nested frames cleanly.
        {
            let src = SliceByteSource::new(&data);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut parser = setup_parser(&schema, &mut reader, &var_qn);
            let tok = parser.begin_pou(PouKind::Choice {
                initiated_content: true,
            });
            assert!(!parser.is_pou_discriminated(tok));
            // Simulate discriminating the outer Choice PoU, then pushing an inner Occurrence PoU.
            parser.pou.stack[0].is_discriminated = true;
            let _nested = parser.begin_pou(PouKind::Occurrence {
                initiated_content: false,
            });
            assert!(parser.is_pou_discriminated(tok));
            // Ending the outer token must return true and truncate the leaked inner PoU frame.
            assert!(parser.end_pou(tok));
            assert!(parser.pou.is_empty());
        }

        // Phase 2: Parameterized matrix for all non-custom-cursor RollbackMode variants:
        // (mode, expected_bit_pos, expected_bit_order, expected_var, expected_val_errs, expected_warns).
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
            // Arrange: capture initial checkpoint and mutate all parser state domains.
            let src = SliceByteSource::new(&data);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut parser = setup_parser(&schema, &mut reader, &var_qn);
            let mut builder = InfosetBuilder::new();
            let cp = parser.checkpoint_state(&builder);
            let _ = mutate_engine(&mut parser, &mut builder, &var_qn);

            // Act: apply the RollbackMode under test.
            parser.rollback_checkpoint(&mut builder, &cp, mode).unwrap();

            // Assert: verify reader, infoset, variable, diagnostic, and scope invariants.
            assert_eq!(parser.reader.position().0, exp_pos);
            assert_eq!(parser.reader.bit_order(), exp_bo);
            assert!(builder.document().root.is_none());
            assert_eq!(
                parser
                    .core
                    .active_variable_map
                    .as_ref()
                    .unwrap()
                    .get_variable_qname(&var_qn),
                Some(&DfdlValue::Int(exp_var))
            );
            assert_eq!(parser.core.diagnostics.errors.len(), exp_val_errs);
            assert_eq!(
                parser.core.diagnostics.errors_dropped,
                if exp_val_errs == 0 { 0 } else { 3 }
            );
            assert_eq!(parser.core.diagnostics.warnings.len(), exp_warns);
            assert!(parser.delim_scope.in_scope_delimiters.is_empty());
            assert!(parser.delim_scope.in_scope_terminators.is_empty());
            assert!(parser.enclosing_complex_elements.is_empty());
            assert!(parser.pou.is_empty());
            assert!(!parser.frame_flags.suppress_own_terminator);
        }

        // Phase 3: ToReaderPosResetBitOrder restores an explicit intermediate reader checkpoint (bit 8).
        {
            let src = SliceByteSource::new(&data);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut parser = setup_parser(&schema, &mut reader, &var_qn);
            let mut builder = InfosetBuilder::new();
            let cp = parser.checkpoint_state(&builder);
            let mid_cp = mutate_engine(&mut parser, &mut builder, &var_qn);

            // Act: roll back reader to `mid_cp` (8 bits) while resetting bit order and state from `cp`.
            parser
                .rollback_checkpoint(
                    &mut builder,
                    &cp,
                    RollbackMode::ToReaderPosResetBitOrder(mid_cp),
                )
                .unwrap();
            // Assert: intermediate bit offset 8, original MSB-first bit order, and empty PoU stack.
            assert_eq!(parser.reader.position().0, 8);
            assert_eq!(parser.reader.bit_order(), BitOrder::MostSignificantBitFirst);
            assert!(parser.pou.is_empty());
        }
    }
}
