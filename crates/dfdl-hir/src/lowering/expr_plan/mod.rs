//! HIR-to-SIR expression plan and suspension lowering.

use alloc::vec;
use alloc::vec::Vec;
use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::variables::VariableMap;
use dfdl_sir::semantic::{
    CompiledExprEntry, DependencyDirection, ExprDependencies, ExprId, ExprOrigin,
    PathDependencyKind, Requirement, SuspensionPlan, TermExprPlan,
};
use dfdl_sir::types::{DfdlProp, NodeId};
use dfdl_types::error::DFDLResult;
use dfdl_types::limits::MAX_COMPILE_FIXED_POINT_ITERS;
use dfdl_types::UnqualifiedPathStepPolicy;

use crate::ir::{CompiledTerm, CompiledType, TermKind};

mod ast_analysis;
mod const_fold;
mod dfs;

use ast_analysis::*;
use const_fold::{build_static_var_table, try_fold_const_expr};
use dfs::*;

/// Converts a folded constant [`dfdl_core::infoset::DfdlValue`] into its [`dfdl_sir::semantic::StaticExprType`].
fn static_type_of_value(val: &dfdl_core::infoset::DfdlValue) -> dfdl_sir::semantic::StaticExprType {
    use dfdl_core::infoset::DfdlValue;
    use dfdl_sir::semantic::StaticExprType;
    match val {
        DfdlValue::Boolean(_) => StaticExprType::Boolean,
        DfdlValue::Byte(_)
        | DfdlValue::Short(_)
        | DfdlValue::Int(_)
        | DfdlValue::Long(_)
        | DfdlValue::UnsignedByte(_)
        | DfdlValue::UnsignedShort(_)
        | DfdlValue::UnsignedInt(_)
        | DfdlValue::UnsignedLong(_) => StaticExprType::Integer,
        DfdlValue::Decimal(_) => StaticExprType::Decimal,
        DfdlValue::Float(_) => StaticExprType::Float,
        DfdlValue::Double(_) => StaticExprType::Double,
        DfdlValue::String(_) => StaticExprType::String,
        DfdlValue::HexBinary(_) => StaticExprType::HexBinary,
        DfdlValue::Date(_) => StaticExprType::Date,
        DfdlValue::Time(_) => StaticExprType::Time,
        DfdlValue::DateTime(_) => StaticExprType::DateTime,
    }
}

/// Pushes `item` into `vec` only if not already present (preserving deterministic insertion order).
///
/// # Arguments
///
/// - `vec`: Destination deduplicated vector.
/// - `item`: Candidate element to append if absent.
///
/// # Complexity
///
/// Linear `O(n)` scan per insertion; suitable for small bounded sets (`<= MAX_COMPILE_NODE_CONTEXTS`
/// or per-term variable/target lists) without hash-table allocation overhead in `#![no_std]`.
#[inline]
pub(super) fn push_unique<T: PartialEq>(vec: &mut Vec<T>, item: T) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

/// Merges unique elements from `src` into `dst` while preserving first-seen order.
///
/// # Arguments
///
/// - `dst`: Destination deduplicated vector.
/// - `src`: Source slice of `Copy + PartialEq` items to merge.
///
/// # Complexity
///
/// `O(|dst| * |src|)` preserving deterministic insertion order across repeated Pass-4 joins.
pub(super) fn extend_unique<T: Copy + PartialEq>(dst: &mut Vec<T>, src: &[T]) {
    for &item in src {
        push_unique(dst, item);
    }
}

/// Evaluates the 3-state suspension [`Requirement`] induced by `deps` on `reader_id`.
///
/// Combines direct expression hazards (`has_forward_ovc_dep` -> `Required`; unresolved paths,
/// unresolved variable reads, unparsed sub-expressions, or `dfdl:property` -> `Unknown`),
/// per-target suspension inheritance, `contentLength`/`valueLength` sensitivity (marking
/// `deps.has_forward_length_dep = true` when a length target is downstream/enclosing/unknown
/// with bit-offset sensitivity, OVC descendants, or suspensions, or when a backward target itself
/// can suspend), and `$var` write-ordering hazards via `var_read_suspension_req`.
///
/// # Arguments
///
/// - `reader_id`: Term whose expression is evaluated.
/// - `deps`: Mutable `ExprDependencies` (updated with `has_forward_length_dep` when triggered).
/// - `dfs`: Precomputed multi-context DFS info.
/// - `var_writers`: Reverse map from `VarSlot.0` to writer `NodeId`s.
/// - `bit_offset_reqs`: Precomputed per-term content bit-offset sensitivity requirements.
/// - `ovc_sets`: Precomputed per-term descendant OVC node sets.
/// - `suspension_reqs`: Current Pass-4 per-term 3-state suspension requirements.
///
/// # Returns
///
/// Conservative `Requirement` for suspending on `deps` during unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength` / `dfdl:valueLength`)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
fn deps_suspension_requirement(
    reader_id: NodeId,
    deps: &mut ExprDependencies,
    dfs: &StaticDfsInfo,
    var_writers: &[Vec<NodeId>],
    bit_offset_reqs: &[Requirement],
    ovc_sets: &[Vec<NodeId>],
    suspension_reqs: &[Requirement],
) -> Requirement {
    let mut req = Requirement::NotRequired;
    // Direct value read of a forward/enclosing/unknown OVC subtree requires suspension.
    if deps.has_forward_ovc_dep {
        req = req.join(Requirement::Required);
    }
    // Any unresolved static analysis artifact forces conservative `Unknown`.
    if deps.has_unknown_path_dep
        || deps.has_unresolved_var_read
        || deps.has_unparsed_subexpr
        || deps.uses_dynamic_property_fn
    {
        req = req.join(Requirement::Unknown);
    }

    // Inspect each resolved path reference for target suspension inheritance and length sensitivity.
    for pref in &deps.path_refs {
        // Length queries inspect target serialized extent rather than logical value alone.
        let is_length_fn = matches!(
            pref.kind,
            PathDependencyKind::ContentLength | PathDependencyKind::ValueLength
        );
        // Enclosing and unknown directions are treated conservatively alongside forward targets.
        let is_fwd_like = matches!(
            pref.direction,
            DependencyDirection::Forward
                | DependencyDirection::Enclosing
                | DependencyDirection::Unknown
        );
        for &tid in &pref.target_nodes {
            // Look up the current target suspension status; missing slots default conservatively.
            let tslot = tid.0 as usize;
            let tgt_susp = suspension_reqs
                .get(tslot)
                .copied()
                .unwrap_or(Requirement::Unknown);
            // Any expression referencing a suspending or uncertain target inherits its requirement.
            if tgt_susp.is_needed() {
                req = req.join(tgt_susp);
            }
            // Length functions (`contentLength`/`valueLength`) have extra bit-offset/OVC sensitivity.
            if is_length_fn {
                // Target bit-offset sensitivity affects byte/alignment-padded content regions.
                let tgt_offset_req = bit_offset_reqs
                    .get(tslot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                // Presence of any `outputValueCalc` inside target's subtree can alter its unparsed length.
                let tgt_has_ovc = ovc_sets.get(tslot).is_some_and(|s| !s.is_empty());
                // Forward/enclosing/unknown length targets suspend if offset-sensitive, OVC-bearing,
                // or suspending; backward length targets suspend only if the target itself suspends.
                if (is_fwd_like
                    && (tgt_offset_req.is_needed() || tgt_has_ovc || tgt_susp.is_needed()))
                    || (!is_fwd_like && tgt_susp.is_needed())
                {
                    deps.has_forward_length_dep = true;
                    // Distinguish proven `Required` triggers from pure `Unknown` uncertainty.
                    let len_req = if tgt_has_ovc
                        || tgt_offset_req == Requirement::Required
                        || tgt_susp == Requirement::Required
                    {
                        Requirement::Required
                    } else {
                        Requirement::Unknown
                    };
                    req = req.join(len_req);
                }
            }
        }
        // Unresolved target list on `contentLength`/`valueLength` cannot rule out forward length dependency.
        if is_length_fn && pref.target_nodes.is_empty() {
            deps.has_forward_length_dep = true;
            req = req.join(Requirement::Unknown);
        }
    }

    // Check every `$var` read against all writer terms in the schema.
    for &slot in &deps.var_reads {
        // Empty slice means no `setVariable`/`newVariableInstance` writes this slot (safe initial value only).
        let writers = var_writers
            .get(slot.0 as usize)
            .map_or(&[][..], Vec::as_slice);
        req = req.join(var_read_suspension_req(
            dfs,
            reader_id,
            writers,
            suspension_reqs,
        ));
    }

    req
}

/// Aggregate output returned by `lower_expr_and_suspension_plans`.
///
/// Bundles per-term expression plans, per-term suspension metadata, the unified expression
/// inventory, and the schema-wide `unparsed_start_bits` tracking requirement produced during
/// Semantic IR lowering.
///
/// # Postconditions
///
/// - `expr_plans.len() == slot_len` and `suspensions.len() == slot_len`.
/// - Every `ExprId(i)` stored in `expr_plans` indexes `expr_inventory[i as usize]`.
/// - `unparsed_start_bits_req` equals `Requirement::NotRequired` only when no expression
///   invokes `contentLength`/`valueLength`, fails parsing, or uses `dfdl:property`.
pub struct LoweredExprPlans {
    /// Per-term expression plans indexed by `NodeId.0` (`0..slot_len`).
    pub expr_plans: Vec<TermExprPlan>,
    /// Per-term suspension and bit-offset plans indexed by `NodeId.0` (`0..slot_len`).
    pub suspensions: Vec<SuspensionPlan>,
    /// Dense unified inventory of every compiled expression entry indexed by `ExprId.0`.
    pub expr_inventory: Vec<CompiledExprEntry>,
    /// Schema-wide 3-state requirement for tracking element start bit offsets during unparsing
    /// (needed when any expression uses `contentLength`/`valueLength`, or `Unknown` if unparsed/dynamic).
    pub unparsed_start_bits_req: Requirement,
}

/// Lowers per-term expression plans ([`TermExprPlan`]), dependency-guided suspension metadata
/// ([`SuspensionPlan`]), the unified [`CompiledExprEntry`] inventory, and the 3-state
/// `unparsed_start_bits` [`Requirement`] once during schema compilation.
///
/// Executes the four-pass Semantic IR expression pipeline:
/// - **Pre-pass**: Computes multi-context DFS intervals (`build_static_dfs_info`) and per-term
///   bit-offset sensitivity (`compute_bit_offset_sensitivity`).
/// - **Pass 1**: Populates multi-context flags, enclosing element stacks, direct `dfdl:length`
///   variable slots, and `setVariable`/`newVariableInstance` `VarSlot` handles.
/// - **Pass 2**: Aggregates bottom-up subtree OVC node sets, variable write sets, and the
///   schema-wide `VarSlot -> writers` reverse map.
/// - **Pass 3**: Compiles OVC, `setVariable`, and all dynamic/statement expressions into
///   `expr_inventory`, lowering eligible `BoundExprOp` fast paths and wiring `ExprId` handles.
/// - **Pass 4**: Runs bounded fixed-point propagation (`MAX_COMPILE_FIXED_POINT_ITERS`) for
///   3-state suspension reachability and subtree dependency metadata, degrading conservatively to
///   `Requirement::Unknown` if the iteration cap is reached.
///
/// # Arguments
///
/// - `root_element_id`: Schema root element `NodeId`.
/// - `terms`: Compiled HIR term arena.
/// - `variable_map`: Schema `VariableMap` containing defined variable slots.
/// - `unqualified_path_step_policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
/// - `slot_len`: Number of `NodeId` slots (`0` returns empty plans with `NotRequired`).
///
/// # Returns
///
/// [`LoweredExprPlans`] ready for ingestion into `SemanticSchema`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if schema graph traversal depth exceeds
/// `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
pub fn lower_expr_and_suspension_plans(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    slot_len: usize,
) -> DFDLResult<LoweredExprPlans> {
    lower_expr_and_suspension_plans_with_options(
        root_element_id,
        terms,
        variable_map,
        unqualified_path_step_policy,
        slot_len,
        true,
    )
}

/// Like [`lower_expr_and_suspension_plans`], with explicit control over constant folding (`S8`).
pub fn lower_expr_and_suspension_plans_with_options(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    slot_len: usize,
    enable_const_folding: bool,
) -> DFDLResult<LoweredExprPlans> {
    // Degenerate empty-arena fast exit requires no DFS or start-bit tracking.
    if slot_len == 0 {
        return Ok(LoweredExprPlans {
            expr_plans: Vec::new(),
            suspensions: Vec::new(),
            expr_inventory: Vec::new(),
            // No expressions exist in an empty schema, so start-bit tracking is proven unnecessary.
            unparsed_start_bits_req: Requirement::NotRequired,
        });
    }

    // Pre-pass A: build multi-context DFS intervals, ancestor stacks, and unordered/repeating flags.
    let dfs = build_static_dfs_info(root_element_id, terms, slot_len)?;
    // Pre-pass A2: compute immutable, non-external compile-time constant variable table (Lot S1).
    let static_vars = build_static_var_table(root_element_id, terms, variable_map);

    // Pre-pass B: compute per-term content bit-offset sensitivity for `contentLength`/`valueLength`.
    let mut bit_visiting = vec![false; slot_len];
    let mut bit_computed = vec![false; slot_len];
    let mut bit_offset_reqs = vec![Requirement::NotRequired; slot_len];
    for term in terms {
        // Top-level (`depth == 0`) calls populate `bit_offset_reqs[term.id]` directly.
        let _ = compute_bit_offset_sensitivity(
            terms,
            term.id,
            0,
            &mut bit_visiting,
            &mut bit_computed,
            &mut bit_offset_reqs,
        );
    }

    // Pass 1: resolve direct VarSlots and multi-context markers on every term.
    let mut expr_plans = vec![TermExprPlan::default(); slot_len];
    for term in terms {
        let slot = term.id.0 as usize;
        // Skip terms whose `NodeId` exceeds `slot_len` (defensive guard for partial arenas).
        let Some(ep) = expr_plans.get_mut(slot) else {
            continue;
        };
        // A term is multi-context if reached via >1 element stack, >1 term stack, or overflowed.
        // Multiple element ancestor stacks indicate reuse under distinct parent elements.
        let multi_elem = dfs.elem_contexts.get(slot).is_some_and(|c| c.len() > 1);
        // Multiple term stacks can occur even under one element if a group is reused inside choices/sequences.
        let multi_term = dfs.term_contexts.get(slot).is_some_and(|c| c.len() > 1);
        // Context overflow implies > `MAX_COMPILE_NODE_CONTEXTS` distinct paths reached this term.
        let overflowed = dfs.context_overflow.get(slot).copied().unwrap_or(false);
        ep.is_multi_context = multi_elem || multi_term || overflowed;
        ep.context_overflow = overflowed;
        // Copy all recorded element ancestor stacks and the primary root-reachable stack.
        ep.elem_contexts = dfs.elem_contexts.get(slot).cloned().unwrap_or_default();
        ep.primary_elem_context = dfs
            .primary_elem_contexts
            .get(slot)
            .cloned()
            .unwrap_or_default();

        // Pre-resolve direct `dfdl:length="{$var}"` into an O(1) VarSlot handle.
        // Only direct `ExprAst::Variable` expressions qualify; arithmetic falls back to `length_expr`.
        if let Some(DfdlProp::Expression(ref len_expr)) = term.properties.length_prop {
            if let ExprAst::Variable(ref qn) = len_expr.ast {
                // Use the `length` property's own lexical namespace scope (e.g. from `defineFormat`).
                let len_ns = term
                    .properties
                    .binding_namespaces(dfdl_core::expr::PropertyKey::Length);
                ep.direct_length_var =
                    resolve_var_expr_slot(root_element_id, terms, len_ns, variable_map, qn);
            }
        }
        // Pre-resolve target `VarSlot`s for `setVariable` and `newVariableInstance` statements.
        // QNames in compiled statement lists are already namespace-resolved during schema build.
        ep.set_var_slots = term
            .properties
            .set_variables_compiled
            .iter()
            .map(|(qn, _, _)| variable_map.resolve_slot(qn))
            .collect();
        ep.nvi_var_slots = term
            .properties
            .new_variable_instances_compiled
            .iter()
            .map(|(qn, _, _)| variable_map.resolve_slot(qn))
            .collect();
    }

    // Pass 2: subtree OVC nodes & variable write sets.
    let mut ovc_sets = vec![Vec::new(); slot_len];
    let mut write_sets = vec![Vec::new(); slot_len];
    let mut st_state = SubtreeSetsState {
        terms,
        expr_plans: &expr_plans,
        visiting: vec![false; slot_len],
        computed: vec![false; slot_len],
        ovc_sets: &mut ovc_sets,
        write_sets: &mut write_sets,
    };
    // Traverse every term (root-reachable or detached) so shared groups also cache subtree sets.
    for term in terms {
        collect_subtree_ovc_and_writes(&mut st_state, term.id, 0)?;
    }
    // Build reverse index mapping each `VarSlot` to every term that mutates it.
    let var_writers = collect_var_writers(terms, &expr_plans, variable_map);

    // Pass 3: analyze OVC, setVariable, and all dynamic/statement expressions into the unified ExprId inventory.
    // Tracks whether any unparse-affecting expression on a term failed to parse into an AST.
    let mut unparsed_unparse_flags = vec![false; slot_len];
    // Schema-wide start-bit recording requirement (upgraded monotonically across every expression).
    let mut start_bits_req = Requirement::NotRequired;
    // Per-term list of unparse-affecting dynamic property / NVI dependencies evaluated in Pass 4.
    let mut dyn_unparse_deps_per_term: Vec<Vec<ExprDependencies>> = vec![Vec::new(); slot_len];
    let mut expr_inventory: Vec<CompiledExprEntry> = Vec::new();
    let mut suspensions = vec![SuspensionPlan::empty_for_lowering(); slot_len];

    // Update schema-wide `unparsed_start_bits_req` whenever an expression uses length functions or fails analysis.
    let record_start_bits = |deps: &ExprDependencies, parsed: bool, req: &mut Requirement| {
        if deps.uses_length_fn {
            // `contentLength`/`valueLength` requires recording element start bit offsets during unparsing.
            *req = req.join(Requirement::Required);
        } else if !parsed || deps.has_unparsed_subexpr || deps.uses_dynamic_property_fn {
            // Unparsed expressions or `dfdl:property` indirection might invoke length functions dynamically.
            *req = req.join(Requirement::Unknown);
        }
    };

    for term in terms {
        let slot = term.id.0 as usize;
        let Some(ep) = expr_plans.get_mut(slot) else {
            continue;
        };
        let Some(sp) = suspensions.get_mut(slot) else {
            continue;
        };
        // Seed each term's SuspensionPlan with precomputed bit-offset sensitivity and subtree sets.
        let bo_req = bit_offset_reqs
            .get(slot)
            .copied()
            .unwrap_or(Requirement::Unknown);
        sp.bit_offset_req = bo_req;
        sp.content_depends_on_bit_offset = bo_req.is_needed();
        // Copy Pass-2 descendant OVC nodes and subtree variable writes onto the SuspensionPlan.
        sp.subtree_ovc_nodes = ovc_sets.get(slot).cloned().unwrap_or_default();
        sp.writes_vars = write_sets.get(slot).cloned().unwrap_or_default();

        // 3a. Lower `dfdl:outputValueCalc` expression, using the property's lexical namespace scope.
        if let Some(ref ovc_prop) = term.properties.output_value_calc_prop {
            let ovc_origin = ExprOrigin::OutputValueCalc;
            // OVC may originate from a `defineFormat` with different XML prefix bindings than `term`.
            let ovc_ns = term
                .properties
                .binding_namespaces(dfdl_core::expr::PropertyKey::OutputValueCalc);
            let (ast_opt, ovc_deferred_err) =
                parse_calc_expr_spec(ovc_prop, "Invalid dfdl:outputValueCalc expression");
            let (deps, parsed) = if let Some(ref ast) = ast_opt {
                // Analyze OVC AST against `ovc_ns`, DFS order, and Pass-2 OVC subtree sets.
                (
                    analyze_expr_ast(
                        ast,
                        &ExprAnalysisCtx {
                            root_element_id,
                            terms,
                            dfs: &dfs,
                            term,
                            ns_env: ovc_ns,
                            vmap: variable_map,
                            ovc_sets: &ovc_sets,
                            policy: unqualified_path_step_policy,
                        },
                    ),
                    true,
                )
            } else {
                // Unparseable OVC expression forces conservative `Unknown` suspension tracking.
                if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                    *u = true;
                }
                sp.has_unknown_dep = true;
                (ExprDependencies::default(), false)
            };
            // Lot S1: fold pure constant OVC expressions (eliminates suspensions while retaining AST).
            let folded_val = enable_const_folding.then_some(()).and_then(|()| {
                ast_opt.as_ref().and_then(|ast| {
                    try_fold_const_expr(
                        ast,
                        ovc_origin,
                        root_element_id,
                        terms,
                        ovc_ns,
                        variable_map,
                        &static_vars,
                    )
                })
            });
            let (deps, bound_op) = if let Some(val) = folded_val {
                let const_deps = ExprDependencies {
                    static_type: static_type_of_value(&val),
                    ..ExprDependencies::default()
                };
                (
                    const_deps,
                    Some(dfdl_sir::semantic::BoundExprOp::Literal(val)),
                )
            } else {
                let op = lower_bound_expr_op(
                    ast_opt.as_ref(),
                    root_element_id,
                    terms,
                    ovc_ns,
                    variable_map,
                );
                (deps, op)
            };
            // Propagate start-bit requirements, variable reads, length usage, and forward targets.
            record_start_bits(&deps, parsed, &mut start_bits_req);
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            sp.uses_length_fn |= deps.uses_length_fn;
            sp.has_unknown_dep |= deps.has_unknown_path_dep
                || deps.has_unresolved_var_read
                || deps.has_unparsed_subexpr
                || deps.uses_dynamic_property_fn;
            // Collect non-backward path targets so `UnparserEngine` can track suspension readiness.
            for pref in &deps.path_refs {
                if matches!(
                    pref.direction,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                ) {
                    extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                }
            }
            // Allocate `ExprId`, extract optional namespace override, XML source line, and fast path.
            let eid = ExprId(expr_inventory.len() as u32);
            // Store `ns_env` only when the OVC binding's namespace scope diverges from `term`.
            let ns_override = (!ovc_ns.is_empty()
                && ovc_ns != term.properties.in_scope_namespaces.as_slice())
            .then(|| ovc_ns.to_vec());
            let source_line = term
                .properties
                .binding_source_line(dfdl_core::expr::PropertyKey::OutputValueCalc);
            let needs_infoset_doc = ast_opt
                .as_ref()
                .map_or(!parsed, dfdl_core::expr::ExprAst::needs_infoset_doc);
            // Record entry in unified inventory and wire O(1) handles onto `TermExprPlan`.
            expr_inventory.push(CompiledExprEntry {
                id: eid,
                owner: term.id,
                origin: ovc_origin,
                ast: ast_opt,
                bound_op,
                deps: deps.clone(),
                parsed,
                needs_infoset_doc,
                deferred_error: ovc_deferred_err.map(alloc::boxed::Box::new),
                ns_env: ns_override,
                source_line,
            });
            // Register `eid` in the term's complete expression list and O(1) `ovc_expr` slot.
            ep.expr_ids.push(eid);
            ep.record_direct_handle(ovc_origin, eid);
            // Retain OVC dependency summary on `TermExprPlan` only when AST analysis succeeded.
            if parsed {
                ep.ovc_deps = Some(deps);
            }
        }

        // 3b. Lower `dfdl:setVariable` value expressions (pre-compiled AST, braced `{ expr }`, or static literal).
        for (sv_idx, (_, ast_opt, raw)) in term.properties.set_variables_compiled.iter().enumerate()
        {
            let sv_origin = ExprOrigin::SetVariable(sv_idx);
            // Analyze pre-compiled AST first, then braced `{ expr }` fallback, else treat as static literal.
            let (deps, parsed, entry_ast, sv_deferred_err) = if let Some(ast) = ast_opt {
                // Pre-compiled `setVariable` expression AST.
                (
                    analyze_expr_ast(
                        ast,
                        &ExprAnalysisCtx {
                            root_element_id,
                            terms,
                            dfs: &dfs,
                            term,
                            ns_env: &term.properties.in_scope_namespaces,
                            vmap: variable_map,
                            ovc_sets: &ovc_sets,
                            policy: unqualified_path_step_policy,
                        },
                    ),
                    true,
                    Some(ast.clone()),
                    None,
                )
            } else if let Some((parsed_opt, ok, deferred_err)) = compile_braced_expr_spec(raw, None)
            {
                if let Some(ast) = parsed_opt {
                    // Raw `{ expr }` parsed cleanly during Semantic IR lowering.
                    (
                        analyze_expr_ast(
                            &ast,
                            &ExprAnalysisCtx {
                                root_element_id,
                                terms,
                                dfs: &dfs,
                                term,
                                ns_env: &term.properties.in_scope_namespaces,
                                vmap: variable_map,
                                ovc_sets: &ovc_sets,
                                policy: unqualified_path_step_policy,
                            },
                        ),
                        ok,
                        Some(ast),
                        None,
                    )
                } else {
                    // Unparseable `setVariable` expression marks this term for conservative `Unknown`.
                    if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                        *u = true;
                    }
                    sp.has_unknown_dep = true;
                    (ExprDependencies::default(), false, None, deferred_err)
                }
            } else {
                // Static string/numeric literal requires no expression AST or dynamic dependencies.
                (ExprDependencies::default(), true, None, None)
            };
            // Lot S1: fold pure constant `setVariable` expression (preserves AST for parity testing).
            let folded_sv = enable_const_folding.then_some(()).and_then(|()| {
                entry_ast.as_ref().and_then(|ast| {
                    try_fold_const_expr(
                        ast,
                        sv_origin,
                        root_element_id,
                        terms,
                        &term.properties.in_scope_namespaces,
                        variable_map,
                        &static_vars,
                    )
                })
            });
            let (deps, bound_op) = if let Some(val) = folded_sv {
                let const_deps = ExprDependencies {
                    static_type: static_type_of_value(&val),
                    ..ExprDependencies::default()
                };
                (
                    const_deps,
                    Some(dfdl_sir::semantic::BoundExprOp::Literal(val)),
                )
            } else {
                let op = lower_bound_expr_op(
                    entry_ast.as_ref(),
                    root_element_id,
                    terms,
                    &term.properties.in_scope_namespaces,
                    variable_map,
                );
                (deps, op)
            };
            // Merge `setVariable` expression dependencies into the term's `SuspensionPlan`.
            // Upgrade schema-wide start-bit requirement if `setVariable` uses length fns or fails parse.
            record_start_bits(&deps, parsed, &mut start_bits_req);
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            sp.uses_length_fn |= deps.uses_length_fn;
            sp.has_unknown_dep |= deps.has_unknown_path_dep
                || deps.has_unresolved_var_read
                || deps.has_unparsed_subexpr
                || deps.uses_dynamic_property_fn;
            // Collect non-backward path targets referenced by this `setVariable` expression.
            for pref in &deps.path_refs {
                if matches!(
                    pref.direction,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                ) {
                    extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                }
            }
            // Extract optional 1-based XML source line from `CompiledTerm.properties.ext`.
            let eid = ExprId(expr_inventory.len() as u32);
            let source_line = term
                .properties
                .ext
                .as_deref()
                .and_then(|e| e.set_variable_lines.get(sv_idx).copied().flatten())
                .and_then(|l| u32::try_from(l).ok());
            let needs_infoset_doc = entry_ast
                .as_ref()
                .map_or(!parsed, dfdl_core::expr::ExprAst::needs_infoset_doc);
            // Append `setVariable` entry and preserve 1:1 index alignment in `ep.set_var_deps`.
            expr_inventory.push(CompiledExprEntry {
                id: eid,
                owner: term.id,
                origin: sv_origin,
                ast: entry_ast,
                bound_op,
                deps: deps.clone(),
                parsed,
                needs_infoset_doc,
                deferred_error: sv_deferred_err.map(alloc::boxed::Box::new),
                ns_env: None,
                source_line,
            });
            // Bind O(1) `SetVariable(sv_idx)` handle and record dependencies for Pass 4.
            ep.expr_ids.push(eid);
            ep.record_direct_handle(sv_origin, eid);
            ep.set_var_deps.push(deps);
        }

        // 3c. Lower all remaining dynamic properties, escape-scheme properties, and annotation statements.
        let collected = collect_term_dynamic_and_statement_exprs(term);
        for spec in collected {
            let LoweredExprSpec {
                origin,
                ast: ast_opt,
                parsed,
                deferred_error,
            } = spec;
            // Determine whether this origin executes during unparsing and resolve its lexical scope.
            let affects_unparse = origin.affects_unparse_suspension();
            let prop_key = origin.property_key_name();
            // Property-backed expressions use their binding's lexical namespaces; statements use term scope.
            let origin_ns = prop_key
                .as_ref()
                .map_or(term.properties.in_scope_namespaces.as_slice(), |pk| {
                    term.properties.binding_namespaces(pk.clone())
                });
            let deps = if let Some(ref ast) = ast_opt {
                analyze_expr_ast(
                    ast,
                    &ExprAnalysisCtx {
                        root_element_id,
                        terms,
                        dfs: &dfs,
                        term,
                        ns_env: origin_ns,
                        vmap: variable_map,
                        ovc_sets: &ovc_sets,
                        policy: unqualified_path_step_policy,
                    },
                )
            } else {
                // Unparsed expression retains empty dependencies while `parsed == false` flags `Unknown`.
                ExprDependencies::default()
            };
            // Lot S1: fold pure constant expressions (dynamic props, length, occursCount, assert,
            // discriminator, choiceDispatchKey, NVI, IVC) while keeping `ast` for parity checks.
            let folded_val = enable_const_folding.then_some(()).and_then(|()| {
                ast_opt.as_ref().and_then(|ast| {
                    try_fold_const_expr(
                        ast,
                        origin,
                        root_element_id,
                        terms,
                        origin_ns,
                        variable_map,
                        &static_vars,
                    )
                })
            });
            let (deps, bound_op) = if let Some(val) = folded_val {
                let const_deps = ExprDependencies {
                    static_type: static_type_of_value(&val),
                    ..ExprDependencies::default()
                };
                (
                    const_deps,
                    Some(dfdl_sir::semantic::BoundExprOp::Literal(val)),
                )
            } else {
                let op = lower_bound_expr_op(
                    ast_opt.as_ref(),
                    root_element_id,
                    terms,
                    origin_ns,
                    variable_map,
                );
                (deps, op)
            };
            record_start_bits(&deps, parsed, &mut start_bits_req);
            // Unparse-affecting parse failures must degrade suspension analysis for `term`.
            if !parsed && affects_unparse {
                if let Some(u) = unparsed_unparse_flags.get_mut(slot) {
                    *u = true;
                }
                sp.has_unknown_dep = true;
            }
            // Record `BoundExprOp` fast path and push inventory entry; `uses_length_fn` applies
            // across all origins while `reads_vars`/`forward_target_nodes` only track unparse ones.
            extend_unique(&mut ep.dynamic_prop_var_reads, &deps.var_reads);
            ep.dynamic_prop_has_length_fn |= deps.uses_length_fn;
            sp.uses_length_fn |= deps.uses_length_fn;

            // Only unparse-participating expressions feed into `SuspensionPlan` forward/unknown sets.
            if affects_unparse {
                extend_unique(&mut sp.reads_vars, &deps.var_reads);
                ep.dynamic_prop_has_forward_dep |= deps.has_forward_path_dep
                    || deps.has_unknown_path_dep
                    || deps.has_unresolved_var_read
                    || deps.has_unparsed_subexpr
                    || deps.uses_dynamic_property_fn;
                sp.has_unknown_dep |= deps.has_unknown_path_dep
                    || deps.has_unresolved_var_read
                    || deps.has_unparsed_subexpr
                    || deps.uses_dynamic_property_fn;
                // Record candidate downstream/enclosing targets for suspension readiness checks.
                for pref in &deps.path_refs {
                    if matches!(
                        pref.direction,
                        DependencyDirection::Forward
                            | DependencyDirection::Enclosing
                            | DependencyDirection::Unknown
                    ) {
                        extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                    }
                }
                // Retain full `ExprDependencies` for Pass 4 `deps_suspension_requirement` evaluation.
                if let Some(dyn_list) = dyn_unparse_deps_per_term.get_mut(slot) {
                    dyn_list.push(deps.clone());
                }
            }

            // Pass 3c: lower remaining dynamic properties and annotation statements.
            // Record `ns_override` and XML `source_line` (via PropertyStore or NVI statement table).
            let eid = ExprId(expr_inventory.len() as u32);
            // Omit `ns_env` override when the origin uses the owner's own lexical namespace scope.
            let ns_override = (!origin_ns.is_empty()
                && origin_ns != term.properties.in_scope_namespaces.as_slice())
            .then(|| origin_ns.to_vec());
            // Prefer property-store source line; fall back to `NewVariableInstance` statement lines.
            let source_line = prop_key
                .and_then(|pk| term.properties.binding_source_line(pk))
                .or_else(|| match origin {
                    ExprOrigin::NewVariableInstance(idx) => term
                        .properties
                        .ext
                        .as_deref()
                        .and_then(|e| e.new_variable_instance_lines.get(idx).copied().flatten())
                        .and_then(|l| u32::try_from(l).ok()),
                    _ => None,
                });
            let needs_infoset_doc = ast_opt
                .as_ref()
                .map_or(!parsed, dfdl_core::expr::ExprAst::needs_infoset_doc);
            // Register expression entry and bind both `expr_ids` and any O(1) handle on `TermExprPlan`.
            expr_inventory.push(CompiledExprEntry {
                id: eid,
                owner: term.id,
                origin,
                ast: ast_opt,
                bound_op,
                deps,
                parsed,
                needs_infoset_doc,
                deferred_error: deferred_error.map(alloc::boxed::Box::new),
                ns_env: ns_override,
                source_line,
            });
            // Append to term inventory list and wire direct O(1) slot if applicable.
            ep.expr_ids.push(eid);
            ep.record_direct_handle(origin, eid);
        }
    }

    // Pass 4: bounded fixed-point propagation for 3-state suspension reachability & subtree metadata.
    // Start every term at `NotRequired` and join dependencies upward monotonically.
    let mut suspension_reqs = vec![Requirement::NotRequired; slot_len];
    let mut changed = true;
    let mut iterations = 0usize;
    // Iterate until no term's requirement or subtree dependency summary grows, capped at `MAX_COMPILE_FIXED_POINT_ITERS`.
    while changed && iterations < MAX_COMPILE_FIXED_POINT_ITERS {
        changed = false;
        iterations = iterations.saturating_add(1);
        for term in terms {
            let slot = term.id.0 as usize;
            // Seed with `Unknown` if any unparse-affecting expression on this term failed to parse.
            let mut term_req = if unparsed_unparse_flags.get(slot).copied().unwrap_or(false) {
                Requirement::Unknown
            } else {
                Requirement::NotRequired
            };
            // Join suspension requirements from OVC, `setVariable`, and dynamic unparse properties.
            if let Some(ep) = expr_plans.get_mut(slot) {
                // OVC expression suspension requirement (also back-populates `has_forward_length_dep`).
                if let Some(ref mut ovc) = ep.ovc_deps {
                    term_req = term_req.join(deps_suspension_requirement(
                        term.id,
                        ovc,
                        &dfs,
                        &var_writers,
                        &bit_offset_reqs,
                        &ovc_sets,
                        &suspension_reqs,
                    ));
                }
                // `dfdl:setVariable` expression suspension requirements.
                for sv_dep in &mut ep.set_var_deps {
                    term_req = term_req.join(deps_suspension_requirement(
                        term.id,
                        sv_dep,
                        &dfs,
                        &var_writers,
                        &bit_offset_reqs,
                        &ovc_sets,
                        &suspension_reqs,
                    ));
                }
                // Any dynamic framing/representation property with forward/unknown deps suspends the term.
                if ep.dynamic_prop_has_forward_dep {
                    term_req = term_req.join(Requirement::Required);
                }
            }
            // Individual unparse-affecting dynamic properties and `newVariableInstance` defaults.
            if let Some(dyn_deps) = dyn_unparse_deps_per_term.get_mut(slot) {
                // Re-evaluate each unparse-affecting dynamic dependency against updated `suspension_reqs`.
                for dyn_dep in dyn_deps {
                    term_req = term_req.join(deps_suspension_requirement(
                        term.id,
                        dyn_dep,
                        &dfs,
                        &var_writers,
                        &bit_offset_reqs,
                        &ovc_sets,
                        &suspension_reqs,
                    ));
                }
            }

            // Propagate child suspension requirements and subtree dependency sets upward to parent.
            let children: Vec<NodeId> = match &term.kind {
                // Complex elements inherit from their complex-type group; simple elements are leaves.
                TermKind::Element(el) => match el.type_ir {
                    CompiledType::Complex(cid) => alloc::vec![cid],
                    CompiledType::Simple(_) => Vec::new(),
                },
                // Sequences aggregate across all member terms.
                TermKind::Sequence(seq) => seq.members.clone(),
                // Choices aggregate across all alternative branches.
                TermKind::Choice(ch) => ch.branches.clone(),
                // Group references inherit directly from the referenced model group.
                TermKind::GroupRef(gid) => alloc::vec![*gid],
            };
            // Merge child suspension status and subtree dependency closures into parent's `SuspensionPlan`.
            for child_id in children {
                let cslot = child_id.0 as usize;
                // Join child's current suspension requirement into `term_req`.
                let child_req = suspension_reqs
                    .get(cslot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                term_req = term_req.join(child_req);
                // Snapshot child subtree sets before borrowing `suspensions[slot]` mutably.
                // Child variable reads that can suspend the parent subtree.
                let child_reads = suspensions
                    .get(cslot)
                    .map(|cs| cs.reads_vars.clone())
                    .unwrap_or_default();
                // Child downstream/enclosing targets awaited by the parent subtree.
                let child_targets = suspensions
                    .get(cslot)
                    .map(|cs| cs.forward_target_nodes.clone())
                    .unwrap_or_default();
                // Propagate length-function usage and unknown-dependency markers upward.
                let child_uses_len = suspensions.get(cslot).is_some_and(|cs| cs.uses_length_fn);
                let child_unk = suspensions.get(cslot).is_some_and(|cs| cs.has_unknown_dep);
                if let Some(sp) = suspensions.get_mut(slot) {
                    let prev_r = sp.reads_vars.len();
                    let prev_t = sp.forward_target_nodes.len();
                    let prev_u = sp.uses_length_fn;
                    let prev_k = sp.has_unknown_dep;
                    // Merge child's variable reads, forward targets, length flag, and unknown flag.
                    extend_unique(&mut sp.reads_vars, &child_reads);
                    extend_unique(&mut sp.forward_target_nodes, &child_targets);
                    sp.uses_length_fn |= child_uses_len;
                    sp.has_unknown_dep |= child_unk;
                    // Mark fixed-point dirty if any subtree summary grew or flipped to `true`.
                    if sp.reads_vars.len() != prev_r
                        || sp.forward_target_nodes.len() != prev_t
                        || sp.uses_length_fn != prev_u
                        || sp.has_unknown_dep != prev_k
                    {
                        changed = true;
                    }
                }
            }

            // Update monotonic 3-state suspension lattice for `term` and sync boolean shortcut.
            if let Some(cur) = suspension_reqs.get_mut(slot) {
                // Monotonic join ensures requirements never regress across fixed-point iterations.
                let next = cur.join(term_req);
                if next != *cur {
                    *cur = next;
                    changed = true;
                }
            }
            // Mirror finalized lattice state onto the term's `SuspensionPlan` record.
            if let Some(sp) = suspensions.get_mut(slot) {
                let req = suspension_reqs
                    .get(slot)
                    .copied()
                    .unwrap_or(Requirement::Unknown);
                // Keep `can_suspend_refined` strictly synchronized with `suspension_req.is_needed()`.
                sp.suspension_req = req;
                sp.can_suspend_refined = req.is_needed();
            }
        }
    }

    // If the fixed-point iteration cap was reached without converging, degrade all unproven terms
    // conservatively to `Requirement::Unknown` rather than leaving stale `NotRequired` flags.
    if changed {
        // Unconverged suspension analysis also prevents proving `unparsed_start_bits_req` unnecessary.
        start_bits_req = start_bits_req.join(Requirement::Unknown);
        for (slot, sp) in suspensions.iter_mut().enumerate() {
            let cur = suspension_reqs
                .get(slot)
                .copied()
                .unwrap_or(Requirement::Unknown);
            // Preserve `Required` where already proven; upgrade `NotRequired` to `Unknown`.
            let degraded = cur.join(Requirement::Unknown);
            // Sync `suspension_req`, boolean shortcut, and unknown-dependency flag together.
            sp.suspension_req = degraded;
            sp.can_suspend_refined = degraded.is_needed();
            sp.has_unknown_dep = true;
        }
    }

    // Assemble finalized expression plans, suspension plans, inventory, and start-bit requirement.
    // Every returned vector aligns 1:1 with `0..slot_len`, except `expr_inventory` (`0..N`).
    Ok(LoweredExprPlans {
        expr_plans,
        suspensions,
        expr_inventory,
        unparsed_start_bits_req: start_bits_req,
    })
}
