//! HIR-to-SIR lowering for `NilPlan` and `FramingPlan`.

use crate::ir::{CompiledTerm, CompiledType, ResolvedProperties, TermKind};
use dfdl_sir::semantic::{ContentBoundary, DelimiterKind, EncodingId, FramingPlan, NilPlan};
use dfdl_sir::types::{
    AlignmentKind, AlignmentUnits, DfdlProp, LengthKind, LengthUnits, NilKind,
    NilValueDelimiterPolicy, Representation,
};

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
            if dfdl_kernel::shared::coercion::effective_nil_representation_term(
                Some(st),
                props.representation,
            ) == Representation::Binary
            {
                dfdl_kernel::shared::coercion::implicit_binary_nil_bytes_core(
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
    let nil_value = props.nil_value_str().map(alloc::string::String::from);
    // Pre-split static (non-expression) nilValue alternatives once at lowering time.
    let static_nil_alternatives: alloc::boxed::Box<[alloc::string::String]> =
        match nil_value.as_deref() {
            Some(raw)
                if matches!(
                    dfdl_core::expr::PropertySyntax::parse(raw),
                    dfdl_core::expr::PropertySyntax::Literal(_)
                ) =>
            {
                dfdl_sir::common::split_delimiter_alternatives(raw).into_boxed_slice()
            }
            _ => alloc::vec::Vec::new().into_boxed_slice(),
        };
    // Pre-tokenize static nilValue alternatives once so runtime raw-byte nil checks avoid
    // calling `parse_single_delim_tokens` on every element instance.
    let static_nil_tokens: alloc::boxed::Box<[alloc::boxed::Box<[dfdl_sir::common::DelimToken]>]> =
        static_nil_alternatives
            .iter()
            .map(|alt| {
                dfdl_sir::common::parse_single_delim_tokens(alt.as_str())
                    .unwrap_or_default()
                    .into_boxed_slice()
            })
            .collect::<alloc::vec::Vec<_>>()
            .into_boxed_slice();
    // Pre-decode the first static `nilValue` alternative for zero-parse unparsing.
    let unparse_cache = match nil_value.as_deref() {
        Some(raw)
            if matches!(
                dfdl_core::expr::PropertySyntax::parse(raw),
                dfdl_core::expr::PropertySyntax::Literal(_)
            ) =>
        {
            let first_alt = dfdl_sir::common::first_delimiter_alternative(raw);
            let has_nl = dfdl_sir::semantic::framing::contains_unescaped_nl_entity(first_alt);
            let has_raw_byte = first_alt.contains("%#r");
            let decoded_text = if !has_nl && !has_raw_byte {
                let mut s = alloc::string::String::new();
                for piece in dfdl_sir::common::decode_unparse_delimiter_pieces(first_alt, "\n") {
                    if let dfdl_sir::common::UnparseDelimPiece::Text(t) = piece {
                        s.push_str(&t);
                    }
                }
                Some(s.into_boxed_str())
            } else {
                None
            };
            Some(alloc::boxed::Box::new(
                dfdl_sir::semantic::CompiledNilUnparse {
                    first_alt: alloc::boxed::Box::from(first_alt),
                    has_nl,
                    has_raw_byte,
                    decoded_text,
                },
            ))
        }
        _ => None,
    };
    Some(NilPlan {
        nil_kind: props.nil_kind,
        nil_value_delimiter_policy: props.nil_value_delimiter_policy,
        nil_value,
        first_nil_alt_matches_empty,
        implicit_binary_nil_bytes,
        static_nil_alternatives,
        static_nil_tokens,
        unparse_cache,
    })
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
                let decoded =
                    dfdl_core::expr::properties::entities::decode_dfdl_character_entities(raw);
                dfdl_core::encoding::find_unmappable_char(&decoded, props.encoding)
            }
        })
    } else {
        None
    };

    // Assemble the Copy plan; pool handles remain placeholder values until `SemanticSchema` interns them.
    FramingPlan {
        leading_skip_bits,
        trailing_skip_bits,
        alignment_bits,
        alignment_kind: props.alignment_kind,
        has_explicit_multi_unit_alignment,
        bit_order: props.bit_order,
        fill_byte: props.fill_byte,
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
        parse_unparse_policy: props.parse_unparse_policy,
        has_dynamic_length: props.length_expr_str().is_some(),
        has_dynamic_byte_order: !props.byte_order_prop.is_constant(),
        has_dynamic_encoding: !props.encoding_prop.is_constant(),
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
