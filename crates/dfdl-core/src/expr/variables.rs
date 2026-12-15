//! DFDL Variable Map and Variable Bindings (§7).
//!
//! Stores variable declarations (`dfdl:defineVariable`) and active runtime values
//! modified by `dfdl:setVariable`. Panic-free `#![no_std]` + `alloc`.
//!
//! Normative reference: [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090), [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217), [DFDL 1.0 Appendix B](https://daffodil.apache.org/docs/dfdl/#_Toc62570247).

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::types::QName;

/// Pre-resolved O(1) index into [`VariableMap::variables`] produced by Semantic IR lowering.
///
/// Eliminates runtime `QName` normalization and linear symbol-table scans when executing
/// `dfdl:setVariable`, `dfdl:newVariableInstance`, and direct variable property expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarSlot(pub u32);

/// DFDL Variable Direction (§7.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VariableDirection {
    /// Available during both parsing and unparsing (default).
    #[default]
    Both,
    /// Available only during parsing.
    ParseOnly,
    /// Available only during unparsing.
    UnparseOnly,
}

/// DFDL Variable Lifecycle State (§7.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VariableState {
    /// Variable has been defined without a default value and has not been set yet.
    #[default]
    Undefined,
    /// Variable has been defined with a default value, but neither read nor set yet.
    Defined,
    /// Variable default value expression is currently being evaluated (cycle detection).
    Evaluating,
    /// Variable has been read only during default value initialization.
    ReadDefault,
    /// Variable has been read (its value or default value was evaluated).
    Read,
    /// Variable has been explicitly set via `dfdl:setVariable` or an external variable binding.
    Set,
}

/// DFDL variable definition item stored in variable map.
#[derive(Debug, Clone, PartialEq)]
pub struct DfdlVariable {
    /// Qualified name of the variable.
    pub name: QName,
    /// Data type of the variable.
    pub var_type: DfdlSimpleType,
    /// Optional default value assigned at schema declaration time.
    pub default_value: Option<DfdlValue>,
    /// Active runtime value set via `dfdl:setVariable` or initialization.
    pub current_value: Option<DfdlValue>,
    /// Variable direction (Both, ParseOnly, UnparseOnly).
    pub direction: VariableDirection,
    /// Lifecycle state of the variable instance.
    pub state: Cell<VariableState>,
    /// Scoped instance stack for `dfdl:newVariableInstance` (§7.7).
    pub instance_stack: Vec<(Option<DfdlValue>, Cell<VariableState>)>,
    /// Fallback primitive type default value for uninitialized layer/runtime variables.
    pub primitive_default: Option<DfdlValue>,
    /// Whether this variable may be bound externally from invocation parameters (§7.6).
    pub external: bool,
}

/// Undo record for reversible variable mutations during backtracking.
#[derive(Debug, Clone, PartialEq)]
pub enum VariableUndo {
    /// Variable value and state modification.
    SetValue {
        /// Index of the mutated variable in `variables`.
        var_idx: usize,
        /// Prior active value.
        prev_val: Option<DfdlValue>,
        /// Prior lifecycle state.
        prev_state: VariableState,
    },
    /// A new variable instance was pushed.
    PushInstance {
        /// Index of the mutated variable.
        var_idx: usize,
        /// Prior active value.
        prev_curr: Option<DfdlValue>,
        /// Prior lifecycle state.
        prev_state: VariableState,
    },
    /// A variable instance was popped.
    PopInstance {
        /// Index of the mutated variable.
        var_idx: usize,
        /// Instance value that was popped off the stack.
        popped_val: Option<DfdlValue>,
        /// State of the popped instance.
        popped_state: VariableState,
        /// Prior active value before pop.
        prev_curr: Option<DfdlValue>,
        /// Prior lifecycle state before pop.
        prev_state: VariableState,
    },
    /// Read state transition.
    StateChange {
        /// Index of the mutated variable.
        var_idx: usize,
        /// Prior lifecycle state.
        prev_state: VariableState,
    },
}

/// Allocation-free checkpoint marker of [`VariableMap`] mutation and warning state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VariableCheckpoint {
    /// Undo-log length at checkpoint time.
    pub(crate) undo_len: usize,
    /// Warning list length at checkpoint time.
    pub(crate) warnings_len: usize,
}

/// Runtime storage manager for DFDL variables (§7).
#[derive(Debug, Clone, PartialEq)]
pub struct VariableMap {
    /// Table of defined variables.
    pub variables: Vec<DfdlVariable>,
    /// Whether to escalate schema definition warnings to errors (daf:escalateWarningsToErrors).
    pub escalate_warnings: bool,
    /// Dynamic undo log tracking reversible mutations for backtracking without heap cloning.
    pub undo_log: core::cell::RefCell<Vec<VariableUndo>>,
    /// Runtime warnings emitted while updating variables (e.g. `VariableRead` state).
    pub warnings: Vec<String>,
}

impl Default for VariableMap {
    fn default() -> Self {
        Self::new()
    }
}

impl VariableMap {
    /// Constructs a new [`VariableMap`] pre-populated with standard DFDL predefined variables (§7.4).
    #[must_use]
    pub fn new() -> Self {
        let mut map = Self {
            variables: Vec::new(),
            escalate_warnings: false,
            undo_log: core::cell::RefCell::new(Vec::new()),
            warnings: Vec::new(),
        };
        map.define_variable(
            QName::with_namespace("http://www.ogf.org/dfdl/dfdl-1.0/", "encoding", Some("dfdl")),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("UTF-8"))),
        );
        map.define_variable(
            QName::with_namespace("http://www.ogf.org/dfdl/dfdl-1.0/", "byteOrder", Some("dfdl")),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("bigEndian"))),
        );
        map.define_variable(
            QName::with_namespace("http://www.ogf.org/dfdl/dfdl-1.0/", "binaryFloatRep", Some("dfdl")),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("ieee"))),
        );
        map.define_variable(
            QName::with_namespace("http://www.ogf.org/dfdl/dfdl-1.0/", "outputNewLine", Some("dfdl")),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("%LF;"))),
        );
        map
    }

    /// Creates a pristine, isolated copy of this variable map with runtime `Read` / `Set` states
    /// reset to `Defined` (or `Undefined` when no default exists), while preserving compile-time
    /// `VariableState::ReadDefault` markers from default-value expression evaluation.
    #[must_use]
    pub fn fresh_copy(&self) -> Self {
        let mut vars = Vec::with_capacity(self.variables.len());
        for v in &self.variables {
            let (init_val, init_state) = if let Some(ref d) = v.default_value {
                let state = if v.state.get() == VariableState::ReadDefault {
                    VariableState::ReadDefault
                } else {
                    VariableState::Defined
                };
                (Some(d.clone()), state)
            } else {
                (None, VariableState::Undefined)
            };
            vars.push(DfdlVariable {
                name: v.name.clone(),
                var_type: v.var_type,
                default_value: v.default_value.clone(),
                current_value: init_val.clone(),
                direction: v.direction,
                state: Cell::new(init_state),
                instance_stack: alloc::vec![(init_val, Cell::new(init_state))],
                primitive_default: v.primitive_default.clone(),
                external: v.external,
            });
        }
        Self {
            variables: vars,
            escalate_warnings: self.escalate_warnings,
            undo_log: core::cell::RefCell::new(Vec::new()),
            warnings: Vec::new(),
        }
    }

    /// Returns a lightweight checkpoint representing the current mutation and warning state.
    ///
    /// This is an allocation-free O(1) operation returning the current undo log and warning lengths.
    #[inline]
    #[must_use]
    pub fn checkpoint(&self) -> VariableCheckpoint {
        VariableCheckpoint {
            undo_len: self.undo_log.borrow().len(),
            warnings_len: self.warnings.len(),
        }
    }

    /// Reverts all variable mutations and speculative warnings back to the checkpoint position.
    ///
    /// If no variables were mutated since `cp`, reverting the undo log is an instant O(1) NO-OP.
    pub fn rollback(&mut self, cp: VariableCheckpoint) {
        self.warnings.truncate(cp.warnings_len);
        let mut log = self.undo_log.borrow_mut();
        while log.len() > cp.undo_len {
            if let Some(undo) = log.pop() {
                match undo {
                    VariableUndo::SetValue { var_idx, prev_val, prev_state } => {
                        if let Some(var) = self.variables.get_mut(var_idx) {
                            var.current_value = prev_val.clone();
                            var.state.set(prev_state);
                            if let Some((top_val, top_state)) = var.instance_stack.last_mut() {
                                *top_val = prev_val;
                                top_state.set(prev_state);
                            }
                        }
                    }
                    VariableUndo::PushInstance { var_idx, prev_curr, prev_state } => {
                        if let Some(var) = self.variables.get_mut(var_idx) {
                            var.instance_stack.pop();
                            var.current_value = prev_curr;
                            var.state.set(prev_state);
                        }
                    }
                    VariableUndo::PopInstance { var_idx, popped_val, popped_state, prev_curr, prev_state } => {
                        if let Some(var) = self.variables.get_mut(var_idx) {
                            var.instance_stack.push((popped_val, Cell::new(popped_state)));
                            var.current_value = prev_curr;
                            var.state.set(prev_state);
                        }
                    }
                    VariableUndo::StateChange { var_idx, prev_state } => {
                        if let Some(var) = self.variables.get(var_idx) {
                            var.state.set(prev_state);
                            if let Some((_, top_state)) = var.instance_stack.last() {
                                top_state.set(prev_state);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Discards accumulated rollback history once no outer speculative checkpoints remain active.
    #[inline]
    pub fn clear_undo_log(&mut self) {
        self.undo_log.borrow_mut().clear();
    }

    /// Clones variable bindings and warnings without copying dead backtracking history.
    #[must_use]
    pub fn clone_without_undo_log(&self) -> Self {
        Self {
            variables: self.variables.clone(),
            escalate_warnings: self.escalate_warnings,
            undo_log: core::cell::RefCell::new(Vec::new()),
            warnings: self.warnings.clone(),
        }
    }

    /// Defines a new variable or updates an existing definition in the map.
    pub fn define_variable(
        &mut self,
        name: QName,
        var_type: DfdlSimpleType,
        default_value: Option<DfdlValue>,
    ) {
        self.define_variable_with_direction(name, var_type, default_value, VariableDirection::Both);
    }

    /// Defines a new variable with explicit direction property.
    pub fn define_variable_with_direction(
        &mut self,
        name: QName,
        var_type: DfdlSimpleType,
        default_value: Option<DfdlValue>,
        direction: VariableDirection,
    ) {
        self.define_variable_full(name, var_type, default_value, direction, true);
    }

    /// Defines a new variable with explicit direction and external binding permission (§7.6).
    pub fn define_variable_full(
        &mut self,
        name: QName,
        var_type: DfdlSimpleType,
        default_value: Option<DfdlValue>,
        direction: VariableDirection,
        external: bool,
    ) {
        let (current_value, init_state) = if let Some(ref val) = default_value {
            (Some(val.clone()), VariableState::Defined)
        } else {
            (None, VariableState::Undefined)
        };
        let prim_default = if default_value.is_none() {
            Some(var_type.default_primitive_value())
        } else {
            None
        };
        if let Some(existing) = self
            .variables
            .iter_mut()
            .find(|v| v.name.namespace == name.namespace && v.name.local_name == name.local_name)
        {
            existing.var_type = var_type;
            existing.default_value = default_value;
            existing.current_value = current_value.clone();
            existing.direction = direction;
            existing.state.set(init_state);
            existing.instance_stack = alloc::vec![(current_value, Cell::new(init_state))];
            existing.primitive_default = prim_default;
            existing.external = external;
        } else {
            self.variables.push(DfdlVariable {
                name,
                var_type,
                default_value,
                current_value: current_value.clone(),
                direction,
                state: Cell::new(init_state),
                instance_stack: alloc::vec![(current_value, Cell::new(init_state))],
                primitive_default: prim_default,
                external,
            });
        }
    }

    pub(crate) fn find_var_index_by_qname(&self, name: &QName) -> Option<usize> {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        let clean = name.local_name.trim_start_matches('$');
        let (raw_prefix, local) = if let Some(idx) = clean.find(':') {
            (clean.get(..idx), clean.get(idx.saturating_add(1)..).unwrap_or(clean))
        } else {
            (None, clean)
        };
        if name.namespace.is_some() {
            return self.variables.iter().position(|v| {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v.name.namespace == name.namespace && v_local == local
            });
        }
        if let Some(pfx) = name.prefix.as_deref().or(raw_prefix) {
            if pfx == "dfdl" {
                return self.variables.iter().position(|v| {
                    let is_dfdl_ns = v.name.namespace.as_deref() == Some(DFDL_NS);
                    let v_local = v
                        .name
                        .local_name
                        .split(':')
                        .next_back()
                        .unwrap_or(&v.name.local_name);
                    is_dfdl_ns && v_local == local
                });
            }
            return self.variables.iter().position(|v| {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v.name.prefix.as_deref() == Some(pfx) && v_local == local
            });
        }
        self.variables.iter().position(|v| {
            v.name.namespace.is_none() && {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == local || v.name.local_name == clean || v.name.local_name == name.local_name
            }
        })
    }

    /// Parses a variable reference string (`$pfx:local`, `pfx:local`, or `local`) into a [`QName`],
    /// preserving the predefined `dfdl:` namespace so `find_var_index_by_qname` matches accurately.
    fn qname_from_var_str(name: &str) -> QName {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        let qref = crate::types::QNameRef::parse(name.trim_start_matches('$'));
        match qref.prefix {
            Some("dfdl") => QName::with_namespace(DFDL_NS, qref.local, Some("dfdl")),
            Some(pfx) => QName::new(qref.local, Some(String::from(pfx)), None),
            None => QName::local(qref.local),
        }
    }

    /// Marks a variable currently in `Defined` state as `ReadDefault` with undo tracking.
    pub fn mark_default_read_if_defined(&mut self, var_name: &str) {
        let qname = Self::qname_from_var_str(var_name);
        let _ = self.mark_default_read_if_defined_qname(&qname);
    }

    /// Marks the variable matching `name` as `ReadDefault` when currently `Defined`, returning
    /// `true` if a matching variable exists in this map.
    pub(crate) fn mark_default_read_if_defined_qname(&mut self, name: &QName) -> bool {
        if let Some(var_idx) = self.find_var_index_by_qname(name) {
            if let Some(var) = self.variables.get(var_idx) {
                if var.state.get() == VariableState::Defined {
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

    /// Sets the runtime value of an existing variable (§7.7).
    pub fn set_variable(&mut self, name: &QName, value: DfdlValue) -> DFDLResult<()> {
        self.set_variable_validated(name, value, true)
    }

    /// Sets the runtime value of an existing variable with direction validation (§7.7).
    pub fn set_variable_validated(
        &mut self,
        name: &QName,
        value: DfdlValue,
        is_parsing: bool,
    ) -> DFDLResult<()> {
        let clean = name.local_name.trim_start_matches('$');
        let local = clean.split(':').next_back().unwrap_or(clean);
        let Some(var_idx) = self.find_var_index_by_qname(name) else {
            let msg = format!("Schema Definition Error: Cannot set undefined variable '${}'", local);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        };
        self.set_variable_at_index(var_idx, local, value, is_parsing)
    }

    /// Sets the runtime value of a pre-resolved [`VarSlot`] in O(1) time (§7.7).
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
            let msg = format!(
                "Schema Definition Error: Invalid variable slot {}",
                slot.0
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable));
        };
        self.set_variable_at_index(var_idx, &local, value, is_parsing)
    }

    fn set_variable_at_index(
        &mut self,
        var_idx: usize,
        local: &str,
        value: DfdlValue,
        is_parsing: bool,
    ) -> DFDLResult<()> {
        let Some(var) = self.variables.get_mut(var_idx) else {
            let msg = format!("Schema Definition Error: Cannot set undefined variable '${}'", local);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        };
        if is_parsing && var.direction == VariableDirection::UnparseOnly {
            return Ok(());
        }
        if !is_parsing && var.direction == VariableDirection::ParseOnly {
            return Ok(());
        }
        let value = var.var_type.coerce_value(&value).ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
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
                let msg = format!(
                    "Schema Definition Error: Cannot set variable '{}' after reading the default value (or after it has been read). State was: VariableRead",
                    local
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            VariableState::Evaluating => {
                let msg = format!(
                    "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                    local
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            VariableState::ReadDefault => {
                if self.escalate_warnings {
                    let msg = format!(
                        "Schema Definition Warning Escalated Error: variableSet: Cannot set variable '{}' after reading the default value (or after it has been read). State was: VariableRead",
                        local
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                self.warnings.push(format!(
                    "Runtime Schema Definition Warning: Cannot set variable '{}' after reading the default value. State was: VariableRead",
                    local
                ));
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
                let msg = format!(
                    "Schema Definition Error: Cannot set variable '{}' twice. State was: VariableSet",
                    local
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            VariableState::Undefined | VariableState::Defined => {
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
        }
        Ok(())
    }

    /// Sets an external variable value on the variable map (§7.7).
    ///
    /// Per DFDL v1.0 §7.7, an external variable binding overrides the `defaultValue`
    /// of the variable defined by `dfdl:defineVariable`. It provides an initial value
    /// from the external invocation environment rather than executing a runtime `dfdl:setVariable`.
    /// Consequently, the variable transitions to or remains in the [`VariableState::Defined`] state,
    /// enabling subsequent runtime setting via `dfdl:setVariable` or scoped inheritance by
    /// `dfdl:newVariableInstance` without triggering spurious "cannot set variable twice" errors.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified or local name of the external variable to bind.
    /// * `value` - String representation of the value supplied by the invocation environment.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if the variable name is invalid or cannot be processed.
    pub fn set_external_variable(&mut self, name: &str, value: &str) -> DFDLResult<()> {
        let clean = name.trim_start_matches('$').trim();
        let qref = crate::types::QNameRef::parse(clean);
        let (clark_ns, prefix, local) = (qref.namespace, qref.prefix, qref.local);
        if let Some(var) = self.variables.iter_mut().find(|v| {
            let v_local = v
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&v.name.local_name);
            let local_match =
                v_local == local || v.name.local_name == clean || v.name.local_name == name;
            if let Some(ns_uri) = clark_ns {
                let expected_ns = (!ns_uri.is_empty()).then_some(ns_uri);
                v_local == local && v.name.namespace.as_deref() == expected_ns
            } else if let Some(p) = prefix {
                local_match && (v.name.prefix.as_deref() == Some(p) || v.name.prefix.is_none())
            } else {
                local_match
            }
        }) {
            if !var.external {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &format!(
                        "Schema Definition Error: External variable '{}' is not external (external='false')",
                        name
                    ),
                ));
            }
            let string_val = DfdlValue::String(alloc::string::ToString::to_string(value));
            let coerced = var.var_type.coerce_value(&string_val).ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &format!(
                        "Schema Definition Error: Cannot coerce external variable '{}' value '{}' to type '{}'",
                        name,
                        value,
                        var.var_type.name()
                    ),
                )
            })?;
            var.default_value = Some(coerced.clone());
            var.current_value = Some(coerced.clone());
            var.state.set(VariableState::Defined);
            var.instance_stack = alloc::vec![(Some(coerced), Cell::new(VariableState::Defined))];
            Ok(())
        } else {
            let msg = format!(
                "Schema Definition Error: External variable '{}' is not defined in schema",
                name
            );
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }

    /// Pushes a new variable instance for `dfdl:newVariableInstance` (§7.7, §7.8).
    ///
    /// When `value` is provided (evaluating the `defaultValue` attribute of `dfdl:newVariableInstance`),
    /// the value is coerced to the declared variable type and the instance begins in the
    /// [`VariableState::Defined`] state so that subsequent `dfdl:setVariable` calls inside the scope
    /// are permitted. When `value` is omitted, the instance inherits the default value from
    /// the original `dfdl:defineVariable` definition (including any external variable override).
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable to instantiate.
    /// * `value` - Optional initial default value evaluated from the instance declaration.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if the instance stack cannot be updated.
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
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        };
        self.new_variable_instance_at(var_idx, &name.local_name, value)
    }

    /// Pushes a new scoped variable instance for a pre-resolved [`VarSlot`] in O(1) time (§7.7).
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
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable));
        };
        self.new_variable_instance_at(var_idx, &local, default_value)
    }

    fn new_variable_instance_at(
        &mut self,
        var_idx: usize,
        local: &str,
        value: Option<DfdlValue>,
    ) -> DFDLResult<()> {
        let Some(var) = self.variables.get_mut(var_idx) else {
            return Ok(());
        };
        let coerced_value = match value {
            Some(v) => Some(var.var_type.coerce_value(&v).ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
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
        let prev_curr = var.current_value.clone();
        let prev_state = var.state.get();
        self.undo_log.borrow_mut().push(VariableUndo::PushInstance {
            var_idx,
            prev_curr,
            prev_state,
        });
        let (effective, st) = if let Some(v) = coerced_value {
            (Some(v), VariableState::Defined)
        } else if let Some(ref d) = var.default_value {
            (Some(d.clone()), VariableState::Defined)
        } else {
            (None, VariableState::Undefined)
        };
        var.current_value = effective.clone();
        var.state.set(st);
        var.instance_stack.push((effective, Cell::new(st)));
        Ok(())
    }

    /// Pops the active variable instance for `dfdl:newVariableInstance` (§7.7).
    pub fn pop_variable_instance(&mut self, name: &QName) {
        if let Some(var_idx) = self.find_var_index_by_qname(name) {
            self.pop_variable_instance_at(var_idx);
        }
    }

    /// Pops the active variable instance for a pre-resolved [`VarSlot`] in O(1) time (§7.7).
    pub fn pop_variable_instance_slot(&mut self, slot: VarSlot) {
        self.pop_variable_instance_at(slot.0 as usize);
    }

    fn pop_variable_instance_at(&mut self, var_idx: usize) {
        if let Some(var) = self.variables.get_mut(var_idx) {
            if var.instance_stack.len() > 1 {
                if let Some((popped_val, popped_state_cell)) = var.instance_stack.pop() {
                    let prev_curr = var.current_value.clone();
                    let prev_state = var.state.get();
                    self.undo_log.borrow_mut().push(VariableUndo::PopInstance {
                        var_idx,
                        popped_val,
                        popped_state: popped_state_cell.get(),
                        prev_curr,
                        prev_state,
                    });
                }
            }
            if let Some((top_val, top_state)) = var.instance_stack.last() {
                var.current_value = top_val.clone();
                var.state.set(top_state.get());
            }
        }
    }

    /// Resolves `name` to an O(1) [`VarSlot`] index in this variable table.
    #[inline]
    #[must_use]
    pub fn resolve_slot(&self, name: &QName) -> Option<VarSlot> {
        self.find_var_index_by_qname(name)
            .and_then(|idx| u32::try_from(idx).ok())
            .map(VarSlot)
    }

    /// Returns the variable metadata entry at `slot`, if in bounds.
    #[inline]
    #[must_use]
    pub fn get_var_by_slot(&self, slot: VarSlot) -> Option<&DfdlVariable> {
        self.variables.get(slot.0 as usize)
    }

    /// Look up current or default value of a variable by QName (matching namespace when present).
    #[must_use]
    pub fn get_variable_qname(&self, name: &QName) -> Option<&DfdlValue> {
        let var_idx = self.find_var_index_by_qname(name)?;
        self.variables.get(var_idx).and_then(|v| {
            v.current_value
                .as_ref()
                .or(v.default_value.as_ref())
                .or(v.primitive_default.as_ref())
        })
    }

    /// Look up current or default value of a variable by local or qualified name string.
    #[must_use]
    pub fn get_variable(&self, name: &str) -> Option<&DfdlValue> {
        let qname = Self::qname_from_var_str(name);
        if let Some(val) = self.get_variable_qname(&qname) {
            return Some(val);
        }
        let clean = name.trim_start_matches('$');
        if clean.contains(':') {
            return None;
        }
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        self.variables
            .iter()
            .find(|v| {
                if v.name.namespace.as_deref() == Some(DFDL_NS) {
                    return false;
                }
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == clean
            })
            .and_then(|v| {
                v.current_value
                    .as_ref()
                    .or(v.default_value.as_ref())
                    .or(v.primitive_default.as_ref())
            })
    }

    fn validate_var_at(
        &self,
        var_idx: usize,
        local: &str,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        let var = self.variables.get(var_idx).ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &format!("Undefined DFDL variable: '${}'", local),
            )
            .with_code(crate::error::DFDLErrorCode::UndefinedVariable)
        })?;
        if is_parsing && var.direction == VariableDirection::UnparseOnly {
            let msg = format!(
                "Attempting to read variable '${}' marked as unparseOnly during parsing",
                local
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if !is_parsing && var.direction == VariableDirection::ParseOnly {
            let msg = format!(
                "Attempting to read variable '${}' marked as parseOnly during unparsing",
                local
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        let state = var.state.get();
        match state {
            VariableState::Undefined => {
                let msg = format!(
                    "Runtime Schema Definition Error: Variable map (runtime): variable {} (${}) has no value. It was not set, and has no default value.",
                    local, local
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                    .into_suspension_retryable())
            }
            VariableState::Evaluating => {
                let msg = format!(
                    "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                    local
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
            }
            VariableState::Defined | VariableState::ReadDefault | VariableState::Set => {
                if let Some(val) = var.current_value.as_ref().or(var.default_value.as_ref()) {
                    self.undo_log.borrow_mut().push(VariableUndo::StateChange {
                        var_idx,
                        prev_state: state,
                    });
                    var.state.set(VariableState::Read);
                    if let Some((_, top_state)) = var.instance_stack.last() {
                        top_state.set(VariableState::Read);
                    }
                    return Ok(val.clone());
                }
                let msg = format!(
                    "Runtime Schema Definition Error: Variable map (runtime): variable {} (${}) has no value. It was not set, and has no default value.",
                    local, local
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                    .into_suspension_retryable())
            }
            VariableState::Read => {
                if let Some(val) = var.current_value.as_ref().or(var.default_value.as_ref()) {
                    return Ok(val.clone());
                }
                let msg = format!(
                    "Runtime Schema Definition Error: Variable map (runtime): variable {} (${}) has no value. It was not set, and has no default value.",
                    local, local
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                    .into_suspension_retryable())
            }
        }
    }

    /// Looks up a non-`dfdl` variable by local name alone for schema-compile default
    /// evaluation where no in-scope namespace table is provided.
    pub(crate) fn get_variable_validated_non_dfdl_local(
        &self,
        local: &str,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        let clean_local = local.trim_start_matches('$').split(':').next_back().unwrap_or(local);
        if let Some(var_idx) = self.variables.iter().position(|v| {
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
            let msg = format!("Undefined DFDL variable: '${}'", clean_local);
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable))
        }
    }

    /// Look up variable value with direction and state validation (§7.7) by QName.
    pub fn get_variable_validated_qname(
        &self,
        name: &QName,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        let clean = name.local_name.trim_start_matches('$');
        let local = clean.split(':').next_back().unwrap_or(clean);
        if let Some(var_idx) = self.find_var_index_by_qname(name) {
            self.validate_var_at(var_idx, local, is_parsing)
        } else {
            let msg = format!("Undefined DFDL variable: '${}'", local);
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable))
        }
    }

    /// Look up variable value with direction and state validation (§7.7) using a pre-resolved [`VarSlot`] in O(1).
    pub fn get_variable_validated_slot(
        &self,
        slot: VarSlot,
        is_parsing: bool,
    ) -> DFDLResult<DfdlValue> {
        let var_idx = slot.0 as usize;
        if let Some(var) = self.variables.get(var_idx) {
            self.validate_var_at(var_idx, &var.name.local_name, is_parsing)
        } else {
            let msg = format!("Undefined DFDL variable slot: {}", slot.0);
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .with_code(crate::error::DFDLErrorCode::UndefinedVariable))
        }
    }

    /// Look up variable value with direction and state validation (§7.7).
    pub fn get_variable_validated(&self, name: &str, is_parsing: bool) -> DFDLResult<DfdlValue> {
        self.get_variable_validated_qname(&Self::qname_from_var_str(name), is_parsing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_variable_direction_validation() {
        let mut map = VariableMap::new();
        map.define_variable_with_direction(
            QName::local("varUnparse"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("hello".into())),
            VariableDirection::UnparseOnly,
        );
        map.define_variable_with_direction(
            QName::local("varParse"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("world".into())),
            VariableDirection::ParseOnly,
        );

        // Reading unparseOnly during parse must return ExpressionError
        let res_parse = map.get_variable_validated("varUnparse", true);
        assert!(matches!(&res_parse, Err(e) if format!("{}", e).contains("unparseOnly")));

        // Reading unparseOnly during unparse must succeed
        let res_unparse = map.get_variable_validated("varUnparse", false);
        assert!(matches!(&res_unparse, Ok(v) if *v == DfdlValue::String("hello".into())));

        // Setting unparseOnly during parse is ignored per DFDL §7.7.1
        let set_res = map.set_variable_validated(
            &QName::local("varUnparse"),
            DfdlValue::String("new".into()),
            true,
        );
        assert!(set_res.is_ok());
        assert_eq!(
            map.get_variable_validated("varUnparse", false).ok(),
            Some(DfdlValue::String("hello".into()))
        );
    }

    #[test]
    fn test_read_default_warning_vs_escalated_error() {
        let mut map = VariableMap::new();
        map.define_variable(
            QName::local("vDefault"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(42)),
        );

        // Simulate read during default value resolution
        if let Some(var) = map.variables.iter_mut().find(|v| v.name.local_name == "vDefault") {
            var.state.set(VariableState::ReadDefault);
        }

        // When escalate_warnings is false, setting is allowed (warning only)
        map.escalate_warnings = false;
        let ok_res = map.set_variable_validated(&QName::local("vDefault"), DfdlValue::Int(100), true);
        assert!(ok_res.is_ok());
        assert_eq!(
            map.get_variable("vDefault"),
            Some(&DfdlValue::Int(100))
        );

        // When escalate_warnings is true, setting must return SchemaDefinition error
        let mut map_err = VariableMap::new();
        map_err.define_variable(
            QName::local("vDefault2"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(42)),
        );
        if let Some(var) = map_err.variables.iter_mut().find(|v| v.name.local_name == "vDefault2") {
            var.state.set(VariableState::ReadDefault);
        }
        map_err.escalate_warnings = true;
        let err_res = map_err.set_variable_validated(&QName::local("vDefault2"), DfdlValue::Int(200), true);
        assert!(matches!(err_res, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // fresh_copy preserves ReadDefault while resetting runtime Read/Set to Defined
        let mut mixed = VariableMap::new();
        mixed.define_variable(QName::local("vRD"), DfdlSimpleType::Int, Some(DfdlValue::Int(5)));
        mixed.define_variable(QName::local("vRun"), DfdlSimpleType::Int, Some(DfdlValue::Int(9)));
        if let Some(v0) = mixed.variables.first() {
            v0.state.set(VariableState::ReadDefault);
        }
        if let Some(v1) = mixed.variables.get(1) {
            v1.state.set(VariableState::Read);
        }
        let cloned = mixed.fresh_copy();
        assert_eq!(
            cloned.variables.first().map(|v| v.state.get()),
            Some(VariableState::ReadDefault)
        );
        assert_eq!(
            cloned.variables.get(1).map(|v| v.state.get()),
            Some(VariableState::Defined)
        );
    }

    #[test]
    fn test_runtime_read_error() {
        let mut map = VariableMap::new();
        map.define_variable(
            QName::local("vRuntime"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );

        // Read variable at runtime
        let _ = map.get_variable_validated("vRuntime", true);

        // Attempting to set variable after runtime read must fail with SchemaDefinition per DFDL-7-131R
        let set_res = map.set_variable_validated(&QName::local("vRuntime"), DfdlValue::Int(20), true);
        assert!(matches!(set_res, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
    }

    /// Verifies that an external variable binding overrides the defaultValue (§7.7),
    /// initializes the variable in the Defined state rather than Set, and permits
    /// subsequent runtime mutation via dfdl:setVariable before transition to Set.
    #[test]
    fn test_external_variable_override_and_runtime_set() {
        // Initialize variable map with a schema-defined integer variable
        let mut map = VariableMap::new();
        // Variable declared with defaultValue="42"
        map.define_variable(
            QName::local("extVar"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(42)),
        );

        // Bind external variable from invocation environment with value "100"
        let ext_res = map.set_external_variable("extVar", "100");
        assert!(ext_res.is_ok());

        // Validate that defaultValue and current_value are coerced to Int(100)
        assert_eq!(map.get_variable("extVar"), Some(&DfdlValue::Int(100)));

        // Ensure state is Defined so dfdl:setVariable can still set it at runtime
        let set_res = map.set_variable_validated(&QName::local("extVar"), DfdlValue::Int(200), true);
        assert!(set_res.is_ok());
        assert_eq!(map.get_variable("extVar"), Some(&DfdlValue::Int(200)));

        // Setting variable again after it transitioned to Set must fail
        let set_again = map.set_variable_validated(&QName::local("extVar"), DfdlValue::Int(300), true);
        assert!(matches!(set_again, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
    }

    /// Verifies that dfdl:newVariableInstance without defaultValue inherits the external
    /// override value, and that explicit defaultValue coercions function properly (§7.8).
    #[test]
    fn test_external_variable_new_instance_inheritance() {
        // Initialize variable map
        let mut map = VariableMap::new();
        // Variable declared without defaultValue
        map.define_variable(
            QName::local("scopeVar"),
            DfdlSimpleType::Int,
            None,
        );

        // Supply initial value via external variable binding
        let ext_res = map.set_external_variable("scopeVar", "50");
        assert!(ext_res.is_ok());

        // Push new instance without defaultValue: must inherit 50
        let nvi_res = map.new_variable_instance(&QName::local("scopeVar"), None);
        assert!(nvi_res.is_ok());
        assert_eq!(map.get_variable("scopeVar"), Some(&DfdlValue::Int(50)));

        // Push another instance with explicit defaultValue string "99": must coerce to Int(99)
        let nvi_res2 = map.new_variable_instance(
            &QName::local("scopeVar"),
            Some(DfdlValue::String("99".into())),
        );
        assert!(nvi_res2.is_ok());
        assert_eq!(map.get_variable("scopeVar"), Some(&DfdlValue::Int(99)));

        // Pop nested scope: must restore previous instance value 50
        map.pop_variable_instance(&QName::local("scopeVar"));
        assert_eq!(map.get_variable("scopeVar"), Some(&DfdlValue::Int(50)));
    }

    /// Verifies variable direction validation during parsing and unparsing.
    #[test]
    fn test_variable_direction_and_error_states() {
        let mut map = VariableMap::new();
        // Define unparse-only variable
        map.define_variable(
            QName::local("unpOnly"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("val".into())),
        );
        if let Some(v) = map.variables.iter_mut().find(|v| v.name.local_name == "unpOnly") {
            v.direction = VariableDirection::UnparseOnly;
        }

        // Setting unparseOnly during parsing is a no-op
        let set_parse_res = map.set_variable_validated(&QName::local("unpOnly"), DfdlValue::String("new".into()), true);
        assert!(set_parse_res.is_ok());
        assert_eq!(
            map.get_variable_validated("unpOnly", false).ok(),
            Some(DfdlValue::String("val".into()))
        );

        // Reading unparseOnly during parsing must fail with SchemaDefinition
        let err_read_parse = map.get_variable_validated("unpOnly", true);
        assert!(matches!(err_read_parse, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Define parse-only variable
        map.define_variable(
            QName::local("prsOnly"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("val".into())),
        );
        if let Some(v) = map.variables.iter_mut().find(|v| v.name.local_name == "prsOnly") {
            v.direction = VariableDirection::ParseOnly;
        }

        // Setting parseOnly during unparsing is a no-op
        let set_unp_res = map.set_variable_validated(&QName::local("prsOnly"), DfdlValue::String("new".into()), false);
        assert!(set_unp_res.is_ok());
        assert_eq!(
            map.get_variable_validated("prsOnly", true).ok(),
            Some(DfdlValue::String("val".into()))
        );

        // Reading parseOnly during unparsing must fail with SchemaDefinition
        let err_read_unp = map.get_variable_validated("prsOnly", false);
        assert!(matches!(err_read_unp, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Setting an undefined variable returns SchemaDefinition error
        let err_undef_set = map.set_variable(&QName::local("undefinedVar"), DfdlValue::Int(1));
        assert!(matches!(err_undef_set, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Reading an undefined variable returns SchemaDefinition error
        let err_undef_read = map.get_variable_validated("undefinedVar", true);
        assert!(matches!(err_undef_read, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Variable in Undefined state returns SchemaDefinition error
        map.define_variable(QName::local("noVal"), DfdlSimpleType::Int, None);
        let err_no_val = map.get_variable_validated("noVal", true);
        assert!(matches!(err_no_val, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Variable in Evaluating state returns circular definition error
        if let Some(v) = map.variables.iter_mut().find(|v| v.name.local_name == "noVal") {
            v.state.set(VariableState::Evaluating);
        }
        let err_eval = map.get_variable_validated("noVal", true);
        assert!(matches!(err_eval, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // new_variable_instance on an undeclared variable returns SchemaDefinition (§7.8)
        let mut map2 = VariableMap::new();
        let err_nvi = map2.new_variable_instance(&QName::local("dynamicVar"), Some(DfdlValue::Int(99)));
        assert!(matches!(err_nvi, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // set_external_variable on an undeclared variable returns SchemaDefinition (§7.7)
        let err_ext = map2.set_external_variable("undeclaredExt", "42");
        assert!(matches!(err_ext, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Unparse set-after-read returns SchemaDefinition (§7.7)
        let mut map3 = VariableMap::new();
        map3.define_variable(QName::local("v"), DfdlSimpleType::Int, Some(DfdlValue::Int(1)));
        assert_eq!(map3.get_variable_validated("v", false), Ok(DfdlValue::Int(1)));
        let err_sar = map3.set_variable_validated(&QName::local("v"), DfdlValue::Int(2), false);
        assert!(matches!(err_sar, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Namespace-distinct UnparseOnly vs Both variables sharing a local name
        let mut map4 = VariableMap::new();
        let q_unp = QName::with_namespace("urn:unp", "shared", None);
        let q_both = QName::with_namespace("urn:both", "shared", None);
        map4.define_variable_with_direction(
            q_unp.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
            VariableDirection::UnparseOnly,
        );
        map4.define_variable_with_direction(
            q_both.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(20)),
            VariableDirection::Both,
        );
        assert!(matches!(
            map4.get_variable_validated_qname(&q_unp, true),
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));
        assert_eq!(
            map4.get_variable_validated_qname(&q_both, true),
            Ok(DfdlValue::Int(20))
        );
    }

    #[test]
    fn test_variable_map_isolates_same_local_name_by_namespace() {
        let mut map = VariableMap::new();
        let q1 = QName::with_namespace("urn:ns1", "count", Some("p1"));
        let q2 = QName::with_namespace("urn:ns2", "count", Some("p2"));
        let q3 = QName::with_namespace("urn:ns3", "count", Some("p3"));

        map.define_variable(q1.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(10)));
        map.define_variable(q2.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(20)));

        assert_eq!(map.get_variable_qname(&q1), Some(&DfdlValue::Int(10)));
        assert_eq!(map.get_variable_qname(&q2), Some(&DfdlValue::Int(20)));
        assert_eq!(map.get_variable_qname(&q3), None);

        assert!(map.set_variable(&q2, DfdlValue::Int(99)).is_ok());
        assert_eq!(map.get_variable_qname(&q1), Some(&DfdlValue::Int(10)));
        assert_eq!(map.get_variable_qname(&q2), Some(&DfdlValue::Int(99)));
    }

    #[test]
    fn test_wave_c1_variable_ns_external_and_coercion() {
        // Unnamespaced user variable lookup must not match predefined dfdl:encoding.
        let mut map = VariableMap::new();
        assert!(map.get_variable_qname(&QName::local("encoding")).is_none());
        let user_enc = QName::with_namespace("urn:user", "encoding", Some("u"));
        map.define_variable_full(
            user_enc.clone(),
            DfdlSimpleType::String,
            Some(DfdlValue::String("ASCII".into())),
            VariableDirection::Both,
            false,
        );
        assert_eq!(
            map.get_variable_qname(&QName::with_namespace("urn:other", "encoding", None)),
            None
        );

        // external=false forbids external binding; external=true supports Clark `{ns}local`.
        assert!(map.set_external_variable("{urn:user}encoding", "UTF-8").is_err());
        let ext_var = QName::with_namespace("urn:ext", "port", Some("e"));
        map.define_variable_full(
            ext_var.clone(),
            DfdlSimpleType::Int,
            None,
            VariableDirection::Both,
            true,
        );
        // Undefined variable without default raises SchemaDefinition on validated lookup.
        assert!(map.get_variable_validated_qname(&ext_var, true).is_err());

        // Coercion failure raises SchemaDefinition error rather than silently storing wrong type.
        assert!(map.set_external_variable("{urn:ext}port", "not_an_int").is_err());
        assert!(map.set_external_variable("{urn:ext}port", "8080").is_ok());
        assert_eq!(map.get_variable_qname(&ext_var), Some(&DfdlValue::Int(8080)));
        assert!(map
            .set_variable_validated(&ext_var, DfdlValue::String("bad_int".into()), true)
            .is_err());
        assert!(map
            .new_variable_instance(&ext_var, Some(DfdlValue::String("bad_int".into())))
            .is_err());

        // VariableState::Evaluating rejects set_variable_validated (circular definition).
        let circ = QName::local("circVar");
        map.define_variable(circ.clone(), DfdlSimpleType::Int, None);
        if let Some(v) = map.variables.iter_mut().find(|v| v.name.local_name == "circVar") {
            v.state.set(VariableState::Evaluating);
        }
        assert!(map
            .set_variable_validated(&circ, DfdlValue::Int(1), true)
            .is_err());
    }

    #[test]
    fn test_wave_pu13_variable_map_dfdl_prefix() {
        let map = VariableMap::new();
        assert_eq!(
            map.get_variable("dfdl:encoding"),
            Some(&DfdlValue::String("UTF-8".into()))
        );
        assert_eq!(
            map.get_variable("$dfdl:encoding"),
            Some(&DfdlValue::String("UTF-8".into()))
        );
        assert_eq!(
            map.get_variable_validated("dfdl:encoding", true).ok(),
            Some(DfdlValue::String("UTF-8".into()))
        );
        // Unprefixed lookup still must not match predefined dfdl:* variables.
        assert!(map.get_variable("encoding").is_none());
        assert!(map.get_variable_validated("encoding", true).is_err());
    }

    #[test]
    fn test_variable_checkpoint_warnings_clear_and_clone_without_undo() {
        let mut map = VariableMap::new();
        let pre_qname = QName::local("preVar");
        let spec_qname = QName::local("specVar");
        map.define_variable(pre_qname.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(1)));
        map.define_variable(spec_qname.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(2)));

        // Record a pre-checkpoint warning by setting `preVar` after a ReadDefault state.
        if let Some(idx) = map.find_var_index_by_qname(&pre_qname) {
            if let Some(v) = map.variables.get(idx) {
                v.state.set(VariableState::ReadDefault);
            }
        }
        assert!(map
            .set_variable_validated(&pre_qname, DfdlValue::Int(10), true)
            .is_ok());
        assert_eq!(map.warnings.len(), 1);

        let cp = map.checkpoint();

        // Inside speculative scope, trigger a second warning and mutate state.
        if let Some(idx) = map.find_var_index_by_qname(&spec_qname) {
            if let Some(v) = map.variables.get(idx) {
                v.state.set(VariableState::ReadDefault);
            }
        }
        assert!(map
            .set_variable_validated(&spec_qname, DfdlValue::Int(20), true)
            .is_ok());
        assert_eq!(map.warnings.len(), 2);
        assert_eq!(map.get_variable_qname(&spec_qname), Some(&DfdlValue::Int(20)));

        // Rollback reverts speculative variable mutation AND truncates speculative warning,
        // while keeping the pre-checkpoint warning intact.
        map.rollback(cp);
        assert_eq!(map.warnings.len(), 1);
        assert_eq!(map.get_variable_qname(&spec_qname), Some(&DfdlValue::Int(2)));
        assert_eq!(map.get_variable_qname(&pre_qname), Some(&DfdlValue::Int(10)));

        // clone_without_undo_log preserves bindings/warnings and drops dead undo history.
        let _ = map.set_variable_validated(&spec_qname, DfdlValue::Int(30), true);
        let cloned = map.clone_without_undo_log();
        assert_eq!(cloned.get_variable_qname(&spec_qname), Some(&DfdlValue::Int(30)));
        assert_eq!(cloned.warnings.len(), map.warnings.len());
        assert!(cloned.undo_log.borrow().is_empty());

        // clear_undo_log empties accumulated history so rolling back to cp is a no-op on values.
        map.clear_undo_log();
        assert!(map.undo_log.borrow().is_empty());
        let cp_after_clear = map.checkpoint();
        assert_eq!(cp_after_clear.undo_len, 0);
        assert_eq!(cp_after_clear.warnings_len, map.warnings.len());
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_var_slot_o1_operations() {
        let mut map = VariableMap::new();
        let qn = QName::with_namespace("urn:test", "slotVar", Some("tns"));
        let ro_unparse = QName::with_namespace("urn:test", "unparseOnlyVar", Some("tns"));
        map.define_variable(qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(7)));
        map.define_variable_with_direction(
            ro_unparse.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(11)),
            VariableDirection::UnparseOnly,
        );

        let slot = map.resolve_slot(&qn).expect("slot must resolve");
        let ro_slot = map.resolve_slot(&ro_unparse).expect("unparse slot resolves");
        assert!(map.resolve_slot(&QName::local("missing")).is_none());
        assert_eq!(map.get_var_by_slot(slot).unwrap().name, qn);

        // Direction enforcement during parse vs unparse.
        assert!(map.get_variable_validated_slot(ro_slot, true).is_err());
        assert_eq!(
            map.get_variable_validated_slot(ro_slot, false).unwrap(),
            DfdlValue::Int(11)
        );

        // Set + read lifecycle + NVI push/pop via VarSlot.
        map.set_variable_validated_slot(slot, DfdlValue::Int(21), true)
            .unwrap();
        assert_eq!(
            map.get_variable_validated_slot(slot, true).unwrap(),
            DfdlValue::Int(21)
        );
        // Setting again after Read raises SDE.
        assert!(map
            .set_variable_validated_slot(slot, DfdlValue::Int(22), true)
            .is_err());

        map.new_variable_instance_slot(slot, Some(DfdlValue::Int(99)))
            .unwrap();
        assert_eq!(
            map.get_variable_validated_slot(slot, false).unwrap(),
            DfdlValue::Int(99)
        );
        map.pop_variable_instance_slot(slot);
        assert_eq!(
            map.get_variable_validated_slot(slot, false).unwrap(),
            DfdlValue::Int(21)
        );

        // Out-of-range slot returns UndefinedVariable error.
        let bad_slot = VarSlot(9999);
        assert!(map.get_var_by_slot(bad_slot).is_none());
        assert_eq!(
            map.get_variable_validated_slot(bad_slot, true)
                .unwrap_err()
                .code,
            Some(crate::error::DFDLErrorCode::UndefinedVariable)
        );
        assert_eq!(
            map.set_variable_validated_slot(bad_slot, DfdlValue::Int(1), true)
                .unwrap_err()
                .code,
            Some(crate::error::DFDLErrorCode::UndefinedVariable)
        );
        assert_eq!(
            map.new_variable_instance_slot(bad_slot, None)
                .unwrap_err()
                .code,
            Some(crate::error::DFDLErrorCode::UndefinedVariable)
        );
    }
}
