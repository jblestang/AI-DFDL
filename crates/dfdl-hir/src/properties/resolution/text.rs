//! DFDL §13.2–§13.3: Properties Common to All Simple Types with Text Representation,
//! `dfdl:escapeScheme` (§13.2.1), and Bidirectional Support (§13.3).
//!
//! # Architecture Role
//!
//! Compiles text trimming/padding rules, minimum output length, bidirectional
//! metadata, and `dfdl:escapeScheme` definitions from a `PropertyStore` (with
//! optional parent inheritance) into `TextCommonProps`. Also exports the shared
//! `parse_justification` helper used across type-specific resolvers (`string`,
//! `number_text`, `boolean`, and `calendar`).
//!
//! # Key Invariants
//!
//! - `textBidi="yes"` is rejected with `DFDLErrorKind::SchemaDefinition` because
//!   bidirectional visual reordering is not yet implemented, while auxiliary
//!   `textBidi*` attributes are preserved in `TextBidiProperties` for schema
//!   introspection.
//! - Setting `escapeSchemeRef=""` explicitly clears any inherited escape scheme
//!   so `escape_scheme` resolves to `None`.
//! - When an escape scheme is active, `escapeCharacter` and
//!   `escapeEscapeCharacter` support both static DFDL character entities and
//!   runtime `{ expr }` expressions (compiled to `ExprAst`), whereas
//!   `escapeBlockStart` and `escapeBlockEnd` are static string literals.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Character Entities)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:escapeScheme` Annotation)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Properties Common to Text Representation)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes and Padding/Trimming)
//! - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Properties Specific to Bidirectional Text)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)

use alloc::vec::Vec;

use crate::ir::{
    CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock,
    TextJustification, TextPadKind, TextTrimKind,
};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::super::entities::decode_dfdl_character_entities;
use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Shared parser for DFDL text justification properties (§13.2, §13.4, §13.6, §13.9, §13.11).
///
/// Maps the normative enumeration `"left"`, `"right"`, or `"center"` onto
/// `TextJustification` for string, number, boolean, and calendar text properties.
///
/// # Arguments
///
/// * `prop_name` - DFDL property name included in the error diagnostic if validation fails.
/// * `val_str` - Resolved raw property string to validate.
///
/// # Returns
///
/// `Ok(TextJustification)` corresponding to `val_str`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `val_str` is not one of
/// `"left"`, `"right"`, or `"center"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Justification Semantics)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`textStringJustification`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberJustification`)
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`textBooleanJustification`)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`textCalendarJustification`)
pub(super) fn parse_justification(prop_name: &str, val_str: &str) -> DFDLResult<TextJustification> {
    // Match exact normative lowercase tokens defined by the DFDL specification.
    match val_str {
        // Left-aligned content: trailing pad characters appear on the right.
        "left" => Ok(TextJustification::Left),
        // Right-aligned content: leading pad characters appear on the left.
        "right" => Ok(TextJustification::Right),
        // Centered content: pad characters are distributed on both sides.
        "center" => Ok(TextJustification::Center),
        _ => {
            // Surface the offending property name and value as a Schema Definition Error.
            let msg = alloc::format!("Invalid {} property: {}", prop_name, val_str);
            Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ))
        }
    }
}

/// Intermediate resolved properties for DFDL §13.2–§13.3 common text framing,
/// escape schemes, and bidirectional metadata.
///
/// Consumed by `resolution::resolve_properties` to populate `ResolvedProperties`
/// and its cold-storage extension fields.
pub(super) struct TextCommonProps {
    /// Whether pad characters are trimmed from text representations during parsing
    /// (`dfdl:textTrimKind`: `None` or `PadChar`, default `None`).
    pub text_trim_kind: TextTrimKind,
    /// Whether pad characters are inserted to reach target length during unparsing
    /// (`dfdl:textPadKind`: `None` or `PadChar`, default `None`).
    pub text_pad_kind: TextPadKind,
    /// Minimum output length in characters (or bytes depending on `lengthUnits`)
    /// enforced when unparsing padded text values (`dfdl:textOutputMinLength`; `0` if unset).
    pub text_output_min_length: usize,
    /// Compiled `dfdl:escapeScheme` configuration, or `None` if no escape scheme
    /// applies or `escapeSchemeRef=""` explicitly disables it.
    pub escape_scheme: Option<CompiledEscapeScheme>,
    /// Raw QName reference string from `dfdl:escapeSchemeRef`, retained for
    /// provenance and resolution diagnostics (`Some("")` indicates explicit none).
    pub escape_scheme_ref: Option<alloc::string::String>,
    /// Optional boxed bidirectional text attributes (`dfdl:textBidi*`), allocated
    /// only when at least one auxiliary bidi property is present.
    pub text_bidi: Option<alloc::boxed::Box<crate::ir::TextBidiProperties>>,
}

/// Resolves DFDL §13.3 `textBidi` validation and metadata, §13.2 `textTrimKind` /
/// `textPadKind` / `textOutputMinLength`, and §13.2.1 `escapeScheme` compilation.
///
/// Properties are resolved from `store` with inherited fallback to `parent` and
/// normalized against Compat-mode fallbacks (DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`). Both static character entities and dynamic
/// `{ expr }` escape character expressions are compiled and validated.
///
/// # Arguments
///
/// * `store` - Local `PropertyStore` of the component being compiled.
/// * `parent` - Optional parent or default format `PropertyStore`.
///
/// # Returns
///
/// `Ok(TextCommonProps)` containing the validated trimming/padding enums,
/// minimum output length, optional `CompiledEscapeScheme`, `escapeSchemeRef`,
/// and cold-boxed `TextBidiProperties`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when:
/// - `textBidi` is `"yes"` (unsupported) or any value other than `"yes"`/`"no"`.
/// - `textTrimKind` or `textPadKind` is not `"none"` or `"padChar"`.
/// - `textOutputMinLength` is not a valid non-negative integer (`usize`).
/// - `escapeBlockStart` is defined without `escapeKind`.
/// - `escapeKind`, `escapeCharacterPolicy`, or `generateEscapeBlock` holds an invalid enum value.
/// - `escapeCharacter` or `escapeEscapeCharacter` has an unterminated `{` or invalid XPath expression.
/// - An explicitly declared `escapeKind` lacks its required non-empty `escapeCharacter` or
///   `escapeBlockStart`/`escapeBlockEnd` properties.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Character Entity Decoding)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:escapeScheme`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Common Properties)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes & Padding)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Bidirectional Text Properties)
pub(super) fn resolve_text_common(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<TextCommonProps> {
    // Stage 1 (§13.3): Validate `dfdl:textBidi` (Compat-mode fallback `"no"`; required under `StrictDfdl10`).
    // Bidirectional text reordering is unsupported, so `"yes"` fails fast at compile time.
    let text_bidi = store.resolve_property(parent, "textBidi", "no");
    match text_bidi {
        // Standard logical-order text requires no bidirectional transformation.
        "no" => {}
        // Explicit `"yes"` is rejected rather than silently ignored to prevent silent data corruption.
        "yes" => {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: textBidi='yes' is not supported",
            ));
        }
        other => {
            // Reject any token outside the boolean `"yes"`/`"no"` domain.
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'textBidi'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    }

    // Stage 2 (§13.2): Resolve `dfdl:textTrimKind` (default `"none"`).
    let ttk_str = store.resolve_property(parent, "textTrimKind", "none");
    let text_trim_kind = match ttk_str {
        // Preserve leading/trailing pad characters verbatim during parsing.
        "none" => TextTrimKind::None,
        // Strip leading/trailing pad characters according to element justification.
        "padChar" => TextTrimKind::PadChar,
        _ => {
            // Invalid trim mode cannot be handled during parsing; emit Schema Definition Error.
            let msg = alloc::format!(
                "Schema Definition Error: Invalid textTrimKind property: {}",
                ttk_str
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Stage 3 (§13.2): Resolve `dfdl:textPadKind` (default `"none"`).
    let text_pad_kind = {
        let s = store.resolve_property(parent, PropertyKey::TextPadKind, "none");
        match s {
            // Emit unparsed values without inserting padding characters.
            "none" => TextPadKind::None,
            // Pad unparsed values up to target/min length using the type's pad character.
            "padChar" => TextPadKind::PadChar,
            _ => {
                // Invalid pad mode cannot be handled during unparsing; emit Schema Definition Error.
                let msg = alloc::format!("Invalid textPadKind property: {}", s);
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }
    };

    // Stage 4 (§13.2.1): Resolve `dfdl:textOutputMinLength` independently from XSD `minLength`/`length` facets.
    let text_output_min_length =
        match store.get_property_or_inherited(PropertyKey::TextOutputMinLength, parent) {
            Some(raw) => raw.trim().parse::<usize>().map_err(|_| {
                // Non-integer or negative values violate xs:nonNegativeInteger domain.
                dfdl_types::error::DFDLError::sde(
                    dfdl_types::SdeKind::InvalidFacetRestriction,
                    &alloc::format!(
                        "Schema Definition Error: Invalid textOutputMinLength value: {}",
                        raw
                    ),
                )
            })?,
            // Absence of `textOutputMinLength` defaults to 0 (no minimum padding length enforced).
            None => 0,
        };

    // Stage 5 (§13.3): Collect auxiliary `textBidi*` attributes into cold-boxed storage only when present.
    let text_bidi_props = {
        // Helper to fetch an optional inherited bidi property and own it as `String`.
        let get_opt = |k: PropertyKey| -> Option<alloc::string::String> {
            store
                .get_property_or_inherited(k, parent)
                .map(alloc::string::String::from)
        };
        // Resolve each optional §13.3 bidirectional attribute independently.
        let text_ordering = get_opt(PropertyKey::TextBidiTextOrdering);
        let orientation = get_opt(PropertyKey::TextBidiOrientation);
        let symmetric = get_opt(PropertyKey::TextBidiSymmetric);
        let text_shaped = get_opt(PropertyKey::TextBidiTextShaped);
        let numeral_shapes = get_opt(PropertyKey::TextBidiNumeralShapes);
        // Box `TextBidiProperties` only if at least one bidi attribute is defined to avoid heap allocation in the common case.
        if text_ordering.is_some()
            || orientation.is_some()
            || symmetric.is_some()
            || text_shaped.is_some()
            || numeral_shapes.is_some()
        {
            // At least one auxiliary bidi property was present; box into cold storage.
            Some(alloc::boxed::Box::new(crate::ir::TextBidiProperties {
                text_ordering,
                orientation,
                symmetric,
                text_shaped,
                numeral_shapes,
            }))
        } else {
            // Keep `text_bidi` as `None` when no `textBidi*` properties are set.
            None
        }
    };

    // Stage 6 (§13.2.1): Resolve `dfdl:escapeSchemeRef` and compile any inline/merged escape scheme.
    let escape_scheme_ref = store
        .get_property_or_inherited(PropertyKey::EscapeSchemeRef, parent)
        .map(alloc::string::String::from);

    let escape_scheme = {
        let es_ref = escape_scheme_ref.as_deref();
        // Per DFDL §13.2.1, an explicit `escapeSchemeRef=""` overrides and disables any inherited escape scheme.
        if es_ref == Some("") {
            None
        } else {
            // Check whether any core escape-scheme property is in scope locally or via `parent`.
            let escape_kind_str = store.get_property_or_inherited(PropertyKey::EscapeKind, parent);
            let escape_char = store.get_property_or_inherited(PropertyKey::EscapeCharacter, parent);
            let escape_block_start =
                store.get_property_or_inherited(PropertyKey::EscapeBlockStart, parent);

            // Compile a `CompiledEscapeScheme` only if at least one escape scheme definition attribute is present.
            if escape_kind_str.is_some() || escape_char.is_some() || escape_block_start.is_some() {
                // Require explicit `escapeKind` whenever `escapeBlockStart` or `escapeCharacter` is defined (DFDL §13.2.1).
                if (escape_block_start.is_some() || escape_char.is_some())
                    && escape_kind_str.is_none()
                {
                    return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidEscapeScheme,
                        "Schema Definition Error: escapeKind must be specified in dfdl:escapeScheme",
                    ));
                }
                // Parse `dfdl:escapeKind`.
                let escape_kind = match escape_kind_str {
                    Some("escapeCharacter") | None => EscapeKind::EscapeCharacter,
                    // Block escaping delimited by `escapeBlockStart` and `escapeBlockEnd`.
                    Some("escapeBlock") => EscapeKind::EscapeBlock,
                    Some(other) => {
                        // Reject unrecognized `escapeKind` tokens at schema compile time.
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid value '{}' for property 'escapeKind'. Must be 'escapeCharacter' or 'escapeBlock'.",
                            other
                        );
                        return Err(DFDLError::sde(
                            dfdl_types::SdeKind::InvalidEscapeScheme,
                            &msg,
                        ));
                    }
                };
                // Closure distinguishing `{ expr }` runtime DFDL expressions from static character-entity literals
                // for `escapeCharacter` and `escapeEscapeCharacter`.
                let resolve_escape_char_or_expr = |raw: &str| -> DFDLResult<(
                    alloc::string::String,
                    Option<alloc::boxed::Box<dfdl_core::expr::ast::ExprAst>>,
                )> {
                    match dfdl_core::expr::PropertySyntax::parse(raw) {
                        dfdl_core::expr::PropertySyntax::Expression(body) => {
                            // Compile the inner XPath expression while retaining the raw `{ ... }` text for equality/diagnostics.
                            let ast = dfdl_core::expr::parse_expr(body)?;
                            Ok((
                                alloc::string::String::from(raw),
                                Some(alloc::boxed::Box::new(ast)),
                            ))
                        }
                        dfdl_core::expr::PropertySyntax::Literal(lit) => {
                            // Decode DFDL entities (e.g. `%NL;`, `%#x5C;`) for static character literals.
                            Ok((decode_dfdl_character_entities(lit), None))
                        }
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                            // Surface missing closing `}` as a syntax/schema error.
                            Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                                unterminated,
                            ))
                        }
                    }
                };
                // Resolve `dfdl:escapeCharacter` (optional static literal or compiled expression AST).
                let (escape_character, escape_character_ast) =
                    match escape_char.map(resolve_escape_char_or_expr).transpose()? {
                        // Propagate resolved string and optional expression AST.
                        Some((s, ast)) => (Some(s), ast),
                        // Property was omitted in both local and parent stores.
                        None => (None, None),
                    };
                // Resolve `dfdl:escapeEscapeCharacter`, treating an empty string as absent (`None`).
                let escape_escape_char_raw =
                    store.get_property_or_inherited(PropertyKey::EscapeEscapeCharacter, parent);
                let (escape_escape_character, escape_escape_character_ast) =
                    match escape_escape_char_raw
                        .map(resolve_escape_char_or_expr)
                        .transpose()?
                    {
                        // Non-empty literal or expression string enables escape-escape handling.
                        Some((s, ast)) if !s.is_empty() => (Some(s), ast),
                        // Empty (`""`) or absent property disables escape-escape handling.
                        _ => (None, None),
                    };
                // Decode `dfdl:escapeBlockStart` and `dfdl:escapeBlockEnd` as static DFDL string literals.
                let escape_block_start = escape_block_start.map(decode_dfdl_character_entities);
                let escape_block_end = store
                    .get_property_or_inherited(PropertyKey::EscapeBlockEnd, parent)
                    .map(decode_dfdl_character_entities);
                // When `escapeKind` is explicitly specified, enforce required non-empty properties for the chosen mode.
                if escape_kind_str.is_some() {
                    match escape_kind {
                        EscapeKind::EscapeCharacter => {
                            // Single-character escaping requires a non-empty `escapeCharacter`.
                            if escape_character.as_deref().is_none_or(str::is_empty) {
                                return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidEscapeScheme,
                                    "Schema Definition Error: escapeCharacter must be defined and non-empty when escapeKind='escapeCharacter'",
                                ));
                            }
                        }
                        EscapeKind::EscapeBlock => {
                            // Block escaping requires both `escapeBlockStart` and `escapeBlockEnd` to be non-empty.
                            if escape_block_start.as_deref().is_none_or(str::is_empty)
                                || escape_block_end.as_deref().is_none_or(str::is_empty)
                            {
                                return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidEscapeScheme,
                                    "Schema Definition Error: escapeBlockStart and escapeBlockEnd must be defined and non-empty when escapeKind='escapeBlock'",
                                ));
                            }
                        }
                    }
                }
                // Validate single-character length for static `escapeCharacter` and `escapeEscapeCharacter` (DFDL §13.2.1).
                if escape_character_ast.is_none() {
                    if let Some(ref ec) = escape_character {
                        if !ec.is_empty() && ec.chars().count() != 1 {
                            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidEscapeScheme,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:escapeCharacter must be a single character, found '{}'",
                                    ec
                                ),
                            ));
                        }
                    }
                }
                if escape_escape_character_ast.is_none() {
                    if let Some(ref eec) = escape_escape_character {
                        if eec.chars().count() != 1 {
                            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidEscapeScheme,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:escapeEscapeCharacter must be a single character, found '{}'",
                                    eec
                                ),
                            ));
                        }
                    }
                }
                // Parse `dfdl:extraEscapedCharacters` as a whitespace-separated list of single-character literals/entities.
                let mut extra_escaped_characters = Vec::new();
                if let Some(s) =
                    store.get_property_or_inherited(PropertyKey::ExtraEscapedCharacters, parent)
                {
                    for item in s.split_whitespace() {
                        let decoded = decode_dfdl_character_entities(item);
                        let mut chars = decoded.chars();
                        let Some(ch) = chars.next() else {
                            continue;
                        };
                        if chars.next().is_some() {
                            return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidEscapeScheme,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:extraEscapedCharacters token '{}' must be a single character",
                                    item
                                ),
                            ));
                        }
                        extra_escaped_characters.push(ch);
                    }
                }
                // Resolve `dfdl:escapeCharacterPolicy` (Compat-mode fallback `"all"`; required under `StrictDfdl10`).
                let escape_policy_str =
                    store.resolve_property(parent, PropertyKey::EscapeCharacterPolicy, "all");
                let escape_character_policy = match escape_policy_str {
                    // Escape every occurrence of `escapeCharacter` (and `escapeEscapeCharacter`).
                    "all" => EscapeCharacterPolicy::All,
                    // Escape `escapeCharacter` only when it precedes a delimiter or extra escaped char.
                    "delimiters" => EscapeCharacterPolicy::Delimiters,
                    other => {
                        // Reject unrecognized `escapeCharacterPolicy` tokens.
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid value '{}' for property 'escapeCharacterPolicy'. Must be 'all' or 'delimiters'.",
                            other
                        );
                        return Err(DFDLError::sde(
                            dfdl_types::SdeKind::InvalidEscapeScheme,
                            &msg,
                        ));
                    }
                };
                // Resolve `dfdl:generateEscapeBlock` (Compat-mode fallback `"whenNeeded"`; required under `StrictDfdl10`).
                let gen_block_str =
                    store.resolve_property(parent, PropertyKey::GenerateEscapeBlock, "whenNeeded");
                let generate_escape_block = match gen_block_str {
                    // Always wrap unparsed content in `escapeBlockStart`..`escapeBlockEnd`.
                    "always" => GenerateEscapeBlock::Always,
                    // Wrap content only when delimiters, `escapeBlockStart`, or extra escaped chars appear.
                    "whenNeeded" => GenerateEscapeBlock::WhenNeeded,
                    other => {
                        // Reject unrecognized `generateEscapeBlock` tokens.
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid value '{}' for property 'generateEscapeBlock'. Must be 'always' or 'whenNeeded'.",
                            other
                        );
                        return Err(DFDLError::sde(
                            dfdl_types::SdeKind::InvalidEscapeScheme,
                            &msg,
                        ));
                    }
                };
                // Assemble the immutable compiled escape scheme IR node.
                Some(CompiledEscapeScheme {
                    escape_kind,
                    escape_character_policy,
                    escape_character,
                    escape_character_ast,
                    escape_escape_character,
                    escape_escape_character_ast,
                    escape_block_start,
                    escape_block_end,
                    extra_escaped_characters,
                    generate_escape_block,
                })
            } else {
                // No escape scheme attributes are present in scope.
                None
            }
        }
    };

    // Return the resolved §13.2–§13.3 intermediate bundle.
    Ok(TextCommonProps {
        text_trim_kind,
        text_pad_kind,
        text_output_min_length,
        escape_scheme,
        escape_scheme_ref,
        text_bidi: text_bidi_props,
    })
}
