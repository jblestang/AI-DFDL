//! Direction-agnostic runtime execution core shared by `dfdl-parser` and `dfdl-unparser`.
//!
//! # Architecture Role
//! Provides the composition root ([`RuntimeCore`]) embedded inside both `ParserEngine` and
//! `UnparserEngine`, eliminating duplicated diagnostic tracking, variable-map lifecycle,
//! fused-sequence telemetry, resource limits, sub-engine fork/merge plumbing, variable
//! statement execution (`dfdl:setVariable` / `dfdl:newVariableInstance`), and dynamic
//! `byteOrder`/`encoding` evaluation (§11.1–§11.3).
//!
//! # Key Invariants
//! - Zero `unsafe` code and `#![no_std]` + `alloc` compatible.
//! - Sub-engine state propagation happens exclusively through [`RuntimeCore::fork_for_subengine`]
//!   and [`RuntimeCore::merge_subengine`] so new runtime fields cannot be forgotten at layer,
//!   prefix-scratch, or suspension-replay boundaries.
//! - Both parse and unparse variable statements drain `VariableMap::warnings` into
//!   [`RuntimeDiagnostics::warnings`] and attach `source_line` / `source_name` context.
//!
//! # Normative References
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables & statements)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`byteOrder`, `encoding`, `bitOrder`)

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::variables::{VariableDirection, VariableMap, VariableState};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{find_layer as global_find_layer, Layer, LayerRegistry};
use dfdl_core::kernel::ValidationMode;
use dfdl_core::limits::ResourceLimits;
use dfdl_core::util::{get_slice_checked, try_push};
use dfdl_io::{BitOrder, ByteOrder};
use dfdl_sir::semantic::{
    CompiledValidationPlan, ExprOrigin, FillByteSpec, FramingPlan, OccurrencePlan, SemanticSchema,
    SemanticTerm, StatementPlan,
};
use dfdl_sir::types::NodeId;

/// Processing direction governing variable direction filtering and `setVariable` validation rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeDirection {
    /// DFDL parse execution (skips `UnparseOnly` variables, passes `is_parsing = true`).
    Parse,
    /// DFDL unparse execution (skips `ParseOnly` variables, passes `is_parsing = false`).
    Unparse,
}

impl RuntimeDirection {
    /// Returns `true` when this direction is [`Self::Parse`].
    #[inline]
    #[must_use]
    pub const fn is_parsing(self) -> bool {
        matches!(self, Self::Parse)
    }

    /// Returns `true` when a variable declared with `dir` should be skipped in this direction.
    #[inline]
    #[must_use]
    pub const fn skips_variable_direction(self, dir: VariableDirection) -> bool {
        match self {
            Self::Parse => matches!(dir, VariableDirection::UnparseOnly),
            Self::Unparse => matches!(dir, VariableDirection::ParseOnly),
        }
    }
}

/// Accumulated non-fatal validation errors, dropped-error count, and runtime warnings
/// shared symmetrically by `ParserEngine` and `UnparserEngine`.
#[derive(Debug, Clone, Default)]
pub struct RuntimeDiagnostics {
    /// Accumulated non-fatal validation diagnostics.
    pub errors: Vec<DFDLError>,
    /// Number of validation diagnostics dropped due to allocation failure.
    pub errors_dropped: usize,
    /// Runtime warnings emitted during execution (e.g. variable state warnings).
    pub warnings: Vec<String>,
}

impl RuntimeDiagnostics {
    /// Appends a non-fatal validation diagnostic, tracking overflow via `errors_dropped`.
    #[inline]
    pub fn push_error(&mut self, err: DFDLError) {
        if try_push(&mut self.errors, err).is_err() {
            self.errors_dropped = self.errors_dropped.saturating_add(1);
        }
    }

    /// Drains any pending warnings stored on `vmap` into `self.warnings`.
    #[inline]
    pub fn drain_variable_warnings(&mut self, vmap: &mut VariableMap) {
        if !vmap.warnings.is_empty() {
            let drained = core::mem::take(&mut vmap.warnings);
            self.warnings.extend(drained);
        }
    }

    /// Appends diagnostics collected by a child sub-engine into `self`.
    #[inline]
    pub fn extend_from(&mut self, mut other: Self) {
        self.errors.append(&mut other.errors);
        self.errors_dropped = self.errors_dropped.saturating_add(other.errors_dropped);
        self.warnings.append(&mut other.warnings);
    }
}

/// Fused fixed-binary sequence execution switch and hit/fallback telemetry counters.
#[derive(Debug, Clone, Copy, Default)]
pub struct FusedExecTelemetry {
    /// Diagnostic switch disabling fused fixed-binary sequence execution for differential tests.
    pub force_general_exec: bool,
    /// Number of sequences executed through `FixedBinarySequencePlan`.
    pub hits: usize,
    /// Number of sequence entries handled by general execution instead of a fused plan.
    pub fallbacks: usize,
    /// Number of runtime `validate_and_decode_text_boolean_reps` calls performed (`R01`).
    pub runtime_bool_revalidations: usize,
}

impl FusedExecTelemetry {
    /// Increments the fused-path hit counter with saturation.
    #[inline]
    pub fn record_hit(&mut self) {
        self.hits = self.hits.saturating_add(1);
    }

    /// Increments the general-path fallback counter with saturation.
    #[inline]
    pub fn record_fallback(&mut self) {
        self.fallbacks = self.fallbacks.saturating_add(1);
    }

    /// Increments the runtime text-boolean revalidation counter with saturation (`R01`).
    #[inline]
    pub fn record_bool_revalidation(&mut self) {
        self.runtime_bool_revalidations = self.runtime_bool_revalidations.saturating_add(1);
    }

    /// Creates a fresh zeroed telemetry record inheriting `force_general_exec` from `self`.
    #[inline]
    #[must_use]
    pub const fn forked(&self) -> Self {
        Self {
            force_general_exec: self.force_general_exec,
            hits: 0,
            fallbacks: 0,
            runtime_bool_revalidations: 0,
        }
    }

    /// Adds a child sub-engine's hit, fallback, and boolean-revalidation counters into `self`.
    #[inline]
    pub fn merge_from(&mut self, other: Self) {
        self.hits = self.hits.saturating_add(other.hits);
        self.fallbacks = self.fallbacks.saturating_add(other.fallbacks);
        self.runtime_bool_revalidations = self
            .runtime_bool_revalidations
            .saturating_add(other.runtime_bool_revalidations);
    }
}

/// Shared execution state embedded inside both `ParserEngine` and `UnparserEngine`.
///
/// Generic over the user-defined function registry type `F` so `dfdl-kernel` stays strictly
/// below `dfdl-expression` in the workspace dependency graph.
pub struct RuntimeCore<'a, F> {
    /// Compiled immutable semantic schema graph guiding traversal and format lookup.
    pub schema: &'a SemanticSchema,
    /// Lazily cloned runtime variable map supporting `setVariable` and `newVariableInstance`.
    pub active_variable_map: Option<VariableMap>,
    /// 1-based occurrence index (`dfdl:occursIndex()`) of the active element.
    pub current_occurs_index: usize,
    /// `true` while executing inside an array element occurrence.
    pub in_array_context: bool,
    /// Active schema term `NodeId` for lazy `dfdl:property()` lookups.
    pub current_term_id: Option<NodeId>,
    /// Active DFDL validation strictness (`Off`, `Limited`, or `Full`).
    pub validation_mode: ValidationMode,
    /// Accumulated non-fatal validation errors, dropped count, and runtime warnings.
    pub diagnostics: RuntimeDiagnostics,
    /// Optional context-scoped user-defined function registry for expression evaluation.
    pub function_registry: Option<&'a F>,
    /// Optional context-scoped layer registry for DFDL layer resolution.
    pub layer_registry: Option<&'a LayerRegistry>,
    /// Switch and telemetry counters for fused fixed-binary sequence execution.
    pub fused_telemetry: FusedExecTelemetry,
    /// Runtime safety limits (`max_nesting_depth`, `max_array_occurrences`, etc.).
    pub limits: ResourceLimits,
    /// Current term/element recursion depth tracked against `limits.max_nesting_depth`.
    pub recursion_depth: usize,
}

impl<'a, F> RuntimeCore<'a, F> {
    /// Constructs a new `RuntimeCore` anchored to `schema` with default limits and `ValidationMode::Off`.
    #[inline]
    pub fn new(schema: &'a SemanticSchema) -> Self {
        Self {
            schema,
            active_variable_map: None,
            current_occurs_index: 1,
            in_array_context: false,
            current_term_id: None,
            validation_mode: ValidationMode::Off,
            diagnostics: RuntimeDiagnostics::default(),
            function_registry: None,
            layer_registry: None,
            fused_telemetry: FusedExecTelemetry::default(),
            limits: ResourceLimits::default(),
            recursion_depth: 0,
        }
    }

    /// Returns a shared reference to the runtime `VariableMap`, if instantiated.
    #[inline]
    pub const fn variable_map(&self) -> Option<&VariableMap> {
        self.active_variable_map.as_ref()
    }

    /// Returns a mutable reference to the runtime `VariableMap`, lazily instantiating from schema
    /// definitions on first mutation.
    #[inline]
    pub fn variable_map_mut(&mut self) -> &mut VariableMap {
        let schema = self.schema;
        self.active_variable_map
            .get_or_insert_with(|| schema.instantiate_variable_map())
    }

    /// Returns `true` if a mutable `VariableMap` has been instantiated for this run.
    #[inline]
    pub const fn has_active_variable_map(&self) -> bool {
        self.active_variable_map.is_some()
    }

    /// Resolves a DFDL layer transform by name, consulting `self.layer_registry` exclusively
    /// when attached and falling back to the global registry otherwise.
    #[inline]
    pub fn find_layer(&self, name: &str) -> Option<Arc<dyn Layer>> {
        match self.layer_registry {
            Some(reg) => reg.get(name),
            None => global_find_layer(name),
        }
    }

    /// Returns the authoritative precomputed SIR [`FramingPlan`] for `id`, or `InternalInvariant`.
    #[inline]
    pub fn require_framing_plan(&self, id: NodeId) -> DFDLResult<FramingPlan> {
        self.schema.framing_plan(id).copied().ok_or_else(|| {
            DFDLError::internal_invariant_static(
                "Internal Semantic IR invariant violation: missing FramingPlan for term",
            )
        })
    }

    /// Returns the authoritative precomputed SIR [`OccurrencePlan`] for `id`, or `InternalInvariant`.
    #[inline]
    pub fn require_occurrence_plan(&self, id: NodeId) -> DFDLResult<&OccurrencePlan> {
        self.schema.occurrence_plan(id).ok_or_else(|| {
            DFDLError::internal_invariant_static(
                "Internal Semantic IR invariant violation: missing OccurrencePlan for element",
            )
        })
    }

    /// Returns the authoritative precomputed SIR [`CompiledValidationPlan`] for `id`, or `InternalInvariant`.
    #[inline]
    pub fn require_validation_plan(&self, id: NodeId) -> DFDLResult<&CompiledValidationPlan> {
        self.schema.validation_plan(id).ok_or_else(|| {
            DFDLError::internal_invariant_static(
                "Internal Semantic IR invariant violation: missing CompiledValidationPlan for element",
            )
        })
    }

    /// Returns the authoritative precomputed SIR [`StatementPlan`] for `id`, or `InternalInvariant`.
    #[inline]
    pub fn require_statement_plan(&self, id: NodeId) -> DFDLResult<&StatementPlan> {
        self.schema.statement_plan(id).ok_or_else(|| {
            DFDLError::internal_invariant_static(
                "Internal Semantic IR invariant violation: missing StatementPlan for term",
            )
        })
    }

    /// Creates a child `RuntimeCore` inheriting schema, registries, validation mode, limits,
    /// recursion depth, occurrence context, and `force_general_exec`.
    ///
    /// # Arguments
    /// - `clone_vmap`: When `true`, clones `active_variable_map`; when `false`, leaves it `None`
    ///   so callers can move or prepare a customized variable map.
    /// - `clone_errors`: When `true`, clones `diagnostics.errors` and `errors_dropped` (used by
    ///   parser sub-engines that merge via replacement); when `false`, starts with empty diagnostics.
    pub fn fork_for_subengine<'b>(&self, clone_vmap: bool, clone_errors: bool) -> RuntimeCore<'b, F>
    where
        'a: 'b,
    {
        let diagnostics = if clone_errors {
            RuntimeDiagnostics {
                errors: self.diagnostics.errors.clone(),
                errors_dropped: self.diagnostics.errors_dropped,
                warnings: Vec::new(),
            }
        } else {
            RuntimeDiagnostics::default()
        };
        RuntimeCore {
            schema: self.schema,
            active_variable_map: if clone_vmap {
                self.active_variable_map.clone()
            } else {
                None
            },
            current_occurs_index: self.current_occurs_index,
            in_array_context: self.in_array_context,
            current_term_id: self.current_term_id,
            validation_mode: self.validation_mode,
            diagnostics,
            function_registry: self.function_registry,
            layer_registry: self.layer_registry,
            fused_telemetry: self.fused_telemetry.forked(),
            limits: self.limits,
            recursion_depth: self.recursion_depth,
        }
    }

    /// Merges a finished child sub-engine's variable map, diagnostics, and fused telemetry back
    /// into `self`.
    ///
    /// When `replace_errors` is `true`, `self.diagnostics.errors` and `errors_dropped` are replaced
    /// with the child's vectors (matching `fork_for_subengine(_, true)`). Otherwise child errors are
    /// appended.
    pub fn merge_subengine<'b>(&mut self, sub: RuntimeCore<'b, F>, replace_errors: bool)
    where
        'a: 'b,
    {
        self.fused_telemetry.merge_from(sub.fused_telemetry);
        if sub.active_variable_map.is_some() {
            self.active_variable_map = sub.active_variable_map;
        }
        if replace_errors {
            self.diagnostics.errors = sub.diagnostics.errors;
            self.diagnostics.errors_dropped = sub.diagnostics.errors_dropped;
            self.diagnostics.warnings.extend(sub.diagnostics.warnings);
        } else {
            self.diagnostics.extend_from(sub.diagnostics);
        }
    }
}

/// Host adapter enabling direction-agnostic variable statement execution against either engine.
pub trait VarStmtHost<'a, F: 'a> {
    /// Returns a shared reference to the host's [`RuntimeCore`].
    fn core(&self) -> &RuntimeCore<'a, F>;

    /// Returns a mutable reference to the host's [`RuntimeCore`].
    fn core_mut(&mut self) -> &mut RuntimeCore<'a, F>;

    /// Evaluates a compiled variable statement AST in the host's active infoset/expression context.
    ///
    /// # Errors
    /// Propagates expression evaluation, type, or suspension-retryable errors.
    /// Evaluates a compiled variable-statement AST in the host's current expression context.
    fn eval_var_stmt_ast(
        &mut self,
        term_id: NodeId,
        ast: &ExprAst,
        needs_infoset_doc: bool,
    ) -> DFDLResult<DfdlValue>;

    /// Hook invoked before/after mutating the variable map (e.g. clearing parser length caches).
    #[inline]
    fn on_variable_mutated(&mut self) {}
}

/// Enriches a variable-statement evaluation error with statement name, schema source line,
/// and compiled schema source filename when available.
pub fn format_variable_stmt_error(
    schema: &SemanticSchema,
    e: DFDLError,
    line_opt: Option<usize>,
    stmt_name: &str,
) -> DFDLError {
    let msg = alloc::format!("{}", e);
    let src_opt = schema.source_name();
    match (line_opt, src_opt) {
        (Some(line), Some(src)) => e.wrap_message(alloc::format!(
            "{} in {} (Location line {} in {})",
            msg,
            stmt_name,
            line,
            src
        )),
        (Some(line), None) => e.wrap_message(alloc::format!(
            "{} in {} (Location line {})",
            msg,
            stmt_name,
            line
        )),
        (None, Some(src)) => {
            e.wrap_message(alloc::format!("{} in {} (in {})", msg, stmt_name, src))
        }
        (None, None) => e,
    }
}

/// Executes all `dfdl:setVariable` annotations attached to `term` in declaration order.
///
/// Unifies parse and unparse execution:
/// - Skips variables restricted to the opposite direction via [`RuntimeDirection`].
/// - Evaluates compiled ASTs via [`VarStmtHost::eval_var_stmt_ast`], attaching `source_line`
///   and `source_name` context on non-fatal errors (leaving suspension errors intact).
/// - Supports `allow_idempotent_read` for post-OVC unparse re-assertions on already-`Read` variables.
/// - Always drains `VariableMap::warnings` into `core.diagnostics.warnings` for both directions.
pub fn execute_set_variables_core<'a, F: 'a, H: VarStmtHost<'a, F>>(
    host: &mut H,
    term: &SemanticTerm,
    direction: RuntimeDirection,
    allow_idempotent_read: bool,
) -> DFDLResult<()> {
    if !term.stmt_flags.has_set_variables() {
        return Ok(());
    }
    let schema = host.core().schema;
    let Some(set_vars) = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.set_vars.as_deref())
    else {
        return Ok(());
    };
    if set_vars.is_empty() {
        return Ok(());
    }
    host.on_variable_mutated();
    let vdefs = schema.variable_definitions();
    for stmt in set_vars {
        let slot_opt = stmt.slot();
        let skipped = slot_opt
            .and_then(|slot| vdefs.get_by_slot(slot))
            .or_else(|| vdefs.get_definition_qname(&stmt.var_name))
            .is_some_and(|def| direction.skips_variable_direction(def.direction));
        if skipped {
            continue;
        }
        let entry_opt = stmt.expr_id().and_then(|eid| schema.expr_entry(eid));
        let force_general = host.core().fused_telemetry.force_general_exec;
        let evaluated = if !force_general {
            if let Some(dfdl_sir::semantic::BoundExprOp::Literal(ref lit)) =
                entry_opt.and_then(|e| e.bound_op.as_ref())
            {
                lit.clone()
            } else if let Some(ast) = entry_opt.and_then(|e| e.ast.as_ref()) {
                let needs_doc = entry_opt.is_none_or(|e| e.needs_infoset_doc);
                host.eval_var_stmt_ast(term.id, ast, needs_doc)
                    .map_err(|e| {
                        // Keep unparse suspension markers untouched while adding location context to parse errors.
                        if !direction.is_parsing() {
                            e
                        } else {
                            format_variable_stmt_error(
                                schema,
                                e,
                                stmt.source_line,
                                "dfdl:setVariable",
                            )
                        }
                    })?
            } else {
                DfdlValue::String(stmt.literal_value().map(String::from).unwrap_or_default())
            }
        } else if let Some(ast) = entry_opt.and_then(|e| e.ast.as_ref()) {
            let needs_doc = entry_opt.is_none_or(|e| e.needs_infoset_doc);
            host.eval_var_stmt_ast(term.id, ast, needs_doc)
                .map_err(|e| {
                    // Keep unparse suspension markers untouched while adding location context to parse errors.
                    if !direction.is_parsing() {
                        e
                    } else {
                        format_variable_stmt_error(schema, e, stmt.source_line, "dfdl:setVariable")
                    }
                })?
        } else {
            DfdlValue::String(stmt.literal_value().map(String::from).unwrap_or_default())
        };
        if allow_idempotent_read {
            if let Some(vmap) = host.core().variable_map() {
                let var_opt = slot_opt
                    .and_then(|slot| vmap.get_var_by_slot(slot))
                    .or_else(|| {
                        vmap.find_var_index_by_qname(&stmt.var_name)
                            .and_then(|var_idx| vmap.variables.get(var_idx))
                    });
                if let Some(var) = var_opt {
                    if var.state.get() == VariableState::Read {
                        let coerced = var
                            .var_type
                            .coerce_value(&evaluated)
                            .unwrap_or_else(|| evaluated.clone());
                        if var.current_value.as_ref() == Some(&coerced) {
                            continue;
                        }
                    }
                }
            }
        }
        host.on_variable_mutated();
        let is_parsing = direction.is_parsing();
        let core = host.core_mut();
        if let Some(slot) = slot_opt {
            core.variable_map_mut()
                .set_variable_validated_slot(slot, evaluated, is_parsing)?;
        } else {
            core.variable_map_mut().set_variable_validated(
                &stmt.var_name,
                evaluated,
                is_parsing,
            )?;
        }
        // Drain variable state warnings symmetrically in both parse and unparse runs.
        if let Some(ref mut vmap) = core.active_variable_map {
            core.diagnostics.drain_variable_warnings(vmap);
        }
    }
    Ok(())
}

/// Pops `dfdl:newVariableInstance` bindings attached to `term` in reverse LIFO order.
///
/// When `limit` is `Some(n)`, pops only the first `n` bindings (rollback on partial error).
/// When `limit` is `None`, pops all bindings for `term`.
pub fn pop_new_variable_instances_core<'a, F>(
    core: &mut RuntimeCore<'a, F>,
    term: &SemanticTerm,
    direction: RuntimeDirection,
    limit: Option<usize>,
) {
    if !term.stmt_flags.has_new_variable_instances() {
        return;
    }
    let Some(nvi_vars) = core
        .schema
        .statement_plan(term.id)
        .and_then(|sp| sp.nvi_vars.as_deref())
    else {
        return;
    };
    let count = limit.map_or(nvi_vars.len(), |n| n.min(nvi_vars.len()));
    if count == 0 {
        return;
    }
    let slice = get_slice_checked(nvi_vars, 0, count).unwrap_or(&[]);
    let vdefs = core.schema.variable_definitions();
    for stmt in slice.iter().rev() {
        let skipped = stmt
            .slot()
            .and_then(|slot| vdefs.get_by_slot(slot))
            .or_else(|| vdefs.get_definition_qname(&stmt.var_name))
            .is_some_and(|def| direction.skips_variable_direction(def.direction));
        if skipped {
            continue;
        }
        if let Some(slot) = stmt.slot() {
            core.variable_map_mut().pop_variable_instance_slot(slot);
        } else {
            core.variable_map_mut()
                .pop_variable_instance(&stmt.var_name);
        }
    }
}

/// Executes `dfdl:newVariableInstance` statements attached to `term`, rolling back any
/// already-pushed bindings `[0..idx]` in reverse LIFO order if a later instance fails.
pub fn execute_new_variable_instances_core<'a, F: 'a, H: VarStmtHost<'a, F>>(
    host: &mut H,
    term: &SemanticTerm,
    direction: RuntimeDirection,
) -> DFDLResult<()> {
    if !term.stmt_flags.has_new_variable_instances() {
        return Ok(());
    }
    let schema = host.core().schema;
    let Some(nvi_vars) = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.nvi_vars.as_deref())
    else {
        return Ok(());
    };
    if nvi_vars.is_empty() {
        return Ok(());
    }
    host.on_variable_mutated();
    let vdefs = schema.variable_definitions();
    for (idx, stmt) in nvi_vars.iter().enumerate() {
        let slot_opt = stmt.slot();
        let skipped = slot_opt
            .and_then(|slot| vdefs.get_by_slot(slot))
            .or_else(|| vdefs.get_definition_qname(&stmt.var_name))
            .is_some_and(|def| direction.skips_variable_direction(def.direction));
        if skipped {
            continue;
        }
        let entry_opt = stmt.expr_id().and_then(|eid| schema.expr_entry(eid));
        let force_general = host.core().fused_telemetry.force_general_exec;
        let eval_res = if !force_general {
            if let Some(dfdl_sir::semantic::BoundExprOp::Literal(ref lit)) =
                entry_opt.and_then(|e| e.bound_op.as_ref())
            {
                Ok(Some(lit.clone()))
            } else if let Some(ast) = entry_opt.and_then(|e| e.ast.as_ref()) {
                let needs_doc = entry_opt.is_none_or(|e| e.needs_infoset_doc);
                host.eval_var_stmt_ast(term.id, ast, needs_doc)
                    .map(Some)
                    .map_err(|e| {
                        if !direction.is_parsing() {
                            e
                        } else {
                            format_variable_stmt_error(
                                schema,
                                e,
                                stmt.source_line,
                                "dfdl:newVariableInstance",
                            )
                        }
                    })
            } else {
                Ok(stmt
                    .literal_value()
                    .map(|raw_str| DfdlValue::String(String::from(raw_str))))
            }
        } else if let Some(ast) = entry_opt.and_then(|e| e.ast.as_ref()) {
            let needs_doc = entry_opt.is_none_or(|e| e.needs_infoset_doc);
            host.eval_var_stmt_ast(term.id, ast, needs_doc)
                .map(Some)
                .map_err(|e| {
                    if !direction.is_parsing() {
                        e
                    } else {
                        format_variable_stmt_error(
                            schema,
                            e,
                            stmt.source_line,
                            "dfdl:newVariableInstance",
                        )
                    }
                })
        } else {
            Ok(stmt
                .literal_value()
                .map(|raw_str| DfdlValue::String(String::from(raw_str))))
        };
        let evaluated = match eval_res {
            Ok(val) => val,
            Err(e) => {
                host.on_variable_mutated();
                pop_new_variable_instances_core(host.core_mut(), term, direction, Some(idx));
                return Err(e);
            }
        };
        let nvi_res = if let Some(slot) = slot_opt {
            host.core_mut()
                .variable_map_mut()
                .new_variable_instance_slot(slot, evaluated)
        } else {
            host.core_mut()
                .variable_map_mut()
                .new_variable_instance(&stmt.var_name, evaluated)
        };
        if let Err(e) = nvi_res {
            host.on_variable_mutated();
            pop_new_variable_instances_core(host.core_mut(), term, direction, Some(idx));
            return Err(e);
        }
    }
    Ok(())
}

/// Output of direction-agnostic dynamic `dfdl:byteOrder` / `dfdl:encoding` evaluation (§11.1–§11.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DynamicBoEncResult {
    /// Dynamically evaluated `dfdl:byteOrder`, if evaluated for this term.
    pub byte_order: Option<ByteOrder>,
    /// Dynamically evaluated `dfdl:encoding`, if present on this term.
    pub encoding: Option<EncodingKind>,
    /// Character-based `dfdl:fillByte` re-encoded under `encoding` (unparse only).
    pub fill_byte: Option<u8>,
}

/// Evaluates dynamic `dfdl:encoding` and `dfdl:byteOrder` expressions on `term` with normative
/// DFDL 1.0 §11.1–§11.3 validation, optionally re-encoding character-based `fillByte` for unparse.
///
/// # Arguments
/// - `schema`: Compiled immutable `SemanticSchema`.
/// - `term`: Active `SemanticTerm`.
/// - `reads_byte_order`: `true` when the active codec consumes `byteOrder`.
/// - `reencode_fill_byte`: `true` during unparsing to re-encode `FillByteSpec::Char` in the dynamic encoding.
/// - `eval_origin`: Callback evaluating an AST for `(origin, ast, namespaces)` into a string.
pub fn evaluate_dynamic_bo_enc_core(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    reads_byte_order: bool,
    reencode_fill_byte: bool,
    mut eval_origin: impl FnMut(ExprOrigin, &ExprAst, bool, &[(String, String)]) -> DFDLResult<String>,
) -> DFDLResult<DynamicBoEncResult> {
    let mut result = DynamicBoEncResult::default();
    if !schema.capabilities().has_dynamic_bo_enc_or_unsignaled_utf() {
        return Ok(result);
    }

    use dfdl_sir::semantic::DynamicPropertyKey;
    let enc_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::Encoding);
    let dyn_encoding_opt = if term
        .framing
        .dynamic_props
        .contains(DynamicPropertyKey::Encoding)
    {
        if let Some(entry) = schema.term_expr_entry(term.id, enc_origin) {
            if let Some(ast) = entry.ast.as_ref() {
                let ns = schema.term_origin_namespaces(term.id, enc_origin);
                Some(eval_origin(enc_origin, ast, entry.needs_infoset_doc, ns)?)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let bo_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::ByteOrder);
    let bo_entry = term
        .framing
        .dynamic_props
        .contains(DynamicPropertyKey::ByteOrder)
        .then(|| schema.term_expr_entry(term.id, bo_origin))
        .flatten();
    let needs_bo = bo_entry.is_some_and(|e| e.ast.is_some())
        && (reads_byte_order || term.prefixed_inherits_byte_order(schema));
    if needs_bo {
        if let Some(entry) = bo_entry {
            if let Some(ast) = entry.ast.as_ref() {
                let ns = schema.term_origin_namespaces(term.id, bo_origin);
                let bo_str = eval_origin(bo_origin, ast, entry.needs_infoset_doc, ns)?;
                let parsed_bo = dfdl_core::properties::parse_byte_order(&bo_str)?;
                // DFDL §11.3: bigEndian is forbidden when bitOrder is leastSignificantBitFirst.
                if term.framing.bit_order == BitOrder::LeastSignificantBitFirst
                    && parsed_bo == ByteOrder::BigEndian
                {
                    return Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::RuntimeSde,
                        "Runtime Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
                    ));
                }
                result.byte_order = Some(parsed_bo);
            }
        }
    }

    if let Some(dyn_encoding) = dyn_encoding_opt {
        let parsed_kind = EncodingKind::parse_name(&dyn_encoding).map_err(|_| {
            let msg = alloc::format!(
                "Runtime Schema Definition Error: Unsupported encoding: {}",
                dyn_encoding
            );
            DFDLError::sde(dfdl_types::SdeKind::RuntimeSde, &msg)
        })?;
        // DFDL §11.1 / §11.2: Sub-byte encodings cannot be computed via expressions.
        if parsed_kind.is_sub_byte() {
            let msg = alloc::format!(
                "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
                dyn_encoding
            );
            return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
        }
        if reencode_fill_byte {
            if let FillByteSpec::Char(ch) = term.framing.fill_byte_spec {
                let mut char_buf = [0u8; 4];
                let decoded = ch.encode_utf8(&mut char_buf);
                if let Some(unmapped) =
                    dfdl_core::encoding::find_unmappable_char(decoded, parsed_kind)
                {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: fillByte character '{}' is not representable in encoding '{}'",
                        unmapped, parsed_kind
                    );
                    return Err(DFDLError::sde(dfdl_types::SdeKind::RuntimeSde, &msg));
                }
                let encoded = dfdl_core::encoding::try_encode_text_string(decoded, parsed_kind)?;
                if encoded.len() != 1 {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: fillByte property must be a single-byte character for encoding '{}', but '{}' takes {} bytes",
                        parsed_kind, decoded, encoded.len()
                    );
                    return Err(DFDLError::sde(dfdl_types::SdeKind::RuntimeSde, &msg));
                }
                if let Some(&b) = encoded.first() {
                    result.fill_byte = Some(b);
                }
            }
        }
        result.encoding = Some(parsed_kind);
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_runtime_direction_skip_matrix() {
        assert!(RuntimeDirection::Parse.is_parsing());
        assert!(!RuntimeDirection::Unparse.is_parsing());
        assert!(RuntimeDirection::Parse.skips_variable_direction(VariableDirection::UnparseOnly));
        assert!(!RuntimeDirection::Parse.skips_variable_direction(VariableDirection::ParseOnly));
        assert!(!RuntimeDirection::Parse.skips_variable_direction(VariableDirection::Both));
        assert!(RuntimeDirection::Unparse.skips_variable_direction(VariableDirection::ParseOnly));
        assert!(!RuntimeDirection::Unparse.skips_variable_direction(VariableDirection::UnparseOnly));
        assert!(!RuntimeDirection::Unparse.skips_variable_direction(VariableDirection::Both));
    }

    #[test]
    fn test_diagnostics_drain_and_telemetry_merge() {
        let mut diag = RuntimeDiagnostics::default();
        let mut vmap = VariableMap::new();
        vmap.warnings.push(String::from("warn-1"));
        diag.drain_variable_warnings(&mut vmap);
        assert!(vmap.warnings.is_empty());
        assert_eq!(diag.warnings, alloc::vec![String::from("warn-1")]);

        let mut other = RuntimeDiagnostics::default();
        other.push_error(DFDLError::validation(
            dfdl_types::ValidationKind::MinOccurs,
            "v1",
        ));
        other.errors_dropped = 2;
        other.warnings.push(String::from("warn-2"));
        diag.extend_from(other);
        assert_eq!(diag.errors.len(), 1);
        assert_eq!(diag.errors_dropped, 2);
        assert_eq!(diag.warnings.len(), 2);

        let mut tel = FusedExecTelemetry {
            force_general_exec: true,
            hits: 3,
            fallbacks: 1,
            runtime_bool_revalidations: 2,
        };
        let mut child = tel.forked();
        assert!(child.force_general_exec);
        assert_eq!(
            (
                child.hits,
                child.fallbacks,
                child.runtime_bool_revalidations
            ),
            (0, 0, 0)
        );
        child.record_hit();
        child.record_fallback();
        child.record_fallback();
        child.record_bool_revalidation();
        tel.merge_from(child);
        assert_eq!(
            (tel.hits, tel.fallbacks, tel.runtime_bool_revalidations),
            (4, 3, 3)
        );
    }
}
