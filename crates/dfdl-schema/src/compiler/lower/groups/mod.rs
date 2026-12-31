//! Lowering of XSD model groups (`<xs:sequence>`, `<xs:choice>`, and `<xs:group>`)
//! into `CompiledSchema` intermediate representation (IR) terms.
//!
//! # Architecture Role
//!
//! This module implements the group-lowering slice of `SchemaCompiler` inside
//! `compiler::lower`. It translates parsed `XsdSequence`, `XsdChoice`, and
//! `XsdTerm::GroupRef` AST nodes into `CompiledSequence`, `CompiledChoice`, and
//! flattened/merged IR nodes registered in `SchemaBuilder`, while enforcing
//! compile-time structural constraints and emitting DFDL diagnostics.
//!
//! # Lowering Pipeline Overview
//!
//! ```text
//! XsdSequence / XsdChoice / XsdTerm::GroupRef
//!   ├─► depth & cycle checks (depth < 128, active_groups, hidden cycles)
//!   ├─► XSD cos-element-consistent & group-specific structural checks
//!   ├─► DFDL property resolution (local -> ref -> doc format -> global)
//!   ├─► recursive member / branch lowering under lexical child scope
//!   ├─► delimiter encoding compatibility & sequence member warnings
//!   └─► SchemaBuilder::add_term_with_props -> NodeId
//! ```
//!
//! # Key Invariants
//!
//! - **Bounded recursion and cycle detection**: All recursive lowering helpers
//!   reject nesting at `depth >= 128` (`DFDLErrorKind::SchemaDefinition`), and
//!   group references track active `(namespace, local_name)` pairs in
//!   `LowerRecursionState::active_groups` (with separate DFS validation for
//!   hidden groups via `check_hidden_group_cycles`).
//! - **Lexical property scoping**: Format properties resolve in order
//!   `local -> ref format -> document default format -> global format`, while
//!   `apply_structural_parent_props` restricts inheritance from `parent_props`
//!   to structural context flags and in-scope namespace prefixes.
//! - **UPA / element consistency**: `validate_cos_element_consistent` enforces
//!   W3C XSD 1.0 `cos-element-consistent` recursively before lowering sequences
//!   and choices.
//! - **Delimiter and occurrence validation**: Ordered positional sequences,
//!   unordered sequences, choice dispatch keys/ranges, layer transforms, and
//!   delimiter-to-content encoding compatibility are validated prior to IR
//!   emission.
//! - **Error vs. warning split**: Hard structural or spec violations abort
//!   lowering with `DFDLErrorKind::SchemaDefinition`, whereas advisory
//!   diagnostics (e.g. ignored properties, duplicate infoset names, bit
//!   alignment mismatches) are pushed onto `SchemaBuilder::add_warning`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping Rules)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Default Values for Format Properties)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators and Suppression Policy)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Model Groups and `cos-element-consistent`)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer Transform Sequences)

use alloc::string::String;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::properties::PropertyStore;
use dfdl_hir::types::NodeId;

use crate::compiler::lower::helpers::check_var_distinctness;
use crate::compiler::lower::LowerRecursionState;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdSchema, XsdTerm};

mod choice;
mod framing;
mod sequence;

pub(in crate::compiler::lower) use self::choice::lower_choice_to_ir_with_state;
pub(in crate::compiler::lower) use self::choice::validate_all_choices_cos_consistent;
pub(in crate::compiler::lower) use self::sequence::lower_sequence_to_ir_with_state;

/// Bundles mutable lowering state for recursive term dispatch, avoiding 7-parameter signatures.
pub(super) struct GroupLowerCtx<'a> {
    pub(super) builder: &'a mut SchemaBuilder,
    pub(super) schema: &'a XsdSchema,
    pub(super) parent_props: &'a PropertyStore,
    pub(super) rec_state: &'a mut LowerRecursionState,
}

/// Read-only lexical scope passed to member-level sequence/framing validators.
#[derive(Clone, Copy)]
pub(super) struct MemberResolveScope<'a> {
    pub(super) schema: &'a XsdSchema,
    pub(super) parent_props: &'a PropertyStore,
    pub(super) resolved_global_format: &'a PropertyStore,
}

/// Copies structural context metadata flags and outer namespace bindings from
/// `parent_props` onto a group's `effective_props` without leaking enclosing
/// document-level or element-level format properties.
///
/// In DFDL lexical scoping, non-inheritable format properties on an enclosing
/// element or group do not cascade automatically onto child model groups unless
/// explicitly carried through default/scoped formats, whereas structural flags
/// (such as hidden-group membership and parse/unparse policy) and XML namespace
/// prefix bindings must remain visible to descendants.
///
/// # Edge Cases
///
/// - Each metadata flag is copied only if `effective_props` does not already
///   define it (`get_property(meta_key).is_none()`), preserving inner group
///   overrides (such as a nested `parseUnparsePolicy`).
/// - If `parent_props` has no namespace bindings, `effective_props` is left
///   untouched to avoid unnecessary `Vec` allocations.
///
/// # Arguments
///
/// * `effective_props` - Mutable `PropertyStore` for the sequence or choice
///   being lowered; only unset structural keys are populated.
/// * `parent_props` - Lexical parent `PropertyStore` supplying inherited
///   structural flags and outer `xmlns` declarations.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
pub(super) fn apply_structural_parent_props(
    effective_props: &mut PropertyStore,
    parent_props: &PropertyStore,
) -> DFDLResult<()> {
    // Propagate structural metadata flags only when the group itself did not
    // explicitly bind them, preserving inner overrides.
    for meta_key in [
        "is_hidden",
        "is_hidden_group",
        "hidden",
        "hiddenGroupRef",
        "parseUnparsePolicy",
    ] {
        if effective_props.get_property(meta_key).is_none() {
            if let Some(val) = parent_props.get_property(meta_key) {
                effective_props.set_property(meta_key, val)?;
            }
        }
    }
    // Prepend parent namespace mappings before child mappings so inner prefix
    // declarations appear later in the slice and win on `rfind` lookups.
    if !parent_props.in_scope_namespaces().is_empty() {
        let mut merged_ns = parent_props.in_scope_namespaces().to_vec();
        merged_ns.extend_from_slice(effective_props.in_scope_namespaces());
        effective_props.set_in_scope_namespaces(merged_ns);
    }
    Ok(())
}

/// Dispatches lowering of an arbitrary `XsdTerm` (`Element`, `Sequence`,
/// `Choice`, or `GroupRef`) into `builder`.
///
/// For `XsdTerm::GroupRef`, this method:
/// 1. Enforces the `depth >= 128` recursion limit and detects circular group
///    references via `rec_state.active_groups`.
/// 2. Validates hidden-group references for cycles and valid hidden content.
/// 3. Unwraps single-choice group definitions (`group_is_choice`) while
///    rejecting `choiceBranchKey`/`choiceBranchKeyRanges` placed on the
///    global group definition's child sequence or choice.
/// 4. Checks variable distinctness and non-overlapping DFDL properties
///    between the group reference and the referenced group definition.
/// 5. Merges format properties (ref overrides definition while preserving
///    definition/caller document formats and namespaces) and lowers the
///    expanded group as a sequence or choice.
///
/// # Group Expansion & Property Merging
///
/// - **Wrapper sequence merging**: For a choice group (`group_is_choice`),
///   properties on the synthetic wrapper sequence (`resolved_seq_props`)
///   extend the inner choice properties before reference overrides apply.
/// - **Origin preservation**: `combine_resolved_stores` saves and restores
///   the group definition's `doc_key` and `target_ns` so its own file's
///   `<dfdl:format>` applies before falling back to the caller's document
///   format.
/// - **Stack discipline**: `rec_state.active_groups` pushes `group_key`
///   before descending and pops immediately after lowering returns.
///
/// # Arguments
///
/// * `builder` - Target `SchemaBuilder` accumulating compiled IR terms.
/// * `schema` - Parsed `XsdSchema` containing global `named_groups` and
///   `defined_formats`.
/// * `term` - The `XsdTerm` AST node to lower.
/// * `parent_props` - Lexical parent `PropertyStore`.
/// * `depth` - Current 0-based lowering recursion depth.
/// * `rec_state` - Mutable recursion state tracking active `(ns, local)`
///   group references on the call stack.
///
/// # Returns
///
/// The `NodeId` of the compiled IR term registered in `builder`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if depth exceeds 127, a group
/// reference is missing or circular, a hidden group fails validation,
/// `choiceBranchKey`/`choiceBranchKeyRanges` appears inside a global group
/// definition, or property overlap / variable conflicts occur between a
/// group reference and its definition.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
pub(super) fn lower_term_to_ir_with_state(
    compiler: &SchemaCompiler<'_>,
    ctx: &mut GroupLowerCtx<'_>,
    term: &XsdTerm,
    depth: usize,
) -> DFDLResult<NodeId> {
    let GroupLowerCtx {
        builder,
        schema,
        parent_props,
        rec_state,
    } = ctx;
    let builder: &mut SchemaBuilder = builder;
    let schema: &XsdSchema = schema;
    let parent_props: &PropertyStore = parent_props;
    let rec_state: &mut LowerRecursionState = rec_state;
    match term {
        // Delegate concrete element, sequence, and choice terms directly.
        XsdTerm::Element(elem) => compiler.lower_element_to_ir_with_state(
            builder,
            schema,
            elem,
            parent_props,
            depth,
            rec_state,
        ),
        XsdTerm::Sequence(seq) => sequence::lower_sequence_to_ir_with_state(
            compiler,
            builder,
            schema,
            seq,
            parent_props,
            depth,
            rec_state,
        ),
        XsdTerm::Choice(choice) => choice::lower_choice_to_ir_with_state(
            compiler,
            builder,
            schema,
            choice,
            parent_props,
            depth,
            rec_state,
        ),
        XsdTerm::GroupRef(qname, group_props) => {
            // Enforce the global 128-level nesting cap on group expansion.
            if depth >= 128 {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::CircularReference,
                    "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
                ));
            }
            // Match global group definitions by both local name and target namespace.
            let group_matches_qname = |n: &dfdl_core::types::QName| -> bool {
                n.local_name == qname.local_name && n.namespace == qname.namespace
            };
            let group_key = (
                qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                qname.local_name.clone(),
            );
            // Reject direct or indirect recursive `<xs:group ref="..."/>`
            // chains before expanding the target group body.
            if rec_state.active_groups.contains(&group_key) {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::CircularReference,
                    &alloc::format!(
                        "Schema Definition Error: Circular group reference detected: '{}'",
                        qname.local_name
                    ),
                ));
            }
            // Hidden groups (`dfdl:hiddenGroupRef`) undergo pre-lowering
            // cycle and element-constraint validation.
            if group_props.get_property("is_hidden_group").is_some() {
                let group_entry = schema
                    .named_groups
                    .iter()
                    .find(|(n, _)| group_matches_qname(n))
                    .ok_or_else(|| {
                        DFDLError::sde(dfdl_core::SdeKind::UnresolvedComponent,
                            &alloc::format!(
                                "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                                qname.local_name
                            ),
                        )
                        .with_schema_context()
                    })?;
                // Seed DFS cycle detection with the hidden group's own key.
                let mut visiting = alloc::vec![(
                    qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                    qname.local_name.clone(),
                )];
                crate::compiler::groups::check_hidden_group_cycles(
                    &group_entry.1.members,
                    schema,
                    &mut visiting,
                )?;
                // Verify hidden-group elements obey DFDL §14.5 restrictions
                // (e.g. default/outputValueCalc requirements).
                crate::compiler::groups::validate_hidden_group_elements(
                    &group_entry.1.members,
                    schema,
                    false,
                    0,
                )?;
            }
            if let Some((_, group_seq)) = schema
                .named_groups
                .iter()
                .find(|(n, _)| group_matches_qname(n))
            {
                // When a global `<xs:group>` wraps a single `<xs:choice>`
                // (flagged by `group_is_choice`) and is not hidden, unwrap
                // the inner choice so it lowers as a choice branch/group.
                let inner_choice_opt = if group_props.get_property("is_hidden_group").is_none()
                    && group_seq.properties.meta().group_is_choice
                {
                    match group_seq.members.first() {
                        Some(XsdTerm::Choice(c)) => Some(c),
                        _ => None,
                    }
                } else {
                    None
                };
                // `choiceBranchKey` / `choiceBranchKeyRanges` belong on the
                // referencing `<xs:group ref="..."/>`, never on the child
                // sequence/choice inside the global `<xs:group>` definition.
                if group_seq
                    .properties
                    .get_property("choiceBranchKey")
                    .is_some()
                    || group_seq
                        .properties
                        .get_property("choiceBranchKeyRanges")
                        .is_some()
                    || inner_choice_opt.is_some_and(|c| {
                        c.properties.get_property("choiceBranchKey").is_some()
                            || c.properties.get_property("choiceBranchKeyRanges").is_some()
                    })
                {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                        "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on the sequence or choice child of a global group definition",
                    ));
                }
                // Resolve named format references (`dfdl:ref`) independently on
                // the group reference, the group's sequence wrapper, and
                // any unwrapped inner choice before checking overlaps.
                let mut resolved_ref_props = group_props.clone();
                crate::compiler::annotations::resolve_ref_formats(
                    &mut resolved_ref_props,
                    &schema.defined_formats,
                )?;
                let mut resolved_seq_props = group_seq.properties.clone();
                crate::compiler::annotations::resolve_ref_formats(
                    &mut resolved_seq_props,
                    &schema.defined_formats,
                )?;
                let resolved_choice_props_opt = if let Some(inner_choice) = inner_choice_opt {
                    let mut cp = inner_choice.properties.clone();
                    crate::compiler::annotations::resolve_ref_formats(
                        &mut cp,
                        &schema.defined_formats,
                    )?;
                    Some(cp)
                } else {
                    None
                };

                // Ensure neither duplicate variable bindings nor duplicate
                // non-metadata DFDL properties exist between ref and def.
                check_var_distinctness(&resolved_ref_props, &resolved_seq_props)?;
                if let Some(ref cp) = resolved_choice_props_opt {
                    check_var_distinctness(&resolved_ref_props, cp)?;
                }
                // Structural/XSD bookkeeping attributes on a group ref are
                // exempt from DFDL property overlap checks.
                let is_meta_or_non_overlap = |k: &str| {
                    matches!(
                        k,
                        "ref"
                            | "name"
                            | "type"
                            | "is_hidden"
                            | "is_hidden_group"
                            | "hidden"
                            | "hiddenGroupRef"
                    )
                };
                for b in resolved_ref_props.bindings() {
                    let k = b.key.as_str();
                    if is_meta_or_non_overlap(k) {
                        continue;
                    }
                    let def_has = resolved_seq_props.get_property(k).is_some()
                        || resolved_choice_props_opt
                            .as_ref()
                            .is_some_and(|cp| cp.get_property(k).is_some());
                    if def_has {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: Property Overlap is not allowed: property '{}' is defined on both group reference '{}' and its referenced group sequence",
                                k, qname.local_name
                            ),
                        ));
                    }
                }

                // Merge group-reference properties over group-definition
                // properties while preserving the definition's `doc_key`
                // and `target_ns` and applying both definition and caller
                // document-level `<dfdl:format>` defaults.
                let combine_resolved_stores = |base: &mut PropertyStore,
                                               ref_props: &PropertyStore|
                 -> DFDLResult<()> {
                    // Preserve the definition's origin metadata so its
                    // document-level `<dfdl:format>` remains selectable.
                    let saved_doc_key = base.meta().doc_key.clone();
                    let saved_tns = base.meta().target_ns.clone();
                    base.remove_property("ref");
                    let mut ref_clean = ref_props.clone();
                    // Strip `ref` and caller origin metadata before
                    // overlaying reference properties onto `base`.
                    ref_clean.remove_property("ref");
                    ref_clean.meta_mut().doc_key = None;
                    ref_clean.meta_mut().target_ns = None;
                    base.try_override_with(&ref_clean)?;
                    base.add_namespaces(ref_props.in_scope_namespaces())?;
                    if let Some(dk) = saved_doc_key {
                        base.meta_mut().doc_key = Some(dk);
                    }
                    if let Some(tns) = saved_tns {
                        base.meta_mut().target_ns = Some(tns);
                    }
                    // Apply definition document defaults first, then
                    // caller document defaults as fallback (`try_extend`).
                    if let Some(def_doc_fmt) = schema.doc_format_for(base, &PropertyStore::new()) {
                        base.try_extend(def_doc_fmt)?;
                    }
                    if let Some(caller_doc_fmt) = schema.doc_format_for(group_props, parent_props) {
                        base.try_extend(caller_doc_fmt)?;
                    }
                    Ok(())
                };

                // Lower unwrapped choice group with active-group cycle guard.
                // Defer error propagation until after `active_groups.pop()`
                // so the stack stays balanced even on failure.
                if let Some(inner_choice) = inner_choice_opt {
                    let mut combined_choice = inner_choice.clone();
                    combined_choice.properties = resolved_choice_props_opt
                        .unwrap_or_else(|| inner_choice.properties.clone());
                    // Inherit any properties placed on the wrapper `<xs:group>`
                    // sequence container before overlaying ref properties.
                    combined_choice.properties.try_extend(&resolved_seq_props)?;
                    combine_resolved_stores(&mut combined_choice.properties, &resolved_ref_props)?;
                    rec_state.active_groups.push(group_key);
                    let res = choice::lower_choice_to_ir_with_state(
                        compiler,
                        builder,
                        schema,
                        &combined_choice,
                        parent_props,
                        depth.saturating_add(1),
                        rec_state,
                    );
                    rec_state.active_groups.pop();
                    return res;
                }
                // Lower sequence group with active-group cycle guard, keeping
                // push/pop paired across error returns.
                let mut combined_seq = group_seq.clone();
                combined_seq.properties = resolved_seq_props;
                combine_resolved_stores(&mut combined_seq.properties, &resolved_ref_props)?;
                rec_state.active_groups.push(group_key);
                let res = sequence::lower_sequence_to_ir_with_state(
                    compiler,
                    builder,
                    schema,
                    &combined_seq,
                    parent_props,
                    depth.saturating_add(1),
                    rec_state,
                );
                rec_state.active_groups.pop();
                res
            } else {
                // Referenced global group name/namespace was not defined.
                let msg = alloc::format!(
                    "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                    qname.local_name
                );
                Err(
                    DFDLError::sde(dfdl_core::SdeKind::UnresolvedComponent, &msg)
                        .with_schema_context(),
                )
            }
        }
    }
}
