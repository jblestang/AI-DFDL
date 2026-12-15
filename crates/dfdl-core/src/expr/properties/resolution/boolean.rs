//! DFDL §13.9–§13.10: Properties Specific to Boolean with Text Representation (§13.9)
//! and Properties Specific to Boolean with Binary Representation (§13.10).
//!
//! Normative reference: [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172).

use alloc::string::String;

use crate::error::DFDLResult;
use crate::schema::ir::{BinaryBooleanRep, DfdlProp, TextJustification};

use super::super::entities::decode_pad_character;
use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for §13.9–§13.10 Boolean (Text & Binary).
pub(super) struct BooleanProps {
    // §13.9 Properties Specific to Boolean with Text Representation
    pub text_boolean_true_rep_prop: Option<DfdlProp<String>>,
    pub text_boolean_false_rep_prop: Option<DfdlProp<String>>,
    pub text_boolean_justification: TextJustification,
    pub text_boolean_pad_character: Option<String>,
    // §13.10 Properties Specific to Boolean with Binary Representation
    pub binary_boolean_true_rep: BinaryBooleanRep,
    pub binary_boolean_false_rep: BinaryBooleanRep,
}

fn parse_binary_boolean_rep(
    prop_name: &str,
    raw: Option<&str>,
    allow_empty: bool,
) -> DFDLResult<BinaryBooleanRep> {
    let Some(s) = raw else {
        return Ok(BinaryBooleanRep::NotSpecified);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        if allow_empty {
            return Ok(BinaryBooleanRep::Empty);
        }
        return Err(crate::error::DFDLError::new(
            crate::error::DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Property {} cannot be empty string",
                prop_name
            ),
        ));
    }
    match trimmed.parse::<u32>() {
        Ok(v) => Ok(BinaryBooleanRep::Value(i64::from(v))),
        _ => Err(crate::error::DFDLError::new(
            crate::error::DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property {} (must be an xs:unsignedInt in 0..=4294967295)",
                s, prop_name
            ),
        )),
    }
}

/// Resolves §13.9 (text boolean) and §13.10 (binary boolean) properties.
pub(super) fn resolve_boolean(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<BooleanProps> {
    let tbj_str = store.resolve_property(parent, "textBooleanJustification", "left");
    let text_boolean_justification = parse_justification("textBooleanJustification", tbj_str)?;

    let text_boolean_true_rep_raw =
        store.get_property_or_inherited(PropertyKey::TextBooleanTrueRep, parent);
    let text_boolean_true_rep_prop = super::parse_optional_prop_str(text_boolean_true_rep_raw)?;

    let text_boolean_false_rep_raw =
        store.get_property_or_inherited(PropertyKey::TextBooleanFalseRep, parent);
    let text_boolean_false_rep_prop = super::parse_optional_prop_str(text_boolean_false_rep_raw)?;

    let text_boolean_pad_character = store
        .get_property_or_inherited(PropertyKey::TextBooleanPadCharacter, parent)
        .map(decode_pad_character);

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

    if let (BinaryBooleanRep::Value(t), BinaryBooleanRep::Value(f)) =
        (binary_boolean_true_rep, binary_boolean_false_rep)
    {
        if t == f {
            return Err(crate::error::DFDLError::new_static(
                crate::error::DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:binaryBooleanTrueRep and dfdl:binaryBooleanFalseRep must not be equal",
            ));
        }
    }

    Ok(BooleanProps {
        text_boolean_true_rep_prop,
        text_boolean_false_rep_prop,
        text_boolean_justification,
        text_boolean_pad_character,
        binary_boolean_true_rep,
        binary_boolean_false_rep,
    })
}
