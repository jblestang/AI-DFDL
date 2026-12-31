//! DFDL §11 (common) and §12 (framing, delimiters, length) property lookup.

use alloc::borrow::Cow;

use dfdl_core::expr::PropertyKey;
use dfdl_types::error::DFDLResult;

use crate::semantic::expr_plan::DynamicPropertyKey;
use crate::semantic::framing::DelimiterKind;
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
            // §11 Common
            // Prefer raw `{ expr }` expression text when `byteOrder` is dynamic; otherwise static enum.
            PropertyKey::ByteOrder => Ok(Cow::Borrowed(
                pi.and_then(|p| p.byte_order_raw.as_deref())
                    .unwrap_or_else(|| framing.byte_order.as_str()),
            )),
            // Static bit order within bytes (`mostSignificantBitFirst` or `leastSignificantBitFirst`).
            PropertyKey::BitOrder => Ok(Cow::Borrowed(framing.bit_order.as_str())),
            // Prefer raw `{ expr }` text when `encoding` is dynamic; otherwise resolve interned EncodingId.
            PropertyKey::Encoding => Ok(Cow::Borrowed(
                pi.and_then(|p| p.encoding_raw.as_deref())
                    .unwrap_or_else(|| schema.encoding(framing.encoding_id).as_str()),
            )),
            // Guard `encodingErrorPolicy` with `encoding_error_policy_defined`: when `pi` is `None`,
            // default elision implies `encoding_error_policy_defined == true` per `PropertyIntrospectionPlan::default`.
            PropertyKey::EncodingErrorPolicy => {
                // Reject schema components where `encodingErrorPolicy` was never in scope.
                if !pi.is_none_or(|p| p.encoding_error_policy_defined) {
                    Err((sde)())
                } else {
                    // Map boolean error flag to DFDL `"error"` / `"replace"` tokens.
                    Ok(Cow::Borrowed(if framing.encoding_error_policy_error {
                        "error"
                    } else {
                        "replace"
                    }))
                }
            }
            // UTF-16 code unit handling (`fixed` vs `variable`, DFDL §11.1).
            PropertyKey::Utf16Width => Ok(Cow::Borrowed(framing.utf16_width.as_str())),
            // Case-insensitive delimiter/literal matching flag (`"yes"` / `"no"`).
            PropertyKey::IgnoreCase => Ok(yes_no(framing.ignore_case)),

            // §12.1–§12.2 Framing & Delimiters
            // Return `"implicit"` when alignment was declared implicit (or 0 sentinel); else integer.
            PropertyKey::Alignment => {
                // Distinguish explicit `alignment="1"` from `alignment="implicit"`.
                let is_implicit = pi.is_some_and(|p| p.alignment_is_implicit);
                // Default-elided `PropertyIntrospectionPlan` implies byte alignment `1`.
                let align_raw = pi.map_or(1, |p| p.alignment);
                // Map `alignment="implicit"` or sentinel `0` to `"implicit"`; format positive integers.
                Ok(if is_implicit || align_raw == 0 {
                    Cow::Borrowed("implicit")
                } else {
                    Cow::Owned(alloc::format!("{}", align_raw))
                })
            }
            // Alignment units (`bits` or `bytes`), defaulting to `AlignmentUnits::default()` when elided.
            PropertyKey::AlignmentUnits => Ok(Cow::Borrowed(
                pi.map_or_else(Default::default, |p| p.alignment_units)
                    .as_str(),
            )),
            // Automatic padding vs manual assertion alignment mode (`dfdl:alignmentKind`).
            PropertyKey::AlignmentKind => Ok(Cow::Borrowed(framing.alignment_kind.as_str())),
            // Leading skip count before alignment fill in `alignmentUnits` (default `0`).
            PropertyKey::LeadingSkip => Ok(Cow::Owned(alloc::format!(
                "{}",
                pi.map_or(0, |p| p.leading_skip)
            ))),
            // Trailing skip count after terminator in `alignmentUnits` (default `0`).
            PropertyKey::TrailingSkip => Ok(Cow::Owned(alloc::format!(
                "{}",
                pi.map_or(0, |p| p.trailing_skip)
            ))),
            // Prefer raw entity/char text; otherwise guard with `fill_byte_defined` and format
            // printable ASCII literally or non-printable bytes as DFDL `%#rXX;` raw byte entities.
            PropertyKey::FillByte => {
                // Return preserved raw entity or character literal when captured during lowering.
                if let Some(raw) = pi.and_then(|p| p.fill_byte_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                // Raise SDE when `dfdl:fillByte` was never defined on this component.
                } else if !framing.fill_byte_defined {
                    Err((sde)())
                // Format printable ASCII bytes (including space) as single-character strings.
                } else if framing.fill_byte.is_ascii_graphic() || framing.fill_byte == b' ' {
                    Ok(Cow::Owned(alloc::format!("{}", framing.fill_byte as char)))
                // Format non-printable or high bytes as uppercase DFDL raw hex entities.
                } else {
                    Ok(Cow::Owned(alloc::format!("%#r{:02X};", framing.fill_byte)))
                }
            }
            // Initiator delimiter: resolve static pool entry, dynamic raw expression, or explicit `""`
            // (distinguishing explicit empty `initiator=""` via `initiator_defined` from unset -> SDE).
            PropertyKey::Initiator => {
                if let Some(raw) = pi.and_then(|p| p.initiator_dyn_raw.as_deref()) {
                    return Ok(Some(Cow::Borrowed(raw)));
                }
                match framing.initiator {
                    DelimiterKind::Static(sd_id) => schema
                        .static_delim(sd_id)
                        .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                        .ok_or_else(sde),
                    DelimiterKind::Dynamic => Err((sde)()),
                    DelimiterKind::None => {
                        if framing.initiator_defined {
                            Ok(Cow::Borrowed(""))
                        } else {
                            Err((sde)())
                        }
                    }
                }
            }
            PropertyKey::Terminator => {
                if let Some(raw) = pi.and_then(|p| p.terminator_dyn_raw.as_deref()) {
                    return Ok(Some(Cow::Borrowed(raw)));
                }
                match framing.terminator {
                    DelimiterKind::Static(sd_id) => schema
                        .static_delim(sd_id)
                        .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                        .ok_or_else(sde),
                    DelimiterKind::Dynamic => Err((sde)()),
                    DelimiterKind::None => {
                        if framing.terminator_defined {
                            Ok(Cow::Borrowed(""))
                        } else {
                            Err((sde)())
                        }
                    }
                }
            }
            // Whether missing final terminator at EOF is permitted (`"yes"` / `"no"`).
            PropertyKey::DocumentFinalTerminatorCanBeMissing => {
                Ok(yes_no(framing.document_final_terminator_can_be_missing))
            }
            // Policy for emitting/parsing delimiters on empty values (`none`, `initiator`, `terminator`, `both`).
            PropertyKey::EmptyValueDelimiterPolicy => {
                Ok(Cow::Borrowed(framing.empty_value_delimiter_policy.as_str()))
            }
            // Policy for treating empty elements as absent vs present (`treatAsMissing` vs `treatAsEmpty`).
            PropertyKey::EmptyElementParsePolicy => {
                Ok(Cow::Borrowed(framing.empty_element_parse_policy.as_str()))
            }
            // Output newline entity/string specification; only present in `ExtendedFramingPlan` when set.
            PropertyKey::OutputNewLine => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::OutputNewLine))
                .or_else(|| ext.and_then(|e| e.output_new_line.as_deref()))
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §12.3 Length
            // Length determination mode (`explicit`, `delimited`, `implicit`, `prefixed`, `pattern`, `endOfParent`).
            PropertyKey::LengthKind => Ok(Cow::Borrowed(framing.length_kind.as_str())),
            // Prefer raw `{ expr }` text for dynamic length; otherwise format constant `explicit_length` or SDE.
            PropertyKey::Length => {
                // Dynamic `{ expr }` length stored in cold introspection overrides constant length.
                if let Some(raw) = pi.and_then(|p| p.length_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                } else {
                    // Format constant length in `lengthUnits`, or raise SDE when implicit/delimited.
                    framing
                        .explicit_length
                        .map(|n| Cow::Owned(alloc::format!("{}", n)))
                        .ok_or_else(sde)
                }
            }
            // Length units (`bits`, `bytes`, or `characters`, DFDL §12.3.1).
            PropertyKey::LengthUnits => Ok(Cow::Borrowed(framing.length_units.as_str())),
            // Regex pattern for `lengthKind="pattern"` (DFDL §12.3.5); SDE if absent.
            PropertyKey::LengthPattern => ext
                .and_then(|e| e.length_pattern.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Simple-type QName for `lengthKind="prefixed"` (DFDL §12.3.7); SDE if absent.
            PropertyKey::PrefixLengthType => ext
                .and_then(|e| e.prefix_length_type.as_deref())
                .map(|d| Cow::Borrowed(d.name.as_ref()))
                .ok_or_else(sde),
            // Whether the prefix length count includes the prefix header itself (`false` when `ext` is `None`).
            PropertyKey::PrefixIncludesPrefixLength => {
                Ok(yes_no(ext.is_some_and(|e| e.prefix_includes_prefix_length)))
            }
            // Target group QName for hidden sequence groups (DFDL §14.5); SDE if not a hidden group ref.
            PropertyKey::HiddenGroupRef => pi
                .and_then(|p| p.hidden_group_ref.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),


        _ => return Ok(None),
    };
    res.map(Some)
}
