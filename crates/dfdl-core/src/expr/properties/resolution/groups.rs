//! DFDL §14 Sequence Groups, §15 Choice Groups, and §16 Arrays and Optional Elements.
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193), [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).

use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    DfdlProp, LengthKind, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy,
    SequenceKind,
};

use super::super::store::PropertyStore;

/// Intermediate resolved properties for §14 Sequence Groups, §15 Choice Groups, and §16 Occurs.
pub(super) struct GroupProps {
    // §14 Sequence Groups
    pub sequence_kind: SequenceKind,
    pub separator_prop: Option<DfdlProp<String>>,
    pub separator_position: SeparatorPosition,
    pub separator_suppression_policy: SeparatorSuppressionPolicy,
    pub initiated_content: bool,
    pub hidden_group_ref: Option<String>,
    pub is_hidden: bool,
    // §15 Choice Groups
    pub choice_length_kind: LengthKind,
    pub choice_length: Option<usize>,
    pub choice_dispatch_key: Option<String>,
    pub choice_branch_key: Option<String>,
    pub choice_branch_key_ranges: Option<String>,
    // §16 Arrays and Optional Elements
    pub occurs_count_kind: OccursCountKind,
    pub occurs_count_prop: Option<DfdlProp<usize>>,
    pub occurs_stop_value: Option<String>,
    pub raw_occurs_count_expr_unparsed: Option<String>,
}

/// Resolves §14 sequence, §15 choice, and §16 array occurrence properties (excluding `choiceDispatchKey` AST compilation).
pub(super) fn resolve_groups(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<GroupProps> {
    let floating = store.resolve_property(parent, "floating", "no");
    match floating {
        "no" => {}
        "yes" => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: floating='yes' is not supported",
            ));
        }
        other => {
            let msg = alloc::format!("Schema Definition Error: Invalid floating property: {}", other);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

    let separator_raw = store.get_property("separator");
    let separator_prop = super::parse_optional_prop_str(separator_raw)?;

    let sep_pos_str = store.resolve_property(parent, "separatorPosition", "infix");
    let separator_position = match sep_pos_str {
        "infix" => SeparatorPosition::Infix,
        "prefix" => SeparatorPosition::Prefix,
        "postfix" => SeparatorPosition::Postfix,
        _ => {
            let msg = alloc::format!("Invalid separatorPosition property: {}", sep_pos_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let sep_supp_str = store.resolve_property(parent, "separatorSuppressionPolicy", "never");
    let separator_suppression_policy = match sep_supp_str {
        "never" => SeparatorSuppressionPolicy::Never,
        "trailingEmpty" => SeparatorSuppressionPolicy::TrailingEmpty,
        "trailingEmptyStrict" => SeparatorSuppressionPolicy::TrailingEmptyStrict,
        "anyEmpty" => SeparatorSuppressionPolicy::AnyEmpty,
        _ => {
            let msg = alloc::format!(
                "Invalid separatorSuppressionPolicy property: {}",
                sep_supp_str
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let seq_kind_str = store.resolve_property(parent, "sequenceKind", "ordered");
    let sequence_kind = match seq_kind_str {
        "ordered" => SequenceKind::Ordered,
        "unordered" => SequenceKind::Unordered,
        _ => {
            let msg = alloc::format!("Invalid sequenceKind property: {}", seq_kind_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let initiated_content_str = store.resolve_property(parent, "initiatedContent", "no");
    let initiated_content = match initiated_content_str {
        "yes" => true,
        "no" => false,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid initiatedContent property: {}",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let hidden_group_ref = store.get_property("hiddenGroupRef").map(String::from);

    let parent_hidden = parent.is_some_and(|p| {
        p.get_property("hiddenGroupRef").is_some()
            || p.get_property("hidden") == Some("true")
            || p.get_property("is_hidden_group") == Some("true")
            || p.get_property("is_hidden") == Some("true")
    });
    let is_hidden = hidden_group_ref.is_some()
        || parent_hidden
        || store.get_property("hidden") == Some("true")
        || store.get_property("is_hidden_group") == Some("true")
        || store.get_property("is_hidden") == Some("true");

    let ock_str = store.resolve_property(parent, "occursCountKind", "implicit");
    let occurs_count_kind = match ock_str {
        "fixed" => OccursCountKind::Fixed,
        "implicit" => OccursCountKind::Implicit,
        "parsed" => OccursCountKind::Parsed,
        "expression" => OccursCountKind::Expression,
        "stopValue" => OccursCountKind::StopValue,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid occursCountKind '{}'",
                    other
                ),
            ));
        }
    };

    let occurs_count_expr = store.get_property("occursCount").map(String::from);
    let occurs_count_prop = if let Some(ref oce) = occurs_count_expr {
        Some(DfdlProp::parse_with(oce, |raw| {
            raw.trim().parse::<usize>().map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!("Invalid occursCount constant '{}': {}", raw, e),
                )
            })
        })?)
    } else {
        None
    };

    let cl_kind_str = store.resolve_property(parent, "choiceLengthKind", "implicit");
    let choice_length_kind = match cl_kind_str {
        "explicit" => LengthKind::Explicit,
        "implicit" => LengthKind::Implicit,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'choiceLengthKind'. Must be 'implicit' or 'explicit'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };
    let choice_length = match store.get_property("choiceLength") {
        Some(raw) => match raw.trim().parse::<usize>() {
            Ok(v) => Some(v),
            Err(_) => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'choiceLength'. Must be a non-negative integer.",
                    raw
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        },
        None => None,
    };

    let choice_dispatch_key = store
        .get_property("choiceDispatchKey")
        .filter(|s| !s.is_empty())
        .map(String::from);
    let choice_branch_key = store.get_property("choiceBranchKey").map(String::from);
    let choice_branch_key_ranges = store.get_property("choiceBranchKeyRanges").map(String::from);

    let raw_occurs_count_expr_unparsed = if occurs_count_prop.is_none() {
        occurs_count_expr
    } else {
        None
    };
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
