//! Shared Semantic IR backend capability contract (`BackendProfile`, `CapabilityReport`).
//!
//! Centralizes static eligibility analysis over lowered Semantic IR (`SemanticSchema`) plans so
//! `ParserEngine`, `UnparserEngine`, `dfdl-jit`, and the portable streaming validator share one
//! explicit capability boundary without duplicating ad-hoc feature checks.
//!
//! # Architecture & Profile Contracts
//!
//! Lowered Semantic IR compiles full DFDL 1.0 schemas into typed plans (`FramingPlan`,
//! `PhysicalCodecPlan`, `ChoicePlan`, `ResolvedGroupRef`, and `LoweredValidationConstraints`).
//! Not every execution engine implements the entire DFDL 1.0 specification:
//!
//! - [`BackendProfile::FullInterpreter`]: Accepts any structurally valid `SemanticSchema` whose
//!   self-invariants hold (`SemanticSchema::verify_self_invariants`).
//! - [`BackendProfile::PortableBinaryValidator`]: Accepts fixed-layout binary schemas (plus
//!   fixed-length plain ASCII strings and `dfdlx:repType` aliases over supported binary wire
//!   codecs) with static properties, ordered sequences, and `i128`-keyed direct choice dispatch.
//! - [`BackendProfile::NativeJitDecoder`] / [`BackendProfile::NativeJitEncoder`]: Accepts
//!   fixed-layout binary schemas (plus fixed-length plain raw text in ASCII/UTF-8) with MSB-first
//!   bit ordering, bounded fixed-size arrays, sequential or 8-bit lookahead choice dispatch, and
//!   optional partial choice branch filtering via [`CapabilityGuard::PartialChoiceBranchFiltering`].
//!
//! # Backend Capability Matrix
//!
//! ```text
//! Dimension          | FullInterpreter | PortableBinaryValidator        | NativeJitDecoder / Encoder
//! -------------------+-----------------+--------------------------------+---------------------------
//! Root kind          | Any valid term  | ComplexElement only            | ComplexElement only
//! Text strings       | Full DFDL 1.0   | Fixed plain ASCII (byte-align) | Fixed plain ASCII / UTF-8
//! Bit order          | MSB & LSB       | MSB & LSB (codec-dependent)    | MSB-first only
//! Fixed arrays       | Unbounded       | Any fixed count > 1 (non-root) | <=65536 scalar, <=64 cmplx
//! `dfdlx:repType`    | Full            | Binary wire codecs only        | Unsupported
//! Choice dispatch    | Full            | Direct i128 keys, all branches | Seq / 8-bit LA, >=1 branch
//! Branch initiators  | Full            | Unsupported                    | 1-byte static on JIT root
//! ```
//!
//! # Key Invariants
//!
//! - Restricted profiles require the subtree root to be a `SemanticTermKind::ComplexElement` and
//!   reject cyclic or overly deep graphs exceeding `MAX_COMPILE_GRAPH_DEPTH`.
//! - When `analyze_capability` returns [`CapabilityStatus::Supported`], zero [`CapabilityGuard`]
//!   entries and zero [`CapabilityDiagnostic`] errors are present.
//! - When `analyze_capability` returns [`CapabilityStatus::SupportedWithGuards`], all non-guarded
//!   constraints hold and `guards` enumerates every runtime fallback obligation required for sound
//!   execution.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statements and Properties)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, and Length)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types and Representations)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences and Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices and Dispatch)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer` transforms)

extern crate alloc;
mod codec_checks;
mod term_checks;
mod types;
mod walker;

pub use self::types::*;
use self::walker::{walk_subtree, WalkCtx, WalkState};

use alloc::string::String;
use alloc::vec::Vec;

use crate::types::{LengthKind, NodeId};

use super::lowering::{SemanticSchema, SemanticTermKind};

/// Evaluates whether the schema subtree rooted at `root_id` satisfies `profile` contracts.
///
/// Performs a single static capability pass over the lowered Semantic IR subtree rooted at
/// `root_id`, verifying representation, framing, occurrence bounds, statement flags, simple-type
/// codecs, and choice dispatch strategies against the target [`BackendProfile`].
///
/// # Subtree Root Rules
///
/// - [`BackendProfile::FullInterpreter`]: Accepts any valid `root_id` provided
///   `SemanticSchema::verify_self_invariants` succeeds; `supported_term_count` equals the number of
///   unique reachable terms counted by `count_reachable_terms`.
/// - Restricted profiles (`PortableBinaryValidator`, `NativeJitDecoder`, `NativeJitEncoder`):
///   Require `root_id` to resolve to `SemanticTermKind::ComplexElement`. A `SimpleElement` root
///   fails with [`UnsupportedReason::UnsupportedLengthKind`], and a model-group or `GroupRef` root
///   fails with [`UnsupportedReason::MissingSemanticPlan`].
///
/// For [`BackendProfile::FullInterpreter`], `Supported` indicates verified structural
/// and lowered SIR completeness across terms reachable from `root_id` (not a claim of
/// exhaustive DFDL 1.0 runtime coverage).
///
/// # Arguments
///
/// * `schema` - Compiled and lowered [`SemanticSchema`] containing term arenas and plans.
/// * `root_id` - Arena [`NodeId`] of the root element whose subtree is analyzed.
/// * `profile` - Target [`BackendProfile`] contract to evaluate against.
///
/// # Returns
///
/// A [`CapabilityReport`] containing the aggregate [`CapabilityStatus`], number of supported
/// terms, required [`CapabilityGuard`] entries, and any [`CapabilityDiagnostic`] errors.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and Unparsing)
#[must_use]
pub fn analyze_capability(
    schema: &SemanticSchema,
    root_id: NodeId,
    profile: BackendProfile,
) -> CapabilityReport {
    // Pre-initialize an optimistic report; errors or guards discovered below update `status`.
    let mut report = CapabilityReport {
        profile,
        root_term_id: root_id,
        status: CapabilityStatus::Supported,
        supported_term_count: 0,
        guards: Vec::new(),
        reasons: Vec::new(),
    };

    // Abort immediately if the caller supplied a dangling `NodeId` not present in the arena.
    let Some(root_term) = schema.semantic_term(root_id) else {
        report.status = CapabilityStatus::Unsupported;
        report.reasons.push(CapabilityDiagnostic {
            term_id: root_id,
            term_name: String::from("<missing>"),
            reason: UnsupportedReason::MissingTerm(root_id),
        });
        return report;
    };

    // The full interpreter supports any structurally valid SIR graph; validate schema-level
    // invariants and count unique reachable nodes from `root_id` rather than arena size.
    if matches!(profile, BackendProfile::FullInterpreter) {
        // Any structural or lowered-plan invariant error prevents interpreter execution.
        if schema.verify_self_invariants().is_err() {
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::MissingSemanticPlan(root_id),
            });
        } else {
            // Count only terms reachable from `root_id`, excluding orphaned arena entries.
            report.supported_term_count = count_reachable_terms(schema, root_id);
        }
        return report;
    }

    // Restricted backends (JIT and portable validator) require a complex element root; standalone
    // simple-element roots or model-group roots are rejected with explicit typed diagnostics.
    match &root_term.kind {
        // Top-level complex element is the sole valid entry point for restricted backends.
        SemanticTermKind::ComplexElement { .. } => {}
        SemanticTermKind::SimpleElement { .. } => {
            // Surface the root element's length kind (defaulting to `Implicit` if framing absent).
            let root_len_kind = schema
                .framing_plan(root_id)
                .map_or(LengthKind::Implicit, |f| f.length_kind);
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::UnsupportedLengthKind(root_len_kind),
            });
            return report;
        }
        // Sequence, Choice, and GroupRef terms cannot serve as standalone root elements.
        _ => {
            report.status = CapabilityStatus::Unsupported;
            report.reasons.push(CapabilityDiagnostic {
                term_id: root_id,
                term_name: root_term.name.local_name.clone(),
                reason: UnsupportedReason::MissingSemanticPlan(root_id),
            });
            return report;
        }
    }

    // Walk the reachable subtree in DFS order, collecting diagnostics.
    let mut visiting = Vec::new();
    let mut reasons = Vec::new();
    let mut supported_term_count = 0usize;
    {
        let mut ctx = WalkState {
            schema,
            profile,
            reasons: &mut reasons,
            supported_term_count: &mut supported_term_count,
        };
        walk_subtree(
            WalkCtx {
                node_id: root_id,
                depth: 0,
                is_root_elem: true,
                is_choice_branch_root: false,
            },
            &mut visiting,
            &mut ctx,
        );
    }

    // Derive final status: any diagnostic forces `Unsupported`, otherwise `Supported`.
    report.reasons = reasons;
    report.supported_term_count = supported_term_count;
    report.status = if !report.reasons.is_empty() {
        CapabilityStatus::Unsupported
    } else {
        CapabilityStatus::Supported
    };
    report
}

/// Evaluates whether a single direct choice branch `branch_id` satisfies `profile` contracts
/// (used by `dfdl-jit` partial choice filtering without duplicating common property checks).
///
/// Unlike [`analyze_capability`], this entry point accepts any valid branch term (element,
/// sequence, choice, or group reference) at depth `0` with `allow_framing = false` and
/// `is_choice_branch_root = true`, mirroring the branch-root framing and initiator rules applied
/// inside `walk_subtree` when probing individual choice branches.
///
/// # Preconditions & Branch Rules
///
/// - `branch_id` should reference a direct branch member of a `SemanticTermKind::Choice`.
/// - Because `allow_framing = false` is passed to `walk_subtree`, non-element branch roots reject
///   initiators, separators, and leading skips, whereas singular JIT element branch roots still
///   permit a 1-byte static initiator via `is_choice_branch_root = true`.
///
/// # Arguments
///
/// * `schema` - Compiled and lowered [`SemanticSchema`] containing the branch term.
/// * `branch_id` - Arena [`NodeId`] of the direct child term of a `SemanticTermKind::Choice`.
/// * `profile` - Target [`BackendProfile`] contract to evaluate for this branch.
///
/// # Returns
///
/// A [`CapabilityReport`] rooted at `branch_id` reflecting branch-level compatibility, guards,
/// and diagnostics.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
#[must_use]
pub fn analyze_choice_branch_capability(
    schema: &SemanticSchema,
    branch_id: NodeId,
    profile: BackendProfile,
) -> CapabilityReport {
    // Initialize isolated traversal buffers for this single branch probe.
    let mut visiting = Vec::new();
    let mut reasons = Vec::new();
    let mut supported_term_count = 0usize;
    {
        let mut ctx = WalkState {
            schema,
            profile,
            reasons: &mut reasons,
            supported_term_count: &mut supported_term_count,
        };
        // Branch roots disallow branch-level delimiters/skips (`allow_framing = false`) except for
        // singular 1-byte JIT initiators permitted when `is_choice_branch_root = true`.
        walk_subtree(
            WalkCtx {
                node_id: branch_id,
                depth: 0,
                is_root_elem: false,
                is_choice_branch_root: true,
            },
            &mut visiting,
            &mut ctx,
        );
    }
    // Aggregate branch status from collected diagnostics.
    let status = if !reasons.is_empty() {
        CapabilityStatus::Unsupported
    } else {
        CapabilityStatus::Supported
    };
    CapabilityReport {
        profile,
        root_term_id: branch_id,
        status,
        supported_term_count,
        guards: Vec::new(),
        reasons,
    }
}

/// Counts unique semantic terms reachable from `root_id` via an iterative DAG traversal.
///
/// Deduplicates shared subtrees referenced through multiple `GroupRef` nodes using a dynamically
/// sized `NodeId`-indexed visited table (`seen`) and safely ignores missing/dangling IDs. Used by
/// [`BackendProfile::FullInterpreter`] so detached arena terms are excluded from
/// `CapabilityReport::supported_term_count`.
///
/// # Arguments
///
/// * `schema` - Lowered [`SemanticSchema`] containing the term arena.
/// * `root_id` - Starting [`NodeId`] for reachability traversal.
///
/// # Returns
///
/// Number of distinct valid [`SemanticTerm`] nodes reachable from `root_id` (0 if `root_id` is
/// missing).
fn count_reachable_terms(schema: &SemanticSchema, root_id: NodeId) -> usize {
    // Growable bitset indexed by `NodeId.0` to visit each shared DAG node at most once.
    let mut seen = alloc::vec::Vec::new();
    let mut count = 0usize;
    let mut worklist = alloc::vec![root_id];
    while let Some(nid) = worklist.pop() {
        let idx = nid.0 as usize;
        // Expand `seen` on demand rather than pre-allocating for sparse/arbitrary node IDs.
        if idx >= seen.len() {
            seen.resize(idx.saturating_add(1), false);
        }
        // Skip nodes already counted along another `GroupRef` path.
        // `.unwrap_or(true)` defensively treats out-of-bounds slots as visited.
        if seen.get(idx).copied().unwrap_or(true) {
            continue;
        }
        // Ignore dangling references defensively without panicking.
        let Some(term) = schema.semantic_term(nid) else {
            continue;
        };
        // Mark this node visited before expanding its children so shared DAG nodes count once.
        if let Some(flag) = seen.get_mut(idx) {
            *flag = true;
        }
        // Saturating addition avoids arithmetic overflow on pathological/fuzzed arenas.
        count = count.saturating_add(1);
        // Push outgoing structural edges onto the iterative DFS stack.
        match &term.kind {
            // Simple elements have no structural children.
            SemanticTermKind::SimpleElement { .. } => {}
            // Complex elements wrap a single child model group (`Sequence` or `Choice`).
            SemanticTermKind::ComplexElement { child_id, .. } => worklist.push(*child_id),
            // Sequences expand every member term in the sequence body.
            SemanticTermKind::Sequence(seq) => {
                worklist.extend(seq.members.iter().map(|m| m.member_id));
            }
            // Choices expand every alternative branch term.
            SemanticTermKind::Choice(ch) => {
                worklist.extend(ch.branches.iter().map(|b| b.branch_id));
            }
            // Group references point directly to their target group term; `seen` breaks cycles.
            SemanticTermKind::GroupRef(gr) => worklist.push(gr.immediate_target),
        }
    }
    count
}

/// Checks whether a `SemanticTermKind::Choice` dispatch plan is eligible for
/// [`BackendProfile::PortableBinaryValidator`].
///
/// The portable validator requires `ChoiceParseDispatch::Direct` with a non-constant
/// `dfdl:choiceDispatchKey`, `i128`-parseable exact branch keys, and either a precomputed
/// fixed-offset lookahead or a parsed backward-referencing single-target path expression.
///
/// # Arguments
///
/// * `term_id` - Arena [`NodeId`] of the choice term.
/// * `choice_plan` - Lowered [`ChoicePlan`] describing dispatch strategy and branches.
/// * `state` - Shared traversal state providing access to `schema` expression plans.
///
/// # Returns
///
/// `true` if `PortableBinaryValidator` can dispatch the choice deterministically; `false`
/// otherwise (the caller emits [`UnsupportedReason::UnsupportedChoiceDispatch`]).
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// Returns `true` when `ast` explicitly wraps a direct path expression in `xs:string(...)` or
/// `fn:string(...)`, satisfying `allowExpressionResultCoercion = false` for integer dispatch tags.
#[doc(hidden)]
pub fn is_string_wrapped_dispatch_key_ast(ast: &dfdl_core::expr::ast::ExprAst) -> bool {
    use dfdl_core::expr::ast::ExprAst;
    match ast {
        ExprAst::FnCall { name, args } if args.len() == 1 && name.local_name == "string" => {
            let valid_ns = match name.namespace.as_deref() {
                Some("http://www.w3.org/2001/XMLSchema")
                | Some("http://www.w3.org/2005/xpath-functions") => true,
                Some(_) => false,
                None => matches!(
                    name.prefix.as_deref(),
                    None | Some("xs") | Some("xsd") | Some("fn")
                ),
            };
            valid_ns && args.first().is_some_and(|a| matches!(a, ExprAst::Path(_)))
        }
        _ => false,
    }
}

/// Returns `true` when `ast` is a direct path expression or `xs:string(<path>)` / `fn:string(<path>)`
/// with zero arithmetic, operators, or nested transformations.
///
/// Shared between `PortableBinaryValidator` capability gating and `ValidatorPlan` lowering so
/// expressions such as `{ xs:string(../tag + 1) }` are never silently replaced by the raw slot.
#[doc(hidden)]
pub fn is_direct_dispatch_key_ast(ast: &dfdl_core::expr::ast::ExprAst) -> bool {
    use dfdl_core::expr::ast::ExprAst;
    matches!(ast, ExprAst::Path(_)) || is_string_wrapped_dispatch_key_ast(ast)
}
