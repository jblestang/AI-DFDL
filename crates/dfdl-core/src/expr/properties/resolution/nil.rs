//! DFDL §13.15–§13.16: Properties for Nillable Elements (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`).
//!
//! Normative reference: [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179), [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180).

use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{DfdlProp, NilKind, NilValueDelimiterPolicy};

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Intermediate resolved properties for §13.15–§13.16 Nillable Elements.
pub(super) struct NilProps {
    pub nil_kind: NilKind,
    pub nil_value_prop: Option<DfdlProp<String>>,
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,
    pub use_nil_for_default: bool,
}

/// Validates `nilValue` when `nilKind='logicalValue'` (§13.15 Table 49).
pub(crate) fn validate_logical_value_nil_value(nil_val: &str) -> DFDLResult<()> {
    if nil_val.trim().is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: nilKind='logicalValue' nilValue cannot be empty. When empty string is desired, %ES; must be used.",
        ));
    }
    for token in crate::expr::properties::entity_parser::parse_entity_tokens(nil_val) {
        match token {
            crate::expr::properties::entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                let msg = alloc::format!(
                    "Schema Definition Error: logicalValue nilValue contains disallowed entity '%{};'",
                    raw_body
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            crate::expr::properties::entity_parser::RawEntityToken::Named(ent)
                if matches!(ent, "WSP*" | "WSP+" | "WSP" | "NL")
                    || ent.starts_with("#r")
                    || ent.starts_with("#R") =>
            {
                let msg = alloc::format!(
                    "Schema Definition Error: logicalValue nilValue contains disallowed entity '%{};'",
                    ent
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Validates `nilValue` when `nilKind='literalCharacter'` (§13.15):
/// accepts a whitespace-separated list where each token decodes to 1 character and
/// excludes disallowed variable/newline entities (`%WSP*;`, `%WSP+;`, `%WSP;`, `%NL;`, `%ES;`).
pub(crate) fn validate_literal_character_nil_value(nil_val: &str) -> DFDLResult<()> {
    let mut saw_token = false;
    for tok in nil_val.split_whitespace() {
        saw_token = true;
        for token in crate::expr::properties::entity_parser::parse_entity_tokens(tok) {
            if let crate::expr::properties::entity_parser::RawEntityToken::Named(ent) = token {
                if matches!(ent, "WSP*" | "WSP+" | "WSP" | "NL" | "ES") {
                    let msg = alloc::format!(
                        "Schema Definition Error: literalCharacter nilValue contains disallowed entity '%{};'",
                        ent
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }
        let decoded = super::super::entities::decode_dfdl_character_entities(tok);
        if decoded.chars().count() != 1 {
            let msg = alloc::format!(
                "Schema Definition Error: literalCharacter nilValue '{}' must have length of exactly 1 character",
                tok
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    if !saw_token {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: nilKind='literalCharacter' nilValue must have length of exactly 1 character.",
        ));
    }
    Ok(())
}

/// Resolves §13.15–§13.16 nillable properties and validates non-empty literal `nilValue`.
pub(super) fn resolve_nil(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<NilProps> {
    let nk_str = store.resolve_property(parent, "nilKind", "literalValue");
    let nil_kind = match nk_str {
        "literalValue" => NilKind::LiteralValue,
        "literalCharacter" => NilKind::LiteralCharacter,
        "logicalValue" => NilKind::LogicalValue,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'nilKind'. Must be 'literalValue', 'literalCharacter', or 'logicalValue'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let nil_value = store
        .get_property_or_inherited(PropertyKey::NilValue, parent)
        .map(String::from);

    let is_nillable = store.get_property("nillable") == Some("true");
    if is_nillable {
        if nil_kind == NilKind::LiteralValue
            && nil_value.as_deref().is_some_and(|s| s.trim().is_empty())
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: nilValue cannot be empty string (DFDL-06-036R). When empty string is desired, %ES; must be used.",
            ));
        }
        if nil_kind == NilKind::LiteralCharacter {
            if let Some(ref nv) = nil_value {
                validate_literal_character_nil_value(nv)?;
            }
        } else if nil_kind == NilKind::LogicalValue {
            if let Some(ref nv) = nil_value {
                validate_logical_value_nil_value(nv)?;
            }
        }
    }

    let nvdp_str = store.resolve_property(parent, "nilValueDelimiterPolicy", "both");
    let nil_value_delimiter_policy = match nvdp_str {
        "both" => NilValueDelimiterPolicy::Both,
        "initiator" => NilValueDelimiterPolicy::Initiator,
        "terminator" => NilValueDelimiterPolicy::Terminator,
        "none" => NilValueDelimiterPolicy::None,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'nilValueDelimiterPolicy'. Must be 'both', 'initiator', 'terminator', or 'none'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let use_nil_for_default = match store.resolve_property(parent, "useNilForDefault", "no") {
        "yes" => true,
        "no" => false,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'useNilForDefault'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    // dfdl:nilValue is a list of DFDL string literals, never a DFDL expression.
    let nil_value_prop = nil_value.map(crate::schema::ir::DfdlProp::constant);

    Ok(NilProps {
        nil_kind,
        nil_value_prop,
        nil_value_delimiter_policy,
        use_nil_for_default,
    })
}
