//! Post-resolution calendar and `textStandardBase` validation.
//!
//! Validates DFDL calendar properties (`calendarPatternKind`, `calendarPattern`,
//! `calendarTimeZone`, `binaryCalendarRep`, `binaryCalendarEpoch`) for both
//! text and binary (`binarySeconds`, `binaryMilliseconds`, `packed`, `bcd`,
//! `ibm4690Packed`) representations, and enforces decimal `textStandardBase` on
//! text floating-point and decimal types.
//!
//! # Key Invariants
//!
//! - Decomposed into focused per-concern helpers (`validate_calendar_common`,
//!   `validate_calendar_pattern`, `validate_text_standard_base`,
//!   `validate_calendar_binary`, `validate_calendar_packed_bcd`).
//! - Uses `dfdl_hir::types` and `dfdl_hir::ir` rather than importing `dfdl_sir`
//!   directly, keeping the compiler lowering layer behind `dfdl-hir`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers and `textStandardBase`)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar patterns)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar representations)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`calendarPattern` requirement)

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};
use dfdl_hir::properties::PropertyScope;
use dfdl_hir::types::{BinaryCalendarRep, LengthKind, LengthUnits, Representation};

use super::binary_checks::validate_binary_packed_sign_codes;
use crate::xsd_ast::XsdElement;

/// Extracts a statically known `dfdl:length` value (literal or constant `{N}` expression).
fn static_length_value(resolved_props: &ResolvedProperties) -> Option<usize> {
    resolved_props.length.or_else(|| {
        resolved_props.length_expr_str().and_then(|expr| {
            let trimmed = expr
                .trim()
                .trim_start_matches('{')
                .trim_end_matches('}')
                .trim();
            trimmed.parse::<usize>().ok()
        })
    })
}

/// Converts a static explicit length into bits using saturating multiplication.
#[inline]
fn explicit_length_to_bits(explicit_len: usize, units: LengthUnits) -> usize {
    match units {
        LengthUnits::Bits => explicit_len,
        LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
    }
}

/// Validates binary calendar pattern-kind prerequisites, packed sign codes, and `calendarTimeZone`.
fn validate_calendar_common(
    elem: &XsdElement,
    rep: &str,
    cal_pattern_kind: &str,
    elem_scope: &PropertyScope<'_>,
) -> DFDLResult<()> {
    // Per DFDL §13.13, `bcd` and `ibm4690Packed` require `calendarPatternKind="explicit"`,
    // while `packed` additionally depends on `dfdl:binaryPackedSignCodes`.
    if rep == "binary" {
        if let Some(bcr) = elem_scope.get_property(PropertyKey::BinaryCalendarRep) {
            if (bcr == "bcd" || bcr == "ibm4690Packed") && cal_pattern_kind != "explicit" {
                let msg = alloc::format!(
                    "Schema Definition Error: calendarPatternKind must be 'explicit' when binaryCalendarRep='{}'",
                    bcr
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidCalendarConfig,
                    &msg,
                ));
            }
            if bcr == "packed" {
                validate_binary_packed_sign_codes(elem_scope)?;
            }
        }
    }

    // Validate `dfdl:calendarTimeZone` syntax (skipping valid runtime `{...}` expressions).
    if let Some(tz_raw) = elem_scope.get_property(PropertyKey::CalendarTimeZone) {
        let tz_lit = match dfdl_core::expr::PropertySyntax::parse(tz_raw) {
            dfdl_core::expr::PropertySyntax::Expression(_) => "",
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
            }
            dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
        };
        if !tz_lit.is_empty() {
            dfdl_hir::ir::validate_calendar_time_zone(tz_lit).map_err(|e| {
                DFDLError::sde(
                    dfdl_core::SdeKind::InvalidCalendarConfig,
                    &alloc::format!(
                        "Schema Definition Error: Invalid dfdl:calendarTimeZone '{}' on element '{}': {}",
                        tz_raw, elem.name.local_name, e
                    ),
                )
            })?;
        }
    }
    Ok(())
}

/// Validates `dfdl:calendarPattern` presence, quoting, ICU/LDML letters, precision, and type rules.
fn validate_calendar_pattern(
    st: DfdlSimpleType,
    cal_pattern_kind: &str,
    elem_has_direct_pat: bool,
    args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
    resolved_props: &ResolvedProperties,
) -> DFDLResult<()> {
    // DFDL §13.14: `dfdl:calendarPattern` is required when `calendarPatternKind='explicit'`
    // (unless `inputValueCalc` synthesizes the value without parsing wire bytes).
    if resolved_props.input_value_calc_prop.is_none()
        && cal_pattern_kind == "explicit"
        && args
            .elem_scope
            .get_property(PropertyKey::CalendarPattern)
            .is_none()
    {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidCalendarConfig,
            "Schema Definition Error: Property calendarPattern is not defined when calendarPatternKind='explicit'",
        ));
    }

    if !(cal_pattern_kind == "explicit" || elem_has_direct_pat) {
        return Ok(());
    }
    let Some(cal_pattern) = args.effective_elem_props.get_property("calendarPattern") else {
        return Ok(());
    };
    if !cal_pattern.chars().any(|c| c.is_ascii_alphabetic()) {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidCalendarConfig,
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
            continue;
        }
        if in_quote || !ch.is_ascii_alphabetic() {
            s_count = 0;
            continue;
        }
        if !matches!(
            ch,
            'G' | 'y'
                | 'Y'
                | 'u'
                | 'U'
                | 'r'
                | 'Q'
                | 'q'
                | 'M'
                | 'L'
                | 'w'
                | 'W'
                | 'd'
                | 'D'
                | 'F'
                | 'g'
                | 'E'
                | 'e'
                | 'c'
                | 'a'
                | 'b'
                | 'B'
                | 'h'
                | 'H'
                | 'K'
                | 'k'
                | 'm'
                | 's'
                | 'S'
                | 'A'
                | 'z'
                | 'Z'
                | 'O'
                | 'v'
                | 'V'
                | 'X'
                | 'x'
        ) {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid pattern character '{}' in dfdl:calendarPattern '{}'",
                ch, cal_pattern
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &msg,
            ));
        }
        if ch == 'S' {
            s_count = s_count.saturating_add(1);
            if s_count > 9 {
                let type_name = match st {
                    DfdlSimpleType::Time => "xs:time",
                    DfdlSimpleType::DateTime => "xs:dateTime",
                    DfdlSimpleType::Date => "xs:date",
                    _ => "calendar",
                };
                let msg = alloc::format!(
                    "Schema Definition Error: More than 9 fractional seconds unsupported in dfdl:calendarPattern for {}",
                    type_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidCalendarConfig,
                    &msg,
                ));
            }
        } else {
            s_count = 0;
        }
        if st == DfdlSimpleType::Date
            && matches!(
                ch,
                'H' | 'h' | 'K' | 'k' | 'm' | 's' | 'S' | 'a' | 'A' | 'Q'
            )
        {
            let msg = alloc::format!(
                "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:date",
                ch
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &msg,
            ));
        }
        if st == DfdlSimpleType::Time
            && matches!(
                ch,
                'G' | 'y'
                    | 'Y'
                    | 'u'
                    | 'r'
                    | 'U'
                    | 'Q'
                    | 'q'
                    | 'M'
                    | 'L'
                    | 'd'
                    | 'D'
                    | 'F'
                    | 'g'
                    | 'E'
                    | 'e'
                    | 'c'
                    | 'w'
                    | 'W'
                    | 'b'
            )
        {
            let msg = alloc::format!(
                "Schema Definition Error: Character '{}' not allowed in dfdl:calendarPattern for xs:time",
                ch
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &msg,
            ));
        }
    }
    if in_quote {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidCalendarConfig,
            "Schema Definition Error: Unclosed single quote in dfdl:calendarPattern",
        ));
    }
    Ok(())
}

/// Rejects non-decimal `dfdl:textStandardBase` (`!= 10`) on text float, double, and decimal types.
fn validate_text_standard_base(
    elem: &XsdElement,
    st: DfdlSimpleType,
    resolved_props: &ResolvedProperties,
) -> DFDLResult<()> {
    if resolved_props.text_standard_base == 10
        || resolved_props.representation != Representation::Text
    {
        return Ok(());
    }
    let type_label = match st {
        DfdlSimpleType::Float => "xs:float",
        DfdlSimpleType::Double => "xs:double",
        DfdlSimpleType::Decimal => "xs:decimal",
        _ => return Ok(()),
    };
    let msg = alloc::format!(
        "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for {} on element '{}'",
        resolved_props.text_standard_base, type_label, elem.name.local_name
    );
    Err(DFDLError::sde(
        dfdl_core::SdeKind::IncompatiblePropertyForType,
        &msg,
    ))
}

/// Validates packed/BCD binary calendar (`packed`, `bcd`, `ibm4690Packed`) lengths and patterns.
fn validate_calendar_packed_bcd(
    elem: &XsdElement,
    st: DfdlSimpleType,
    resolved_props: &ResolvedProperties,
) -> DFDLResult<()> {
    if resolved_props.input_value_calc_prop.is_some()
        || !matches!(
            st,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        )
        || !matches!(
            resolved_props.binary_calendar_rep(),
            BinaryCalendarRep::Packed | BinaryCalendarRep::Bcd | BinaryCalendarRep::Ibm4690Packed
        )
    {
        return Ok(());
    }
    let rep_name = match resolved_props.binary_calendar_rep() {
        BinaryCalendarRep::Packed => "packed",
        BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
        _ => "bcd",
    };
    if resolved_props.length_kind == LengthKind::Implicit
        && resolved_props.length.is_none()
        && resolved_props.length_expr_str().is_none()
    {
        let tname = match st {
            DfdlSimpleType::Date => "Date",
            DfdlSimpleType::Time => "Time",
            _ => "DateTime",
        };
        let msg = alloc::format!(
            "Schema Definition Error: Length of binary data '{t}' cannot be determined implicitly (Length of binary data '{t}' with binaryCalendarRep='{rep_name}' cannot be determined implicitly)",
            t = tname
        );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidCalendarConfig,
            &msg,
        ));
    }
    if let Some(explicit_len) = static_length_value(resolved_props) {
        let bits = explicit_length_to_bits(explicit_len, resolved_props.length_units);
        if !bits.is_multiple_of(4) {
            let msg = alloc::format!(
                "Schema Definition Error: The given length ({} bits) must be a multiple of 4 when using binaryCalendarRep='{}' on element '{}'",
                bits, rep_name, elem.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &msg,
            ));
        }
    }
    if resolved_props.calendar_pattern_kind_explicit() {
        if let Some(pat) = resolved_props.calendar_pattern_str() {
            dfdl_hir::ir::validate_binary_calendar_pattern(pat, st, rep_name)?;
        }
    }
    Ok(())
}

/// Validates epoch-based (`binarySeconds`, `binaryMilliseconds`) and packed/BCD binary calendars.
fn validate_calendar_binary(
    elem: &XsdElement,
    st: DfdlSimpleType,
    resolved_props: &ResolvedProperties,
) -> DFDLResult<()> {
    let bcr = resolved_props.binary_calendar_rep();
    if matches!(st, DfdlSimpleType::Date | DfdlSimpleType::Time)
        && bcr == BinaryCalendarRep::BinaryMilliseconds
    {
        let msg = alloc::format!(
            "Schema Definition Error: binaryCalendarRep='binaryMilliseconds' is not allowed on element '{}' of type date/time",
            elem.name.local_name
        );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidCalendarConfig,
            &msg,
        ));
    }
    if matches!(st, DfdlSimpleType::Date | DfdlSimpleType::Time)
        && bcr == BinaryCalendarRep::BinarySeconds
    {
        let label = if st == DfdlSimpleType::Date {
            "Date"
        } else {
            "Time"
        };
        let msg = alloc::format!(
            "Schema Definition Error: binaryCalendarRep='binarySeconds' is not allowed with type {}",
            label
        );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidCalendarConfig,
            &msg,
        ));
    }
    if st == DfdlSimpleType::DateTime
        && matches!(
            bcr,
            BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds
        )
    {
        let is_sec = bcr == BinaryCalendarRep::BinarySeconds;
        let expected_bits = if is_sec { 32 } else { 64 };
        let rep_str = if is_sec {
            "binarySeconds"
        } else {
            "binaryMilliseconds"
        };
        if matches!(
            resolved_props.length_kind,
            LengthKind::Prefixed | LengthKind::Pattern
        ) {
            let msg = alloc::format!(
                "Schema Definition Error: binaryCalendarRep='{}' cannot use lengthKind='{:?}' on element '{}'",
                rep_str, resolved_props.length_kind, elem.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &msg,
            ));
        }
        if let Some(explicit_len) = static_length_value(resolved_props) {
            let bits = explicit_length_to_bits(explicit_len, resolved_props.length_units);
            if bits != expected_bits {
                let msg = alloc::format!(
                    "Schema Definition Error: binary xs:dateTime must be {} bits when binaryCalendarRep='{}' on element '{}'",
                    expected_bits, rep_str, elem.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidCalendarConfig,
                    &msg,
                ));
            }
        }
    }
    validate_calendar_packed_bcd(elem, st, resolved_props)
}

/// Dispatches calendar and `textStandardBase` checks for resolved simple elements.
pub(super) fn validate_calendar_resolved(
    elem: &XsdElement,
    args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
    resolved_props: &ResolvedProperties,
) -> DFDLResult<()> {
    let CompiledType::Simple(st) = *args.compiled_type else {
        return Ok(());
    };
    let rep = args
        .elem_scope
        .get_property(PropertyKey::Representation)
        .unwrap_or("text");
    if matches!(
        st,
        DfdlSimpleType::Time | DfdlSimpleType::DateTime | DfdlSimpleType::Date
    ) {
        let cal_pattern_kind = args
            .elem_scope
            .get_property(PropertyKey::CalendarPatternKind)
            .unwrap_or("implicit");
        validate_calendar_common(elem, rep, cal_pattern_kind, args.elem_scope)?;
        validate_calendar_pattern(
            st,
            cal_pattern_kind,
            args.elem_has_direct_pat,
            args,
            resolved_props,
        )?;
    }
    validate_text_standard_base(elem, st, resolved_props)?;
    if resolved_props.representation == Representation::Binary {
        validate_calendar_binary(elem, st, resolved_props)?;
    }
    Ok(())
}
