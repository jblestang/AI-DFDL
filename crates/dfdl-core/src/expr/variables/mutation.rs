//! Variable assignment, external binding, and `dfdl:newVariableInstance` stack mutations.

extern crate alloc;
use alloc::format;
use core::cell::Cell;

use super::definitions::{DfdlVariable, VarSlot, VariableDirection, VariableState, VariableUndo};
use super::runtime::VariableMap;
use crate::error::{DFDLError, DFDLResult};
use dfdl_infoset::value::DfdlValue;
use dfdl_types::types::QName;

impl VariableMap {
    /// Transitions the variable named by `var_name` from `VariableState::Defined` to
    /// `VariableState::ReadDefault` with undo tracking.
    ///
    /// Used during schema default-value expression evaluation so a later runtime
    /// `dfdl:setVariable` emits a warning (or escalated error). No-op if the variable does
    /// not exist or is not in `VariableState::Defined`.
    ///
    /// # Arguments
    ///
    /// * `var_name` - Variable reference string (`$pfx:local`, `pfx:local`, or `local`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable read during default evaluation
    pub fn mark_default_read_if_defined(&mut self, var_name: &str) {
        let qname = Self::qname_from_var_str(var_name);
        let _ = self.mark_default_read_if_defined_qname(&qname);
    }

    /// Marks the variable matching `name` as `VariableState::ReadDefault` when currently
    /// `VariableState::Defined`, recording a `VariableUndo::StateChange` entry.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable being referenced during default initialization.
    ///
    /// # Returns
    ///
    /// `true` if a matching variable exists in this map (whether or not its state changed), or
    /// `false` if no matching variable was found.
    pub fn mark_default_read_if_defined_qname(&mut self, name: &QName) -> bool {
        if let Some(var_idx) = self.find_var_index_by_qname(name) {
            if let Some(var) = self.variables.get(var_idx) {
                if var.state.get() == VariableState::Defined {
                    // Record reversible state transition before mutating the variable and stack top.
                    self.undo_log.borrow_mut().push(VariableUndo::StateChange {
                        var_idx,
                        prev_state: VariableState::Defined,
                    });
                    var.state.set(VariableState::ReadDefault);
                    if let Some((_, top_state)) = var.instance_stack.last() {
                        top_state.set(VariableState::ReadDefault);
                    }
                }
            }
            true
        } else {
            false
        }
    }

    /// Sets the runtime value of an existing variable assuming parsing mode (`is_parsing = true`).
    ///
    /// Convenience wrapper around `VariableMap::set_variable_validated`.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable to assign.
    /// * `value` - Value to coerce and store.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (`SchemaDefinition`) if the variable is undefined, value coercion
    /// fails, or the variable is in an invalid lifecycle state (`Read`, `Evaluating`, `Set`, or
    /// `ReadDefault` with `escalate_warnings = true`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) — `dfdl:setVariable`
    pub fn set_variable(&mut self, name: &QName, value: DfdlValue) -> DFDLResult<()> {
        self.set_variable_validated(name, value, true)
    }

    /// Sets the runtime value of an existing variable with direction, type-coercion, and
    /// lifecycle-state validation.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable to assign.
    /// * `value` - Value to coerce to `var_type` and assign.
    /// * `is_parsing` - `true` during parse execution, `false` during unparse execution.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (`SchemaDefinition`) if the variable is undefined, `value` cannot be
    /// coerced, or the variable state forbids mutation. Writes to a variable whose direction
    /// excludes the current mode (`UnparseOnly` during parse, `ParseOnly` during unparse)
    /// succeed as no-ops.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — Direction validation for `dfdl:setVariable`
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) — `dfdl:setVariable` state rules
    pub fn set_variable_validated(
        &mut self,
        name: &QName,
        value: DfdlValue,
        is_parsing: bool,
    ) -> DFDLResult<()> {
        let clean = name.local_name.trim_start_matches('$');
        let local = clean.split(':').next_back().unwrap_or(clean);
        let Some(var_idx) = self.find_var_index_by_qname(name) else {
            let msg = format!(
                "Schema Definition Error: Cannot set undefined variable '${}'",
                local
            );
            return Err(DFDLError::sde(crate::SdeKind::UndefinedVariable, &msg));
        };
        self.set_variable_at_index(var_idx, local, value, is_parsing)
    }

    /// Sets the runtime value of a pre-resolved `VarSlot` in O(1) time with full direction,
    /// coercion, and lifecycle validation.
    ///
    /// # Arguments
    ///
    /// * `slot` - Pre-resolved `VarSlot` index into `self.variables`.
    /// * `value` - Value to coerce to the variable's declared simple type.
    /// * `is_parsing` - `true` during parse execution, `false` during unparse execution.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (`SchemaDefinition` with `DFDLErrorCode::UndefinedVariable`) if
    /// `slot` is out of bounds, or `SchemaDefinition` on coercion or state-transition errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) — `dfdl:setVariable`
    pub fn set_variable_validated_slot(
        &mut self,
        slot: VarSlot,
        value: DfdlValue,
        is_parsing: bool,
    ) -> DFDLResult<()> {
        let var_idx = slot.0 as usize;
        let Some(local) = self
            .variables
            .get(var_idx)
            .map(|v| v.name.local_name.clone())
        else {
            let msg = format!("Schema Definition Error: Invalid variable slot {}", slot.0);
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable));
        };
        self.set_variable_at_index(var_idx, &local, value, is_parsing)
    }

    /// Core indexed helper performing direction filtering, type coercion, undo logging, and
    /// lifecycle state transitions for `dfdl:setVariable`.
    ///
    /// # Arguments
    ///
    /// * `var_idx` - Zero-based index into `self.variables`.
    /// * `local` - Display local name used in diagnostic error/warning messages.
    /// * `value` - Raw value to coerce to `var.var_type`.
    /// * `is_parsing` - `true` when parsing, `false` when unparsing.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`SchemaDefinition`) on out-of-bounds index, type coercion failure, or
    /// forbidden variable states (`Read`, `Evaluating`, `Set`, or `ReadDefault` when
    /// `escalate_warnings` is `true`).
    fn set_variable_at_index(
        &mut self,
        var_idx: usize,
        local: &str,
        value: DfdlValue,
        is_parsing: bool,
    ) -> DFDLResult<()> {
        let Some(var) = self.variables.get_mut(var_idx) else {
            let msg = format!(
                "Schema Definition Error: Cannot set undefined variable '${}'",
                local
            );
            return Err(DFDLError::sde(crate::SdeKind::UndefinedVariable, &msg));
        };
        // Ignore writes targeting variables restricted to the opposite processing direction.
        if is_parsing && var.direction == VariableDirection::UnparseOnly {
            return Ok(());
        }
        if !is_parsing && var.direction == VariableDirection::ParseOnly {
            return Ok(());
        }
        // Coerce the incoming value to the declared DfdlSimpleType before mutating state.
        let value = var.var_type.coerce_value(&value).ok_or_else(|| {
            DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                &format!(
                    "Schema Definition Error: Cannot coerce value '{}' to type '{}' for variable '{}'",
                    value,
                    var.var_type.name(),
                    local
                ),
            )
        })?;

        let state = var.state.get();
        match state {
            VariableState::Read => {
                // DFDL forbids setting a variable after it has already been read in this scope.
                let msg = format!(
                    "Schema Definition Error: Cannot set variable '{}' after reading the default value (or after it has been read). State was: VariableRead",
                    local
                );
                return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
            }
            VariableState::Evaluating => {
                // Re-entering a variable while its own default expression evaluates is a cycle.
                let msg = format!(
                    "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                    local
                );
                return Err(DFDLError::sde(crate::SdeKind::CircularReference, &msg));
            }
            VariableState::ReadDefault => {
                // Setting after default-time read is a warning by default, or an error if escalated.
                if self.escalate_warnings {
                    let msg = format!(
                        "Schema Definition Warning Escalated Error: variableSet: Cannot set variable '{}' after reading the default value (or after it has been read). State was: VariableRead",
                        local
                    );
                    return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
                }
                // Record non-fatal warning (truncated on rollback if inside a speculative branch).
                self.warnings.push(format!(
                    "Runtime Schema Definition Warning: Cannot set variable '{}' after reading the default value. State was: VariableRead",
                    local
                ));
                // Push undo snapshot before overwriting current_value, state, and top stack frame.
                self.undo_log.borrow_mut().push(VariableUndo::SetValue {
                    var_idx,
                    prev_val: var.current_value.clone(),
                    prev_state: state,
                });
                var.current_value = Some(value.clone());
                var.state.set(VariableState::Set);
                if let Some((top_val, top_state)) = var.instance_stack.last_mut() {
                    *top_val = Some(value);
                    top_state.set(VariableState::Set);
                }
            }
            VariableState::Set => {
                // Single-assignment invariant: cannot set the same instance twice.
                let msg = format!(
                    "Schema Definition Error: Cannot set variable '{}' twice. State was: VariableSet",
                    local
                );
                return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
            }
            VariableState::Undefined | VariableState::Defined => {
                // Normal assignment path: record undo entry and transition to Set.
                self.undo_log.borrow_mut().push(VariableUndo::SetValue {
                    var_idx,
                    prev_val: var.current_value.clone(),
                    prev_state: state,
                });
                // Update both cached active fields and the top instance_stack frame atomically.
                var.current_value = Some(value.clone());
                var.state.set(VariableState::Set);
                if let Some((top_val, top_state)) = var.instance_stack.last_mut() {
                    *top_val = Some(value);
                    top_state.set(VariableState::Set);
                }
            }
        }
        Ok(())
    }

    /// Sets an external variable binding from the host/invocation environment.
    ///
    /// Per DFDL 1.0 §7.6/§7.7, an external binding overrides the schema `defaultValue` of a
    /// `dfdl:defineVariable` declared with `external="true"`. Because it acts as an initial
    /// default rather than a runtime `dfdl:setVariable`, the variable is placed in
    /// `VariableState::Defined` so later runtime `dfdl:setVariable` and `dfdl:newVariableInstance`
    /// scopes behave consistently. Supports Clark notation (`{ns}local`), prefixed (`pfx:local`),
    /// and local names.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable identifier in local, `pfx:local`, or `{ns}local` Clark notation.
    /// * `value` - Lexical string value supplied externally, coerced to `var.var_type`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`SchemaDefinition`) if the variable is undefined, has
    /// `external = false`, or `value` fails coercion to the variable's declared type.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — External variable bindings
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable initial state
    pub fn set_external_variable(&mut self, name: &str, value: &str) -> DFDLResult<()> {
        // Parse Clark `{ns}local`, prefixed, or unprefixed variable name.
        let clean = name.trim_start_matches('$').trim();
        let qref = dfdl_types::types::QNameRef::parse(clean);
        let (clark_ns, prefix, local) = (qref.namespace, qref.prefix, qref.local);
        // Match Clark `{ns}local`, prefixed (exact prefix first, then unambiguous unprefixed fallback
        // for schemas storing `namespace: Some(uri), prefix: None`), or unprefixed variable name.
        fn var_local(v: &DfdlVariable) -> &str {
            v.name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&v.name.local_name)
        }
        let var_matches_local = |v: &DfdlVariable| {
            let vl = var_local(v);
            vl == local || v.name.local_name == clean || v.name.local_name == name
        };
        let target_opt = if let Some(ns_uri) = clark_ns {
            // Clark `{ns}local` requires exact namespace URI equality (empty `{}` => None).
            let expected_ns = (!ns_uri.is_empty()).then_some(ns_uri);
            self.variables
                .iter()
                .position(|v| var_local(v) == local && v.name.namespace.as_deref() == expected_ns)
        } else if let Some(p) = prefix {
            // Pass 1: exact prefix match (`AUD-M06`).
            self.variables
                .iter()
                .position(|v| var_matches_local(v) && v.name.prefix.as_deref() == Some(p))
                .or_else(|| {
                    // Pass 2: strictly unambiguous fallback when the schema omitted the prefix.
                    let mut matches = self
                        .variables
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| var_matches_local(v) && v.name.prefix.is_none());
                    let first = matches.next().map(|(i, _)| i);
                    if matches.next().is_none() {
                        first
                    } else {
                        None
                    }
                })
        } else {
            // Unqualified name prefers unnamespaced exact match (`AUD-M06`), with unambiguous
            // backward-compatible fallback for single-namespace schemas.
            self.variables
                .iter()
                .position(|v| var_matches_local(v) && v.name.namespace.is_none())
                .or_else(|| {
                    let mut matches = self
                        .variables
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| var_matches_local(v));
                    let first = matches.next().map(|(i, _)| i);
                    if matches.next().is_none() {
                        first
                    } else {
                        None
                    }
                })
        };
        let Some(target_idx) = target_opt else {
            let msg = format!(
                "Schema Definition Error: External variable '{}' is not defined in schema",
                name
            );
            return Err(DFDLError::sde(crate::SdeKind::UndefinedVariable, &msg));
        };
        let Some(var) = self.variables.get_mut(target_idx) else {
            return Err(DFDLError::internal_invariant_static(
                "External variable index out of bounds",
            ));
        };
        // Reject external overrides on schema variables where external="false".
        if !var.external {
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                &format!(
                    "Schema Definition Error: External variable '{}' is not external (external='false')",
                    name
                ),
            ));
        }
        // Coerce string input to the declared simple type (e.g., Int, Boolean, String).
        let string_val = DfdlValue::String(alloc::string::ToString::to_string(value));
        let coerced = var.var_type.coerce_value(&string_val).ok_or_else(|| {
            DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                &format!(
                    "Schema Definition Error: Cannot coerce external variable '{}' value '{}' to type '{}'",
                    name,
                    value,
                    var.var_type.name()
                ),
            )
        })?;
        // Override schema default_value and reset the root stack frame to Defined.
        var.default_value = Some(coerced.clone());
        var.current_value = Some(coerced.clone());
        var.state.set(VariableState::Defined);
        var.instance_stack = alloc::vec![(Some(coerced), Cell::new(VariableState::Defined))];
        // Invalidate any dependent variable's cached default so lazy evaluation recomputes it (`AUD-H07`).
        for dep in &mut self.variables {
            if dep.default_depends_on_external
                && dep.default_expr.is_some()
                && matches!(
                    dep.state.get(),
                    VariableState::Defined | VariableState::ReadDefault
                )
            {
                dep.default_value = None;
                dep.current_value = None;
                dep.state.set(VariableState::Undefined);
                dep.instance_stack = alloc::vec![(None, Cell::new(VariableState::Undefined))];
                dep.lazy_values.get_mut().take();
            }
        }
        Ok(())
    }

    /// Pushes a new scoped variable instance onto `instance_stack` for `dfdl:newVariableInstance`.
    ///
    /// When `value` is `Some`, it is coerced to the variable's declared simple type and the new
    /// instance starts in `VariableState::Defined`. When `value` is `None`, the new instance
    /// inherits the variable's `default_value` (including any external variable override) in
    /// `Defined`, or begins in `VariableState::Undefined` if no default exists.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the declared variable to instantiate.
    /// * `value` - Optional `defaultValue` evaluated for this `dfdl:newVariableInstance` scope.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`SchemaDefinition`) if the variable is not defined or `value` fails
    /// type coercion.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) — `dfdl:newVariableInstance`
    pub fn new_variable_instance(
        &mut self,
        name: &QName,
        value: Option<DfdlValue>,
    ) -> DFDLResult<()> {
        let Some(var_idx) = self.find_var_index_by_qname(name) else {
            let msg = format!(
                "Schema Definition Error: Variable '{}' in dfdl:newVariableInstance is not defined",
                name.local_name
            );
            return Err(DFDLError::sde(crate::SdeKind::UndefinedVariable, &msg));
        };
        self.new_variable_instance_at(var_idx, &name.local_name, value)
    }

    /// Pushes a new scoped variable instance for a pre-resolved `VarSlot` in O(1) time.
    ///
    /// # Arguments
    ///
    /// * `slot` - Pre-resolved `VarSlot` index into `self.variables`.
    /// * `default_value` - Optional `defaultValue` for the new instance scope.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`SchemaDefinition` with `DFDLErrorCode::UndefinedVariable`) if `slot`
    /// is out of bounds, or `SchemaDefinition` if `default_value` fails coercion.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) — `dfdl:newVariableInstance`
    pub fn new_variable_instance_slot(
        &mut self,
        slot: VarSlot,
        default_value: Option<DfdlValue>,
    ) -> DFDLResult<()> {
        let var_idx = slot.0 as usize;
        let Some(local) = self
            .variables
            .get(var_idx)
            .map(|v| v.name.local_name.clone())
        else {
            let msg = format!(
                "Schema Definition Error: Invalid variable slot {} in dfdl:newVariableInstance",
                slot.0
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable));
        };
        self.new_variable_instance_at(var_idx, &local, default_value)
    }

    /// Core indexed implementation of `dfdl:newVariableInstance` push with type coercion and
    /// backtracking undo logging.
    ///
    /// # Arguments
    ///
    /// * `var_idx` - Zero-based index into `self.variables`.
    /// * `local` - Display local name for diagnostics.
    /// * `value` - Optional instance-level default value to coerce and push.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` (`SchemaDefinition`) if `value` cannot be coerced to `var.var_type`.
    fn new_variable_instance_at(
        &mut self,
        var_idx: usize,
        local: &str,
        value: Option<DfdlValue>,
    ) -> DFDLResult<()> {
        let Some(var) = self.variables.get_mut(var_idx) else {
            return Ok(());
        };
        // Coerce explicit instance defaultValue before recording undo or mutating stack.
        let coerced_value = match value {
            Some(v) => Some(var.var_type.coerce_value(&v).ok_or_else(|| {
                DFDLError::sde(crate::SdeKind::ExpressionSyntax,
                    &format!(
                        "Schema Definition Error: Cannot coerce value '{}' to type '{}' for variable '{}'",
                        v,
                        var.var_type.name(),
                        local
                    ),
                )
            })?),
            None => None,
        };
        // Snapshot current active state for rollback before pushing the new instance frame.
        let prev_curr = var.current_value.clone();
        let prev_state = var.state.get();
        self.undo_log.borrow_mut().push(VariableUndo::PushInstance {
            var_idx,
            prev_curr,
            prev_state,
        });
        // Inherit schema/external default_value when no instance-specific default was given.
        let (effective, st) = if let Some(v) = coerced_value {
            // Explicit instance defaultValue initializes the new frame as Defined.
            (Some(v), VariableState::Defined)
        } else if let Some(ref d) = var.default_value {
            // Inherit parent definition's defaultValue (including any external override).
            (Some(d.clone()), VariableState::Defined)
        } else {
            // Neither instance nor definition provided a default; frame begins Undefined.
            (None, VariableState::Undefined)
        };
        // Synchronize cached active fields and push the new frame onto instance_stack.
        var.current_value = effective.clone();
        var.state.set(st);
        var.instance_stack.push((effective, Cell::new(st)));
        Ok(())
    }

    /// Pops the innermost scoped instance frame for `name` upon exiting a `dfdl:newVariableInstance`
    /// component scope, restoring the enclosing instance's value and lifecycle state.
    ///
    /// Silently no-ops if `name` is not defined or only the root frame remains.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable whose active scope is exiting.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) — `dfdl:newVariableInstance` scope exit
    pub fn pop_variable_instance(&mut self, name: &QName) {
        if let Some(var_idx) = self.find_var_index_by_qname(name) {
            self.pop_variable_instance_at(var_idx);
        }
    }

    /// Pops the innermost scoped instance frame for a pre-resolved `VarSlot` in O(1) time.
    ///
    /// # Arguments
    ///
    /// * `slot` - Pre-resolved `VarSlot` index into `self.variables`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) — `dfdl:newVariableInstance` scope exit
    pub fn pop_variable_instance_slot(&mut self, slot: VarSlot) {
        self.pop_variable_instance_at(slot.0 as usize);
    }

    /// Core indexed implementation of `dfdl:newVariableInstance` pop, preserving the root
    /// definition frame (`instance_stack.len() > 1`) and logging `VariableUndo::PopInstance`.
    ///
    /// # Arguments
    ///
    /// * `var_idx` - Zero-based index into `self.variables`.
    fn pop_variable_instance_at(&mut self, var_idx: usize) {
        if let Some(var) = self.variables.get_mut(var_idx) {
            // Never pop the root definition frame at index 0.
            if var.instance_stack.len() > 1 {
                if let Some((popped_val, popped_state_cell)) = var.instance_stack.pop() {
                    let popped_frame_idx = var.instance_stack.len();
                    let popped_lazy_val = var
                        .lazy_values
                        .borrow_mut()
                        .as_mut()
                        .and_then(|map| map.remove(&popped_frame_idx));
                    // Snapshot pre-pop mirrors and popped frame so backtracking can re-push it.
                    let prev_curr = var.current_value.clone();
                    let prev_state = var.state.get();
                    self.undo_log.borrow_mut().push(VariableUndo::PopInstance {
                        var_idx,
                        popped_val,
                        popped_lazy_val,
                        popped_state: popped_state_cell.get(),
                        prev_curr,
                        prev_state,
                    });
                }
            }
            // Synchronize cached current_value and state with the newly exposed top frame.
            if let Some((top_val, top_state)) = var.instance_stack.last() {
                var.current_value = top_val.clone();
                var.state.set(top_state.get());
            }
        }
    }

}
