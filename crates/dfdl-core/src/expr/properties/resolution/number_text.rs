//! DFDL §13.5–§13.6: Properties Specific to Number with Text or Binary Representation (§13.5)
//! and Properties Specific to Number with Text Representation (§13.6).
//!
//! # Architecture Role
//!
//! This module serves two responsibilities in the DFDL property-resolution pipeline:
//!
//! 1. **Compile-time property resolution (`resolve_number_text`)**: Resolves inherited and
//!    defaulted numeric-common (`decimalSigned`) and text-number properties from a
//!    `PropertyStore` into the intermediate `NumberTextProps` struct consumed by
//!    `PropertyStore::to_resolved_properties_with_limits`. This includes compiling and
//!    validating `dfdl:textNumberPattern` via `CompiledNumberPattern::compile_and_validate`,
//!    decoding DFDL character entities, preserving dynamic `DfdlProp<String>` expressions on
//!    separators and exponent representations, and verifying static separator/special-rep
//!    distinctness.
//! 2. **Static & runtime distinctness validation (`validate_text_standard_distinctness`,
//!    `validate_runtime_text_standard_distinctness_for_term`)**: Enforces the DFDL §13.6.2
//!    requirement that all explicitly specified standard text-number separators and special
//!    representations (`textStandardDecimalSeparator`, `textStandardGroupingSeparator`,
//!    `textStandardExponentRep`, `textStandardNaNRep`, `textStandardInfinityRep`, and each
//!    whitespace-separated token of `textStandardZeroRep`) are mutually distinct under
//!    `dfdl:ignoreCase`. When any of the three expression-capable properties is dynamic at
//!    compile time, validation is deferred and re-run per term evaluation during parsing and
//!    unparsing.
//!
//! # Key Invariants
//!
//! - `textStandardDecimalSeparator` and `textStandardGroupingSeparator` must each resolve to
//!   a single Unicode scalar value (or a dynamic expression whose runtime result is validated
//!   separately). Empty strings or multi-character constants trigger a `SchemaDefinition` error.
//! - If `textStandardDecimalSeparator` is omitted while `textStandardGroupingSeparator` is
//!   explicitly (or constantly) `"."`, the synthetic `"."` decimal-separator default is cleared
//!   to `""`; standard-rep patterns containing a decimal point or exponent are then rejected
//!   with a `SchemaDefinition` error.
//! - `textStandardNaNRep` and `textStandardInfinityRep` must not decode to empty strings when
//!   specified.
//! - Distinctness checks never collide an explicitly specified property against an omitted
//!   synthetic default (`exp == false`), and never compare distinct tokens within
//!   `textStandardZeroRep` against one another.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Character Entities)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Resolution and Scoping)
//! - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) (Properties Specific to Number with Text or Binary Representation)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties Specific to Number with Text Representation)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (The `textNumberPattern` Property)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Properties for `textNumberRep` = `'standard'`)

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

/// Intermediate resolved properties for DFDL §13.5–§13.6 Numeric Common & Text Representation.
///
/// Produced by `resolve_number_text` and unpacked by the parent `resolution` module into
/// `ResolvedProperties` and `TextNumberExtras`. Dynamic properties retain their parsed
/// `DfdlProp<String>` AST so they can be evaluated per element at parse/unparse time.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
pub(super) struct NumberTextProps {
    /// Resolved `dfdl:decimalSigned` flag (`true` for `"yes"` or omitted default, `false` for `"no"`).
    /// Governs whether zoned/packed/binary decimals carry a sign (DFDL §13.5).
    pub decimal_signed: bool,
    /// Resolved `dfdl:textNumberRep` (`Standard` or `Zoned`; defaults to `Standard`).
    pub text_number_rep: TextNumberRep,
    /// Raw inherited `dfdl:textNumberPattern` string, if present on the component or its lexical scope.
    pub text_number_pattern: Option<String>,
    /// Validated ICU-like pattern IR compiled from `text_number_pattern`, if a pattern was supplied.
    pub compiled_number_pattern: Option<crate::schema::ir::CompiledNumberPattern>,
    /// Resolved `dfdl:textNumberCheckPolicy` (`Lax` by default, or `Strict`).
    pub text_number_check_policy: TextNumberCheckPolicy,
    /// Resolved `dfdl:textNumberJustification` (`Left`, `Right`, or `Center`; defaults to `Right`).
    pub text_number_justification: TextJustification,
    /// Decoded `dfdl:textNumberPadCharacter` string (with DFDL character entities expanded), if set.
    pub text_number_pad_character: Option<String>,
    /// Resolved numeric radix from `dfdl:textStandardBase` (`2`, `8`, `10`, or `16`; defaults to `10`).
    pub text_standard_base: u32,
    /// Resolved `dfdl:textStandardDecimalSeparator` as a constant or runtime expression.
    /// Defaults to `"."`, or `""` when omitted and `textStandardGroupingSeparator` is `"."`.
    pub text_standard_decimal_separator_prop: DfdlProp<String>,
    /// `true` if `dfdl:textStandardDecimalSeparator` was explicitly present in the property store
    /// or its parent chain; `false` when the synthetic default was used.
    pub text_standard_decimal_separator_explicit: bool,
    /// Resolved `dfdl:textStandardGroupingSeparator` as a constant or runtime expression (defaults to `","`).
    pub text_standard_grouping_separator_prop: DfdlProp<String>,
    /// `true` if `dfdl:textStandardGroupingSeparator` was explicitly present in the property store
    /// or its parent chain; `false` when the synthetic `","` default was used.
    pub text_standard_grouping_separator_explicit: bool,
    /// Optional `dfdl:textStandardExponentRep` as a constant (entity-decoded) or runtime expression.
    /// Preserves an explicit empty string as `Some(DfdlProp::constant(""))`.
    pub text_standard_exponent_rep_prop: Option<DfdlProp<String>>,
    /// Decoded `dfdl:textStandardNaNRep` string, if defined (guaranteed non-empty when `Some`).
    pub text_standard_nan_rep: Option<String>,
    /// Decoded `dfdl:textStandardInfinityRep` string, if defined (guaranteed non-empty when `Some`).
    pub text_standard_infinity_rep: Option<String>,
    /// Raw (unsplit, un-decoded) `dfdl:textStandardZeroRep` property string, if defined.
    pub text_standard_zero_rep: Option<String>,
    /// Resolved `dfdl:textNumberRoundingMode` (defaults to `RoundHalfEven`).
    pub text_number_rounding_mode: TextNumberRoundingMode,
    /// `true` when `dfdl:textNumberRounding` is `"explicit"`, `false` when `"pattern"` (default).
    pub text_number_rounding_explicit: bool,
    /// Non-negative finite float string for `dfdl:textNumberRoundingIncrement` when rounding is
    /// `"explicit"`; `None` when `dfdl:textNumberRounding` is `"pattern"`.
    pub text_number_rounding_increment: Option<String>,
    /// Resolved `dfdl:textZonedSignStyle` for zoned decimal overpunching (defaults to `AsciiStandard`).
    pub text_zoned_sign_style: TextZonedSignStyle,
}

/// Resolves DFDL §13.5 `decimalSigned` and §13.6 text number representation, pattern,
/// rounding, separator, special-value, and zoned sign properties.
///
/// Looks up each property on `store` (falling back to `parent` and spec defaults), decodes DFDL
/// character entities where applicable, compiles and validates `textNumberPattern`, and runs
/// compile-time distinctness validation for `textNumberRep="standard"`.
///
/// # Arguments
///
/// - `store`: Local `PropertyStore` for the schema component being resolved.
/// - `parent`: Optional lexical parent `PropertyStore` used for inherited property lookup.
///
/// # Returns
///
/// A populated `NumberTextProps` containing both static resolved values and any deferred
/// `DfdlProp<String>` runtime expressions.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when:
/// - Enumerated properties (`textStandardBase`, `textNumberJustification`, `textNumberRoundingMode`,
///   `textNumberRounding`, `textNumberCheckPolicy`, `decimalSigned`, `textNumberRep`,
///   `textZonedSignStyle`) contain unsupported values.
/// - `textNumberRounding="explicit"` omits `textNumberRoundingIncrement` or provides a non-finite
///   or negative increment.
/// - `textStandardDecimalSeparator` or `textStandardGroupingSeparator` is empty or decodes to
///   more or fewer than one Unicode scalar value.
/// - `textNumberPattern` fails syntax/semantic compilation, or requires a decimal separator or
///   exponent when `textStandardDecimalSeparator` was omitted and cleared due to a `"."` grouping
///   separator.
/// - `textStandardNaNRep` or `textStandardInfinityRep` decodes to an empty string.
/// - Under `textNumberRep="standard"`, any two explicitly specified distinctness-checked
///   properties collide (accounting for `ignoreCase`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub(super) fn resolve_number_text(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<NumberTextProps> {
    // DFDL §13.6.2: `textStandardBase` restricts standard text numbers to base 2, 8, 10, or 16.
    // Any other radix (including negative, 0, or arbitrary bases) is a Schema Definition Error.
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

    // Delegate justification parsing to the shared §13.2 text helper; numbers default to right-aligned.
    let tnj_str = store.resolve_property(parent, "textNumberJustification", "right");
    let text_number_justification = parse_justification("textNumberJustification", tnj_str)?;

    // DFDL §13.6: Map all eight ICU/DFDL rounding mode identifiers, defaulting to half-even.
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
    // Resolve whether rounding precision is driven by `textNumberPattern` or an explicit increment.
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
    // When `textNumberRounding='explicit'`, `textNumberRoundingIncrement` is mandatory and validated.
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
        // `is_finite()` rejects `"NaN"`, `"inf"`, and `"-inf"` which `f64::parse` otherwise accepts.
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
        // Explicit increment is unused when `textNumberRounding='pattern'`.
        None
    };

    // DFDL §13.6: `strict` enforces exact pattern matching; `lax` (default) allows lenient parsing.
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

    // Capture raw pattern string first; compilation is deferred until separator explicitness is known.
    let text_number_pattern = store
        .get_property_or_inherited(PropertyKey::TextNumberPattern, parent)
        .map(String::from);

    // Shared validator for single-character separator properties (`textStandardGroupingSeparator`
    // and `textStandardDecimalSeparator`), supporting both literal entity strings and expressions.
    // Character count is checked *after* decoding DFDL character entities (e.g., `%SP;` -> `" "`)
    // so multi-byte entity syntax that expands to one Unicode scalar is accepted.
    let resolve_single_char_sep =
        |prop_name: &str, sep: &str| -> DFDLResult<DfdlProp<String>> {
            // Reject empty property strings immediately before attempting expression parsing.
            if sep.is_empty() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Length of string must be exactly 1 character (cannot be empty) for {}",
                        prop_name
                    ),
                ));
            }
            // Parse as constant or DFDL expression; constants must decode to a single Unicode scalar.
            // Expressions bypass the literal closure and are validated at runtime per element.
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

    // Resolve grouping separator first because its value may suppress the default `.` decimal separator.
    let text_grp_sep_opt =
        store.get_property_or_inherited(PropertyKey::TextStandardGroupingSeparator, parent);
    let text_standard_grouping_separator_prop = match text_grp_sep_opt {
        Some(sep) => resolve_single_char_sep("textStandardGroupingSeparator", sep)?,
        None => DfdlProp::constant(String::from(",")),
    };

    // Resolve decimal separator, applying DFDL §13.6 collision-avoidance when omitted.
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

    // Resolve `textNumberRep` early so pattern compilation knows whether zoned decimal rules apply.
    // `decimal_sep_cleared` detects the §13.6 case where an omitted decimal separator lost its
    // synthetic `.` default because `textStandardGroupingSeparator` was set to `.`.
    let text_number_rep_str = store.resolve_property(parent, "textNumberRep", "standard");
    let decimal_sep_cleared = text_decimal_sep_opt.is_none()
        && text_standard_decimal_separator_prop
            .as_constant()
            .is_some_and(String::is_empty);
    // Compile `textNumberPattern` and verify required separator properties are defined.
    // Zoned decimals use virtual decimal points (`V`/`P`) instead of `textStandardDecimalSeparator`,
    // so only `standard` text numbers fail when a decimal/exponent pattern lacks a separator.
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
        // No `textNumberPattern` was present in scope; downstream defaults apply per XSD type.
        None
    };

    // Decode raw `textStandardExponentRep` for static distinctness checks (defaults to `"E"`).
    // Note: if `text_exp_sep_opt` is a DFDL expression (`{...}`), it is excluded from static
    // distinctness below and retained as an expression AST in `text_standard_exponent_rep_prop`.
    let text_exp_sep_opt =
        store.get_property_or_inherited(PropertyKey::TextStandardExponentRep, parent);
    let text_standard_exponent_rep_defaulted = match text_exp_sep_opt {
        Some(exp) => decode_dfdl_character_entities(exp),
        None => String::from("E"),
    };

    // DFDL §13.6.2: Decode `textStandardNaNRep` and reject empty strings when explicitly provided.
    // Entity decoding allows representations like `%SP;` while catching empty inputs like `""`.
    let nan_rep_prop_raw =
        store.get_property_or_inherited(PropertyKey::TextStandardNaNRep, parent);
    let text_standard_nan_rep = nan_rep_prop_raw.map(decode_dfdl_character_entities);
    if text_standard_nan_rep.as_deref().is_some_and(str::is_empty) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:textStandardNaNRep cannot be empty",
        ));
    }

    // DFDL §13.6.2: Decode `textStandardInfinityRep` and reject empty strings when explicitly provided.
    // Unlike separators, NaN and Infinity reps may be multi-character strings (e.g., `"INF"`).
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

    // Gather `ignoreCase` and `textStandardZeroRep` to run §13.6.2 distinctness checks for standard reps.
    let ignore_case = store.resolve_property(parent, PropertyKey::IgnoreCase, "no") == "yes";
    let text_standard_zero_rep_opt =
        store.get_property_or_inherited(PropertyKey::TextStandardZeroRep, parent);
    if text_number_rep_str == "standard" {
        // `textStandardZeroRep` is a DFDL String Literal List: split on whitespace and decode each token.
        let zero_rep_raw = text_standard_zero_rep_opt.unwrap_or("");
        let zero_reps: alloc::vec::Vec<String> = zero_rep_raw
            .split_whitespace()
            .map(decode_dfdl_character_entities)
            .filter(|s| !s.is_empty())
            .collect();

        // Only statically constant values participate in compile-time distinctness; runtime
        // expressions evaluate to `None` here and are re-validated per term evaluation.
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

    // Preserve `textStandardExponentRep` as `DfdlProp<String>`, keeping an explicit `""` distinct from `None`.
    // An explicit empty string disables exponent syntax on unparse/parse, whereas `None` lets the
    // runtime default to `"E"` when a pattern uses scientific notation.
    let text_standard_exponent_rep_prop = text_exp_sep_opt
        .map(|s| {
            if s.is_empty() {
                Ok(DfdlProp::constant(String::new()))
            } else {
                DfdlProp::parse_with(s, |raw| Ok(decode_dfdl_character_entities(raw)))
            }
        })
        .transpose()?;

    // DFDL §13.5: Resolve `decimalSigned` (`"yes"` default when omitted).
    // When `"no"`, negative values are forbidden on unparse and sign characters are not consumed.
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

    // Map `textNumberRep` string into its strongly typed IR enum (`standard` or `zoned`).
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

    // DFDL §13.6: Resolve zoned-decimal sign overpunching convention (defaults to `asciiStandard`).
    // Distinguishes EBCDIC-translated, CA-Realia, Tandem, and standard ASCII overpunch tables.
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

    // Assemble the resolved properties, decoding `textNumberPadCharacter` if present.
    // Explicitness flags (`*_explicit`) and raw `text_standard_zero_rep` are preserved so
    // runtime distinctness checks can distinguish user-supplied values from spec defaults.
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

/// Validates mutual distinctness across standard text number separators and special representations (§13.6.2).
///
/// Under `dfdl:textNumberRep="standard"`, DFDL requires that the character/string representations
/// assigned to `textStandardDecimalSeparator`, `textStandardGroupingSeparator`,
/// `textStandardExponentRep`, `textStandardNaNRep`, `textStandardInfinityRep`, and each entry of
/// `textStandardZeroRep` do not collide with one another. Comparisons ignore empty entries and
/// skip any pair where at least one side is an omitted synthetic default (`explicit == false`).
/// Multiple tokens originating from `textStandardZeroRep` share the same property name and are
/// not compared against each other.
///
/// # Arguments
///
/// - `dec_sep`: Optional `(value, is_explicit)` pair for `textStandardDecimalSeparator`.
/// - `grp_sep`: Optional `(value, is_explicit)` pair for `textStandardGroupingSeparator`.
/// - `exp_rep`: Optional `(value, is_explicit)` pair for `textStandardExponentRep`.
/// - `nan_rep`: Optional decoded `textStandardNaNRep` string (treated as explicit when `Some`).
/// - `inf_rep`: Optional decoded `textStandardInfinityRep` string (treated as explicit when `Some`).
/// - `zero_reps`: Slice of decoded, whitespace-split `textStandardZeroRep` tokens (each treated as explicit).
/// - `ignore_case`: Whether string equality uses DFDL `ignoreCase="yes"` semantics via `eq_ignore_case`.
///
/// # Returns
///
/// `Ok(())` if all explicitly specified, non-empty values across distinct property names are unique.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` naming the two colliding properties and the duplicate
/// value if any pair of distinct explicitly set properties matches.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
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
    // Collect `(property_name, value, is_explicit)` tuples for every non-empty candidate.
    // Empty values (such as a suppressed decimal separator or `textStandardExponentRep=""`)
    // carry no token on the wire and therefore cannot collide with another property.
    let mut vals: alloc::vec::Vec<(&str, &str, bool)> = alloc::vec::Vec::new();
    // Decimal separator: may carry `exp == false` when defaulted to `"."`.
    if let Some((v, exp)) = dec_sep {
        if !v.is_empty() {
            vals.push(("textStandardDecimalSeparator", v, exp));
        }
    }
    // Grouping separator: may carry `exp == false` when defaulted to `","`.
    if let Some((v, exp)) = grp_sep {
        if !v.is_empty() {
            vals.push(("textStandardGroupingSeparator", v, exp));
        }
    }
    // Exponent representation: may carry `exp == false` when defaulted to `"E"`.
    if let Some((v, exp)) = exp_rep {
        if !v.is_empty() {
            vals.push(("textStandardExponentRep", v, exp));
        }
    }
    // NaN representation has no implicit default, so any non-empty `Some` is explicit.
    if let Some(nan) = nan_rep {
        if !nan.is_empty() {
            vals.push(("textStandardNaNRep", nan, true));
        }
    }
    // Infinity representation has no implicit default, so any non-empty `Some` is explicit.
    if let Some(inf) = inf_rep {
        if !inf.is_empty() {
            vals.push(("textStandardInfinityRep", inf, true));
        }
    }
    // Push each zero-rep token individually so any token colliding with another property triggers an SDE.
    for zr in zero_reps {
        if !zr.is_empty() {
            vals.push(("textStandardZeroRep", zr.as_str(), true));
        }
    }

    // Check every unordered pair `(i, j)` with `i < j`.
    for (idx1, &(name1, val1, exp1)) in vals.iter().enumerate() {
        for &(name2, val2, exp2) in vals.iter().skip(idx1.saturating_add(1)) {
            // Do not collide any explicitly set property against an omitted synthetic default.
            if !exp1 || !exp2 {
                continue;
            }
            // Compare according to the term's `dfdl:ignoreCase` setting.
            let same = if ignore_case {
                crate::expr::properties::entities::eq_ignore_case(val1, val2)
            } else {
                val1 == val2
            };
            // Only flag collisions between different property names (skip multiple `textStandardZeroRep` entries).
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

/// Validates runtime distinctness for standard text numbers on a compiled SIR term when any
/// separator or exponent property is driven by a dynamic DFDL expression (§13.6.2).
///
/// Called by the text scalar parser and unparser after evaluating runtime expressions for
/// `textStandardDecimalSeparator`, `textStandardGroupingSeparator`, and `textStandardExponentRep`.
/// If the term has no text format or none of those three properties has an expression AST in
/// `schema`, this function returns `Ok(())` immediately without redundant work.
///
/// # Arguments
///
/// - `schema`: Compiled `SemanticSchema` holding `ExprOrigin::DynamicProperty` AST metadata.
/// - `term`: The `SemanticTerm` currently being parsed or unparsed.
/// - `dec_sep`: Evaluated runtime `(value, is_explicit)` for `textStandardDecimalSeparator`, if available.
/// - `grp_sep`: Evaluated runtime `(value, is_explicit)` for `textStandardGroupingSeparator`, if available.
/// - `exp_rep`: Evaluated runtime `textStandardExponentRep` string, or `None` to fall back to `"E"`.
///
/// # Returns
///
/// `Ok(())` when the term is non-text, non-standard, has no dynamic separator/exponent
/// expressions, or passes distinctness validation.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::SchemaDefinition` from `validate_text_standard_distinctness` if
/// the evaluated runtime values collide with each other or with static `NaN`/`Infinity`/`Zero` reps.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
pub(crate) fn validate_runtime_text_standard_distinctness_for_term(
    schema: &crate::schema::semantic::SemanticSchema,
    term: &crate::schema::semantic::SemanticTerm,
    dec_sep: Option<(&str, bool)>,
    grp_sep: Option<(&str, bool)>,
    exp_rep: Option<&str>,
) -> DFDLResult<()> {
    use crate::schema::semantic::ExprOrigin;
    // Non-text terms (e.g., binary or structural items) have no text-number properties to validate.
    let Some(tf) = term.text_format(schema) else {
        return Ok(());
    };
    // Only re-check at runtime if at least one of the three expression-capable properties is dynamic.
    let has_dyn = schema
        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardDecimalSeparator"))
        .is_some()
        || schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardGroupingSeparator"))
            .is_some()
        || schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardExponentRep"))
            .is_some();
    // Delegate to the pure core helper using the term's resolved static reps and case sensitivity.
    // `NaN`, `Infinity`, and `ZeroRep` are static string-literal properties on `tf` and do not
    // require runtime re-evaluation, whereas `dec_sep`, `grp_sep`, and `exp_rep` come from callers.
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

/// Core runtime distinctness check decoupled from `SemanticSchema` / `SemanticTerm` lookups.
///
/// Short-circuits unless `has_dyn` is `true` and `text_number_rep` is `TextNumberRep::Standard`.
/// Splits and entity-decodes `text_standard_zero_rep`, applies the `"E"` default when `exp_rep`
/// is `None`, and forwards all candidates to `validate_text_standard_distinctness`.
///
/// # Arguments
///
/// - `has_dyn`: Whether any separator or exponent property on the term is a dynamic expression.
/// - `text_number_rep`: Resolved `TextNumberRep` (`Standard` vs `Zoned`).
/// - `text_standard_zero_rep`: Optional raw `textStandardZeroRep` property string.
/// - `exp_is_explicit`: Whether `textStandardExponentRep` was explicitly specified on the term.
/// - `text_standard_nan_rep`: Optional entity-decoded `textStandardNaNRep`.
/// - `text_standard_infinity_rep`: Optional entity-decoded `textStandardInfinityRep`.
/// - `ignore_case`: Whether comparisons follow `dfdl:ignoreCase="yes"`.
/// - `dec_sep`: Evaluated runtime `(value, is_explicit)` for `textStandardDecimalSeparator`.
/// - `grp_sep`: Evaluated runtime `(value, is_explicit)` for `textStandardGroupingSeparator`.
/// - `exp_rep`: Evaluated runtime `textStandardExponentRep` string, if present.
///
/// # Returns
///
/// `Ok(())` when validation is skipped or all explicit values are distinct.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `validate_text_standard_distinctness` detects a
/// collision.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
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
    // Skip validation for purely static terms (already checked at compile time) or zoned numbers.
    if !has_dyn || text_number_rep != TextNumberRep::Standard {
        return Ok(());
    }
    // Expand whitespace-separated zero-rep list items and decode any DFDL character entities.
    let zero_reps: alloc::vec::Vec<String> = text_standard_zero_rep
        .map(|r| {
            r.split_whitespace()
                .map(decode_dfdl_character_entities)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    // Use `"E"` when exponent representation is omitted; explicitness follows `exp_is_explicit`.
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
