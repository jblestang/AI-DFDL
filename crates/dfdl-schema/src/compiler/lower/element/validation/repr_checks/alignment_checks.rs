//! Post-resolution binary boolean, encoding, byte-order, virtual point, and alignment checks.
//!
//! Normative reference: [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157).

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::schema::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

impl SchemaCompiler<'_> {
    pub(super) fn validate_boolean_and_framing_resolved(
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
        if resolved_props.input_value_calc_prop.is_none() {
            if let CompiledType::Simple(st) = compiled_type {
                if matches!(st, dfdl_core::infoset::DfdlSimpleType::Boolean) {
                let rep = elem_scope
                    .get_property(PropertyKey::Representation)
                    .unwrap_or("text");
                if rep == "binary" {
                    let true_rep = elem_scope.get_property(PropertyKey::BinaryBooleanTrueRep);
                    if true_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property binaryBooleanTrueRep is not defined.",
                        ));
                    }
                    let false_rep = elem_scope.get_property(PropertyKey::BinaryBooleanFalseRep);
                    if false_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property binaryBooleanFalseRep is not defined.",
                        ));
                    }
                    if let Some(tr_raw) = true_rep {
                        match dfdl_core::expr::PropertySyntax::parse(tr_raw) {
                            dfdl_core::expr::PropertySyntax::Expression(_) => {}
                            dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                            }
                            dfdl_core::expr::PropertySyntax::Literal(tr_lit) => {
                                let tr_t = tr_lit.trim();
                                if !tr_t.is_empty() {
                                    let Ok(val) = tr_t.parse::<i128>() else {
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!("Schema Definition Error: Invalid binaryBooleanTrueRep '{}'", tr_raw),
                                        ));
                                    };
                                    if val < 0 {
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!("Schema Definition Error: binaryBooleanTrueRep ({}) must be non-negative", tr_raw),
                                        ));
                                    }
                                    if let Some(len) = resolved_props.length {
                                        let bits = match resolved_props.length_units {
                                            dfdl_core::schema::ir::LengthUnits::Bits => len,
                                            _ => len.saturating_mul(8),
                                        };
                                        if bits > 0 && bits < 127 && (val as u128) >= (1u128 << bits) {
                                            return Err(DFDLError::new(
                                                DFDLErrorKind::SchemaDefinition,
                                                &alloc::format!("Schema Definition Error: binaryBooleanTrueRep ({}) exceeds width of {} bits", tr_raw, bits),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(fr_raw) = false_rep {
                        match dfdl_core::expr::PropertySyntax::parse(fr_raw) {
                            dfdl_core::expr::PropertySyntax::Expression(_) => {}
                            dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                            }
                            dfdl_core::expr::PropertySyntax::Literal(fr_lit) => {
                                let fr_t = fr_lit.trim();
                                let Ok(val) = fr_t.parse::<i128>() else {
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!("Schema Definition Error: Invalid binaryBooleanFalseRep '{}'", fr_raw),
                                    ));
                                };
                                if val < 0 {
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!("Schema Definition Error: binaryBooleanFalseRep ({}) must be non-negative", fr_raw),
                                    ));
                                }
                                if let Some(len) = resolved_props.length {
                                    let bits = match resolved_props.length_units {
                                        dfdl_core::schema::ir::LengthUnits::Bits => len,
                                        _ => len.saturating_mul(8),
                                    };
                                    if bits > 0 && bits < 127 && (val as u128) >= (1u128 << bits) {
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!("Schema Definition Error: binaryBooleanFalseRep ({}) exceeds width of {} bits", fr_raw, bits),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    if let (
                        dfdl_core::schema::ir::BinaryBooleanRep::Value(t),
                        dfdl_core::schema::ir::BinaryBooleanRep::Value(f),
                    ) = (
                        resolved_props.binary_boolean_true_rep(),
                        resolved_props.binary_boolean_false_rep(),
                    ) {
                        if t == f {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: binaryBooleanTrueRep ({}) and binaryBooleanFalseRep ({}) cannot be equal",
                                    t, f
                                ),
                            ));
                        }
                    }
                } else if rep == "text" {
                    let true_rep = elem_scope.get_property(PropertyKey::TextBooleanTrueRep);
                    if true_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textBooleanTrueRep is not defined.",
                        ));
                    }
                    let false_rep = elem_scope.get_property(PropertyKey::TextBooleanFalseRep);
                    if false_rep.is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textBooleanFalseRep is not defined.",
                        ));
                    }
                    let len_kind = elem_scope
                        .get_property(PropertyKey::LengthKind)
                        .unwrap_or("delimited");
                    let pad_kind = elem_scope
                        .get_property(PropertyKey::TextPadKind)
                        .unwrap_or("none");
                    if let (Some(tr), Some(fr)) = (true_rep, false_rep) {
                        let tr_syn = dfdl_core::expr::PropertySyntax::parse(tr);
                        let fr_syn = dfdl_core::expr::PropertySyntax::parse(fr);
                        if let dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) = tr_syn {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        if let dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) = fr_syn {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        let tr_lit = tr_syn.as_literal();
                        let fr_lit = fr_syn.as_literal();
                        if tr_lit.is_some_and(|s| s.split_whitespace().next().is_none()) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:textBooleanTrueRep cannot be empty",
                            ));
                        }
                        if fr_lit.is_some_and(|s| s.split_whitespace().next().is_none()) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:textBooleanFalseRep cannot be empty",
                            ));
                        }
                        if let (Some(tr_lit), Some(fr_lit)) = (tr_lit, fr_lit) {
                            let tr_tokens: Vec<alloc::string::String> = tr_lit
                                .split_whitespace()
                                .map(dfdl_core::expr::properties::decode_dfdl_character_entities)
                                .collect();
                            let fr_tokens: Vec<alloc::string::String> = fr_lit
                                .split_whitespace()
                                .map(dfdl_core::expr::properties::decode_dfdl_character_entities)
                                .collect();
                            for t_tok in &tr_tokens {
                                for f_tok in &fr_tokens {
                                    let overlap = if resolved_props.ignore_case {
                                        dfdl_core::expr::properties::entities::eq_ignore_case(t_tok, f_tok)
                                    } else {
                                        t_tok == f_tok
                                    };
                                    if overlap {
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!(
                                                "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep cannot contain identical token '{}'",
                                                t_tok
                                            ),
                                        ));
                                    }
                                }
                            }
                            if len_kind == "explicit" && pad_kind == "none" {
                                let len_units = elem_scope
                                    .get_property(PropertyKey::LengthUnits)
                                    .unwrap_or("bytes");
                                let measure = |tok: &str| {
                                    if len_units == "characters" {
                                        tok.chars().count()
                                    } else {
                                        resolved_props.encoding.encode_text_string(tok).len()
                                    }
                                };
                                let mut all_lens: Vec<usize> =
                                    tr_tokens.iter().map(|s| measure(s)).collect();
                                all_lens.extend(fr_tokens.iter().map(|s| measure(s)));
                                if all_lens.first().is_some_and(|first| all_lens.iter().any(|l| l != first)) {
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

        let enc_is_expr = match elem_scope.get_property(PropertyKey::Encoding) {
            Some(e) => match dfdl_core::expr::PropertySyntax::parse(e) {
                dfdl_core::expr::PropertySyntax::Expression(_) => true,
                dfdl_core::expr::PropertySyntax::Literal(_) => false,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
            },
            None => false,
        };
        if resolved_props.input_value_calc_prop.is_none() && !enc_is_expr {
            if let dfdl_core::encoding::EncodingKind::Custom(ref enc_name) = resolved_props.encoding {
                let text_delims_present = resolved_props.initiator_str().is_some_and(|s| !s.is_empty())
                    || resolved_props.terminator_str().is_some_and(|s| !s.is_empty())
                    || resolved_props.separator_str().is_some_and(|s| !s.is_empty());
                if (matches!(compiled_type, CompiledType::Simple(_))
                    && resolved_props.representation == dfdl_core::schema::ir::Representation::Text)
                    || text_delims_present
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Unsupported encoding: {}. Supported encodings: UTF-8, UTF-16, UTF-16BE, UTF-16LE, UTF-32, UTF-32BE, UTF-32LE, US-ASCII, ISO-8859-1, ASCII, X-DFDL-US-ASCII-7-BIT-PACKED, X-DFDL-US-ASCII-6-BIT-PACKED, X-DFDL-5-BIT-PACKED-LSBF, X-DFDL-HEX-LSBF, X-DFDL-HEX-MSBF, X-DFDL-BITS-LSBF, X-DFDL-BITS-MSBF, X-DFDL-OCTAL-LSBF, X-DFDL-OCTAL-MSBF (on element '{}')",
                            enc_name, elem.name.local_name
                        ),
                    ));
                }
            }
        }

        if let Some(align_raw) = elem_scope.get_property(PropertyKey::Alignment) {
            match dfdl_core::expr::PropertySyntax::parse(align_raw) {
                dfdl_core::expr::PropertySyntax::Expression(_) => {}
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(align_lit) => {
                    let align_t = align_lit.trim();
                    if align_t != "implicit" {
                        let valid_align = align_t.parse::<usize>().is_ok_and(|n| {
                            n > 0
                                && n <= (1usize << 30)
                                && (resolved_props.alignment_units
                                    != dfdl_core::schema::ir::AlignmentUnits::Bytes
                                    || n.is_power_of_two())
                        });
                        if !valid_align {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:alignment '{}' must be 'implicit' or a power of 2 <= 2^30 on element '{}'",
                                    align_raw, elem.name.local_name
                                ),
                            ));
                        }
                    }
                }
            }
        }

        let byte_order = elem_scope.get_property(PropertyKey::ByteOrder);
        let rep = elem_scope
            .get_property(PropertyKey::Representation)
            .unwrap_or("text");

        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.input_value_calc_prop.is_none()
            && rep == "binary"
            && byte_order.is_none()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property byteOrder is not defined",
            ));
        }
        let enc_forbids_lsbf = matches!(
            resolved_props.encoding,
            dfdl_core::encoding::EncodingKind::Utf16Be
                | dfdl_core::encoding::EncodingKind::Utf16Le
                | dfdl_core::encoding::EncodingKind::Utf32Be
                | dfdl_core::encoding::EncodingKind::Utf32Le
        );
        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.input_value_calc_prop.is_none()
            && !enc_is_expr
            && resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && enc_forbids_lsbf
            && resolved_props.bit_order == dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: dfdl:bitOrder='leastSignificantBitFirst' is not allowed with encoding '{}' on element '{}'",
                    resolved_props.encoding, elem.name.local_name
                ),
            ));
        }

        if let Some(bdvp_str) = elem_scope.get_property(PropertyKey::BinaryDecimalVirtualPoint) {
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

        Ok(())
    }
}

impl SchemaCompiler<'_> {
    pub(super) fn validate_text_alignment_and_pattern_resolved(
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let crate::compiler::lower::element::ResolvedValidationArgs {
            compiled_type,
            ..
        } = *args;
        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && resolved_props.input_value_calc_prop.is_none()
            && resolved_props.rep_type().is_none()
            && resolved_props.rep_simple_type().is_none()
            && resolved_props.alignment_units == dfdl_core::schema::ir::AlignmentUnits::Bits
            && resolved_props.alignment_kind != dfdl_core::schema::ir::AlignmentKind::Manual
            && resolved_props.encoding.char_bits().is_none()
        {
            let mta_bits =
                dfdl_core::encoding::encoding_mandatory_alignment_bits(&resolved_props.encoding);
            if !resolved_props.alignment.is_multiple_of(mta_bits) {
                let enc_upper = alloc::format!("{}", resolved_props.encoding).to_ascii_uppercase();
                let msg = alloc::format!(
                    "Schema Definition Error: The given alignment ({} bits) must be a multiple of the encoding specified alignment ({} bits) for String when representation='text' (Encoding: {})",
                    resolved_props.alignment,
                    mta_bits,
                    enc_upper
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && matches!(compiled_type, CompiledType::Simple(ref st) if st.is_numeric())
        {
            if let Some(pat) = resolved_props.text_number_pattern() {
                let mut in_quote = false;
                let mut pad_count = 0usize;
                let mut chars = pat.chars().peekable();
                while let Some(ch) = chars.next() {
                    if ch == '\'' {
                        if in_quote && chars.peek() == Some(&'\'') {
                            let _ = chars.next();
                        } else {
                            in_quote = !in_quote;
                        }
                    } else if !in_quote {
                        if ch == ';' {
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
        }

        Ok(())
    }
}
