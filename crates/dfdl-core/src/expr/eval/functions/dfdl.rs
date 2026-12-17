//! DFDL 1.0 built-in functions (`http://www.ogf.org/dfdl/dfdl-1.0/`).
//!
//! Normative reference: [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225), [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226).

extern crate alloc;
use alloc::format;
use alloc::string::String;

use super::shared::{cast_to_int, eval_hex_binary_cast};
use super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::expr::eval::helpers::*;
use crate::infoset::state::ElementState;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Returns the inclusive `(min_args, max_args)` arity bounds for `dfdl:*` functions.
#[must_use]
pub(super) fn arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "occursIndex" => Some((0, 0)),
        "checkConstraints" => Some((0, 1)),
        "containsDFDLEntities" | "decodeDFDLEntities" | "encodeDFDLEntities"
        | "timeZoneFromDateTime" | "timeZoneFromTime" | "timeZoneFromDate" | "int"
        | "long" | "short" | "byte" | "unsignedLong" | "unsignedInt" | "unsignedShort"
        | "unsignedByte" | "hexBinary" | "property" => Some((1, 1)),
        "valueLength" | "contentLength" | "testBit" => Some((2, 2)),
        "checkRangeInclusive" | "checkRangeExclusive" => Some((3, 3)),
        "setBits" => Some((8, 8)),
        _ => None,
    }
}

/// Extracts ISO-8601 timezone suffix (`"Z" -> "+00:00"`, `"+HH:MM"`, `"-HH:MM"`, or `""`).
fn extract_calendar_tz_suffix(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.ends_with('Z') {
        return String::from("+00:00");
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 6 {
        let tz_start = bytes.len().saturating_sub(6);
        let sign = bytes.get(tz_start).copied();
        let colon = bytes.get(tz_start.saturating_add(3)).copied();
        if matches!(sign, Some(b'+' | b'-')) && colon == Some(b':') {
            if let Some(sub) = trimmed.get(tz_start..) {
                return String::from(sub);
            }
        }
    }
    String::new()
}

/// Validates DFDL length units (`"bits"`, `"bytes"`, or `"characters"`, case-insensitive).
pub(super) fn parse_length_units(units: &str) -> DFDLResult<&'static str> {
    if units.eq_ignore_ascii_case("bits") {
        Ok("bits")
    } else if units.eq_ignore_ascii_case("bytes") {
        Ok("bytes")
    } else if units.eq_ignore_ascii_case("characters") {
        Ok("characters")
    } else {
        Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &format!(
                "Schema Definition Error: Invalid units '{}'; expected 'bits', 'bytes', or 'characters'",
                units
            ),
        ))
    }
}

/// Returns whether `s` contains at least one non-escaped DFDL character entity (`%...;`).
#[inline]
fn contains_dfdl_entities_str(s: &str) -> bool {
    crate::expr::properties::has_dfdl_entities(s)
}

/// Evaluates `dfdl:property($propertyName)` (§18.5.3) in a dedicated stack frame
/// so dynamic property recursion cannot inflate `eval_fn_call` frames in debug builds.
#[inline(never)]
fn eval_dfdl_property(args: &[DfdlValue], ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    const MAX_PROPERTY_EVAL_DEPTH: usize = 16;
    if args.len() != 1 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:property requires 1 argument",
        ));
    }
    let prop_name = match get_checked(args, 0)? {
        DfdlValue::String(s) => s.as_str(),
        _ => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:property argument must be xs:string",
            ));
        }
    };
    let mut active_depth = 0usize;
    let mut cur = ctx.active_property;
    while let Some(frame) = cur {
        active_depth = active_depth.saturating_add(1);
        if frame.name == prop_name || active_depth >= MAX_PROPERTY_EVAL_DEPTH {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Circular dfdl:property reference",
            ));
        }
        cur = frame.prev;
    }
    let finish_lookup = |ast_opt: Option<&crate::expr::ast::ExprAst>,
                         raw_res: DFDLResult<alloc::borrow::Cow<'_, str>>|
     -> DFDLResult<DfdlValue> {
        let eval_with_frame = |ast: &crate::expr::ast::ExprAst| -> DFDLResult<DfdlValue> {
            let frame = crate::expr::eval::context::PropertyEvalFrame {
                name: prop_name,
                prev: ctx.active_property,
            };
            let mut sub_ctx = ctx.derive_for_path(ctx.current_path);
            sub_ctx.active_property = Some(&frame);
            let val = crate::expr::eval::eval_expr(ast, &mut sub_ctx)?;
            Ok(DfdlValue::String(alloc::format!("{}", val)))
        };
        if let Some(ast) = ast_opt {
            return eval_with_frame(ast);
        }
        let raw_val = raw_res?;
        // `lookup_dfdl_property_ast` handles all 20 dynamic properties (including escape characters
        // and choiceDispatchKey) for compiled schemas; this fallback only covers hand-built test
        // fixtures whose `ResolvedProperties` omits pre-compiled ASTs.
        if !matches!(
            prop_name,
            "escapeCharacter" | "escapeEscapeCharacter" | "choiceDispatchKey"
        ) {
            return Ok(DfdlValue::String(raw_val.into_owned()));
        }
        match crate::expr::PropertySyntax::parse(raw_val.as_ref()) {
            crate::expr::PropertySyntax::Expression(inner) => {
                // Standalone raw strings for escapeCharacter / escapeEscapeCharacter / choiceDispatchKey lack DfdlProp ASTs.
                let ast = crate::expr::parse_expr(inner)?;
                eval_with_frame(&ast)
            }
            crate::expr::PropertySyntax::Literal(lit) => Ok(DfdlValue::String(String::from(lit))),
            crate::expr::PropertySyntax::UnterminatedExpression(raw) => {
                Err(crate::expr::PropertySyntax::unterminated_error(raw))
            }
        }
    };

    if let Some(schema) = ctx.schema {
        if let Some(tid) = ctx
            .current_term_id
            .or_else(|| schema.find_term_by_path(ctx.current_path).map(|t| t.id))
        {
            return finish_lookup(
                schema.lookup_dfdl_property_ast(tid, prop_name),
                schema.lookup_dfdl_property(tid, prop_name),
            );
        }
    }
    #[cfg(test)]
    if let Some(props) = ctx.current_props {
        return finish_lookup(
            props.lookup_dfdl_property_ast(prop_name),
            props.lookup_dfdl_property(prop_name),
        );
    }
    Err(DFDLError::new_static(
        DFDLErrorKind::SchemaDefinition,
        "Schema Definition Error: No schema component properties in scope for dfdl:property",
    ))
}

/// Evaluates XSD facet constraints and primitive integer bounds on `target_val` for `term`.
pub(crate) fn check_term_constraints(
    _schema: &crate::schema::semantic::SemanticSchema,
    term: &crate::schema::semantic::SemanticTerm,
    target_val: &DfdlValue,
) -> bool {
    let mut is_valid = term
        .validation()
        .is_none_or(|v| v.validate_facets(target_val));
    if is_valid {
        if let Some(st) = term.simple_type() {
            if let Some(expected_fixed) = term.fixed_value() {
                if !crate::kernel::shared::coercion::dfdl_values_logically_equal(
                    target_val,
                    expected_fixed,
                    st,
                    false,
                ) {
                    is_valid = false;
                }
            }
            if is_valid {
                if let Some(v) = target_val.as_i128() {
                    let is_neg = target_val.is_negative();
                    match st {
                            crate::infoset::DfdlSimpleType::Int => {
                                is_valid = i32::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::Long => {
                                is_valid = i64::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::Short => {
                                is_valid = i16::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::Byte => {
                                is_valid = i8::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::UnsignedInt => {
                                is_valid = !is_neg && u32::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::UnsignedShort => {
                                is_valid = !is_neg && u16::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::UnsignedByte => {
                                is_valid = !is_neg && u8::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::UnsignedLong => {
                                is_valid = !is_neg && u64::try_from(v).is_ok();
                            }
                            crate::infoset::DfdlSimpleType::NonNegativeInteger => {
                                is_valid = !is_neg && v >= 0;
                            }
                            _ => {}
                        }
                    } else if matches!(
                        st,
                        crate::infoset::DfdlSimpleType::Int
                            | crate::infoset::DfdlSimpleType::Long
                            | crate::infoset::DfdlSimpleType::Short
                            | crate::infoset::DfdlSimpleType::Byte
                            | crate::infoset::DfdlSimpleType::UnsignedInt
                            | crate::infoset::DfdlSimpleType::UnsignedShort
                            | crate::infoset::DfdlSimpleType::UnsignedByte
                            | crate::infoset::DfdlSimpleType::UnsignedLong
                    ) {
                        is_valid = false;
                    } else if matches!(
                        st,
                        crate::infoset::DfdlSimpleType::Integer
                            | crate::infoset::DfdlSimpleType::NonNegativeInteger
                    ) {
                        if let DfdlValue::Decimal(s) = target_val {
                            let has_non_zero_frac = s
                                .split_once('.')
                                .is_some_and(|(_, f)| f.chars().any(|c| c != '0'));
                            if has_non_zero_frac
                                || (st == crate::infoset::DfdlSimpleType::NonNegativeInteger
                                    && s.starts_with('-'))
                            {
                                is_valid = false;
                            }
                        }
                    }
                }
            }
    }
    is_valid
}

pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    let (name, proc_kind, proc_pfx) = (call.name, call.proc_kind, call.proc_pfx);
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match name.local_name.as_str() {
        "valueLength" | "contentLength" => {
            if args.len() != 2 {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:{} requires 2 arguments (node, lengthUnits)",
                        name.local_name
                    ),
                ));
            }
            let val = get_checked(args, 0)?;
            let units = format!("{}", get_checked(args, 1)?);
            let unit_kind = parse_length_units(&units)?;
            let is_text_repr = ctx
                .schema
                .and_then(|sch| {
                    let clean = ctx
                        .current_path
                        .last_step()
                        .map(|s| s.local_name())
                        .filter(|s| !s.is_empty())?;
                    let tid = sch.find_term_by_name(clean)?;
                    Some(
                        sch.framing_plan(tid)?.representation
                            == crate::schema::types::Representation::Text,
                    )
                })
                .unwrap_or(false);
            if unit_kind == "characters" {
                match val {
                    DfdlValue::String(s) => {
                        return Ok(Some(DfdlValue::Long(s.chars().count() as i64)));
                    }
                    _ if is_text_repr && !matches!(val, DfdlValue::HexBinary(_)) => {
                        return Ok(Some(DfdlValue::Long(format!("{}", val).chars().count() as i64)));
                    }
                    _ => {}
                }
            }
            let byte_len = match val {
                DfdlValue::String(s) => s.len(),
                DfdlValue::HexBinary(b) => b.len(),
                _ if is_text_repr => format!("{}", val).len(),
                DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) | DfdlValue::Boolean(_) => 1,
                DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 2,
                DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) | DfdlValue::Float(_) => 4,
                DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) | DfdlValue::Double(_) => 8,
                _ => format!("{}", val).len(),
            };
            match unit_kind {
                "bits" => Ok(DfdlValue::Long((byte_len.saturating_mul(8)) as i64)),
                _ => Ok(DfdlValue::Long(byte_len as i64)),
            }
        }
        "decodeDFDLEntities" => {
            let arg = get_checked(args, 0)?;
            let s = format!("{}", arg);
            crate::expr::properties::validate_decode_dfdl_entities(&s)?;
            Ok(DfdlValue::String(
                crate::expr::properties::decode_dfdl_character_entities(&s),
            ))
        }
        "encodeDFDLEntities" => {
            let arg = get_checked(args, 0)?;
            let s = format!("{}", arg);
            Ok(DfdlValue::String(
                crate::expr::properties::encode_dfdl_character_entities(&s),
            ))
        }
        "checkConstraints" => {
            let target_val = if let Some(arg) = args.first() {
                arg.clone()
            } else if let Some(val) = ctx
                .doc
                .and_then(|doc| doc.find_element_with_context(ctx.current_path, ctx.occurs_index))
                .and_then(|elem| match &elem.state {
                    ElementState::Value(val) => Some(val.clone()),
                    _ => None,
                })
            {
                val
            } else {
                let elem_name = ctx
                    .current_path
                    .last_step()
                    .map(|s| s.raw_target())
                    .unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NodeHasNoValue)
                    .into_suspension_retryable());
            };
            let target_path = ctx.current_path;
            if let Some(sch) = ctx.schema {
                let term_opt = sch.find_term_by_path(target_path).or_else(|| {
                    target_path
                        .last_step()
                        .map(|s| s.local_name())
                        .and_then(|last_name| {
                            sch.terms_iter()
                                .find(|t| t.name.local_name.as_str() == last_name)
                        })
                });
                if let Some(term) = term_opt {
                    return Ok(Some(DfdlValue::Boolean(check_term_constraints(
                        sch,
                        term,
                        &target_val,
                    ))));
                }
            }
            Ok(DfdlValue::Boolean(true))
        }
        "occursIndex" => {
            if !ctx.in_array_context {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursIndex() cannot be called outside an array",
                ));
            }
            Ok(DfdlValue::Long(ctx.occurs_index as i64))
        }
        "checkRangeInclusive" | "checkRangeExclusive" => {
            let a0 = get_checked(args, 0)?;
            let a1 = get_checked(args, 1)?;
            let a2 = get_checked(args, 2)?;
            if !a0.simple_type().is_numeric()
                || !a1.simple_type().is_numeric()
                || !a2.simple_type().is_numeric()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Cannot call dfdl:{} with non-numeric types: {}, {}, {}",
                    name.local_name,
                    a0.type_name(),
                    a1.type_name(),
                    a2.type_name()
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if name.local_name == "checkRangeInclusive" {
                let ge = crate::expr::eval::operators::eval_cmp(
                    ">=",
                    a0.clone(),
                    a1.clone(),
                    |o| o != core::cmp::Ordering::Less,
                )?;
                let le = crate::expr::eval::operators::eval_cmp(
                    "<=",
                    a0.clone(),
                    a2.clone(),
                    |o| o != core::cmp::Ordering::Greater,
                )?;
                Ok(DfdlValue::Boolean(
                    ge == DfdlValue::Boolean(true) && le == DfdlValue::Boolean(true),
                ))
            } else {
                let gt = crate::expr::eval::operators::eval_cmp(
                    ">",
                    a0.clone(),
                    a1.clone(),
                    |o| o == core::cmp::Ordering::Greater,
                )?;
                let lt = crate::expr::eval::operators::eval_cmp(
                    "<",
                    a0.clone(),
                    a2.clone(),
                    |o| o == core::cmp::Ordering::Less,
                )?;
                Ok(DfdlValue::Boolean(
                    gt == DfdlValue::Boolean(true) && lt == DfdlValue::Boolean(true),
                ))
            }
        }
        "containsDFDLEntities" => {
            let arg = get_checked(args, 0)?;
            let s = alloc::format!("{}", arg);
            Ok(DfdlValue::Boolean(contains_dfdl_entities_str(&s)))
        }
        "property" => eval_dfdl_property(args, ctx),
        "timeZoneFromDateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
        }
        "timeZoneFromTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "Time")?;
            Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
        }
        "timeZoneFromDate" => {
            let s = extract_date_str(get_checked(args, 0)?, "Date")?;
            Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
        }
        "int" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "int", i32, Int, proc_kind, proc_pfx, true)
        }
        "long" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "long", i64, Long, proc_kind, proc_pfx, true)
        }
        "short" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "short", i16, Short, proc_kind, proc_pfx, true)
        }
        "byte" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "byte", i8, Byte, proc_kind, proc_pfx, true)
        }
        "unsignedByte" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedByte", u8, UnsignedByte, proc_kind, proc_pfx, true)
        }
        "unsignedShort" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedShort", u16, UnsignedShort, proc_kind, proc_pfx, true)
        }
        "unsignedInt" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedInt", u32, UnsignedInt, proc_kind, proc_pfx, true)
        }
        "unsignedLong" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedLong", u64, UnsignedLong, proc_kind, proc_pfx, true)
        }
        "hexBinary" => {
            let arg = get_checked(args, 0)?;
            eval_hex_binary_cast(arg, false, proc_kind, proc_pfx)
        }
        "testBit" => {
            if args.len() != 2 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:testBit requires 2 arguments",
                ));
            }
            let data_arg = get_checked(args, 0)?;
            let pos_arg = get_checked(args, 1)?;
            let data_i128 = match data_arg {
                DfdlValue::Byte(v) => i128::from(*v),
                DfdlValue::UnsignedByte(v) => i128::from(*v),
                DfdlValue::Short(v) => i128::from(*v),
                DfdlValue::UnsignedShort(v) => i128::from(*v),
                DfdlValue::Int(v) => i128::from(*v),
                DfdlValue::UnsignedInt(v) => i128::from(*v),
                DfdlValue::Long(v) => i128::from(*v),
                DfdlValue::UnsignedLong(v) => i128::from(*v),
                DfdlValue::Decimal(s) if !s.trim().contains('.') => {
                    s.trim().parse::<i128>().map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                                "Schema Definition Error: dfdl:testBit argument 1 '{}' must be an integer",
                                s
                            ),
                        )
                    })?
                }
                other => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: dfdl:testBit argument 1 must be an integer, got {}",
                            other.simple_type().display_name()
                        ),
                    ));
                }
            };
            let byte_u8 = if (0..=255).contains(&data_i128) {
                data_i128 as u8
            } else {
                return Err(DFDLError::new(
                    proc_kind,
                    &format!(
                        "{}: dfdl:testBit argument 1 value {} is out of unsignedByte range (0..=255)",
                        proc_pfx, data_i128
                    ),
                ));
            };
            let pos = match pos_arg {
                DfdlValue::String(_) => None,
                DfdlValue::Decimal(s) => {
                    let t = s.trim();
                    if t.contains('.') {
                        None
                    } else {
                        t.parse::<i128>().ok()
                    }
                }
                _ => pos_arg.as_i128(),
            }
            .ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:testBit $bitPos must be an integer",
                )
            })?;
            if !(1..=8).contains(&pos) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &format!(
                        "Schema Definition Error: dfdl:testBit $bitPos must be between 1 and 8 (inclusive). Was {}",
                        pos
                    ),
                ));
            }
            let shift = (pos as u32).saturating_sub(1);
            Ok(DfdlValue::Boolean(((byte_u8 >> shift) & 1) != 0))
        }
        "setBits" => {
            if args.len() != 8 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:setBits requires 8 arguments",
                ));
            }
            let mut acc: u8 = 0;
            for (idx, a) in args.iter().enumerate() {
                let b = match a {
                    DfdlValue::Byte(v) => i128::from(*v),
                    DfdlValue::UnsignedByte(v) => i128::from(*v),
                    DfdlValue::Short(v) => i128::from(*v),
                    DfdlValue::UnsignedShort(v) => i128::from(*v),
                    DfdlValue::Int(v) => i128::from(*v),
                    DfdlValue::UnsignedInt(v) => i128::from(*v),
                    DfdlValue::Long(v) => i128::from(*v),
                    DfdlValue::UnsignedLong(v) => i128::from(*v),
                    DfdlValue::Decimal(s) if !s.trim().contains('.') => {
                        s.trim().parse::<i128>().map_err(|_| {
                            DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:setBits bit argument must be an integer",
                            )
                        })?
                    }
                    _ => {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdl:setBits bit argument must be an integer",
                        ));
                    }
                };
                if b != 0 && b != 1 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: dfdl:setBits bit {} must be 0 or 1, got {}",
                            idx.saturating_add(1),
                            b
                        ),
                    ));
                }
                if b == 1 {
                    acc |= 1u8 << (idx as u32);
                }
            }
            Ok(DfdlValue::UnsignedByte(acc))
        }
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    inner().transpose()
}
