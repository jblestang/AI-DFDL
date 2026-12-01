//! DFDL §13.5–§13.6: Properties Specific to Number with Text or Binary Representation (§13.5)
//! and Properties Specific to Number with Text Representation (§13.6).

use alloc::string::{String, ToString};

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    DfdlProp, TextJustification, TextNumberCheckPolicy, TextNumberRep, TextNumberRoundingMode,
    TextZonedSignStyle,
};

use super::super::entities::decode_dfdl_character_entities;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for §13.5–§13.6 Numeric Common & Text Representation.
pub(super) struct NumberTextProps {
    pub decimal_signed: bool,
    pub text_number_rep: TextNumberRep,
    pub text_number_pattern: Option<String>,
    pub text_number_check_policy: TextNumberCheckPolicy,
    pub text_number_justification: TextJustification,
    pub text_number_pad_character: Option<String>,
    pub text_standard_base: u32,
    pub text_standard_decimal_separator_prop: DfdlProp<String>,
    pub text_standard_grouping_separator_prop: DfdlProp<String>,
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
    let text_number_rounding_explicit =
        store.resolve_property(parent, "textNumberRounding", "pattern") == "explicit";
    let text_number_rounding_increment = if text_number_rounding_explicit {
        let inc = store.resolve_property(parent, "textNumberRoundingIncrement", "").trim();
        if inc.is_empty() {
            None
        } else {
            Some(inc.to_string())
        }
    } else {
        None
    };

    let tncp_str = store.resolve_property(parent, "textNumberCheckPolicy", "lax");
    let text_number_check_policy = match tncp_str {
        "strict" => TextNumberCheckPolicy::Strict,
        _ => TextNumberCheckPolicy::Lax,
    };

    let text_number_pattern = store
        .get_property("textNumberPattern")
        .or_else(|| parent.and_then(|p| p.get_property("textNumberPattern")))
        .map(String::from);

    let text_decimal_sep_opt = store
        .get_property("textStandardDecimalSeparator")
        .or_else(|| parent.and_then(|p| p.get_property("textStandardDecimalSeparator")));
    let text_standard_decimal_separator = match text_decimal_sep_opt {
        Some(sep) if !sep.is_empty() => {
            if sep.starts_with('{') && sep.ends_with('}') {
                String::from(sep)
            } else {
                let decoded = decode_dfdl_character_entities(sep);
                if decoded.chars().count() != 1 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Length of string must be exactly 1 character (cannot have more than one character) for textStandardDecimalSeparator, got '{}'",
                        sep
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                decoded
            }
        }
        Some(_) => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Length of string must be exactly 1 character (cannot be empty) for textStandardDecimalSeparator",
            ));
        }
        None => {
            // If not explicitly set, default for resolution while permitting empty checks
            String::from(".")
        }
    };

    let text_number_rep_str = store.resolve_property(parent, "textNumberRep", "standard");
    if let Some(ref pat) = text_number_pattern {
        if pat.starts_with(';') {
            if text_number_rep_str == "zoned" && pat.contains('V') {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Invalid textNumberPattern: A positive part is required in the pattern; zoned textNumberPattern must contain only digits 0-9",
                ));
            }
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Invalid textNumberPattern: A positive part is required in the pattern",
            ));
        }
        {
            for sub in pat.split(';') {
                let mut in_quote = false;
                let mut chars = sub.chars().peekable();
                let mut pad_count = 0usize;
                while let Some(ch) = chars.next() {
                    if in_quote {
                        if ch == '\'' {
                            if chars.peek() == Some(&'\'') {
                                let _ = chars.next();
                            } else {
                                in_quote = false;
                            }
                        }
                    } else if ch == '\'' {
                        in_quote = true;
                    } else if ch == '*' {
                        pad_count = pad_count.saturating_add(1);
                        if pad_count > 1 {
                            let msg = alloc::format!(
                                "Schema Definition Error: Invalid textNumberPattern '{}': multiple pad specifiers '*' are not allowed",
                                pat
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        let _ = chars.next();
                    } else if ch == '_' {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid textNumberPattern '{}': unquoted special character '{}' is not allowed",
                            pat, ch
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }
        if (pat.contains('E') || pat.contains('e')) && pat.contains(',') {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid textNumberPattern: Cannot have grouping separator in scientific notation '{}'",
                pat
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if pat.ends_with('*') {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid textNumberPattern: Malformed pattern: pad character missing after '*' in \"{}\"",
                pat
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if pat.contains('V') {
            for subpat in pat.split(';') {
                if let Some(idx) = subpat.find('V') {
                    let after_v = &subpat[idx.saturating_add(1)..];
                    if after_v.contains('#') {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid textNumberPattern '{}': In textNumberPattern with 'V', pattern must consist of '#', then digits 0-9 then 'V' then digits 0-9 (the portion after 'V' must contain only digits 0-9)",
                            pat
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }
        if pat.contains(';') && pat.contains("text") {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property textNumberPattern must contain only digits 0-9",
            ));
        }
    }

    if text_number_rep_str == "zoned" {
        if let Some(ref pat) = text_number_pattern {
            if pat.contains('@')
                || pat.contains('E')
                || pat.contains('e')
                || pat.contains(';')
                || pat.chars().filter(|&c| c == '+').count() > 1
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: textNumberPattern for zoned number rep cannot contain '@', 'E', 'e', ';', or multiple '+'",
                ));
            }
        }
    }

    let text_grp_sep_opt = store
        .get_property("textStandardGroupingSeparator")
        .or_else(|| parent.and_then(|p| p.get_property("textStandardGroupingSeparator")));
    if let Some(ref pat) = text_number_pattern {
        if pat.contains(',') && text_grp_sep_opt.is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property textStandardGroupingSeparator is not defined",
            ));
        }
    }
    let text_standard_grouping_separator = match text_grp_sep_opt {
        Some(sep) if !sep.is_empty() => {
            if sep.starts_with('{') && sep.ends_with('}') {
                String::from(sep)
            } else {
                let decoded = decode_dfdl_character_entities(sep);
                if decoded.chars().count() != 1 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Length of string must be exactly 1 character (cannot have more than one character) for textStandardGroupingSeparator, got '{}'",
                        sep
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                decoded
            }
        }
        Some(_) => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Length of string must be exactly 1 character (cannot be empty) for textStandardGroupingSeparator",
            ));
        }
        None => String::from(","),
    };

    let text_exp_sep_opt = store
        .get_property("textStandardExponentRep")
        .or_else(|| parent.and_then(|p| p.get_property("textStandardExponentRep")));
    let text_standard_exponent_rep_defaulted = match text_exp_sep_opt {
        Some(exp) => decode_dfdl_character_entities(exp),
        None => String::from("E"),
    };

    if text_number_rep_str == "standard" {
        let has_custom_num_props = text_decimal_sep_opt.is_some()
            || text_grp_sep_opt.is_some()
            || text_exp_sep_opt.is_some();
        if has_custom_num_props {
            let nan_rep = store
                .get_property("textStandardNaNRep")
                .or_else(|| parent.and_then(|p| p.get_property("textStandardNaNRep")))
                .unwrap_or("");
            let inf_rep = store
                .get_property("textStandardInfinityRep")
                .or_else(|| parent.and_then(|p| p.get_property("textStandardInfinityRep")))
                .unwrap_or("");
            let zero_rep = store
                .get_property("textStandardZeroRep")
                .or_else(|| parent.and_then(|p| p.get_property("textStandardZeroRep")))
                .unwrap_or("");

            let mut vals = alloc::vec::Vec::new();
            if !text_standard_decimal_separator.is_empty() {
                vals.push((
                    "textStandardDecimalSeparator",
                    text_standard_decimal_separator.as_str(),
                ));
            }
            if !text_standard_grouping_separator.is_empty() {
                vals.push((
                    "textStandardGroupingSeparator",
                    text_standard_grouping_separator.as_str(),
                ));
            }
            if !text_standard_exponent_rep_defaulted.is_empty() {
                vals.push((
                    "textStandardExponentRep",
                    text_standard_exponent_rep_defaulted.as_str(),
                ));
            }
            if !nan_rep.is_empty() {
                vals.push(("textStandardNaNRep", nan_rep));
            }
            if !inf_rep.is_empty() {
                vals.push(("textStandardInfinityRep", inf_rep));
            }
            if !zero_rep.is_empty() {
                vals.push(("textStandardZeroRep", zero_rep));
            }

            for (idx1, &(name1, val1)) in vals.iter().enumerate() {
                for &(name2, val2) in vals.iter().skip(idx1.saturating_add(1)) {
                    if val1 == val2 {
                        let msg = alloc::format!(
                            "Schema Definition Error: Non-distinct property values for textStandardDecimalSeparator, textStandardGroupingSeparator, textStandardExponentRep, textStandardInfinityRep, textStandardNaNRep, textStandardZeroRep ('{}' and '{}' both have value '{}')",
                            name1, name2, val1
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }
    }

    let text_standard_decimal_separator_prop = DfdlProp::parse_str(&text_standard_decimal_separator)?;
    let text_standard_grouping_separator_prop =
        DfdlProp::parse_str(&text_standard_grouping_separator)?;
    let text_standard_exponent_rep_prop = store
        .get_property("textStandardExponentRep")
        .or_else(|| parent.and_then(|p| p.get_property("textStandardExponentRep")))
        .map(|s| {
            if s.is_empty() {
                DfdlProp::constant(String::new())
            } else {
                DfdlProp::parse_with(s, |raw| Ok(decode_dfdl_character_entities(raw)))
                    .unwrap_or_else(|_| DfdlProp::constant(decode_dfdl_character_entities(s)))
            }
        });

    let decimal_signed = !store
        .get_property("decimalSigned")
        .or_else(|| parent.and_then(|p| p.get_property("decimalSigned")))
        .is_some_and(|v| v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("false"));

    let text_number_rep = match text_number_rep_str {
        "zoned" => TextNumberRep::Zoned,
        _ => TextNumberRep::Standard,
    };

    let text_zoned_sign_style =
        match store.resolve_property(parent, "textZonedSignStyle", "asciiStandard") {
            "asciiTranslatedEBCDIC" => TextZonedSignStyle::AsciiTranslatedEbcdic,
            "asciiCARealiaModified" => TextZonedSignStyle::AsciiCaRealiaModified,
            "asciiTandemModified" => TextZonedSignStyle::AsciiTandemModified,
            _ => TextZonedSignStyle::AsciiStandard,
        };

    Ok(NumberTextProps {
        decimal_signed,
        text_number_rep,
        text_number_pattern,
        text_number_check_policy,
        text_number_justification,
        text_number_pad_character: store
            .get_property("textNumberPadCharacter")
            .or_else(|| parent.and_then(|p| p.get_property("textNumberPadCharacter")))
            .map(decode_dfdl_character_entities),
        text_standard_base,
        text_standard_decimal_separator_prop,
        text_standard_grouping_separator_prop,
        text_standard_exponent_rep_prop,
        text_standard_nan_rep: store
            .get_property("textStandardNaNRep")
            .or_else(|| parent.and_then(|p| p.get_property("textStandardNaNRep")))
            .map(decode_dfdl_character_entities),
        text_standard_infinity_rep: store
            .get_property("textStandardInfinityRep")
            .or_else(|| parent.and_then(|p| p.get_property("textStandardInfinityRep")))
            .map(decode_dfdl_character_entities),
        text_standard_zero_rep: store
            .get_property("textStandardZeroRep")
            .or_else(|| parent.and_then(|p| p.get_property("textStandardZeroRep")))
            .map(String::from),
        text_number_rounding_mode,
        text_number_rounding_explicit,
        text_number_rounding_increment,
        text_zoned_sign_style,
    })
}
