//! Post-resolution binary number and packed decimal checks.
//!
//! Normative reference: [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172), [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177).

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::schema::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

/// Validates that `dfdl:binaryPackedSignCodes` is defined and holds valid DFDL §13.7.1.2 sign nibbles.
pub(super) fn validate_binary_packed_sign_codes(elem_scope: &dfdl_core::expr::PropertyScope<'_>) -> DFDLResult<()> {
    let Some(sign_codes) = elem_scope.get_property(PropertyKey::BinaryPackedSignCodes) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Property binaryPackedSignCodes is not defined",
        ));
    };
    let _ = dfdl_core::util::parse_packed_sign_codes(Some(sign_codes))?;
    Ok(())
}

impl SchemaCompiler<'_> {
    pub(super) fn validate_binary_numbers_resolved(
        &self,
        elem: &XsdElement,
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        let crate::compiler::lower::element::ResolvedValidationArgs {
            target_global,
            elem_scope,
            compiled_type,
            ..
        } = *args;
        if resolved_props.representation == dfdl_core::schema::ir::Representation::Binary {
            if let CompiledType::Simple(ref st) = compiled_type {
                if (*st == dfdl_core::infoset::DfdlSimpleType::Float
                    || *st == dfdl_core::infoset::DfdlSimpleType::Double)
                    && resolved_props.length_expr_str().is_some()
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: The element '{}' has type '{:?}' with representation='binary'. Floating point binary numbers may not have runtime-specified lengths",
                        elem.name.local_name,
                        st
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Explicit {
                    if let Some(explicit_len) = resolved_props.length {
                        let bits = match resolved_props.length_units {
                            dfdl_core::schema::ir::LengthUnits::Bits => explicit_len,
                            dfdl_core::schema::ir::LengthUnits::Bytes
                            | dfdl_core::schema::ir::LengthUnits::Characters => {
                                explicit_len.saturating_mul(8)
                            }
                        };
                        if *st == dfdl_core::infoset::DfdlSimpleType::Float && bits != 32 {
                            let msg = alloc::format!(
                                "Schema Definition Error: binary xs:float must be 32 bits. Length in bits was {} on element '{}'",
                                bits,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if *st == dfdl_core::infoset::DfdlSimpleType::Double && bits != 64 {
                            let msg = alloc::format!(
                                "Schema Definition Error: binary xs:double must be 64 bits. Length in bits was {} on element '{}'",
                                bits,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Binary
            && resolved_props.binary_number_rep != dfdl_core::schema::ir::BinaryNumberRep::Binary
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                if st.is_numeric()
                    && !matches!(
                        st,
                        dfdl_core::infoset::DfdlSimpleType::Float
                            | dfdl_core::infoset::DfdlSimpleType::Double
                    )
                {
                    if resolved_props.binary_number_rep == dfdl_core::schema::ir::BinaryNumberRep::Bcd {
                        match st {
                            dfdl_core::infoset::DfdlSimpleType::Decimal
                            | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {}
                            _ => {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Type '{:?}' is not an allowed type for bcd on element '{}'",
                                    st,
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    } else if resolved_props.binary_number_rep == dfdl_core::schema::ir::BinaryNumberRep::Packed {
                        validate_binary_packed_sign_codes(elem_scope)?;
                    }

                    if resolved_props.input_value_calc_prop.is_none() {
                        if resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Implicit {
                            let msg = alloc::format!(
                                "Schema Definition Error: lengthKind='implicit' is not allowed with packed binary formats on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }

                        if resolved_props.length_units == dfdl_core::schema::ir::LengthUnits::Bits {
                            if let Some(len) = resolved_props.length {
                                if len == 0 {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: Parse Error: The given length in bits 0 out of range (must be greater than 0) when using packed binary formats on element '{}'",
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                                if len % 4 != 0 {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: The given length ({}) must be a multiple of 4 when using packed binary formats on element '{}'",
                                        len,
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                            }
                        } else if resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Explicit
                            && resolved_props.length == Some(0)
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Explicit length 0 is out of range for packed binary number on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }

                        if resolved_props.alignment_units == dfdl_core::schema::ir::AlignmentUnits::Bits
                            && !resolved_props.alignment.is_multiple_of(4)
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: The given alignment ({}) must be a multiple of 4 on element '{}'",
                                resolved_props.alignment,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Binary
            && resolved_props.binary_number_rep == dfdl_core::schema::ir::BinaryNumberRep::Binary
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                let (is_signed_int, is_unsigned_int) = match st {
                    dfdl_core::infoset::DfdlSimpleType::Byte
                    | dfdl_core::infoset::DfdlSimpleType::Short
                    | dfdl_core::infoset::DfdlSimpleType::Int
                    | dfdl_core::infoset::DfdlSimpleType::Long => (true, false),
                    dfdl_core::infoset::DfdlSimpleType::UnsignedByte
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedLong => (false, true),
                    _ => (false, false),
                };

                if (is_signed_int || is_unsigned_int)
                    && resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Explicit
                {
                    let const_len = resolved_props.length.or_else(|| {
                        resolved_props.length_expr_str().and_then(|expr| {
                            let inner = match dfdl_core::expr::PropertySyntax::parse(expr) {
                                dfdl_core::expr::PropertySyntax::Expression(body) => body,
                                dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
                                dfdl_core::expr::PropertySyntax::UnterminatedExpression(_) => {
                                    return None;
                                }
                            };
                            inner.parse::<usize>().ok()
                        })
                    });

                    if let Some(len) = const_len {
                        let bit_len = match resolved_props.length_units {
                            dfdl_core::schema::ir::LengthUnits::Bits => len,
                            dfdl_core::schema::ir::LengthUnits::Bytes
                            | dfdl_core::schema::ir::LengthUnits::Characters => {
                                len.saturating_mul(8)
                            }
                        };
                        if is_unsigned_int && bit_len == 0 {
                            let msg = alloc::format!(
                                "Schema Definition Error: unsigned binary integer: minimum length is 1 bit(s), but {} out of range on element '{}'",
                                bit_len, elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if is_signed_int
                            && bit_len < 2
                            && (bit_len == 0 || self.disallow_signed_integer_length_1bit)
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: signed binary integer: minimum length is 2 bit(s), but {} out of range on element '{}'",
                                bit_len, elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if is_signed_int && bit_len == 1 && !self.disallow_signed_integer_length_1bit {
                            warnings.push(alloc::format!(
                                "Schema Definition Warning: signed binary integer: minimum length is 2 bit(s), {} out of range on element '{}'",
                                bit_len, elem.name.local_name
                            ));
                        }

                        let (min_bits, max_bits) = match st {
                            dfdl_core::infoset::DfdlSimpleType::Byte | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => (1, 8),
                            dfdl_core::infoset::DfdlSimpleType::Short | dfdl_core::infoset::DfdlSimpleType::UnsignedShort => (1, 16),
                            dfdl_core::infoset::DfdlSimpleType::Int | dfdl_core::infoset::DfdlSimpleType::UnsignedInt => (1, 32),
                            dfdl_core::infoset::DfdlSimpleType::Long | dfdl_core::infoset::DfdlSimpleType::UnsignedLong => (1, 64),
                            _ => (0, 0),
                        };
                        if max_bits > 0 && (bit_len < min_bits || bit_len > max_bits) {
                            let declared_type = target_global
                                .and_then(|g| g.type_name.as_deref())
                                .or(elem.type_name.as_deref());
                            let msg = match declared_type {
                                Some(tn) => alloc::format!(
                                    "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} on element '{}' (type '{}')",
                                    bit_len, min_bits, max_bits, st, elem.name.local_name, tn
                                ),
                                None => alloc::format!(
                                    "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} on element '{}'",
                                    bit_len, min_bits, max_bits, st, elem.name.local_name
                                ),
                            };
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }

        Ok(())
    }
}
