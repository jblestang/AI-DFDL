//! Namespace- and policy-aware path normalization and node equivalence checks.

use crate::error::{DFDLError, DFDLResult};
use crate::expr::model::{InfosetPath, PathStep, StepTarget};
use dfdl_types::types::UnqualifiedPathStepPolicy;

/// Resolves the namespace URI associated with a [`PathStep`] against lexical bindings.
#[must_use]
pub fn resolve_step_ns<'a>(
    step: &'a PathStep,
    ns: &'a [(alloc::string::String, alloc::string::String)],
) -> Option<&'a str> {
    match &step.target {
        StepTarget::Clark { uri, .. } => Some(uri.as_str()),
        StepTarget::QName(q) => match q.namespace.as_deref() {
            Some(uri) => Some(uri),
            None => ns
                .iter()
                .rev()
                .find(|(p, _)| p.is_empty())
                .map(|(_, u)| u.as_str()),
        },
        StepTarget::Prefixed { prefix, .. } => ns
            .iter()
            .rev()
            .find(|(p, _)| p == prefix)
            .map(|(_, u)| u.as_str()),
        StepTarget::Unprefixed(_) => ns
            .iter()
            .rev()
            .find(|(p, _)| p.is_empty())
            .map(|(_, u)| u.as_str()),
        _ => None,
    }
}

/// Compares two normalized [`PathStep`]s for node and occurrence equivalence.
#[must_use]
pub fn steps_match_node(
    a: &PathStep,
    b: &PathStep,
    ns: &[(alloc::string::String, alloc::string::String)],
    is_last_norm: bool,
    occurs_index: usize,
) -> bool {
    let a_local = a.local_name();
    let b_local = b.local_name();
    if a_local.is_empty() || a_local != b_local {
        return false;
    }
    if let (Some(ans), Some(bns)) = (resolve_step_ns(a, ns), resolve_step_ns(b, ns)) {
        if ans != bns {
            return false;
        }
    }
    if is_last_norm {
        if a.predicate_expr.is_some() {
            return false;
        }
        if let Some(ni) = a.index_predicate {
            let ci = b.index_predicate.unwrap_or_else(|| occurs_index.max(1));
            if ni != ci {
                return false;
            }
        }
        true
    } else {
        match (a.index_predicate, b.index_predicate) {
            (Some(ai), Some(bi)) => ai == bi,
            (Some(ai), None) => ai == 1,
            (None, Some(bi)) => bi <= 1,
            (None, None) => true,
        }
    }
}

/// Checks whether normalized path `norm` refers to the same element instance as `curr`.
#[must_use]
pub fn paths_refer_to_same_node_with_ns(
    norm: &InfosetPath,
    curr: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    occurs_index: usize,
) -> bool {
    let n_steps = norm.steps();
    let c_steps = curr.steps();
    if n_steps.is_empty() || n_steps.len() != c_steps.len() {
        return false;
    }
    let last_idx = n_steps.len().saturating_sub(1);
    n_steps
        .iter()
        .zip(c_steps.iter())
        .enumerate()
        .all(|(i, (a, b))| steps_match_node(a, b, in_scope_namespaces, i == last_idx, occurs_index))
}

/// Checks whether an axis step's namespace mismatches `curr_step`'s resolved namespace.
#[must_use]
pub fn axis_step_ns_mismatch_with_ns(
    expected_step: &PathStep,
    curr_step: &PathStep,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> bool {
    match (
        &expected_step.target,
        resolve_step_ns(curr_step, in_scope_namespaces),
    ) {
        (StepTarget::Clark { uri, .. }, Some(cu)) => uri.as_str() != cu,
        (StepTarget::Clark { .. }, None) => true,
        (StepTarget::QName(q), Some(cu)) if q.namespace.is_some() => {
            q.namespace.as_deref() != Some(cu)
        }
        (StepTarget::QName(q), None) if q.namespace.is_some() => true,
        (StepTarget::Prefixed { prefix, .. }, curr_ns) => {
            let exp_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.as_str());
            exp_ns.is_some() && exp_ns != curr_ns
        }
        (StepTarget::Unprefixed(_), Some(cu)) | (StepTarget::QName(_), Some(cu)) => {
            let def_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p.is_empty())
                .map(|(_, u)| u.as_str());
            match unqualified_path_step_policy {
                UnqualifiedPathStepPolicy::PreferDefaultNamespace => {
                    def_ns.is_some_and(|du| du != cu)
                }
                UnqualifiedPathStepPolicy::DefaultNamespace => def_ns != Some(cu),
                UnqualifiedPathStepPolicy::NoNamespace => true,
                _ => true,
            }
        }
        (StepTarget::Unprefixed(_), None) | (StepTarget::QName(_), None) => {
            unqualified_path_step_policy == UnqualifiedPathStepPolicy::DefaultNamespace
                && in_scope_namespaces
                    .iter()
                    .rev()
                    .any(|(p, u)| p.is_empty() && !u.is_empty())
        }
        _ => false,
    }
}

/// Validates and applies a `self::` or `parent::` axis step against `norm`.
pub fn normalize_axis_step(
    path: &InfosetPath,
    step: &PathStep,
    norm: &mut InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<()> {
    if step.index_predicate.is_some() || step.predicate_expr.is_some() {
        let msg = alloc::format!(
            "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}'",
            step.to_segment_string()
        );
        return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
    }
    if step.is_parent() {
        if norm.steps().len() <= 1 {
            let msg = alloc::format!(
                "Schema Definition Error: Relative path step '..' navigates past root element in path '{}'",
                path
            );
            return Err(DFDLError::sde(crate::SdeKind::PastRootNavigation, &msg)
                .with_code(crate::error::DFDLErrorCode::PastRootNavigation));
        }
        norm.pop();
    }
    let clean_expected = step.local_name();
    if clean_expected != "." && clean_expected != ".." && !clean_expected.is_empty() {
        let curr_step = norm.last_step();
        let clean_curr_head = curr_step.map(|s| s.local_name()).unwrap_or("");
        let ns_mismatch = curr_step.is_some_and(|cs| {
            (!step.is_self() || !clean_curr_head.is_empty())
                && axis_step_ns_mismatch_with_ns(
                    step,
                    cs,
                    in_scope_namespaces,
                    unqualified_path_step_policy,
                )
        });
        let name_mismatch = if step.is_self() {
            !clean_curr_head.is_empty() && clean_curr_head != clean_expected
        } else {
            clean_curr_head != clean_expected
        };
        if name_mismatch || ns_mismatch {
            let axis_kind = if step.is_self() { "self" } else { "parent" };
            let noun = if step.is_self() { "current" } else { "parent" };
            let msg = alloc::format!(
                "Schema Definition Error: {}::{} does not match {} element '{}'",
                axis_kind,
                step.raw_target(),
                noun,
                clean_curr_head
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
    }
    Ok(())
}

/// Normalizes a predicate-free [`InfosetPath`] against `current_path`.
pub fn normalize_plain_infoset_path(
    path: &InfosetPath,
    current_path: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<InfosetPath> {
    let mut norm = if path.is_absolute() {
        InfosetPath::root()
    } else {
        current_path.clone()
    };
    for step in path.steps() {
        if step.is_self() || step.is_parent() {
            normalize_axis_step(
                path,
                step,
                &mut norm,
                in_scope_namespaces,
                unqualified_path_step_policy,
            )?;
        } else {
            if step.index_predicate.is_some() || step.predicate_expr.is_some() {
                return Err(DFDLError::sde_static(
                    crate::SdeKind::ExpressionSyntax,
                    "Predicated path step requires full expression evaluation",
                ));
            }
            norm.try_push_step(step.clone())?;
        }
    }
    Ok(norm)
}

