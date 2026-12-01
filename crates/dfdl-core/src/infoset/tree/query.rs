//! Infoset path navigation and strict/loose element query helpers.

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::types::{InfosetPath, StepTarget};
use crate::util::try_push;
use super::{InfosetDocument, InfosetElement, InfosetNode};

impl InfosetDocument {
    /// Finds an [`InfosetElement`] by path navigation.
    pub fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement> {
        self.find_element_with_context(path, 0)
    }

    /// Finds an [`InfosetElement`] by path navigation using `occurs_index` for array elements.
    pub fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement> {
        self.find_element_with_context_checked(path, occurs_index, true)
            .ok()
            .flatten()
    }

    /// Finds an [`InfosetElement`] by path navigation using `occurs_index` for array elements,
    /// returning a [`DFDLError`] if a query-style path returns multiple elements without an index predicate.
    pub fn find_element_with_context_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        self.find_element_with_policy_checked(
            path,
            occurs_index,
            is_self_ref,
            crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace,
            &[],
        )
    }

    /// Resolves all matching elements along `path` without raising query-style ambiguity
    /// or out-of-range index errors on the final step (used by XPath node-sequence functions).
    pub fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>> {
        find_elements_in_tree_impl(
            self.root.as_ref(),
            None,
            path,
            TreeLookupMode::Sequence,
            policy,
            in_scope_namespaces,
        )
    }

    /// Finds an [`InfosetElement`] by path navigation, matching namespaces and respecting
    /// the [`UnqualifiedPathStepPolicy`] for unqualified path steps.
    pub fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        find_element_in_tree(
            self.root.as_ref(),
            None,
            path,
            occurs_index,
            is_self_ref,
            policy,
            in_scope_namespaces,
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TreeLookupMode {
    Single {
        occurs_index: usize,
        is_self_ref: bool,
    },
    Sequence,
}

/// Traverses an element tree or in-progress builder stack to resolve an [`InfosetPath`].
///
/// If `open_stack` is provided, elements currently open on the stack are treated as active
/// children of their parent stack elements without needing to clone or reconstruct the tree.
pub(crate) fn find_element_in_tree<'a>(
    root: Option<&'a InfosetElement>,
    open_stack: Option<&'a [InfosetElement]>,
    path: &InfosetPath,
    occurs_index: usize,
    is_self_ref: bool,
    policy: crate::types::UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<Option<&'a InfosetElement>> {
    find_elements_in_tree_impl(
        root,
        open_stack,
        path,
        TreeLookupMode::Single {
            occurs_index,
            is_self_ref,
        },
        policy,
        in_scope_namespaces,
    )
    .map(|mut v| v.pop())
}

pub(crate) fn find_elements_in_tree_impl<'a>(
    root: Option<&'a InfosetElement>,
    open_stack: Option<&'a [InfosetElement]>,
    path: &InfosetPath,
    mode: TreeLookupMode,
    policy: crate::types::UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<Vec<&'a InfosetElement>> {
    let (occurs_index, is_self_ref, allow_multi_final) = match mode {
        TreeLookupMode::Single {
            occurs_index,
            is_self_ref,
        } => (occurs_index, is_self_ref, false),
        TreeLookupMode::Sequence => (0, false, true),
    };
    let root = match root {
        Some(r) => r,
        None => return Ok(Vec::new()),
    };
    let steps = path.steps();
    if steps.is_empty() {
        return Ok(alloc::vec![root]);
    }

    let mut stack: Vec<&'a InfosetElement> = Vec::new();
    let _ = try_push(&mut stack, root);

    let clean_root_name = root
        .name
        .local_name
        .split(':')
        .next_back()
        .unwrap_or(&root.name.local_name);

    let mut idx: usize = 0;
    if path.is_absolute() {
        if let Some(first_step) = steps.first() {
            if first_step.local_name() == clean_root_name {
                idx = 1;
            }
        }
    }

    while idx < steps.len() {
        let step = match steps.get(idx) {
            Some(s) => s,
            None => break,
        };

        if step.is_self() {
            idx = idx.saturating_add(1);
            continue;
        }

        if step.is_parent() {
            if stack.len() > 1 {
                let _ = stack.pop();
            }
            idx = idx.saturating_add(1);
            continue;
        }

        let curr = match stack.last() {
            Some(c) => *c,
            None => break,
        };

        let default_ns = in_scope_namespaces
            .iter()
            .find(|(p, _)| p.is_empty())
            .map(|(_, u)| u.as_str());

        let mut matches = Vec::new();
        let clean_step = step.local_name();

        let active_child = if let Some(open) = open_stack {
            open.iter().position(|e| core::ptr::eq(e, curr)).and_then(|pos| {
                open.get(pos.saturating_add(1))
            })
        } else {
            None
        };

        let child_elements = curr
            .children
            .iter()
            .map(|node| match node {
                InfosetNode::Element(ref elem) => elem,
            })
            .chain(active_child);

        for elem in child_elements.clone() {
            let clean_elem = elem
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&elem.name.local_name);

            match &step.target {
                StepTarget::Wildcard => {
                    let _ = try_push(&mut matches, elem);
                }
                StepTarget::Clark { uri, local, .. } => {
                    if clean_elem == local.as_str()
                        && elem.name.namespace.as_deref() == Some(uri.as_str())
                    {
                        let _ = try_push(&mut matches, elem);
                    }
                }
                StepTarget::Prefixed { prefix, local, .. } => {
                    if clean_elem == local.as_str()
                        && (elem.name.namespace.is_some() || elem.name.prefix.is_some())
                    {
                        let resolved_uri = in_scope_namespaces
                            .iter()
                            .find(|(p, _)| p == prefix)
                            .map(|(_, u)| u.as_str());

                        if let Some(uri) = resolved_uri {
                            if elem.name.namespace.as_deref() == Some(uri) {
                                let _ = try_push(&mut matches, elem);
                            }
                        } else if elem.name.prefix.as_deref() == Some(prefix.as_str()) {
                            let _ = try_push(&mut matches, elem);
                        }
                    }
                }
                StepTarget::Unprefixed(unpref_name) => {
                    if clean_elem == unpref_name.as_str() {
                        match policy {
                            crate::types::UnqualifiedPathStepPolicy::NoNamespace => {
                                if elem.name.namespace.is_none() && elem.name.prefix.is_none() {
                                    let _ = try_push(&mut matches, elem);
                                }
                            }
                            crate::types::UnqualifiedPathStepPolicy::DefaultNamespace => {
                                if let Some(def_uri) = default_ns {
                                    if elem.name.namespace.as_deref() == Some(def_uri) {
                                        let _ = try_push(&mut matches, elem);
                                    }
                                } else if elem.name.namespace.is_none() && elem.name.prefix.is_none() {
                                    let _ = try_push(&mut matches, elem);
                                }
                            }
                            crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace => {
                                if let Some(def_uri) = default_ns {
                                    let has_default_ns_child = child_elements.clone().any(|e| {
                                        let c_name = e.name.local_name.split(':').next_back().unwrap_or(&e.name.local_name);
                                        c_name == unpref_name.as_str() && e.name.namespace.as_deref() == Some(def_uri)
                                    });
                                    if has_default_ns_child {
                                        if elem.name.namespace.as_deref() == Some(def_uri) {
                                            let _ = try_push(&mut matches, elem);
                                        }
                                    } else {
                                        let has_no_ns_child = child_elements.clone().any(|e| {
                                            let c_name = e.name.local_name.split(':').next_back().unwrap_or(&e.name.local_name);
                                            c_name == unpref_name.as_str() && e.name.namespace.is_none() && e.name.prefix.is_none()
                                        });
                                        if has_no_ns_child {
                                            if elem.name.namespace.is_none() && elem.name.prefix.is_none() {
                                                let _ = try_push(&mut matches, elem);
                                            }
                                        } else {
                                            let _ = try_push(&mut matches, elem);
                                        }
                                    }
                                } else {
                                    let has_no_ns_child = child_elements.clone().any(|e| {
                                        let c_name = e.name.local_name.split(':').next_back().unwrap_or(&e.name.local_name);
                                        c_name == unpref_name.as_str() && e.name.namespace.is_none() && e.name.prefix.is_none()
                                    });
                                    if has_no_ns_child {
                                        if elem.name.namespace.is_none() && elem.name.prefix.is_none() {
                                            let _ = try_push(&mut matches, elem);
                                        }
                                    } else {
                                        let _ = try_push(&mut matches, elem);
                                    }
                                }
                            }
                        }
                    }
                }
                StepTarget::SelfNode | StepTarget::ParentNode => {}
            }
        }

        if matches.is_empty() {
            if stack.len() == 1 && clean_step == clean_root_name {
                idx = idx.saturating_add(1);
                continue;
            }
            return Ok(Vec::new());
        }
        let is_last_step = idx == steps.len().saturating_sub(1);
        let mut explicit_index = None;
        if let Some(idx_usize) = step.index_predicate {
            if idx_usize == 0 || idx_usize > matches.len() {
                if allow_multi_final && is_last_step {
                    return Ok(Vec::new());
                }
                let msg = alloc::format!(
                    "Schema Definition Error: expression evaluation error: Value {} is out of range for element '{}' with length {}",
                    idx_usize,
                    clean_step,
                    matches.len()
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            explicit_index = Some(idx_usize);
        } else if let Some(ref pred_str) = step.predicate_expr {
            let trimmed = pred_str.trim();
            if let Ok(idx_i64) = trimmed.parse::<i64>() {
                if idx_i64 <= 0 || (idx_i64 as usize) > matches.len() {
                    if allow_multi_final && is_last_step {
                        return Ok(Vec::new());
                    }
                    let msg = alloc::format!(
                        "Schema Definition Error: expression evaluation error: Value {} is out of range for element '{}' with length {}",
                        idx_i64,
                        clean_step,
                        matches.len()
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                explicit_index = Some(idx_i64 as usize);
            }
        }

        if allow_multi_final && is_last_step {
            if let Some(exp_idx) = explicit_index {
                return Ok(matches.get(exp_idx.saturating_sub(1)).copied().into_iter().collect());
            }
            return Ok(matches);
        }

        let is_self_instance = is_self_ref && is_last_step && occurs_index > 0;
        if matches.len() > 1 && explicit_index.is_none() && !is_self_instance {
            let qname_desc = if let Some(first_match) = matches.first() {
                if let Some(ref ns) = first_match.name.namespace {
                    if let Some(ref pfx) = first_match.name.prefix {
                        alloc::format!("{}:{{{}}}{}", pfx, ns.as_str(), clean_step)
                    } else if let Some(pfx) = step.prefix() {
                        alloc::format!("{}:{{{}}}{}", pfx, ns.as_str(), clean_step)
                    } else {
                        alloc::format!("{{{}}}{}", ns.as_str(), clean_step)
                    }
                } else {
                    alloc::string::ToString::to_string(clean_step)
                }
            } else {
                alloc::string::ToString::to_string(clean_step)
            };
            let msg = alloc::format!(
                "Schema Definition Error: query-style path expression: Path step '{}' ('{}') ambiguous: matched {} elements but has no index predicate",
                qname_desc,
                clean_step,
                matches.len()
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        let chosen_elem = if let Some(exp_idx) = explicit_index {
            if exp_idx > 0 && exp_idx <= matches.len() {
                matches.get(exp_idx.saturating_sub(1)).copied().unwrap_or(curr)
            } else {
                return Ok(Vec::new());
            }
        } else if is_last_step {
            if occurs_index > 0 && occurs_index <= matches.len() {
                matches.get(occurs_index.saturating_sub(1)).copied().unwrap_or(curr)
            } else {
                matches.first().copied().unwrap_or(curr)
            }
        } else {
            matches.last().copied().unwrap_or(curr)
        };
        let _ = try_push(&mut stack, chosen_elem);
        idx = idx.saturating_add(1);
    }

    Ok(stack.pop().into_iter().collect())
}

