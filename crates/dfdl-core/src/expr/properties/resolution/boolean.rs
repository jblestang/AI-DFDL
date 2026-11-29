//! DFDL §13.9–§13.10: Properties Specific to Boolean with Text Representation (§13.9)
//! and Properties Specific to Boolean with Binary Representation (§13.10).

use alloc::string::String;

use crate::error::DFDLResult;
use crate::schema::ir::{BinaryBooleanRep, DfdlProp, TextJustification};

use super::super::entities::decode_dfdl_character_entities;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for §13.9–§13.10 Boolean (Text & Binary).
pub(super) struct BooleanProps {
    // §13.9 Properties Specific to Boolean with Text Representation
    pub text_boolean_true_rep: Option<String>,
    pub text_boolean_true_rep_prop: Option<DfdlProp<String>>,
    pub text_boolean_false_rep: Option<String>,
    pub text_boolean_false_rep_prop: Option<DfdlProp<String>>,
    pub text_boolean_justification: TextJustification,
    pub text_boolean_pad_character: Option<String>,
    // §13.10 Properties Specific to Boolean with Binary Representation
    pub binary_boolean_true_rep: BinaryBooleanRep,
    pub binary_boolean_false_rep: BinaryBooleanRep,
}

fn parse_binary_boolean_rep(raw: Option<&str>) -> BinaryBooleanRep {
    raw.map_or(BinaryBooleanRep::NotSpecified, |s| {
        if s.is_empty() {
            BinaryBooleanRep::Empty
        } else if let Ok(v) = s.parse::<i64>() {
            BinaryBooleanRep::Value(v)
        } else {
            BinaryBooleanRep::NotSpecified
        }
    })
}

/// Resolves §13.9 (text boolean) and §13.10 (binary boolean) properties.
pub(super) fn resolve_boolean(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<BooleanProps> {
    let tbj_str = store.resolve_property(parent, "textBooleanJustification", "left");
    let text_boolean_justification = parse_justification("textBooleanJustification", tbj_str)?;

    let text_boolean_true_rep_raw = store
        .get_property("textBooleanTrueRep")
        .or_else(|| parent.and_then(|p| p.get_property("textBooleanTrueRep")));
    let text_boolean_true_rep_prop = text_boolean_true_rep_raw
        .and_then(|s| if s.is_empty() { None } else { DfdlProp::parse_str(s).ok() });

    let text_boolean_false_rep_raw = store
        .get_property("textBooleanFalseRep")
        .or_else(|| parent.and_then(|p| p.get_property("textBooleanFalseRep")));
    let text_boolean_false_rep_prop = text_boolean_false_rep_raw
        .and_then(|s| if s.is_empty() { None } else { DfdlProp::parse_str(s).ok() });

    let text_boolean_pad_character = store
        .get_property("textBooleanPadCharacter")
        .or_else(|| parent.and_then(|p| p.get_property("textBooleanPadCharacter")))
        .map(decode_dfdl_character_entities);

    let binary_boolean_true_rep = parse_binary_boolean_rep(
        store
            .get_property("binaryBooleanTrueRep")
            .or_else(|| parent.and_then(|p| p.get_property("binaryBooleanTrueRep"))),
    );
    let binary_boolean_false_rep = parse_binary_boolean_rep(
        store
            .get_property("binaryBooleanFalseRep")
            .or_else(|| parent.and_then(|p| p.get_property("binaryBooleanFalseRep"))),
    );

    Ok(BooleanProps {
        text_boolean_true_rep: text_boolean_true_rep_raw.map(String::from),
        text_boolean_true_rep_prop,
        text_boolean_false_rep: text_boolean_false_rep_raw.map(String::from),
        text_boolean_false_rep_prop,
        text_boolean_justification,
        text_boolean_pad_character,
        binary_boolean_true_rep,
        binary_boolean_false_rep,
    })
}
