//! Post-resolution text number and zoned numeric checks.
//!
//! # Architecture Role
//!
//! Invoked by `SchemaCompiler::validate_binary_and_text_resolved` during element
//! lowering after property inheritance (`elem_scope`) and `ResolvedProperties`
//! construction are complete. Enforces DFDL schema definition rules that depend on
//! the combination of resolved `dfdl:representation`, `dfdl:textNumberRep`, encoding,
//! XSD simple type, and numeric formatting/rounding properties.
//!
//! # Validation Scope & Invariants
//!
//! 1. **Zoned text numbers (`textNumberRep="zoned"`, `representation="text"`)**:
//!    - Rejects non-numeric simple types when `textNumberRep="zoned"` is directly
//!      authored on the element (inherited defaults on non-numeric elements are ignored).
//!    - Requires an 8-bit fixed-width character encoding (rejects sub-byte encodings
//!      and UTF-16/UTF-32 variants).
//!    - Requires a leading or trailing `+` sign specifier in non-empty
//!      `textNumberPattern` for signed numeric types, and for unsigned integer types
//!      when `textNumberCheckPolicy="lax"`.
//! 2. **Standard text numbers (`textNumberRep="standard"`, `representation="text"`, non-`inputValueCalc`)**:
//!    - Validates presence of `textStandardDecimalSeparator` for floating/decimal
//!      types and for integer types whose pattern includes `.`, `@`, or `E`.
//!    - Validates presence of `textStandardExponentRep` for `Float`/`Double` and for
//!      numeric types with an unquoted `E` exponent marker in `textNumberPattern`.
//!    - Validates non-empty `textStandardInfinityRep` and `textStandardNaNRep` on
//!      `Float` and `Double`.
//!    - Validates that an explicit `textNumberRoundingIncrement` parses as a finite,
//!      non-negative `f64` when rounding is active (`!= RoundUnnecessary`).
//!
//! # Edge Cases & Ordering
//!
//! - **Complex and binary elements**: Complex elements (`CompiledType::Complex`) and
//!   binary-represented elements (`Representation::Binary`) pass through as no-ops.
//! - **Direct vs. inherited `textNumberRep="zoned"`**: On non-numeric simple elements,
//!   zoned validation checks `elem.properties` directly so that an inherited schema-level
//!   format default does not falsely fail strings, booleans, or hexBinary siblings.
//! - **Computed elements (`inputValueCalc`)**: Phase 2 skips elements with
//!   `input_value_calc_prop.is_some()` because they carry no physical text representation.
//! - **Empty-string vs. missing checks**: `textStandardDecimalSeparator`,
//!   `textStandardInfinityRep`, and `textStandardNaNRep` reject both `None` and `Some("")`,
//!   whereas `textStandardExponentRep` rejects only `None` (allowing an explicit empty
//!   exponent token if configured).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple type taxonomy)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Character encodings)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Numeric representation properties)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text representation properties)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Standard text number properties)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern` syntax)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Text number rounding)
//! - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Zoned text numbers)

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

impl SchemaCompiler<'_> {
    /// Validates resolved text-number and zoned-numeric DFDL properties on a lowered element.
    ///
    /// Inspects the element's resolved `representation`, `textNumberRep`, character encoding,
    /// `compiled_type`, and text numeric formatting/rounding properties to catch static
    /// schema definition errors before IR emission.
    ///
    /// # Arguments
    ///
    /// * `elem` - Element AST node providing `elem.name.local_name` for diagnostics and
    ///   `elem.properties` to distinguish directly authored `textNumberRep="zoned"` from
    ///   inherited scope defaults.
    /// * `args` - Bundled `ResolvedValidationArgs` from which `elem_scope` (effective
    ///   inherited `PropertyScope`) and `compiled_type` (resolved `CompiledType`) are read.
    /// * `resolved_props` - Fully resolved `ResolvedProperties` IR structure containing
    ///   `representation`, `encoding`, `input_value_calc_prop`, and rounding metadata.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when the element is complex, binary-represented, or satisfies all
    /// applicable zoned and standard text-number invariants.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when:
    /// - `textNumberRep="zoned"` is directly set on a non-numeric simple element.
    /// - `textNumberRep="zoned"` is used with a sub-byte or multi-byte (UTF-16/UTF-32) encoding.
    /// - A zoned signed numeric element (or lax-policy zoned unsigned integer) has a non-empty
    ///   `textNumberPattern` lacking a leading or trailing `+`.
    /// - A standard text numeric element lacks a required `textStandardDecimalSeparator`,
    ///   `textStandardExponentRep`, `textStandardInfinityRep`, or `textStandardNaNRep`.
    /// - An explicit `textNumberRoundingIncrement` with an active rounding mode does not
    ///   parse as a finite, non-negative `f64`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171)
    pub(super) fn validate_text_numbers_resolved(
        &self,
        elem: &XsdElement,
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        // Extract the inherited property scope and resolved simple/complex type.
        let crate::compiler::lower::element::ResolvedValidationArgs {
            elem_scope,
            compiled_type,
            ..
        } = *args;
        // Default textNumberRep to "standard" per DFDL 1.0 when unspecified in scope.
        let text_number_rep = elem_scope
            .get_property(PropertyKey::TextNumberRep)
            .unwrap_or("standard");
        // --- Phase 1: Zoned text number validation (DFDL 1.0 §13.9) ---
        if text_number_rep == "zoned"
            && resolved_props.representation == dfdl_core::schema::types::Representation::Text
        {
            // Zoned constraints apply only to simple-typed elements.
            if let CompiledType::Simple(ref st) = compiled_type {
                if !st.is_numeric() {
                    // Only flag non-numeric types when `textNumberRep="zoned"` was
                    // explicitly placed on this element, not inherited from an enclosing format.
                    if elem.properties.get_property("textNumberRep") == Some("zoned") {
                        // Format a contextual error naming the offending simple type and element.
                        let msg = alloc::format!(
                            "Schema Definition Error: textNumberRep='zoned' is not allowed for simple type '{:?}' on element '{}'",
                            st,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                } else {
                    // Zoned overpunch embeds the sign in a single 8-bit character unit;
                    // reject sub-byte encodings (< 8 bits/char) and 16/32-bit UTF encodings.
                    if resolved_props.encoding.is_sub_byte()
                        || matches!(
                            resolved_props.encoding,
                            dfdl_core::encoding::EncodingKind::Utf16Be
                                | dfdl_core::encoding::EncodingKind::Utf16Le
                                | dfdl_core::encoding::EncodingKind::Utf32Be
                                | dfdl_core::encoding::EncodingKind::Utf32Le
                        )
                    {
                        // Report the incompatible resolved encoding and element name.
                        let msg = alloc::format!(
                            "Schema Definition Error: textNumberRep='zoned' requires an 8-bit fixed-width encoding, not '{}' on element '{}'",
                            resolved_props.encoding, elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    // Verify zoned sign placement in `textNumberPattern`: the '+' marker
                    // identifies which end (leading or trailing digit) carries the overpunched sign.
                    match st {
                        // Signed decimal and signed integer types require '+' at either end
                        // whenever a non-empty pattern is specified.
                        dfdl_core::infoset::DfdlSimpleType::Decimal
                        | dfdl_core::infoset::DfdlSimpleType::Integer
                        | dfdl_core::infoset::DfdlSimpleType::Long
                        | dfdl_core::infoset::DfdlSimpleType::Int
                        | dfdl_core::infoset::DfdlSimpleType::Short
                        | dfdl_core::infoset::DfdlSimpleType::Byte => {
                            let pat = elem_scope
                                .get_property(PropertyKey::TextNumberPattern)
                                .unwrap_or("");
                            // Reject non-empty signed zoned patterns missing leading/trailing '+'.
                            if !pat.is_empty() && !pat.starts_with('+') && !pat.ends_with('+') {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for signed numbers with textNumberRep='zoned'",
                                ));
                            }
                        }
                        // Unsigned integer types only require the '+' sign position marker
                        // under `textNumberCheckPolicy="lax"`, where explicit sign characters are allowed.
                        dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {
                            let pat = elem_scope
                                .get_property(PropertyKey::TextNumberPattern)
                                .unwrap_or("");
                            // Read resolved `textNumberCheckPolicy` directly so default matches `dfdl-core` (`"lax"`).
                            let is_lax = resolved_props.text_number_check_policy
                                == dfdl_core::schema::types::TextNumberCheckPolicy::Lax;
                            // Under strict policy unsigned numbers cannot carry a sign; under lax, '+' is required if patterned.
                            if is_lax && !pat.is_empty() && !pat.starts_with('+') && !pat.ends_with('+') {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned'",
                                ));
                            }
                        }
                        // Float/Double and other simple types have no zoned '+' pattern rule here.
                        _ => {}
                    }
                }
            }
        }

        // --- Phase 2: Standard text number validation (DFDL 1.0 §13.6) ---
        // Skip computed elements (`inputValueCalc`) since they have no physical text representation.
        if resolved_props.representation == dfdl_core::schema::types::Representation::Text
            && resolved_props.input_value_calc_prop.is_none()
            && text_number_rep == "standard"
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                // Determine whether `textStandardDecimalSeparator` is required:
                // always for Decimal/Float/Double, and for integer types whenever the
                // pattern uses decimal (`.`), significant-digit (`@`), or exponent (`E`) syntax.
                let requires_decimal_sep = match st {
                    dfdl_core::infoset::DfdlSimpleType::Decimal
                    | dfdl_core::infoset::DfdlSimpleType::Float
                    | dfdl_core::infoset::DfdlSimpleType::Double => true,
                    dfdl_core::infoset::DfdlSimpleType::Integer
                    | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                    | dfdl_core::infoset::DfdlSimpleType::Long
                    | dfdl_core::infoset::DfdlSimpleType::Int
                    | dfdl_core::infoset::DfdlSimpleType::Short
                    | dfdl_core::infoset::DfdlSimpleType::Byte
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {
                        let pat = elem_scope
                            .get_property(PropertyKey::TextNumberPattern)
                            .unwrap_or("");
                        // Integer patterns containing '.', '@', or 'E' can format/parse fractional or scaled digits.
                        pat.contains('.') || pat.contains('@') || pat.contains('E')
                    }
                    _ => false,
                };
                // Enforce a defined, non-empty decimal separator when required.
                if requires_decimal_sep {
                    let dec_sep = elem_scope.get_property(PropertyKey::TextStandardDecimalSeparator);
                    // Both missing (`None`) and empty (`Some("")`) separators fail parsing/unparsing.
                    if dec_sep.is_none_or(|s| s.is_empty()) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Property textStandardDecimalSeparator is not defined for element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }

                // Scan `textNumberPattern` for an unquoted `'E'` exponent specifier.
                // Single quotes delimit literal text; doubled `''` inside quotes represents
                // a literal apostrophe and must not toggle `in_q`.
                let pat = elem_scope
                    .get_property(PropertyKey::TextNumberPattern)
                    .unwrap_or("");
                let pat_has_exp = {
                    // Track whether the scanner is currently inside single-quoted literal text.
                    let mut in_q = false;
                    let mut found = false;
                    let mut it = pat.chars().peekable();
                    while let Some(c) = it.next() {
                        if c == '\'' {
                            // Consume escaped `''` inside a quoted literal without exiting quote mode.
                            if in_q && it.peek() == Some(&'\'') {
                                let _ = it.next();
                            } else {
                                // Toggle literal-quote state on an unescaped single quote.
                                in_q = !in_q;
                            }
                        } else if !in_q && c == 'E' {
                            // Found an unquoted exponent pattern symbol; no need to scan further.
                            found = true;
                            break;
                        }
                    }
                    found
                };
                // Require `textStandardExponentRep` for IEEE floats/doubles (even without explicit 'E')
                // and for any numeric simple type whose pattern uses an unquoted 'E'.
                let requires_exp_rep = matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Float
                        | dfdl_core::infoset::DfdlSimpleType::Double
                ) || (st.is_numeric() && pat_has_exp);
                if requires_exp_rep {
                    let exp_rep = elem_scope.get_property(PropertyKey::TextStandardExponentRep);
                    // Fail only when absent (`None`); an explicit empty string is permitted here.
                    if exp_rep.is_none() {
                        let msg =
                            "Schema Definition Error: Property textStandardExponentRep is not defined.";
                        return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
                    }
                }
                // IEEE floating-point text representations must define non-empty Infinity and NaN tokens.
                if matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Float
                        | dfdl_core::infoset::DfdlSimpleType::Double
                ) {
                    // Reject missing or empty `dfdl:textStandardInfinityRep`.
                    if elem_scope
                        .get_property(PropertyKey::TextStandardInfinityRep)
                        .is_none_or(|s| s.is_empty())
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textStandardInfinityRep is not defined.",
                        ));
                    }
                    // Reject missing or empty `dfdl:textStandardNaNRep`.
                    if elem_scope
                        .get_property(PropertyKey::TextStandardNaNRep)
                        .is_none_or(|s| s.is_empty())
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textStandardNaNRep is not defined.",
                        ));
                    }
                }
                // Validate `textNumberRoundingIncrement` whenever rounding is explicitly enabled
                // on a numeric type with a mode other than `RoundUnnecessary` (DFDL 1.0 §13.6.2).
                if st.is_numeric()
                    && resolved_props.text_number_rounding_explicit()
                    && resolved_props.text_number_rounding_mode()
                        != dfdl_core::schema::types::TextNumberRoundingMode::RoundUnnecessary
                {
                    if let Some(inc_str) = resolved_props.text_number_rounding_increment() {
                        // Trim surrounding XML whitespace before numeric parsing.
                        let trimmed_inc = inc_str.trim();
                        // Accept finite values >= 0.0 (0.0 disables increment multiple rounding);
                        // reject negative numbers, NaN, infinities, and non-numeric strings.
                        let valid_inc = trimmed_inc
                            .parse::<f64>()
                            .is_ok_and(|v| v >= 0.0 && v.is_finite());
                        if !valid_inc {
                            // Surface the unparsed raw `inc_str` and element name in the error.
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid textNumberRoundingIncrement '{}' on element '{}'",
                                    inc_str, elem.name.local_name
                                ),
                            ));
                        }
                    }
                }
            }
        }

        Ok(())
    }
}
