//! Infoset path navigation and strict/loose element query helpers.
//!
//! Provides XPath 2.0 / DFDL path expression traversal over both finalized
//! `InfosetDocument` trees and in-progress `InfosetBuilder` element stacks.
//!
//! # Key Responsibilities
//! - **Namespace & Policy Resolution**: Evaluates `StepTarget` variants (`Wildcard`,
//!   `Clark`, `Prefixed`, `Unprefixed`) against `UnqualifiedPathStepPolicy` and lexical
//!   `in_scope_namespaces` bindings.
//! - **1-Based Predicate Indexing**: Validates explicit `[N]` predicates (`1..=match_len`)
//!   and `occurs_index` array context, emitting `DFDLErrorCode::ArrayIndexOutOfRange` or
//!   empty node sequences depending on `TreeLookupMode`.
//! - **In-Flight Builder Integration**: Splices `open_stack` active elements onto committed
//!   parent `children` using pointer identity (`core::ptr::eq`) with zero cloning.
//! - **Query-Style Ambiguity Enforcement**: Rejects unpredicated multi-match steps in single
//!   evaluation mode as schema definition errors per DFDL path semantics.
//!
//! # Normative References
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element Information Item)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Evaluation)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression Language)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)

extern crate alloc;
use alloc::vec::Vec;

use super::{InfosetBuilder, InfosetDocument, InfosetElement, InfosetNode};
use crate::error::{DFDLError, DFDLResult};
use crate::types::{InfosetPath, StepTarget};
pub(super) use dfdl_infoset::tree::bare_local_name;
use dfdl_types::util::try_push;

/// Extension trait attaching `InfosetPath` navigation helpers onto `dfdl_infoset::InfosetDocument`.
pub trait InfosetDocumentQueryExt {
    /// Finds an `InfosetElement` by path navigation from the document root.
    fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement>;
    /// Finds an `InfosetElement` by path navigation using `occurs_index` for array elements.
    fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement>;
    /// Finds an `InfosetElement` by path navigation returning a `DFDLError` on ambiguity.
    fn find_element_with_context_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<&'a InfosetElement>>;
    /// Resolves all matching elements along `path` in XPath node-sequence mode.
    fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>>;
    /// Finds an `InfosetElement` by path navigation matching namespaces and unqualified policy.
    fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>>;
}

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

/// Builds a child `PathStep` for `elem`, avoiding allocation when `local_name` has no prefix.
fn path_step_for_elem(
    elem: &InfosetElement,
    index_predicate: Option<usize>,
) -> crate::types::PathStep {
    let clean_local = bare_local_name(&elem.name.local_name);
    let target = if clean_local.len() == elem.name.local_name.len() {
        crate::types::StepTarget::QName(elem.name.clone())
    } else if let Some(ref ns) = elem.name.namespace {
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
                path.try_push_step(path_step_for_elem(root, None))?;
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
            path.try_push_step(path_step_for_elem(
                elem,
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
                    path_step_for_elem(
                        last_elem,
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

impl InfosetDocumentQueryExt for InfosetDocument {
    /// Finds an `InfosetElement` by path navigation from the document root.
    ///
    /// Convenience wrapper over `find_element_with_context` with `occurs_index = 0`
    /// (first-occurrence / unindexed context). Any ambiguity or index-bounds error is
    /// mapped to `None`.
    ///
    /// # Arguments
    /// - `path`: Parsed `InfosetPath` to resolve against `self.root`.
    ///
    /// # Returns
    /// `Some(&InfosetElement)` if a unique element resolves along `path`, or `None` if absent
    /// or if resolution errors occur.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    fn find_element<'a>(&'a self, path: &InfosetPath) -> Option<&'a InfosetElement> {
        // Delegate with default `occurs_index = 0` (no array element index override).
        self.find_element_with_context(path, 0)
    }

    /// Finds an `InfosetElement` by path navigation using `occurs_index` for array elements.
    ///
    /// Wraps `find_element_with_context_checked` with `is_self_ref = true` and converts any
    /// `DFDLError` (such as an out-of-range predicate or ambiguous multi-match) into `None`.
    ///
    /// # Arguments
    /// - `path`: Parsed `InfosetPath` to evaluate.
    /// - `occurs_index`: 1-based array occurrence index on the final step, or `0` when unused.
    ///
    /// # Returns
    /// `Some(&InfosetElement)` when found without error, or `None`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    fn find_element_with_context<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
    ) -> Option<&'a InfosetElement> {
        // Treat context lookups as potential self-references and collapse errors to `None`.
        self.find_element_with_context_checked(path, occurs_index, true)
            .ok()
            .flatten()
    }

    /// Finds an `InfosetElement` by path navigation using `occurs_index` for array elements,
    /// returning a `DFDLError` if a query-style path returns multiple elements without an index predicate.
    ///
    /// Uses `UnqualifiedPathStepPolicy::PreferDefaultNamespace` with an empty in-scope
    /// namespace table.
    ///
    /// # Arguments
    /// - `path`: Parsed `InfosetPath` to resolve.
    /// - `occurs_index`: 1-based array occurrence index for the final step, or `0` if none.
    /// - `is_self_ref`: Whether the path targets a self-referencing array context where
    ///   `occurs_index > 0` disambiguates multiple final matches.
    ///
    /// # Returns
    /// `Ok(Some(&InfosetElement))` if matched, or `Ok(None)` if no element exists at `path`.
    ///
    /// # Errors
    /// Returns `DFDLError` on ambiguous multi-element matches without an index predicate,
    /// non-integer predicates, out-of-bounds `[N]` indices, or allocation failure.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    fn find_element_with_context_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        // Default to `PreferDefaultNamespace` with no explicit namespace declarations.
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
    ///
    /// Intended for functions like `fn:count` or `fn:exists` that accept an entire node
    /// sequence rather than a single scalar item.
    ///
    /// # Arguments
    /// - `path`: Parsed `InfosetPath` to evaluate.
    /// - `policy`: `UnqualifiedPathStepPolicy` controlling unprefixed step matching.
    /// - `in_scope_namespaces`: Lexical `(prefix, uri)` bindings; an empty prefix `""` denotes
    ///   the default namespace.
    ///
    /// # Returns
    /// A `Vec<&InfosetElement>` containing all matching elements at the final step (possibly empty).
    ///
    /// # Errors
    /// Returns `DFDLError` on invalid non-integer step predicates, out-of-range indices on
    /// intermediate steps, or internal stack allocation failure.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    fn find_elements_sequence<'a>(
        &'a self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<&'a InfosetElement>> {
        // Query finalized document without an `open_stack` in `Sequence` lookup mode.
        find_elements_in_tree_impl(
            self.root.as_ref(),
            None,
            path,
            TreeLookupMode::Sequence,
            policy,
            in_scope_namespaces,
        )
    }

    /// Finds an `InfosetElement` by path navigation, matching namespaces and respecting
    /// the `UnqualifiedPathStepPolicy` for unqualified path steps.
    ///
    /// # Arguments
    /// - `path`: Parsed `InfosetPath` to resolve from `self.root`.
    /// - `occurs_index`: 1-based array occurrence index on the final step (`0` when unset).
    /// - `is_self_ref`: `true` if `occurs_index` may disambiguate a multi-match final step.
    /// - `policy`: `UnqualifiedPathStepPolicy` governing unprefixed step resolution.
    /// - `in_scope_namespaces`: Lexical `(prefix, uri)` bindings in scope at the expression site.
    ///
    /// # Returns
    /// `Ok(Some(&InfosetElement))` when found, or `Ok(None)` when absent.
    ///
    /// # Errors
    /// Returns `DFDLError` on ambiguous unpredicated multi-match steps, non-integer predicates,
    /// out-of-range indices (`ArrayIndexOutOfRange`), or allocation failure.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    fn find_element_with_policy_checked<'a>(
        &'a self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<&'a InfosetElement>> {
        // Evaluate strictly against the committed `InfosetDocument` root (`open_stack = None`).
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

/// Traverses an element tree or in-progress builder stack to resolve an `InfosetPath` to a single element.
///
/// If `open_stack` is provided, elements currently open on the stack are treated as active
/// children of their parent stack elements without needing to clone or reconstruct the tree.
///
/// # Arguments
/// - `root`: Root `InfosetElement` of the document or active stack bottom, or `None` if empty.
/// - `open_stack`: Optional slice of open `InfosetElement`s from root toward current leaf.
/// - `path`: Parsed `InfosetPath` to navigate.
/// - `occurs_index`: 1-based final-step array occurrence index (`0` if unset).
/// - `is_self_ref`: `true` if `occurs_index` disambiguates self-referential array matches.
/// - `policy`: `UnqualifiedPathStepPolicy` for unprefixed steps.
/// - `in_scope_namespaces`: Lexical `(prefix, uri)` bindings in scope (`""` prefix = default ns).
///
/// # Returns
/// `Ok(Some(&InfosetElement))` on match, or `Ok(None)` if no element matches `path`.
///
/// # Errors
/// Propagates `DFDLError` from `find_elements_in_tree_impl` on invalid predicates, out-of-range
/// indices, query-style ambiguity, or allocation failure.
///
/// # Normative References
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
pub fn find_element_in_tree<'a>(
    root: Option<&'a InfosetElement>,
    open_stack: Option<&'a [InfosetElement]>,
    path: &InfosetPath,
    occurs_index: usize,
    is_self_ref: bool,
    policy: crate::types::UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<Option<&'a InfosetElement>> {
    // Run the unified resolver in `Single` mode and pop the at-most-one matched element.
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
fn non_prefixed_qname_matches(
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

#[inline]
fn non_prefixed_step_matches(
    elem: &InfosetElement,
    clean_elem: &str,
    local_target: &str,
    policy: crate::types::UnqualifiedPathStepPolicy,
    default_ns: Option<&str>,
) -> bool {
    non_prefixed_qname_matches(&elem.name, clean_elem, local_target, policy, default_ns)
}

fn step_matches_qname(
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

/// Evaluates whether a candidate `InfosetElement` satisfies a single `PathStep`'s node test.
///
/// Handles wildcard (`*`), Clark notation (`{uri}local`), prefixed (`pfx:local`), and
/// unprefixed (`local`) targets. Axis-only steps (`.` / `..`) return `false` because they
/// are handled directly by stack manipulation in `find_elements_in_tree_impl`.
///
/// # Arguments
/// - `elem`: Candidate `InfosetElement` to test.
/// - `step`: `PathStep` whose `target` specifies the node test.
/// - `policy`: `UnqualifiedPathStepPolicy` for unprefixed targets.
/// - `default_ns`: Optional default namespace URI in scope.
/// - `in_scope_namespaces`: Lexical `(prefix, uri)` bindings searched from innermost to outermost.
///
/// # Returns
/// `true` if `elem` matches `step.target`.
///
/// # Normative References
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[inline]
fn step_matches_elem(
    elem: &InfosetElement,
    step: &crate::types::PathStep,
    policy: crate::types::UnqualifiedPathStepPolicy,
    default_ns: Option<&str>,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> bool {
    step_matches_qname(&elem.name, step, policy, default_ns, in_scope_namespaces)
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
fn check_index_bounds(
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
fn resolve_step_index(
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

/// Core path-resolution engine over committed `InfosetElement` trees and optional `open_stack`s.
///
/// Traverses `path` step-by-step from `root` (for absolute paths) or from `root` as the
/// starting context element (for relative paths), supporting `.` (`self`), `..` (`parent`),
/// wildcard/qualified/unqualified child steps, 1-based `[N]` predicates, and in-flight
/// builder children via `open_stack`.
///
/// # Arguments
/// - `root`: Starting `InfosetElement` (`InfosetDocument::root` or bottom of `open_stack`),
///   or `None` if no document root exists yet.
/// - `open_stack`: Optional slice of currently open builder elements ordered root-to-leaf.
///   For any stack element `curr`, the next element `open_stack[pos + 1]` (matched by pointer
///   identity `core::ptr::eq`) is included as its active uncommitted child.
/// - `path`: Parsed `InfosetPath` to evaluate.
/// - `mode`: `TreeLookupMode::Single` (strict single-item lookup) or `TreeLookupMode::Sequence`
///   (collects all final-step matches without ambiguity/OOB errors).
/// - `policy`: `UnqualifiedPathStepPolicy` for unprefixed steps.
/// - `in_scope_namespaces`: Lexical `(prefix, uri)` bindings; `""` prefix defines `default_ns`.
///
/// # Returns
/// A `Vec<&InfosetElement>` containing zero or one element in `Single` mode, or zero or
/// more elements in `Sequence` mode.
///
/// # Errors
/// Returns `DFDLError` when:
/// - A step predicate is non-integer (`SchemaDefinition`).
/// - An index predicate is out of `1..=matches.len()` in `Single` mode (`ArrayIndexOutOfRange`).
/// - Multiple elements match an unpredicated step in `Single` mode (unless `is_self_ref` with
///   `occurs_index > 0` disambiguates the final step) (`SchemaDefinition`).
/// - Internal traversal `Vec` allocation fails under resource limits.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
pub fn find_elements_in_tree_impl<'a>(
    root: Option<&'a InfosetElement>,
    open_stack: Option<&'a [InfosetElement]>,
    path: &InfosetPath,
    mode: TreeLookupMode,
    policy: crate::types::UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<Vec<&'a InfosetElement>> {
    // Unpack cardinality, self-reference disambiguation, and sequence-mode flags.
    let (occurs_index, is_self_ref, allow_multi_final) = match mode {
        TreeLookupMode::Single {
            occurs_index,
            is_self_ref,
        } => (occurs_index, is_self_ref, false),
        TreeLookupMode::Sequence => (0, false, true),
    };
    // Empty tree has no elements to match.
    let root = match root {
        Some(r) => r,
        None => return Ok(Vec::new()),
    };
    let steps = path.steps();
    // Empty step list (e.g. `/` root path) resolves directly to `root`.
    if steps.is_empty() {
        return Ok(alloc::vec![root]);
    }

    // Maintain ancestor trail for `..` (`parent::`) navigation using fallible pushes.
    let mut stack: Vec<&'a InfosetElement> = Vec::new();
    try_push(&mut stack, root)?;

    // Resolve innermost default namespace (`prefix == ""`) if declared in scope.
    let default_ns = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());

    let mut idx: usize = 0;
    // Absolute paths (`/root/...`) must match `root` against step 0 before descending.
    if path.is_absolute() {
        if let Some(first_step) = steps.first() {
            if !step_matches_elem(root, first_step, policy, default_ns, in_scope_namespaces) {
                return Ok(Vec::new());
            }
            // Validate root step predicates identically to child steps (`AUD-014`):
            // `/root[abc]` raises `SchemaDefinition`, `/root[2]` raises `ArrayIndexOutOfRange`
            // in `Single` mode (or yields empty in `Sequence` mode).
            if resolve_step_index(first_step, 1, allow_multi_final, &root.name.local_name)?
                .is_none()
            {
                return Ok(Vec::new());
            }
            // Consume step 0 so the main loop starts at step 1 (children of `root`).
            idx = 1;
        }
    }

    // Walk remaining path steps left-to-right, updating `stack` as the current focus moves.
    while idx < steps.len() {
        let step = match steps.get(idx) {
            Some(s) => s,
            None => break,
        };

        // `.` (`self::`) or `self::QName` — verify node test and index predicate when present.
        if step.is_self() {
            if step.target != StepTarget::SelfNode {
                let Some(&curr) = stack.last() else {
                    return Ok(Vec::new());
                };
                if !step_matches_elem(curr, step, policy, default_ns, in_scope_namespaces) {
                    return Ok(Vec::new());
                }
            }
            if let Some(p_idx) = step.index_predicate {
                if p_idx != 1 {
                    return Ok(Vec::new());
                }
            }
            idx = idx.saturating_add(1);
            continue;
        }

        // `..` (`parent::`) or `parent::QName` — stepping above root returns empty (never clamps).
        if step.is_parent() {
            if stack.len() <= 1 {
                return Ok(Vec::new());
            }
            let _ = stack.pop();
            if step.target != StepTarget::ParentNode {
                let Some(&parent) = stack.last() else {
                    return Ok(Vec::new());
                };
                if !step_matches_elem(parent, step, policy, default_ns, in_scope_namespaces) {
                    return Ok(Vec::new());
                }
            }
            if let Some(p_idx) = step.index_predicate {
                if p_idx != 1 {
                    return Ok(Vec::new());
                }
            }
            idx = idx.saturating_add(1);
            continue;
        }

        let curr = match stack.last() {
            Some(c) => *c,
            None => break,
        };

        let mut matches = Vec::new();
        let clean_step = step.local_name();

        // If traversing an in-progress `InfosetBuilder`, find whether `curr` is on `open_stack`
        // and splice its immediately following open child (`pos + 1`) after committed `curr.children`.
        let active_child = if let Some(open) = open_stack {
            open.iter()
                .position(|e| core::ptr::eq(e, curr))
                .and_then(|pos| open.get(pos.saturating_add(1)))
        } else {
            None
        };

        // Iterate over all finalized children followed by the optional active in-flight child.
        let child_elements = curr
            .children
            .iter()
            .map(|node| match node {
                InfosetNode::Element(ref elem) => elem,
            })
            .chain(active_child);

        // Collect every child element matching the current step's node test.
        for elem in child_elements {
            if step_matches_elem(elem, step, policy, default_ns, in_scope_namespaces) {
                try_push(&mut matches, elem)?;
            }
        }
        // Single-pass `PreferDefaultNamespace` resolution: if any matched child belongs to the
        // in-scope default namespace, drop unnamespaced matches so default-ns siblings win.
        if policy == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
            && (matches!(step.target, StepTarget::Unprefixed(_))
                || matches!(&step.target, StepTarget::QName(q) if q.namespace.is_none()))
        {
            if let Some(def_uri) = default_ns {
                if matches
                    .iter()
                    .any(|e| e.name.namespace.as_deref() == Some(def_uri))
                {
                    matches.retain(|e| e.name.namespace.as_deref() == Some(def_uri));
                }
            }
        }

        // No matching child at this step means the path does not resolve.
        if matches.is_empty() {
            return Ok(Vec::new());
        }
        let is_last_step = idx == steps.len().saturating_sub(1);
        // Validate any `[N]` index predicate; `None` signals OOB suppressed in `Sequence` mode.
        let Some(explicit_index) =
            resolve_step_index(step, matches.len(), allow_multi_final, clean_step)?
        else {
            return Ok(Vec::new());
        };

        // In `Sequence` mode on the final step, return either the single indexed element
        // or the entire matched sibling sequence without raising an ambiguity error.
        if allow_multi_final && is_last_step {
            if let Some(exp_idx) = explicit_index {
                return Ok(matches
                    .get(exp_idx.saturating_sub(1))
                    .copied()
                    .into_iter()
                    .collect());
            }
            return Ok(matches);
        }

        // Self-referential array expressions may rely on `occurs_index` on the final step.
        let is_self_instance = is_self_ref && is_last_step && occurs_index > 0;
        // Reject unpredicated multi-match steps in `Single` mode as query-style ambiguity SDEs.
        // Exception: a self-referential final step with `occurs_index > 0` selects its instance.
        if matches.len() > 1 && explicit_index.is_none() && !is_self_instance {
            // Format QName context (`prefix:{uri}local`, `{uri}local`, or `local`) for diagnostics,
            // preferring the element's lexical prefix and falling back to the path step's prefix.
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
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }

        // Select the concrete element to descend into for the next step (or final return):
        // 1) Explicit 1-based `[N]` predicate takes precedence.
        // 2) On the final step, use 1-based `occurs_index` when valid, else the first match.
        // 3) On intermediate steps, pick `last()` (safe since ambiguity already ruled out >1).
        let chosen_elem = if let Some(exp_idx) = explicit_index {
            // Convert validated 1-based predicate index to 0-based offset.
            if exp_idx > 0 && exp_idx <= matches.len() {
                matches
                    .get(exp_idx.saturating_sub(1))
                    .copied()
                    .unwrap_or(curr)
            } else {
                // Defensive fallback if bounds were suppressed; yield empty match set.
                return Ok(Vec::new());
            }
        } else if is_last_step {
            // Disambiguate final-step array occurrences via 1-based `occurs_index` when active.
            if occurs_index > 0 && occurs_index <= matches.len() {
                matches
                    .get(occurs_index.saturating_sub(1))
                    .copied()
                    .unwrap_or(curr)
            } else {
                // Unindexed single-match final step.
                matches.first().copied().unwrap_or(curr)
            }
        } else {
            // Unpredicated intermediate step (`matches.len() == 1`, guaranteed above).
            matches.last().copied().unwrap_or(curr)
        };
        // Push selected node onto traversal stack and advance to the next step.
        try_push(&mut stack, chosen_elem)?;
        idx = idx.saturating_add(1);
    }

    // Return the final focus element at the top of the traversal stack.
    Ok(stack.pop().into_iter().collect())
}

/// Counts non-`Absent` direct children of the target ancestor resolved from a simple
/// relative `InfosetPath` (`local`, `./local`, or `../local`) with zero heap allocation.
///
/// Avoids `InfosetPath::clone` and `Vec<&InfosetElement>` in hot `fn:count` and `fn:exists`
/// loops. Returns `None` if `current_path` or `rel_path` falls outside the simple unambiguous
/// shape (e.g., predicates, wildcards, prefixed steps, or multi-hop relative paths) so callers
/// fall back seamlessly to `normalize_infoset_path`.
///
/// # Arguments
/// - `doc`: Finalized `InfosetDocument` being queried.
/// - `current_path`: Active evaluation context path (must be absolute and non-empty).
/// - `rel_path`: Relative path expression AST (`local`, `./local`, or `../local`).
/// - `policy`: Active `UnqualifiedPathStepPolicy` governing unprefixed name matching.
/// - `in_scope_namespaces`: Active lexical `(prefix, uri)` bindings; `""` denotes default ns.
///
/// # Returns
/// `Some(count)` of matching non-`Absent` siblings when resolved unambiguously; `None` if any
/// step requires general allocation-backed resolution or encounters ambiguity/missing nodes.
///
/// # Normative References
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn count_simple_relative_siblings(
    doc: &InfosetDocument,
    current_path: &InfosetPath,
    rel_path: &InfosetPath,
    policy: crate::types::UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> Option<usize> {
    // Fast-path applies only to relative queries evaluated from an absolute context path.
    if rel_path.is_absolute() || !current_path.is_absolute() {
        return None;
    }
    let rel_steps = rel_path.steps();
    // Parse supported relative shapes: 1-step (`local`) or 2-step (`./local` or `../local`),
    // extracting `(parent_levels_to_pop, bare_local_name)`.
    let (parent_levels, target_local): (usize, &str) = match rel_steps {
        [s0] => {
            // Reject non-child axes or any predicate on the single relative step.
            if s0.axis != crate::types::PathAxis::Child
                || s0.index_predicate.is_some()
                || s0.predicate_expr.is_some()
            {
                return None;
            }
            let local = bare_target_local(&s0.target)?;
            (0, local)
        }
        [s0, s1] => {
            // Reject predicates on either step and require a child axis on the leaf step.
            if s0.index_predicate.is_some()
                || s0.predicate_expr.is_some()
                || s1.axis != crate::types::PathAxis::Child
                || s1.index_predicate.is_some()
                || s1.predicate_expr.is_some()
            {
                return None;
            }
            // Only `.` (0 hops up) and `..` (1 hop up) are supported without stack traversal.
            let levels = if s0.is_self() && s0.target == StepTarget::SelfNode {
                0
            } else if s0.is_parent() && s0.target == StepTarget::ParentNode {
                1
            } else {
                return None;
            };
            let local = bare_target_local(&s1.target)?;
            (levels, local)
        }
        // Longer relative paths or empty relative paths fall back to general resolution.
        _ => return None,
    };

    let ctx_steps = current_path.steps();
    // Ensure popping `parent_levels` still leaves at least the root step (`target_depth >= 1`).
    if ctx_steps.len() <= parent_levels {
        return None;
    }
    let target_depth = ctx_steps.len().saturating_sub(parent_levels);
    let root = doc.root.as_ref()?;
    // Look up the innermost default namespace (`prefix == ""`) if declared in scope.
    let default_ns = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());

    // Match root step (`ctx_steps[0]`) without allocating.
    let first = ctx_steps.first()?;
    if first.is_self()
        || first.is_parent()
        || (first.predicate_expr.is_some() && first.index_predicate.is_none())
        || !step_matches_elem(root, first, policy, default_ns, in_scope_namespaces)
    {
        return None;
    }
    // Root element only exists at 1-based index 1.
    if first.index_predicate.is_some_and(|i| i != 1) {
        return None;
    }

    // Descend step-by-step down to the target container element.
    let mut curr = root;
    for step in ctx_steps.get(1..target_depth)? {
        // Bail out to full evaluator on axis steps or unparsed string predicates.
        if step.is_self()
            || step.is_parent()
            || step.axis != crate::types::PathAxis::Child
            || (step.predicate_expr.is_some() && step.index_predicate.is_none())
        {
            return None;
        }
        // Check whether `PreferDefaultNamespace` disambiguation applies to this context step.
        let use_pref = policy == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
            && default_ns.is_some()
            && (matches!(step.target, StepTarget::Unprefixed(_))
                || matches!(&step.target, StepTarget::QName(q) if q.namespace.is_none()));
        // Pass 1: count all matching children and default-namespace matching children.
        let mut all_count: usize = 0;
        let mut pref_count: usize = 0;
        for InfosetNode::Element(child) in &curr.children {
            if step_matches_elem(child, step, policy, default_ns, in_scope_namespaces) {
                all_count = all_count.saturating_add(1);
                if use_pref && child.name.namespace.as_deref() == default_ns {
                    pref_count = pref_count.saturating_add(1);
                }
            }
        }
        // Narrow to default-namespace siblings if at least one default-ns match exists.
        let use_def = use_pref && pref_count > 0;
        let eff_count = if use_def { pref_count } else { all_count };
        // Convert 1-based predicate (or unique unpredicated match) into a 0-based offset.
        let want_idx = match step.index_predicate {
            Some(i) if i >= 1 && i <= eff_count => i.saturating_sub(1),
            None if eff_count == 1 => 0,
            _ => return None,
        };
        // Pass 2: select the `want_idx`-th matching child under the active filter.
        let mut seen: usize = 0;
        let mut chosen: Option<&InfosetElement> = None;
        for InfosetNode::Element(child) in &curr.children {
            if step_matches_elem(child, step, policy, default_ns, in_scope_namespaces)
                && (!use_def || child.name.namespace.as_deref() == default_ns)
            {
                if seen == want_idx {
                    chosen = Some(child);
                    break;
                }
                seen = seen.saturating_add(1);
            }
        }
        curr = chosen?;
    }

    // Count non-Absent direct children matching `target_local` with `PreferDefaultNamespace` fidelity.
    // Note: `any_pref_total` tracks *all* default-ns matches (including `Absent`) so that an absent
    // default-ns sibling still prevents falling back to unnamespaced matches of the same local name.
    let mut all_present: usize = 0;
    let mut pref_present: usize = 0;
    let mut any_pref_total = false;
    for InfosetNode::Element(elem) in &curr.children {
        let clean_elem = bare_local_name(&elem.name.local_name);
        if non_prefixed_step_matches(elem, clean_elem, target_local, policy, default_ns) {
            let is_absent = matches!(elem.state, crate::infoset::state::ElementState::Absent);
            if elem.name.namespace.as_deref() == default_ns {
                any_pref_total = true;
                if !is_absent {
                    pref_present = pref_present.saturating_add(1);
                }
            }
            if !is_absent {
                all_present = all_present.saturating_add(1);
            }
        }
    }
    // Return default-namespace count when `PreferDefaultNamespace` found any default-ns match.
    if policy == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
        && default_ns.is_some()
        && any_pref_total
    {
        Some(pref_present)
    } else {
        Some(all_present)
    }
}

/// Extension trait attaching `InfosetPath` navigation helpers onto [`InfosetArena`](crate::infoset::InfosetArena).
pub trait InfosetArenaQueryExt {
    /// Resolves all matching node IDs along `path` in XPath node-sequence mode.
    fn find_nodes_sequence(
        &self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<crate::infoset::ArenaNodeId>>;

    /// Resolves a single node ID in `self` respecting policy, namespaces, and ambiguity rules.
    fn find_node_with_policy_checked(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<crate::infoset::ArenaNodeId>>;

    /// Zero-allocation relative sibling count (`local`, `./local`, or `../local`), skipping `Absent` nodes.
    fn count_simple_relative_siblings(
        &self,
        current_path: &InfosetPath,
        rel_path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> Option<usize>;
}

impl InfosetArenaQueryExt for crate::infoset::InfosetArena {
    fn find_nodes_sequence(
        &self,
        path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Vec<crate::infoset::ArenaNodeId>> {
        find_nodes_in_arena_impl(
            self,
            path,
            TreeLookupMode::Sequence,
            policy,
            in_scope_namespaces,
        )
    }

    fn find_node_with_policy_checked(
        &self,
        path: &InfosetPath,
        occurs_index: usize,
        is_self_ref: bool,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<crate::infoset::ArenaNodeId>> {
        find_nodes_in_arena_impl(
            self,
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

    fn count_simple_relative_siblings(
        &self,
        current_path: &InfosetPath,
        rel_path: &InfosetPath,
        policy: crate::types::UnqualifiedPathStepPolicy,
        in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    ) -> Option<usize> {
        let (parent_levels, target_local) = parse_simple_relative_target(current_path, rel_path)?;
        let ctx_steps = current_path.steps();
        if ctx_steps.len() <= parent_levels {
            return None;
        }
        let target_depth = ctx_steps.len().saturating_sub(parent_levels);
        let root_id = self.root()?;
        let root_name = self.node(root_id).and_then(|n| self.node_name(n))?;
        let default_ns = in_scope_namespaces
            .iter()
            .rev()
            .find(|(p, _)| p.is_empty())
            .map(|(_, u)| u.as_str());

        let first = ctx_steps.first()?;
        if first.is_self()
            || first.is_parent()
            || (first.predicate_expr.is_some() && first.index_predicate.is_none())
            || !step_matches_qname(root_name, first, policy, default_ns, in_scope_namespaces)
        {
            return None;
        }
        if first.index_predicate.is_some_and(|i| i != 1) {
            return None;
        }

        let mut curr_id = root_id;
        for step in ctx_steps.get(1..target_depth)? {
            if step.is_self()
                || step.is_parent()
                || step.axis != crate::types::PathAxis::Child
                || (step.predicate_expr.is_some() && step.index_predicate.is_none())
            {
                return None;
            }
            let use_pref = policy
                == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
                && default_ns.is_some()
                && (matches!(step.target, StepTarget::Unprefixed(_))
                    || matches!(&step.target, StepTarget::QName(q) if q.namespace.is_none()));
            let mut all_count: usize = 0;
            let mut pref_count: usize = 0;
            for (_, child) in self.children(curr_id) {
                let qn = self.node_name(child)?;
                if step_matches_qname(qn, step, policy, default_ns, in_scope_namespaces) {
                    all_count = all_count.saturating_add(1);
                    if use_pref && qn.namespace.as_deref() == default_ns {
                        pref_count = pref_count.saturating_add(1);
                    }
                }
            }
            let use_def = use_pref && pref_count > 0;
            let eff_count = if use_def { pref_count } else { all_count };
            let want_idx = match step.index_predicate {
                Some(i) if i >= 1 && i <= eff_count => i.saturating_sub(1),
                None if eff_count == 1 => 0,
                _ => return None,
            };
            let mut seen: usize = 0;
            let mut chosen = None;
            for (cid, child) in self.children(curr_id) {
                let qn = self.node_name(child)?;
                if step_matches_qname(qn, step, policy, default_ns, in_scope_namespaces)
                    && (!use_def || qn.namespace.as_deref() == default_ns)
                {
                    if seen == want_idx {
                        chosen = Some(cid);
                        break;
                    }
                    seen = seen.saturating_add(1);
                }
            }
            curr_id = chosen?;
        }

        let mut all_present: usize = 0;
        let mut pref_present: usize = 0;
        let mut any_pref_total = false;
        for (_, elem) in self.children(curr_id) {
            let qn = self.node_name(elem)?;
            let clean_elem = bare_local_name(&qn.local_name);
            if non_prefixed_qname_matches(qn, clean_elem, target_local, policy, default_ns) {
                let is_absent = matches!(elem.state, crate::infoset::ArenaElementState::Absent);
                if qn.namespace.as_deref() == default_ns {
                    any_pref_total = true;
                    if !is_absent {
                        pref_present = pref_present.saturating_add(1);
                    }
                }
                if !is_absent {
                    all_present = all_present.saturating_add(1);
                }
            }
        }
        if policy == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
            && default_ns.is_some()
            && any_pref_total
        {
            Some(pref_present)
        } else {
            Some(all_present)
        }
    }
}

/// Core path-resolution engine over a flat [`InfosetArena`](crate::infoset::InfosetArena),
/// enforcing identical axis, predicate, namespace, and ambiguity rules as `find_elements_in_tree_impl`.
fn find_nodes_in_arena_impl(
    arena: &crate::infoset::InfosetArena,
    path: &InfosetPath,
    mode: TreeLookupMode,
    policy: crate::types::UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<Vec<crate::infoset::ArenaNodeId>> {
    let (occurs_index, is_self_ref, allow_multi_final) = match mode {
        TreeLookupMode::Single {
            occurs_index,
            is_self_ref,
        } => (occurs_index, is_self_ref, false),
        TreeLookupMode::Sequence => (0, false, true),
    };
    let Some(root_id) = arena.root() else {
        return Ok(Vec::new());
    };
    let steps = path.steps();
    if steps.is_empty() {
        return Ok(alloc::vec![root_id]);
    }
    let mut stack: Vec<crate::infoset::ArenaNodeId> = Vec::new();
    try_push(&mut stack, root_id)?;

    let default_ns = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());

    let mut idx: usize = 0;
    if path.is_absolute() {
        if let Some(first_step) = steps.first() {
            let Some(root_name) = arena.node(root_id).and_then(|n| arena.node_name(n)) else {
                return Ok(Vec::new());
            };
            if !step_matches_qname(
                root_name,
                first_step,
                policy,
                default_ns,
                in_scope_namespaces,
            ) {
                return Ok(Vec::new());
            }
            if resolve_step_index(first_step, 1, allow_multi_final, &root_name.local_name)?
                .is_none()
            {
                return Ok(Vec::new());
            }
            idx = 1;
        }
    }

    while idx < steps.len() {
        let Some(step) = steps.get(idx) else {
            break;
        };
        if step.is_self() {
            if step.target != StepTarget::SelfNode {
                let Some(&curr_id) = stack.last() else {
                    return Ok(Vec::new());
                };
                let Some(curr_name) = arena.node(curr_id).and_then(|n| arena.node_name(n)) else {
                    return Ok(Vec::new());
                };
                if !step_matches_qname(curr_name, step, policy, default_ns, in_scope_namespaces) {
                    return Ok(Vec::new());
                }
            }
            if step.index_predicate.is_some_and(|p| p != 1) {
                return Ok(Vec::new());
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if step.is_parent() {
            if stack.len() <= 1 {
                return Ok(Vec::new());
            }
            let _ = stack.pop();
            if step.target != StepTarget::ParentNode {
                let Some(&parent_id) = stack.last() else {
                    return Ok(Vec::new());
                };
                let Some(p_name) = arena.node(parent_id).and_then(|n| arena.node_name(n)) else {
                    return Ok(Vec::new());
                };
                if !step_matches_qname(p_name, step, policy, default_ns, in_scope_namespaces) {
                    return Ok(Vec::new());
                }
            }
            if step.index_predicate.is_some_and(|p| p != 1) {
                return Ok(Vec::new());
            }
            idx = idx.saturating_add(1);
            continue;
        }

        let Some(&curr_id) = stack.last() else {
            break;
        };
        let mut matches: Vec<(crate::infoset::ArenaNodeId, &crate::types::QName)> = Vec::new();
        let clean_step = step.local_name();

        for (cid, node) in arena.children(curr_id) {
            if let Some(qn) = arena.node_name(node) {
                if step_matches_qname(qn, step, policy, default_ns, in_scope_namespaces) {
                    try_push(&mut matches, (cid, qn))?;
                }
            }
        }
        if policy == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
            && (matches!(step.target, StepTarget::Unprefixed(_))
                || matches!(&step.target, StepTarget::QName(q) if q.namespace.is_none()))
        {
            if let Some(def_uri) = default_ns {
                if matches
                    .iter()
                    .any(|(_, qn)| qn.namespace.as_deref() == Some(def_uri))
                {
                    matches.retain(|(_, qn)| qn.namespace.as_deref() == Some(def_uri));
                }
            }
        }

        if matches.is_empty() {
            return Ok(Vec::new());
        }
        let is_last_step = idx == steps.len().saturating_sub(1);
        let Some(explicit_index) =
            resolve_step_index(step, matches.len(), allow_multi_final, clean_step)?
        else {
            return Ok(Vec::new());
        };
        if allow_multi_final && is_last_step {
            if let Some(exp_idx) = explicit_index {
                return Ok(matches
                    .get(exp_idx.saturating_sub(1))
                    .map(|&(id, _)| id)
                    .into_iter()
                    .collect());
            }
            return Ok(matches.into_iter().map(|(id, _)| id).collect());
        }
        let is_self_instance = is_self_ref && is_last_step && occurs_index > 0;
        if matches.len() > 1 && explicit_index.is_none() && !is_self_instance {
            let qname_desc = if let Some((_, first_qn)) = matches.first() {
                if let Some(ref ns) = first_qn.namespace {
                    if let Some(ref pfx) = first_qn.prefix {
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
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
        let chosen_id = if let Some(exp_idx) = explicit_index {
            if exp_idx > 0 && exp_idx <= matches.len() {
                matches
                    .get(exp_idx.saturating_sub(1))
                    .map_or(curr_id, |&(id, _)| id)
            } else {
                return Ok(Vec::new());
            }
        } else if is_last_step {
            if occurs_index > 0 && occurs_index <= matches.len() {
                matches
                    .get(occurs_index.saturating_sub(1))
                    .map_or(curr_id, |&(id, _)| id)
            } else {
                matches.first().map_or(curr_id, |&(id, _)| id)
            }
        } else {
            matches.last().map_or(curr_id, |&(id, _)| id)
        };
        try_push(&mut stack, chosen_id)?;
        idx = idx.saturating_add(1);
    }
    Ok(stack.pop().into_iter().collect())
}

/// Parses a simple relative sibling target (`local`, `./local`, or `../local`) into
/// `(parent_levels_to_pop, bare_local_name)`.
fn parse_simple_relative_target<'a>(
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
fn bare_target_local(target: &StepTarget) -> Option<&str> {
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

/// Unit tests for fast-path relative sibling counting and absent-element exclusion.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::infoset::{DfdlValue, ElementState};
    use crate::types::{QName, UnqualifiedPathStepPolicy};

    /// Constructs a leaf `InfosetElement` with no children, location, or nil attribute for tests.
    ///
    /// # Arguments
    /// - `name`: Local element name.
    /// - `state`: Initial `ElementState` (`NoValue`, `Value`, or `Absent`).
    ///
    /// # Returns
    /// Minimal `InfosetElement` suitable for constructing synthetic test trees.
    fn make_simple(name: &str, state: ElementState) -> InfosetElement {
        InfosetElement {
            name: QName::local(name),
            state,
            children: Vec::new(),
            is_hidden: false,
            nil_attribute: None,
            location: None,
        }
    }

    /// Verifies `count_simple_relative_siblings` for `../item` and `./item` while skipping `Absent` nodes.
    #[test]
    fn test_count_simple_relative_siblings_parent_and_self_and_absent() {
        // Arrange: build `/root/ackID` with `count`, two present `item`s, and one `Absent` `item`.
        let mut ack_id = make_simple("ackID", ElementState::NoValue);
        ack_id.children.push(InfosetNode::Element(make_simple(
            "count",
            ElementState::Value(DfdlValue::UnsignedShort(2)),
        )));
        ack_id.children.push(InfosetNode::Element(make_simple(
            "item",
            ElementState::Value(DfdlValue::Int(10)),
        )));
        ack_id.children.push(InfosetNode::Element(make_simple(
            "item",
            ElementState::Value(DfdlValue::Int(20)),
        )));
        ack_id.children.push(InfosetNode::Element(make_simple(
            "item",
            ElementState::Absent,
        )));
        let mut root = make_simple("root", ElementState::NoValue);
        root.children.push(InfosetNode::Element(ack_id));
        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 6,
        };

        // Act & Assert (parent hop `../item` from `/root/ackID/count`): only 2 present items count.
        let cur_on_count = InfosetPath::parse("/root/ackID/count");
        let rel_parent_item = InfosetPath::parse("../item");
        assert_eq!(
            count_simple_relative_siblings(
                &doc,
                &cur_on_count,
                &rel_parent_item,
                UnqualifiedPathStepPolicy::PreferDefaultNamespace,
                &[],
            ),
            Some(2)
        );

        // Act & Assert (self hop `./item` from `/root/ackID`): only 2 present items count.
        let cur_on_ack_id = InfosetPath::parse("/root/ackID");
        let rel_self_item = InfosetPath::parse("./item");
        assert_eq!(
            count_simple_relative_siblings(
                &doc,
                &cur_on_ack_id,
                &rel_self_item,
                UnqualifiedPathStepPolicy::PreferDefaultNamespace,
                &[],
            ),
            Some(2)
        );
    }
}
