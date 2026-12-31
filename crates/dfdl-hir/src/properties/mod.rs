//! DFDL Property Resolution, Scoping, and Inheritance Engine.
//!
//! Follows DFDL 1.0 Specification §6.3, §7, and §8.1.
//! Implements local annotation overriding, schema format defaults, and inheritance rules.
//!
//! The pure property vocabulary (`PropertyKey`, `DefinedProperties`, entity codecs, and
//! dynamic property string parsers) lives in `dfdl_core::properties` and is re-exported
//! here for ergonomic access.

pub mod meta;
pub mod resolution;
pub mod scope;
pub mod store;

#[cfg(test)]
mod tests;

pub use dfdl_core::properties::{
    decode_dfdl_character_entities, decode_pad_character, decode_tdml_dfdl_entities,
    encode_dfdl_character_entities, entities, entity_parser, has_dfdl_entities, keys,
    parse_byte_order, parse_raw_byte_entity, parsers, validate_decode_dfdl_entities,
    DefinedProperties, NsEnvId, PropertyBinding, PropertyKey, PropertyKeyName, PropertyNamespace,
};
pub use dfdl_sir::common::{parse_binary_float_rep, validate_binary_calendar_pattern};
pub use meta::PropertyMeta;
pub use scope::PropertyScope;
pub use store::{PropertyMergePolicy, PropertyStore};

/// Computes the set of normative properties defined across `store` and (for non-local-only
/// keys) an optional enclosing `parent` store.
///
/// Mirrors the exact local-vs-inherited lookup contract used by `resolution/*.rs` so that
/// component-local properties on a parent store never mask a missing property on the child.
///
/// # Note on `PropertyKey::is_inheritable()`
///
/// `dfdl_core::properties::PropertyKey::is_inheritable()` marks `Alignment`, `AlignmentUnits`,
/// and `FillByte` as non-inheritable (`inh: false`) per DFDL §6.3 table metadata, whereas this
/// helper intentionally keeps the exact 16-key `local_only` set matched by `resolution/*.rs`
/// so defined-property checks stay strictly aligned with runtime resolution behavior.
#[must_use]
pub fn defined_properties_from_stores(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DefinedProperties {
    let mut set = DefinedProperties::EMPTY;
    for binding in store.bindings() {
        if let PropertyKeyName::Known(k) = binding.key {
            set.insert(k);
        }
    }
    if let Some(p) = parent {
        for binding in p.bindings() {
            if let PropertyKeyName::Known(k) = binding.key {
                let local_only = matches!(
                    k,
                    PropertyKey::LeadingSkip
                        | PropertyKey::TrailingSkip
                        | PropertyKey::Initiator
                        | PropertyKey::Terminator
                        | PropertyKey::Separator
                        | PropertyKey::Length
                        | PropertyKey::LengthPattern
                        | PropertyKey::PrefixLengthType
                        | PropertyKey::OccursCount
                        | PropertyKey::OccursStopValue
                        | PropertyKey::ChoiceLength
                        | PropertyKey::ChoiceDispatchKey
                        | PropertyKey::ChoiceBranchKey
                        | PropertyKey::InputValueCalc
                        | PropertyKey::OutputValueCalc
                        | PropertyKey::HiddenGroupRef
                );
                if !local_only {
                    set.insert(k);
                }
            }
        }
    }
    set
}
