//! Element `dfdl:valueLength` and bit-level length computation.

use alloc::string::String;
use dfdl_core::expr::path::InfosetPath;
use dfdl_infoset::state::ElementState;
use dfdl_infoset::tree::{InfosetElement, InfosetNode};
use dfdl_infoset::DfdlValue;

use super::encoding_escape::*;
use crate::context::ExprContext;
use crate::try_eval_prop_str_with_ctx;
use dfdl_types::error::DFDLResult;

/// Estimates the encoded value length in **bits** for `elem` under optional `schema`.
///
/// Implements the infoset-driven length calculation used by `dfdl:valueLength` and
/// unparser length estimation when direct physical stream positions are unavailable
/// (for instance on synthesized/unparsed elements or `Nil`/`Empty` representations):
/// - **`ElementState::Empty` (leaf)**: returns 0 bits unless the element has an
///   `EscapeBlock` scheme with `generateEscapeBlock="always"`, in which case it
///   returns the encoded bit length of `escapeBlockStart` + `escapeBlockEnd`.
/// - **`ElementState::Nil`**: computes the first `nilValue` candidate's bit length for
///   `LiteralValue`, the explicit `length` in `lengthUnits` for `LiteralCharacter`, or
///   recurses on a coerced synthetic value for `LogicalValue`.
/// - **`ElementState::Value(v)`**: coerces `v` to the term's simple type, then handles
///   `HexBinary` (`bytes * 8`), `String` (applying `apply_escape_scheme_for_elem` for
///   unparsed elements without `elem.location`), text representations (zoned/radix/zeroRep/
///   formatted numbers, text booleans, formatted calendar values), and binary
///   representations (explicit length, 32-bit implicit boolean, packed/BCD/IBM4690,
///   scaled two's-complement decimal, binary calendar seconds/milliseconds, and
///   unschematized byte-width defaults).
/// - **Complex / parent states (`_`)**: sums child element value lengths recursively,
///   adding prefixed length prefixes (`lengthKind="prefixed"`) and child framing
///   delimited (`initiator` / `terminator`) that belong to a parent element's value
///   region.
///
/// # Dispatch Summary
///
/// ```text
/// ElementState::Empty (leaf) ──► EscapeBlock + Always? ──► bit_len(start) + bit_len(end) : 0
/// ElementState::Nil          ──► LiteralValue            ──► bit_len(first_nil_decoded)
///                            ──► LiteralCharacter        ──► length * unit_bits
///                            ──► LogicalValue            ──► coerce(first_nil) -> recurse
/// ElementState::Value(v)     ──► coerce(v, simple_type)
///                            ──► HexBinary               ──► bytes * 8
///                            ──► String                  ──► parsed ? raw : escape_scheme -> bit_len
///                            ──► Text (Numeric/Bool/Cal) ──► format -> bit_len
///                            ──► Binary (Explicit/Bool/Packed/BCD/Decimal/Cal) -> bit width
///                            ──► Fallback                ──► default_bytes * 8
/// Complex / Container (`_`)  ──► sum(child_bits + child_prefix_bits + child_delim_bits)
/// ```
///
/// # Arguments
///
/// - `elem`: Target infoset element node whose value length is estimated.
/// - `schema`: Optional semantic schema providing types, framing, and escape schemes.
/// - `current_path`: Infoset path of `elem` (used to look up terms and evaluate dynamic properties).
/// - `ctx`: Optional evaluation context for dynamic properties (`encoding`, `length`, `nilValue`, etc.).
///
/// # Returns
///
/// Estimated value length in **bits** (0 when empty/nil without schema or unmeasurable).
///
/// # Edge Cases
///
/// - When `schema` is `None` or the element has no matching `SemanticTerm`, returns
///   `0` bits for `Empty`/`Nil`/`_`, and uses `DfdlValue` default byte widths (`* 8`)
///   for `ElementState::Value`.
/// - For `ElementState::Value` with `DfdlSimpleType::String`, parsed elements
///   (`elem.location.is_some()`) measure the stored logical text directly, while unparsed
///   synthesized elements (`elem.location.is_none()`) first apply `apply_escape_scheme_for_elem`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` and framing)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`escapeBlock` / `generateEscapeBlock`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
#[doc(hidden)]
pub fn calc_elem_value_length_bits(
    elem: &InfosetElement,
    schema: Option<&dfdl_sir::semantic::SemanticSchema>,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> DFDLResult<usize> {
    /// Resolves the `SemanticTerm` for `elem` within `sch`.
    fn find_elem_term<'a>(
        sch: &'a dfdl_sir::semantic::SemanticSchema,
        elem: &InfosetElement,
        current_path: &InfosetPath,
    ) -> Option<&'a dfdl_sir::semantic::SemanticTerm> {
        // Prefer path-qualified term resolution to disambiguate same-named local elements.
        sch.find_term_by_path(current_path).or_else(|| {
            sch.find_term_by_name(&elem.name.local_name)
                .and_then(|id| sch.semantic_term(id))
        })
    }
    match &elem.state {
        // Empty leaf elements normally have zero value bits, except when an escapeBlock
        // scheme mandates emitting `escapeBlockStart` + `escapeBlockEnd` even when empty.
        // Note: empty elements that still hold child nodes fall through to the complex branch.
        ElementState::Empty if elem.children.is_empty() => {
            if let Some(sch) = schema {
                if let Some(term) = find_elem_term(sch, elem, current_path) {
                    if let Some(scheme) = sch.term_escape_scheme(term.id) {
                        // Only `escapeKind="escapeBlock"` with `generateEscapeBlock="always"`
                        // produces non-empty output bytes for an empty string value.
                        if scheme.escape_kind == dfdl_sir::types::EscapeKind::EscapeBlock
                            && scheme.generate_escape_block
                                == dfdl_sir::types::GenerateEscapeBlock::Always
                        {
                            let eff_enc =
                                resolve_semantic_term_encoding(sch, term, ctx, current_path)?;
                            let bs = scheme.escape_block_start.as_deref().unwrap_or("");
                            let be = scheme.escape_block_end.as_deref().unwrap_or("");
                            return Ok(encoded_text_bit_len(bs, &eff_enc)
                                .saturating_add(encoded_text_bit_len(be, &eff_enc)));
                        }
                    }
                }
            }
            Ok(0)
        }
        // Nil elements derive their physical value length from `dfdl:nilKind` and `dfdl:nilValue`.
        ElementState::Nil => {
            if let Some(sch) = schema {
                if let Some(term) = find_elem_term(sch, elem, current_path) {
                    let eff_enc = resolve_semantic_term_encoding(sch, term, ctx, current_path)?;
                    // `nil_kind` defaults to `LiteralValue` when `term_nil_plan` is absent;
                    // unparsing always emits the first whitespace-separated token of `nilValue`.
                    let nil_kind = sch
                        .term_nil_plan(term.id)
                        .map_or_else(dfdl_sir::types::NilKind::default, |n| n.nil_kind);
                    let nil_value_raw = sch
                        .term_nil_plan(term.id)
                        .and_then(|n| n.nil_value.as_deref());
                    if nil_kind == dfdl_sir::types::NilKind::LiteralValue {
                        // LiteralValue measures the first whitespace-delimited nilValue token
                        // (the canonical unparsing choice in DFDL §13.15).
                        if let Some(nil_raw) = nil_value_raw {
                            // Evaluate dynamic `nilValue` via SIR or fallback property parser.
                            let eval_raw = match eval_sir_dynamic_str(
                                sch,
                                term.id,
                                dfdl_sir::semantic::ExprOrigin::DynamicProperty("nilValue"),
                                None,
                                ctx,
                                current_path,
                            )? {
                                Some(s) => Some(s),
                                None if dfdl_core::expr::is_expression(nil_raw) => {
                                    try_eval_prop_str_with_ctx(nil_raw, ctx, current_path)?
                                }
                                None => None,
                            };
                            let src = eval_raw.as_deref().unwrap_or(nil_raw);
                            // Decode DFDL character entities (e.g. `%NUL;`) before measuring bits.
                            if let Some(first_nil) = src.split_whitespace().next() {
                                let decoded = dfdl_core::properties::decode_dfdl_character_entities(
                                    first_nil,
                                );
                                return Ok(encoded_text_bit_len(&decoded, &eff_enc));
                            }
                        }
                    } else if nil_kind == dfdl_sir::types::NilKind::LiteralCharacter {
                        // LiteralCharacter fills the element's entire explicit length in `lengthUnits`;
                        // the actual padding character does not change the occupied bit span.
                        if let Some(len) = resolve_term_length_usize(sch, term, ctx, current_path)?
                        {
                            // Convert explicit length from schema `lengthUnits` into bits.
                            return Ok(match term.framing.length_units {
                                dfdl_sir::types::LengthUnits::Bits => len,
                                dfdl_sir::types::LengthUnits::Bytes => len.saturating_mul(8),
                                dfdl_sir::types::LengthUnits::Characters => len.saturating_mul(
                                    dfdl_core::encoding::encoding_char_width_bits(eff_enc),
                                ),
                            });
                        }
                    } else if nil_kind == dfdl_sir::types::NilKind::LogicalValue {
                        // LogicalValue formats the coerced `nilValue` according to the element's
                        // type representation (e.g. binary int or formatted text number).
                        if let (Some(st), Some(nil_raw)) = (term.simple_type(), nil_value_raw) {
                            // Resolve dynamic `nilValue` expression if present before tokenizing.
                            let eval_raw = match eval_sir_dynamic_str(
                                sch,
                                term.id,
                                dfdl_sir::semantic::ExprOrigin::DynamicProperty("nilValue"),
                                None,
                                ctx,
                                current_path,
                            )? {
                                Some(s) => Some(s),
                                None if dfdl_core::expr::is_expression(nil_raw) => {
                                    try_eval_prop_str_with_ctx(nil_raw, ctx, current_path)?
                                }
                                None => None,
                            };
                            let src = eval_raw.as_deref().unwrap_or(nil_raw);
                            if let Some(first_nil) = src.split_whitespace().next() {
                                let decoded = dfdl_core::properties::decode_dfdl_character_entities(
                                    first_nil,
                                );
                                // Coerce the decoded nil token into the element's logical simple type,
                                // propagating coercion errors instead of substituting empty string.
                                let coerced =
                                    dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                        &DfdlValue::String(decoded),
                                        &st,
                                        is_term_positive_int(term),
                                    )?;
                                // Synthesize a simple `ElementState::Value` node and recurse once
                                // so representation-specific formatting/width logic runs uniformly.
                                let synth = InfosetElement::simple(
                                    elem.name.clone(),
                                    ElementState::Value(coerced),
                                );
                                return calc_elem_value_length_bits(
                                    &synth,
                                    schema,
                                    current_path,
                                    ctx,
                                );
                            }
                        }
                    }
                }
            }
            Ok(0)
        }
        // Simple elements holding a logical value: format or measure according to schema type & rep.
        ElementState::Value(v) => {
            if let Some(sch) = schema {
                if let Some(term) = find_elem_term(sch, elem, current_path) {
                    let eff_enc = resolve_semantic_term_encoding(sch, term, ctx, current_path)?;
                    let elem_simple_type = term.simple_type();
                    // Coerce infoset value to the schema's declared simple type when available
                    // (e.g. a String "42" for an xs:int element must be measured as an integer,
                    // not as a 2-byte ASCII string).
                    let coerced_val;
                    let v = if let Some(ref st) = elem_simple_type {
                        coerced_val =
                            dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                v,
                                st,
                                is_term_positive_int(term),
                            )
                            .unwrap_or_else(|_| v.clone());
                        &coerced_val
                    } else {
                        v
                    };
                    if let Some(ref st) = elem_simple_type {
                        // Raw HexBinary values always occupy 8 bits per byte regardless of representation.
                        if let DfdlValue::HexBinary(b) = v {
                            return Ok(b.len().saturating_mul(8));
                        }
                        if *st == dfdl_infoset::DfdlSimpleType::String {
                            // Render string value; parsed nodes already contain wire-escaped text,
                            // whereas unparsed nodes require `dfdl:escapeScheme` expansion.
                            let s = alloc::format!("{}", v);
                            let text = if elem.location.is_some() {
                                // Parsed elements already store the unescaped, trimmed logical value.
                                s
                            } else {
                                // Unparsed/synthesized strings need escape-scheme expansion to match
                                // what the unparser will emit to the output bitstream.
                                apply_escape_scheme_for_elem(&s, schema, term, current_path, ctx)?
                            };
                            // Convert escaped string into encoded bit count using `eff_enc`.
                            return Ok(encoded_text_bit_len(&text, &eff_enc));
                        }
                        if *st == dfdl_infoset::DfdlSimpleType::HexBinary {
                            // Uncoerced hex string fallback: two hex chars equal one byte.
                            let bytes = match v {
                                DfdlValue::HexBinary(b) => b.len(),
                                _ => {
                                    // Trim whitespace before dividing hex digit count by 2.
                                    let s = alloc::format!("{}", v);
                                    s.trim().len() / 2
                                }
                            };
                            return Ok(bytes.saturating_mul(8));
                        }
                    }
                    // Look up optional `TextFormat` (used by text numbers, booleans, and binary decimal fallback).
                    let tf = sch.term_text_format(term.id);
                    if term.framing.representation == dfdl_sir::types::Representation::Text {
                        // Text representation: format numbers, booleans, and calendars according
                        // to `TextFormat` and `CalendarPlan` properties before measuring encoding bits.
                        // Enumerating numeric variants avoids formatting strings/booleans/calendars as numbers.
                        let is_numeric = matches!(
                            v,
                            DfdlValue::Float(_)
                                | DfdlValue::Double(_)
                                | DfdlValue::Decimal(_)
                                | DfdlValue::Int(_)
                                | DfdlValue::Long(_)
                                | DfdlValue::Short(_)
                                | DfdlValue::Byte(_)
                                | DfdlValue::UnsignedInt(_)
                                | DfdlValue::UnsignedLong(_)
                                | DfdlValue::UnsignedShort(_)
                                | DfdlValue::UnsignedByte(_)
                        );
                        if is_numeric {
                            // Extract text-number formatting properties with DFDL defaults.
                            // `textNumberRep` defaults to `Standard`; `decimalSigned` defaults to `true`.
                            let text_number_rep = tf
                                .map_or_else(dfdl_sir::types::TextNumberRep::default, |t| {
                                    t.text_number_rep
                                });
                            let decimal_signed = tf.is_none_or(|t| t.decimal_signed);
                            // Default text radix is base 10 when `textStandardBase` is omitted.
                            let text_standard_base = tf.map_or(10, |t| t.text_standard_base);
                            let compiled_num_pat =
                                tf.and_then(|t| t.compiled_number_pattern.as_deref());
                            let raw_num_pat = tf.and_then(|t| t.text_number_pattern.as_deref());
                            // Rounding mode & increment control pattern formatting precision.
                            let rounding =
                                dfdl_kernel::shared::rounding::NumberRounding::from_text_format(tf);
                            if text_number_rep == dfdl_sir::types::TextNumberRep::Zoned {
                                // Zoned decimal representation encodes sign into the trailing/leading digit.
                                let eff_st = elem_simple_type.unwrap_or_else(|| v.simple_type());
                                // Unsigned XSD types force `eff_signed = false` even if `decimalSigned="yes"`.
                                let eff_signed = dfdl_core::util::effective_binary_signed(
                                    eff_st,
                                    decimal_signed,
                                );
                                // EBCDIC vs ASCII affects which zone nibble represents positive/negative signs.
                                let is_ebcdic =
                                    eff_enc == dfdl_core::encoding::EncodingKind::Ebcdic;
                                let zoned_sign_style = tf.map_or_else(
                                    dfdl_sir::types::TextZonedSignStyle::default,
                                    |t| t.text_zoned_sign_style,
                                );
                                if let Ok(s) =
                                    dfdl_kernel::shared::numbers::encode_zoned_number_with_compiled(
                                        v,
                                        compiled_num_pat,
                                        raw_num_pat,
                                        zoned_sign_style,
                                        is_ebcdic,
                                        eff_signed,
                                        rounding,
                                    )
                                {
                                    return Ok(encoded_text_bit_len(&s, &eff_enc));
                                }
                            } else if text_standard_base != 10 {
                                // Non-base-10 integer representations (binary/octal/hex text numbers).
                                let formatted_radix = if let Some(n) =
                                    v.as_i128().filter(|&n| n >= 0)
                                {
                                    // Fast native formatting for non-negative values fitting in `i128`.
                                    match text_standard_base {
                                        2 => Some(alloc::format!("{:b}", n)),
                                        8 => Some(alloc::format!("{:o}", n)),
                                        16 => Some(alloc::format!("{:x}", n)),
                                        _ => None,
                                    }
                                } else if let DfdlValue::Decimal(dec_str) = v {
                                    // Arbitrary-precision non-negative `xs:integer` stored as `Decimal`
                                    // (exceeding `i128` range); strip optional `+` and fractional `.0`.
                                    let trimmed =
                                        dec_str.trim().strip_prefix('+').unwrap_or(dec_str.trim());
                                    if !trimmed.starts_with('-') {
                                        let int_part = trimmed.split('.').next().unwrap_or(trimmed);
                                        Some(dfdl_io::codec::decimal::convert_big_dec_to_radix(
                                            int_part,
                                            text_standard_base,
                                        ))
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some(s) = formatted_radix {
                                    return Ok(encoded_text_bit_len(&s, &eff_enc));
                                }
                            }
                            // Standard zero representation overrides pattern formatting when value == 0.
                            // Note: Zoned representation ignores `textStandardZeroRep`.
                            let zero_rep_opt = if text_number_rep
                                != dfdl_sir::types::TextNumberRep::Zoned
                                && dfdl_kernel::shared::numbers::is_numeric_zero(v)
                            {
                                // Parse the first non-empty zero representation token and decode entities.
                                tf.and_then(|t| t.text_standard_zero_rep.as_deref()).and_then(
                                    |raw_zero| {
                                        // Use the first token in the whitespace-separated zero-rep list.
                                        raw_zero
                                            .split_whitespace()
                                            .next()
                                            .filter(|first| !first.is_empty())
                                            .map(dfdl_core::properties::decode_dfdl_character_entities)
                                    },
                                )
                            } else {
                                None
                            };
                            if let Some(z) = zero_rep_opt {
                                // Zero-rep string bypasses number pattern formatting completely.
                                return Ok(encoded_text_bit_len(&z, &eff_enc));
                            }
                            // Evaluate potentially dynamic decimal, grouping, and exponent separators,
                            // propagating dynamic expression failures strictly.
                            let dec = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                    "textStandardDecimalSeparator",
                                ),
                                Some(
                                    tf.map_or(".", |t| t.text_standard_decimal_separator.as_str()),
                                ),
                                ctx,
                                current_path,
                            )?
                            .unwrap_or_else(|| String::from("."));
                            // Grouping separator defaults to `","` when unspecified.
                            let grp = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                    "textStandardGroupingSeparator",
                                ),
                                Some(
                                    tf.map_or(",", |t| t.text_standard_grouping_separator.as_str()),
                                ),
                                ctx,
                                current_path,
                            )?
                            .unwrap_or_else(|| String::from(","));
                            // Exponent representation is optional (defaults to `"E"` inside formatter).
                            let exp = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                    "textStandardExponentRep",
                                ),
                                tf.and_then(|t| t.text_standard_exponent_rep.as_deref()),
                                ctx,
                                current_path,
                            )?;
                            // DFDL allows a list of decimal separators; unparsing uses the first one.
                            let dec_first = dfdl_kernel::shared::numbers::first_decimal_sep(&dec);
                            // Render formatted text number string and compute its encoded bit width.
                            let s = dfdl_kernel::shared::numbers::format_text_number_with_compiled(
                                v,
                                raw_num_pat,
                                compiled_num_pat,
                                &dec_first,
                                &grp,
                                exp.as_deref(),
                                rounding,
                            );
                            return Ok(encoded_text_bit_len(&s, &eff_enc));
                        }
                        if let DfdlValue::Boolean(b) = v {
                            // Text boolean uses the first whitespace-separated token of
                            // `textBooleanTrueRep` / `textBooleanFalseRep` with entities decoded.
                            let (origin, raw_opt) = if *b {
                                // True branch selects `textBooleanTrueRep`.
                                (
                                    dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                        "textBooleanTrueRep",
                                    ),
                                    tf.and_then(|t| t.text_boolean_true_rep.as_deref()),
                                )
                            } else {
                                // False branch selects `textBooleanFalseRep`.
                                (
                                    dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                        "textBooleanFalseRep",
                                    ),
                                    tf.and_then(|t| t.text_boolean_false_rep.as_deref()),
                                )
                            };
                            let text_rep = if let Some(eval) = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                origin,
                                raw_opt,
                                ctx,
                                current_path,
                            )? {
                                // Unparsing emits the first alternative from the boolean rep list.
                                let first = eval.split_whitespace().next().unwrap_or("");
                                dfdl_core::properties::decode_dfdl_character_entities(first)
                            } else {
                                // Fallback to canonical XSD boolean lexical form (`"true"` / `"false"`).
                                alloc::format!("{}", v)
                            };
                            return Ok(encoded_text_bit_len(&text_rep, &eff_enc));
                        }
                        // Calendar types (Date, Time, DateTime) formatted with text representation:
                        // apply calendarPattern, calendarLanguage, and calendarTimeZone with encoding width.
                        let is_calendar = matches!(
                            v,
                            DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_)
                        );
                        if is_calendar {
                            if let Some(cal) = sch.term_calendar(term.id) {
                                if let Some(pat) = cal.pattern_raw.as_deref() {
                                    let s_val = alloc::format!("{}", v);
                                    // Evaluate optional dynamic `calendarLanguage` and `calendarTimeZone`.
                                    let eval_lang = eval_sir_dynamic_str(
                                        sch,
                                        term.id,
                                        dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                            "calendarLanguage",
                                        ),
                                        cal.language.as_deref(),
                                        ctx,
                                        current_path,
                                    )?;
                                    if let Some(ref lang) = eval_lang {
                                        dfdl_sir::common::validate_calendar_language_syntax(lang)?;
                                    }
                                    let eval_tz = eval_sir_dynamic_str(
                                        sch,
                                        term.id,
                                        dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                            "calendarTimeZone",
                                        ),
                                        cal.time_zone_raw.as_deref(),
                                        ctx,
                                        current_path,
                                    )?;
                                    // Format using compiled ICU/DFDL calendar pattern and propagate errors.
                                    let formatted =
                                        dfdl_kernel::shared::calendar::format_calendar_with_compiled_opts(
                                            &s_val,
                                            pat,
                                            &dfdl_kernel::shared::calendar::CalendarFormatOpts {
                                                compiled_pattern_opt: cal.compiled_pattern.as_ref(),
                                                lang_opt: eval_lang.as_deref(),
                                                tz_override_opt: eval_tz.as_deref(),
                                                first_day_of_week: cal.first_day_of_week,
                                                days_in_first_week: cal.days_in_first_week,
                                                observe_dst: cal.observe_dst,
                                            },
                                        )?;
                                    return Ok(encoded_text_bit_len(&formatted, &eff_enc));
                                }
                            }
                        }
                        // Fallback for remaining text simple types (e.g. AnyURI or unformatted calendar).
                        let raw_str = alloc::format!("{}", v);
                        return Ok(encoded_text_bit_len(&raw_str, &eff_enc));
                    }
                    // Binary representation: check explicit length first, then implicit binary widths.
                    if term.framing.length_kind == dfdl_sir::types::LengthKind::Explicit {
                        if let Some(len) = resolve_term_length_usize(sch, term, ctx, current_path)?
                        {
                            // Scale explicit `dfdl:length` from `lengthUnits` into bits.
                            return Ok(match term.framing.length_units {
                                dfdl_sir::types::LengthUnits::Bits => len,
                                dfdl_sir::types::LengthUnits::Bytes => len.saturating_mul(8),
                                dfdl_sir::types::LengthUnits::Characters => len.saturating_mul(
                                    dfdl_core::encoding::encoding_char_width_bits(eff_enc),
                                ),
                            });
                        }
                    }
                    if matches!(v, DfdlValue::Boolean(_)) {
                        // DFDL §13.10: implicit binary xs:boolean length is 32 bits (4 bytes).
                        return Ok(32);
                    }
                    // Inspect `BinaryFormat` to distinguish packed/BCD variants from binary two's complement.
                    let bf = sch.term_binary_format(term.id);
                    let bin_num_rep = bf
                        .map_or_else(dfdl_sir::types::BinaryNumberRep::default, |b| {
                            b.binary_number_rep
                        });
                    if matches!(
                        bin_num_rep,
                        dfdl_sir::types::BinaryNumberRep::Packed
                            | dfdl_sir::types::BinaryNumberRep::Bcd
                            | dfdl_sir::types::BinaryNumberRep::Ibm4690Packed
                    ) {
                        // Packed/BCD digit nibbles: 2 digits per byte, plus sign nibble where applicable.
                        let s = alloc::format!("{}", v);
                        let is_neg = s.trim_start().starts_with('-');
                        // At least 1 digit nibble is always present (even for `"0"`).
                        let digits = s.chars().filter(|c| c.is_ascii_digit()).count().max(1);
                        let bytes = match bin_num_rep {
                            // Standard IBM packed decimal reserves 1 trailing sign nibble.
                            dfdl_sir::types::BinaryNumberRep::Packed => {
                                digits.saturating_add(1).div_ceil(2)
                            }
                            // Unsigned BCD packs 2 decimal digits per byte with no sign nibble.
                            dfdl_sir::types::BinaryNumberRep::Bcd => digits.div_ceil(2),
                            // IBM 4690 packed adds a sign nibble only for negative values.
                            dfdl_sir::types::BinaryNumberRep::Ibm4690Packed => {
                                digits.saturating_add(usize::from(is_neg)).div_ceil(2)
                            }
                            // Unreachable due to outer `matches!`, kept exhaustive for `BinaryNumberRep`.
                            dfdl_sir::types::BinaryNumberRep::Binary => 0,
                        };
                        return Ok(bytes.saturating_mul(8));
                    }
                    if let DfdlValue::Decimal(s) = v {
                        // Implicit binary decimal: scale by virtual decimal point and find minimal
                        // two's-complement byte width.
                        let eff_st =
                            elem_simple_type.unwrap_or(dfdl_infoset::DfdlSimpleType::Decimal);
                        // Effective virtual point defaults to 0 for `xs:integer` subtypes.
                        let eff_vp = dfdl_core::util::effective_virtual_point(
                            eff_st,
                            bf.map_or(0, |b| b.binary_decimal_virtual_point),
                        );
                        // Effective signedness respects unsigned XSD types over `decimalSigned`.
                        let eff_signed = dfdl_core::util::effective_binary_signed(
                            eff_st,
                            bf.map(|b| b.decimal_signed)
                                .or_else(|| tf.map(|t| t.decimal_signed))
                                .unwrap_or(true),
                        );
                        if let Ok((is_neg, scaled)) =
                            dfdl_core::util::scale_decimal_string_exact(s, eff_vp)
                        {
                            // Minimal two's-complement representation determines implicit byte width.
                            if let Ok(bytes) =
                                dfdl_io::codec::decimal::decimal_digits_to_twos_complement_bytes(
                                    is_neg, &scaled, None, eff_signed, true,
                                )
                            {
                                return Ok(bytes.len().saturating_mul(8));
                            }
                        }
                    }
                    if matches!(
                        v,
                        DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_)
                    ) {
                        // Implicit binary calendar widths: 32-bit seconds vs 64-bit milliseconds.
                        let bin_cal_rep = sch
                            .term_calendar(term.id)
                            .map_or_else(dfdl_sir::types::BinaryCalendarRep::default, |c| {
                                c.binary_rep
                            });
                        return Ok(match bin_cal_rep {
                            dfdl_sir::types::BinaryCalendarRep::BinarySeconds => 32,
                            dfdl_sir::types::BinaryCalendarRep::BinaryMilliseconds => 64,
                            // Packed/BCD binary calendar variants fallback to 32-bit when unexplicit.
                            _ => 32,
                        });
                    }
                }
            }
            // Fallback byte sizes when no schema term is found or no explicit/packed format applies.
            // Uses ISO 8601 lexical length for unschematized calendars and native bit widths for primitives.
            let mut cal_buf = dfdl_infoset::IsoStackBuf::new();
            let default_bytes = match v {
                DfdlValue::String(s) | DfdlValue::Decimal(s) => s.len(),
                DfdlValue::HexBinary(b) => b.len(),
                DfdlValue::DateTime(c) => c.as_str_in(&mut cal_buf).len(),
                DfdlValue::Date(c) => c.as_str_in(&mut cal_buf).len(),
                DfdlValue::Time(c) => c.as_str_in(&mut cal_buf).len(),
                // Fixed-width binary numeric primitives (4, 8, 2, 1 bytes respectively).
                DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) | DfdlValue::Float(_) => 4,
                DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) | DfdlValue::Double(_) => 8,
                DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 2,
                DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) | DfdlValue::Boolean(_) => 1,
            };
            Ok(default_bytes.saturating_mul(8))
        }
        // Complex element (or container with children): sum child value bits plus child framing
        // (prefixed length headers, initiators, and terminators) that sit inside the parent's value.
        // The parent element's own initiator/terminator are excluded because they lie outside valueLength.
        _ => {
            let mut total = 0usize;
            for child in &elem.children {
                match child {
                    InfosetNode::Element(sub) => {
                        // Extend `current_path` with each child's local name for nested term lookups.
                        let mut sub_path = current_path.clone();
                        sub_path.try_push(&sub.name.local_name)?;
                        let sub_bits = calc_elem_value_length_bits(sub, schema, &sub_path, ctx)?;
                        total = total.saturating_add(sub_bits);
                        if let Some(sch) = schema {
                            if let Some(term) = sch.find_term_by_path(&sub_path) {
                                let ext_framing = sch.term_extended_framing(term.id);
                                // Prefixed child elements contribute their prefix integer width
                                // (defaulting to 2 bytes when `prefixLengthType` is unspecified).
                                if term.framing.length_kind == dfdl_sir::types::LengthKind::Prefixed
                                {
                                    let prefix_bytes = ext_framing
                                        .and_then(|e| e.prefix_length_type.as_ref())
                                        .map(|d| d.prefix_bytes())
                                        .unwrap_or(2);
                                    total = total.saturating_add(prefix_bytes.saturating_mul(8));
                                }
                                let child_enc =
                                    resolve_semantic_term_encoding(sch, term, ctx, &sub_path)?;
                                // Measure child terminator and initiator using evaluated dynamic
                                // expressions (not raw `{ ... }` source strings) and child encoding.
                                for (delim_kind, prop_name) in [
                                    (term.framing.terminator, "terminator"),
                                    (term.framing.initiator, "initiator"),
                                ] {
                                    let delim_val = match delim_kind {
                                        dfdl_sir::semantic::DelimiterKind::None => None,
                                        dfdl_sir::semantic::DelimiterKind::Static(sd_id) => sch
                                            .static_delim(sd_id)
                                            .map(|sd| String::from(sd.raw.as_ref())),
                                        dfdl_sir::semantic::DelimiterKind::Dynamic => {
                                            eval_sir_dynamic_str(
                                                sch,
                                                term.id,
                                                dfdl_sir::semantic::ExprOrigin::DynamicProperty(
                                                    prop_name,
                                                ),
                                                None,
                                                ctx,
                                                &sub_path,
                                            )?
                                        }
                                    };
                                    if let Some(raw_delim) = delim_val.filter(|s| !s.is_empty()) {
                                        let first_alt =
                                            dfdl_kernel::shared::delimiters::first_delimiter_alternative(
                                                &raw_delim,
                                            );
                                        let decoded =
                                            dfdl_core::properties::decode_dfdl_character_entities(
                                                first_alt,
                                            );
                                        total = total.saturating_add(encoded_text_bit_len(
                                            &decoded,
                                            &child_enc,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(total)
        }
    }
}

/// Test convenience wrapper around `calc_elem_value_length_bits` returning whole **bytes**.
///
/// Divides the estimated bit count by 8 (floor division).
///
/// # Arguments
///
/// - `elem`: Target infoset element node.
/// - `schema`: Optional semantic schema.
/// - `current_path`: Infoset path of `elem`.
/// - `ctx`: Optional evaluation context.
///
/// # Returns
///
/// Estimated value length in whole bytes (`bits / 8`), or `0` if estimation fails.
#[doc(hidden)]
pub fn calc_elem_value_length(
    elem: &InfosetElement,
    schema: Option<&dfdl_sir::semantic::SemanticSchema>,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> usize {
    calc_elem_value_length_bits(elem, schema, current_path, ctx)
        .map(|bits| bits / 8)
        .unwrap_or(0)
}
