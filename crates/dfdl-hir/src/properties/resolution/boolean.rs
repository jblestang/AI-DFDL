//! DFDL §13.9–§13.10: Properties Specific to Boolean with Text Representation (§13.9)
//! and Properties Specific to Boolean with Binary Representation (§13.10).
//!
//! # Architecture Role
//!
//! Resolves text and binary boolean representation properties from a `PropertyStore` and an
//! optional inherited `parent` `PropertyStore`, returning an intermediate `BooleanProps` bundle
//! consumed by `resolution::resolve_properties` to populate cold-boxed `BooleanProperties` on
//! `ResolvedProperties`.
//!
//! # Key Invariants
//!
//! - **Text Justification & Padding**: `textBooleanJustification` defaults to `"left"` and is
//!   validated via `text::parse_justification`. `textBooleanPadCharacter` is optional (`None` when
//!   omitted) and passed through `decode_pad_character` so `%#rXX;` raw byte entities stay
//!   verbatim while standard DFDL character entities are decoded.
//! - **Text Rep Expressions & Empty Strings**: `textBooleanTrueRep` and `textBooleanFalseRep`
//!   have no implicit default here (`None` if unset) and preserve explicit empty strings (`""`) as
//!   `Some(DfdlProp::Constant(""))` while compiling `{ expr }` DFDL expressions.
//! - **Binary Boolean Tri-State & Distinctness**: `binaryBooleanTrueRep` and
//!   `binaryBooleanFalseRep` distinguish omitted (`NotSpecified`), empty string (`Empty`, valid
//!   only for `binaryBooleanTrueRep` meaning "any value other than false rep"), and explicit
//!   `xs:unsignedInt` (`Value(i64)` in `0..=4294967295`). When both are explicit values, equal
//!   true and false bit patterns are rejected with a `SchemaDefinition` error.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Character Entities)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Pad Character Rules)
//! - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Properties Specific to Boolean with Text Representation)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Properties Specific to Boolean with Binary Representation)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:boolean` and `xs:unsignedInt`)

use alloc::string::String;

use crate::ir::{BinaryBooleanRep, DfdlProp, TextJustification};
use dfdl_types::error::DFDLResult;

use super::super::entities::decode_pad_character;
use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for DFDL §13.9–§13.10 Boolean (Text & Binary).
///
/// Aggregates validated text and binary boolean representation fields prior to
/// cold-boxing into `BooleanProperties` inside `resolution::resolve_properties`.
pub(super) struct BooleanProps {
    // §13.9 Properties Specific to Boolean with Text Representation
    /// Optional `dfdl:textBooleanTrueRep` whitespace-separated literal token list or
    /// compiled DFDL expression (`None` when not specified in the store or parent).
    pub text_boolean_true_rep_prop: Option<DfdlProp<String>>,
    /// Optional `dfdl:textBooleanFalseRep` whitespace-separated literal token list or
    /// compiled DFDL expression (`None` when not specified in the store or parent).
    pub text_boolean_false_rep_prop: Option<DfdlProp<String>>,
    /// Alignment direction (`Left`, `Right`, or `Center`) used when padding or trimming
    /// text boolean representations (`dfdl:textBooleanJustification`; defaults to `Left`).
    pub text_boolean_justification: TextJustification,
    /// Optional decoded pad character string (`dfdl:textBooleanPadCharacter`), preserving
    /// `%#rXX;` raw byte entities verbatim when byte-level padding is configured.
    pub text_boolean_pad_character: Option<String>,
    // §13.10 Properties Specific to Boolean with Binary Representation
    /// Tri-state `dfdl:binaryBooleanTrueRep` representation (`NotSpecified`, `Empty` meaning
    /// any value other than false rep, or `Value(i64)` in `0..=4294967295`).
    pub binary_boolean_true_rep: BinaryBooleanRep,
    /// Tri-state `dfdl:binaryBooleanFalseRep` representation (`NotSpecified`, or `Value(i64)`
    /// in `0..=4294967295`; empty string `""` is rejected as a schema error).
    pub binary_boolean_false_rep: BinaryBooleanRep,
}

/// Parses and validates a raw `dfdl:binaryBooleanTrueRep` or `dfdl:binaryBooleanFalseRep`
/// string into the tri-state `BinaryBooleanRep` representation.
///
/// DFDL §13.10 defines both properties as `xs:unsignedInt` (`0..=4294967295`), while
/// additionally allowing an empty string `""` exclusively for `binaryBooleanTrueRep` to mean
/// "any bit pattern other than `binaryBooleanFalseRep`". Surrounding XML whitespace is
/// trimmed before checking emptiness or parsing the unsigned integer.
///
/// # Arguments
///
/// * `prop_name` - DFDL property name included in `SchemaDefinition` diagnostics.
/// * `raw` - Optional raw attribute string resolved from local or inherited `PropertyStore`.
/// * `allow_empty` - `true` for `binaryBooleanTrueRep` (maps `""` to `BinaryBooleanRep::Empty`),
///   `false` for `binaryBooleanFalseRep` (rejects `""` with a schema definition error).
///
/// # Returns
///
/// - `Ok(BinaryBooleanRep::NotSpecified)` when `raw` is `None`.
/// - `Ok(BinaryBooleanRep::Empty)` when `raw` trims to `""` and `allow_empty` is `true`.
/// - `Ok(BinaryBooleanRep::Value(v))` with `v` widened to `i64` from a valid `u32` (`0..=4294967295`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `raw` trims to `""` when `allow_empty` is
/// `false`, or if the trimmed token is not a valid `xs:unsignedInt` (`0..=4294967295`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Properties Specific to Boolean with Binary Representation)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:unsignedInt`)
fn parse_binary_boolean_rep(
    prop_name: &str,
    raw: Option<&str>,
    allow_empty: bool,
) -> DFDLResult<BinaryBooleanRep> {
    // Preserve distinction between an omitted property (`None`) and an explicit empty string.
    let Some(s) = raw else {
        return Ok(BinaryBooleanRep::NotSpecified);
    };
    // Trim XML whitespace around the token before evaluating emptiness or integer range.
    let trimmed = s.trim();
    if trimmed.is_empty() {
        // `binaryBooleanTrueRep=""` means any integer other than `binaryBooleanFalseRep`.
        if allow_empty {
            return Ok(BinaryBooleanRep::Empty);
        }
        // `binaryBooleanFalseRep=""` is disallowed by DFDL §13.10.
        return Err(dfdl_types::error::DFDLError::new(
            dfdl_types::error::DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Property {} cannot be empty string",
                prop_name
            ),
        ));
    }
    // Parse strictly as `u32` (`xs:unsignedInt`, `0..=4294967295`) and widen losslessly to `i64`.
    match trimmed.parse::<u32>() {
        Ok(v) => Ok(BinaryBooleanRep::Value(i64::from(v))),
        _ => Err(dfdl_types::error::DFDLError::new(
            dfdl_types::error::DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property {} (must be an xs:unsignedInt in 0..=4294967295)",
                s, prop_name
            ),
        )),
    }
}

/// Resolves DFDL §13.9 (text boolean) and §13.10 (binary boolean) properties from `store` and
/// optional `parent`.
///
/// Looks up text justification (`"left"` default), optional text true/false representation
/// strings (supporting DFDL `{ expr }` expressions and preserving explicit `""`), optional text
/// pad character (decoding DFDL character entities), and binary true/false integer bit
/// patterns, verifying that explicit `binaryBooleanTrueRep` and `binaryBooleanFalseRep` values
/// are distinct.
///
/// # Arguments
///
/// * `store` - Local `PropertyStore` for the boolean element or simple type.
/// * `parent` - Optional enclosing/default format `PropertyStore` for inherited lookup.
///
/// # Returns
///
/// `Ok(BooleanProps)` containing all validated text and binary boolean properties.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - `textBooleanJustification` is not `"left"`, `"right"`, or `"center"`;
/// - `textBooleanTrueRep` or `textBooleanFalseRep` contains an invalid `{ expr }` expression;
/// - `binaryBooleanTrueRep` or `binaryBooleanFalseRep` is not a valid `xs:unsignedInt` (or `""`
///   for `binaryBooleanTrueRep`); or
/// - both `binaryBooleanTrueRep` and `binaryBooleanFalseRep` resolve to the same integer value.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Pad Character Rules)
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Boolean with Text Representation)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean with Binary Representation)
pub(super) fn resolve_boolean(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<BooleanProps> {
    // Resolve `dfdl:textBooleanJustification` (Compat-mode fallback `"left"`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
    let tbj_str = store.resolve_property(parent, "textBooleanJustification", "left");
    let text_boolean_justification = parse_justification("textBooleanJustification", tbj_str)?;

    // Resolve `dfdl:textBooleanTrueRep`, compiling `{ expr }` expressions and preserving `""`.
    let text_boolean_true_rep_raw =
        store.get_property_or_inherited(PropertyKey::TextBooleanTrueRep, parent);
    let text_boolean_true_rep_prop = super::parse_optional_prop_str(text_boolean_true_rep_raw)?;

    // Resolve `dfdl:textBooleanFalseRep`, compiling `{ expr }` expressions and preserving `""`.
    let text_boolean_false_rep_raw =
        store.get_property_or_inherited(PropertyKey::TextBooleanFalseRep, parent);
    let text_boolean_false_rep_prop = super::parse_optional_prop_str(text_boolean_false_rep_raw)?;

    // Decode `dfdl:textBooleanPadCharacter` when present while preserving `%#rXX;` byte entities.
    let text_boolean_pad_character = store
        .get_property_or_inherited(PropertyKey::TextBooleanPadCharacter, parent)
        .map(decode_pad_character);

    // Parse binary true/false bit patterns; only `binaryBooleanTrueRep` may be `""`.
    let binary_boolean_true_rep = parse_binary_boolean_rep(
        "binaryBooleanTrueRep",
        store.get_property_or_inherited(PropertyKey::BinaryBooleanTrueRep, parent),
        true,
    )?;
    let binary_boolean_false_rep = parse_binary_boolean_rep(
        "binaryBooleanFalseRep",
        store.get_property_or_inherited(PropertyKey::BinaryBooleanFalseRep, parent),
        false,
    )?;

    // Reject indistinguishable binary true/false integer bit patterns per DFDL §13.10.
    if let (BinaryBooleanRep::Value(t), BinaryBooleanRep::Value(f)) =
        (binary_boolean_true_rep, binary_boolean_false_rep)
    {
        if t == f {
            return Err(dfdl_types::error::DFDLError::new_static(
                dfdl_types::error::DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:binaryBooleanTrueRep and dfdl:binaryBooleanFalseRep must not be equal",
            ));
        }
    }

    // Bundle all §13.9 and §13.10 resolved fields for downstream cold-storage boxing.
    Ok(BooleanProps {
        text_boolean_true_rep_prop,
        text_boolean_false_rep_prop,
        text_boolean_justification,
        text_boolean_pad_character,
        binary_boolean_true_rep,
        binary_boolean_false_rep,
    })
}
