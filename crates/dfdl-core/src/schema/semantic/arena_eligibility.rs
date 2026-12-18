//! Static direct-arena parse and unparse eligibility analysis over lowered SIR plans.
//!
//! Computes once during `SemanticSchema` lowering whether a schema can execute directly
//! against a reusable [`InfosetArena`](crate::infoset::InfosetArena) with zero steady-state
//! heap allocations, caching the result inside [`SchemaCapabilities`](super::lowering::SchemaCapabilities).
//!
//! Keeps a strictly one-way dependency from runtime `kernel` modules down into
//! `schema::semantic` without duplicating traversal or pad/initiator helpers across engines.

use crate::encoding::EncodingKind;
use crate::expr::ast::ExprAst;
use crate::infoset::DfdlSimpleType;
use crate::schema::types::{
    AlignmentKind, BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, CalendarCheckPolicy,
    LengthKind, LengthUnits, NodeId, OccursCountKind, SequenceKind, TextPadKind, TextTrimKind,
};
use crate::types::{PathAxis, StepTarget};

use super::choice::ChoiceParseDispatch;
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{ExprOrigin, RuntimeValue};
use super::framing::{ContentBoundary, DelimiterKind};
use super::lowering::{SemanticSchema, SemanticTerm, SemanticTermKind};
use super::sequence::OccurrencePlan;

/// Maximum term graph capacity tracked on the stack (`2048` nodes).
const MAX_DIRECT_ARENA_TERMS: usize = 2048;

/// Zero-allocation bitset tracking visited [`NodeId`]s during static eligibility walks.
struct StackVisited {
    /// Fixed 2048-bit mask stored purely on the stack.
    words: [u64; MAX_DIRECT_ARENA_TERMS / 64],
}

impl StackVisited {
    /// Creates an empty visited set.
    #[inline]
    const fn new() -> Self {
        Self {
            words: [0; MAX_DIRECT_ARENA_TERMS / 64],
        }
    }

    /// Marks `id` as visited; returns `Ok(true)` if newly inserted, `Ok(false)` if already seen,
    /// or `Err(())` if `id` exceeds [`MAX_DIRECT_ARENA_TERMS`].
    #[inline]
    fn insert(&mut self, id: NodeId) -> Result<bool, ()> {
        let idx = id.0 as usize;
        let word_idx = idx / 64;
        let bit_mask = 1u64 << (idx % 64);
        let Some(word) = self.words.get_mut(word_idx) else {
            return Err(());
        };
        if (*word & bit_mask) != 0 {
            Ok(false)
        } else {
            *word |= bit_mask;
            Ok(true)
        }
    }
}

/// Extracts an exact single-token ASCII literal `dfdl:initiator` when statically representable.
pub(crate) fn static_ascii_initiator<'s>(
    schema: &'s SemanticSchema,
    term: &SemanticTerm,
) -> Option<&'s [u8]> {
    match term.framing.initiator {
        DelimiterKind::None => Some(&[]),
        DelimiterKind::Static(id) => {
            // Static initiators must be single-byte-compatible encodings (ASCII/UTF-8/ISO-8859-1).
            if !matches!(
                schema.encoding(term.framing.encoding_id),
                EncodingKind::Ascii | EncodingKind::Utf8 | EncodingKind::Iso8859_1
            ) {
                return None;
            }
            let delim = schema.static_delim(id)?;
            if delim.can_match_empty
                || delim.is_empty
                || delim.unparse_has_nl
                || delim.unparse_has_raw_byte
                || delim.raw.as_ref() != delim.unparse_first_alt.as_ref()
            {
                return None;
            }
            let lit = delim.unparse_decoded_text.as_deref()?;
            if lit.is_empty() || !lit.is_ascii() {
                return None;
            }
            Some(lit.as_bytes())
        }
        DelimiterKind::Dynamic => None,
    }
}

/// Decodes a DFDL single-byte ASCII pad character specification (literal char, `%#rXX;`, `%SP;`, etc.).
pub(crate) fn decode_single_ascii_pad_byte(raw: &str) -> Option<u8> {
    if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(raw) {
        return (rb <= 0x7F).then_some(rb);
    }
    let decoded = crate::expr::properties::decode_dfdl_character_entities(raw);
    if decoded.len() == 1 && decoded.is_ascii() {
        decoded.as_bytes().first().copied()
    } else {
        None
    }
}

/// Checks whether a term's [`ExtendedFramingPlan`](super::framing::ExtendedFramingPlan)
/// only carries benign defaults (e.g., `outputNewLine="%LF;"`) rather than complex framing features.
pub(crate) fn extended_framing_ok(schema: &SemanticSchema, term: &SemanticTerm) -> bool {
    let Some(ext) = term.extended_framing(schema) else {
        return true;
    };
    ext.length_pattern.is_none()
        && ext.prefix_length_type.is_none()
        && ext.layer.is_none()
        && ext.occurs_stop_value.is_none()
        && ext.ivc_fallback_raw.is_none()
        && ext.ovc_fallback_raw.is_none()
}

/// Checks whether `ast` is a relative sibling path `../<local>` with no predicates or prefixes.
pub(crate) fn extract_parent_sibling_local(ast: &ExprAst) -> Option<&str> {
    let ExprAst::Path(path) = ast else {
        return None;
    };
    if path.is_absolute() || path.steps().len() != 2 {
        return None;
    }
    let s0 = path.steps().first()?;
    let s1 = path.steps().get(1)?;
    if !s0.is_parent()
        || s0.index_predicate.is_some()
        || s0.predicate_expr.is_some()
        || s1.axis != PathAxis::Child
        || s1.index_predicate.is_some()
        || s1.predicate_expr.is_some()
    {
        return None;
    }
    match &s1.target {
        StepTarget::Unprefixed(local) => Some(local.as_str()),
        StepTarget::QName(q) if q.namespace.is_none() => Some(q.local_name.as_str()),
        _ => None,
    }
}

/// Extracts `<local>` when `ast` is `fn:count(../<local>)`.
pub(crate) fn extract_ovc_count_sibling_local(ast: &ExprAst) -> Option<&str> {
    let ExprAst::FnCall { name, args } = ast else {
        return None;
    };
    if name.local_name != "count" || args.len() != 1 {
        return None;
    }
    extract_parent_sibling_local(args.first()?)
}

/// Validates framing invariants and dynamic expression restrictions shared by parse and unparse.
///
/// When `validate_ovc` is `true` (unparse), any `dfdl:outputValueCalc` expression on `term`
/// must match the supported `fn:count(../<local>)` form.
fn framing_and_exprs_ok(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    allow_initiator: bool,
    validate_ovc: bool,
) -> bool {
    let f = &term.framing;
    if f.is_hidden
        || f.escape_scheme_id.is_some()
        || !extended_framing_ok(schema, term)
        || f.leading_skip_bits != 0
        || f.trailing_skip_bits != 0
        || f.alignment_kind != AlignmentKind::Automatic
        || !f.terminator.is_none()
        || !f.separator.is_none()
        || f.has_escape_scheme
    {
        return false;
    }
    if allow_initiator {
        if static_ascii_initiator(schema, term).is_none() {
            return false;
        }
    } else if !f.initiator.is_none() {
        return false;
    }
    // Disallow dynamic property expressions; only explicit `OccursCount`, `ChoiceDispatchKey`,
    // and (on unparse, supported `fn:count(../<local>)`) `OutputValueCalc` may be present.
    if let Some(ep) = schema.expr_plan(term.id) {
        if ep.direct_length_var.is_some()
            || ep.ivc_expr.is_some()
            || ep.length_expr.is_some()
            || ep.initiator_expr.is_some()
            || ep.terminator_expr.is_some()
            || ep.separator_expr.is_some()
            || ep.encoding_expr.is_some()
            || ep.byte_order_expr.is_some()
            || ep.binary_float_rep_expr.is_some()
            || !ep.assert_exprs.is_empty()
            || !ep.set_var_exprs.is_empty()
            || !ep.nvi_var_slots.is_empty()
            || ep.discriminator_expr.is_some()
            || ep.discriminator_msg_expr.is_some()
        {
            return false;
        }
        if validate_ovc && ep.ovc_expr.is_some() {
            let valid_ovc = schema
                .term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
                .is_some_and(|ast| extract_ovc_count_sibling_local(ast).is_some());
            if !valid_ovc {
                return false;
            }
        }
    }
    true
}

/// Returns `true` iff `term` carries solely a `<dfdl:discriminator testKind="pattern" testPattern="."/>`.
pub(crate) fn has_dot_pattern_discriminator_only(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    require_single_byte_encoding: bool,
) -> bool {
    if !term.stmt_flags.has_pattern_discriminator()
        || term.stmt_flags.has_expr_discriminator()
        || term.stmt_flags.has_pattern_asserts()
        || term.stmt_flags.has_expr_asserts()
        || term.stmt_flags.has_set_variables()
        || term.stmt_flags.has_new_variable_instances()
    {
        return false;
    }
    let has_dot = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.discriminator.as_ref())
        .is_some_and(|d| d.raw == ".");
    has_dot
        && (!require_single_byte_encoding
            || matches!(
                schema.encoding(term.framing.encoding_id),
                EncodingKind::Ascii | EncodingKind::Utf8 | EncodingKind::Iso8859_1
            ))
}

/// Validates occurrence configuration for direct arena element parsing or unparsing.
fn occurrence_ok(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    occ: &OccurrencePlan,
    is_complex: bool,
    is_unparse: bool,
) -> bool {
    if is_unparse {
        let has_ovc = schema
            .expr_plan(term.id)
            .is_some_and(|ep| ep.ovc_expr.is_some());
        if has_ovc && !occ.is_scalar {
            return false;
        }
    }
    match occ.occurs_count_kind {
        OccursCountKind::Fixed => occ.max_occurs.is_some_and(|m| occ.min_occurs == m),
        OccursCountKind::Implicit => {
            if occ.max_occurs.is_some_and(|m| occ.min_occurs == m) {
                true
            } else if is_complex && occ.max_occurs != Some(1) {
                is_unparse || has_dot_pattern_discriminator_only(schema, term, true)
            } else {
                false
            }
        }
        OccursCountKind::Expression => {
            if occ.is_scalar || occ.occurs_count_constant.is_some() {
                return true;
            }
            schema
                .term_expr_ast(term.id, ExprOrigin::OccursCount)
                .is_some_and(|ast| extract_parent_sibling_local(ast).is_some())
        }
        OccursCountKind::Parsed | OccursCountKind::StopValue => false,
    }
}

/// Checks whether `codec` and `term` framing are supported by standalone simple-element arena codecs.
pub(crate) fn simple_codec_supported(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    codec: &PhysicalCodecPlan,
) -> bool {
    match codec {
        PhysicalCodecPlan::BinaryStandardInt {
            signed,
            implicit_bits,
            explicit_bits,
            dynamic_length: false,
            byte_order: RuntimeValue::Static(_),
            ..
        } => {
            let bits = explicit_bits.unwrap_or(usize::from(*implicit_bits));
            (1..=64).contains(&bits) && !(*signed && bits == 1)
        }
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            float_rep: RuntimeValue::Static(BinaryFloatRep::Ieee),
            explicit_bits,
            dynamic_length: false,
            byte_order: RuntimeValue::Static(_),
            ..
        } => {
            let bits = if *is_double { 64 } else { 32 };
            explicit_bits.is_none_or(|b| b == bits)
        }
        PhysicalCodecPlan::BinaryBoolean {
            true_rep,
            false_rep,
            explicit_bits,
            dynamic_length: false,
            byte_order: RuntimeValue::Static(_),
            ..
        } => {
            let bits = explicit_bits.unwrap_or(32);
            if bits == 0 || bits > 32 {
                return false;
            }
            let validate_rep = |rep: BinaryBooleanRep| -> Option<Option<u64>> {
                match rep {
                    BinaryBooleanRep::Value(v) => {
                        if v < 0
                            || v > i64::from(u32::MAX)
                            || (bits < 32 && (v as u64) >= (1u64 << bits))
                        {
                            return None;
                        }
                        u64::try_from(v).ok().map(Some)
                    }
                    BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Empty => Some(None),
                }
            };
            let Some(t) = validate_rep(*true_rep) else {
                return false;
            };
            let Some(f) = validate_rep(*false_rep) else {
                return false;
            };
            !matches!((t, f), (Some(tv), Some(fv)) if tv == fv)
        }
        PhysicalCodecPlan::BinaryHex {
            explicit_bits: Some(bits),
            dynamic_length: false,
            byte_order: RuntimeValue::Static(_),
        } => *bits % 8 == 0 && *bits > 0,
        PhysicalCodecPlan::TextString {
            encoding: RuntimeValue::Static(EncodingKind::Ascii),
            length_kind: LengthKind::Explicit | LengthKind::Implicit,
            length_units: LengthUnits::Bytes | LengthUnits::Characters,
            fixed_bit_length: Some(bits),
            trim_kind,
            string_as_xml: false,
            ..
        } => {
            if *bits == 0 || *bits % 8 != 0 {
                return false;
            }
            if *trim_kind == TextTrimKind::PadChar {
                if let Some(tf) = term.text_format(schema) {
                    if decode_single_ascii_pad_byte(&tf.text_pad_char).is_none() {
                        return false;
                    }
                }
            }
            true
        }
        PhysicalCodecPlan::BinaryCalendar {
            rep: BinaryCalendarRep::Bcd,
            ..
        } => {
            if let ContentBoundary::FixedBits(exp_bits) = term.framing.content_boundary {
                term.calendar_plan(schema).is_some_and(|c| {
                    c.check_policy == CalendarCheckPolicy::Strict
                        && c.bcd_layout
                            .is_some_and(|l| usize::from(l.byte_len).saturating_mul(8) == exp_bits)
                })
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Validates reachability and direct-arena compatibility for one term subtree.
fn check_term_direct_arena(
    schema: &SemanticSchema,
    term_id: NodeId,
    visited: &mut StackVisited,
    is_unparse: bool,
) -> bool {
    let Ok(is_new) = visited.insert(term_id) else {
        return false;
    };
    if !is_new {
        return true;
    }
    let Some(term) = schema.semantic_term(term_id) else {
        return false;
    };

    match &term.kind {
        SemanticTermKind::SimpleElement {
            simple_type,
            is_nillable,
            default_value,
            codec,
            occurrence,
            validation,
        } => {
            if *is_nillable
                || default_value.is_some()
                || !occurrence.is_simple_repr
                || validation.has_rep_type_mapping
                || term.stmt_flags.has_any()
                || !framing_and_exprs_ok(schema, term, true, is_unparse)
                || !occurrence_ok(schema, term, occurrence, false, is_unparse)
            {
                return false;
            }
            if is_unparse {
                // Also check text padding compatibility when `TextString` uses padding on unparse.
                if let PhysicalCodecPlan::TextString { .. } = codec {
                    if term.framing.text_pad_kind == TextPadKind::PadChar {
                        if let Some(tf) = term.text_format(schema) {
                            if decode_single_ascii_pad_byte(&tf.text_pad_char).is_none() {
                                return false;
                            }
                        }
                    }
                }
                let has_ovc = schema
                    .expr_plan(term.id)
                    .is_some_and(|ep| ep.ovc_expr.is_some());
                if has_ovc
                    && !matches!(
                        simple_type,
                        DfdlSimpleType::Byte
                            | DfdlSimpleType::Short
                            | DfdlSimpleType::Int
                            | DfdlSimpleType::Long
                            | DfdlSimpleType::UnsignedByte
                            | DfdlSimpleType::UnsignedShort
                            | DfdlSimpleType::UnsignedInt
                            | DfdlSimpleType::UnsignedLong
                    )
                {
                    return false;
                }
            }
            simple_codec_supported(schema, term, codec)
        }
        SemanticTermKind::ComplexElement {
            child_id,
            is_nillable,
            default_value,
            occurrence,
            ..
        } => {
            if *is_nillable
                || default_value.is_some()
                || !framing_and_exprs_ok(schema, term, true, is_unparse)
                || !matches!(
                    term.framing.content_boundary,
                    ContentBoundary::Implicit | ContentBoundary::FixedBits(_)
                )
            {
                return false;
            }
            // Allow either statement-free complex elements or `testPattern="."` framing loops.
            if term.stmt_flags.has_any()
                && !has_dot_pattern_discriminator_only(schema, term, !is_unparse)
            {
                return false;
            }
            if !occurrence_ok(schema, term, occurrence, true, is_unparse) {
                return false;
            }
            check_term_direct_arena(schema, *child_id, visited, is_unparse)
        }
        SemanticTermKind::Sequence(seq) => {
            if seq.kind != SequenceKind::Ordered
                || !seq.separator.is_none()
                || term.stmt_flags.has_any()
                || !framing_and_exprs_ok(schema, term, false, is_unparse)
            {
                return false;
            }
            // Also verify every member even if `seq.fixed_binary.is_some()` so `force_general_exec`
            // and member-by-member fallbacks inside the direct arena engines agree statically.
            for mp in &seq.members {
                if !mp.has_representation
                    || mp.is_empty_non_hidden_seq
                    || mp.is_empty_statement_sequence
                {
                    return false;
                }
                if !check_term_direct_arena(schema, mp.member_id, visited, is_unparse) {
                    return false;
                }
            }
            true
        }
        SemanticTermKind::Choice(ch) => {
            if ch.choice_length_kind != LengthKind::Implicit
                || term.stmt_flags.has_any()
                || !framing_and_exprs_ok(schema, term, false, is_unparse)
            {
                return false;
            }
            if !is_unparse {
                let ChoiceParseDispatch::Direct {
                    lookahead: Some(_), ..
                } = &ch.parse_dispatch
                else {
                    return false;
                };
            }
            for br in &ch.branches {
                if !check_term_direct_arena(schema, br.branch_id, visited, is_unparse) {
                    return false;
                }
            }
            true
        }
        SemanticTermKind::GroupRef(gr) => {
            if gr.chain_is_hidden
                || term.stmt_flags.has_any()
                || !framing_and_exprs_ok(schema, term, false, is_unparse)
            {
                return false;
            }
            check_term_direct_arena(schema, gr.ultimate_target, visited, is_unparse)
        }
    }
}

/// Computes statically whether `schema` is eligible for direct zero-allocation arena parsing.
#[must_use]
pub(crate) fn compute_direct_arena_parse(schema: &SemanticSchema) -> bool {
    if schema.capabilities().has_hidden_groups() {
        return false;
    }
    let root_id = schema.root_element_id();
    let mut visited = StackVisited::new();
    check_term_direct_arena(schema, root_id, &mut visited, false)
}

/// Computes statically whether `schema` is eligible for direct zero-allocation arena unparsing.
#[must_use]
pub(crate) fn compute_direct_arena_unparse(schema: &SemanticSchema) -> bool {
    if schema.capabilities().has_hidden_groups() {
        return false;
    }
    let root_id = schema.root_element_id();
    let mut visited = StackVisited::new();
    check_term_direct_arena(schema, root_id, &mut visited, true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    extern crate alloc;
    use core::mem::size_of;

    use crate::encoding::EncodingKind;
    use crate::infoset::DfdlSimpleType;
    use crate::io::{BitOrder, ByteOrder};
    use crate::schema::ir::{
        CompiledElement, CompiledSequence, CompiledType, DfdlProp, ResolvedProperties, TermKind,
    };
    use crate::schema::semantic::arena_eligibility::{
        compute_direct_arena_parse, compute_direct_arena_unparse,
    };
    use crate::schema::semantic::lowering::{SchemaCapabilities, SemanticSchema};
    use crate::schema::types::{LengthKind, OccursCountKind, Representation};
    use crate::schema::SchemaBuilder;
    use crate::types::QName;

    #[test]
    fn test_direct_arena_capability_bits_layout_and_toggle() {
        assert_eq!(size_of::<SchemaCapabilities>(), 2);
        assert!(size_of::<SemanticSchema>() <= 600);

        let base = SchemaCapabilities::from_flags(false, true, false);
        assert!(!base.supports_direct_arena_parse());
        assert!(!base.supports_direct_arena_unparse());
        assert!(!base.has_hidden_groups());
        assert!(base.has_length_fn_exprs());

        let both = base.with_direct_arena(true, true);
        assert!(both.supports_direct_arena_parse());
        assert!(both.supports_direct_arena_unparse());
        assert!(both.has_length_fn_exprs());
        assert!(!both.has_hidden_groups());
        assert!(!both.has_dynamic_bo_enc_or_unsignaled_utf());

        let parse_only = both.with_direct_arena(true, false);
        assert!(parse_only.supports_direct_arena_parse());
        assert!(!parse_only.supports_direct_arena_unparse());
        assert!(parse_only.has_length_fn_exprs());
    }

    #[test]
    fn test_direct_arena_precomputation_matches_lowering_eligible_and_ineligible() {
        // 1. Fixed binary schema -> eligible for both parse and unparse.
        let mut sb = SchemaBuilder::new();
        let bin_p = ResolvedProperties {
            representation: Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            bit_order: BitOrder::MostSignificantBitFirst,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Implicit,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        let f1 = sb
            .add_term_with_props(
                QName::local("id"),
                TermKind::Element(CompiledElement {
                    name: QName::local("id"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_p.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![f1],
                }),
                bin_p.clone(),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_p,
            )
            .unwrap();
        sb.set_root(root);
        let eligible = sb.build_semantic().unwrap();
        assert_eq!(
            eligible.capabilities().supports_direct_arena_parse(),
            compute_direct_arena_parse(&eligible)
        );
        assert_eq!(
            eligible.capabilities().supports_direct_arena_unparse(),
            compute_direct_arena_unparse(&eligible)
        );
        assert!(eligible.capabilities().supports_direct_arena_parse());
        assert!(eligible.capabilities().supports_direct_arena_unparse());

        // 2. Delimited text schema -> ineligible for both parse and unparse.
        let mut sb2 = SchemaBuilder::new();
        let txt_p = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        let t1 = sb2
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p.clone(),
            )
            .unwrap();
        let mut seq_p = txt_p.clone();
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let tseq = sb2
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![t1],
                }),
                seq_p,
            )
            .unwrap();
        let troot = sb2
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(tseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p,
            )
            .unwrap();
        sb2.set_root(troot);
        let delimited = sb2.build_semantic().unwrap();
        assert!(!delimited.capabilities().supports_direct_arena_parse());
        assert!(!delimited.capabilities().supports_direct_arena_unparse());
        assert_eq!(
            delimited.capabilities().supports_direct_arena_parse(),
            compute_direct_arena_parse(&delimited)
        );
        assert_eq!(
            delimited.capabilities().supports_direct_arena_unparse(),
            compute_direct_arena_unparse(&delimited)
        );
    }
}
