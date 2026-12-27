//! DFDL §14 Sequence Groups, §15 Choice Groups, and §16 Arrays and Optional Elements.
//!
//! Resolves structural group and occurrence properties from a `PropertyStore`
//! into `GroupProps`, which `PropertyStore::to_resolved_properties_with_limits` subsequently
//! folds into `ResolvedProperties` and `ColdExtProperties`.
//!
//! # Architecture Role & Invariants
//!
//! - Property inheritance follows DFDL scoping rules: properties that may be inherited from
//!   an enclosing scope or format definition (`floating`, `separatorPosition`,
//!   `separatorSuppressionPolicy`, `sequenceKind`, `initiatedContent`, `occursCountKind`,
//!   `choiceLengthKind`) use `PropertyStore::resolve_property` with `parent` and spec defaults.
//! - Construct-local properties (`separator`, `hiddenGroupRef`, `occursCount`, `choiceLength`,
//!   `choiceDispatchKey`, `choiceBranchKey`, `choiceBranchKeyRanges`, `occursStopValue`) use
//!   `PropertyStore::get_property` so they do not accidentally leak from a parent group or element.
//! - `choiceDispatchKey` AST compilation is deferred to `calc::compile_calc_and_statements`
//!   once in-scope XML namespace bindings have been resolved; this module only extracts and
//!   normalizes the raw expression/literal string.
//! - Hiddenness (`is_hidden`) propagates downward from any enclosing parent group so nested
//!   elements inside a hidden group are omitted from the output infoset.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`sequenceKind`)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`separator`, `separatorPosition`, `separatorSuppressionPolicy`)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`initiatedContent`)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Floating Elements)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (`choiceLengthKind`, `choiceLength`)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`choiceDispatchKey`)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`choiceBranchKey`)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`, `occursCount`, `occursStopValue`)

use alloc::string::String;

use crate::ir::{
    DfdlProp, LengthKind, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy,
    SequenceKind,
};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::super::store::PropertyStore;

/// Intermediate resolved properties for DFDL §14 Sequence Groups, §15 Choice Groups, and §16 Arrays.
///
/// Acts as a transient transfer struct produced by `resolve_groups` and unpacked into
/// `ResolvedProperties` and `ColdExtProperties` during schema compilation.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
pub(super) struct GroupProps {
    // §14 Sequence Groups
    /// Ordering semantics for children of a sequence (`ordered` or `unordered`).
    ///
    /// Defaults to `SequenceKind::Ordered` per [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184).
    pub sequence_kind: SequenceKind,
    /// Optional DFDL separator string or expression (`dfdl:separator`) separating sequence items.
    ///
    /// Preserves explicit empty strings as `Some(DfdlProp::Constant(""))` when specified locally.
    pub separator_prop: Option<DfdlProp<String>>,
    /// Placement of the sequence separator relative to each item (`infix`, `prefix`, or `postfix`).
    ///
    /// Defaults to `SeparatorPosition::Infix` per [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185).
    pub separator_position: SeparatorPosition,
    /// Policy governing when missing/empty optional elements suppress their separators.
    ///
    /// Defaults to `SeparatorSuppressionPolicy::Never` per [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185).
    pub separator_suppression_policy: SeparatorSuppressionPolicy,
    /// Whether child branches/elements are discriminated by their `dfdl:initiator` (`yes` -> `true`).
    ///
    /// Defaults to `false` (`"no"`) per [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186).
    pub initiated_content: bool,
    /// Optional QName reference from `dfdl:hiddenGroupRef` pointing to a hidden `<xs:group>`.
    ///
    /// Stored on `ColdExtProperties` for runtime hidden-group resolution per [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).
    pub hidden_group_ref: Option<String>,
    /// Effective hiddenness flag (`true` if this term or any ancestor belongs to a hidden group).
    ///
    /// Hidden terms are parsed and unparsed normally on the bitstream but excluded from the infoset.
    pub is_hidden: bool,
    // §15 Choice Groups
    /// Length calculation mode for a `<xs:choice>` (`implicit` or `explicit`).
    ///
    /// Defaults to `LengthKind::Implicit` per [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194).
    pub choice_length_kind: LengthKind,
    /// Explicit byte length of a choice when `choiceLengthKind="explicit"` (non-negative integer).
    ///
    /// `None` when `dfdl:choiceLength` is omitted on the local property store.
    pub choice_length: Option<usize>,
    /// Raw non-empty `dfdl:choiceDispatchKey` expression or literal used to select a choice branch.
    ///
    /// Passed to `calc::compile_calc_and_statements` for namespace-aware XPath AST compilation.
    pub choice_dispatch_key: Option<String>,
    /// Whitespace-separated list of branch keys (`dfdl:choiceBranchKey`) matching a dispatch key.
    ///
    /// Defined locally on direct children of a dispatched `<xs:choice>` per [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197).
    pub choice_branch_key: Option<String>,
    /// Daffodil extension `dfdlx:choiceBranchKeyRanges` specifying inclusive integer key ranges.
    pub choice_branch_key_ranges: Option<String>,
    // §16 Arrays and Optional Elements
    /// Strategy for determining array element occurrence counts (`implicit`, `fixed`, `parsed`, `expression`, `stopValue`).
    ///
    /// Defaults to `OccursCountKind::Implicit` per [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199).
    pub occurs_count_kind: OccursCountKind,
    /// Pre-parsed `dfdl:occursCount` property holding either a non-negative `usize` constant or a compiled DFDL expression.
    pub occurs_count_prop: Option<DfdlProp<usize>>,
    /// Sentinel value (`dfdl:occursStopValue`) terminating an array when `occursCountKind="stopValue"`.
    pub occurs_stop_value: Option<String>,
    /// Fallback raw `occursCount` string retained if `occurs_count_prop` remained `None` despite a raw expression.
    pub raw_occurs_count_expr_unparsed: Option<String>,
}

/// Resolves DFDL §14 sequence, §15 choice, and §16 array occurrence properties from `store`.
///
/// Inheritable properties fall back to `parent` and then to DFDL 1.0 defaults, while
/// construct-specific properties (`separator`, `hiddenGroupRef`, `occursCount`, `choiceLength`,
/// `choiceDispatchKey`, `choiceBranchKey`, `choiceBranchKeyRanges`, `occursStopValue`) are
/// read locally from `store`. Compilation of `choiceDispatchKey` into an XPath AST is deferred
/// to `calc::compile_calc_and_statements` where namespace bindings are available.
///
/// # Arguments
///
/// - `store`: Local `PropertyStore` for the element, sequence, or choice being compiled.
/// - `parent`: Optional enclosing `PropertyStore` used for inherited property lookup and
///   downward hidden-group propagation.
///
/// # Returns
///
/// A populated `GroupProps` containing validated enums, parsed `DfdlProp` values, and raw
/// branch/dispatch metadata.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - `floating` is `"yes"` (unsupported) or any value other than `"no"`.
/// - `separator` contains an invalid or unterminated DFDL expression.
/// - `separatorPosition`, `separatorSuppressionPolicy`, `sequenceKind`, `initiatedContent`,
///   `occursCountKind`, or `choiceLengthKind` has an unrecognized keyword.
/// - `occursCount` has an invalid non-`usize` constant or malformed DFDL expression.
/// - `choiceLength` cannot be parsed as a non-negative `usize` (units: bytes per DFDL §15.1).
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Occurs Properties)
pub(super) fn resolve_groups(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<GroupProps> {
    // Reject floating elements early: DFDL §14.3 `floating="yes"` is not implemented in this engine.
    let floating = store.resolve_property(parent, "floating", "no");
    match floating {
        "no" => {}
        "yes" => {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: floating='yes' is not supported",
            ));
        }
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid floating property: {}",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    }

    // `separator` is read locally (not inherited) and parsed losslessly so `""` stays distinct from `None`.
    let separator_raw = store.get_property("separator");
    let separator_prop = super::parse_optional_prop_str(separator_raw)?;

    // Resolve separator placement relative to sequence items (Compat-mode fallback `"infix"`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
    let sep_pos_str = store.resolve_property(parent, "separatorPosition", "infix");
    let separator_position = match sep_pos_str {
        "infix" => SeparatorPosition::Infix,
        "prefix" => SeparatorPosition::Prefix,
        "postfix" => SeparatorPosition::Postfix,
        _ => {
            let msg = alloc::format!("Invalid separatorPosition property: {}", sep_pos_str);
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Resolve separator suppression policy (Compat-mode fallback `"never"`; required under `StrictDfdl10`).
    // Also supports mapping deprecated draft property `dfdl:separatorPolicy` when
    // `separatorSuppressionPolicy` is absent; specifying both on the same scope is an SDE.
    let local_supp = store.get_property("separatorSuppressionPolicy");
    let local_legacy = store.get_property("separatorPolicy");
    if local_supp.is_some() && local_legacy.is_some() {
        return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: Cannot specify both 'separatorPolicy' and 'separatorSuppressionPolicy' on the same component.",
        ));
    }
    let separator_suppression_policy = if let Some(raw) =
        local_supp.or_else(|| parent.and_then(|p| p.get_property("separatorSuppressionPolicy")))
    {
        match raw {
            "never" => SeparatorSuppressionPolicy::Never,
            "trailingEmpty" => SeparatorSuppressionPolicy::TrailingEmpty,
            "trailingEmptyStrict" => SeparatorSuppressionPolicy::TrailingEmptyStrict,
            "anyEmpty" => SeparatorSuppressionPolicy::AnyEmpty,
            _ => {
                let msg = alloc::format!("Invalid separatorSuppressionPolicy property: {}", raw);
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }
    } else if let Some(raw_legacy) =
        local_legacy.or_else(|| parent.and_then(|p| p.get_property("separatorPolicy")))
    {
        // Map legacy DFDL draft `separatorPolicy` values to canonical §14.2.2 semantics.
        match raw_legacy {
            "required" => SeparatorSuppressionPolicy::Never,
            "suppressedAtEndLax" => SeparatorSuppressionPolicy::TrailingEmpty,
            "suppressedAtEndStrict" => SeparatorSuppressionPolicy::TrailingEmptyStrict,
            "suppressed" => SeparatorSuppressionPolicy::AnyEmpty,
            _ => {
                let msg = alloc::format!("Invalid separatorPolicy property: {}", raw_legacy);
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }
    } else {
        SeparatorSuppressionPolicy::Never
    };

    // Resolve sequence ordering semantics (Compat-mode fallback `"ordered"`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
    let seq_kind_str = store.resolve_property(parent, "sequenceKind", "ordered");
    let sequence_kind = match seq_kind_str {
        "ordered" => SequenceKind::Ordered,
        "unordered" => SequenceKind::Unordered,
        _ => {
            let msg = alloc::format!("Invalid sequenceKind property: {}", seq_kind_str);
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Resolve `initiatedContent` flag (Compat-mode fallback `"no"` -> `false`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
    let initiated_content_str = store.resolve_property(parent, "initiatedContent", "no");
    let initiated_content = match initiated_content_str {
        "yes" => true,
        "no" => false,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid initiatedContent property: {}",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Capture local `hiddenGroupRef` QName if this sequence references a hidden group definition.
    let hidden_group_ref = store.get_property("hiddenGroupRef").map(String::from);

    // Propagate hiddenness downward from the parent store across all internal hidden-marker keys.
    let parent_hidden = parent.is_some_and(|p| {
        p.get_property("hiddenGroupRef").is_some()
            || p.get_property("hidden") == Some("true")
            || p.get_property("is_hidden_group") == Some("true")
            || p.get_property("is_hidden") == Some("true")
    });
    // A term is hidden if it declares `hiddenGroupRef`, inherits hiddenness, or carries any local hidden flag.
    let is_hidden = hidden_group_ref.is_some()
        || parent_hidden
        || store.get_property("hidden") == Some("true")
        || store.get_property("is_hidden_group") == Some("true")
        || store.get_property("is_hidden") == Some("true");

    // Resolve array/optional occurrence strategy (Compat-mode fallback `"implicit"`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
    let ock_str = store.resolve_property(parent, "occursCountKind", "implicit");
    let occurs_count_kind = match ock_str {
        "fixed" => OccursCountKind::Fixed,
        "implicit" => OccursCountKind::Implicit,
        "parsed" => OccursCountKind::Parsed,
        "expression" => OccursCountKind::Expression,
        "stopValue" => OccursCountKind::StopValue,
        other => {
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: Invalid occursCountKind '{}'",
                    other
                ),
            ));
        }
    };

    // Parse local `occursCount`: DFDL §16.1 requires `{ ... }` expression syntax.
    let occurs_count_expr = store.get_property("occursCount").map(String::from);
    let occurs_count_prop = if let Some(ref oce) = occurs_count_expr {
        Some(DfdlProp::parse_with(oce, |raw| {
            Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
                &alloc::format!(
                    "Schema Definition Error: dfdl:occursCount must be a DFDL expression enclosed in '{{ ... }}', found '{}'",
                    raw
                ),
            ))
        })?)
    } else {
        None
    };

    // Resolve `choiceLengthKind` (`implicit` or `explicit` only per DFDL §15.1).
    let cl_kind_str = store.resolve_property(parent, "choiceLengthKind", "implicit");
    let choice_length_kind = match cl_kind_str {
        "explicit" => LengthKind::Explicit,
        "implicit" => LengthKind::Implicit,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'choiceLengthKind'. Must be 'implicit' or 'explicit'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };
    // Parse local `choiceLength` (in bytes) when present; reject negative or non-integer values.
    let choice_length = match store.get_property("choiceLength") {
        Some(raw) => match raw.trim().parse::<usize>() {
            Ok(v) => Some(v),
            Err(_) => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'choiceLength'. Must be a non-negative integer.",
                    raw
                );
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        },
        None => None,
    };

    // Extract local choice dispatch/branch keys; discard empty `choiceDispatchKey` so AST compilation skips it.
    let choice_dispatch_key = store
        .get_property("choiceDispatchKey")
        .filter(|s| !s.is_empty())
        .map(String::from);
    let choice_branch_key = store.get_property("choiceBranchKey").map(String::from);
    let choice_branch_key_ranges = store
        .get_property("choiceBranchKeyRanges")
        .map(String::from);

    // Retain raw `occursCount` string only if `occurs_count_prop` was not populated (defensive fallback).
    let raw_occurs_count_expr_unparsed = if occurs_count_prop.is_none() {
        occurs_count_expr
    } else {
        None
    };
    // Read local sentinel string used when `occursCountKind="stopValue"`.
    let occurs_stop_value = store.get_property("occursStopValue").map(String::from);

    Ok(GroupProps {
        sequence_kind,
        separator_prop,
        separator_position,
        separator_suppression_policy,
        initiated_content,
        hidden_group_ref,
        is_hidden,
        choice_length_kind,
        choice_length,
        choice_dispatch_key,
        choice_branch_key,
        choice_branch_key_ranges,
        occurs_count_kind,
        occurs_count_prop,
        occurs_stop_value,
        raw_occurs_count_expr_unparsed,
    })
}
