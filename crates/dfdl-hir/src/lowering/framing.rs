//! HIR-to-SIR lowering for `NilPlan` and `FramingPlan`.

use crate::ir::{CompiledTerm, CompiledType, ResolvedProperties, TermKind};
use alloc::boxed::Box;
use alloc::vec::Vec;
use dfdl_sir::semantic::{
    CompiledNilSpec, ContentBoundary, DeferredExprError, DelimiterKind, EncodingId, FillByteSpec,
    FramingPlan, NilLiteralAlt, NilLiteralCharSpec, NilLogicalAlt, NilPlan,
};
use dfdl_sir::types::{
    AlignmentKind, AlignmentUnits, DfdlProp, LengthKind, LengthUnits, NilKind,
    NilValueDelimiterPolicy, Representation,
};

/// Returns `true` when `token` contains a DFDL whitespace character-class entity
/// (`%WSP;`, `%WSP+;`, or `%WSP*;`).
#[inline]
fn token_has_wsp_class(token: &str) -> bool {
    token.contains("%WSP;") || token.contains("%WSP+;") || token.contains("%WSP*;")
}

/// Compiles `dfdl:nilValue` into a typed [`CompiledNilSpec`] once during HIR-to-SIR lowering (`SIR-03`).
///
/// Validates complex-element restrictions, `literalCharacter`, and `logicalValue` rules ONLY
/// when `is_nillable` is `true` so non-nillable terms with inherited/ambient `nilValue` never
/// carry spurious deferred SDEs.
fn compile_nil_spec(
    term: &CompiledTerm,
    is_nillable: bool,
    simple_type: Option<dfdl_infoset::DfdlSimpleType>,
) -> CompiledNilSpec {
    let props = &term.properties;
    let is_complex = matches!(term.kind, TermKind::Element(ref el) if matches!(el.type_ir, CompiledType::Complex(_)));
    let is_positive_integer = props.facets.min_exclusive.as_deref() == Some("0");
    let nil_kind = props.nil_kind;

    // Complex nillable elements only permit `nilKind="literalValue"` and `nilValue="%ES;"`.
    if is_nillable && is_complex {
        if nil_kind != NilKind::LiteralValue {
            return CompiledNilSpec::DeferredError(Box::new(DeferredExprError::new(
                dfdl_types::SdeKind::InvalidPropertyValue,
                alloc::format!(
                    "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                    term.name.local_name
                ),
            )));
        }
        if let Some(nv) = props.nil_value_str() {
            if nv.trim() != "%ES;" {
                return CompiledNilSpec::DeferredError(Box::new(DeferredExprError::new(
                    dfdl_types::SdeKind::General,
                    alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                        term.name.local_name, nv
                    ),
                )));
            }
        }
    }

    let Some(nil_raw) = props.nil_value_str() else {
        return CompiledNilSpec::Absent;
    };

    match nil_kind {
        NilKind::LiteralValue => {
            let alts = dfdl_sir::common::split_delimiter_alternatives(nil_raw)
                .into_iter()
                .map(|tok| {
                    let is_es = tok.is_empty() || tok == "%ES;";
                    let has_raw_byte =
                        !is_es && dfdl_sir::common::delimiter_has_raw_byte_entity(&tok);
                    let has_nl = !is_es && dfdl_sir::common::contains_unescaped_nl_entity(&tok);
                    let has_wsp_class = !is_es && token_has_wsp_class(&tok);
                    let decoded_text = if is_es {
                        Some(Box::from(""))
                    } else if has_raw_byte || has_nl || has_wsp_class {
                        None
                    } else {
                        Some(
                            dfdl_core::properties::decode_dfdl_character_entities(&tok)
                                .into_boxed_str(),
                        )
                    };
                    NilLiteralAlt {
                        token: tok.into_boxed_str(),
                        is_es,
                        has_raw_byte,
                        has_nl,
                        has_wsp_class,
                        decoded_text,
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice();
            CompiledNilSpec::LiteralValue(alts)
        }
        NilKind::LiteralCharacter => {
            if is_nillable {
                if let Err(e) = dfdl_core::properties::validate_literal_character_nil_value(nil_raw)
                {
                    return CompiledNilSpec::DeferredError(Box::new(
                        DeferredExprError::from_dfdl_error(
                            &e,
                            dfdl_types::SdeKind::InvalidPropertyValue,
                        ),
                    ));
                }
            }
            let first = dfdl_sir::common::first_delimiter_alternative(nil_raw);
            let raw_byte = dfdl_core::properties::parse_raw_byte_entity(first);
            let has_raw_byte =
                raw_byte.is_some() || dfdl_sir::common::delimiter_has_raw_byte_entity(first);
            let ch = if has_raw_byte {
                None
            } else {
                let decoded = dfdl_core::properties::decode_dfdl_character_entities(first);
                let mut chars = decoded.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Some(c),
                    _ => None,
                }
            };
            CompiledNilSpec::LiteralCharacter(NilLiteralCharSpec {
                token: Box::from(first),
                has_raw_byte,
                raw_byte,
                ch,
            })
        }
        NilKind::LogicalValue => {
            if is_nillable {
                if let Err(e) = dfdl_core::properties::validate_logical_value_nil_value(nil_raw) {
                    return CompiledNilSpec::DeferredError(Box::new(
                        DeferredExprError::from_dfdl_error(
                            &e,
                            dfdl_types::SdeKind::InvalidPropertyValue,
                        ),
                    ));
                }
                if is_complex {
                    return CompiledNilSpec::DeferredError(Box::new(DeferredExprError::new(
                        dfdl_types::SdeKind::InvalidAnnotationPlacement,
                        "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
                    )));
                }
                if simple_type.is_none() {
                    return CompiledNilSpec::DeferredError(Box::new(DeferredExprError::new(
                        dfdl_types::SdeKind::InvalidAnnotationPlacement,
                        "Schema Definition Error: nilKind='logicalValue' requires a simple element",
                    )));
                }
            }
            let alts = dfdl_sir::common::split_delimiter_alternatives(nil_raw)
                .into_iter()
                .map(|tok| {
                    let is_es = tok.is_empty() || tok == "%ES;";
                    let decoded = if is_es {
                        alloc::string::String::new()
                    } else {
                        dfdl_core::properties::decode_dfdl_character_entities(&tok)
                    };
                    let typed_value = simple_type.and_then(|st| {
                        if is_es {
                            match st {
                                dfdl_infoset::DfdlSimpleType::String => Some(
                                    dfdl_infoset::DfdlValue::String(alloc::string::String::new()),
                                ),
                                dfdl_infoset::DfdlSimpleType::HexBinary => {
                                    Some(dfdl_infoset::DfdlValue::HexBinary(Vec::new()))
                                }
                                _ => None,
                            }
                        } else {
                            dfdl_sir::common::coercion::parse_typed_literal_token_with_positive(
                                &decoded,
                                st,
                                is_positive_integer,
                            )
                        }
                    });
                    NilLogicalAlt {
                        token: tok.into_boxed_str(),
                        decoded: decoded.into_boxed_str(),
                        typed_value,
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice();
            CompiledNilSpec::LogicalValue(alts)
        }
    }
}

/// Lowers a [`NilPlan`] when `term` is nillable or declares `dfdl:nilValue`.
///
/// # Arguments
///
/// - `term`: Compiled schema term whose `is_nillable` flag and resolved nil properties are
///   inspected.
///
/// # Returns
///
/// - `Some(NilPlan)` if the element is nillable (`nillable="true"`) or explicitly defines any
///   non-default nil property (`nilValue`, `nilKind`, or `nilValueDelimiterPolicy`).
/// - `None` when the term is not nillable and uses only default nil properties, keeping the
///   pooled `NilPlan` table minimal.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — `dfdl:nilKind`, `dfdl:nilValue`, and nil representation
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) — `dfdl:nilValueDelimiterPolicy`
#[must_use]
pub fn nil_plan_from_term(term: &CompiledTerm) -> Option<NilPlan> {
    let props = &term.properties;
    // Skip interning a NilPlan for non-nillable terms with purely default nil properties.
    let is_nillable = matches!(term.kind, TermKind::Element(ref el) if el.is_nillable);
    if !is_nillable
        && props.nil_value_prop.is_none()
        && props.nil_kind == NilKind::default()
        && props.nil_value_delimiter_policy == NilValueDelimiterPolicy::default()
    {
        return None;
    }
    // Only simple elements have an implicit binary width; complex elements and groups yield None.
    let simple_type = match &term.kind {
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Simple(st) => Some(st),
            CompiledType::Complex(_) => None,
        },
        _ => None,
    };
    // Check whether the first alternative (or absent nilValue via `is_none_or`) matches empty.
    let first_nil_alt_matches_empty = props
        .nil_value_str()
        .map(dfdl_sir::common::first_delimiter_alternative)
        .is_none_or(dfdl_sir::common::delim_token_matches_empty);
    // Precompute binary nil byte width only for `lengthKind="implicit"` binary-represented types.
    let implicit_binary_nil_bytes = if props.length_kind == LengthKind::Implicit {
        simple_type.and_then(|st| {
            // `xs:string` always uses text nil representation; `xs:hexBinary` always uses binary.
            if dfdl_sir::common::coercion::effective_nil_representation_term(
                Some(st),
                props.representation,
            ) == Representation::Binary
            {
                dfdl_sir::common::coercion::implicit_binary_nil_bytes_core(
                    st,
                    props.binary_number_rep,
                    props.facets.max_length.or(props.facets.length),
                    props.binary_calendar_rep(),
                )
            } else {
                None
            }
        })
    } else {
        None
    };
    let nvdp = props.nil_value_delimiter_policy;
    let expect_initiator = matches!(
        nvdp,
        NilValueDelimiterPolicy::Both | NilValueDelimiterPolicy::Initiator
    );
    let expect_terminator = matches!(
        nvdp,
        NilValueDelimiterPolicy::Both | NilValueDelimiterPolicy::Terminator
    );
    let spec = compile_nil_spec(term, is_nillable, simple_type);
    let encoded_extras =
        build_encoded_nil_extras(props, simple_type, &spec, implicit_binary_nil_bytes);
    Some(NilPlan {
        nil_kind: props.nil_kind,
        nil_value_delimiter_policy: nvdp,
        expect_initiator,
        expect_terminator,
        spec,
        first_nil_alt_matches_empty,
        implicit_binary_nil_bytes,
        encoded_extras,
    })
}

/// Pre-encodes static nil literal bytes and static `literalCharacter` repeat counts when the
/// term's encoding is static and byte-aligned (`Lot S3`).
fn build_encoded_nil_extras(
    props: &ResolvedProperties,
    simple_type: Option<dfdl_infoset::DfdlSimpleType>,
    spec: &CompiledNilSpec,
    implicit_binary_nil_bytes: Option<usize>,
) -> Option<alloc::boxed::Box<dfdl_sir::semantic::EncodedNilExtras>> {
    use dfdl_core::encoding::{encoding_char_bits, find_unmappable_char, try_encode_text_string};
    use dfdl_sir::common::{
        contains_unescaped_nl_entity, decode_unparse_delimiter_pieces, UnparseDelimPiece,
    };
    use dfdl_sir::semantic::EncodedNilExtras;

    if props.encoding_prop.is_expression() || encoding_char_bits(props.encoding).is_some() {
        return None;
    }
    let nl_opt = match props.output_new_line_str() {
        None | Some("%LF;" | "\n") => Some("\n"),
        Some("%CR;%LF;" | "\r\n") => Some("\r\n"),
        Some("%CR;" | "\r") => Some("\r"),
        Some("%NEL;" | "\u{0085}") => Some("\u{0085}"),
        Some("%LS;" | "\u{2028}") => Some("\u{2028}"),
        Some(_) => None,
    };
    let strict_err = props.encoding_error_policy_error;
    let encode_alt = |tok: &str| -> Option<alloc::boxed::Box<[u8]>> {
        let nl = if contains_unescaped_nl_entity(tok) {
            nl_opt?
        } else {
            "\n"
        };
        let mut out = alloc::vec::Vec::new();
        for piece in decode_unparse_delimiter_pieces(tok, nl) {
            match piece {
                UnparseDelimPiece::RawByte(b) => out.push(b),
                UnparseDelimPiece::Text(t) if !t.is_empty() => {
                    if strict_err && find_unmappable_char(&t, props.encoding).is_some() {
                        // Leave unparse-time encoding errors to the runtime unparser.
                        return None;
                    }
                    let bytes = try_encode_text_string(&t, props.encoding).ok()?;
                    out.extend_from_slice(&bytes);
                }
                UnparseDelimPiece::Text(_) => {}
            }
        }
        Some(out.into_boxed_slice())
    };

    let mut extras = EncodedNilExtras::default();
    match spec {
        CompiledNilSpec::LiteralValue(alts) => {
            if let Some(first) = alts.first() {
                if !first.token.is_empty() {
                    extras.unparse_literal_bytes = encode_alt(first.token.as_ref());
                }
            }
        }
        CompiledNilSpec::LiteralCharacter(char_spec) => {
            let tok = char_spec.token.as_ref();
            if !tok.is_empty() {
                extras.literal_char_bytes = encode_alt(tok);
            }
            let explicit_const = (props.length_kind == LengthKind::Explicit
                && !props
                    .length_prop
                    .as_ref()
                    .is_some_and(|p| p.is_expression()))
            .then_some(props.length)
            .flatten();
            let eff_rep = dfdl_sir::common::coercion::effective_nil_representation_term(
                simple_type,
                props.representation,
            );
            let effective_len = explicit_const.or_else(|| {
                (eff_rep == Representation::Text && props.length_kind == LengthKind::Implicit)
                    .then(|| props.facets.max_length.or(props.facets.length))
                    .flatten()
            });
            if let Some(ref unit_bytes) = extras.literal_char_bytes {
                let char_byte_width = unit_bytes.len();
                if char_byte_width > 0 {
                    extras.literal_char_static_repeat = match effective_len {
                        Some(l) => match props.length_units {
                            dfdl_sir::types::LengthUnits::Characters => Some(l),
                            dfdl_sir::types::LengthUnits::Bytes => {
                                Some(l.checked_div(char_byte_width).unwrap_or(0))
                            }
                            dfdl_sir::types::LengthUnits::Bits => {
                                if l == 0 {
                                    Some(0)
                                } else {
                                    Some(
                                        l.checked_div(8)
                                            .and_then(|b| b.checked_div(char_byte_width))
                                            .unwrap_or(0),
                                    )
                                }
                            }
                        },
                        None if eff_rep == Representation::Binary => {
                            let bytes = implicit_binary_nil_bytes.unwrap_or(1);
                            Some(bytes.checked_div(char_byte_width).unwrap_or(1).max(1))
                        }
                        None => Some(1),
                    };
                }
            }
        }
        _ => return None,
    }
    if extras == EncodedNilExtras::default() {
        None
    } else {
        Some(alloc::boxed::Box::new(extras))
    }
}

/// Lowers a `CompiledTerm` into its `FramingPlan`.
///
/// # Arguments
///
/// - `term`: Compiled IR term whose `properties` and `TermKind` (choice vs non-choice) drive
///   content-boundary classification.
///
/// # Returns
///
/// A `FramingPlan` with placeholder pool IDs (`None` / `EncodingId(0)` / `StaticDelimId(0)`)
/// ready for interning by `SemanticSchema`.
#[must_use]
pub fn framing_plan_from_term(term: &CompiledTerm) -> FramingPlan {
    framing_plan_from_properties(&term.properties, matches!(term.kind, TermKind::Choice(_)))
}

/// Lowers `ResolvedProperties` directly into a `FramingPlan`.
///
/// Used both during `SemanticSchema::lower` and by test helpers / dynamic `repType` paths
/// operating on standalone `ResolvedProperties`.
///
/// # Arguments
///
/// - `props`: Fully resolved DFDL property set for the term.
/// - `is_choice`: `true` when lowering a `dfdl:choice` group so `choiceLengthKind` and
///   `choiceLength` govern `content_boundary` instead of `lengthKind`.
///
/// # Returns
///
/// A `FramingPlan` with bit-normalized skip/alignment values, pre-classified delimiters,
/// pre-validated `fill_byte_unmappable`, and placeholder pool handles (`None` / `0`) pending
/// `SemanticSchema` interning.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `leadingSkip`, `trailingSkip`, `alignment`, `alignmentUnits`, `fillByte`
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — `lengthKind`, `length`, `lengthUnits`
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — `choiceLengthKind` and `choiceLength`
#[must_use]
pub fn framing_plan_from_properties(props: &ResolvedProperties, is_choice: bool) -> FramingPlan {
    // Normalize leading and trailing skip counts into bits using `alignmentUnits`.
    let leading_skip_bits = match props.alignment_units {
        AlignmentUnits::Bytes => props.leading_skip.saturating_mul(8),
        AlignmentUnits::Bits => props.leading_skip,
    };
    let trailing_skip_bits = match props.alignment_units {
        AlignmentUnits::Bytes => props.trailing_skip.saturating_mul(8),
        AlignmentUnits::Bits => props.trailing_skip,
    };
    // Clamp alignment to >= 1 bit so modulo arithmetic can never divide by zero.
    let alignment_bits = props.alignment_in_bits().max(1);
    let has_explicit_multi_unit_alignment =
        props.alignment > 1 && props.alignment_kind == AlignmentKind::Automatic;

    // Classify initiator, terminator, and separator into None / Static(0) / Dynamic.
    let initiator =
        DelimiterKind::from_prop_and_str(props.initiator_prop.as_ref(), props.initiator_str());
    let terminator =
        DelimiterKind::from_prop_and_str(props.terminator_prop.as_ref(), props.terminator_str());
    let separator =
        DelimiterKind::from_prop_and_str(props.separator_prop.as_ref(), props.separator_str());

    // Choice groups use `choiceLengthKind`/`choiceLength`; all other terms use `lengthKind`.
    let content_boundary = if is_choice {
        match props.choice_length_kind {
            LengthKind::Explicit => match props.choice_length {
                // `dfdl:choiceLength` is always specified in bytes per DFDL §15.1.2.
                Some(bytes) => ContentBoundary::FixedBits(bytes.saturating_mul(8)),
                None => ContentBoundary::ExplicitExpr(LengthUnits::Bytes),
            },
            // Non-explicit choice length kinds normalize to `Implicit` content boundaries.
            LengthKind::Implicit
            | LengthKind::Prefixed
            | LengthKind::Delimited
            | LengthKind::Pattern
            | LengthKind::EndOfParent
            | LengthKind::Expression => ContentBoundary::Implicit,
        }
    } else {
        classify_term_content_boundary(props)
    };

    // Pre-validate static `dfdl:fillByte` against static `dfdl:encoding`; skip single `%#rXX;` raw bytes.
    let fill_byte_unmappable = if props.fill_byte_defined && props.encoding_prop.is_constant() {
        props.fill_byte_raw().and_then(|raw| {
            let is_raw =
                raw.starts_with("%#r") && raw.ends_with(';') && raw.matches(';').count() == 1;
            if is_raw {
                // Raw byte entities specify an exact byte value directly without character encoding.
                None
            } else {
                let decoded = dfdl_core::properties::entities::decode_dfdl_character_entities(raw);
                dfdl_core::encoding::find_unmappable_char(&decoded, props.encoding)
            }
        })
    } else {
        None
    };

    // Precompute executable `FillByteSpec` (4 bytes via `char` niche) for dynamic encoding (`SIR-04`).
    let fill_byte_spec = props
        .fill_byte_raw()
        .and_then(|raw| {
            let is_raw =
                raw.starts_with("%#r") && raw.ends_with(';') && raw.matches(';').count() == 1;
            if is_raw {
                None
            } else {
                let decoded = dfdl_core::properties::entities::decode_dfdl_character_entities(raw);
                let mut chars = decoded.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) => Some(FillByteSpec::Char(ch)),
                    _ => None,
                }
            }
        })
        .unwrap_or(FillByteSpec::RawByte);

    // Assemble the Copy plan; pool handles remain placeholder values until `SemanticSchema` interns them.
    FramingPlan {
        leading_skip_bits,
        trailing_skip_bits,
        alignment_bits,
        alignment_kind: props.alignment_kind,
        has_explicit_multi_unit_alignment,
        bit_order: props.bit_order,
        fill_byte: props.fill_byte,
        fill_byte_spec,
        fill_byte_defined: props.fill_byte_defined,
        initiator,
        terminator,
        separator,
        has_escape_scheme: props.escape_scheme.is_some(),
        escape_scheme_id: None,
        nil_plan_id: None,
        text_pad_kind: props.text_pad_kind,
        text_trim_kind: props.text_trim_kind,
        text_output_min_length: props.text_output_min_length,
        calendar_plan_id: None,
        text_format_id: None,
        binary_format_id: None,
        extended_framing_id: None,
        fill_byte_unmappable,
        is_blob: props.is_blob(),
        initiator_defined: props.initiator_prop.is_some() || props.initiator_str().is_some(),
        terminator_defined: props.terminator_prop.is_some() || props.terminator_str().is_some(),
        separator_defined: props.separator_prop.is_some() || props.separator_str().is_some(),
        content_boundary,
        length_kind: props.length_kind,
        representation: props.representation,
        byte_order: props.byte_order,
        encoding_id: EncodingId(0),
        encoding_char_bits: props.encoding_char_bits.and_then(|b| u8::try_from(b).ok()),
        encoding_unit_bits: u8::try_from(props.encoding_unit_bits).unwrap_or(8),
        encoding_error_policy_error: props.encoding_error_policy_error,
        ignore_case: props.ignore_case,
        utf16_width: props.utf16_width(),
        length_units: props.length_units,
        explicit_length: props.length.or_else(|| {
            props
                .length_prop
                .as_ref()
                .and_then(|p| p.as_constant().copied())
        }),
        empty_value_delimiter_policy: props.empty_value_delimiter_policy,
        empty_element_parse_policy: props.empty_element_parse_policy,
        document_final_terminator_can_be_missing: props.document_final_terminator_can_be_missing,
        truncate_specified_length_string: props.truncate_specified_length_string,
        is_hidden: props.is_hidden,
        is_floating: props.is_floating(),
        parse_unparse_policy: props.parse_unparse_policy,
        has_dynamic_length: props.length_expr_str().is_some(),
        has_dynamic_byte_order: !props.byte_order_prop.is_constant(),
        has_dynamic_encoding: !props.encoding_prop.is_constant(),
        dynamic_props: dfdl_sir::semantic::DynamicPropMask::EMPTY,
    }
}

/// Classifies non-choice `dfdl:lengthKind` + `dfdl:length` + `dfdl:lengthUnits` into [`ContentBoundary`].
///
/// # Arguments
///
/// - `props`: Resolved properties of a non-choice term (element or sequence).
///
/// # Returns
///
/// The normalized `ContentBoundary` variant, converting constant bit/byte explicit lengths into
/// `FixedBits`, constant character lengths into `FixedChars`, runtime `{ expr }` lengths into
/// `ExplicitExpr`, and missing constant lengths under `lengthKind="explicit"` into
/// `ExplicitUnspecified`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind`, `dfdl:length`, and `dfdl:lengthUnits`
fn classify_term_content_boundary(props: &ResolvedProperties) -> ContentBoundary {
    match props.length_kind {
        LengthKind::Implicit => ContentBoundary::Implicit,
        LengthKind::Prefixed => ContentBoundary::Prefixed,
        LengthKind::Delimited => ContentBoundary::Delimited,
        LengthKind::Pattern => ContentBoundary::Pattern,
        LengthKind::EndOfParent => ContentBoundary::EndOfParent,
        LengthKind::Expression => ContentBoundary::ExplicitExpr(props.length_units),
        LengthKind::Explicit => {
            // Dynamic `{ expr }` lengths take precedence over any default numeric `length`.
            if props
                .length_prop
                .as_ref()
                .is_some_and(DfdlProp::is_expression)
            {
                return ContentBoundary::ExplicitExpr(props.length_units);
            }
            // Complex elements or inherited `lengthKind="explicit"` may omit `dfdl:length`.
            let Some(len) = props.length else {
                return ContentBoundary::ExplicitUnspecified;
            };
            // Normalize bits/bytes into `FixedBits` while keeping characters in `FixedChars`.
            match props.length_units {
                LengthUnits::Bits => ContentBoundary::FixedBits(len),
                LengthUnits::Bytes => ContentBoundary::FixedBits(len.saturating_mul(8)),
                LengthUnits::Characters => ContentBoundary::FixedChars(len),
            }
        }
    }
}
