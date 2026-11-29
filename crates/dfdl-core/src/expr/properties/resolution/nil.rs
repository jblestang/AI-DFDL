//! DFDL §13.15–§13.16: Properties for Nillable Elements (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`).

use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{DfdlProp, NilKind, NilValueDelimiterPolicy};

use super::super::store::PropertyStore;

/// Intermediate resolved properties for §13.15–§13.16 Nillable Elements.
pub(super) struct NilProps {
    pub nil_kind: NilKind,
    pub nil_value: Option<String>,
    pub nil_value_prop: Option<DfdlProp<String>>,
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,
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
        _ => NilKind::LiteralValue,
    };

    let nil_value = store
        .get_property("nilValue")
        .or_else(|| parent.and_then(|p| p.get_property("nilValue")))
        .map(String::from);

    let is_nillable = store.get_property("nillable") == Some("true");
    if is_nillable
        && (nil_kind == NilKind::LiteralValue || nil_kind == NilKind::LiteralCharacter)
        && nil_value.as_deref() == Some("")
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: nilValue cannot be empty string (DFDL-06-036R). When empty string is desired, %ES; must be used.",
        ));
    }

    let nvdp_str = store.resolve_property(parent, "nilValueDelimiterPolicy", "both");
    let nil_value_delimiter_policy = match nvdp_str {
        "both" => NilValueDelimiterPolicy::Both,
        "initiator" => NilValueDelimiterPolicy::Initiator,
        "terminator" => NilValueDelimiterPolicy::Terminator,
        "none" => NilValueDelimiterPolicy::None,
        _ => NilValueDelimiterPolicy::Both,
    };

    let nil_value_prop = nil_value
        .as_deref()
        .and_then(|s| if s.is_empty() { None } else { DfdlProp::parse_str(s).ok() });

    Ok(NilProps {
        nil_kind,
        nil_value,
        nil_value_prop,
        nil_value_delimiter_policy,
    })
}
