//! Validated variable reads, lifecycle state transitions, and lazy default evaluation.

extern crate alloc;
use alloc::format;

use super::definitions::{VarSlot, VariableState, VariableUndo};
use super::runtime::{LazyDefaultEvalExpr, VariableMap};
use crate::error::{DFDLError, DFDLResult};
use dfdl_infoset::value::DfdlValue;
use dfdl_types::types::QName;

impl VariableMap {
    /// Begins lazy evaluation of a dependent `default_expr` on the active instance frame of
    /// `var_idx` (`AUD-C02`), enforcing §7.6 direction rules and circular-definition detection.
    ///
    /// Returns `Ok(Some((ast, ns)))` after transitioning the active frame to `Evaluating`.
    /// Callers must finalize with [`Self::commit_lazy_default_read`] or [`Self::abort_lazy_default_eval`].
    pub fn begin_lazy_default_eval(
        &self,
        var_idx: usize,
        is_parsing: bool,
    ) -> DFDLResult<Option<LazyDefaultEvalExpr<'_>>> {
        let Some(var) = self.variables.get(var_idx) else {
            return Ok(None);
        };
        if var.state.get() == VariableState::Evaluating {
            let msg = format!(
                "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                var.name.local_name
            );
            return Err(DFDLError::sde(crate::SdeKind::CircularReference, &msg));
        }
        if var.state.get() != VariableState::Undefined || var.current_value.is_some() {
            return Ok(None);
        }
        let Some((ref ast, ref ns)) = var.default_expr else {
            return Ok(None);
        };
        self.check_read_direction_at(var_idx, is_parsing)?;
        var.state.set(VariableState::Evaluating);
        if let Some((_, top_state)) = var.instance_stack.last() {
            top_state.set(VariableState::Evaluating);
        }
        Ok(Some((ast, ns.as_slice())))
    }

    /// Restores `var_idx`'s active frame from `Evaluating` back to `Undefined` after a failed
    /// lazy default expression evaluation (`AUD-C02`).
    pub fn abort_lazy_default_eval(&self, var_idx: usize) {
        if let Some(var) = self.variables.get(var_idx) {
            if var.state.get() == VariableState::Evaluating {
                var.state.set(VariableState::Undefined);
                if let Some((_, top_state)) = var.instance_stack.last() {
                    top_state.set(VariableState::Undefined);
                }
            }
        }
    }

    /// Coerces, caches, logs undo history for, and marks `Read` a lazily evaluated dependent
    /// default value on the active frame of `var_idx` (`AUD-C02`).
    pub fn commit_lazy_default_read(
        &self,
        var_idx: usize,
        raw_val: DfdlValue,
    ) -> DFDLResult<DfdlValue> {
        let Some(var) = self.variables.get(var_idx) else {
            return Err(DFDLError::internal_invariant_static(
                "Invalid variable slot in commit_lazy_default_read",
            ));
        };
        let coerced = match var.var_type.coerce_value(&raw_val) {
            Some(v) => v,
            None => {
                self.abort_lazy_default_eval(var_idx);
                let msg = format!(
                    "Schema Definition Error: Unable to convert lazy variable default '{}' to type {:?}",
                    raw_val,
                    var.var_type
                );
                return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
            }
        };
        let frame_idx = var.instance_stack.len().saturating_sub(1);
        let prev_val = var
            .lazy_values
            .borrow_mut()
            .get_or_insert_with(alloc::collections::BTreeMap::new)
            .insert(frame_idx, coerced.clone());
        self.undo_log
            .borrow_mut()
            .push(VariableUndo::LazyDefaultRead {
                var_idx,
                frame_idx,
                prev_val,
                prev_state: VariableState::Undefined,
            });
        var.state.set(VariableState::Read);
        if let Some((_, top_state)) = var.instance_stack.last() {
            top_state.set(VariableState::Read);
        }
        Ok(coerced)
    }

    /// Reads and validates a variable directly by table index `var_idx` (DFDL §7.6 / §7.7).
    #[doc(hidden)]
    pub fn get_variable_validated_at(
        &self,
        var_idx: usize,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        let local = self
            .variables
            .get(var_idx)
            .map_or("", |v| v.name.local_name.as_str());
        self.validate_var_at(var_idx, local, is_parsing)
    }

    pub(super) fn validate_var_at(
        &self,
        var_idx: usize,
        local: &str,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        // Guard against out-of-range slot/index access without panicking.
        let var = self.variables.get(var_idx).ok_or_else(|| {
            DFDLError::sde(
                crate::SdeKind::ExpressionSyntax,
                &format!("Undefined DFDL variable: '${}'", local),
            )
            .with_code(crate::error::DFDLErrorCode::UndefinedVariable)
        })?;
        // Enforce parseOnly / unparseOnly read access constraints.
        self.check_read_direction_at(var_idx, is_parsing)?;

        let state = var.state.get();
        match state {
            VariableState::Undefined => {
                // Mark as suspension-retryable so unparser suspensions can block until set.
                let msg = format!(
                    "Runtime Schema Definition Error: Variable map (runtime): variable {} (${}) has no value. It was not set, and has no default value.",
                    local, local
                );
                Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
                    .into_suspension_retryable())
            }
            VariableState::Evaluating => {
                // Detect cyclic default-value dependencies at runtime/compile time.
                let msg = format!(
                    "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                    local
                );
                Err(DFDLError::sde(crate::SdeKind::CircularReference, &msg))
            }
            VariableState::Defined | VariableState::ReadDefault | VariableState::Set => {
                // First runtime read: log undo record and transition both variable and top frame to Read.
                if let Some(val) = var.current_value.as_ref().or(var.default_value.as_ref()) {
                    // Record prior state so speculative read transitions can be rolled back.
                    self.undo_log.borrow_mut().push(VariableUndo::StateChange {
                        var_idx,
                        prev_state: state,
                    });
                    // Update both the variable cell and the active instance_stack frame.
                    var.state.set(VariableState::Read);
                    if let Some((_, top_state)) = var.instance_stack.last() {
                        top_state.set(VariableState::Read);
                    }
                    return Ok(val.clone());
                }
                // Defensive fallback when state was Defined/Set without a populated value.
                let msg = format!(
                    "Runtime Schema Definition Error: Variable map (runtime): variable {} (${}) has no value. It was not set, and has no default value.",
                    local, local
                );
                Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
                    .into_suspension_retryable())
            }
            VariableState::Read => {
                // Subsequent reads remain in Read without emitting redundant StateChange undo entries.
                if let Some(val) = var.current_value.as_ref().or(var.default_value.as_ref()) {
                    return Ok(val.clone());
                }
                let frame_idx = var.instance_stack.len().saturating_sub(1);
                if let Some(val) = var
                    .lazy_values
                    .borrow()
                    .as_ref()
                    .and_then(|map| map.get(&frame_idx))
                {
                    return Ok(val.clone());
                }
                // Defensive fallback if a Read variable unexpectedly holds no value.
                let msg = format!(
                    "Runtime Schema Definition Error: Variable map (runtime): variable {} (${}) has no value. It was not set, and has no default value.",
                    local, local
                );
                Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
                    .into_suspension_retryable())
            }
        }
    }

    /// Looks up and validates a non-`dfdl` variable by local name alone for schema-compile
    /// default-value evaluation when no in-scope XML namespace table is available.
    ///
    /// Excludes variables in the predefined `http://www.ogf.org/dfdl/dfdl-1.0/` namespace and
    /// strips any leading `$` or `prefix:` qualifier from `local` before matching.
    ///
    /// # Arguments
    ///
    /// * `local` - Variable name or local identifier.
    /// * `is_parsing` - `true` during parsing, `false` during unparsing.
    ///
    /// # Returns
    ///
    /// Cloned `DfdlValue` after lifecycle and direction validation.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`UndefinedVariable` or `SchemaDefinition`) if not found or invalid
    /// to read in the current state/direction.
    #[doc(hidden)]
    pub fn get_variable_validated_non_dfdl_local(
        &self,
        local: &str,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        // Strip leading `$` and any namespace prefix to isolate the bare local name.
        let clean_local = local
            .trim_start_matches('$')
            .split(':')
            .next_back()
            .unwrap_or(local);
        if let Some(var_idx) = self.variables.iter().position(|v| {
            // Skip predefined `dfdl:*` variables during un-namespaced default evaluation.
            v.name.namespace.as_deref() != Some(DFDL_NS) && {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == clean_local
            }
        }) {
            self.validate_var_at(var_idx, clean_local, is_parsing)
        } else {
            // Report undefined variable with explicit error code for expression diagnostics.
            let msg = format!("Undefined DFDL variable: '${}'", clean_local);
            Err(DFDLError::sde(crate::SdeKind::UndefinedVariable, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable))
        }
    }

    /// Reads and validates a variable by `QName`, enforcing DFDL direction rules and
    /// transitioning `Defined`/`ReadDefault`/`Set` states to `VariableState::Read`.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable to read.
    /// * `is_parsing` - `true` during parsing, `false` during unparsing.
    ///
    /// # Returns
    ///
    /// Cloned `DfdlValue` of the active variable instance.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`UndefinedVariable` or `SchemaDefinition`) if the variable is not
    /// defined, direction-disallowed, `Undefined`, or `Evaluating`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable read semantics
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) — Expression variable references
    pub fn get_variable_validated_qname(
        &self,
        name: &QName,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        // Normalize local name for diagnostic messages even if lookup fails.
        let clean = name.local_name.trim_start_matches('$');
        let local = clean.split(':').next_back().unwrap_or(clean);
        if let Some(var_idx) = self.find_var_index_by_qname(name) {
            self.validate_var_at(var_idx, local, is_parsing)
        } else {
            let msg = format!("Undefined DFDL variable: '${}'", local);
            Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable))
        }
    }

    /// Reads and validates a variable using a pre-resolved `VarSlot` in O(1) time.
    ///
    /// # Arguments
    ///
    /// * `slot` - Pre-resolved `VarSlot` index into `self.variables`.
    /// * `is_parsing` - `true` during parsing, `false` during unparsing.
    ///
    /// # Returns
    ///
    /// Cloned `DfdlValue` of the active variable instance.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`UndefinedVariable` or `SchemaDefinition`) if `slot` is out of bounds
    /// or variable validation fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable read semantics
    pub fn get_variable_validated_slot(
        &self,
        slot: VarSlot,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        // Convert compact u32 slot into usize index for O(1) table lookup.
        let var_idx = slot.0 as usize;
        if let Some(var) = self.variables.get(var_idx) {
            self.validate_var_at(var_idx, &var.name.local_name, is_parsing)
        } else {
            // Out-of-bounds slot returns UndefinedVariable schema definition error.
            let msg = format!("Undefined DFDL variable slot: {}", slot.0);
            Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable))
        }
    }

    /// Reads and validates a variable by reference string (`$pfx:local`, `pfx:local`, or `local`).
    ///
    /// Parses `name` via `qname_from_var_str` and delegates to `get_variable_validated_qname`.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable name string with optional leading `$` and optional prefix.
    /// * `is_parsing` - `true` during parsing, `false` during unparsing.
    ///
    /// # Returns
    ///
    /// Cloned `DfdlValue` of the active variable instance.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`UndefinedVariable` or `SchemaDefinition`) if the variable is
    /// undefined, direction-disallowed, `Undefined`, or `Evaluating`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable read semantics
    pub fn get_variable_validated(&self, name: &str, is_parsing: bool) -> DFDLResult<DfdlValue> {
        self.get_variable_validated_qname(&Self::qname_from_var_str(name), is_parsing)
    }
}

