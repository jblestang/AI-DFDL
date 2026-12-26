//! DFDL §13.15–§13.16: Properties for Nillable Elements (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`, `useNilForDefault`).
//!
//! # Architecture Role
//!
//! This module resolves and statically validates nillability properties stored on a
//! `PropertyStore` during schema compilation. It is invoked by the parent `resolution`
//! engine (`PropertyStore::to_resolved_properties_with_limits`) and returns an intermediate
//! `NilProps` bundle whose fields populate `ResolvedProperties` and `ColdExtProperties`.
//!
//! # Key Invariants
//!
//! - Validation of `dfdl:nilValue` only runs when the local store declares `nillable="true"`
//!   (the XSD element nillability attribute); non-nillable terms may still inherit default
//!   nillability format properties without triggering `nilValue` syntax errors.
//! - `dfdl:nilValue` is always wrapped in `DfdlProp::constant` because DFDL 1.0 §13.15
//!   specifies a whitespace-separated list of DFDL string literals rather than an expression.
//! - Disallowed entity rules depend on `nilKind`:
//!   - `literalValue`: `nilValue` cannot be empty or whitespace-only (DFDL-06-036R; `%ES;` is required).
//!   - `literalCharacter`: each whitespace-separated token must decode to exactly 1 Unicode
//!     character and cannot use `%WSP*;`, `%WSP+;`, `%WSP;`, `%NL;`, or `%ES;`.
//!   - `logicalValue`: `nilValue` cannot be empty/whitespace-only and cannot use `%#rXX;`
//!     raw-byte entities, `#r`/`#R` named forms, `%WSP*;`, `%WSP+;`, `%WSP;`, or `%NL;`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Properties for Nillable Elements)
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (Properties for Nillable Elements — `useNilForDefault`)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Character Entities)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping and Resolution)

pub use dfdl_core::expr::properties::{
    validate_literal_character_nil_value, validate_logical_value_nil_value,
};

use alloc::string::String;

use crate::ir::{DfdlProp, NilKind, NilValueDelimiterPolicy};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Intermediate resolved properties for DFDL §13.15–§13.16 Nillable Elements.
///
/// Returned by `resolve_nil` and consumed by `PropertyStore::to_resolved_properties_with_limits`
/// to populate the hot fields (`nil_kind`, `nil_value_prop`, `nil_value_delimiter_policy`) of
/// `ResolvedProperties` and the cold `use_nil_for_default` flag in `ColdExtProperties`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`)
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`useNilForDefault`)
pub(super) struct NilProps {
    /// How nil values are represented and matched in the physical data stream (`dfdl:nilKind`).
    pub nil_kind: NilKind,
    /// Whitespace-separated list of DFDL string literals identifying nil representations (`dfdl:nilValue`), if specified.
    pub nil_value_prop: Option<DfdlProp<String>>,
    /// Which framing delimiters (`both`, `initiator`, `terminator`, or `none`) must accompany a nil representation (`dfdl:nilValueDelimiterPolicy`).
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,
    /// Whether an element with a default value and `nillable="true"` produces nil instead of its default when empty (`dfdl:useNilForDefault`).
    pub use_nil_for_default: bool,
}

/// Resolves DFDL §13.15–§13.16 nillable element properties from `store` and optional `parent`.
///
/// Resolves `nilKind` (default `"literalValue"`), `nilValue` (optional, inherited via
/// `PropertyKey::NilValue`), `nilValueDelimiterPolicy` (default `"both"`), and
/// `useNilForDefault` (default `"no"`). When the local store has `nillable="true"`,
/// validates `nilValue` against the rules for the resolved `nilKind`.
///
/// # Arguments
///
/// * `store` - The schema term's local `PropertyStore`.
/// * `parent` - Optional enclosing/default `PropertyStore` used for inheritable property fallback.
///
/// # Returns
///
/// `Ok(NilProps)` containing the resolved enum/boolean properties and constant `nilValue`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `nilKind`, `nilValueDelimiterPolicy`, or
/// `useNilForDefault` has an invalid enumeration value, or if `nillable="true"` and
/// `nilValue` violates the validation rules for the resolved `nilKind`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Properties for Nillable Elements)
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`useNilForDefault`)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Resolution and Scoping)
pub(super) fn resolve_nil(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<NilProps> {
    // Resolve `dfdl:nilKind` along local -> parent -> default `"literalValue"`.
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
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Retrieve optional `dfdl:nilValue` from local store or inherited `parent` (no built-in default).
    let nil_value = store
        .get_property_or_inherited(PropertyKey::NilValue, parent)
        .map(String::from);

    // Only validate `nilValue` when this element explicitly sets XSD `nillable="true"`.
    let is_nillable = store.get_property("nillable") == Some("true");
    if is_nillable {
        // For `literalValue`, reject empty or whitespace-only `nilValue` (DFDL-06-036R: use `%ES;`).
        if nil_kind == NilKind::LiteralValue
            && nil_value.as_deref().is_some_and(|s| s.trim().is_empty())
        {
            return Err(DFDLError::sde_static(dfdl_types::SdeKind::EmptyNonEmptyStringLiteral,
                "Schema Definition Error: nilValue cannot be empty string (DFDL-06-036R). When empty string is desired, %ES; must be used.",
            ));
        }
        // Dispatch kind-specific entity and character-count validation when `nilValue` is present.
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

    // Resolve `dfdl:nilValueDelimiterPolicy` along local -> parent -> default `"both"`.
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
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Resolve `dfdl:useNilForDefault` (`"yes"` -> `true`, default `"no"` -> `false`).
    let use_nil_for_default = match store.resolve_property(parent, "useNilForDefault", "no") {
        "yes" => true,
        "no" => false,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'useNilForDefault'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // dfdl:nilValue is a list of DFDL string literals, never a DFDL expression.
    let nil_value_prop = nil_value.map(crate::ir::DfdlProp::constant);

    // Package resolved nillability fields into the intermediate `NilProps` bundle.
    Ok(NilProps {
        nil_kind,
        nil_value_prop,
        nil_value_delimiter_policy,
        use_nil_for_default,
    })
}
