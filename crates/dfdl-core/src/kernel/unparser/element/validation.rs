//! Unparse value, rounding, and explicit binary bounds validation helpers.
//!
//! Normative reference: [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130), [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165).

extern crate alloc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
#[cfg(test)]
use crate::schema::ir::ResolvedProperties;
use crate::schema::semantic::{CompiledNumberPattern, SemanticSchema, SemanticTerm};
use crate::schema::types::{
    BinaryNumberRep, LengthKind, LengthUnits, Representation, TextNumberRep,
    TextNumberRoundingMode,
};

/// Validates `textNumberRoundingMode="roundUnnecessary"` using SIR [`TextFormatPlan`] fields.
pub(crate) fn validate_text_number_rounding_sir(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    val: &DfdlValue,
) -> DFDLResult<()> {
    let Some(tf) = term.text_format(schema) else {
        return Ok(());
    };
    validate_text_number_rounding_core(
        val,
        tf.text_number_rounding_explicit,
        tf.text_number_rounding_mode,
        tf.text_standard_base,
        tf.text_number_rep,
        tf.text_number_pattern.as_deref(),
        tf.compiled_number_pattern.as_deref(),
        tf.text_number_rounding_increment.as_deref(),
    )
}

#[cfg(test)]
pub(crate) fn validate_text_number_rounding(
    val: &DfdlValue,
    props: &ResolvedProperties,
) -> DFDLResult<()> {
    validate_text_number_rounding_core(
        val,
        props.text_number_rounding_explicit(),
        props.text_number_rounding_mode(),
        props.text_standard_base,
        props.text_number_rep,
        props.text_number_pattern(),
        props.compiled_number_pattern(),
        props.text_number_rounding_increment(),
    )
}

#[allow(clippy::too_many_arguments)]
fn validate_text_number_rounding_core(
    val: &DfdlValue,
    rounding_explicit: bool,
    rounding_mode: TextNumberRoundingMode,
    text_standard_base: u32,
    text_number_rep: TextNumberRep,
    pat_opt: Option<&str>,
    compiled_pat_opt: Option<&CompiledNumberPattern>,
    rounding_increment_opt: Option<&str>,
) -> DFDLResult<()> {
    // DFDL §13.6.3 / T2-P1-4: textNumberRoundingMode applies only when textNumberRounding="explicit".
    if !rounding_explicit
        || rounding_mode != TextNumberRoundingMode::RoundUnnecessary
        || (text_standard_base != 10 && text_number_rep != TextNumberRep::Zoned)
    {
        return Ok(());
    }
    let val_str = match val {
        DfdlValue::Decimal(s) => s.clone(),
        DfdlValue::Float(f) if f.is_finite() => alloc::format!("{}", f),
        DfdlValue::Double(d) if d.is_finite() => alloc::format!("{}", d),
        DfdlValue::Int(v) => alloc::format!("{}", v),
        DfdlValue::Long(v) => alloc::format!("{}", v),
        DfdlValue::Short(v) => alloc::format!("{}", v),
        DfdlValue::Byte(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedInt(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedLong(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedShort(v) => alloc::format!("{}", v),
        DfdlValue::UnsignedByte(v) => alloc::format!("{}", v),
        _ => return Ok(()),
    };
    let expanded = crate::kernel::shared::rounding::expand_exponent(&val_str);
    let is_neg = expanded.trim().starts_with('-');
    let raw_unsigned = expanded
        .trim()
        .strip_prefix('-')
        .or_else(|| expanded.trim().strip_prefix('+'))
        .unwrap_or(expanded.trim());

    let compiled_pat_cow = crate::kernel::shared::numbers::resolve_compiled_pattern(
        pat_opt,
        compiled_pat_opt,
    );
    let compiled_pat_opt = compiled_pat_cow.as_deref();
    let scale_pow10 = compiled_pat_opt.map_or(0, |c| c.scale_pow10);
    let scaled_unsigned = if scale_pow10 > 0 {
        crate::kernel::shared::numbers::scale_decimal_str_pow10(raw_unsigned, scale_pow10)
    } else {
        alloc::string::String::from(raw_unsigned)
    };
    let (int_part, frac_part) = scaled_unsigned.split_once('.').unwrap_or((&scaled_unsigned, ""));
    let trimmed_frac = frac_part.trim_end_matches('0');

    let body_opt = compiled_pat_opt.map(|c| c.positive.body.as_str());
    if let Some(inc) = rounding_increment_opt {
        let (check_i, check_f) = if let Some(e_idx) =
            body_opt.filter(|b| !b.contains('@')).and_then(|b| b.find('E'))
        {
            let sci_body = body_opt.unwrap_or("");
            let mant_pat = sci_body.get(..e_idx).unwrap_or("");
            let (mi_pat, mf_pat) = mant_pat.split_once('.').unwrap_or((mant_pat, ""));
            let int_digits_min = mi_pat.chars().filter(char::is_ascii_digit).count();
            let raw_max_int = mi_pat
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '#')
                .count();
            let min_frac = mf_pat.chars().filter(char::is_ascii_digit).count();
            let max_frac = mf_pat
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '#')
                .count();
            let allow_zero_int_sci =
                int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
            let min_int = if allow_zero_int_sci {
                0
            } else {
                int_digits_min.max(1)
            };
            let max_int = if allow_zero_int_sci {
                0
            } else {
                raw_max_int.max(min_int)
            };
            if int_part.bytes().all(|b| b == b'0') && frac_part.bytes().all(|b| b == b'0') {
                (alloc::string::String::from("0"), alloc::string::String::new())
            } else {
                let all_digs = alloc::format!("{}{}", int_part, frac_part);
                let lead = all_digs.bytes().take_while(|b| *b == b'0').count();
                let sig = all_digs.get(lead..).unwrap_or("");
                let raw_exp = (int_part.len() as i64)
                    .saturating_sub(lead as i64)
                    .saturating_sub(1);
                let num_int_digits = if allow_zero_int_sci {
                    0
                } else if max_int > min_int {
                    let rem = raw_exp.rem_euclid(max_int as i64);
                    (1i64.saturating_add(rem)) as usize
                } else {
                    min_int
                };
                let mut m_int: alloc::string::String = sig.chars().take(num_int_digits).collect();
                while m_int.len() < num_int_digits {
                    m_int.push('0');
                }
                if m_int.is_empty() {
                    m_int.push('0');
                }
                let m_frac: alloc::string::String = sig.chars().skip(num_int_digits).collect();
                (m_int, m_frac)
            }
        } else if scale_pow10 > 0 {
            (
                alloc::string::String::from(int_part),
                alloc::string::String::from(frac_part),
            )
        } else {
            let (orig_i, orig_f) = raw_unsigned.split_once('.').unwrap_or((raw_unsigned, ""));
            (
                alloc::string::String::from(orig_i),
                alloc::string::String::from(orig_f),
            )
        };
        let check_tf = check_f.trim_end_matches('0');
        if let Some((ri, rf)) = crate::kernel::shared::rounding::round_to_increment(
            &check_i,
            &check_f,
            inc,
            crate::schema::types::TextNumberRoundingMode::RoundHalfEven,
            is_neg,
        ) {
            let ri_norm = ri.trim_start_matches('0');
            let orig_i_norm = check_i.trim_start_matches('0');
            let rf_norm = rf.trim_end_matches('0');
            if ri_norm != orig_i_norm || rf_norm != check_tf {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: rounding is required for value '{}' with increment '{}' but textNumberRoundingMode is 'roundUnnecessary'",
                        val_str, inc
                    ),
                ));
            }
        }
    }

    let (pat, body) = match (pat_opt, body_opt) {
        (Some(pat), Some(body)) => (pat, body),
        _ => {
            if text_number_rep == TextNumberRep::Zoned
                && !trimmed_frac.is_empty()
            {
                let msg = alloc::format!(
                    "Unparse Error: rounding is required for value '{}' with zoned pattern '+0' but textNumberRoundingMode is 'roundUnnecessary'",
                    val_str
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
            return Ok(());
        }
    };
    let requires_rounding = if body.contains('@') {
        let mant_pat = body.split('E').next().unwrap_or(body);
        let max_sig = mant_pat.chars().filter(|&c| c == '@' || c == '#').count().max(1);
        let all_digs = alloc::format!("{}{}", int_part, trimmed_frac);
        match (
            all_digs.bytes().position(|b| b != b'0'),
            all_digs.bytes().rposition(|b| b != b'0'),
        ) {
            (Some(s), Some(e)) => e.saturating_sub(s).saturating_add(1) > max_sig,
            _ => false,
        }
    } else if let Some(v_idx) = body.find('V') {
        let after_v = body.get(v_idx.saturating_add(1)..).unwrap_or("");
        let v_scale = after_v
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '#')
            .count();
        trimmed_frac.len() > v_scale
    } else if body.starts_with('P') || body.ends_with('P') {
        let p_left = body.chars().take_while(|c| *c == 'P').count();
        let p_right = body.chars().rev().take_while(|c| *c == 'P').count();
        let digit_slots = body.chars().filter(|c| c.is_ascii_digit() || *c == '#').count();
        if p_left > 0 {
            trimmed_frac.len() > p_left.saturating_add(digit_slots)
        } else {
            let tail_start = int_part.len().saturating_sub(p_right);
            !trimmed_frac.is_empty()
                || int_part
                    .get(tail_start..)
                    .unwrap_or(int_part)
                    .bytes()
                    .any(|b| b != b'0')
        }
    } else if let Some(e_idx) = body.find('E') {
        let mant_pat = body.get(..e_idx).unwrap_or("");
        let (mi, mf) = mant_pat.split_once('.').unwrap_or((mant_pat, ""));
        let int_digits_min = mi.chars().filter(char::is_ascii_digit).count();
        let raw_max_int = mi
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let min_frac = mf.chars().filter(char::is_ascii_digit).count();
        let max_frac = mf
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '#')
            .count();
        let allow_zero_int_sci =
            int_digits_min == 0 && raw_max_int == 0 && (min_frac > 0 || max_frac > 0);
        let min_int = if allow_zero_int_sci {
            0
        } else {
            int_digits_min.max(1)
        };
        let max_int = if allow_zero_int_sci {
            0
        } else {
            raw_max_int.max(min_int)
        };
        let all_digs = alloc::format!("{}{}", int_part, trimmed_frac);
        let first_nz = all_digs.bytes().position(|b| b != b'0');
        let last_nz = all_digs.bytes().rposition(|b| b != b'0');
        match (first_nz, last_nz) {
            (Some(s), Some(e)) => {
                let raw_exp = (int_part.len() as i64).saturating_sub(s as i64).saturating_sub(1);
                let int_slots = if allow_zero_int_sci {
                    0
                } else if max_int > min_int {
                    1usize.saturating_add(raw_exp.rem_euclid(max_int as i64) as usize)
                } else {
                    min_int
                };
                let kept = int_slots.saturating_add(max_frac);
                e.saturating_sub(s).saturating_add(1) > kept
            }
            _ => false,
        }
    } else {
        let max_frac_digits = if let Some(dot_pos) = body.find('.') {
            let start = dot_pos.saturating_add(1);
            body.get(start..)
                .unwrap_or("")
                .chars()
                .take_while(|c| *c == '#' || c.is_ascii_digit())
                .count()
        } else {
            0
        };
        trimmed_frac.len() > max_frac_digits
    };

    if requires_rounding {
        let msg = alloc::format!(
            "Unparse Error: rounding is required for value '{}' with pattern '{}' but textNumberRoundingMode is 'roundUnnecessary'",
            val_str, pat
        );
        return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
    }
    Ok(())
}

/// Validates an unparsed scalar value against its schema type, length, and facet constraints
/// using lowered SIR plans.
pub(crate) fn validate_unparse_value_sir(
    val: &DfdlValue,
    st: &crate::infoset::DfdlSimpleType,
    schema: &SemanticSchema,
    term: &SemanticTerm,
    max_hex_binary_length_in_bytes: Option<usize>,
) -> DFDLResult<()> {
    let bf = term.binary_format(schema);
    let tf = term.text_format(schema);
    let binary_number_rep = bf.map_or(BinaryNumberRep::Binary, |b| b.binary_number_rep);
    let binary_decimal_virtual_point = bf.map_or(0, |b| b.binary_decimal_virtual_point);
    let text_number_rep = tf.map_or(TextNumberRep::Standard, |t| t.text_number_rep);
    let text_standard_base = tf.map_or(10, |t| t.text_standard_base);
    let decimal_signed = bf
        .map(|b| b.decimal_signed)
        .or_else(|| tf.map(|t| t.decimal_signed))
        .unwrap_or(true);
    let is_blob = term.framing.is_blob;
    let has_ovc = term.has_ovc();
    validate_unparse_value_core(
        val,
        st,
        max_hex_binary_length_in_bytes,
        term.framing.representation,
        binary_number_rep,
        text_number_rep,
        decimal_signed,
        binary_decimal_virtual_point,
        text_standard_base,
        term.framing.length_kind,
        term.framing.explicit_length,
        term.framing.length_units,
        is_blob,
        has_ovc,
    )
}

#[cfg(test)]
pub(crate) fn validate_unparse_value(
    val: &DfdlValue,
    st: &crate::infoset::DfdlSimpleType,
    props: &ResolvedProperties,
    max_hex_binary_length_in_bytes: Option<usize>,
) -> DFDLResult<()> {
    validate_unparse_value_core(
        val,
        st,
        max_hex_binary_length_in_bytes,
        props.representation,
        props.binary_number_rep,
        props.text_number_rep,
        props.decimal_signed,
        props.binary_decimal_virtual_point,
        props.text_standard_base,
        props.length_kind,
        props.length,
        props.length_units,
        props.is_blob(),
        props.output_value_calc_prop.is_some(),
    )
}

#[allow(clippy::too_many_arguments)]
fn validate_unparse_value_core(
    val: &DfdlValue,
    st: &crate::infoset::DfdlSimpleType,
    max_hex_binary_length_in_bytes: Option<usize>,
    representation: Representation,
    binary_number_rep: BinaryNumberRep,
    text_number_rep: TextNumberRep,
    decimal_signed: bool,
    binary_decimal_virtual_point: i32,
    text_standard_base: u32,
    length_kind: LengthKind,
    explicit_length: Option<usize>,
    length_units: LengthUnits,
    is_blob: bool,
    has_output_value_calc: bool,
) -> DFDLResult<()> {
    if representation == Representation::Binary
        && binary_number_rep == BinaryNumberRep::Bcd
        && crate::util::is_binary_number_type(*st)
        && val.is_negative()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: bcd only positive, cannot be negative: {}",
                val
            ),
        )
        .with_code(crate::error::DFDLErrorCode::BcdNegativeValue));
    }

    if *st == crate::infoset::DfdlSimpleType::Decimal
        && (representation == Representation::Binary || text_number_rep == TextNumberRep::Zoned)
        && !decimal_signed
        && val.is_negative()
    {
        let rep_msg = if representation == Representation::Text {
            "Text negative decimalSigned no"
        } else {
            match binary_number_rep {
                BinaryNumberRep::Packed | BinaryNumberRep::Ibm4690Packed => {
                    "Packed binary negative decimalSigned no"
                }
                _ => "Binary negative decimalSigned no",
            }
        };
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: {}: cannot unparse negative value {} when decimalSigned is 'no'{}",
                rep_msg,
                val,
                if *st == crate::infoset::DfdlSimpleType::NonNegativeInteger {
                    " (out of range for type xs:nonNegativeInteger)"
                } else {
                    ""
                }
            ),
        ));
    }

    if representation == Representation::Text
        && text_standard_base != 10
        && text_number_rep != TextNumberRep::Zoned
    {
        if matches!(
            st,
            crate::infoset::DfdlSimpleType::Float
                | crate::infoset::DfdlSimpleType::Double
                | crate::infoset::DfdlSimpleType::Decimal
        ) {
            let msg = alloc::format!(
                "Schema Definition Error: dfdl:textStandardBase=\"{}\" is only supported for integer types, not {}",
                text_standard_base,
                st.xsd_name()
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if matches!(
            st,
            crate::infoset::DfdlSimpleType::Byte
                | crate::infoset::DfdlSimpleType::Short
                | crate::infoset::DfdlSimpleType::Int
                | crate::infoset::DfdlSimpleType::Long
                | crate::infoset::DfdlSimpleType::UnsignedByte
                | crate::infoset::DfdlSimpleType::UnsignedShort
                | crate::infoset::DfdlSimpleType::UnsignedInt
                | crate::infoset::DfdlSimpleType::UnsignedLong
                | crate::infoset::DfdlSimpleType::Integer
                | crate::infoset::DfdlSimpleType::NonNegativeInteger
        ) {
            if val.is_negative() {
                if *st == crate::infoset::DfdlSimpleType::NonNegativeInteger {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is out of range for type xs:nonNegativeInteger when textStandardBase=\"{}\"",
                            val, text_standard_base
                        ),
                    ));
                }
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                        val,
                        text_standard_base
                    ),
                ));
            }
            let is_valid_non_neg_int = if val.as_i128().is_some() {
                true
            } else if let DfdlValue::Decimal(s) | DfdlValue::String(s) = val {
                let trimmed = s.trim();
                let unsigned = trimmed
                    .strip_prefix('+')
                    .or_else(|| trimmed.strip_prefix('-'))
                    .unwrap_or(trimmed);
                let (int_p, frac_p) = unsigned.split_once('.').unwrap_or((unsigned, ""));
                !int_p.is_empty()
                    && int_p.bytes().all(|b| b.is_ascii_digit())
                    && frac_p.bytes().all(|b| b == b'0')
            } else {
                false
            };
            if !is_valid_non_neg_int {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid integer for textStandardBase=\"{}\"",
                        val, text_standard_base
                    ),
                ));
            }
            // TDML parity (TextStandardBase.tdml::non_base_10_unparse_out_of_range): skip narrow
            // XSD subtype range checks (e.g. xs:byte) when unparsing non-base-10 integer literals.
            return Ok(());
        }
    }

    // Fast-path: When the infoset value matches the expected simple type, it is already valid by definition,
    // except explicit binary integer bit-width bounds must still be verified.
    match (st, val) {
        (crate::infoset::DfdlSimpleType::Int, DfdlValue::Int(_))
        | (crate::infoset::DfdlSimpleType::Long, DfdlValue::Long(_))
        | (crate::infoset::DfdlSimpleType::Short, DfdlValue::Short(_))
        | (crate::infoset::DfdlSimpleType::Byte, DfdlValue::Byte(_))
        | (crate::infoset::DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(_))
        | (crate::infoset::DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(_))
        | (crate::infoset::DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(_))
        | (crate::infoset::DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(_))
        | (crate::infoset::DfdlSimpleType::Boolean, DfdlValue::Boolean(_))
        | (crate::infoset::DfdlSimpleType::Float, DfdlValue::Float(_))
        | (crate::infoset::DfdlSimpleType::Double, DfdlValue::Double(_))
        | (crate::infoset::DfdlSimpleType::String, DfdlValue::String(_)) => {
            check_explicit_binary_int_bit_bounds_core(
                val,
                st,
                representation,
                binary_number_rep,
                length_kind,
                explicit_length,
                length_units,
                decimal_signed,
                binary_decimal_virtual_point,
                has_output_value_calc,
            )?;
            return Ok(());
        }
        _ => {}
    }

    match st {
        crate::infoset::DfdlSimpleType::Int => {
            if let Some(val_num) = val.as_i128() {
                i32::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:int", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i32>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:int", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Long => {
            if let Some(val_num) = val.as_i128() {
                i64::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:long", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i64>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:long", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Short => {
            if let Some(val_num) = val.as_i128() {
                i16::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:short", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i16>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:short", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Byte => {
            if let Some(val_num) = val.as_i128() {
                i8::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:byte", val),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                trimmed.parse::<i8>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:byte", trimmed),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedLong => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedLong",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u64::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedLong",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                norm.parse::<u64>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedLong",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedInt => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedInt",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u32::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedInt",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                norm.parse::<u32>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedInt",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedShort => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedShort",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u16::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedShort",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                norm.parse::<u16>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedShort",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::UnsignedByte => {
            if val.is_negative() {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:unsignedByte",
                        val
                    ),
                ));
            }
            if let Some(val_num) = val.as_i128() {
                u8::try_from(val_num).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedByte",
                            val
                        ),
                    )
                })?;
            } else {
                let str_rep;
                let trimmed = match val {
                    DfdlValue::String(s) => s.trim(),
                    _ => {
                        str_rep = alloc::format!("{}", val);
                        str_rep.trim()
                    }
                };
                let norm = if let Some(rest) = trimmed.strip_prefix('-') {
                    if !rest.is_empty() && rest.bytes().all(|b| b == b'0') {
                        "0"
                    } else {
                        trimmed
                    }
                } else {
                    trimmed
                };
                norm.parse::<u8>().map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:unsignedByte",
                            trimmed
                        ),
                    )
                })?;
            }
        }
        crate::infoset::DfdlSimpleType::Double => match val {
            DfdlValue::Double(_)
            | DfdlValue::Float(_)
            | DfdlValue::Byte(_)
            | DfdlValue::Short(_)
            | DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::UnsignedByte(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_) => {}
            DfdlValue::String(ref s) | DfdlValue::Decimal(ref s) => {
                let trimmed = s.trim();
                if !crate::infoset::value::is_valid_xsd_float_lexical(trimmed)
                    || trimmed.parse::<f64>().is_err()
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:double", trimmed),
                    ));
                }
            }
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:double",
                ));
            }
        },
        crate::infoset::DfdlSimpleType::Float => match val {
            DfdlValue::Double(_)
            | DfdlValue::Float(_)
            | DfdlValue::Byte(_)
            | DfdlValue::Short(_)
            | DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::UnsignedByte(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_) => {}
            DfdlValue::String(ref s) | DfdlValue::Decimal(ref s) => {
                let trimmed = s.trim();
                if !crate::infoset::value::is_valid_xsd_float_lexical(trimmed)
                    || trimmed.parse::<f32>().is_err()
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value {} is not a valid xs:float", trimmed),
                    ));
                }
            }
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:float",
                ));
            }
        },
        crate::infoset::DfdlSimpleType::HexBinary => {
            if let DfdlValue::String(ref s) = val {
                let clean = s.trim();
                if is_blob {
                    if clean.chars().any(|c| c.is_whitespace() || c == '\'') {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Illegal character in blob URI: {}",
                                clean
                            ),
                        ));
                    }
                    if let Some((scheme, _)) = clean.split_once(':') {
                        if scheme.eq_ignore_ascii_case("file") {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Unable to open blob for reading: {}",
                                    clean
                                ),
                            ));
                        } else if scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Blob URI must be a file: {}",
                                    clean
                                ),
                            ));
                        }
                    } else {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Unable to open blob for reading: {}",
                                clean
                            ),
                        ));
                    }
                }
                if clean.len() % 2 != 0 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:hexBinary: even number of characters required",
                            clean
                        ),
                    ));
                }
                if !clean.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:hexBinary: invalid hex digits",
                            clean
                        ),
                    ));
                }
                if let Some(max_len) = max_hex_binary_length_in_bytes {
                    let hex_len = clean.len() / 2;
                    if hex_len > max_len {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                                hex_len, max_len
                            ),
                        ));
                    }
                }
                if length_kind == LengthKind::Explicit {
                    if let Some(exp_len) = explicit_length {
                        let exp_bits = match length_units {
                            LengthUnits::Bits => exp_len,
                            LengthUnits::Bytes | LengthUnits::Characters => {
                                exp_len.saturating_mul(8)
                            }
                        };
                        let data_bytes = clean.len() / 2;
                        let max_bytes = exp_bits.div_ceil(8);
                        if data_bytes > max_bytes {
                            let label = if is_blob {
                                "Blob length"
                            } else {
                                "xs:hexBinary calculated length"
                            };
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: {} ({} bits) exceeds explicit length ({} bits) (is greater than explicit length)",
                                    label, data_bytes.saturating_mul(8), exp_bits
                                ),
                            ));
                        }
                    }
                }
            } else if let DfdlValue::HexBinary(ref b) = val {
                if let Some(max_len) = max_hex_binary_length_in_bytes {
                    if b.len() > max_len {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                                b.len(), max_len
                            ),
                        ));
                    }
                }
                if length_kind == LengthKind::Explicit {
                    if let Some(exp_len) = explicit_length {
                        let exp_bits = match length_units {
                            LengthUnits::Bits => exp_len,
                            LengthUnits::Bytes | LengthUnits::Characters => {
                                exp_len.saturating_mul(8)
                            }
                        };
                        let max_bytes = exp_bits.div_ceil(8);
                        if b.len() > max_bytes {
                            let label = if is_blob {
                                "Blob length"
                            } else {
                                "xs:hexBinary calculated length"
                            };
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: {} ({} bits) exceeds explicit length ({} bits) (is greater than explicit length)",
                                    label, b.len().saturating_mul(8), exp_bits
                                ),
                            ));
                        }
                    }
                }
            } else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:hexBinary",
                ));
            }
        }
        crate::infoset::DfdlSimpleType::Boolean => match val {
            DfdlValue::Boolean(_) => {}
            DfdlValue::String(ref s) => {
                let trimmed = s.trim();
                if !matches!(trimmed, "true" | "false" | "1" | "0") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value '{}' is not a valid xs:boolean", trimmed),
                    ));
                }
            }
            _ => {
                let str_rep = alloc::format!("{}", val);
                let trimmed = str_rep.trim();
                if !matches!(trimmed, "true" | "false" | "1" | "0") {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value '{}' is not a valid xs:boolean", trimmed),
                    ));
                }
            }
        },
        crate::infoset::DfdlSimpleType::Date
        | crate::infoset::DfdlSimpleType::Time
        | crate::infoset::DfdlSimpleType::DateTime => {
            let str_rep;
            let mut cal_buf = crate::infoset::IsoStackBuf::new();
            let clean = match val {
                DfdlValue::String(s) => s.as_str().trim(),
                DfdlValue::Time(t) => t.as_str_in(&mut cal_buf).trim(),
                DfdlValue::Date(d) => d.as_str_in(&mut cal_buf).trim(),
                DfdlValue::DateTime(dt) => dt.as_str_in(&mut cal_buf).trim(),
                _ => {
                    str_rep = alloc::format!("{}", val);
                    str_rep.trim()
                }
            };
            // Infoset calendar dates use proleptic ISO-8601 / XSD 1.1 numbering (0000 = 1 BC,
            // -0004 = 5 BC leap year) matching `parse.rs` / `format.rs`.
            let allow_year_zero = true;
            match st {
                crate::infoset::DfdlSimpleType::Time => {
                    if !is_valid_xs_time(clean) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!("Unparse Error: Value '{}' is not a valid xs:time", clean),
                        ));
                    }
                }
                crate::infoset::DfdlSimpleType::Date => {
                    if !is_valid_xs_date(clean, allow_year_zero) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!("Unparse Error: Value '{}' is not a valid xs:date", clean),
                        ));
                    }
                }
                crate::infoset::DfdlSimpleType::DateTime
                    if !is_valid_xs_date_time(clean, allow_year_zero) =>
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Value '{}' is not a valid xs:dateTime", clean),
                    ));
                }
                _ => {}
            }
        }
        crate::infoset::DfdlSimpleType::Decimal
        | crate::infoset::DfdlSimpleType::Integer
        | crate::infoset::DfdlSimpleType::NonNegativeInteger => {
            let str_rep;
            let trimmed = match val {
                DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim(),
                _ => {
                    str_rep = alloc::format!("{}", val);
                    str_rep.trim()
                }
            };
            if *st == crate::infoset::DfdlSimpleType::NonNegativeInteger {
                let is_neg_zero = trimmed
                    .strip_prefix('-')
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b == b'0'));
                let unsigned_body = trimmed.strip_prefix('+').unwrap_or(trimmed);
                let is_non_neg_int = is_neg_zero
                    || (!trimmed.starts_with('-')
                        && !trimmed.contains('.')
                        && !unsigned_body.is_empty()
                        && unsigned_body.chars().all(|c| c.is_ascii_digit()));
                if !is_non_neg_int {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:nonNegativeInteger (out of range for type xs:nonNegativeInteger)",
                            trimmed
                        ),
                    ));
                }
            } else if *st == crate::infoset::DfdlSimpleType::Integer {
                let int_body = trimmed
                    .strip_prefix('+')
                    .or_else(|| trimmed.strip_prefix('-'))
                    .unwrap_or(trimmed);
                let is_int = !trimmed.contains('.')
                    && !int_body.is_empty()
                    && int_body.chars().all(|c| c.is_ascii_digit());
                if !is_int {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:integer",
                            trimmed
                        ),
                    ));
                }
            } else {
                if !crate::kernel::shared::coercion::is_valid_decimal_lexical(trimmed, true) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} is not a valid xs:decimal",
                            trimmed
                        ),
                    ));
                }
            }
        }
        _ => {}
    }

    check_explicit_binary_int_bit_bounds_core(
        val,
        st,
        representation,
        binary_number_rep,
        length_kind,
        explicit_length,
        length_units,
        decimal_signed,
        binary_decimal_virtual_point,
        has_output_value_calc,
    )?;
    Ok(())
}

/// Verifies explicit binary integer bit-width bounds (both signed and unsigned)
/// when `representation="binary"`, `binaryNumberRep="binary"`, and `lengthKind="explicit"`.
#[allow(clippy::too_many_arguments)]
fn check_explicit_binary_int_bit_bounds_core(
    val: &DfdlValue,
    st: &crate::infoset::DfdlSimpleType,
    representation: Representation,
    binary_number_rep: BinaryNumberRep,
    length_kind: LengthKind,
    explicit_length: Option<usize>,
    length_units: LengthUnits,
    decimal_signed: bool,
    binary_decimal_virtual_point: i32,
    has_output_value_calc: bool,
) -> DFDLResult<()> {
    if representation != Representation::Binary
        || binary_number_rep != BinaryNumberRep::Binary
        || length_kind != LengthKind::Explicit
    {
        return Ok(());
    }
    let Some(explicit_len) = explicit_length else {
        return Ok(());
    };
    let bits = match length_units {
        LengthUnits::Bits => explicit_len,
        LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
    };
    if bits == 0 || bits >= 64 {
        return Ok(());
    }
    let eff_signed = crate::util::effective_binary_signed(*st, decimal_signed);
    let scaled_i128_opt = if *st == crate::infoset::DfdlSimpleType::Decimal {
        if let DfdlValue::Decimal(s) = val {
            let (is_neg, scaled_digits) =
                crate::util::scale_decimal_string_exact(s, binary_decimal_virtual_point)?;
            let abs_u128 = scaled_digits.parse::<u128>().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Value {} cannot fit in binary number {} bit(s)",
                        val, bits
                    ),
                )
            })?;
            let signed = i128::try_from(abs_u128)
                .ok()
                .and_then(|v| if is_neg { v.checked_neg() } else { Some(v) })
                .ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value {} cannot fit in binary number {} bit(s)",
                            val, bits
                        ),
                    )
                })?;
            Some(signed)
        } else {
            val.as_i128()
        }
    } else {
        val.as_i128()
    };
    let Some(v_i128) = scaled_i128_opt else {
        return Ok(());
    };
    let is_unsigned = !eff_signed;

    if is_unsigned {
        let max_val = (1_i128 << bits).saturating_sub(1);
        if v_i128 < 0 || v_i128 > max_val {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in unsigned binary number {} bit(s)",
                    val, bits
                ),
            ));
        }
    } else if bits == 1 {
        if !(-1..=1).contains(&v_i128) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
                    val, bits
                ),
            ));
        }
    } else {
        let half = 1_i128.checked_shl((bits.saturating_sub(1)) as u32).unwrap_or(0);
        let min_val = 0_i128.saturating_sub(half);
        // Signed two's-complement N-bit range is [-2^(N-1), 2^(N-1) - 1], except for OVC
        // elements where DFDL allows unsigned bit-pattern values (e.g., 255 in 8-bit xs:int).
        let max_val = if has_output_value_calc {
            1_i128
                .checked_shl(bits as u32)
                .unwrap_or(i128::MAX)
                .saturating_sub(1)
        } else {
            half.saturating_sub(1)
        };
        if v_i128 < min_val || v_i128 > max_val {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
                    val, bits
                ),
            ));
        }
    }
    Ok(())
}

#[inline]
fn is_valid_xs_time(clean: &str) -> bool {
    crate::kernel::shared::calendar::parse_xsd_time_str(clean).is_some()
}

#[inline]
fn is_valid_xs_date(clean: &str, allow_year_zero: bool) -> bool {
    crate::kernel::shared::calendar::parse_xsd_date_str(clean, allow_year_zero).is_some()
}

#[inline]
fn is_valid_xs_date_time(clean: &str, allow_year_zero: bool) -> bool {
    crate::kernel::shared::calendar::parse_xsd_datetime_str(clean, allow_year_zero).is_some()
}
