//! DFDL variable definitions, lifecycle state machine, slots, and undo records.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use super::runtime::VariableMap;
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
    pub(super) lazy_values:
        core::cell::RefCell<Option<alloc::collections::BTreeMap<usize, DfdlValue>>>,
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
