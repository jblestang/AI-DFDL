//! Speculative transaction checkpoint, rollback, and undo-journal helpers for `VariableMap`.

extern crate alloc;
use alloc::vec::Vec;
use core::cell::Cell;

use super::definitions::{VariableCheckpoint, VariableUndo};
use super::runtime::VariableMap;

impl VariableMap {
    /// Captures a lightweight checkpoint of the current mutation and warning state.
    ///
    /// This is an allocation-free O(1) operation recording the current `undo_log` and `warnings`
    /// lengths so a later `rollback` can rewind only the speculative changes made after this point.
    ///
    /// # Returns
    ///
    /// A copyable `VariableCheckpoint` cursor for this `VariableMap`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of uncertainty and backtracking
    #[inline]
    #[must_use]
    pub fn checkpoint(&self) -> VariableCheckpoint {
        VariableCheckpoint {
            undo_len: self.undo_log.borrow().len(),
            warnings_len: self.warnings.len(),
        }
    }

    /// Reverts all variable mutations and speculative warnings back to the checkpoint `cp`.
    ///
    /// Truncates `warnings` to `cp.warnings_len` and replays `undo_log` entries in LIFO order
    /// until `undo_log.len() <= cp.undo_len`. If no mutations occurred since `cp`, this is an
    /// O(1) no-op.
    ///
    /// # Arguments
    ///
    /// * `cp` - Checkpoint previously obtained from `VariableMap::checkpoint` on this map.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Backtracking semantics for parser points of uncertainty
    pub fn rollback(&mut self, cp: VariableCheckpoint) {
        // Discard any warnings emitted inside the failed speculative branch.
        self.warnings.truncate(cp.warnings_len);
        let mut log = self.undo_log.borrow_mut();
        // Pop and invert undo entries in reverse chronological order down to the checkpoint.
        while log.len() > cp.undo_len {
            if let Some(undo) = log.pop() {
                match undo {
                    VariableUndo::SetValue {
                        var_idx,
                        prev_val,
                        prev_state,
                    } => {
                        // Restore both the cached current_value/state and the top stack frame.
                        if let Some(var) = self.variables.get_mut(var_idx) {
                            var.current_value = prev_val.clone();
                            var.state.set(prev_state);
                            if let Some((top_val, top_state)) = var.instance_stack.last_mut() {
                                *top_val = prev_val;
                                top_state.set(prev_state);
                            }
                        }
                    }
                    VariableUndo::PushInstance {
                        var_idx,
                        prev_curr,
                        prev_state,
                    } => {
                        // Remove the speculatively pushed NVI frame and restore the prior top.
                        if let Some(var) = self.variables.get_mut(var_idx) {
                            var.instance_stack.pop();
                            var.current_value = prev_curr;
                            var.state.set(prev_state);
                        }
                    }
                    VariableUndo::PopInstance {
                        var_idx,
                        popped_val,
                        popped_lazy_val,
                        popped_state,
                        prev_curr,
                        prev_state,
                    } => {
                        // Re-push the speculatively popped NVI frame and restore cached mirrors.
                        if let Some(var) = self.variables.get_mut(var_idx) {
                            let frame_idx = var.instance_stack.len();
                            var.instance_stack
                                .push((popped_val, Cell::new(popped_state)));
                            var.current_value = prev_curr;
                            var.state.set(prev_state);
                            if let Some(lv) = popped_lazy_val {
                                var.lazy_values
                                    .borrow_mut()
                                    .get_or_insert_with(alloc::collections::BTreeMap::new)
                                    .insert(frame_idx, lv);
                            }
                        }
                    }
                    VariableUndo::StateChange {
                        var_idx,
                        prev_state,
                    } => {
                        // Restore only the lifecycle state on both the variable and top frame.
                        if let Some(var) = self.variables.get(var_idx) {
                            var.state.set(prev_state);
                            if let Some((_, top_state)) = var.instance_stack.last() {
                                top_state.set(prev_state);
                            }
                        }
                    }
                    VariableUndo::LazyDefaultRead {
                        var_idx,
                        frame_idx,
                        prev_val,
                        prev_state,
                    } => {
                        // Restore both cached lazy value and lifecycle state on backtrack (`AUD-C02`).
                        if let Some(var) = self.variables.get(var_idx) {
                            match prev_val {
                                Some(v) => {
                                    var.lazy_values
                                        .borrow_mut()
                                        .get_or_insert_with(alloc::collections::BTreeMap::new)
                                        .insert(frame_idx, v);
                                }
                                None => {
                                    if let Some(map) = var.lazy_values.borrow_mut().as_mut() {
                                        map.remove(&frame_idx);
                                    }
                                }
                            }
                            if let Some((_, frame_state)) = var.instance_stack.get(frame_idx) {
                                frame_state.set(prev_state);
                            }
                            if var.instance_stack.len().saturating_sub(1) == frame_idx {
                                var.state.set(prev_state);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Discards all accumulated rollback history once no outer speculative checkpoints remain
    /// active, freeing undo-log capacity without modifying current variable bindings or warnings.
    ///
    /// Callers must only invoke this when no active `VariableCheckpoint` cursors remain on the
    /// parser stack, since discarded entries can no longer be rolled back.
    #[inline]
    pub fn clear_undo_log(&mut self) {
        self.undo_log.borrow_mut().clear();
    }

    /// Clones variable bindings, escalation flags, and warnings while dropping accumulated
    /// backtracking history (`undo_log` starts empty).
    ///
    /// Useful when materializing an independent state snapshot after committing speculative work.
    ///
    /// # Returns
    ///
    /// A new `VariableMap` with identical variable states and warnings, ready for independent
    /// execution without carrying dead undo entries.
    #[must_use]
    pub fn clone_without_undo_log(&self) -> Self {
        Self {
            variables: self.variables.clone(),
            escalate_warnings: self.escalate_warnings,
            undo_log: core::cell::RefCell::new(Vec::new()),
            warnings: self.warnings.clone(),
        }
    }

}
