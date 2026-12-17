//! DFDL §13.5–§13.6: Properties Specific to Number with Text or Binary Representation (§13.5)
//! and Properties Specific to Number with Text Representation (§13.6).
//!
//! Normative reference: [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166), [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167).

use alloc::string::{String, ToString};

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    DfdlProp, TextJustification, TextNumberCheckPolicy, TextNumberRep, TextNumberRoundingMode,
    TextZonedSignStyle,
};

use super::super::entities::{decode_dfdl_character_entities, decode_pad_character};
use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for §13.5–§13.6 Numeric Common & Text Representation.
pub(super) struct NumberTextProps {
    pub decimal_signed: bool,
    pub text_number_rep: TextNumberRep,
    pub text_number_pattern: Option<String>,
    pub compiled_number_pattern: Option<crate::schema::ir::CompiledNumberPattern>,
    pub text_number_check_policy: TextNumberCheckPolicy,
    pub text_number_justification: TextJustification,
    pub text_number_pad_character: Option<String>,
    pub text_standard_base: u32,
    pub text_standard_decimal_separator_prop: DfdlProp<String>,
    pub text_standard_decimal_separator_explicit: bool,
    pub text_standard_grouping_separator_prop: DfdlProp<String>,
    pub text_standard_grouping_separator_explicit: bool,
    pub text_standard_exponent_rep_prop: Option<DfdlProp<String>>,
    pub text_standard_nan_rep: Option<String>,
    pub text_standard_infinity_rep: Option<String>,
    pub text_standard_zero_rep: Option<String>,
    pub text_number_rounding_mode: TextNumberRoundingMode,
    pub text_number_rounding_explicit: bool,
    pub text_number_rounding_increment: Option<String>,
    pub text_zoned_sign_style: TextZonedSignStyle,
}

/// Resolves §13.5 `decimalSigned` and §13.6 text number representation, pattern, rounding, and zoned sign properties.
pub(super) fn resolve_number_text(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<NumberTextProps> {
    let base_str = store.resolve_property(parent, "textStandardBase", "10");
    let text_standard_base = match base_str {
        "2" => 2,
        "8" => 8,
        "10" => 10,
        "16" => 16,
        _ => {
            let msg = alloc::format!("Invalid textStandardBase property: {}", base_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let tnj_str = store.resolve_property(parent, "textNumberJustification", "right");
    let text_number_justification = parse_justification("textNumberJustification", tnj_str)?;

    let tnrm_str = store.resolve_property(parent, "textNumberRoundingMode", "roundHalfEven");
    let text_number_rounding_mode = match tnrm_str {
        "roundCeiling" => TextNumberRoundingMode::RoundCeiling,
        "roundFloor" => TextNumberRoundingMode::RoundFloor,
        "roundDown" => TextNumberRoundingMode::RoundDown,
        "roundUp" => TextNumberRoundingMode::RoundUp,
        "roundHalfEven" => TextNumberRoundingMode::RoundHalfEven,
        "roundHalfDown" => TextNumberRoundingMode::RoundHalfDown,
        "roundHalfUp" => TextNumberRoundingMode::RoundHalfUp,
        "roundUnnecessary" => TextNumberRoundingMode::RoundUnnecessary,
        _ => {
            let msg = alloc::format!("Invalid textNumberRoundingMode property: {}", tnrm_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };
    let tnr_str = store.resolve_property(parent, "textNumberRounding", "pattern");
    let text_number_rounding_explicit = match tnr_str {
        "pattern" => false,
        "explicit" => true,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid textNumberRounding property: {}", other),
            ));
        }
    };
    let text_number_rounding_increment = if text_number_rounding_explicit {
        let inc = store
            .resolve_property(parent, "textNumberRoundingIncrement", "")
            .trim();
        if inc.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: textNumberRoundingIncrement must be specified when textNumberRounding='explicit'",
            ));
        }
        // DFDL §13.6: Must be a non-negative finite float (`0` disables increment rounding).
        match inc.parse::<f64>() {
            Ok(v) if v.is_finite() && v >= 0.0 => Some(inc.to_string()),
            _ => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid textNumberRoundingIncrement '{}' (must be a non-negative number)",
                        inc
                    ),
                ));
            }
        }
    } else {
        None
    };

    let tncp_str = store.resolve_property(parent, "textNumberCheckPolicy", "lax");
    let text_number_check_policy = match tncp_str {
        "strict" => TextNumberCheckPolicy::Strict,
        "lax" => TextNumberCheckPolicy::Lax,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid textNumberCheckPolicy property: {}", other),
            ));
        }
    };

    let text_number_pattern = store
        .get_property_or_inherited(PropertyKey::TextNumberPattern, parent)
        .map(String::from);

    let resolve_single_char_sep =
        |prop_name: &str, sep: &str| -> DFDLResult<DfdlProp<String>> {
            if sep.is_empty() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Length of string must be exactly 1 character (cannot be empty) for {}",
                        prop_name
                    ),
                ));
            }
            DfdlProp::parse_with(sep, |lit| {
                let decoded = decode_dfdl_character_entities(lit);
                if decoded.chars().count() != 1 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Length of string must be exactly 1 character (cannot have more than one character) for {}, got '{}'",
                        prop_name, sep
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                Ok(decoded)
            })
        };

    let text_grp_sep_opt =
        store.get_property_or_inherited(PropertyKey::TextStandardGroupingSeparator, parent);
    let text_standard_grouping_separator_prop = match text_grp_sep_opt {
        Some(sep) => resolve_single_char_sep("textStandardGroupingSeparator", sep)?,
        None => DfdlProp::constant(String::from(",")),
    };

    let text_decimal_sep_opt =
        store.get_property_or_inherited(PropertyKey::TextStandardDecimalSeparator, parent);
    let text_standard_decimal_separator_prop = match text_decimal_sep_opt {
        // TDML parity (P2-17 preserved): TextNumberProps.tdml::textStandardDecimalSeparatorOneOnly1/2
        // (DFDL-13-053R) require single-character textStandardDecimalSeparator (more than one char -> SDE).
        Some(sep) => resolve_single_char_sep("textStandardDecimalSeparator", sep)?,
        None => {
            // DFDL §13.6: Omit synthetic '.' default if grouping separator already claims '.'.
            if text_standard_grouping_separator_prop.as_constant().map(String::as_str) == Some(".") {
                DfdlProp::constant(String::new())
            } else {
                DfdlProp::constant(String::from("."))
            }
        }
    };

    let text_number_rep_str = store.resolve_property(parent, "textNumberRep", "standard");
    let decimal_sep_cleared = text_decimal_sep_opt.is_none()
        && text_standard_decimal_separator_prop
            .as_constant()
            .is_some_and(String::is_empty);
    let compiled_number_pattern = if let Some(ref pat) = text_number_pattern {
        let compiled = crate::schema::ir::CompiledNumberPattern::compile_and_validate(
            pat,
            text_number_rep_str == "zoned",
            text_decimal_sep_opt.is_some(),
            text_grp_sep_opt.is_some(),
        )?;
        // Reject patterns requiring a decimal point/exponent when the implicit '.' default was
        // suppressed by textStandardGroupingSeparator="." and textStandardDecimalSeparator is omitted.
        if text_number_rep_str != "zoned"
            && decimal_sep_cleared
            && (compiled.has_decimal() || compiled.has_exp)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property textStandardDecimalSeparator is not defined",
            ));
        }
        Some(compiled)
    } else {
        None
    };

    let text_exp_sep_opt =
        store.get_property_or_inherited(PropertyKey::TextStandardExponentRep, parent);
    let text_standard_exponent_rep_defaulted = match text_exp_sep_opt {
        Some(exp) => decode_dfdl_character_entities(exp),
        None => String::from("E"),
    };

    let nan_rep_prop_raw =
        store.get_property_or_inherited(PropertyKey::TextStandardNaNRep, parent);
    let text_standard_nan_rep = nan_rep_prop_raw.map(decode_dfdl_character_entities);
    if text_standard_nan_rep.as_deref().is_some_and(str::is_empty) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:textStandardNaNRep cannot be empty",
        ));
    }

    let inf_rep_prop_raw =
        store.get_property_or_inherited(PropertyKey::TextStandardInfinityRep, parent);
    let text_standard_infinity_rep = inf_rep_prop_raw.map(decode_dfdl_character_entities);
    if text_standard_infinity_rep
        .as_deref()
        .is_some_and(str::is_empty)
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:textStandardInfinityRep cannot be empty",
        ));
    }

    let ignore_case = store.resolve_property(parent, PropertyKey::IgnoreCase, "no") == "yes";
    let text_standard_zero_rep_opt =
        store.get_property_or_inherited(PropertyKey::TextStandardZeroRep, parent);
    if text_number_rep_str == "standard" {
        let zero_rep_raw = text_standard_zero_rep_opt.unwrap_or("");
        let zero_reps: alloc::vec::Vec<String> = zero_rep_raw
            .split_whitespace()
            .map(decode_dfdl_character_entities)
            .filter(|s| !s.is_empty())
            .collect();

        let dec_arg = text_standard_decimal_separator_prop
            .as_constant()
            .map(|c| (c.as_str(), text_decimal_sep_opt.is_some()));
        let grp_arg = text_standard_grouping_separator_prop
            .as_constant()
            .map(|c| (c.as_str(), text_grp_sep_opt.is_some()));
        let exp_is_expr = text_exp_sep_opt.is_some_and(crate::expr::is_expression);
        let exp_arg = (!exp_is_expr).then_some((
            text_standard_exponent_rep_defaulted.as_str(),
            text_exp_sep_opt.is_some(),
        ));
        validate_text_standard_distinctness(
            dec_arg,
            grp_arg,
            exp_arg,
            text_standard_nan_rep.as_deref(),
            text_standard_infinity_rep.as_deref(),
            &zero_reps,
            ignore_case,
        )?;
    }

    let text_standard_exponent_rep_prop = text_exp_sep_opt
        .map(|s| {
            if s.is_empty() {
                Ok(DfdlProp::constant(String::new()))
            } else {
                DfdlProp::parse_with(s, |raw| Ok(decode_dfdl_character_entities(raw)))
            }
        })
        .transpose()?;

    let decimal_signed = match store.get_property_or_inherited(PropertyKey::DecimalSigned, parent) {
        Some("yes") | None => true,
        Some("no") => false,
        Some(other) => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'decimalSigned'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let text_number_rep = match text_number_rep_str {
        "zoned" => TextNumberRep::Zoned,
        "standard" => TextNumberRep::Standard,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid textNumberRep property: {}", other),
            ));
        }
    };

    let text_zoned_sign_style =
        match store.resolve_property(parent, "textZonedSignStyle", "asciiStandard") {
            "asciiTranslatedEBCDIC" => TextZonedSignStyle::AsciiTranslatedEbcdic,
            "asciiCARealiaModified" => TextZonedSignStyle::AsciiCaRealiaModified,
            "asciiTandemModified" => TextZonedSignStyle::AsciiTandemModified,
            "asciiStandard" => TextZonedSignStyle::AsciiStandard,
            other => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!("Schema Definition Error: Invalid textZonedSignStyle property: {}", other),
                ));
            }
        };

    Ok(NumberTextProps {
        decimal_signed,
        text_number_rep,
        text_number_pattern,
        compiled_number_pattern,
        text_number_check_policy,
        text_number_justification,
        text_number_pad_character: store
            .get_property_or_inherited(PropertyKey::TextNumberPadCharacter, parent)
            .map(decode_pad_character),
        text_standard_base,
        text_standard_decimal_separator_prop,
        text_standard_decimal_separator_explicit: text_decimal_sep_opt.is_some(),
        text_standard_grouping_separator_prop,
        text_standard_grouping_separator_explicit: text_grp_sep_opt.is_some(),
        text_standard_exponent_rep_prop,
        text_standard_nan_rep,
        text_standard_infinity_rep,
        text_standard_zero_rep: text_standard_zero_rep_opt.map(String::from),
        text_number_rounding_mode,
        text_number_rounding_explicit,
        text_number_rounding_increment,
        text_zoned_sign_style,
    })
}

/// Validates mutual distinctness across standard text number separators and special reps (§13.6).
#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_text_standard_distinctness(
    dec_sep: Option<(&str, bool)>,
    grp_sep: Option<(&str, bool)>,
    exp_rep: Option<(&str, bool)>,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    zero_reps: &[String],
    ignore_case: bool,
) -> DFDLResult<()> {
    let mut vals: alloc::vec::Vec<(&str, &str, bool)> = alloc::vec::Vec::new();
    if let Some((v, exp)) = dec_sep {
        if !v.is_empty() {
            vals.push(("textStandardDecimalSeparator", v, exp));
        }
    }
    if let Some((v, exp)) = grp_sep {
        if !v.is_empty() {
            vals.push(("textStandardGroupingSeparator", v, exp));
        }
    }
    if let Some((v, exp)) = exp_rep {
        if !v.is_empty() {
            vals.push(("textStandardExponentRep", v, exp));
        }
    }
    if let Some(nan) = nan_rep {
        if !nan.is_empty() {
            vals.push(("textStandardNaNRep", nan, true));
        }
    }
    if let Some(inf) = inf_rep {
        if !inf.is_empty() {
            vals.push(("textStandardInfinityRep", inf, true));
        }
    }
    for zr in zero_reps {
        if !zr.is_empty() {
            vals.push(("textStandardZeroRep", zr.as_str(), true));
        }
    }

    for (idx1, &(name1, val1, exp1)) in vals.iter().enumerate() {
        for &(name2, val2, exp2) in vals.iter().skip(idx1.saturating_add(1)) {
            // Do not collide any explicitly set property against an omitted synthetic default.
            if !exp1 || !exp2 {
                continue;
            }
            let same = if ignore_case {
                crate::expr::properties::entities::eq_ignore_case(val1, val2)
            } else {
                val1 == val2
            };
            if name1 != name2 && same {
                let msg = alloc::format!(
                    "Schema Definition Error: Non-distinct property values for textStandardDecimalSeparator, textStandardGroupingSeparator, textStandardExponentRep, textStandardInfinityRep, textStandardNaNRep, textStandardZeroRep ('{}' and '{}' both have value '{}')",
                    name1, name2, val1
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    Ok(())
}

/// SIR variant validating runtime distinctness for standard text numbers when any separator or
/// exponent property is a dynamic DFDL expression (§13.6).
pub(crate) fn validate_runtime_text_standard_distinctness_for_term(
    schema: &crate::schema::semantic::SemanticSchema,
    term: &crate::schema::semantic::SemanticTerm,
    dec_sep: Option<(&str, bool)>,
    grp_sep: Option<(&str, bool)>,
    exp_rep: Option<&str>,
) -> DFDLResult<()> {
    use crate::schema::semantic::ExprOrigin;
    let Some(tf) = term.text_format(schema) else {
        return Ok(());
    };
    let has_dyn = schema
        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardDecimalSeparator"))
        .is_some()
        || schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardGroupingSeparator"))
            .is_some()
        || schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardExponentRep"))
            .is_some();
    validate_runtime_text_standard_distinctness_core(
        has_dyn,
        tf.text_number_rep,
        tf.text_standard_zero_rep.as_deref(),
        tf.text_standard_exponent_rep.is_some(),
        tf.text_standard_nan_rep.as_deref(),
        tf.text_standard_infinity_rep.as_deref(),
        term.framing.ignore_case,
        dec_sep,
        grp_sep,
        exp_rep,
    )
}

#[allow(clippy::too_many_arguments)]
fn validate_runtime_text_standard_distinctness_core(
    has_dyn: bool,
    text_number_rep: TextNumberRep,
    text_standard_zero_rep: Option<&str>,
    exp_is_explicit: bool,
    text_standard_nan_rep: Option<&str>,
    text_standard_infinity_rep: Option<&str>,
    ignore_case: bool,
    dec_sep: Option<(&str, bool)>,
    grp_sep: Option<(&str, bool)>,
    exp_rep: Option<&str>,
) -> DFDLResult<()> {
    if !has_dyn || text_number_rep != TextNumberRep::Standard {
        return Ok(());
    }
    let zero_reps: alloc::vec::Vec<String> = text_standard_zero_rep
        .map(|r| {
            r.split_whitespace()
                .map(decode_dfdl_character_entities)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let eff_exp = exp_rep.unwrap_or("E");
    validate_text_standard_distinctness(
        dec_sep,
        grp_sep,
        Some((eff_exp, exp_is_explicit)),
        text_standard_nan_rep,
        text_standard_infinity_rep,
        &zero_reps,
        ignore_case,
    )
}
