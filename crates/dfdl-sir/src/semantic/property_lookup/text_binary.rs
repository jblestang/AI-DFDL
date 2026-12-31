//! DFDL §13.1–§13.7 (representation, escape scheme, text/binary numbers) property lookup.

use alloc::borrow::Cow;
use alloc::string::String;

use crate::types::{
    BinaryFloatRep, BinaryNumberCheckPolicy, BinaryNumberRep,
    TextJustification, TextNumberCheckPolicy, TextNumberRep,
    TextNumberRoundingMode, TextZonedSignStyle,
};
use dfdl_core::expr::PropertyKey;
use dfdl_types::error::DFDLResult;

use crate::semantic::expr_plan::DynamicPropertyKey;
use super::LookupCtx;

/// Resolves properties belonging to this category; returns `None` if `key` is handled elsewhere.
pub(super) fn lookup<'a>(
    ctx: &LookupCtx<'a, '_>,
    key: PropertyKey,
) -> DFDLResult<Option<Cow<'a, str>>> {
    let LookupCtx {
        schema,
        term_id,
        term,
        framing,
        ext,
        pi,
        text_fmt,
        bin_fmt,
        cal,
        nil_plan,
        sde,
        yes_no,
    } = *ctx;
    let _ = (schema, term_id, term, framing, ext, pi, text_fmt, bin_fmt, cal, nil_plan, sde, yes_no);
    let res = match key {
            // §13.1–§13.4 Representation, Text Common & String
            // Physical representation (`text` or `binary`, DFDL §13.1).
            PropertyKey::Representation => Ok(Cow::Borrowed(framing.representation.as_str())),
            // Bidirectional reordering is not enabled (`"no"` matches HIR `ResolvedProperties`).
            PropertyKey::TextBidi => Ok(Cow::Borrowed("no")),
            // Optional bidi sub-properties (DFDL §13.3): SDE unless explicitly populated on `text_fmt.text_bidi`.
            // Bidi text ordering (`implicit` vs `visual`).
            PropertyKey::TextBidiTextOrdering => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.text_ordering.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi base orientation (`leftToRight` vs `rightToLeft`).
            PropertyKey::TextBidiOrientation => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.orientation.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi symmetric character swapping flag (`yes` vs `no`).
            PropertyKey::TextBidiSymmetric => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.symmetric.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi Arabic/contextual text shaping flag (`shaped` vs `nominal`).
            PropertyKey::TextBidiTextShaped => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.text_shaped.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi numeral shaping mode (`nominal`, `national`, `contextual`).
            PropertyKey::TextBidiNumeralShapes => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.numeral_shapes.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Text padding strategy on unparse (`none` vs `padChar`, DFDL §13.2).
            PropertyKey::TextPadKind => Ok(Cow::Borrowed(framing.text_pad_kind.as_str())),
            // Text trimming strategy on parse (`none`, `padChar`, `head`, `tail`, `both`, DFDL §13.2).
            PropertyKey::TextTrimKind => Ok(Cow::Borrowed(framing.text_trim_kind.as_str())),
            // Minimum padded output length in `lengthUnits` (`0` disables minimum padding, DFDL §13.2).
            PropertyKey::TextOutputMinLength => Ok(Cow::Owned(alloc::format!(
                "{}",
                framing.text_output_min_length
            ))),
            // String justification defaults to `Left` when `text_fmt` is default-elided (DFDL §13.4).
            PropertyKey::TextStringJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Left, |t| t.text_string_justification)
                    .as_str(),
            )),
            // String pad character defaults to ASCII space `" "` when `text_fmt` is default-elided.
            PropertyKey::TextStringPadCharacter => Ok(Cow::Borrowed(
                text_fmt.map_or(" ", |t| t.text_pad_char.as_str()),
            )),
            // Whether over-long explicit-length strings are truncated on unparse (DFDL §13.4).
            PropertyKey::TruncateSpecifiedLengthString => {
                Ok(yes_no(framing.truncate_specified_length_string))
            }

            // §13.2.1 EscapeScheme
            // Referenced `dfdl:defineEscapeScheme` QName string; SDE when no scheme reference was declared.
            PropertyKey::EscapeSchemeRef => pi
                .and_then(|p| p.escape_scheme_ref.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Escape-scheme kind (`escapeCharacter` vs `escapeBlock`), requiring an active escape scheme.
            PropertyKey::EscapeKind => Ok(Cow::Borrowed(
                schema.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .escape_kind
                    .as_str(),
            )),
            // Single escape character or `{ expr }` text; SDE when absent or scheme uses `escapeBlock`.
            PropertyKey::EscapeCharacter => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::EscapeCharacter))
                .or(schema
                    .term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .escape_character
                    .as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeEscapeCharacter => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::EscapeEscapeCharacter))
                .or(schema
                    .term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .escape_escape_character
                    .as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Opening block delimiter for `escapeKind="escapeBlock"`; SDE if absent.
            PropertyKey::EscapeBlockStart => schema
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_block_start
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Closing block delimiter for `escapeKind="escapeBlock"`; SDE if absent.
            PropertyKey::EscapeBlockEnd => schema
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_block_end
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Reconstruct space-separated DFDL list string from the lowered `Vec<char>` (empty -> `""`).
            PropertyKey::ExtraEscapedCharacters => {
                // Require an attached escape scheme; missing scheme raises SDE.
                let esc = schema.term_escape_scheme(term_id).ok_or_else(sde)?;
                // Avoid heap allocation when no extra escaped characters were declared.
                if esc.extra_escaped_characters.is_empty() {
                    Ok(Cow::Borrowed(""))
                } else {
                    // Join characters with single ASCII spaces to match DFDL XML attribute syntax.
                    let mut out = String::new();
                    for (idx, ch) in esc.extra_escaped_characters.iter().enumerate() {
                        // Separate adjacent characters without introducing a trailing space.
                        if idx > 0 {
                            out.push(' ');
                        }
                        out.push(*ch);
                    }
                    Ok(Cow::Owned(out))
                }
            }
            // Policy controlling escape-character retention (`escapeNeeded` vs `always`).
            PropertyKey::EscapeCharacterPolicy => Ok(Cow::Borrowed(
                schema.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .escape_character_policy
                    .as_str(),
            )),
            // Policy controlling when escape blocks are emitted on unparse (`whenNeeded` vs `always`).
            PropertyKey::GenerateEscapeBlock => Ok(Cow::Borrowed(
                schema.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .generate_escape_block
                    .as_str(),
            )),

            // §13.5–§13.7 Text & Binary Numbers
            // `decimalSigned` spans both text and binary decimals; prefer `text_fmt`, then `bin_fmt`,
            // falling back to `true` (`"yes"`) when both plans were default-elided.
            PropertyKey::DecimalSigned => Ok(yes_no(
                text_fmt
                    .map(|t| t.decimal_signed)
                    .or_else(|| bin_fmt.map(|b| b.decimal_signed))
                    .unwrap_or(true),
            )),
            // Text number encoding (`standard` vs `zoned`), defaulting when `text_fmt` is elided.
            PropertyKey::TextNumberRep => Ok(Cow::Borrowed(
                text_fmt
                    .map_or_else(TextNumberRep::default, |t| t.text_number_rep)
                    .as_str(),
            )),
            // Strict vs lax pattern conformance policy (`lax` default).
            PropertyKey::TextNumberCheckPolicy => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextNumberCheckPolicy::Lax, |t| t.text_number_check_policy)
                    .as_str(),
            )),
            // Text number justification defaults to `Right` (unlike strings/booleans which default to `Left`).
            PropertyKey::TextNumberJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Right, |t| t.text_number_justification)
                    .as_str(),
            )),
            // Numeric radix (`2`, `8`, `10`, or `16`), defaulting to base `10`.
            PropertyKey::TextStandardBase => Ok(Cow::Owned(alloc::format!(
                "{}",
                text_fmt.map_or(10, |t| t.text_standard_base)
            ))),
            // ICU-style text number pattern (DFDL §13.6); SDE when unset.
            PropertyKey::TextNumberPattern => text_fmt
                .and_then(|t| t.text_number_pattern.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Decimal separator defaults to `"."` when `text_fmt` is default-elided (DFDL §13.6).
            PropertyKey::TextStandardDecimalSeparator => Ok(Cow::Borrowed(
                pi.and_then(|p| {
                    p.dyn_prop_raw(DynamicPropertyKey::TextStandardDecimalSeparator)
                })
                .unwrap_or_else(|| {
                    text_fmt.map_or(".", |t| t.text_standard_decimal_separator.as_str())
                }),
            )),
            PropertyKey::TextStandardGroupingSeparator => Ok(Cow::Borrowed(
                pi.and_then(|p| {
                    p.dyn_prop_raw(DynamicPropertyKey::TextStandardGroupingSeparator)
                })
                .unwrap_or_else(|| {
                    text_fmt.map_or(",", |t| t.text_standard_grouping_separator.as_str())
                }),
            )),
            PropertyKey::TextStandardExponentRep => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::TextStandardExponentRep))
                .or_else(|| text_fmt.and_then(|t| t.text_standard_exponent_rep.as_deref()))
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Text number pad character (DFDL §13.6); SDE unless explicitly set on `text_fmt`.
            PropertyKey::TextNumberPadCharacter => text_fmt
                .and_then(|t| t.text_number_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Textual token representing IEEE NaN (DFDL §13.6); SDE if unset.
            PropertyKey::TextStandardNaNRep => text_fmt
                .and_then(|t| t.text_standard_nan_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Textual token representing IEEE +/-Infinity (DFDL §13.6); SDE if unset.
            PropertyKey::TextStandardInfinityRep => text_fmt
                .and_then(|t| t.text_standard_infinity_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Textual representation(s) for zero (DFDL §13.6); SDE if unset.
            PropertyKey::TextStandardZeroRep => text_fmt
                .and_then(|t| t.text_standard_zero_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Rounding strategy flag (`"explicit"` vs `"pattern"` default, DFDL §13.7.1).
            PropertyKey::TextNumberRounding => Ok(Cow::Borrowed(
                // `text_fmt == None` implies `"pattern"` rounding via default elision.
                if text_fmt.is_some_and(|t| t.text_number_rounding_explicit) {
                    "explicit"
                } else {
                    "pattern"
                },
            )),
            // Rounding tie-breaking mode, defaulting to `roundHalfEven`.
            PropertyKey::TextNumberRoundingMode => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextNumberRoundingMode::RoundHalfEven, |t| {
                        t.text_number_rounding_mode
                    })
                    .as_str(),
            )),
            // Explicit rounding increment string; SDE unless configured on `text_fmt`.
            PropertyKey::TextNumberRoundingIncrement => text_fmt
                .and_then(|t| t.text_number_rounding_increment.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Zoned decimal overpunch sign encoding style (`asciiStandard`, `asciiTranslatedEBCDIC`, etc.).
            PropertyKey::TextZonedSignStyle => Ok(Cow::Borrowed(
                text_fmt
                    .map_or_else(TextZonedSignStyle::default, |t| t.text_zoned_sign_style)
                    .as_str(),
            )),
            // Binary integer/decimal encoding (`binary`, `packed`, `bcd`, `ibm4690Packed`).
            PropertyKey::BinaryNumberRep => Ok(Cow::Borrowed(
                bin_fmt
                    .map_or_else(BinaryNumberRep::default, |b| b.binary_number_rep)
                    .as_str(),
            )),
            // Base-10 virtual decimal scaling exponent (positive shifts right, negative left; default `0`).
            PropertyKey::BinaryDecimalVirtualPoint => Ok(Cow::Owned(alloc::format!(
                "{}",
                bin_fmt.map_or(0, |b| b.binary_decimal_virtual_point)
            ))),
            // Prefer raw `{ expr }` text when `binaryFloatRep` is dynamic; otherwise static IEEE/IBM enum.
            PropertyKey::BinaryFloatRep => {
                if let Some(raw) = pi
                    .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::BinaryFloatRep))
                    .or_else(|| bin_fmt.and_then(|b| b.binary_float_rep_raw.as_deref()))
                {
                    Ok(Cow::Borrowed(raw))
                } else {
                    Ok(Cow::Borrowed(
                        bin_fmt
                            .map_or_else(BinaryFloatRep::default, |b| b.binary_float_rep)
                            .as_str(),
                    ))
                }
            }
            // Packed/BCD nibble validation policy (`lax` vs `strict`).
            PropertyKey::BinaryNumberCheckPolicy => Ok(Cow::Borrowed(
                bin_fmt
                    .map_or_else(BinaryNumberCheckPolicy::default, |b| {
                        b.binary_number_check_policy
                    })
                    .as_str(),
            )),
            // Custom 4-nibble packed sign codes string; SDE when not specified.
            PropertyKey::BinaryPackedSignCodes => bin_fmt
                .and_then(|b| b.binary_packed_sign_codes.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),


        _ => return Ok(None),
    };
    res.map(Some)
}
