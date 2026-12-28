//! DFDL Variable Map, Lifecycle State Machine, and Scoped Bindings (`DFDL 1.0 §7`).
//!
//! # Architecture Role
//!
//! Provides the runtime variable symbol table (`VariableMap`) for DFDL expression
//! evaluation, `dfdl:defineVariable` declarations, external variable bindings,
//! `dfdl:setVariable` mutations, and `dfdl:newVariableInstance` scoped stacks
//! inside `dfdl-core`.
//!
//! # Key Invariants
//!
//! - **No-std & Panic-Free**: Compiled under `#![no_std]` + `alloc` with checked
//!   indexing (`.get()`, `.get_mut()`) and explicit `DFDLError` returns.
//! - **Variable Lifecycle State Machine**: Every variable instance tracks a
//!   `VariableState` (`Undefined`, `Defined`, `Evaluating`, `ReadDefault`, `Read`,
//!   `Set`) enforced on reads and writes. Reading transitions `Defined`,
//!   `ReadDefault`, or `Set` to `Read` via `Cell<VariableState>`, forbidding
//!   subsequent `dfdl:setVariable` writes.
//! - **Instance Stack Synchronization**: `DfdlVariable::instance_stack` always
//!   holds at least the base definition frame when constructed or reset via
//!   `fresh_copy()`. `current_value` and `state` always mirror the top frame.
//! - **O(1) Slot Access & Backtracking**: Semantic IR lowering resolves `QName`
//!   references into `VarSlot` indices for constant-time runtime access.
//!   Reversible mutations push `VariableUndo` records into `RefCell<Vec<VariableUndo>>`
//!   so parser backtracking can roll back to a `VariableCheckpoint` without
//!   cloning the entire variable table.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) — DFDL Expressions and Variables
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — Predefined DFDL Variables
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — Variable Direction and External Bindings
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable Scoping and Lifecycle
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) — Expression Language Variable References
//! - [DFDL 1.0 Appendix B](https://daffodil.apache.org/docs/dfdl/#_Toc62570247) — DFDL Variable State Transitions

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::error::{DFDLError, DFDLResult};
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_types::types::QName;

/// Pre-resolved O(1) index into `VariableMap::variables` produced by Semantic IR lowering.
///
/// Eliminates runtime `QName` normalization and linear symbol-table scans when executing
/// `dfdl:setVariable`, `dfdl:newVariableInstance`, and direct variable property expressions.
///
/// # Fields
///
/// * `0` - Zero-based slot index (`u32`) corresponding to an entry in `VariableMap::variables`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarSlot(pub u32);

/// Direction constraint controlling whether a DFDL variable is accessible during parsing,
/// unparsing, or both.
///
/// Setting a variable in a disallowed direction is silently ignored, whereas reading it in a
/// disallowed direction raises a `SchemaDefinition` error.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — `direction` property on `dfdl:defineVariable`
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) — `dfdl:defineVariable` semantics
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VariableDirection {
    /// Available for both reading and writing during parsing and unparsing (schema default).
    #[default]
    Both,
    /// Available only during parsing; unparse writes are no-ops and unparse reads fail.
    ParseOnly,
    /// Available only during unparsing; parse writes are no-ops and parse reads fail.
    UnparseOnly,
}

/// Lifecycle state of a DFDL variable instance used to enforce single-assignment and
/// read-before-set semantics.
///
/// Uses interior mutability (`Cell<VariableState>`) inside `DfdlVariable` so validated reads
/// through `&VariableMap` can still transition `Defined`, `ReadDefault`, or `Set` to `Read`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable state machine
/// - [DFDL 1.0 Appendix B](https://daffodil.apache.org/docs/dfdl/#_Toc62570247) — Variable state transition rules
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VariableState {
    /// Variable has been declared without a `defaultValue` and has not yet been set; reading
    /// raises a suspension-retryable `SchemaDefinition` error.
    #[default]
    Undefined,
    /// Variable has a default value (or external binding) and has neither been read nor set yet.
    Defined,
    /// Variable `defaultValue` expression is actively being evaluated; any re-entrant read or
    /// write reports a circular definition error.
    Evaluating,
    /// Variable was read during schema-compile default-value initialization; a subsequent
    /// runtime `dfdl:setVariable` emits a warning (or error if `escalate_warnings` is set).
    ReadDefault,
    /// Variable has already been read at runtime; subsequent `dfdl:setVariable` calls fail
    /// with a `SchemaDefinition` error.
    Read,
    /// Variable has been explicitly assigned at runtime via `dfdl:setVariable`; a second
    /// `dfdl:setVariable` in the same instance scope fails with a `SchemaDefinition` error.
    Set,
}

/// Runtime entry for a single DFDL variable definition and its active scoped instance stack.
///
/// Stores static declaration metadata (`name`, `var_type`, `default_value`, `direction`,
/// `external`, `primitive_default`) alongside mutable runtime binding state (`current_value`,
/// `state`, `instance_stack`).
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) — `dfdl:defineVariable`
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) — `dfdl:newVariableInstance`
#[derive(Debug, Clone, PartialEq)]
pub struct DfdlVariable {
    /// XML qualified name (optional namespace URI, optional prefix, and local name) of the variable.
    pub name: QName,
    /// Declared XSD/DFDL simple type used to coerce external and runtime values.
    pub var_type: DfdlSimpleType,
    /// Optional schema-level default value (or external override) evaluated at definition time.
    pub default_value: Option<DfdlValue>,
    /// Cached value of the active top frame on `instance_stack` for fast lookup.
    pub current_value: Option<DfdlValue>,
    /// Direction restriction (`Both`, `ParseOnly`, or `UnparseOnly`) for parse/unparse access.
    pub direction: VariableDirection,
    /// Active lifecycle state of the current instance, wrapped in `Cell` for read-time transitions.
    pub state: Cell<VariableState>,
    /// Stack of scoped `(value, state)` frames managed by `dfdl:newVariableInstance` push/pop.
    ///
    /// Index `0` holds the root definition frame; nested scopes push additional frames on top.
    pub instance_stack: Vec<(Option<DfdlValue>, Cell<VariableState>)>,
    /// Fallback primitive type default (e.g., `0` or `""`) used only by unvalidated lookups when
    /// no explicit default was declared.
    pub primitive_default: Option<DfdlValue>,
    /// Whether invocation parameters may override this variable via `set_external_variable`.
    pub external: bool,
    /// Optional compiled `defaultValue` expression AST and namespace bindings retained for
    /// lazy evaluation when external variables override or remain unset at compile time (`AUD-H07`).
    pub default_expr: Option<(crate::expr::ExprAst, Vec<(String, String)>)>,
    /// True when this variable's `default_expr` depends on an `external="true"` variable and must
    /// be re-evaluated lazily if an external binding is set or overridden at runtime (`AUD-H07`).
    pub default_depends_on_external: bool,
    /// Per-frame lazily evaluated dependent default values keyed by `frame_idx` (`AUD-C02`).
    ///
    /// Stored on `DfdlVariable` (heap-allocated inside `VariableMap::variables`) so `VariableMap`
    /// and `SemanticSchema` keep their compact inline layout with zero allocation when unused.
    lazy_values: core::cell::RefCell<Option<alloc::collections::BTreeMap<usize, DfdlValue>>>,
}

/// Reversible mutation record logged by `VariableMap` to support O(k) speculative parser
/// backtracking without cloning the full variable table.
///
/// Each variant captures the variable index and exact prior value/state needed by
/// `VariableMap::rollback` to undo operations in reverse chronological order.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Speculative parsing and backtracking
#[derive(Debug, Clone, PartialEq)]
pub enum VariableUndo {
    /// Reverts a `dfdl:setVariable` value and state transition on the top instance frame.
    SetValue {
        /// Zero-based index of the mutated variable in `VariableMap::variables`.
        var_idx: usize,
        /// Prior `current_value` before the mutation.
        prev_val: Option<DfdlValue>,
        /// Prior `VariableState` before the mutation.
        prev_state: VariableState,
    },
    /// Reverts a `dfdl:newVariableInstance` push by popping the newly pushed frame and restoring
    /// the enclosing frame's cached `current_value` and `state`.
    PushInstance {
        /// Zero-based index of the mutated variable in `VariableMap::variables`.
        var_idx: usize,
        /// Prior `current_value` active before pushing the new instance.
        prev_curr: Option<DfdlValue>,
        /// Prior `VariableState` active before pushing the new instance.
        prev_state: VariableState,
    },
    /// Reverts a `dfdl:newVariableInstance` pop by re-pushing the removed frame onto
    /// `instance_stack` and restoring the cached value, state, and any lazy default value.
    PopInstance {
        /// Zero-based index of the mutated variable in `VariableMap::variables`.
        var_idx: usize,
        /// Value of the instance frame that had been popped off `instance_stack`.
        popped_val: Option<DfdlValue>,
        /// Optional lazily evaluated default cached for the popped frame (`AUD-C02`).
        popped_lazy_val: Option<DfdlValue>,
        /// Lifecycle state of the instance frame that had been popped.
        popped_state: VariableState,
        /// Prior `current_value` active immediately before the pop (matches `popped_val`).
        prev_curr: Option<DfdlValue>,
        /// Prior `VariableState` active immediately before the pop (matches `popped_state`).
        prev_state: VariableState,
    },
    /// Reverts an in-place `VariableState` transition (such as `Defined -> Read` or
    /// `Defined -> ReadDefault`) without modifying the variable's value.
    StateChange {
        /// Zero-based index of the mutated variable in `VariableMap::variables`.
        var_idx: usize,
        /// Prior `VariableState` before the read transition.
        prev_state: VariableState,
    },
    /// Reverts a lazy default-value evaluation & read transition (`AUD-C02`).
    LazyDefaultRead {
        /// Zero-based index of the mutated variable in `VariableMap::variables`.
        var_idx: usize,
        /// Active `instance_stack` frame index whose lazy value and state were populated.
        frame_idx: usize,
        /// Prior lazy value cached at `(var_idx, frame_idx)`, if any.
        prev_val: Option<DfdlValue>,
        /// Prior `VariableState` before the lazy read transition.
        prev_state: VariableState,
    },
}

/// Allocation-free checkpoint marker capturing `VariableMap` undo-log and warning cursors
/// at the start of a speculative parse branch.
///
/// Passed back to `VariableMap::rollback` if the branch fails and must rewind variable state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VariableCheckpoint {
    /// Length of `VariableMap::undo_log` at the moment the checkpoint was taken.
    pub(crate) undo_len: usize,
    /// Length of `VariableMap::warnings` at the moment the checkpoint was taken.
    pub(crate) warnings_len: usize,
}

/// Immutable, `Send + Sync` schema-level declaration for a single DFDL variable (`AUD-H01`).
///
/// Mirrors the static metadata of [`DfdlVariable`] without any interior-mutable runtime state
/// (`Cell`, `RefCell`, `instance_stack`, or `lazy_values`), allowing compiled `SemanticSchema`
/// values to be shared safely across threads via `Arc<SemanticSchema>`.
#[derive(Debug, Clone, PartialEq)]
pub struct VariableDefinition {
    /// XML qualified name of the variable.
    pub name: QName,
    /// Declared XSD/DFDL simple type used to coerce external and runtime values.
    pub var_type: DfdlSimpleType,
    /// Optional schema-level default value (or compile-time evaluated default).
    pub default_value: Option<DfdlValue>,
    /// Direction restriction (`Both`, `ParseOnly`, or `UnparseOnly`).
    pub direction: VariableDirection,
    /// Initial lifecycle state preserved across fresh instantiations (`ReadDefault`, `Defined`, or `Undefined`).
    pub initial_state: VariableState,
    /// Fallback primitive type default used only by unvalidated lookups when no explicit default exists.
    pub primitive_default: Option<DfdlValue>,
    /// Whether invocation parameters may override this variable via `set_external_variable`.
    pub external: bool,
    /// Optional compiled `defaultValue` expression AST and namespace bindings for lazy evaluation.
    pub default_expr: Option<(crate::expr::ExprAst, Vec<(String, String)>)>,
    /// True when `default_expr` depends on an `external="true"` variable (`AUD-H07`).
    pub default_depends_on_external: bool,
}

/// Immutable, `Send + Sync` collection of schema-level DFDL variable declarations (`AUD-H01`).
///
/// Instantiated per parse/unparse invocation via [`Self::instantiate`] into a thread-local
/// mutable [`VariableMap`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VariableDefinitions {
    /// Ordered table of predefined and user-defined variable declarations indexed by `VarSlot`.
    pub definitions: Vec<VariableDefinition>,
    /// When `true`, instantiated `VariableMap`s escalate `ReadDefault`-then-set warnings to SDEs.
    pub escalate_warnings: bool,
}

impl VariableDefinitions {
    /// Captures immutable schema-level definitions from a compile-time [`VariableMap`].
    #[must_use]
    pub fn from_variable_map(vmap: &VariableMap) -> Self {
        let mut definitions = Vec::with_capacity(vmap.variables.len());
        for v in &vmap.variables {
            let initial_state = if v.default_value.is_some() {
                if v.state.get() == VariableState::ReadDefault {
                    VariableState::ReadDefault
                } else {
                    VariableState::Defined
                }
            } else {
                VariableState::Undefined
            };
            definitions.push(VariableDefinition {
                name: v.name.clone(),
                var_type: v.var_type,
                default_value: v.default_value.clone(),
                direction: v.direction,
                initial_state,
                primitive_default: v.primitive_default.clone(),
                external: v.external,
                default_expr: v.default_expr.clone(),
                default_depends_on_external: v.default_depends_on_external,
            });
        }
        Self {
            definitions,
            escalate_warnings: vmap.escalate_warnings,
        }
    }

    /// Instantiates a fresh per-invocation mutable [`VariableMap`] from these immutable definitions.
    #[must_use]
    pub fn instantiate(&self) -> VariableMap {
        let mut variables = Vec::with_capacity(self.definitions.len());
        for def in &self.definitions {
            let (init_val, init_state) = if let Some(ref d) = def.default_value {
                let state = if def.initial_state == VariableState::ReadDefault {
                    VariableState::ReadDefault
                } else {
                    VariableState::Defined
                };
                (Some(d.clone()), state)
            } else {
                (None, VariableState::Undefined)
            };
            variables.push(DfdlVariable {
                name: def.name.clone(),
                var_type: def.var_type,
                default_value: def.default_value.clone(),
                current_value: init_val.clone(),
                direction: def.direction,
                state: Cell::new(init_state),
                instance_stack: alloc::vec![(init_val, Cell::new(init_state))],
                primitive_default: def.primitive_default.clone(),
                external: def.external,
                default_expr: def.default_expr.clone(),
                default_depends_on_external: def.default_depends_on_external,
                lazy_values: core::cell::RefCell::new(None),
            });
        }
        VariableMap {
            variables,
            escalate_warnings: self.escalate_warnings,
            undo_log: core::cell::RefCell::new(Vec::new()),
            warnings: Vec::new(),
        }
    }

    /// Returns the total number of declared variables (including built-in `dfdl:*` slots).
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.definitions.len()
    }

    /// Returns `true` when no variable definitions are present.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    /// Looks up a variable definition in O(1) by pre-resolved [`VarSlot`].
    #[inline]
    #[must_use]
    pub fn get_by_slot(&self, slot: VarSlot) -> Option<&VariableDefinition> {
        self.definitions.get(slot.0 as usize)
    }

    /// Looks up a variable definition by local name (first match).
    #[must_use]
    pub fn get_definition(&self, local_name: &str) -> Option<&VariableDefinition> {
        self.definitions
            .iter()
            .find(|def| def.name.local_name == local_name)
    }

    /// Looks up a variable definition matching the full qualified name `qname`.
    #[must_use]
    pub fn get_definition_qname(&self, qname: &QName) -> Option<&VariableDefinition> {
        self.definitions.iter().find(|def| &def.name == qname)
    }
}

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

    /// Resolves a `QName` to its zero-based index in `self.variables`, respecting DFDL namespace
    /// isolation rules.
    ///
    /// Lookup precedence:
    /// 1. If `name.namespace` is `Some`, matches entries with identical `namespace` and local name.
    /// 2. Else if a prefix is present (`name.prefix` or `pfx:local` in `local_name`):
    ///    - `dfdl` prefix matches entries in `http://www.ogf.org/dfdl/dfdl-1.0/`.
    ///    - Any other prefix matches entries with matching `prefix` and local name.
    /// 3. Else (unprefixed, no namespace) matches only unnamespaced entries (`namespace.is_none()`),
    ///    preventing unprefixed user names from accidentally matching `dfdl:*` variables.
    ///
    /// Leading `$` characters on `name.local_name` are stripped before matching.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable `QName` to locate.
    ///
    /// # Returns
    ///
    /// `Some(index)` in `self.variables` if found, or `None` if no matching variable exists.
    pub fn find_var_index_by_qname(&self, name: &QName) -> Option<usize> {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        // Strip optional XPath `$` sigil and split any embedded `prefix:local` form.
        let clean = name.local_name.trim_start_matches('$');
        let (raw_prefix, local) = if let Some(idx) = clean.find(':') {
            (
                clean.get(..idx),
                clean.get(idx.saturating_add(1)..).unwrap_or(clean),
            )
        } else {
            (None, clean)
        };
        // Branch 1: Explicit namespace URI takes precedence and isolates same-local-name vars.
        if name.namespace.is_some() {
            return self.variables.iter().position(|v| {
                // Normalize stored local_name by stripping any legacy prefix before comparing.
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v.name.namespace == name.namespace && v_local == local
            });
        }
        // Branch 2: Prefix-qualified lookup without an explicit namespace URI.
        if let Some(pfx) = name.prefix.as_deref().or(raw_prefix) {
            // The `dfdl` prefix is reserved for the standard DFDL 1.0 namespace URI.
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
            // Non-`dfdl` prefixes match by declared prefix string and normalized local name.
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
        // Branch 3: Unprefixed lookup only matches variables without a namespace URI.
        self.variables.iter().position(|v| {
            // Reject namespaced entries so bare `encoding` cannot shadow `dfdl:encoding`.
            v.name.namespace.is_none() && {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == local
                    || v.name.local_name == clean
                    || v.name.local_name == name.local_name
            }
        })
    }

    /// Parses a variable reference string (`$pfx:local`, `pfx:local`, or `local`) into a `QName`,
    /// binding the predefined `dfdl:` prefix to `http://www.ogf.org/dfdl/dfdl-1.0/` so
    /// `find_var_index_by_qname` resolves predefined DFDL variables accurately.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable name string with optional leading `$` and optional namespace prefix.
    ///
    /// # Returns
    ///
    /// Normalized `QName` ready for symbol-table lookup.
    fn qname_from_var_str(name: &str) -> QName {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        // Parse optional `prefix:local` after stripping a leading `$` variable sigil.
        let qref = dfdl_types::types::QNameRef::parse(name.trim_start_matches('$'));
        match qref.prefix {
            // Bind `dfdl:` directly to the normative DFDL 1.0 namespace URI.
            Some("dfdl") => QName::with_namespace(DFDL_NS, qref.local, Some("dfdl")),
            // Preserve custom prefixes without inventing a namespace URI.
            Some(pfx) => QName::new(qref.local, Some(String::from(pfx)), None),
            // Unprefixed reference creates a purely local QName.
            None => QName::local(qref.local),
        }
    }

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

    /// Resolves `name` to an O(1) `VarSlot` index in this variable table.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable `QName` to resolve.
    ///
    /// # Returns
    ///
    /// `Some(VarSlot)` if the variable exists and its index fits in `u32`, otherwise `None`.
    #[inline]
    #[must_use]
    pub fn resolve_slot(&self, name: &QName) -> Option<VarSlot> {
        self.find_var_index_by_qname(name)
            .and_then(|idx| u32::try_from(idx).ok())
            .map(VarSlot)
    }

    /// Returns an immutable reference to the variable metadata and state entry at `slot`,
    /// or `None` if `slot` is out of bounds.
    ///
    /// # Arguments
    ///
    /// * `slot` - Pre-resolved `VarSlot` index into `self.variables`.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlVariable)` if `slot.0` is within `self.variables.len()`, otherwise `None`.
    #[inline]
    #[must_use]
    pub fn get_var_by_slot(&self, slot: VarSlot) -> Option<&DfdlVariable> {
        self.variables.get(slot.0 as usize)
    }

    /// Returns whether a variable matching `name` is declared in this map without reading
    /// its value, falling back to defaults, or mutating [`VariableState`].
    #[inline]
    #[must_use]
    pub fn has_variable_qname(&self, name: &QName) -> bool {
        self.find_var_index_by_qname(name).is_some()
    }

    /// Resolves a variable index by QName string or, for unprefixed names, by scanning
    /// non-`dfdl` variables by local name.
    fn find_var_index_by_str(&self, name: &str) -> Option<usize> {
        let qname = Self::qname_from_var_str(name);
        if let Some(idx) = self.find_var_index_by_qname(&qname) {
            return Some(idx);
        }
        // Only allow namespace-agnostic fallback for unprefixed local names.
        let clean = name.trim_start_matches('$');
        if clean.contains(':') {
            return None;
        }
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        self.variables.iter().position(|v| {
            // Never match predefined `dfdl:*` variables on an unprefixed lookup.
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
    }

    /// Non-mutating lookup returning a declared variable's active or schema-default value
    /// **only** when its state is not [`VariableState::Undefined`].
    ///
    /// Unlike [`Self::get_variable`], this never falls back to `primitive_default`, making it
    /// safe for lookahead sizing hints (such as `Layer::max_input_bytes`) that must not leak
    /// synthetic zero defaults for undefined variables or mutate read tracking state.
    #[must_use]
    pub fn peek_variable_defined(&self, name: &str) -> Option<&DfdlValue> {
        let var_idx = self.find_var_index_by_str(name)?;
        let var = self.variables.get(var_idx)?;
        if var.state.get() == VariableState::Undefined {
            return None;
        }
        var.current_value.as_ref().or(var.default_value.as_ref())
    }

    /// Reads an optional variable with full DFDL lifecycle and direction validation.
    ///
    /// Returns `Ok(None)` when the variable is **not declared** in this map. If the variable
    /// **is declared**, delegates to `validate_var_at` so `Undefined` variables, direction
    /// violations, and circular definitions surface as `DFDLErrorKind::SchemaDefinition` and
    /// valid reads transition state to [`VariableState::Read`] with undo tracking.
    pub fn read_variable_opt(&self, name: &str, is_parsing: bool) -> DFDLResult<Option<DfdlValue>> {
        let Some(var_idx) = self.find_var_index_by_str(name) else {
            return Ok(None);
        };
        let clean = name.trim_start_matches('$');
        self.validate_var_at(var_idx, clean, is_parsing).map(Some)
    }

    /// Unvalidated lookup returning the active, schema-default, or primitive-default value of
    /// the variable matching `name`.
    ///
    /// Unlike `get_variable_validated_qname`, this method does **not** enforce direction rules,
    /// transition `VariableState` to `Read`, or record an undo entry; it is intended for
    /// property resolution and read-only inspection.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the variable to inspect.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` following the fallback chain `current_value -> default_value ->
    /// primitive_default`, or `None` if the variable is not defined or has no value.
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

    /// Unvalidated lookup returning the active, schema-default, or primitive-default value of
    /// a variable identified by a local or prefixed name string (`$pfx:local`, `pfx:local`, or
    /// `local`).
    ///
    /// First attempts strict QName resolution via `qname_from_var_str` and
    /// `get_variable_qname`. For unprefixed names (`!clean.contains(':')`), falls back to
    /// scanning non-`dfdl` variables by local name so user variables declared with an arbitrary
    /// target namespace can still be inspected without accidentally matching predefined `dfdl:*`
    /// variables.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable name string with optional leading `$` and optional prefix.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` from `current_value -> default_value -> primitive_default`, or `None`
    /// if no matching variable has a value.
    #[must_use]
    pub fn get_variable(&self, name: &str) -> Option<&DfdlValue> {
        let qname = Self::qname_from_var_str(name);
        if let Some(val) = self.get_variable_qname(&qname) {
            return Some(val);
        }
        // Only allow namespace-agnostic fallback for unprefixed local names.
        let clean = name.trim_start_matches('$');
        if clean.contains(':') {
            return None;
        }
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        self.variables
            .iter()
            .find(|v| {
                // Never match predefined `dfdl:*` variables on an unprefixed lookup.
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

    /// Core indexed read validator enforcing DFDL direction rules, circular-definition checks,
    /// undefined-variable suspension errors, and `Defined`/`ReadDefault`/`Set -> Read`
    /// lifecycle transitions.
    ///
    /// Records `VariableUndo::StateChange` in `self.undo_log` whenever reading mutates `state`
    /// to `VariableState::Read`, enabling backtracking on failed speculative branches.
    ///
    /// # Arguments
    ///
    /// * `var_idx` - Zero-based index into `self.variables`.
    /// * `local` - Display local name used in diagnostic error messages.
    /// * `is_parsing` - `true` when parsing, `false` when unparsing.
    ///
    /// # Returns
    ///
    /// Cloned `DfdlValue` from `current_value` or `default_value`.
    ///
    /// # Errors
    ///
    /// - `SchemaDefinition` (`UndefinedVariable`) if `var_idx` is out of bounds.
    /// - `SchemaDefinition` if `direction` forbids access in the current mode (`UnparseOnly`
    ///   during parse, `ParseOnly` during unparse).
    /// - `SchemaDefinition` (suspension-retryable) if the variable is `Undefined` or lacks a
    ///   runtime/default value (allowing unparse suspended expressions to retry once set).
    /// - `SchemaDefinition` if the variable is currently `Evaluating` (circular definition).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) — Direction checks on variable read
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable read state transitions
    /// - [DFDL 1.0 Appendix B](https://daffodil.apache.org/docs/dfdl/#_Toc62570247) — Variable state machine
    pub fn check_read_direction_at(&self, var_idx: usize, is_parsing: bool) -> DFDLResult<()> {
        let Some(var) = self.variables.get(var_idx) else {
            return Ok(());
        };
        let local = var.name.local_name.as_str();
        if is_parsing && var.direction == VariableDirection::UnparseOnly {
            let msg = format!(
                "Attempting to read variable '${}' marked as unparseOnly during parsing",
                local
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
        if !is_parsing && var.direction == VariableDirection::ParseOnly {
            let msg = format!(
                "Attempting to read variable '${}' marked as parseOnly during unparsing",
                local
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
        Ok(())
    }

    /// Resolves the active non-`dfdl` variable index by bare local name (without mutating state).
    #[doc(hidden)]
    #[must_use]
    pub fn find_var_index_by_non_dfdl_local(&self, local: &str) -> Option<usize> {
        const DFDL_NS: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";
        let clean_local = local
            .trim_start_matches('$')
            .split(':')
            .next_back()
            .unwrap_or(local);
        self.variables.iter().position(|v| {
            v.name.namespace.as_deref() != Some(DFDL_NS) && {
                let v_local = v
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&v.name.local_name);
                v_local == clean_local
            }
        })
    }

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

    fn validate_var_at(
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

/// Unit tests covering DFDL variable direction rules, lifecycle state transitions, external
/// variable bindings, `dfdl:newVariableInstance` scoping, namespace isolation, type coercion,
/// backtracking checkpoints, and `VarSlot` O(1) operations.
#[cfg(test)]
mod tests {
    use super::*;

    use crate::error::DFDLErrorKind;
    /// Verifies `VariableDirection` enforcement for `UnparseOnly` and `ParseOnly` variables:
    /// reading an `UnparseOnly` variable during parse fails while reading during unparse succeeds,
    /// and setting an `UnparseOnly` variable during parse is silently ignored per DFDL 1.0 §7.6.
    #[test]
    fn test_variable_direction_validation() {
        // Arrange: create map with an UnparseOnly and a ParseOnly variable.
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

        // Act & Assert: reading unparseOnly during parse must fail with direction error.
        let res_parse = map.get_variable_validated("varUnparse", true);
        assert!(matches!(&res_parse, Err(e) if format!("{}", e).contains("unparseOnly")));

        // Act & Assert: reading unparseOnly during unparse must return its initial value.
        let res_unparse = map.get_variable_validated("varUnparse", false);
        assert!(matches!(&res_unparse, Ok(v) if *v == DfdlValue::String("hello".into())));

        // Act & Assert: setting unparseOnly during parse is ignored without mutating value.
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

    /// Verifies `VariableState::ReadDefault` handling when `escalate_warnings` is `false` vs
    /// `true`, and checks that `fresh_copy` preserves `ReadDefault` while resetting runtime
    /// `Read` and `Set` states back to `Defined`.
    #[test]
    fn test_read_default_warning_vs_escalated_error() {
        // Arrange: define an integer variable and place it into ReadDefault.
        let mut map = VariableMap::new();
        map.define_variable(
            QName::local("vDefault"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(42)),
        );

        // Simulate a read during schema-compile default-value resolution.
        if let Some(var) = map
            .variables
            .iter_mut()
            .find(|v| v.name.local_name == "vDefault")
        {
            var.state.set(VariableState::ReadDefault);
        }

        // Act & Assert: when escalate_warnings is false, setting emits a warning and succeeds.
        map.escalate_warnings = false;
        let ok_res =
            map.set_variable_validated(&QName::local("vDefault"), DfdlValue::Int(100), true);
        assert!(ok_res.is_ok());
        assert_eq!(map.get_variable("vDefault"), Some(&DfdlValue::Int(100)));

        // Arrange & Act & Assert: when escalate_warnings is true, setting must return SchemaDefinition.
        let mut map_err = VariableMap::new();
        map_err.define_variable(
            QName::local("vDefault2"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(42)),
        );
        if let Some(var) = map_err
            .variables
            .iter_mut()
            .find(|v| v.name.local_name == "vDefault2")
        {
            var.state.set(VariableState::ReadDefault);
        }
        map_err.escalate_warnings = true;
        let err_res =
            map_err.set_variable_validated(&QName::local("vDefault2"), DfdlValue::Int(200), true);
        assert!(matches!(err_res, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Arrange & Act & Assert: fresh_copy preserves ReadDefault while resetting runtime Read to Defined.
        let mut mixed = VariableMap::new();
        mixed.define_variable(
            QName::local("vRD"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(5)),
        );
        mixed.define_variable(
            QName::local("vRun"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(9)),
        );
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

    /// Verifies that setting a variable after a validated runtime read fails with a
    /// `SchemaDefinition` error per DFDL 1.0 §7.7 and Appendix B.
    #[test]
    fn test_runtime_read_error() {
        // Arrange: define variable with default value 10.
        let mut map = VariableMap::new();
        map.define_variable(
            QName::local("vRuntime"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );

        // Act: read variable at runtime, transitioning state from Defined to Read.
        let _ = map.get_variable_validated("vRuntime", true);

        // Assert: attempting to set variable after runtime read must fail with SchemaDefinition.
        let set_res =
            map.set_variable_validated(&QName::local("vRuntime"), DfdlValue::Int(20), true);
        assert!(matches!(set_res, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
    }

    /// Verifies that an external variable binding overrides the `defaultValue` (DFDL 1.0 §7.6/§7.7),
    /// initializes the variable in `VariableState::Defined` rather than `Set`, permits a single
    /// subsequent runtime `dfdl:setVariable`, and rejects a second runtime assignment.
    #[test]
    fn test_external_variable_override_and_runtime_set() {
        // Arrange: initialize variable map with a schema-defined integer variable.
        let mut map = VariableMap::new();
        map.define_variable_full(
            QName::local("extVar"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(42)),
            VariableDirection::Both,
            true,
        );

        // Act: bind external variable from invocation environment with lexical value "100".
        let ext_res = map.set_external_variable("extVar", "100");
        assert!(ext_res.is_ok());

        // Assert: defaultValue and current_value are coerced to Int(100).
        assert_eq!(map.get_variable("extVar"), Some(&DfdlValue::Int(100)));

        // Act & Assert: state remains Defined so dfdl:setVariable can set it once at runtime.
        let set_res =
            map.set_variable_validated(&QName::local("extVar"), DfdlValue::Int(200), true);
        assert!(set_res.is_ok());
        assert_eq!(map.get_variable("extVar"), Some(&DfdlValue::Int(200)));

        // Act & Assert: setting variable again after transitioning to Set must fail.
        let set_again =
            map.set_variable_validated(&QName::local("extVar"), DfdlValue::Int(300), true);
        assert!(matches!(set_again, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
    }

    /// Verifies that `dfdl:newVariableInstance` without a `defaultValue` inherits an external
    /// variable override, coerces explicit instance `defaultValue` values, and restores the
    /// enclosing scope upon `pop_variable_instance` (DFDL 1.0 §7.7.2).
    #[test]
    fn test_external_variable_new_instance_inheritance() {
        // Arrange: create variable without schema default and bind externally to "50".
        let mut map = VariableMap::new();
        map.define_variable_full(
            QName::local("scopeVar"),
            DfdlSimpleType::Int,
            None,
            VariableDirection::Both,
            true,
        );

        let ext_res = map.set_external_variable("scopeVar", "50");
        assert!(ext_res.is_ok());

        // Act & Assert: push new instance without defaultValue -> inherits external value 50.
        let nvi_res = map.new_variable_instance(&QName::local("scopeVar"), None);
        assert!(nvi_res.is_ok());
        assert_eq!(map.get_variable("scopeVar"), Some(&DfdlValue::Int(50)));

        // Act & Assert: push nested instance with explicit string "99" -> coerced to Int(99).
        let nvi_res2 = map.new_variable_instance(
            &QName::local("scopeVar"),
            Some(DfdlValue::String("99".into())),
        );
        assert!(nvi_res2.is_ok());
        assert_eq!(map.get_variable("scopeVar"), Some(&DfdlValue::Int(99)));

        // Act & Assert: pop nested scope -> restores previous instance value 50.
        map.pop_variable_instance(&QName::local("scopeVar"));
        assert_eq!(map.get_variable("scopeVar"), Some(&DfdlValue::Int(50)));
    }

    /// Comprehensive matrix test covering variable direction rules (`UnparseOnly`, `ParseOnly`,
    /// `Both`), undefined variable errors, `Undefined` and `Evaluating` state errors, undeclared
    /// `new_variable_instance`/`set_external_variable` calls, unparse set-after-read errors, and
    /// namespace isolation for same-local-name directed variables.
    #[test]
    fn test_variable_direction_and_error_states() {
        let mut map = VariableMap::new();
        // Arrange: define an unparseOnly variable.
        map.define_variable(
            QName::local("unpOnly"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("val".into())),
        );
        if let Some(v) = map
            .variables
            .iter_mut()
            .find(|v| v.name.local_name == "unpOnly")
        {
            v.direction = VariableDirection::UnparseOnly;
        }

        // Act & Assert: setting unparseOnly during parsing is a no-op; reading during unparse returns "val".
        let set_parse_res = map.set_variable_validated(
            &QName::local("unpOnly"),
            DfdlValue::String("new".into()),
            true,
        );
        assert!(set_parse_res.is_ok());
        assert_eq!(
            map.get_variable_validated("unpOnly", false).ok(),
            Some(DfdlValue::String("val".into()))
        );

        // Act & Assert: reading unparseOnly during parsing fails with SchemaDefinition.
        let err_read_parse = map.get_variable_validated("unpOnly", true);
        assert!(matches!(err_read_parse, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Arrange: define a parseOnly variable.
        map.define_variable(
            QName::local("prsOnly"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("val".into())),
        );
        if let Some(v) = map
            .variables
            .iter_mut()
            .find(|v| v.name.local_name == "prsOnly")
        {
            v.direction = VariableDirection::ParseOnly;
        }

        // Act & Assert: setting parseOnly during unparsing is a no-op; reading during parse returns "val".
        let set_unp_res = map.set_variable_validated(
            &QName::local("prsOnly"),
            DfdlValue::String("new".into()),
            false,
        );
        assert!(set_unp_res.is_ok());
        assert_eq!(
            map.get_variable_validated("prsOnly", true).ok(),
            Some(DfdlValue::String("val".into()))
        );

        // Act & Assert: reading parseOnly during unparsing fails with SchemaDefinition.
        let err_read_unp = map.get_variable_validated("prsOnly", false);
        assert!(matches!(err_read_unp, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Act & Assert: setting or reading an undefined variable returns SchemaDefinition.
        let err_undef_set = map.set_variable(&QName::local("undefinedVar"), DfdlValue::Int(1));
        assert!(matches!(err_undef_set, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        let err_undef_read = map.get_variable_validated("undefinedVar", true);
        assert!(matches!(err_undef_read, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Act & Assert: reading a variable in Undefined state returns SchemaDefinition.
        map.define_variable(QName::local("noVal"), DfdlSimpleType::Int, None);
        let err_no_val = map.get_variable_validated("noVal", true);
        assert!(matches!(err_no_val, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Act & Assert: reading a variable in Evaluating state reports circular definition error.
        if let Some(v) = map
            .variables
            .iter_mut()
            .find(|v| v.name.local_name == "noVal")
        {
            v.state.set(VariableState::Evaluating);
        }
        let err_eval = map.get_variable_validated("noVal", true);
        assert!(matches!(err_eval, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Act & Assert: new_variable_instance and set_external_variable reject undeclared names.
        let mut map2 = VariableMap::new();
        let err_nvi =
            map2.new_variable_instance(&QName::local("dynamicVar"), Some(DfdlValue::Int(99)));
        assert!(matches!(err_nvi, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        let err_ext = map2.set_external_variable("undeclaredExt", "42");
        assert!(matches!(err_ext, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Act & Assert: unparse set-after-read returns SchemaDefinition.
        let mut map3 = VariableMap::new();
        map3.define_variable(
            QName::local("v"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(1)),
        );
        assert_eq!(
            map3.get_variable_validated("v", false),
            Ok(DfdlValue::Int(1))
        );
        let err_sar = map3.set_variable_validated(&QName::local("v"), DfdlValue::Int(2), false);
        assert!(matches!(err_sar, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Arrange & Act & Assert: namespace-distinct UnparseOnly vs Both variables sharing a local name.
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

    /// Verifies that `VariableMap` isolates variables sharing the same local name across distinct
    /// XML namespaces during both lookups and `set_variable` mutations.
    #[test]
    fn test_variable_map_isolates_same_local_name_by_namespace() {
        // Arrange: define two variables named "count" in separate namespaces, plus an absent third.
        let mut map = VariableMap::new();
        let q1 = QName::with_namespace("urn:ns1", "count", Some("p1"));
        let q2 = QName::with_namespace("urn:ns2", "count", Some("p2"));
        let q3 = QName::with_namespace("urn:ns3", "count", Some("p3"));

        map.define_variable(q1.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(10)));
        map.define_variable(q2.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(20)));

        // Assert: initial lookups resolve each namespace independently and miss urn:ns3.
        assert_eq!(map.get_variable_qname(&q1), Some(&DfdlValue::Int(10)));
        assert_eq!(map.get_variable_qname(&q2), Some(&DfdlValue::Int(20)));
        assert_eq!(map.get_variable_qname(&q3), None);

        // Act & Assert: mutating q2 leaves q1 untouched.
        assert!(map.set_variable(&q2, DfdlValue::Int(99)).is_ok());
        assert_eq!(map.get_variable_qname(&q1), Some(&DfdlValue::Int(10)));
        assert_eq!(map.get_variable_qname(&q2), Some(&DfdlValue::Int(99)));
    }

    /// Verifies namespace isolation against predefined `dfdl:*` variables, `external = false`
    /// rejection, Clark `{ns}local` external bindings, type coercion failures across external/set/NVI
    /// paths, and circular-definition rejection for `VariableState::Evaluating`.
    #[test]
    fn test_wave_c1_variable_ns_external_and_coercion() {
        // Arrange & Assert: unnamespaced user lookup must not match predefined dfdl:encoding.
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

        // Act & Assert: external=false forbids external binding; external=true supports Clark `{ns}local`.
        assert!(map
            .set_external_variable("{urn:user}encoding", "UTF-8")
            .is_err());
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

        // Act & Assert: coercion failures raise SchemaDefinition across external, set, and NVI APIs.
        assert!(map
            .set_external_variable("{urn:ext}port", "not_an_int")
            .is_err());
        assert!(map.set_external_variable("{urn:ext}port", "8080").is_ok());
        assert_eq!(
            map.get_variable_qname(&ext_var),
            Some(&DfdlValue::Int(8080))
        );
        assert!(map
            .set_variable_validated(&ext_var, DfdlValue::String("bad_int".into()), true)
            .is_err());
        assert!(map
            .new_variable_instance(&ext_var, Some(DfdlValue::String("bad_int".into())))
            .is_err());

        // Act & Assert: VariableState::Evaluating rejects set_variable_validated (circular definition).
        let circ = QName::local("circVar");
        map.define_variable(circ.clone(), DfdlSimpleType::Int, None);
        if let Some(v) = map
            .variables
            .iter_mut()
            .find(|v| v.name.local_name == "circVar")
        {
            v.state.set(VariableState::Evaluating);
        }
        assert!(map
            .set_variable_validated(&circ, DfdlValue::Int(1), true)
            .is_err());
    }

    /// Verifies string-based lookups for predefined `dfdl:*` variables with or without the `$`
    /// sigil while ensuring bare unprefixed names (`"encoding"`) never resolve `dfdl:encoding`.
    #[test]
    fn test_wave_pu13_variable_map_dfdl_prefix() {
        // Arrange: default map contains predefined dfdl:encoding = "UTF-8".
        let map = VariableMap::new();
        // Assert: prefixed lookups succeed with and without leading `$`.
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
        // Assert: unprefixed lookup must not match predefined dfdl:* variables.
        assert!(map.get_variable("encoding").is_none());
        assert!(map.get_variable_validated("encoding", true).is_err());
    }

    /// Verifies `checkpoint`, `rollback`, `clear_undo_log`, and `clone_without_undo_log`
    /// semantics: rollback reverts speculative mutations and truncates only speculative warnings,
    /// `clone_without_undo_log` drops dead undo entries, and `clear_undo_log` resets `undo_len`.
    #[test]
    fn test_variable_checkpoint_warnings_clear_and_clone_without_undo() {
        // Arrange: define preVar and specVar, then trigger a pre-checkpoint warning on preVar.
        let mut map = VariableMap::new();
        let pre_qname = QName::local("preVar");
        let spec_qname = QName::local("specVar");
        map.define_variable(
            pre_qname.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(1)),
        );
        map.define_variable(
            spec_qname.clone(),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(2)),
        );

        // Arrange: force ReadDefault on preVar so setting it records an initial warning.
        if let Some(idx) = map.find_var_index_by_qname(&pre_qname) {
            if let Some(v) = map.variables.get(idx) {
                v.state.set(VariableState::ReadDefault);
            }
        }
        assert!(map
            .set_variable_validated(&pre_qname, DfdlValue::Int(10), true)
            .is_ok());
        assert_eq!(map.warnings.len(), 1);

        // Act: take checkpoint before entering speculative branch.
        let cp = map.checkpoint();

        // Act: inside speculative scope, force ReadDefault on specVar to trigger a second warning.
        if let Some(idx) = map.find_var_index_by_qname(&spec_qname) {
            if let Some(v) = map.variables.get(idx) {
                v.state.set(VariableState::ReadDefault);
            }
        }
        assert!(map
            .set_variable_validated(&spec_qname, DfdlValue::Int(20), true)
            .is_ok());
        assert_eq!(map.warnings.len(), 2);
        assert_eq!(
            map.get_variable_qname(&spec_qname),
            Some(&DfdlValue::Int(20))
        );

        // Act & Assert: rollback reverts specVar and speculative warning while preserving preVar.
        map.rollback(cp);
        assert_eq!(map.warnings.len(), 1);
        assert_eq!(
            map.get_variable_qname(&spec_qname),
            Some(&DfdlValue::Int(2))
        );
        assert_eq!(
            map.get_variable_qname(&pre_qname),
            Some(&DfdlValue::Int(10))
        );

        // Act & Assert: clone_without_undo_log preserves bindings/warnings and drops undo history.
        let _ = map.set_variable_validated(&spec_qname, DfdlValue::Int(30), true);
        let cloned = map.clone_without_undo_log();
        assert_eq!(
            cloned.get_variable_qname(&spec_qname),
            Some(&DfdlValue::Int(30))
        );
        assert_eq!(cloned.warnings.len(), map.warnings.len());
        assert!(cloned.undo_log.borrow().is_empty());

        // Act & Assert: clear_undo_log empties accumulated history without clearing warnings.
        map.clear_undo_log();
        assert!(map.undo_log.borrow().is_empty());
        let cp_after_clear = map.checkpoint();
        assert_eq!(cp_after_clear.undo_len, 0);
        assert_eq!(cp_after_clear.warnings_len, map.warnings.len());
    }

    /// Verifies O(1) `VarSlot` operations: `resolve_slot`, `get_var_by_slot`,
    /// `get_variable_validated_slot`, `set_variable_validated_slot`, `new_variable_instance_slot`,
    /// `pop_variable_instance_slot`, direction checks, set-after-read errors, and out-of-range
    /// `UndefinedVariable` diagnostics.
    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_var_slot_o1_operations() {
        // Arrange: define a Both variable and an UnparseOnly variable and resolve their slots.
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

        // Resolve O(1) VarSlot handles and confirm missing names return None.
        let slot = map.resolve_slot(&qn).expect("slot must resolve");
        let ro_slot = map
            .resolve_slot(&ro_unparse)
            .expect("unparse slot resolves");
        assert!(map.resolve_slot(&QName::local("missing")).is_none());
        assert_eq!(map.get_var_by_slot(slot).unwrap().name, qn);

        // Act & Assert: direction enforcement during parse vs unparse via slot.
        assert!(map.get_variable_validated_slot(ro_slot, true).is_err());
        assert_eq!(
            map.get_variable_validated_slot(ro_slot, false).unwrap(),
            DfdlValue::Int(11)
        );

        // Act & Assert: set + read lifecycle transitions and set-after-read SDE via slot.
        map.set_variable_validated_slot(slot, DfdlValue::Int(21), true)
            .unwrap();
        assert_eq!(
            map.get_variable_validated_slot(slot, true).unwrap(),
            DfdlValue::Int(21)
        );
        // Setting again after Read raises SchemaDefinition error.
        assert!(map
            .set_variable_validated_slot(slot, DfdlValue::Int(22), true)
            .is_err());

        // Act & Assert: NVI push shadows slot value with 99; pop restores 21.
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

        // Act & Assert: out-of-range slot returns UndefinedVariable error across all slot APIs.
        let bad_slot = VarSlot(9999);
        assert!(map.get_var_by_slot(bad_slot).is_none());
        // Verify validated read rejects invalid slot with UndefinedVariable error code.
        assert_eq!(
            map.get_variable_validated_slot(bad_slot, true)
                .unwrap_err()
                .code,
            Some(crate::error::DFDLErrorCode::UndefinedVariable)
        );
        // Verify validated set rejects invalid slot with UndefinedVariable error code.
        assert_eq!(
            map.set_variable_validated_slot(bad_slot, DfdlValue::Int(1), true)
                .unwrap_err()
                .code,
            Some(crate::error::DFDLErrorCode::UndefinedVariable)
        );
        // Verify new_variable_instance_slot rejects invalid slot with UndefinedVariable error code.
        assert_eq!(
            map.new_variable_instance_slot(bad_slot, None)
                .unwrap_err()
                .code,
            Some(crate::error::DFDLErrorCode::UndefinedVariable)
        );
    }

    /// Verifies that the 4 predefined DFDL 1.0 variables are `external = true`, user-defined
    /// variables default to `external = false`, and `read_variable_opt` / `peek_variable_defined`
    /// never leak `primitive_default` for `Undefined` variables.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn test_predefined_external_vars_and_read_opt() {
        // Arrange: fresh map with the 4 standard predefined variables plus user variables.
        let mut map = VariableMap::new();
        map.define_variable(
            QName::local("userNonExt"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(7)),
        );
        map.define_variable(QName::local("userUndef"), DfdlSimpleType::Int, None);

        // Act & Assert: all 4 predefined DFDL variables accept external bindings (§7.7.1 / Table 13).
        for (name, val) in [
            ("dfdl:encoding", "ASCII"),
            ("dfdl:byteOrder", "littleEndian"),
            ("dfdl:binaryFloatRep", "ibm390Hex"),
            ("dfdl:outputNewLine", "%CR;%LF;"),
        ] {
            let res = map.set_external_variable(name, val);
            assert!(
                res.is_ok(),
                "predefined variable {name} must be external: {res:?}"
            );
        }

        // Act & Assert: user-defined variable without external="true" rejects external binding.
        let err = map.set_external_variable("userNonExt", "9").unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

        // Act & Assert: `read_variable_opt` returns Ok(None) for undeclared, Err for Undefined,
        // and Ok(Some(_)) for defined variables; `peek_variable_defined` skips Undefined.
        assert!(map
            .read_variable_opt("doesNotExist", true)
            .unwrap()
            .is_none());
        assert!(map.peek_variable_defined("userUndef").is_none());
        assert_eq!(
            map.read_variable_opt("userUndef", true).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            map.peek_variable_defined("userNonExt"),
            Some(&DfdlValue::Int(7))
        );
        assert_eq!(
            map.read_variable_opt("userNonExt", true).unwrap(),
            Some(DfdlValue::Int(7))
        );
        assert!(map.has_variable_qname(&QName::local("userUndef")));
        assert!(!map.has_variable_qname(&QName::local("doesNotExist")));
    }
}
