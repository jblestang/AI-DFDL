//! Post-resolution binary and text calendar checks.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176), [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177).

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::schema::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

use super::binary_checks::validate_binary_packed_sign_codes;

impl SchemaCompiler<'_> {
    pub(super) fn validate_calendar_resolved(
        &self,
        elem: &XsdElement,
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let crate::compiler::lower::element::ResolvedValidationArgs {
            parent_props,
            effective_elem_props,
            elem_scope,
            compiled_type,
            elem_has_direct_pat,
            ..
        } = *args;
        let rep = elem_scope.get_property(PropertyKey::Representation).unwrap_or("text");
        if let CompiledType::Simple(st) = compiled_type {
            if matches!(
                st,
                dfdl_core::infoset::DfdlSimpleType::Time
                    | dfdl_core::infoset::DfdlSimpleType::DateTime
                    | dfdl_core::infoset::DfdlSimpleType::Date
            ) {
                let bin_cal_rep = elem_scope.get_property(PropertyKey::BinaryCalendarRep);
                let cal_pattern_kind = elem_scope
                    .get_property(PropertyKey::CalendarPatternKind)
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
                            validate_binary_packed_sign_codes(elem_scope)?;
                        }
                    }
                }

                if let Some(tz_raw) = elem_scope.get_property(PropertyKey::CalendarTimeZone) {
                    let tz_lit = match dfdl_core::expr::PropertySyntax::parse(tz_raw) {
                        dfdl_core::expr::PropertySyntax::Expression(_) => "",
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
                    };
                    if !tz_lit.is_empty() {
                        let tz = tz_lit;
                        let rest = tz
                            .strip_prefix("UTC")
                            .or_else(|| tz.strip_prefix("GMT"))
                            .unwrap_or(tz);
                        let is_offset = if let Some(digits) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) {
                            let parts: Vec<&str> = digits.split(':').collect();
                            match parts.as_slice() {
                                [h] => (1..=2).contains(&h.len()) && h.chars().all(|c| c.is_ascii_digit()),
                                [h, m] => (1..=2).contains(&h.len()) && m.len() == 2 && h.chars().all(|c| c.is_ascii_digit()) && m.chars().all(|c| c.is_ascii_digit()),
                                _ => false,
                            }
                        } else {
                            false
                        };
                        let is_olson = tz.contains('/')
                            && tz.split('/').all(|seg| {
                                !seg.is_empty()
                                    && seg
                                        .chars()
                                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
                            });
                        let is_known_abbr = matches!(
                            tz,
                            "UTC" | "GMT" | "Z" | "EST" | "EDT" | "CST" | "CDT" | "MST" | "MDT"
                                | "PST" | "PDT" | "HST" | "AKST" | "AKDT" | "AST" | "ADT"
                                | "CET" | "CEST" | "EET" | "EEST" | "WET" | "WEST"
                                | "BST" | "IST" | "JST" | "KST" | "AEST" | "AEDT"
                        );
                        if !is_offset && !is_olson && !is_known_abbr {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid dfdl:calendarTimeZone '{}' on element '{}'",
                                    tz_raw, elem.name.local_name
                                ),
                            ));
                        }
                    }
                }

                // DFDL §13.14: dfdl:calendarPattern is required when calendarPatternKind is 'explicit'.
                if resolved_props.input_value_calc_prop.is_none()
                    && cal_pattern_kind == "explicit"
                    && elem_scope.get_property(PropertyKey::CalendarPattern).is_none()
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Property calendarPattern is not defined when calendarPatternKind='explicit'",
                    ));
                }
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
                        let mut pat_chars = cal_pattern.chars().peekable();
                        while let Some(ch) = pat_chars.next() {
                        if ch == '\'' {
                            if in_quote && pat_chars.peek() == Some(&'\'') {
                                let _ = pat_chars.next();
                            } else {
                                in_quote = !in_quote;
                            }
                            s_count = 0;
                        } else if !in_quote && ch.is_ascii_alphabetic() {
                            if !matches!(
                                ch,
                                'G' | 'y' | 'Y' | 'u' | 'U' | 'r' | 'Q' | 'q' | 'M' | 'L'
                                    | 'w' | 'W' | 'd' | 'D' | 'F' | 'g' | 'E' | 'e' | 'c'
                                    | 'a' | 'b' | 'B' | 'h' | 'H' | 'K' | 'k' | 'm' | 's'
                                    | 'S' | 'A' | 'z' | 'Z' | 'O' | 'v' | 'V' | 'X' | 'x'
                            ) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Invalid pattern character '{}' in dfdl:calendarPattern '{}'",
                                    ch, cal_pattern
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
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
                            if resolved_props.representation == dfdl_core::schema::ir::Representation::Binary {
                                // Validate binary calendar pattern once cleanly outside the per-character loop below.
                            }
                            if *st == dfdl_core::infoset::DfdlSimpleType::Date {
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
                    if in_quote {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Unclosed single quote in dfdl:calendarPattern",
                        ));
                    }
                    }
                }
            }
        }

        if resolved_props.text_standard_base != 10
            && resolved_props.representation == dfdl_core::schema::ir::Representation::Text
        {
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
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for xs:decimal on element '{}'",
                            resolved_props.text_standard_base,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    dfdl_core::infoset::DfdlSimpleType::Integer
                    | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger => {}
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
                    && matches!(
                        resolved_props.binary_calendar_rep(),
                        dfdl_core::schema::ir::BinaryCalendarRep::BinarySeconds
                            | dfdl_core::schema::ir::BinaryCalendarRep::BinaryMilliseconds
                    )
                {
                    let is_sec = resolved_props.binary_calendar_rep()
                        == dfdl_core::schema::ir::BinaryCalendarRep::BinarySeconds;
                    let expected_bits = if is_sec { 32 } else { 64 };
                    let rep_str = if is_sec { "binarySeconds" } else { "binaryMilliseconds" };
                    if matches!(
                        resolved_props.length_kind,
                        dfdl_core::schema::ir::LengthKind::Prefixed
                            | dfdl_core::schema::ir::LengthKind::Pattern
                    ) {
                        let msg = alloc::format!(
                            "Schema Definition Error: binaryCalendarRep='{}' cannot use lengthKind='{:?}' on element '{}'",
                            rep_str, resolved_props.length_kind, elem.name.local_name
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
                            _ => explicit_len.saturating_mul(8),
                        };
                        if bits != expected_bits {
                            let msg = alloc::format!(
                                "Schema Definition Error: binary xs:dateTime must be {} bits when binaryCalendarRep='{}' on element '{}'",
                                expected_bits, rep_str, elem.name.local_name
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
                        dfdl_core::schema::ir::BinaryCalendarRep::Packed
                            | dfdl_core::schema::ir::BinaryCalendarRep::Bcd
                            | dfdl_core::schema::ir::BinaryCalendarRep::Ibm4690Packed
                    )
                {
                    let rep_name = match resolved_props.binary_calendar_rep() {
                        dfdl_core::schema::ir::BinaryCalendarRep::Packed => "packed",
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
                        && matches!(
                            resolved_props.binary_calendar_rep(),
                            dfdl_core::schema::ir::BinaryCalendarRep::Packed
                                | dfdl_core::schema::ir::BinaryCalendarRep::Bcd
                                | dfdl_core::schema::ir::BinaryCalendarRep::Ibm4690Packed
                        )
                    {
                        if let Some(pat) = resolved_props.calendar_pattern_str() {
                            dfdl_core::expr::properties::validate_binary_calendar_pattern(
                                pat, *st, rep_name,
                            )?;
                        }
                    }
                }
            }
        }

        Ok(())
    }
}
