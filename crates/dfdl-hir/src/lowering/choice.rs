//! HIR-to-SIR lowering for `ChoicePlan`.

use crate::ir::{CompiledChoice, CompiledTerm, TermKind};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use dfdl_sir::semantic::choice::{
    parse_canonical_u64_key, ChoiceBranchPlan, ChoiceKeyRange, ChoiceParseDispatch, ChoicePlan,
    ChoiceUnparseMatch, CompiledLookAheadDispatch, UnparseBranchEntry,
};
use dfdl_sir::types::{NodeId, SequenceKind};

/// Lowers a `CompiledChoice` and its term properties into a `ChoicePlan`.
///
/// Performs a single pass over `choice.branches` in schema declaration order to build:
/// 1. Parse-time exact keys (`exact_keys`) and numeric ranges (`key_ranges`) when
///    `dfdl:choiceDispatchKey` is present.
/// 2. Per-branch JIT single-byte tags (`single_byte_tag`) and duplicate-tag detection.
/// 3. The default empty-on-unparse branch (`default_empty_branch`).
/// 4. The sorted `unparse_first_elements` map with UPA ambiguity tracking.
/// 5. An optional `CompiledLookAheadDispatch` when `dispatch_bound_op` is a valid
///    `BoundExprOp::LookAheadU64`.
///
/// # Arguments
///
/// * `terms` - Full slice of compiled IR terms from the schema.
/// * `choice_term` - The `CompiledTerm` owning `choice` (supplies resolved properties).
/// * `choice` - Compiled branch list (`CompiledChoice`) for `choice_term`.
/// * `can_be_empty` - Slice indexed by `NodeId.0 as usize` indicating whether each term
///   can produce zero infoset events on unparse.
/// * `skippable` - Slice indexed by `NodeId.0 as usize` indicating whether each term can
///   be skipped entirely on unparse (e.g., hidden groups or sequences of hidden terms).
/// * `dispatch_bound_op` - Optional pre-bound expression operation for
///   `dfdl:choiceDispatchKey`, if expression lowering succeeded.
///
/// # Returns
///
/// A fully populated `ChoicePlan` ready for parse and unparse execution.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL Character Entities)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expressions)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
pub fn lower_choice_plan(
    terms: &[CompiledTerm],
    choice_term: &CompiledTerm,
    choice: &CompiledChoice,
    can_be_empty: &[bool],
    skippable: &[bool],
    dispatch_bound_op: Option<&dfdl_sir::semantic::BoundExprOp>,
) -> dfdl_types::error::DFDLResult<ChoicePlan> {
    let props = &choice_term.properties;
    // Direct dispatch is active whenever either a lowered AST or raw property string exists.
    let has_dispatch_key =
        props.choice_dispatch_key_ast.is_some() || props.choice_dispatch_key.is_some();

    // Detect trivial constant expressions like `{'foo'}`, `{"foo"}`, or `{42}` / `{-1}` so
    // the unparser can emit a Schema Definition Warning (constant choiceDispatchKey).
    let is_constant_dispatch_key = props.choice_dispatch_key.as_deref().is_some_and(|cdk| {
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

    // Accumulators for parse dispatch, JIT single-byte tags, and unparse QName routing.
    let mut exact_keys: BTreeMap<String, NodeId> = BTreeMap::new();
    let mut key_ranges: Vec<ChoiceKeyRange> = Vec::new();
    let mut branch_plans: Vec<ChoiceBranchPlan> = Vec::with_capacity(choice.branches.len());
    let mut seen_tags: Vec<u8> = Vec::new();
    let mut has_duplicate_single_byte_tags = false;

    let mut unparse_map: BTreeMap<(Option<String>, String), ChoiceUnparseMatch> = BTreeMap::new();
    let mut default_empty_branch: Option<NodeId> = None;

    // Visit branches strictly in schema declaration order so first-match precedence holds.
    for &branch_id in &choice.branches {
        let b_term_opt = find_term(terms, branch_id);
        let b_can_empty = can_be_empty
            .get(branch_id.0 as usize)
            .copied()
            .unwrap_or(false);
        // Record the earliest branch capable of emitting zero infoset events on unparse.
        if default_empty_branch.is_none() && b_can_empty {
            default_empty_branch = Some(branch_id);
        }

        let mut single_byte_tag = None;
        let mut has_key_ranges = false;
        if let Some(b_term) = b_term_opt {
            if has_dispatch_key {
                // Decode each whitespace-separated `choiceBranchKey` token (expanding DFDL
                // entities such as `%SP;`) and keep only the first branch per distinct key.
                if let Some(ref bk) = b_term.properties.choice_branch_key {
                    for k in bk.split_whitespace() {
                        let decoded = dfdl_core::properties::decode_dfdl_character_entities(k);
                        exact_keys.entry(decoded).or_insert(branch_id);
                    }
                }
                // Parse `choiceBranchKeyRanges` as consecutive `(min, max)` `i128` pairs,
                // ignoring trailing odd tokens or non-numeric entries.
                if let Some(ref br) = b_term.properties.choice_branch_key_ranges {
                    let tokens: Vec<&str> = br.split_whitespace().collect();
                    for chunk in tokens.chunks(2) {
                        if let (Some(c0), Some(c1)) = (chunk.first(), chunk.get(1)) {
                            if let (Ok(r_min), Ok(r_max)) = (c0.parse::<i128>(), c1.parse::<i128>())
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
            single_byte_tag = if has_dispatch_key {
                // Under Direct dispatch, only a single numeric `choiceBranchKey` in `0..=255`
                // maps to a single-byte tag; never coerce 1-char ASCII keys like `"T"` -> `84`.
                b_term
                    .properties
                    .choice_branch_key
                    .as_deref()
                    .and_then(|bk| {
                        let mut it = bk.split_whitespace();
                        match (it.next(), it.next()) {
                            (Some(tok), None) => {
                                parse_canonical_u64_key(tok).and_then(|v| u8::try_from(v).ok())
                            }
                            _ => None,
                        }
                    })
            } else if let Some(init) = b_term.properties.initiator_str() {
                // Under Sequential dispatch (`!has_dispatch_key`), GFD.240 §15.1.2 ignores
                // `choiceBranchKey`; encode `init` using the branch's static `dfdl:encoding`
                // and accept only single-byte encoded tags (`AUD-H04`).
                let align_bits = match b_term.properties.alignment_units {
                    crate::ir::AlignmentUnits::Bits => b_term.properties.alignment,
                    crate::ir::AlignmentUnits::Bytes => {
                        b_term.properties.alignment.saturating_mul(8)
                    }
                };
                let enc_opt = match b_term.properties.encoding_prop {
                    crate::ir::DfdlProp::Constant(enc) => Some(enc),
                    crate::ir::DfdlProp::Expression(_) => None,
                };
                let init_ok = !b_term.properties.ignore_case
                    && b_term.properties.leading_skip == 0
                    && align_bits <= 8;
                if init_ok {
                    if let Some(enc) = enc_opt {
                        let encoded = dfdl_core::encoding::try_encode_text_string(init, enc)?;
                        if encoded.len() == 1 {
                            encoded.first().copied()
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
        }

        // Track duplicate single-byte tags so JIT backends know whether byte-tag lookup is 1:1.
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
        // Merge this branch's leading QNames into `unparse_map`, promoting duplicates to
        // `Ambiguous` while preserving the earliest `first_branch`.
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

    // Build parse dispatch plan: Direct (with optional LookAhead compilation) vs Sequential.
    let parse_dispatch = if has_dispatch_key {
        let constant_dispatch_key_raw = if is_constant_dispatch_key {
            props
                .choice_dispatch_key
                .as_deref()
                .map(alloc::boxed::Box::from)
        } else {
            None
        };
        // Compile constant `dfdlx:lookAhead(offset, bits)` when width is within `1..=64`.
        let lookahead = match dispatch_bound_op {
            Some(dfdl_sir::semantic::BoundExprOp::LookAheadU64 {
                offset,
                bits,
                cast_to_string,
            }) if (1..=64).contains(bits) => {
                let bit_count = *bits as u8;
                // Guard `1u128 << 64` vs `u64::MAX` when computing the representable bit-width cap.
                let max_val: u128 = if bit_count == 64 {
                    u128::from(u64::MAX)
                } else {
                    (1u128 << bit_count).saturating_sub(1)
                };
                if bit_count <= 8 {
                    // Populate a 256-entry O(1) LUT: exact keys take priority, then ranges
                    // fill unassigned slots via `get_or_insert` in declaration order.
                    let mut lut = alloc::boxed::Box::new([None; 256]);
                    for (k, &bid) in &exact_keys {
                        if let Some(v) = parse_canonical_u64_key(k) {
                            if v <= 255 && u128::from(v) <= max_val {
                                if let Some(slot) = lut.get_mut(v as usize) {
                                    *slot = Some(bid);
                                }
                            }
                        }
                    }
                    for kr in &key_ranges {
                        let lo = kr.min.max(0);
                        let hi = kr.max.min(max_val as i128).min(255);
                        if lo <= hi {
                            for v in lo..=hi {
                                if let Some(slot) = lut.get_mut(v as usize) {
                                    slot.get_or_insert(kr.branch_id);
                                }
                            }
                        }
                    }
                    Some(alloc::boxed::Box::new(CompiledLookAheadDispatch {
                        offset_bits: *offset,
                        bit_count,
                        bit_order: props.bit_order,
                        byte_order: props.byte_order,
                        cast_to_string: *cast_to_string,
                        byte_lut: Some(lut),
                        int_keys: Vec::new(),
                    }))
                } else {
                    // Wide lookahead (`bit_count > 8`): collect canonical keys within
                    // `[0, max_val]` and sort by key for binary search.
                    let mut int_keys: Vec<(u64, NodeId)> = Vec::new();
                    for (k, &bid) in &exact_keys {
                        if let Some(v) = parse_canonical_u64_key(k) {
                            if u128::from(v) <= max_val {
                                int_keys.push((v, bid));
                            }
                        }
                    }
                    int_keys.sort_by_key(|&(k, _)| k);
                    Some(alloc::boxed::Box::new(CompiledLookAheadDispatch {
                        offset_bits: *offset,
                        bit_count,
                        bit_order: props.bit_order,
                        byte_order: props.byte_order,
                        cast_to_string: *cast_to_string,
                        byte_lut: None,
                        int_keys,
                    }))
                }
            }
            _ => None,
        };
        // Lot S1: pre-resolve static branch when `choiceDispatchKey` constant-folded to a matching key.
        let static_branch = match dispatch_bound_op {
            Some(dfdl_sir::semantic::BoundExprOp::Literal(val)) => {
                let key = alloc::format!("{}", val);
                exact_keys.get(&key).copied().or_else(|| {
                    let key_num = key.parse::<i128>().ok()?;
                    key_ranges
                        .iter()
                        .find(|r| key_num >= r.min && key_num <= r.max)
                        .map(|r| r.branch_id)
                })
            }
            _ => None,
        };
        ChoiceParseDispatch::Direct {
            exact_keys,
            key_ranges,
            is_constant_dispatch_key,
            constant_dispatch_key_raw,
            lookahead,
            static_branch,
        }
    } else {
        ChoiceParseDispatch::Sequential {
            initiated_content: props.initiated_content,
        }
    };

    // Drain the `BTreeMap` in sorted `(namespace, local_name)` order into a compact `Vec`.
    let unparse_first_elements = unparse_map
        .into_iter()
        .map(|((namespace, local_name), target)| UnparseBranchEntry {
            namespace,
            local_name,
            target,
        })
        .collect();

    // P2: Precompute distinct instantiable (`maxOccurs != 0`) descendant element local names
    // in first-seen DFS schema order for `maxOccurs="0"` validation diagnostics.
    let mut branch_elem_local_names: Vec<alloc::boxed::Box<str>> = Vec::new();
    let mut visited_branch_names: Vec<NodeId> = Vec::new();
    for &branch_id in &choice.branches {
        collect_choice_elem_local_names_static(
            terms,
            branch_id,
            &mut visited_branch_names,
            &mut branch_elem_local_names,
        );
    }

    Ok(ChoicePlan {
        parse_dispatch,
        branches: branch_plans,
        has_duplicate_single_byte_tags,
        unparse_first_elements,
        default_empty_branch,
        choice_length_kind: props.choice_length_kind,
        choice_length: props.choice_length,
        initiated_content: props.initiated_content,
        branch_elem_local_names: branch_elem_local_names.into_boxed_slice(),
    })
}

/// Collects distinct instantiable (`maxOccurs != 0`) descendant element local names in
/// first-seen DFS schema order (`P2`).
fn collect_choice_elem_local_names_static(
    terms: &[CompiledTerm],
    node_id: NodeId,
    visited: &mut Vec<NodeId>,
    out: &mut Vec<alloc::boxed::Box<str>>,
) {
    if visited.contains(&node_id) {
        return;
    }
    visited.push(node_id);
    let Some(term) = find_term(terms, node_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(el) => {
            if el.max_occurs != Some(0)
                && !out
                    .iter()
                    .any(|n| n.as_ref() == term.name.local_name.as_str())
            {
                out.push(alloc::boxed::Box::from(term.name.local_name.as_str()));
            }
        }
        TermKind::Sequence(seq) => {
            for &m in &seq.members {
                collect_choice_elem_local_names_static(terms, m, visited, out);
            }
        }
        TermKind::Choice(ch) => {
            for &b in &ch.branches {
                collect_choice_elem_local_names_static(terms, b, visited, out);
            }
        }
        TermKind::GroupRef(target_id) => {
            collect_choice_elem_local_names_static(terms, *target_id, visited, out);
        }
    }
}

/// Collects all visible element `QName`s that can initiate `term_id` in the infoset during unparsing.
///
/// Mirrors the exact recursion and hidden-group rules of unparser choice matching:
/// - Hidden terms (`is_hidden`) produce no infoset events and return immediately.
/// - Non-hidden elements contribute their own `QName` and stop further scanning (including
///   elements computed via `dfdl:inputValueCalc`, which still appear in the unparsed infoset).
/// - Unordered sequences (`SequenceKind::Unordered`) collect leading `QName`s from all members.
/// - Ordered sequences (`SequenceKind::Ordered`) collect from each member in order and stop at
///   the first member that is neither `skippable` nor `can_be_empty`.
/// - Nested choices and group references recurse across all branches / targets.
/// - Cycles are broken safely via the `visited` path stack.
///
/// # Arguments
///
/// * `terms` - Full slice of compiled IR terms.
/// * `term_id` - `NodeId` of the term currently being inspected.
/// * `can_be_empty` - Slice indexed by `NodeId.0 as usize` indicating empty-on-unparse capability.
/// * `skippable` - Slice indexed by `NodeId.0 as usize` indicating completely skippable terms.
/// * `visited` - Active recursion stack of `NodeId`s used to prevent infinite loops on cycles.
/// * `out` - Accumulator `BTreeSet` receiving `(namespace, local_name)` tuples.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Unique Particle Attribution)
fn collect_branch_first_qnames(
    terms: &[CompiledTerm],
    term_id: NodeId,
    can_be_empty: &[bool],
    skippable: &[bool],
    visited: &mut Vec<NodeId>,
    out: &mut BTreeSet<(Option<String>, String)>,
) {
    // Cycle guard: abort if `term_id` is already on the active recursion stack.
    if visited.contains(&term_id) {
        return;
    }
    let Some(term) = find_term(terms, term_id) else {
        return;
    };
    // Hidden terms emit no infoset events and cannot satisfy an unparse QName match.
    if term.properties.is_hidden {
        return;
    }
    visited.push(term_id);
    match &term.kind {
        // Leaf element: record its visible QName as a valid first element of the branch.
        TermKind::Element(el) => {
            out.insert((
                el.name
                    .namespace
                    .as_ref()
                    .map(|ns| String::from(ns.as_str())),
                el.name.local_name.clone(),
            ));
        }
        TermKind::Sequence(seq) => {
            if term.properties.sequence_kind == SequenceKind::Unordered {
                // Unordered sequence: any member may appear first in the infoset.
                for &m_id in &seq.members {
                    collect_branch_first_qnames(terms, m_id, can_be_empty, skippable, visited, out);
                }
            } else {
                // Ordered sequence: advance past a member only if it can be skipped or empty.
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
        // Nested choice: any branch of the inner choice can initiate this term.
        TermKind::Choice(ch) => {
            for &b_id in &ch.branches {
                collect_branch_first_qnames(terms, b_id, can_be_empty, skippable, visited, out);
            }
        }
        // Group reference: follow through to the referenced model group definition.
        TermKind::GroupRef(target_id) => {
            collect_branch_first_qnames(terms, *target_id, can_be_empty, skippable, visited, out);
        }
    }
    // Pop from active path so diamond-shaped DAGs can revisit `term_id` via sibling paths.
    let _ = visited.pop();
}

/// Resolves a term by `NodeId` using an O(1) index fast-path when IDs match slice indices.
///
/// Falls back to a linear scan if `terms` is sparse, reordered, or `id.0` does not match the
/// stored `CompiledTerm::id` at that index.
///
/// # Arguments
///
/// * `terms` - Slice of compiled IR terms to search.
/// * `id` - Target `NodeId` to locate.
///
/// # Returns
///
/// `Some(&CompiledTerm)` if a matching term exists in `terms`, or `None` otherwise.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    // O(1) fast path: dense IR arrays store `NodeId(i)` at index `i`.
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    // Linear fallback for sparse or non-contiguous term slices.
    terms.iter().find(|t| t.id == id)
}
