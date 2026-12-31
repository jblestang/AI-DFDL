//! Path navigation and active-path helpers for in-progress `InfosetBuilder` stacks.

extern crate alloc;
use alloc::vec::Vec;

use super::document::{find_element_in_tree, find_elements_in_tree_impl};
use super::matcher::{bare_local_name, path_step_from_qname, TreeLookupMode};
use crate::error::DFDLResult;
use crate::infoset::tree::{InfosetBuilder, InfosetElement, InfosetNode};
use crate::types::InfosetPath;

/// Extension trait attaching `InfosetPath` navigation and active-path helpers onto
/// [`InfosetBuilder`](dfdl_infoset::tree::InfosetBuilder).
pub trait InfosetBuilderQueryExt {
    /// Resolves all matching elements along `path` in the in-progress builder tree.
    fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>>;

    /// Resolves an element in the in-progress builder tree respecting policy and namespaces.
    fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>>;

    /// Resolves an element in the builder's in-progress Infoset using default policy.
    fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement>;

    /// Resolves an element with a 1-based array occurrence context (`0` if unspecified).
    fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement>;

    /// Fallibly computes the [`InfosetPath`] to the currently open element on `open_stack()`.
    fn try_current_path(&self) -> DFDLResult<InfosetPath>;

    /// Fallibly returns the current [`InfosetPath`], optionally appending `elem_name`.
    fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath>;
}

impl InfosetBuilderQueryExt for InfosetBuilder {
    fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>> {
        let stack = self.open_stack();
        find_elements_in_tree_impl(
            self.document().root.as_ref().or_else(|| stack.first()),
            Some(stack),
            path,
            TreeLookupMode::Sequence,
            policy,
            in_scope_namespaces,
        )
    }

    fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        let stack = self.open_stack();
        find_element_in_tree(
            self.document().root.as_ref().or_else(|| stack.first()),
            Some(stack),
            path,
            occurs_index,
            is_self_ref,
            policy,
            in_scope_namespaces,
        )
    }

    #[inline]
    fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement> {
        self.find_element_with_policy_checked(
            path,
            0,
            false,
            crate::types::UnqualifiedPathStepPolicy::default(),
            &[],
        )
        .ok()
        .flatten()
    }

    #[inline]
    fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement> {
        self.find_element_with_policy_checked(
            path,
            occurs_index,
            false,
            crate::types::UnqualifiedPathStepPolicy::default(),
            &[],
        )
        .ok()
        .flatten()
    }

    fn try_current_path(&self) -> DFDLResult<InfosetPath> {
        let stack = self.open_stack();
        let mut path = InfosetPath::with_capacity(stack.len().saturating_add(1), true);
        if stack.is_empty() {
            if let Some(ref root) = self.document().root {
                path.try_push_step(path_step_from_qname(&root.name, None))?;
            }
            return Ok(path);
        }
        for (i, elem) in stack.iter().enumerate() {
            let prev_count = if i > 0 {
                if let Some(parent) = stack.get(i.saturating_sub(1)) {
                    parent
                        .children
                        .iter()
                        .filter(|child| match child {
                            InfosetNode::Element(c) => {
                                c.name.local_name == elem.name.local_name
                                    && c.name.namespace == elem.name.namespace
                            }
                        })
                        .count()
                } else {
                    0
                }
            } else {
                0
            };
            path.try_push_step(path_step_from_qname(
                &elem.name,
                if prev_count > 0 {
                    Some(prev_count.saturating_add(1))
                } else {
                    None
                },
            ))?;
        }
        Ok(path)
    }

    fn try_current_path_for_element(&self, elem_name: Option<&str>) -> DFDLResult<InfosetPath> {
        let mut path = self.try_current_path()?;
        if !self.is_root_closed() {
            if let Some(name) = elem_name {
                let clean_name = bare_local_name(name);
                let matched_last = self
                    .last_child_element()
                    .filter(|e| bare_local_name(&e.name.local_name) == clean_name);
                let step = if let Some(last_elem) = matched_last {
                    let last_clean = bare_local_name(&last_elem.name.local_name);
                    let occ_count = self.open_stack().last().map_or(1, |parent| {
                        parent
                            .children
                            .iter()
                            .filter(|child| match child {
                                InfosetNode::Element(c) => {
                                    bare_local_name(&c.name.local_name) == last_clean
                                        && c.name.namespace == last_elem.name.namespace
                                }
                            })
                            .count()
                    });
                    path_step_from_qname(
                        &last_elem.name,
                        if occ_count > 1 { Some(occ_count) } else { None },
                    )
                } else {
                    crate::types::PathStep {
                        axis: crate::types::PathAxis::Child,
                        target: crate::types::StepTarget::Unprefixed(alloc::string::String::from(
                            clean_name,
                        )),
                        index_predicate: None,
                        predicate_expr: None,
                        predicate_ast: None,
                    }
                };
                path.try_push_step(step)?;
            }
        }
        Ok(path)
    }
}
