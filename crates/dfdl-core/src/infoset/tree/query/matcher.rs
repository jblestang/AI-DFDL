//! Step matching, namespace/policy resolution, and predicate index validation helpers.

extern crate alloc;

use crate::error::{DFDLError, DFDLResult};
use crate::types::{InfosetPath, StepTarget};
pub use dfdl_infoset::tree::bare_local_name;

/// Builds a child `PathStep` from `name`, avoiding allocation when `local_name` has no prefix.
pub(crate) fn path_step_from_qname(
    name: &crate::types::QName,
    index_predicate: Option<usize>,
) -> crate::types::PathStep {
    let clean_local = bare_local_name(&name.local_name);
    let target = if clean_local.len() == name.local_name.len() {
        crate::types::StepTarget::QName(name.clone())
    } else if let Some(ref ns) = name.namespace {
        crate::types::StepTarget::Clark {
            raw: alloc::format!("{{{}}}{}", ns.as_str(), clean_local),
            uri: alloc::string::String::from(ns.as_str()),
            local: alloc::string::String::from(clean_local),
        }
    } else {
        crate::types::StepTarget::Unprefixed(alloc::string::String::from(clean_local))
    };
    crate::types::PathStep {
        axis: crate::types::PathAxis::Child,
        target,
        index_predicate,
        predicate_expr: None,
        predicate_ast: None,
    }
}

/// Controls cardinality, ambiguity enforcement, and index-bounds strictness during tree lookup.
#[derive(Clone, Copy)]
pub enum TreeLookupMode {
    /// Resolves to at most one `InfosetElement`, failing on ambiguous unpredicated multi-matches
    /// and out-of-bounds `[N]` predicates.
    Single {
        /// 1-based occurrence index used to select among array matches on the final step (`0` if unset).
        occurs_index: usize,
        /// Whether `occurs_index > 0` disambiguates a multi-element final step for self-references.
        is_self_ref: bool,
    },
    /// Resolves to all matching `InfosetElement`s on the final step (`allow_multi_final = true`),
    /// returning an empty sequence rather than erroring on out-of-range final indices.
    Sequence,
}

/// Fast-paths plain ASCII local element names without invoking `QNameRef::parse`'s whitespace/char searchers.
///
/// Checks whether `s` consists solely of printable non-delimiter ASCII bytes (`0x21..=0x7F`
/// excluding `:` and `{`). When true, `s` is already a bare local name and is returned directly;
/// otherwise delegates to `QNameRef::parse(s).local`.
///
/// # Arguments
/// - `s`: Raw element name string (bare local, `prefix:local`, or `{uri}local`).
///
/// # Returns
/// Borrowed slice containing only the local-name portion of `s`.
#[inline]
/// Checks whether an `InfosetElement` matches an unprefixed path step under the active
/// `UnqualifiedPathStepPolicy`.
///
/// # Arguments
/// - `elem`: Candidate `InfosetElement` whose `QName` is tested.
/// - `clean_elem`: Pre-extracted local name of `elem`.
/// - `local_target`: Unprefixed target local name from `StepTarget::Unprefixed`.
/// - `policy`: `UnqualifiedPathStepPolicy` governing namespace binding of unprefixed steps.
/// - `default_ns`: Optional default namespace URI (`xmlns="..."`) in scope at the expression site.
///
/// # Returns
/// `true` if `clean_elem == local_target` and `elem.name` satisfies `policy` relative to `default_ns`.
///
/// # Normative References
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
pub(super) fn non_prefixed_qname_matches(
    qname: &crate::types::QName,
    clean_elem: &str,
    local_target: &str,
    policy: crate::types::UnqualifiedPathStepPolicy,
    default_ns: Option<&str>,
) -> bool {
    if clean_elem != local_target {
        return false;
    }
    match policy {
        crate::types::UnqualifiedPathStepPolicy::NoNamespace => {
            qname.namespace.is_none() && qname.prefix.is_none()
        }
        crate::types::UnqualifiedPathStepPolicy::DefaultNamespace => {
            if let Some(def_uri) = default_ns {
                qname.namespace.as_deref() == Some(def_uri)
            } else {
                qname.namespace.is_none() && qname.prefix.is_none()
            }
        }
        crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace => {
            if let Some(def_uri) = default_ns {
                qname.namespace.as_deref() == Some(def_uri)
                    || (qname.namespace.is_none() && qname.prefix.is_none())
            } else {
                qname.namespace.is_none() && qname.prefix.is_none()
            }
        }
        _ => false,
    }
}

pub(super) fn step_matches_qname(
    qname: &crate::types::QName,
    step: &crate::types::PathStep,
    policy: crate::types::UnqualifiedPathStepPolicy,
    default_ns: Option<&str>,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> bool {
    let clean_elem = bare_local_name(&qname.local_name);
    match &step.target {
        StepTarget::Wildcard => true,
        StepTarget::Clark { uri, local, .. } => {
            clean_elem == local.as_str() && qname.namespace.as_deref() == Some(uri.as_str())
        }
        StepTarget::QName(q) => match q.namespace.as_deref() {
            Some(uri) => {
                clean_elem == bare_local_name(&q.local_name)
                    && qname.namespace.as_deref() == Some(uri)
            }
            None => non_prefixed_qname_matches(
                qname,
                clean_elem,
                bare_local_name(&q.local_name),
                policy,
                default_ns,
            ),
        },
        StepTarget::Prefixed { prefix, local, .. } => {
            if clean_elem != local.as_str() || (qname.namespace.is_none() && qname.prefix.is_none())
            {
                return false;
            }
            if let Some(uri) = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.as_str())
            {
                qname.namespace.as_deref() == Some(uri)
            } else {
                qname.prefix.as_deref() == Some(prefix.as_str())
            }
        }
        StepTarget::Unprefixed(unpref) => {
            non_prefixed_qname_matches(qname, clean_elem, unpref.as_str(), policy, default_ns)
        }
        StepTarget::SelfNode | StepTarget::ParentNode => false,
    }
}

/// Validates a 1-based XPath step index predicate against the number of matched elements.
///
/// # Arguments
/// - `idx_i64`: Parsed 1-based XPath index (`<= 0` or `> match_len` is out of range).
/// - `match_len`: Total number of sibling elements matched at the current step.
/// - `allow_multi_final`: When `true` (`TreeLookupMode::Sequence`), out-of-range indices
///   yield `Ok(None)` (empty node sequence) instead of an expression error.
/// - `clean_step`: Local step name used for diagnostic formatting.
///
/// # Returns
/// - `Ok(Some(idx))`: Validated 1-based index within `1..=match_len`.
/// - `Ok(None)`: Out-of-range index suppressed in sequence lookup mode.
///
/// # Errors
/// Returns `DFDLErrorKind::ExpressionError` (`DFDLErrorCode::ArrayIndexOutOfRange`) when
/// `allow_multi_final` is `false` and `idx_i64` falls outside `1..=match_len`.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(super) fn check_index_bounds(
    idx_i64: i64,
    match_len: usize,
    allow_multi_final: bool,
    clean_step: &str,
) -> DFDLResult<Option<usize>> {
    // XPath predicates are 1-based; zero, negative, or past-the-end indices are out of range.
    if idx_i64 <= 0 || (idx_i64 as usize) > match_len {
        // In sequence mode (`fn:exists`, `fn:count`, etc.), out-of-bounds predicates produce empty `()`.
        if allow_multi_final {
            return Ok(None);
        }
        let msg = alloc::format!(
            "Expression Evaluation Error (expression evaluation error): Path index out of range: Value {} is out of range for element '{}' with length {}",
            idx_i64,
            clean_step,
            match_len
        );
        return Err(DFDLError::expr(crate::ExprKind::ArrayIndexOutOfRange, &msg)
            .with_code(crate::error::DFDLErrorCode::ArrayIndexOutOfRange));
    }
    // Safe cast: `idx_i64 > 0` and `<= match_len` (which fits in `usize`).
    Ok(Some(idx_i64 as usize))
}

/// Extracts and validates an optional numeric `[N]` predicate from a `PathStep`.
///
/// Inspects pre-parsed `step.index_predicate` first, then falls back to parsing
/// `step.predicate_expr` as a signed 64-bit integer.
///
/// # Arguments
/// - `step`: `PathStep` potentially carrying an index or string predicate.
/// - `match_len`: Number of candidate elements matched at this step.
/// - `allow_multi_final`: Passed through to `check_index_bounds` to suppress OOB errors in
///   sequence mode.
/// - `clean_step`: Step local name for error messages.
///
/// # Returns
/// - `Ok(None)`: An index predicate was out of bounds in `Sequence` mode; caller should return
///   an empty result vector immediately.
/// - `Ok(Some(None))`: The step has no predicate.
/// - `Ok(Some(Some(idx)))`: Validated 1-based index `idx` within `1..=match_len`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `predicate_expr` is not a valid integer, or
/// `DFDLErrorCode::ArrayIndexOutOfRange` from `check_index_bounds` in single-element mode.
///
/// # Normative References
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(super) fn resolve_step_index(
    step: &crate::types::PathStep,
    match_len: usize,
    allow_multi_final: bool,
    clean_step: &str,
) -> DFDLResult<Option<Option<usize>>> {
    // Fast-path: step already carries a pre-parsed `usize` index predicate.
    if let Some(idx_usize) = step.index_predicate {
        let Some(checked) =
            check_index_bounds(idx_usize as i64, match_len, allow_multi_final, clean_step)?
        else {
            return Ok(None);
        };
        return Ok(Some(Some(checked)));
    }
    // Fallback: parse raw predicate expression string as an integer literal.
    if let Some(ref pred_str) = step.predicate_expr {
        let trimmed = pred_str.trim();
        let Ok(idx_i64) = trimmed.parse::<i64>() else {
            // Non-numeric predicates (e.g. arbitrary boolean filters) are rejected as SDEs here.
            let msg = alloc::format!(
                "Schema Definition Error: Non-integer path predicate '[{}]' on step '{}'",
                trimmed,
                clean_step
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        };
        let Some(checked) = check_index_bounds(idx_i64, match_len, allow_multi_final, clean_step)?
        else {
            return Ok(None);
        };
        return Ok(Some(Some(checked)));
    }
    // No predicate present on this step.
    Ok(Some(None))
}

/// Parses a simple relative sibling target (`local`, `./local`, or `../local`) into
/// `(parent_levels_to_pop, bare_local_name)`.
pub(super) fn parse_simple_relative_target<'a>(
    current_path: &InfosetPath,
    rel_path: &'a InfosetPath,
) -> Option<(usize, &'a str)> {
    if rel_path.is_absolute() || !current_path.is_absolute() {
        return None;
    }
    match rel_path.steps() {
        [s0] => {
            if s0.axis != crate::types::PathAxis::Child
                || s0.index_predicate.is_some()
                || s0.predicate_expr.is_some()
            {
                return None;
            }
            Some((0, bare_target_local(&s0.target)?))
        }
        [s0, s1] => {
            if s0.index_predicate.is_some()
                || s0.predicate_expr.is_some()
                || s1.axis != crate::types::PathAxis::Child
                || s1.index_predicate.is_some()
                || s1.predicate_expr.is_some()
            {
                return None;
            }
            let levels = if s0.is_self() && s0.target == StepTarget::SelfNode {
                0
            } else if s0.is_parent() && s0.target == StepTarget::ParentNode {
                1
            } else {
                return None;
            };
            Some((levels, bare_target_local(&s1.target)?))
        }
        _ => None,
    }
}

/// Extracts the bare unnamespaced local name from `target` if simple and colon-free.
///
/// Rejects prefixed, Clark-notated, wildcard, self/parent axis targets, and namespaced
/// `QName`s because those require namespace table resolution in `step_matches_elem`.
///
/// # Arguments
/// - `target`: `StepTarget` from a relative path leaf step.
///
/// # Returns
/// `Some(&str)` containing the bare local name, or `None` if namespace-aware matching is needed.
#[inline]
pub(super) fn bare_target_local(target: &StepTarget) -> Option<&str> {
    match target {
        // Plain unprefixed step without a colon.
        StepTarget::Unprefixed(s) if !s.contains(':') => Some(s.as_str()),
        // Unnamespaced `QName` step without a colon in its local name.
        StepTarget::QName(q) if q.namespace.is_none() && !q.local_name.contains(':') => {
            Some(q.local_name.as_str())
        }
        // Any prefixed, Clark, wildcard, or axis target falls back to the general path engine.
        _ => None,
    }
}
