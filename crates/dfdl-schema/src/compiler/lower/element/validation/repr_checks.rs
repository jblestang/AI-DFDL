//! Post-resolution validation of binary/text representations, bit lengths, and calendar patterns.

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::schema::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler {
    pub(super) fn validate_binary_and_text_resolved(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        args: &super::super::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        let super::super::ResolvedValidationArgs {
            target_global,
            parent_props,
            effective_elem_props,
            elem_scope,
            compiled_type,
            direct_prefix_desc: _,
            elem_has_direct_pat,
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
                        let declared_type = target_global
                            .and_then(|g| g.type_name.as_deref())
                            .or(elem.type_name.as_deref());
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
                        if resolved_props.binary_number_rep
                            == dfdl_core::schema::ir::BinaryNumberRep::Binary
                        {
                            let (min_bits, max_bits) = match st {
                                dfdl_core::infoset::DfdlSimpleType::Byte
                                | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => (1, 8),
                                dfdl_core::infoset::DfdlSimpleType::Short
                                | dfdl_core::infoset::DfdlSimpleType::UnsignedShort => (1, 16),
                                dfdl_core::infoset::DfdlSimpleType::Int
                                | dfdl_core::infoset::DfdlSimpleType::UnsignedInt => (1, 32),
                                dfdl_core::infoset::DfdlSimpleType::Long
                                | dfdl_core::infoset::DfdlSimpleType::UnsignedLong => (1, 64),
                                _ => (0, 0),
                            };
                            if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                                let msg = match declared_type {
                                    Some(tn) => alloc::format!(
                                        "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} on element '{}' (type '{}')",
                                        bits,
                                        min_bits,
                                        max_bits,
                                        st,
                                        elem.name.local_name,
                                        tn
                                    ),
                                    None => alloc::format!(
                                        "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} on element '{}'",
                                        bits,
                                        min_bits,
                                        max_bits,
                                        st,
                                        elem.name.local_name
                                    ),
                                };
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }
            }
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Binary
            && resolved_props.binary_number_rep != dfdl_core::schema::ir::BinaryNumberRep::Binary
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                if resolved_props.binary_number_rep == dfdl_core::schema::ir::BinaryNumberRep::Bcd {
                    match st {
                        dfdl_core::infoset::DfdlSimpleType::Decimal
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
                } else {
                    match st {
                        dfdl_core::infoset::DfdlSimpleType::Decimal
                        | dfdl_core::infoset::DfdlSimpleType::Long
                        | dfdl_core::infoset::DfdlSimpleType::Int
                        | dfdl_core::infoset::DfdlSimpleType::Short
                        | dfdl_core::infoset::DfdlSimpleType::Byte
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {}
                        _ => {
                            let msg = alloc::format!(
                                "Schema Definition Error: Type '{:?}' is not an allowed type for packed / ibm4690Packed on element '{}'",
                                st,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }

            if resolved_props.input_value_calc_prop.is_none()
                && resolved_props.representation == dfdl_core::schema::ir::Representation::Binary
            {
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
                            let inner = expr.trim();
                            let stripped = if inner.starts_with('{') && inner.ends_with('}') {
                                &inner[1..inner.len().saturating_sub(1)]
                            } else {
                                inner
                            };
                            stripped.trim().parse::<usize>().ok()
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
                            let msg = alloc::format!(
                                "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} on element '{}'",
                                bit_len, min_bits, max_bits, st, elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }


        let text_number_rep = elem_scope
            .get_property_key(PropertyKey::TextNumberRep)
            .unwrap_or("standard");
        if text_number_rep == "zoned" {
            if let CompiledType::Simple(ref st) = compiled_type {
                if matches!(st, dfdl_core::infoset::DfdlSimpleType::Float | dfdl_core::infoset::DfdlSimpleType::Double) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}", st),
                    ));
                }
                match st {
                    dfdl_core::infoset::DfdlSimpleType::Decimal
                    | dfdl_core::infoset::DfdlSimpleType::Long
                    | dfdl_core::infoset::DfdlSimpleType::Int
                    | dfdl_core::infoset::DfdlSimpleType::Short
                    | dfdl_core::infoset::DfdlSimpleType::Byte => {
                        let pat = elem_scope
                            .get_property_key(PropertyKey::TextNumberPattern)
                            .unwrap_or("");
                        if !pat.is_empty() && !pat.starts_with('+') && !pat.ends_with('+') {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for signed numbers with textNumberRep='zoned'",
                            ));
                        }
                    }
                    dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {
                        let check_policy = elem_scope
                            .get_property_key(PropertyKey::TextNumberCheckPolicy)
                            .unwrap_or("strict");
                        let pat = elem_scope
                            .get_property_key(PropertyKey::TextNumberPattern)
                            .unwrap_or("");
                        if check_policy == "lax" && !pat.is_empty() && !pat.starts_with('+') && !pat.ends_with('+') {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned'",
                            ));
                        }
                    }
                    _ => {
                        let msg = alloc::format!(
                            "Schema Definition Error: textNumberRep='zoned' is not allowed for simple type '{:?}' on element '{}'",
                            st,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && resolved_props.input_value_calc_prop.is_none()
            && text_number_rep == "standard"
            && schema.global_format.bindings().len() > 5
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                let requires_decimal_sep = match st {
                    dfdl_core::infoset::DfdlSimpleType::Decimal
                    | dfdl_core::infoset::DfdlSimpleType::Float
                    | dfdl_core::infoset::DfdlSimpleType::Double => true,
                    dfdl_core::infoset::DfdlSimpleType::Long
                    | dfdl_core::infoset::DfdlSimpleType::Int
                    | dfdl_core::infoset::DfdlSimpleType::Short
                    | dfdl_core::infoset::DfdlSimpleType::Byte
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {
                        let pat = elem_scope
                            .get_property_key(PropertyKey::TextNumberPattern)
                            .unwrap_or("");
                        pat.contains('.')
                            || pat.contains('@')
                            || pat.contains('E')
                            || pat.contains('e')
                    }
                    _ => false,
                };
                if requires_decimal_sep {
                    let dec_sep = elem_scope.get_property_key(PropertyKey::TextStandardDecimalSeparator);
                    if dec_sep.is_none_or(|s| s.is_empty()) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Property textStandardDecimalSeparator is not defined for element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }

                let requires_exp_rep = matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Float
                        | dfdl_core::infoset::DfdlSimpleType::Double
                );
                if requires_exp_rep {
                    let exp_rep = elem_scope.get_property_key(PropertyKey::TextStandardExponentRep);
                    if exp_rep.is_none() {
                        let msg =
                            "Schema Definition Error: Property textStandardExponentRep is not defined.";
                        return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
                    }
                }
            }
        }

        if resolved_props.input_value_calc_prop.is_none() {
            if let CompiledType::Simple(st) = compiled_type {
                if matches!(st, dfdl_core::infoset::DfdlSimpleType::Boolean) {
                let rep = elem_scope
                    .get_property_key(PropertyKey::Representation)
                    .unwrap_or("text");
                if rep == "binary" {
                    let true_rep = elem_scope.get_property_key(PropertyKey::BinaryBooleanTrueRep);
                    if true_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property binaryBooleanTrueRep is not defined.",
                        ));
                    }
                    let false_rep = elem_scope.get_property_key(PropertyKey::BinaryBooleanFalseRep);
                    if false_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property binaryBooleanFalseRep is not defined.",
                        ));
                    }
                } else if rep == "text" {
                    let true_rep = elem_scope.get_property_key(PropertyKey::TextBooleanTrueRep);
                    if true_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textBooleanTrueRep is not defined.",
                        ));
                    }
                    let false_rep = elem_scope.get_property_key(PropertyKey::TextBooleanFalseRep);
                    if false_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textBooleanFalseRep is not defined.",
                        ));
                    }
                    let len_kind = elem_scope
                        .get_property_key(PropertyKey::LengthKind)
                        .unwrap_or("delimited");
                    let pad_kind = elem_scope
                        .get_property_key(PropertyKey::TextPadKind)
                        .or_else(|| elem_scope.get_property_key(PropertyKey::TextTrimKind))
                        .unwrap_or("none");
                    if len_kind == "explicit" && (pad_kind == "none" || pad_kind == "padChar") {
                        if let (Some(tr), Some(fr)) = (true_rep, false_rep) {
                            if !tr.starts_with('{') && !fr.starts_with('{') {
                                let tr_lens: Vec<usize> = tr.split_whitespace().map(|w| w.len()).collect();
                                let fr_lens: Vec<usize> = fr.split_whitespace().map(|w| w.len()).collect();
                                let mut all_lens = tr_lens.clone();
                                all_lens.extend(fr_lens);
                                if !all_lens.is_empty() && all_lens.windows(2).any(|w| w.first() != w.get(1)) {
                                    return Err(DFDLError::new_static(
                                        DFDLErrorKind::SchemaDefinition,
                                        "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep must have the same length",
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        }

        let byte_order = elem_scope.get_property_key(PropertyKey::ByteOrder);
        let bit_order = elem_scope
            .get_property_key(PropertyKey::BitOrder)
            .unwrap_or("mostSignificantBitFirst");
        let rep = elem_scope
            .get_property_key(PropertyKey::Representation)
            .unwrap_or("text");

        if resolved_props.input_value_calc_prop.is_none() && rep == "binary" && byte_order.is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property byteOrder is not defined",
            ));
        }
        if let Some(bo) = byte_order {
            if bo == "bigEndian" && bit_order == "leastSignificantBitFirst" {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
                ));
            }
        }

        if let Some(bdvp_str) = elem_scope.get_property_key(PropertyKey::BinaryDecimalVirtualPoint) {
            if let Ok(bdvp) = bdvp_str.trim().parse::<i32>() {
                if bdvp > 200 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Tunable Limit Exceeded Error: Property binaryDecimalVirtualPoint {} is greater than limit 200",
                        bdvp
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                } else if bdvp < -200 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Tunable Limit Exceeded Error: Property binaryDecimalVirtualPoint {} is less than limit -200",
                        bdvp
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        if let CompiledType::Simple(st) = compiled_type {
            if matches!(
                st,
                dfdl_core::infoset::DfdlSimpleType::Time
                    | dfdl_core::infoset::DfdlSimpleType::DateTime
                    | dfdl_core::infoset::DfdlSimpleType::Date
            ) {
                let bin_cal_rep = elem_scope.get_property_key(PropertyKey::BinaryCalendarRep);
                let cal_pattern_kind = elem_scope
                    .get_property_key(PropertyKey::CalendarPatternKind)
                    .unwrap_or("implicit");

                if rep == "binary" {
                    if let Some(bcr) = bin_cal_rep {
                        if (bcr == "bcd" || bcr == "ibm4690Packed") && cal_pattern_kind != "explicit" {
                            let msg = alloc::format!(
                                "Schema Definition Error: calendarPatternKind must be 'explicit' when binaryCalendarRep='{}'",
                                bcr
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if bcr == "packed" {
                            let sign_codes = elem_scope.get_property_key(PropertyKey::BinaryPackedSignCodes);
                            if sign_codes.is_none() {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: Property binaryPackedSignCodes is not defined",
                                ));
                            }
                        }
                    }
                }

                // DFDL §13.14: dfdl:calendarPattern is only applicable when dfdl:calendarPatternKind is 'explicit'.
                // Inherited patterns from enclosing scopes are ignored when calendarPatternKind is 'implicit'.
                if cal_pattern_kind == "explicit" || elem_has_direct_pat {
                    if let Some(cal_pattern) = effective_elem_props.get_property("calendarPattern") {
                        if !cal_pattern.chars().any(|c| c.is_ascii_alphabetic()) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:calendarPattern contains no pattern letters",
                            ));
                        }
                        let mut in_quote = false;
                        let mut s_count: usize = 0;
                        for ch in cal_pattern.chars() {
                        if ch == '\'' {
                            in_quote = !in_quote;
                            s_count = 0;
                        } else if !in_quote && ch.is_ascii_alphabetic() {
                            if ch == 'S' {
                                s_count = s_count.saturating_add(1);
                                if s_count > 9 {
                                    let type_name = match st {
                                        dfdl_core::infoset::DfdlSimpleType::Time => "xs:time",
                                        dfdl_core::infoset::DfdlSimpleType::DateTime => "xs:dateTime",
                                        dfdl_core::infoset::DfdlSimpleType::Date => "xs:date",
                                        _ => "calendar",
                                    };
                                    let msg = alloc::format!(
                                        "Schema Definition Error: More than 9 fractional seconds unsupported in dfdl:calendarPattern for {}",
                                        type_name
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                            } else {
                                s_count = 0;
                            }
                            if *st == dfdl_core::infoset::DfdlSimpleType::Date {
                                if bin_cal_rep == Some("bcd") {
                                    if ch == 'E' {
                                        return Err(DFDLError::new_static(
                                            DFDLErrorKind::SchemaDefinition,
                                            "Schema Definition Error: Character 'E' not allowed in dfdl:calendarPattern for xs:date with a binaryCalendarRep of 'bcd'",
                                        ));
                                    }
                                    if cal_pattern.contains("eee") || cal_pattern.contains("MMM") || cal_pattern.contains('G') {
                                        return Err(DFDLError::new_static(
                                            DFDLErrorKind::SchemaDefinition,
                                            "Schema Definition Error: dfdl:calendarPattern must only contain characters that result in the presentation of digits for xs:date with a binaryCalendarRep of 'bcd'",
                                        ));
                                    }
                                }
                                if matches!(ch, 'H' | 'h' | 'K' | 'k' | 'm' | 's' | 'S' | 'a' | 'A' | 'Q') {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:date",
                                        ch
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                            } else if *st == dfdl_core::infoset::DfdlSimpleType::Time
                                && matches!(ch, 'G' | 'y' | 'Y' | 'u' | 'r' | 'U' | 'Q' | 'q' | 'M' | 'L' | 'd' | 'D' | 'F' | 'g' | 'E' | 'e' | 'c' | 'w' | 'W' | 'b')
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:time",
                                    ch
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        } else {
                            s_count = 0;
                        }
                    }
                    }
                }
            }
        }

        if resolved_props.text_standard_base != 10 {
            if let CompiledType::Simple(ref st) = compiled_type {
                match st {
                    dfdl_core::infoset::DfdlSimpleType::Float => {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for xs:float on element '{}'",
                            resolved_props.text_standard_base,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    dfdl_core::infoset::DfdlSimpleType::Double => {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for xs:double on element '{}'",
                            resolved_props.text_standard_base,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    dfdl_core::infoset::DfdlSimpleType::Decimal => {
                        let clean_type_name = super::clean_elem_type_name(elem);
                        let is_integer_type = matches!(
                            clean_type_name,
                            "integer"
                                | "nonNegativeInteger"
                                | "positiveInteger"
                                | "nonPositiveInteger"
                                | "negativeInteger"
                        ) || resolved_props.facets.fraction_digits == Some(0);
                        if !is_integer_type {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for xs:decimal on element '{}'",
                                resolved_props.text_standard_base,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    _ => {}
                }
            }
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Binary {
            if let CompiledType::Simple(ref st) = compiled_type {
                if matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Date
                        | dfdl_core::infoset::DfdlSimpleType::Time
                ) && resolved_props.binary_calendar_rep()
                    == dfdl_core::schema::ir::BinaryCalendarRep::BinaryMilliseconds
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: binaryCalendarRep='binaryMilliseconds' is not allowed on element '{}' of type date/time",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }

                if matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Date
                        | dfdl_core::infoset::DfdlSimpleType::Time
                ) && resolved_props.binary_calendar_rep()
                    == dfdl_core::schema::ir::BinaryCalendarRep::BinarySeconds
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: binaryCalendarRep='binarySeconds' is not allowed with type {}",
                        if *st == dfdl_core::infoset::DfdlSimpleType::Date { "Date" } else { "Time" }
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }

                if *st == dfdl_core::infoset::DfdlSimpleType::DateTime
                    && resolved_props.binary_calendar_rep()
                        == dfdl_core::schema::ir::BinaryCalendarRep::BinarySeconds
                {
                    let static_length = resolved_props.length.or_else(|| {
                        resolved_props.length_expr_str().and_then(|expr| {
                            let trimmed = expr.trim().trim_start_matches('{').trim_end_matches('}').trim();
                            trimmed.parse::<usize>().ok()
                        })
                    });
                    if let Some(explicit_len) = static_length {
                        let bits = match resolved_props.length_units {
                            dfdl_core::schema::ir::LengthUnits::Bits => explicit_len,
                            _ => explicit_len.saturating_mul(8),
                        };
                        if bits != 32 {
                            let msg = alloc::format!(
                                "Schema Definition Error: binary xs:dateTime must be 32 bits when binaryCalendarRep='binarySeconds' on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }

                if resolved_props.input_value_calc_prop.is_none()
                    && matches!(
                        st,
                        dfdl_core::infoset::DfdlSimpleType::Date
                            | dfdl_core::infoset::DfdlSimpleType::Time
                            | dfdl_core::infoset::DfdlSimpleType::DateTime
                    )
                    && matches!(
                        resolved_props.binary_calendar_rep(),
                        dfdl_core::schema::ir::BinaryCalendarRep::Bcd
                            | dfdl_core::schema::ir::BinaryCalendarRep::Ibm4690Packed
                    )
                {
                    let rep_name = match resolved_props.binary_calendar_rep() {
                        dfdl_core::schema::ir::BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                        _ => "bcd",
                    };
                    if resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Implicit
                        && resolved_props.length.is_none()
                        && resolved_props.length_expr_str().is_none()
                    {
                        let tname = match st {
                            dfdl_core::infoset::DfdlSimpleType::Date => "Date",
                            dfdl_core::infoset::DfdlSimpleType::Time => "Time",
                            _ => "DateTime",
                        };
                        let msg = alloc::format!(
                            "Schema Definition Error: Length of binary data '{t}' cannot be determined implicitly (Length of binary data '{t}' with binaryCalendarRep='{rep_name}' cannot be determined implicitly)",
                            t = tname
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    let static_length = resolved_props.length.or_else(|| {
                        resolved_props.length_expr_str().and_then(|expr| {
                            let trimmed = expr.trim().trim_start_matches('{').trim_end_matches('}').trim();
                            trimmed.parse::<usize>().ok()
                        })
                    });
                    if let Some(explicit_len) = static_length {
                        let bits = match resolved_props.length_units {
                            dfdl_core::schema::ir::LengthUnits::Bits => explicit_len,
                            dfdl_core::schema::ir::LengthUnits::Bytes => {
                                explicit_len.saturating_mul(8)
                            }
                            _ => explicit_len.saturating_mul(8),
                        };
                        if bits % 4 != 0 {
                            let msg = alloc::format!(
                                "Schema Definition Error: The given length ({} bits) must be a multiple of 4 when using binaryCalendarRep='{}' on element '{}'",
                                bits,
                                rep_name,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }

                    let cal_pat_kind = effective_elem_props.resolve_property(Some(parent_props), "calendarPatternKind", "implicit");
                    if resolved_props.representation
                        == dfdl_core::schema::ir::Representation::Binary
                        && cal_pat_kind == "explicit"
                        && resolved_props.binary_calendar_rep()
                            == dfdl_core::schema::ir::BinaryCalendarRep::Bcd
                    {
                        if let Some(pat) = resolved_props.calendar_pattern_str() {
                            for ch in ['-', '/', ':', '.', ' '] {
                                if pat.contains(ch) {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:date with a binaryCalendarRep of 'bcd' on element '{}'",
                                        ch,
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                            }
                        }
                    }
                }
            }
        }

        if matches!(
            compiled_type,
            CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String)
        ) && resolved_props.input_value_calc_prop.is_none()
            && resolved_props.rep_type().is_none()
            && resolved_props.rep_simple_type().is_none()
            && resolved_props.alignment_units == dfdl_core::schema::ir::AlignmentUnits::Bits
            && resolved_props.alignment_kind != dfdl_core::schema::ir::AlignmentKind::Manual
            && resolved_props.encoding.char_bits().is_none()
            && !resolved_props.alignment.is_multiple_of(8)
        {
            let enc_upper = alloc::format!("{}", resolved_props.encoding).to_ascii_uppercase();
            let msg = alloc::format!(
                "Schema Definition Error: The given alignment ({} bits) must be a multiple of the encoding specified alignment (8 bits) for String when representation='text' (Encoding: {})",
                resolved_props.alignment,
                enc_upper
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && matches!(compiled_type, CompiledType::Simple(ref st) if st.is_numeric())
        {
            if let Some(pat) = resolved_props.text_number_pattern() {
                let mut in_quote = false;
                let mut pad_count = 0usize;
                let mut chars = pat.chars();
                while let Some(ch) = chars.next() {
                    if in_quote {
                        if ch == '\'' {
                            in_quote = false;
                        }
                    } else if ch == '\'' {
                        in_quote = true;
                    } else if ch == ';' {
                        pad_count = 0;
                    } else if ch == '*' {
                        pad_count = pad_count.saturating_add(1);
                        let _ = chars.next();
                        if pad_count > 1 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: Invalid textNumberPattern: multiple pad specifiers",
                            ));
                        }
                    }
                }
            }
        }

        Ok(())
    }
}
