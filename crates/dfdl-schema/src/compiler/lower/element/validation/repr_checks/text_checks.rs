//! Post-resolution text number and zoned numeric checks.
//!
//! Normative reference: [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171).

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::schema::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

impl SchemaCompiler<'_> {
    pub(super) fn validate_text_numbers_resolved(
        &self,
        elem: &XsdElement,
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let crate::compiler::lower::element::ResolvedValidationArgs {
            elem_scope,
            compiled_type,
            ..
        } = *args;
        let text_number_rep = elem_scope
            .get_property(PropertyKey::TextNumberRep)
            .unwrap_or("standard");
        if text_number_rep == "zoned"
            && resolved_props.representation == dfdl_core::schema::ir::Representation::Text
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                if !st.is_numeric() {
                    if elem.properties.get_property("textNumberRep") == Some("zoned") {
                        let msg = alloc::format!(
                            "Schema Definition Error: textNumberRep='zoned' is not allowed for simple type '{:?}' on element '{}'",
                            st,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                } else {
                    if resolved_props.encoding.is_sub_byte()
                        || matches!(
                            resolved_props.encoding,
                            dfdl_core::encoding::EncodingKind::Utf16Be
                                | dfdl_core::encoding::EncodingKind::Utf16Le
                                | dfdl_core::encoding::EncodingKind::Utf32Be
                                | dfdl_core::encoding::EncodingKind::Utf32Le
                        )
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: textNumberRep='zoned' requires an 8-bit fixed-width encoding, not '{}' on element '{}'",
                            resolved_props.encoding, elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    match st {
                        dfdl_core::infoset::DfdlSimpleType::Decimal
                        | dfdl_core::infoset::DfdlSimpleType::Integer
                        | dfdl_core::infoset::DfdlSimpleType::Long
                        | dfdl_core::infoset::DfdlSimpleType::Int
                        | dfdl_core::infoset::DfdlSimpleType::Short
                        | dfdl_core::infoset::DfdlSimpleType::Byte => {
                            let pat = elem_scope
                                .get_property(PropertyKey::TextNumberPattern)
                                .unwrap_or("");
                            if !pat.is_empty() && !pat.starts_with('+') && !pat.ends_with('+') {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for signed numbers with textNumberRep='zoned'",
                                ));
                            }
                        }
                        dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {
                            let check_policy = elem_scope
                                .get_property(PropertyKey::TextNumberCheckPolicy)
                                .unwrap_or("strict");
                            let pat = elem_scope
                                .get_property(PropertyKey::TextNumberPattern)
                                .unwrap_or("");
                            if check_policy == "lax" && !pat.is_empty() && !pat.starts_with('+') && !pat.ends_with('+') {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned'",
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && resolved_props.input_value_calc_prop.is_none()
            && text_number_rep == "standard"
        {
            if let CompiledType::Simple(ref st) = compiled_type {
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
                        pat.contains('.') || pat.contains('@') || pat.contains('E')
                    }
                    _ => false,
                };
                if requires_decimal_sep {
                    let dec_sep = elem_scope.get_property(PropertyKey::TextStandardDecimalSeparator);
                    if dec_sep.is_none_or(|s| s.is_empty()) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Property textStandardDecimalSeparator is not defined for element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }

                let pat = elem_scope
                    .get_property(PropertyKey::TextNumberPattern)
                    .unwrap_or("");
                let pat_has_exp = {
                    let mut in_q = false;
                    let mut found = false;
                    let mut it = pat.chars().peekable();
                    while let Some(c) = it.next() {
                        if c == '\'' {
                            if in_q && it.peek() == Some(&'\'') {
                                let _ = it.next();
                            } else {
                                in_q = !in_q;
                            }
                        } else if !in_q && c == 'E' {
                            found = true;
                            break;
                        }
                    }
                    found
                };
                let requires_exp_rep = matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Float
                        | dfdl_core::infoset::DfdlSimpleType::Double
                ) || (st.is_numeric() && pat_has_exp);
                if requires_exp_rep {
                    let exp_rep = elem_scope.get_property(PropertyKey::TextStandardExponentRep);
                    if exp_rep.is_none() {
                        let msg =
                            "Schema Definition Error: Property textStandardExponentRep is not defined.";
                        return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
                    }
                }
                if matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Float
                        | dfdl_core::infoset::DfdlSimpleType::Double
                ) {
                    if elem_scope
                        .get_property(PropertyKey::TextStandardInfinityRep)
                        .is_none_or(|s| s.is_empty())
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textStandardInfinityRep is not defined.",
                        ));
                    }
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
                if st.is_numeric()
                    && resolved_props.text_number_rounding_explicit()
                    && resolved_props.text_number_rounding_mode()
                        != dfdl_core::schema::ir::TextNumberRoundingMode::RoundUnnecessary
                {
                    if let Some(inc_str) = resolved_props.text_number_rounding_increment() {
                        let trimmed_inc = inc_str.trim();
                        let valid_inc = trimmed_inc
                            .parse::<f64>()
                            .is_ok_and(|v| v >= 0.0 && v.is_finite());
                        if !valid_inc {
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
