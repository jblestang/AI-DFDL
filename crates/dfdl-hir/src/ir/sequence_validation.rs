//! Pure-HIR sequence delimiter encoding compatibility and member diagnostic checks.
//!
//! Extracted from `dfdl-schema` because these checks operate strictly on compiled HIR
//! terms, `ResolvedProperties`, and `SchemaBuilder` without touching any XML/XSD AST.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Delimited Length)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use crate::builder::SchemaBuilder;
use crate::ir::{
    CompiledElement, CompiledTerm, CompiledType, LengthKind, NodeId, Representation,
    ResolvedProperties, SeparatorPosition, TermKind,
};

/// Recursively gathers physical delimited text leaf elements not terminated locally.
///
/// Stops descending into `GroupRef`, `Sequence`, or `Choice` containers that define their
/// own terminator (or separator for sequences), since those inner delimiters bound their
/// children locally.
fn collect_unterminated_delimited_leaf_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<(&'a CompiledElement, &'a ResolvedProperties)>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(e) => {
            // Only physical delimited text simple elements rely on enclosing
            // delimiters to find their end of content.
            if matches!(e.type_ir, CompiledType::Simple(_)) {
                let p = &term.properties;
                if p.representation == Representation::Text
                    && p.length_kind == LengthKind::Delimited
                    && p.input_value_calc_prop.is_none()
                    && p.output_value_calc_prop.is_none()
                    && p.terminator_str().is_none_or(|t| t.is_empty())
                {
                    out.push((e, p));
                }
            }
        }
        TermKind::GroupRef(target_id) => {
            // Stop descending if the group reference itself defines a terminator.
            if term
                .properties
                .terminator_str()
                .is_none_or(|t| t.is_empty())
            {
                collect_unterminated_delimited_leaf_elems(builder, *target_id, out);
            }
        }
        TermKind::Sequence(seq) => {
            // Nested sequences with their own terminator or separator bound
            // their children locally rather than relying on outer delimiters.
            let has_own_term = term
                .properties
                .terminator_str()
                .is_some_and(|t| !t.is_empty());
            let has_own_sep = term
                .properties
                .separator_str()
                .is_some_and(|s| !s.is_empty());
            if !has_own_term && !has_own_sep {
                for &mid in &seq.members {
                    collect_unterminated_delimited_leaf_elems(builder, mid, out);
                }
            }
        }
        TermKind::Choice(ch) => {
            // Stop descending if the inner choice provides its own terminator.
            if term
                .properties
                .terminator_str()
                .is_none_or(|t| t.is_empty())
            {
                for &bid in &ch.branches {
                    collect_unterminated_delimited_leaf_elems(builder, bid, out);
                }
            }
        }
    }
}

/// Validates that any enclosing or adjacent delimiter capable of terminating an
/// unterminated delimited text leaf element uses a compatible character encoding.
///
/// Handles two regimes:
/// - **Separated sequence (`has_effective_separator == true`)**: If the sequence's
///   `separator` can terminate a leaf element (when `separatorPosition == Postfix`, a
///   subsequent physical sibling exists, or the element is an array), the leaf encoding
///   must be compatible with the sequence encoding.
/// - **Unseparated or single-physical-member sequence**: Checks the sequence's own
///   non-empty `terminator` and, for direct element members, the next physical sibling's
///   delimiter encoding.
///
/// # Arguments
///
/// * `builder` - `SchemaBuilder` providing compiled IR term lookup.
/// * `members` - Lowered `NodeId` slice of the sequence's members.
/// * `has_effective_separator` - `true` when a non-empty separator applies to more than
///   one physical member.
/// * `resolved_props` - Resolved properties of the enclosing sequence.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a terminating separator, sequence
/// terminator, or next sibling's delimiter has an incompatible encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
pub fn validate_sequence_delimiter_encodings(
    builder: &SchemaBuilder,
    members: &[NodeId],
    has_effective_separator: bool,
    resolved_props: &ResolvedProperties,
) -> DFDLResult<()> {
    // Reuse `leaf_buf` across sequence members to avoid per-member allocations.
    let seq_encoding = resolved_props.encoding;
    let mut leaf_buf = Vec::new();
    for (idx, &child_id) in members.iter().enumerate() {
        leaf_buf.clear();
        collect_unterminated_delimited_leaf_elems(builder, child_id, &mut leaf_buf);
        // Adjacent-sibling encoding comparison only applies when the current
        // sequence member is a direct `<xs:element>` rather than a sub-group.
        let direct_elem = matches!(
            builder.get_term(child_id).map(|t| &t.kind),
            Some(TermKind::Element(_))
        );
        for &(child_elem, child_props) in &leaf_buf {
            let child_encoding = child_props.encoding;
            if has_effective_separator {
                // Determine whether the sequence separator can actually appear
                // immediately after this member.
                let has_next_physical = members
                    .get(idx.saturating_add(1)..)
                    .unwrap_or(&[])
                    .iter()
                    .any(|&mid| {
                        builder
                            .get_term_props(mid)
                            .map(|p| p.input_value_calc_prop.is_none())
                            .unwrap_or(true)
                    });
                let is_array = child_elem.max_occurs != Some(1);
                let separator_terminates_child =
                    resolved_props.separator_position == SeparatorPosition::Postfix
                        || has_next_physical
                        || is_array;
                // A terminating separator cannot be scanned reliably if its
                // character encoding differs from the element it terminates.
                if separator_terminates_child && !child_encoding.is_compatible_with(seq_encoding) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                    ));
                }
            } else {
                // Without an active separator, check the sequence's own
                // terminator against every unterminated delimited leaf.
                if resolved_props
                    .terminator_str()
                    .is_some_and(|t| !t.is_empty())
                    && !child_encoding.is_compatible_with(seq_encoding)
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: encoding of terminator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                    ));
                }
                // Check against the next physical sibling if it starts or ends
                // with a text delimiter that could terminate `child_elem`.
                if direct_elem {
                    if let Some(next_id) = members.get(idx.saturating_add(1)..).and_then(|rest| {
                        rest.iter().copied().find(|&mid| {
                            builder
                                .get_term_props(mid)
                                .map(|p| p.input_value_calc_prop.is_none())
                                .unwrap_or(true)
                        })
                    }) {
                        if let Some(next_props) = builder.get_term_props(next_id) {
                            let next_is_delimited_text = next_props.representation
                                == Representation::Text
                                && (next_props.length_kind == LengthKind::Delimited
                                    || next_props.terminator_str().is_some_and(|t| !t.is_empty())
                                    || next_props.initiator_str().is_some_and(|i| !i.is_empty()));
                            let next_enc = next_props.encoding;
                            if next_is_delimited_text
                                && !child_encoding.is_compatible_with(next_enc)
                            {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Formats a compiled IR term's `QName` for diagnostic messages.
///
/// Prefers `prefix:local`, then delegates to `ResolvedProperties::format_element_qname`
/// for non-empty prefix lookup, falling back to Clark notation `{uri}local` when a
/// namespace is present without a bound prefix (or bare `local` when unnamespaced).
fn format_term_qname(term: &CompiledTerm) -> String {
    if term.name.prefix.is_some() {
        return term.properties.format_element_qname(&term.name);
    }
    if let Some(ref ns) = term.name.namespace {
        let formatted = term.properties.format_element_qname(&term.name);
        if formatted != term.name.local_name {
            return formatted;
        }
        return alloc::format!("{{{}}}{}", ns.as_str(), term.name.local_name);
    }
    term.name.local_name.clone()
}

/// Collects all visible (non-hidden) element terms reachable under `term_id`
/// for sequence-level duplicate-name diagnostics.
fn collect_seq_member_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<&'a CompiledTerm>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    // Hidden terms do not appear in the DFDL infoset.
    if term.properties.is_hidden {
        return;
    }
    match &term.kind {
        TermKind::Element(_) => out.push(term),
        TermKind::GroupRef(target_id) => collect_seq_member_elems(builder, *target_id, out),
        TermKind::Sequence(s) => {
            for &m in &s.members {
                collect_seq_member_elems(builder, m, out);
            }
        }
        TermKind::Choice(c) => {
            // Collect per-choice elements and deduplicate by `(local, ns)`
            // since mutually exclusive choice branches may reuse a name.
            let mut choice_elems: Vec<&'a CompiledTerm> = Vec::new();
            for &b in &c.branches {
                collect_seq_member_elems(builder, b, &mut choice_elems);
            }
            let mut seen_in_choice: Vec<(&str, Option<&str>)> = Vec::new();
            for ce in choice_elems {
                let key = (ce.name.local_name.as_str(), ce.name.namespace.as_deref());
                if !seen_in_choice.contains(&key) {
                    seen_in_choice.push(key);
                    out.push(ce);
                }
            }
        }
    }
}

/// Emits non-fatal `Schema Definition Warning` diagnostics for lowered sequence members.
///
/// Checks duplicate element names (both cross-namespace collisions and same-namespace
/// duplicates) and adjacent bit-alignment mismatches after optional or variable-occurrence
/// elements.
///
/// # Arguments
///
/// * `builder` - Target `SchemaBuilder` used to look up terms and record warnings.
/// * `members` - Lowered `NodeId` slice of the sequence's direct children.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
pub fn collect_sequence_member_warnings(builder: &mut SchemaBuilder, members: &[NodeId]) {
    let mut seq_warnings: Vec<String> = Vec::new();
    let mut visible_elems: Vec<&CompiledTerm> = Vec::new();
    for &mid in members {
        collect_seq_member_elems(builder, mid, &mut visible_elems);
    }
    // Check 1: detect duplicate local names across visible sequence elements.
    let mut reported_names: Vec<&str> = Vec::new();
    for (idx, t) in visible_elems.iter().enumerate() {
        let local = t.name.local_name.as_str();
        if reported_names.contains(&local) {
            continue;
        }
        let matches: Vec<&CompiledTerm> = visible_elems
            .iter()
            .skip(idx)
            .copied()
            .filter(|cand| cand.name.local_name == local)
            .collect();
        if matches.len() > 1 {
            reported_names.push(local);
            let mut distinct_ns: Vec<Option<&str>> = Vec::new();
            for m in &matches {
                let ns = m.name.namespace.as_deref();
                if !distinct_ns.contains(&ns) {
                    distinct_ns.push(ns);
                }
            }
            if distinct_ns.len() > 1 {
                let ns_str = distinct_ns
                    .iter()
                    .map(|ns| ns.unwrap_or("{}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let qnames_str = matches
                    .iter()
                    .map(|m| {
                        if m.name.namespace.is_none() {
                            alloc::format!("{{}}{}", m.name.local_name)
                        } else {
                            format_term_qname(m)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: Two or more members of the sequence have the same name '{}' in different namespaces ({}) which may fail with infoset representations that do not support namespaces: {}",
                    local, ns_str, qnames_str
                ));
            } else {
                let qnames_str = matches
                    .iter()
                    .map(|m| format_term_qname(m))
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: Two or more members of the sequence have the same name: {}",
                    qnames_str
                ));
            }
        }
    }

    // Check 2: detect bit-alignment mismatches after optional/variable-length
    // elements, normalizing bytes -> bits (`alignment * 8`).
    let align_bits = |t: &CompiledTerm| -> u64 {
        match t.properties.alignment_units {
            dfdl_sir::types::AlignmentUnits::Bits => t.properties.alignment as u64,
            dfdl_sir::types::AlignmentUnits::Bytes => {
                (t.properties.alignment as u64).saturating_mul(8)
            }
        }
    };
    let is_opt_or_var = |el: &CompiledElement| -> bool {
        el.min_occurs == 0 || el.max_occurs != Some(el.min_occurs)
    };
    for pair in members.windows(2) {
        let Some(prev_raw) = pair.first().and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        let Some(next_raw) = pair.get(1).and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        if prev_raw.properties.is_hidden || next_raw.properties.is_hidden {
            continue;
        }
        let prev_opt_term = match &prev_raw.kind {
            TermKind::Element(el) if is_opt_or_var(el) => Some(prev_raw),
            TermKind::Element(el) => {
                if let CompiledType::Complex(cid) = el.type_ir {
                    builder.get_term(cid).and_then(|ct| {
                        if let TermKind::Sequence(ref inner_seq) = ct.kind {
                            inner_seq
                                .members
                                .last()
                                .and_then(|&lid| builder.get_term(lid))
                                .filter(|lt| {
                                    matches!(&lt.kind, TermKind::Element(le) if is_opt_or_var(le))
                                })
                        } else {
                            None
                        }
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(prev_el_term) = prev_opt_term {
            if matches!(next_raw.kind, TermKind::Element(_))
                && (prev_el_term.properties.alignment_units == dfdl_sir::types::AlignmentUnits::Bits
                    || next_raw.properties.alignment_units == dfdl_sir::types::AlignmentUnits::Bits)
                && align_bits(prev_el_term) != align_bits(next_raw)
            {
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: {} is an optional element or a variable-occurrence array and its alignment ({}) is not the same as {}'s alignment ({})",
                    format_term_qname(prev_el_term),
                    prev_el_term.properties.alignment,
                    format_term_qname(next_raw),
                    next_raw.properties.alignment
                ));
            }
        }
    }
    for w in seq_warnings {
        builder.add_warning(w);
    }
}
