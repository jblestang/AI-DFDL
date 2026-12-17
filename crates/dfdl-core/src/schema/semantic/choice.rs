//! Precompiled `xs:choice` dispatch plans (`ChoicePlan`) for parse and unparse backends.
//!
//! Eliminates runtime re-parsing of `choiceBranchKey` / `choiceBranchKeyRanges` strings,
//! recursive per-event branch QName graph walks during unparsing, and ad-hoc 1-byte discriminator
//! tag extraction in `dfdl-jit`.

extern crate alloc;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use crate::schema::ir::{CompiledChoice, CompiledTerm, NodeId, SequenceKind, TermKind};
use crate::types::QName;

/// Pre-parsed inclusive numeric range from `dfdl:choiceBranchKeyRanges`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceKeyRange {
    /// Inclusive minimum key value.
    pub min: i128,
    /// Inclusive maximum key value.
    pub max: i128,
    /// Target branch `NodeId` when the integer dispatch key lies in `[min, max]`.
    pub branch_id: NodeId,
}

/// Parse-time dispatch strategy for an `xs:choice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceParseDispatch {
    /// Direct dispatch driven by `dfdl:choiceDispatchKey`.
    Direct {
        /// Pre-decoded literal branch keys mapped to their first matching branch `NodeId`.
        exact_keys: BTreeMap<String, NodeId>,
        /// Pre-parsed inclusive numeric ranges from `choiceBranchKeyRanges` in declaration order.
        key_ranges: Vec<ChoiceKeyRange>,
        /// `true` when `choiceDispatchKey` is a constant expression (triggers unparse warning).
        is_constant_dispatch_key: bool,
        /// Raw `dfdl:choiceDispatchKey` literal/expression string when constant (for SDW reporting).
        constant_dispatch_key_raw: Option<alloc::boxed::Box<str>>,
        /// `true` when `choiceDispatchKey` matches `{xs:string(dfdlx:lookAhead(0,8))}` for JIT.
        is_jit_single_byte_lookahead: bool,
    },
    /// Sequential point-of-uncertainty branch exploration.
    Sequential {
        /// `true` when `dfdl:initiatedContent="yes"` applies to direct branches.
        initiated_content: bool,
    },
}

/// Per-branch metadata precomputed for `dfdl-jit` and unparser fallback logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceBranchPlan {
    /// Target branch `NodeId`.
    pub branch_id: NodeId,
    /// Single-byte discriminator tag extracted from `choiceBranchKey` or a 1-byte `initiator`.
    pub single_byte_tag: Option<u8>,
    /// `true` when the branch declares `dfdl:choiceBranchKeyRanges`.
    pub has_key_ranges: bool,
    /// `true` when this branch can legally produce zero infoset events on unparse.
    pub can_be_empty_on_unparse: bool,
}

/// Outcome of matching an infoset element [`QName`] against a choice's first-element map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceUnparseMatch {
    /// Exactly one choice branch can begin with this element QName.
    Unique(NodeId),
    /// Multiple choice branches can begin with this element QName (UPA violation on unparse).
    Ambiguous {
        /// First matching branch in schema declaration order.
        first_branch: NodeId,
    },
}

impl ChoiceUnparseMatch {
    /// Returns the winning or first matching branch [`NodeId`].
    #[inline]
    #[must_use]
    pub const fn first_branch(&self) -> NodeId {
        match *self {
            Self::Unique(id) | Self::Ambiguous { first_branch: id } => id,
        }
    }
}

/// Sorted lookup entry mapping a first visible infoset element QName to its branch match status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnparseBranchEntry {
    namespace: Option<String>,
    local_name: String,
    target: ChoiceUnparseMatch,
}

/// Precompiled parse and unparse dispatch plan for a single `TermKind::Choice` term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoicePlan {
    /// Parse-time dispatch mode (`Direct` vs `Sequential`).
    pub parse_dispatch: ChoiceParseDispatch,
    /// Ordered metadata for every branch of this choice.
    pub branches: Vec<ChoiceBranchPlan>,
    /// `true` when two branches resolve to the same [`ChoiceBranchPlan::single_byte_tag`].
    pub has_duplicate_single_byte_tags: bool,
    /// Sorted map of first visible element QNames to unparse branch match results.
    unparse_first_elements: Vec<UnparseBranchEntry>,
    /// First branch in schema order that can produce zero infoset events when unparsing.
    pub default_empty_branch: Option<NodeId>,
    /// Declared `dfdl:choiceLengthKind` (`implicit` or `explicit`).
    pub choice_length_kind: crate::schema::ir::LengthKind,
    /// Declared constant `dfdl:choiceLength` in bytes, if explicit.
    pub choice_length: Option<usize>,
    /// `true` when `dfdl:initiatedContent="yes"` applies to this choice.
    pub initiated_content: bool,
}

impl ChoicePlan {
    /// Lowers a [`CompiledChoice`] and its term properties into a [`ChoicePlan`].
    #[must_use]
    pub(crate) fn lower(
        terms: &[CompiledTerm],
        choice_term: &CompiledTerm,
        choice: &CompiledChoice,
        can_be_empty: &[bool],
        skippable: &[bool],
    ) -> Self {
        let props = &choice_term.properties;
        let has_dispatch_key =
            props.choice_dispatch_key_ast.is_some() || props.choice_dispatch_key.is_some();

        let is_constant_dispatch_key =
            props.choice_dispatch_key.as_deref().is_some_and(|cdk| {
                let trimmed = cdk.trim();
                trimmed
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .map(str::trim)
                    .is_some_and(|inner| {
                        !inner.is_empty()
                            && !inner.contains('/')
                            && !inner.contains('$')
                            && ((inner.starts_with('\'') && inner.ends_with('\''))
                                || (inner.starts_with('"') && inner.ends_with('"'))
                                || inner.chars().all(|c| c.is_ascii_digit() || c == '-'))
                    })
            });

        let is_jit_single_byte_lookahead = match props.choice_dispatch_key.as_deref() {
            None => false,
            Some(expr) => {
                let compact: String = expr.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                compact == "{xs:string(dfdlx:lookAhead(0,8))}"
            }
        };

        let mut exact_keys: BTreeMap<String, NodeId> = BTreeMap::new();
        let mut key_ranges: Vec<ChoiceKeyRange> = Vec::new();
        let mut branch_plans: Vec<ChoiceBranchPlan> = Vec::with_capacity(choice.branches.len());
        let mut seen_tags: Vec<u8> = Vec::new();
        let mut has_duplicate_single_byte_tags = false;

        let mut unparse_map: BTreeMap<(Option<String>, String), ChoiceUnparseMatch> =
            BTreeMap::new();
        let mut default_empty_branch: Option<NodeId> = None;

        for &branch_id in &choice.branches {
            let b_term_opt = find_term(terms, branch_id);
            let b_can_empty = can_be_empty
                .get(branch_id.0 as usize)
                .copied()
                .unwrap_or(false);
            if default_empty_branch.is_none() && b_can_empty {
                default_empty_branch = Some(branch_id);
            }

            let mut single_byte_tag = None;
            let mut has_key_ranges = false;
            if let Some(b_term) = b_term_opt {
                if has_dispatch_key {
                    if let Some(ref bk) = b_term.properties.choice_branch_key {
                        for k in bk.split_whitespace() {
                            let decoded =
                                crate::expr::properties::decode_dfdl_character_entities(k);
                            exact_keys.entry(decoded).or_insert(branch_id);
                        }
                    }
                    if let Some(ref br) = b_term.properties.choice_branch_key_ranges {
                        let tokens: Vec<&str> = br.split_whitespace().collect();
                        for chunk in tokens.chunks(2) {
                            if let (Some(c0), Some(c1)) = (chunk.first(), chunk.get(1)) {
                                if let (Ok(r_min), Ok(r_max)) =
                                    (c0.parse::<i128>(), c1.parse::<i128>())
                                {
                                    key_ranges.push(ChoiceKeyRange {
                                        min: r_min,
                                        max: r_max,
                                        branch_id,
                                    });
                                }
                            }
                        }
                    }
                }

                has_key_ranges = b_term.properties.choice_branch_key_ranges.is_some();
                single_byte_tag = if let Some(ref bk) = b_term.properties.choice_branch_key {
                    let trimmed = bk.trim();
                    if let Ok(num) = trimmed.parse::<u8>() {
                        Some(num)
                    } else if let (true, Some(&b)) =
                        (trimmed.len() == 1 && trimmed.is_ascii(), trimmed.as_bytes().first())
                    {
                        Some(b)
                    } else {
                        None
                    }
                } else if let Some(init) = b_term.properties.initiator_str() {
                    if let (1, Some(&b)) = (init.len(), init.as_bytes().first()) {
                        Some(b)
                    } else {
                        None
                    }
                } else {
                    None
                };
            }

            if let Some(tag) = single_byte_tag {
                if seen_tags.contains(&tag) {
                    has_duplicate_single_byte_tags = true;
                } else {
                    seen_tags.push(tag);
                }
            }

            branch_plans.push(ChoiceBranchPlan {
                branch_id,
                single_byte_tag,
                has_key_ranges,
                can_be_empty_on_unparse: b_can_empty,
            });

            // Precompute all first visible element QNames reachable from this branch for O(log N)
            // unparse dispatch and static-topology UPA checking.
            let mut branch_qnames: BTreeSet<(Option<String>, String)> = BTreeSet::new();
            let mut visited: Vec<NodeId> = Vec::new();
            collect_branch_first_qnames(
                terms,
                branch_id,
                can_be_empty,
                skippable,
                &mut visited,
                &mut branch_qnames,
            );
            for key in branch_qnames {
                match unparse_map.get_mut(&key) {
                    None => {
                        unparse_map.insert(key, ChoiceUnparseMatch::Unique(branch_id));
                    }
                    Some(entry @ ChoiceUnparseMatch::Unique(_)) => {
                        let first = entry.first_branch();
                        *entry = ChoiceUnparseMatch::Ambiguous {
                            first_branch: first,
                        };
                    }
                    Some(ChoiceUnparseMatch::Ambiguous { .. }) => {}
                }
            }
        }

        let parse_dispatch = if has_dispatch_key {
            let constant_dispatch_key_raw = if is_constant_dispatch_key {
                props.choice_dispatch_key.as_deref().map(alloc::boxed::Box::from)
            } else {
                None
            };
            ChoiceParseDispatch::Direct {
                exact_keys,
                key_ranges,
                is_constant_dispatch_key,
                constant_dispatch_key_raw,
                is_jit_single_byte_lookahead,
            }
        } else {
            ChoiceParseDispatch::Sequential {
                initiated_content: props.initiated_content,
            }
        };

        let unparse_first_elements = unparse_map
            .into_iter()
            .map(|((namespace, local_name), target)| UnparseBranchEntry {
                namespace,
                local_name,
                target,
            })
            .collect();

        Self {
            parse_dispatch,
            branches: branch_plans,
            has_duplicate_single_byte_tags,
            unparse_first_elements,
            default_empty_branch,
            choice_length_kind: props.choice_length_kind,
            choice_length: props.choice_length,
            initiated_content: props.initiated_content,
        }
    }

    /// Resolves a runtime `choiceDispatchKey` string against precompiled keys and numeric ranges.
    #[must_use]
    pub fn lookup_dispatch_key(&self, key: &str) -> Option<NodeId> {
        let ChoiceParseDispatch::Direct {
            exact_keys,
            key_ranges,
            ..
        } = &self.parse_dispatch
        else {
            return None;
        };
        if let Some(&b_id) = exact_keys.get(key) {
            return Some(b_id);
        }
        let key_num = key.parse::<i128>().ok()?;
        for range in key_ranges {
            if key_num >= range.min && key_num <= range.max {
                return Some(range.branch_id);
            }
        }
        None
    }

    /// Looks up the branch matching an infoset element's [`QName`] in O(log K) without allocating.
    #[must_use]
    pub fn select_unparse_branch(&self, name: &QName) -> Option<ChoiceUnparseMatch> {
        let target_ns = name.namespace.as_deref();
        let target_local = name.local_name.as_str();
        let idx = self
            .unparse_first_elements
            .binary_search_by(|entry| {
                (entry.namespace.as_deref(), entry.local_name.as_str())
                    .cmp(&(target_ns, target_local))
            })
            .ok()?;
        self.unparse_first_elements.get(idx).map(|e| e.target)
    }

    /// Returns `true` when `choiceDispatchKey` is a constant literal expression.
    #[inline]
    #[must_use]
    pub const fn has_constant_dispatch_key(&self) -> bool {
        matches!(
            self.parse_dispatch,
            ChoiceParseDispatch::Direct {
                is_constant_dispatch_key: true,
                ..
            }
        )
    }

    /// Returns the raw constant `choiceDispatchKey` string for warning emission, if any.
    #[inline]
    #[must_use]
    pub fn constant_dispatch_key_raw(&self) -> Option<&str> {
        match &self.parse_dispatch {
            ChoiceParseDispatch::Direct {
                constant_dispatch_key_raw,
                ..
            } => constant_dispatch_key_raw.as_deref(),
            ChoiceParseDispatch::Sequential { .. } => None,
        }
    }

    /// Returns `true` when the choice dispatch mode is compatible with JIT tag dispatch.
    #[inline]
    #[must_use]
    pub const fn is_jit_dispatch_compatible(&self) -> bool {
        matches!(
            self.parse_dispatch,
            ChoiceParseDispatch::Sequential { .. }
                | ChoiceParseDispatch::Direct {
                    is_jit_single_byte_lookahead: true,
                    ..
                }
        )
    }
}

/// Collects all visible element QNames that can initiate `term_id` in the infoset during unparsing.
///
/// Mirrors the exact recursion and hidden-group rules of unparser choice matching so
/// hidden terms are skipped across ordered sequences, non-hidden IVC elements stop scanning,
/// and cycles terminate safely.
/// Mirrors the exact recursion and hidden-group rules of unparser choice matching so
/// hidden terms are skipped across ordered sequences, non-hidden IVC elements stop scanning,
/// and cycles terminate safely.
fn collect_branch_first_qnames(
    terms: &[CompiledTerm],
    term_id: NodeId,
    can_be_empty: &[bool],
    skippable: &[bool],
    visited: &mut Vec<NodeId>,
    out: &mut BTreeSet<(Option<String>, String)>,
) {
    if visited.contains(&term_id) {
        return;
    }
    let Some(term) = find_term(terms, term_id) else {
        return;
    };
    if term.properties.is_hidden {
        return;
    }
    visited.push(term_id);
    match &term.kind {
        TermKind::Element(el) => {
            out.insert((
                el.name.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                el.name.local_name.clone(),
            ));
        }
        TermKind::Sequence(seq) => {
            if term.properties.sequence_kind == SequenceKind::Unordered {
                for &m_id in &seq.members {
                    collect_branch_first_qnames(terms, m_id, can_be_empty, skippable, visited, out);
                }
            } else {
                for &m_id in &seq.members {
                    collect_branch_first_qnames(terms, m_id, can_be_empty, skippable, visited, out);
                    let m_slot = m_id.0 as usize;
                    let m_skip = skippable.get(m_slot).copied().unwrap_or(false);
                    let m_empty = can_be_empty.get(m_slot).copied().unwrap_or(false);
                    if !m_skip && !m_empty {
                        break;
                    }
                }
            }
        }
        TermKind::Choice(ch) => {
            for &b_id in &ch.branches {
                collect_branch_first_qnames(terms, b_id, can_be_empty, skippable, visited, out);
            }
        }
        TermKind::GroupRef(target_id) => {
            collect_branch_first_qnames(terms, *target_id, can_be_empty, skippable, visited, out);
        }
    }
    let _ = visited.pop();
}

/// Resolves a term by `NodeId` using O(1) index fast-path when IDs match slice indices.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    terms.iter().find(|t| t.id == id)
}

#[cfg(test)]
fn collect_branch_first_qnames_semantic(
    semantic_terms: &[Option<super::lowering::SemanticTerm>],
    term_id: NodeId,
    skippable: &[bool],
    visited: &mut Vec<NodeId>,
    out: &mut BTreeSet<(Option<String>, String)>,
) {
    use super::lowering::SemanticTermKind;

    if visited.contains(&term_id) {
        return;
    }
    let Some(Some(term)) = semantic_terms.get(term_id.0 as usize) else {
        return;
    };
    if term.framing.is_hidden {
        return;
    }
    visited.push(term_id);
    match &term.kind {
        SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
            out.insert((
                term.name.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                term.name.local_name.clone(),
            ));
        }
        SemanticTermKind::Sequence(seq) => {
            if seq.kind == SequenceKind::Unordered {
                for m in &seq.members {
                    collect_branch_first_qnames_semantic(
                        semantic_terms,
                        m.member_id,
                        skippable,
                        visited,
                        out,
                    );
                }
            } else {
                for m in &seq.members {
                    collect_branch_first_qnames_semantic(
                        semantic_terms,
                        m.member_id,
                        skippable,
                        visited,
                        out,
                    );
                    let m_slot = m.member_id.0 as usize;
                    let m_skip = skippable.get(m_slot).copied().unwrap_or(false);
                    let m_empty = semantic_terms
                        .get(m_slot)
                        .and_then(Option::as_ref)
                        .is_some_and(|st| st.analysis.can_be_empty_on_unparse);
                    if !m_skip && !m_empty {
                        break;
                    }
                }
            }
        }
        SemanticTermKind::Choice(ch) => {
            for b in &ch.branches {
                collect_branch_first_qnames_semantic(
                    semantic_terms,
                    b.branch_id,
                    skippable,
                    visited,
                    out,
                );
            }
        }
        SemanticTermKind::GroupRef(gref) => {
            collect_branch_first_qnames_semantic(
                semantic_terms,
                gref.immediate_target,
                skippable,
                visited,
                out,
            );
        }
    }
    let _ = visited.pop();
}

#[cfg(test)]
pub(crate) fn branch_matches_qname_for_test(
    semantic_terms: &[Option<super::lowering::SemanticTerm>],
    branch_id: NodeId,
    target: &QName,
) -> bool {
    use super::lowering::SemanticTermKind;

    let slot_len = semantic_terms.len();
    let mut skippable = alloc::vec![false; slot_len];
    let mut visited = Vec::new();
    for term_opt in semantic_terms {
        let Some(term) = term_opt else {
            continue;
        };
        let mut stack = Vec::new();
        fn is_skip(
            semantic_terms: &[Option<super::lowering::SemanticTerm>],
            id: NodeId,
            stack: &mut Vec<NodeId>,
        ) -> bool {
            if stack.contains(&id) {
                return false;
            }
            let Some(Some(t)) = semantic_terms.get(id.0 as usize) else {
                return false;
            };
            if t.framing.is_hidden {
                return true;
            }
            stack.push(id);
            let res = match &t.kind {
                SemanticTermKind::SimpleElement { .. }
                | SemanticTermKind::ComplexElement { .. } => false,
                SemanticTermKind::Sequence(s) => s
                    .members
                    .iter()
                    .all(|m| is_skip(semantic_terms, m.member_id, stack)),
                SemanticTermKind::Choice(c) => c
                    .branches
                    .iter()
                    .any(|b| is_skip(semantic_terms, b.branch_id, stack)),
                SemanticTermKind::GroupRef(g) => {
                    is_skip(semantic_terms, g.immediate_target, stack)
                }
            };
            let _ = stack.pop();
            res
        }
        if let Some(s) = skippable.get_mut(term.id.0 as usize) {
            *s = is_skip(semantic_terms, term.id, &mut stack);
        }
    }
    let mut qnames = BTreeSet::new();
    collect_branch_first_qnames_semantic(
        semantic_terms,
        branch_id,
        &skippable,
        &mut visited,
        &mut qnames,
    );
    let key = (
        target.namespace.as_ref().map(|ns| String::from(ns.as_str())),
        target.local_name.clone(),
    );
    qnames.contains(&key)
}
