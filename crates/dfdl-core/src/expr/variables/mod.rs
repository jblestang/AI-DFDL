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

pub mod definitions;
mod lookup;
mod mutation;
mod read_state;
pub mod runtime;
mod tx;

pub use definitions::{
    DfdlVariable, VarSlot, VariableCheckpoint, VariableDefinition, VariableDefinitions,
    VariableDirection, VariableState, VariableUndo,
};
pub use runtime::{LazyDefaultEvalExpr, VariableMap};

/// Unit tests covering DFDL variable direction rules, lifecycle state transitions, external
/// variable bindings, `dfdl:newVariableInstance` scoping, namespace isolation, type coercion,
/// backtracking checkpoints, and `VarSlot` O(1) operations.
#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
    use dfdl_types::types::QName;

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
