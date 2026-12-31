//! Runtime `VariableMap` symbol table, scoping, lazy defaults, and backtracking rollback.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use super::definitions::{DfdlVariable, VariableDirection, VariableState, VariableUndo};
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_types::types::QName;

/// Runtime storage and lifecycle manager for all DFDL predefined and user-defined variables.
///
/// Maintains the ordered variable table (`variables`), warning escalation policy
/// (`escalate_warnings`), backtracking journal (`undo_log`), and emitted runtime warnings
/// (`warnings`).
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) — DFDL Expressions and Variables
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable lifecycle and scoping rules
#[derive(Debug, Clone, PartialEq)]
pub struct VariableMap {
    /// Ordered table of predefined and user-defined DFDL variables indexed by `VarSlot`.
    pub variables: Vec<DfdlVariable>,
    /// When `true`, escalates `ReadDefault`-then-set schema warnings into `SchemaDefinition` errors
    /// (corresponding to Daffodil's `daf:escalateWarningsToErrors` tunable).
    pub escalate_warnings: bool,
    /// Interior-mutable undo journal recording reversible mutations so speculative reads can log
    /// `StateChange` entries even through `&self`.
    pub undo_log: core::cell::RefCell<Vec<VariableUndo>>,
    /// Chronological list of runtime schema definition warnings emitted during variable updates.
    pub warnings: Vec<String>,
}

impl Default for VariableMap {
    /// Delegates to `VariableMap::new()` to construct a map pre-populated with standard DFDL
    /// predefined variables.
    fn default() -> Self {
        Self::new()
    }
}

/// Borrowed lazy variable default expression AST and its in-scope namespace bindings.
pub type LazyDefaultEvalExpr<'a> = (&'a crate::expr::ExprAst, &'a [(String, String)]);

impl VariableMap {
    /// Constructs a new `VariableMap` pre-populated with the four standard DFDL predefined
    /// variables (`dfdl:encoding`, `dfdl:byteOrder`, `dfdl:binaryFloatRep`, and
    /// `dfdl:outputNewLine`) bound in the `http://www.ogf.org/dfdl/dfdl-1.0/` namespace.
    ///
    /// # Returns
    ///
    /// A fresh `VariableMap` with empty `undo_log` and `warnings` vectors and
    /// `escalate_warnings` set to `false`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Predefined variables in the `dfdl` namespace
    #[must_use]
    pub fn new() -> Self {
        let mut map = Self {
            variables: Vec::new(),
            escalate_warnings: false,
            undo_log: core::cell::RefCell::new(Vec::new()),
            warnings: Vec::new(),
        };
        // Predefined DFDL variables are required to be `external="true"` per DFDL 1.0 §7.7.1 / Table 13.
        // Predefined DFDL encoding variable defaults to UTF-8.
        map.define_variable_full(
            QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "encoding",
                Some("dfdl"),
            ),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("UTF-8"))),
            VariableDirection::Both,
            true,
        );
        // Predefined DFDL byteOrder variable defaults to bigEndian.
        map.define_variable_full(
            QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "byteOrder",
                Some("dfdl"),
            ),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("bigEndian"))),
            VariableDirection::Both,
            true,
        );
        // Predefined DFDL binaryFloatRep variable defaults to IEEE 754 representation.
        map.define_variable_full(
            QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "binaryFloatRep",
                Some("dfdl"),
            ),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("ieee"))),
            VariableDirection::Both,
            true,
        );
        // Predefined DFDL outputNewLine variable defaults to `%LF;` line feed entity.
        map.define_variable_full(
            QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "outputNewLine",
                Some("dfdl"),
            ),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("%LF;"))),
            VariableDirection::Both,
            true,
        );
        map
    }

    /// Creates a pristine, isolated copy of this variable map for a new parse/unparse run.
    ///
    /// Runtime `Read` and `Set` states are reset to `Defined` (or `Undefined` when no default
    /// exists), nested `dfdl:newVariableInstance` frames are collapsed back to a single root frame,
    /// and compile-time `VariableState::ReadDefault` markers are preserved so warnings/errors on
    /// subsequent `dfdl:setVariable` calls remain enforced.
    ///
    /// # Returns
    ///
    /// A reset `VariableMap` preserving `variables` schema metadata and `escalate_warnings`,
    /// with empty `undo_log` and `warnings`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable initialization per parse/unparse invocation
    #[must_use]
    pub fn fresh_copy(&self) -> Self {
        let mut vars = Vec::with_capacity(self.variables.len());
        for v in &self.variables {
            // Recompute initial value/state from the declared default, preserving compile-time
            // ReadDefault markers while discarding any prior runtime Read or Set transitions.
            let (init_val, init_state) = if let Some(ref d) = v.default_value {
                // Keep ReadDefault so runtime setVariable still warns/errors on this variable.
                let state = if v.state.get() == VariableState::ReadDefault {
                    VariableState::ReadDefault
                } else {
                    VariableState::Defined
                };
                (Some(d.clone()), state)
            } else {
                // Variables without a defaultValue begin each run in Undefined.
                (None, VariableState::Undefined)
            };
            // Reconstruct a single-frame instance_stack matching the reset root binding.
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
                default_expr: v.default_expr.clone(),
                default_depends_on_external: v.default_depends_on_external,
                lazy_values: core::cell::RefCell::new(None),
            });
        }
        Self {
            variables: vars,
            escalate_warnings: self.escalate_warnings,
            undo_log: core::cell::RefCell::new(Vec::new()),
            warnings: Vec::new(),
        }
    }

    /// Defines a new variable (or overwrites an existing definition with matching namespace and
    /// local name) with default direction `VariableDirection::Both` and `external = false` per
    /// DFDL 1.0 §7.7.1.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable.
    /// * `var_type` - Simple type of the variable values.
    /// * `default_value` - Optional schema-declared default value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) — `dfdl:defineVariable`
    pub fn define_variable(
        &mut self,
        name: QName,
        var_type: DfdlSimpleType,
        default_value: Option<DfdlValue>,
    ) {
        self.define_variable_with_direction(name, var_type, default_value, VariableDirection::Both);
    }

    /// Defines a new variable (or updates an existing definition) with an explicit
    /// `VariableDirection` and `external = false` per DFDL 1.0 §7.7.1.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable.
    /// * `var_type` - Simple type of the variable values.
    /// * `default_value` - Optional schema-declared default value.
    /// * `direction` - Parse/unparse accessibility direction (`Both`, `ParseOnly`, `UnparseOnly`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — `dfdl:defineVariable` `direction` property
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — `external` defaults to `false`
    pub fn define_variable_with_direction(
        &mut self,
        name: QName,
        var_type: DfdlSimpleType,
        default_value: Option<DfdlValue>,
        direction: VariableDirection,
    ) {
        self.define_variable_full(name, var_type, default_value, direction, false);
    }

    /// Defines a new variable (or updates an existing definition matching `(namespace, local_name)`)
    /// with explicit direction and external-binding permission.
    ///
    /// Variables with a `default_value` start in `VariableState::Defined`; variables without a
    /// `default_value` start in `VariableState::Undefined` and compute a fallback
    /// `primitive_default` for unvalidated lookups. Updating an existing variable resets its
    /// `instance_stack` to a single root frame.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable.
    /// * `var_type` - Simple type of the variable values.
    /// * `default_value` - Optional schema-declared default value.
    /// * `direction` - Parse/unparse accessibility direction.
    /// * `external` - Whether `set_external_variable` is permitted to override this variable.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — External variable declaration attribute
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) — `dfdl:defineVariable`
    pub fn define_variable_full(
        &mut self,
        name: QName,
        var_type: DfdlSimpleType,
        default_value: Option<DfdlValue>,
        direction: VariableDirection,
        external: bool,
    ) {
        // Initialize active value and lifecycle state based on whether a default is supplied.
        let (current_value, init_state) = if let Some(ref val) = default_value {
            (Some(val.clone()), VariableState::Defined)
        } else {
            (None, VariableState::Undefined)
        };
        // Precompute primitive type fallback only when no explicit default exists.
        let prim_default = if default_value.is_none() {
            Some(var_type.default_primitive_value())
        } else {
            None
        };
        // Re-defining a variable with the same (namespace, local_name) updates it in place so
        // pre-existing VarSlot indices remain valid.
        if let Some(existing) = self
            .variables
            .iter_mut()
            .find(|v| v.name.namespace == name.namespace && v.name.local_name == name.local_name)
        {
            // Reset all metadata and collapse instance_stack to the newly defined root frame.
            existing.var_type = var_type;
            existing.default_value = default_value;
            existing.current_value = current_value.clone();
            existing.direction = direction;
            existing.state.set(init_state);
            existing.instance_stack = alloc::vec![(current_value, Cell::new(init_state))];
            existing.primitive_default = prim_default;
            existing.external = external;
            existing.lazy_values.get_mut().take();
        } else {
            // Append new variable entry; its vector index becomes its immutable VarSlot.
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
                default_expr: None,
                default_depends_on_external: false,
                lazy_values: core::cell::RefCell::new(None),
            });
        }
    }

}
