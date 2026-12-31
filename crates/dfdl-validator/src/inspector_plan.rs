//! Cursor-relative IPS v2 protocol-inspector plan compiler (`ValidatorPlan::compile_protocol_inspector`).
//!
//! # Architecture Role
//!
//! Extends the static fixed-binary `ValidatorPlan` compiler with a cursor-relative bytecode
//! backend designed for streaming protocol inspection (IDS/IPS) without allocating an infoset
//! tree. Schemas that fit the supported subset execute directly on `PortableValidator` via
//! `engine::cursor::exec_cursor_ops`; all remaining valid DFDL 1.0 schemas fall back cleanly
//! through [`crate::inspector::ProtocolInspector`] when the `inspector` feature is enabled.
//!
//! # Supported IPS v2 Constructs
//!
//! - **Static and dynamic framing**: byte/bit alignment (`AlignCursor`), `leadingSkip` /
//!   `trailingSkip`, and static `dfdl:initiator` byte prefixes (`CheckStaticBytes`).
//! - **Dynamic explicit lengths**: `SlotExpr`-computed `dfdl:length` for opaque `xs:hexBinary`
//!   and fixed/dynamic US-ASCII strings (`DynamicSkip`, `DynamicBoundedFrame`).
//! - **Packed BCD calendars**: strict `dfdl-kernel` BCD validation (`CheckBcdCalendar`).
//! - **Counted and pattern-discriminated arrays**: `occursCountKind="expression"` with
//!   retained `ValueSlotId` counts (`DynamicArrayLoop`), and dot-pattern discriminators
//!   (`ParsedPatternArrayLoop`).
//! - **Choice dispatch**: slot-backed or lookahead-bit `choiceDispatchKey` branching
//!   (`CursorTaggedChoice`) with transactional slot/issue rollback on failure.
//! - **Assertions & XSD facets**: pure slot-arithmetic `dfdl:assert` predicates
//!   (`CheckSlotExpr`), plus severity-configurable or fatal XSD ranges, enumerations, and regexes.
//!
//! # Key Invariants
//!
//! - **Strict frame confinement**: every dynamic child frame enforces `[cursor .. frame_end]`
//!   bounds so malformed inner lengths can never read past an enclosing message boundary.
//! - **Fail-closed unsupported lowering**: any dynamic property, non-ASCII string constraint,
//!   or expression outside the `SlotExpr` mini-VM returns a structured `CapabilityDiagnostic`
//!   so callers can route deterministically to `ParserEngine`.
//! - **Zero steady-state heap allocation**: all slot indices, regex automata, BCD layouts, and
//!   initiator byte sequences are precompiled once at plan-build time.
//! - **Conservative slot retention**: `collect_live_inspector_slots` retains scalar values only
//!   when referenced by downstream `length`, `occursCount`, `choiceDispatchKey`, or `assert`
//!   expressions.
//!
//! # Compilation Pipeline
//!
//! ```text
//! SemanticSchema
//!   ├── collect_live_inspector_slots()  ──► dense ValueSlotId map for referenced fields
//!   ├── lower_inspector_term()          ──► recursive framing + sequence/choice/element lowering
//!   │     ├── check_common_framing()    ──► initiator, terminator, escape-scheme & dot-pattern check
//!   │     ├── emit_framing_prefix()     ──► AlignCursor, SkipRelativeBits, CheckStaticBytes
//!   │     ├── compile_term_asserts()    ──► SlotExpr assertions + fatal-facet detection
//!   │     ├── lower_inspector_simple()  ──► BCD / dynamic skip / scalar / dynamic bounded frame
//!   │     ├── lower_inspector_choice()  ──► CursorTaggedChoice with slot or lookahead key
//!   │     └── emit_occurrence_wrapper() ──► fixed loop, DynamicArrayLoop, or ParsedPatternArrayLoop
//!   └── ValidatorPlan::from_cursor_parts()
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Processing Errors)
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Validation Errors)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Element Length Properties)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (Choice Dispatch Key)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets)
//!
//! Extends [`ValidatorPlan`] beyond strictly static layouts to handle real-world binary protocols
//! without infoset allocation:
//! - Static literal initiator / magic-byte checks (`MatchConstBytes`).
//! - Fixed and expression-driven explicit-length complex frames (`ExplicitLengthFrame`).
//! - Dynamic-length opaque/ASCII payloads (`DynamicSkip`).
//! - Expression-counted (`DynamicArrayLoop`) and parsed/implicit (`ParsedArrayLoop`, including
//!   `testPattern="."` discriminators) arrays.
//! - Strict packed BCD calendar validation (`CheckBcdCalendar`, delegating to `dfdl-kernel`).
//! - Integer/boolean `dfdl:assert` predicates (`CheckPredicate`) and `dfdl:checkConstraints(.)`
//!   escalation (`ScalarCheckOp::fatal_facets`).
//! - ASCII pad trimming, `minLength`/`maxLength`/`length`, and precompiled `xs:pattern` facets.
//! - Direct-dispatch choices over variable-length branches (`CursorTaggedChoice`).
//! - Parse-only validation ignores `dfdl:outputValueCalc` per DFDL §17.
//!
//! Any construct outside this subset fails closed with a [`CapabilityReport`] so callers can
//! delegate transparently to the general engine fallback.

extern crate alloc;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::kernel::state::ValueSlotId;
use dfdl_sir::common::{DelimToken, TextTrimKind};
use dfdl_sir::semantic::{
    BackendProfile, CapabilityDiagnostic, CapabilityReport, CapabilityStatus, ChoiceParseDispatch,
    ContentBoundary, DelimiterKind, ExprOrigin, FramingPlan, PhysicalCodecPlan, SemanticSchema,
    SemanticTerm, SemanticTermKind, UnsupportedReason,
};
use dfdl_sir::types::{
    AlignmentKind, BinaryCalendarRep, CalendarCheckPolicy, FailureType, LengthUnits, NodeId,
    OccursCountKind, ParseUnparsePolicy, SequenceKind, TestKind,
};

use crate::expr::SlotExpr;
use crate::plan::{
    build_scalar_op, single_reason_report, AsciiFacetSpec, ChoiceTagSource, CursorChoiceBranch,
    LowerCtx, ValidatorOp, ValidatorPlan, WireKind,
};

/// Mutable lowering context for cursor-relative IPS v2 plan compilation.
struct InspectorCtx<'a> {
    /// Compiled semantic schema source.
    schema: &'a SemanticSchema,
    /// Map from `NodeId.0` to retained dense `ValueSlotId`.
    live_slots: &'a BTreeMap<u32, ValueSlotId>,
    /// Emitted cursor-relative validation instructions.
    out_ops: Vec<ValidatorOp>,
    /// Count of skip-only fields lowered.
    skipped_count: usize,
    /// Count of checked scalar/BCD/dynamic fields lowered.
    checked_count: usize,
}

impl ValidatorPlan {
    /// Compiles a cursor-relative IPS v2 protocol-inspector plan for `schema`'s root element.
    ///
    /// # Errors
    /// Returns [`CapabilityReport`] if the schema uses constructs outside the IPS v2 subset.
    pub fn compile_protocol_inspector(schema: &SemanticSchema) -> Result<Self, CapabilityReport> {
        Self::compile_protocol_inspector_subtree(schema, schema.root_element_id())
    }

    /// Compiles a cursor-relative IPS v2 protocol-inspector plan rooted at `root_id`.
    ///
    /// # Errors
    /// Returns [`CapabilityReport`] when `root_id` is missing, not a complex element, or uses
    /// constructs outside the IPS v2 subset (delimiters other than literal initiators, variables,
    /// escape schemes, `nillable`, `hiddenGroupRef`, `unordered`, or unsupported expressions).
    pub fn compile_protocol_inspector_subtree(
        schema: &SemanticSchema,
        root_id: NodeId,
    ) -> Result<Self, CapabilityReport> {
        let root_term = schema.semantic_term(root_id).ok_or_else(|| {
            single_reason_report(
                root_id,
                "<missing>",
                UnsupportedReason::MissingTerm(root_id),
            )
        })?;
        if !matches!(&root_term.kind, SemanticTermKind::ComplexElement { .. }) {
            return Err(single_reason_report(
                root_id,
                &root_term.name.local_name,
                UnsupportedReason::MissingSemanticPlan(root_id),
            ));
        }

        let live_slots = collect_live_inspector_slots(schema);
        let mut ctx = InspectorCtx {
            schema,
            live_slots: &live_slots,
            out_ops: Vec::new(),
            skipped_count: 0,
            checked_count: 0,
        };
        lower_inspector_term(&mut ctx, root_id, true).map_err(|diag| CapabilityReport {
            profile: BackendProfile::PortableBinaryValidator,
            root_term_id: root_id,
            status: CapabilityStatus::Unsupported,
            supported_term_count: 0,
            guards: Vec::new(),
            reasons: alloc::vec![diag],
        })?;
        Ok(Self::from_cursor_parts(
            root_id,
            ctx.out_ops,
            live_slots.len(),
            ctx.skipped_count,
            ctx.checked_count,
        ))
    }
}

/// Scans `schema`'s expression inventory and assigns dense [`ValueSlotId`] indices to every
/// scalar node referenced by IPS v2 expressions (`ChoiceDispatchKey`, `Length`, `OccursCount`,
/// and `Assert`).
fn collect_live_inspector_slots(schema: &SemanticSchema) -> BTreeMap<u32, ValueSlotId> {
    let mut map = BTreeMap::new();
    let mut register = |nid: NodeId| {
        if !map.contains_key(&nid.0) {
            if let Ok(slot_u32) = u32::try_from(map.len()) {
                map.insert(nid.0, ValueSlotId(slot_u32));
            }
        }
    };
    for entry in schema.expr_inventory() {
        if !entry.parsed {
            continue;
        }
        let relevant = matches!(
            entry.origin,
            ExprOrigin::ChoiceDispatchKey
                | ExprOrigin::Length
                | ExprOrigin::OccursCount
                | ExprOrigin::Assert(_)
        );
        if !relevant {
            continue;
        }
        for pref in &entry.deps.path_refs {
            for &tid in &pref.target_nodes {
                register(tid);
            }
        }
        // Register owning node when a non-`checkConstraints(.)` assertion reads self `.`.
        if matches!(entry.origin, ExprOrigin::Assert(_)) {
            if let Some(ref ast) = entry.ast {
                if !SlotExpr::is_check_constraints_self(ast) && ast.needs_infoset_doc() {
                    register(entry.owner);
                }
            }
        }
    }
    map
}

/// Decodes a DFDL single-byte ASCII pad character specification (literal char, `%#rXX;`, `%SP;`, etc.).
fn decode_single_ascii_pad_byte(raw: &str) -> Option<u8> {
    if raw.len() == 1 && raw.is_ascii() && raw != "%" {
        return raw.as_bytes().first().copied();
    }
    match raw {
        "%SP;" => return Some(b' '),
        "%NUL;" => return Some(0),
        "%HT;" => return Some(b'\t'),
        "%LF;" => return Some(b'\n'),
        "%CR;" => return Some(b'\r'),
        _ => {}
    }
    if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(raw) {
        return (rb <= 0x7F).then_some(rb);
    }
    let decoded = dfdl_core::properties::decode_dfdl_character_entities(raw);
    if decoded.len() == 1 && decoded.is_ascii() {
        decoded.as_bytes().first().copied()
    } else {
        None
    }
}

/// Returns `true` iff `term` carries solely a `<dfdl:discriminator testKind="pattern" testPattern="."/>`.
fn has_dot_pattern_discriminator_only(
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

/// Builds a [`CapabilityDiagnostic`] anchored at `term`.
fn diag(term: &SemanticTerm, reason: UnsupportedReason) -> CapabilityDiagnostic {
    CapabilityDiagnostic {
        term_id: term.id,
        term_name: term.name.local_name.clone(),
        reason,
    }
}

/// Extracts exact byte sequence for a static literal initiator, or returns `Err` for
/// dynamic, multi-alternative, `%NL;`, `%WSP*;`, or non-ASCII delimiters.
fn extract_static_initiator_bytes(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    framing: &FramingPlan,
) -> Result<Option<Vec<u8>>, CapabilityDiagnostic> {
    match framing.initiator {
        DelimiterKind::None => Ok(None),
        DelimiterKind::Dynamic => Err(diag(
            term,
            UnsupportedReason::DynamicPropertyOrExpression("initiator"),
        )),
        DelimiterKind::Static(id) => {
            let Some(delim) = schema.static_delim(id) else {
                return Err(diag(term, UnsupportedReason::UnalignedFramingOrSkip));
            };
            if delim.is_empty {
                return Ok(None);
            }
            if delim.is_single_ascii_literal {
                if let Some(ref text) = delim.unparse_decoded_text {
                    if !text.is_empty() {
                        return Ok(Some(text.as_bytes().to_vec()));
                    }
                }
            }
            let Some(ref alts) = delim.parsed_alts else {
                return Err(diag(term, UnsupportedReason::UnalignedFramingOrSkip));
            };
            let [single_alt] = alts.as_ref() else {
                return Err(diag(term, UnsupportedReason::UnalignedFramingOrSkip));
            };
            let mut bytes = Vec::new();
            for tok in single_alt.as_ref() {
                match tok {
                    DelimToken::Literal(bs) => {
                        if !bs.is_ascii() {
                            return Err(diag(term, UnsupportedReason::UnalignedFramingOrSkip));
                        }
                        bytes.extend_from_slice(bs);
                    }
                    DelimToken::RawByte(b) => bytes.push(*b),
                    DelimToken::CharRef(cp) => {
                        let b = u8::try_from(*cp)
                            .ok()
                            .filter(|v| v.is_ascii())
                            .ok_or_else(|| diag(term, UnsupportedReason::UnalignedFramingOrSkip))?;
                        bytes.push(b);
                    }
                    DelimToken::SP => bytes.push(b' '),
                    DelimToken::HT => bytes.push(b'\t'),
                    DelimToken::CR => bytes.push(b'\r'),
                    DelimToken::LF => bytes.push(b'\n'),
                    DelimToken::FF => bytes.push(0x0C),
                    DelimToken::VT => bytes.push(0x0B),
                    DelimToken::NUL => bytes.push(0x00),
                    DelimToken::ES => {}
                    DelimToken::NL
                    | DelimToken::NEL
                    | DelimToken::LS
                    | DelimToken::WSP
                    | DelimToken::WSPStar
                    | DelimToken::WSPPlus => {
                        return Err(diag(term, UnsupportedReason::UnalignedFramingOrSkip));
                    }
                }
            }
            if bytes.is_empty() {
                Ok(None)
            } else {
                Ok(Some(bytes))
            }
        }
    }
}

/// Validates framing and statement restrictions shared by all IPS v2 terms.
fn check_common_framing(
    term: &SemanticTerm,
    allow_initiator: bool,
    allow_dot_discriminator: bool,
    schema: &SemanticSchema,
) -> Result<bool, CapabilityDiagnostic> {
    let framing = &term.framing;
    if framing.is_hidden {
        return Err(diag(
            term,
            UnsupportedReason::UnsupportedStatement("hiddenGroupRef"),
        ));
    }
    if framing.parse_unparse_policy != ParseUnparsePolicy::Both {
        return Err(diag(
            term,
            UnsupportedReason::UnsupportedStatement("parseUnparsePolicy"),
        ));
    }
    if framing.has_escape_scheme
        || framing.trailing_skip_bits > 0
        || !framing.terminator.is_none()
        || !framing.separator.is_none()
        || (!allow_initiator && !framing.initiator.is_none())
    {
        return Err(diag(term, UnsupportedReason::UnalignedFramingOrSkip));
    }
    let sf = term.stmt_flags;
    if sf.has_set_variables() || sf.has_new_variable_instances() {
        return Err(diag(
            term,
            UnsupportedReason::UnsupportedStatement("variables"),
        ));
    }
    if sf.has_pattern_asserts() {
        return Err(diag(
            term,
            UnsupportedReason::UnsupportedStatement("pattern assert"),
        ));
    }
    let mut dot_discriminator = false;
    if sf.has_expr_discriminator() || sf.has_pattern_discriminator() {
        if allow_dot_discriminator && has_dot_pattern_discriminator_only(schema, term, true) {
            dot_discriminator = true;
        } else {
            return Err(diag(
                term,
                UnsupportedReason::UnsupportedStatement("discriminator"),
            ));
        }
    }
    Ok(dot_discriminator)
}

/// Emits optional `leadingSkip`, alignment check/advance, and static literal initiator ops.
fn emit_framing_prefix(
    ctx: &mut InspectorCtx<'_>,
    term: &SemanticTerm,
    allow_initiator: bool,
) -> Result<(), CapabilityDiagnostic> {
    let framing = &term.framing;
    if framing.leading_skip_bits > 0 {
        ctx.out_ops.push(ValidatorOp::SkipRelativeBits {
            term_id: term.id,
            bit_length: framing.leading_skip_bits,
        });
    }
    if framing.alignment_bits > 1 {
        ctx.out_ops.push(ValidatorOp::AlignCursor {
            term_id: term.id,
            alignment_bits: framing.alignment_bits,
            manual: framing.alignment_kind == AlignmentKind::Manual,
        });
    }
    if allow_initiator {
        if let Some(expected) = extract_static_initiator_bytes(ctx.schema, term, framing)? {
            ctx.out_ops.push(ValidatorOp::MatchConstBytes {
                term_id: term.id,
                expected,
            });
        }
    }
    Ok(())
}

/// Compiles a term's `dfdl:assert` expression statements into `(predicates, check_constraints_fatal)`.
fn compile_term_asserts(
    ctx: &InspectorCtx<'_>,
    term: &SemanticTerm,
) -> Result<(Vec<ValidatorOp>, bool), CapabilityDiagnostic> {
    let mut out = Vec::new();
    let mut fatal_facets = false;
    if !term.stmt_flags.has_expr_asserts() {
        return Ok((out, fatal_facets));
    }
    let Some(sp) = ctx.schema.statement_plan(term.id) else {
        return Ok((out, fatal_facets));
    };
    let Some(ref asserts) = sp.asserts else {
        return Ok((out, fatal_facets));
    };
    let mut expr_idx = 0usize;
    for a in asserts.as_ref() {
        if a.test_kind != TestKind::Expression {
            return Err(diag(
                term,
                UnsupportedReason::UnsupportedStatement("pattern assert"),
            ));
        }
        let eid = sp
            .assert_exprs
            .get(expr_idx)
            .copied()
            .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedStatement("assert")))?;
        expr_idx = expr_idx.saturating_add(1);
        let entry = ctx
            .schema
            .expr_entry(eid)
            .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedStatement("assert")))?;
        let ast = entry
            .ast
            .as_ref()
            .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedStatement("assert")))?;
        let recoverable = matches!(a.failure_type, FailureType::RecoverableError);
        if SlotExpr::is_check_constraints_self(ast) {
            if !recoverable {
                fatal_facets = true;
            }
            continue;
        }
        let compiled = SlotExpr::compile(ast, term.id, &entry.deps.path_refs, ctx.live_slots)
            .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedStatement("assert")))?;
        out.push(ValidatorOp::CheckPredicate {
            term_id: term.id,
            expr: compiled,
            recoverable,
        });
    }
    Ok((out, fatal_facets))
}

/// Resolves a term's expression with the given `ExprOrigin` into a compiled [`SlotExpr`].
fn compile_origin_expr(
    ctx: &InspectorCtx<'_>,
    term: &SemanticTerm,
    origin: ExprOrigin,
) -> Result<SlotExpr, CapabilityDiagnostic> {
    let ep = ctx
        .schema
        .expr_plan(term.id)
        .ok_or_else(|| diag(term, UnsupportedReason::DynamicPropertyOrExpression("expr")))?;
    let entry = ep
        .expr_ids
        .iter()
        .copied()
        .filter_map(|eid| ctx.schema.expr_entry(eid))
        .find(|e| e.origin == origin && e.parsed)
        .ok_or_else(|| diag(term, UnsupportedReason::DynamicPropertyOrExpression("expr")))?;
    let ast = entry
        .ast
        .as_ref()
        .ok_or_else(|| diag(term, UnsupportedReason::DynamicPropertyOrExpression("expr")))?;
    SlotExpr::compile(ast, term.id, &entry.deps.path_refs, ctx.live_slots)
        .ok_or_else(|| diag(term, UnsupportedReason::DynamicPropertyOrExpression("expr")))
}

/// Returns the bit multiplier for `lengthUnits` (`1` for bits, `8` for bytes/ASCII characters).
const fn unit_bits_for(units: LengthUnits, is_ascii: bool) -> Option<usize> {
    match units {
        LengthUnits::Bits if !is_ascii => Some(1),
        LengthUnits::Bytes => Some(8),
        LengthUnits::Characters if is_ascii => Some(8),
        _ => None,
    }
}

/// Extracts optional ASCII trim/length/pattern constraints for `WireKind::AsciiString`.
fn build_ascii_facet_spec(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    constraints: Option<&dfdl_sir::semantic::LoweredValidationConstraints>,
) -> Result<Option<Box<AsciiFacetSpec>>, CapabilityDiagnostic> {
    let (trim_pad_byte, justification) = if term.framing.text_trim_kind == TextTrimKind::PadChar {
        let tf = schema
            .term_text_format(term.id)
            .ok_or_else(|| diag(term, UnsupportedReason::NonBinaryRepresentation))?;
        let pad = decode_single_ascii_pad_byte(&tf.text_pad_char)
            .ok_or_else(|| diag(term, UnsupportedReason::NonBinaryRepresentation))?;
        (Some(pad), tf.text_string_justification)
    } else {
        (
            None,
            schema
                .term_text_format(term.id)
                .map_or(dfdl_sir::types::TextJustification::Left, |tf| {
                    tf.text_string_justification
                }),
        )
    };

    let (min_length, max_length, exact_length, patterns) =
        if let Some(facets) = constraints.and_then(|c| c.facets.as_deref()) {
            if facets.total_digits.is_some()
                || facets.fraction_digits.is_some()
                || !facets.union_members.is_empty()
            {
                return Err(diag(term, UnsupportedReason::NonBinaryRepresentation));
            }
            let mut pats = Vec::new();
            if facets.pattern.is_some() {
                let re = facets
                    .compiled_pattern
                    .clone()
                    .ok_or_else(|| diag(term, UnsupportedReason::NonBinaryRepresentation))?;
                pats.push(re);
            }
            for (_, opt_re) in facets.extra_patterns.as_ref() {
                let re = opt_re
                    .clone()
                    .ok_or_else(|| diag(term, UnsupportedReason::NonBinaryRepresentation))?;
                pats.push(re);
            }
            (facets.min_length, facets.max_length, facets.length, pats)
        } else {
            (None, None, None, Vec::new())
        };

    if trim_pad_byte.is_none()
        && min_length.is_none()
        && max_length.is_none()
        && exact_length.is_none()
        && patterns.is_empty()
    {
        Ok(None)
    } else {
        Ok(Some(Box::new(AsciiFacetSpec {
            trim_pad_byte,
            justification,
            min_length,
            max_length,
            exact_length,
            patterns,
        })))
    }
}

/// Checks whether a scalar `fixed` or `enumeration` text constraint contains only 7-bit ASCII.
fn text_constraints_are_ascii(
    constraints: Option<&dfdl_sir::semantic::LoweredValidationConstraints>,
) -> bool {
    let Some(c) = constraints else {
        return true;
    };
    if let Some(dfdl_core::infoset::DfdlValue::String(ref s)) = c.fixed_value {
        if !s.is_ascii() {
            return false;
        }
    }
    c.enumeration().iter().all(|e| e.is_ascii())
}

/// Recursively lowers a `SemanticTerm` into cursor-relative IPS v2 `ValidatorOp` instructions.
fn lower_inspector_term(
    ctx: &mut InspectorCtx<'_>,
    node_id: NodeId,
    allow_initiator: bool,
) -> Result<(), CapabilityDiagnostic> {
    let term = ctx
        .schema
        .semantic_term(node_id)
        .ok_or_else(|| CapabilityDiagnostic {
            term_id: node_id,
            term_name: String::from("<missing>"),
            reason: UnsupportedReason::MissingTerm(node_id),
        })?;
    let framing = &term.framing;

    match &term.kind {
        SemanticTermKind::Sequence(seq_plan) => {
            if seq_plan.kind == SequenceKind::Unordered {
                return Err(diag(
                    term,
                    UnsupportedReason::UnsupportedStatement("unordered"),
                ));
            }
            let _ = check_common_framing(term, allow_initiator, false, ctx.schema)?;
            emit_framing_prefix(ctx, term, allow_initiator)?;
            for mp in &seq_plan.members {
                lower_inspector_term(ctx, mp.member_id, true)?;
            }
            let (asserts, _) = compile_term_asserts(ctx, term)?;
            ctx.out_ops.extend(asserts);
            Ok(())
        }
        SemanticTermKind::GroupRef(gref) => {
            let _ = check_common_framing(term, false, false, ctx.schema)?;
            let target = if gref.is_transparent {
                gref.ultimate_target
            } else {
                gref.immediate_target
            };
            if !gref.is_transparent && framing.alignment_bits > 1 {
                ctx.out_ops.push(ValidatorOp::AlignCursor {
                    term_id: node_id,
                    alignment_bits: framing.alignment_bits,
                    manual: framing.alignment_kind == AlignmentKind::Manual,
                });
            }
            lower_inspector_term(ctx, target, allow_initiator)
        }
        SemanticTermKind::ComplexElement {
            child_id,
            is_nillable,
            occurrence,
            ..
        } => {
            if *is_nillable {
                return Err(diag(term, UnsupportedReason::NillableUnsupported));
            }
            let dot_disc = check_common_framing(term, allow_initiator, true, ctx.schema)?;
            let mut occ_ops = InspectorCtx {
                schema: ctx.schema,
                live_slots: ctx.live_slots,
                out_ops: Vec::new(),
                skipped_count: ctx.skipped_count,
                checked_count: ctx.checked_count,
            };
            emit_framing_prefix(&mut occ_ops, term, allow_initiator)?;

            let mut body_ctx = InspectorCtx {
                schema: ctx.schema,
                live_slots: ctx.live_slots,
                out_ops: Vec::new(),
                skipped_count: occ_ops.skipped_count,
                checked_count: occ_ops.checked_count,
            };
            lower_inspector_term(&mut body_ctx, *child_id, true)?;
            let (asserts, _) = compile_term_asserts(ctx, term)?;
            body_ctx.out_ops.extend(asserts);
            occ_ops.skipped_count = body_ctx.skipped_count;
            occ_ops.checked_count = body_ctx.checked_count;

            match &framing.content_boundary {
                ContentBoundary::Implicit | ContentBoundary::ExplicitUnspecified => {
                    occ_ops.out_ops.extend(body_ctx.out_ops);
                }
                ContentBoundary::FixedBits(bits) => {
                    occ_ops.out_ops.push(ValidatorOp::ExplicitLengthFrame {
                        term_id: node_id,
                        fixed_bits: Some(*bits),
                        len_expr: None,
                        unit_bits: 1,
                        body: body_ctx.out_ops,
                    });
                }
                ContentBoundary::ExplicitExpr(units) => {
                    let unit_bits = unit_bits_for(*units, false).ok_or_else(|| {
                        diag(
                            term,
                            UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                        )
                    })?;
                    let len_expr = compile_origin_expr(ctx, term, ExprOrigin::Length)?;
                    occ_ops.out_ops.push(ValidatorOp::ExplicitLengthFrame {
                        term_id: node_id,
                        fixed_bits: None,
                        len_expr: Some(len_expr),
                        unit_bits,
                        body: body_ctx.out_ops,
                    });
                }
                _ => {
                    return Err(diag(
                        term,
                        UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                    ));
                }
            }
            ctx.skipped_count = occ_ops.skipped_count;
            ctx.checked_count = occ_ops.checked_count;
            emit_occurrence_wrapper(ctx, term, occurrence, dot_disc, occ_ops.out_ops)
        }
        SemanticTermKind::SimpleElement {
            simple_type,
            codec,
            is_nillable,
            occurrence,
            validation,
            ..
        } => {
            if *is_nillable {
                return Err(diag(term, UnsupportedReason::NillableUnsupported));
            }
            if term.has_ivc() {
                return Err(diag(
                    term,
                    UnsupportedReason::UnsupportedStatement("inputValueCalc"),
                ));
            }
            // Note: `dfdl:outputValueCalc` is unparse-only per DFDL §17 and safely ignored here.
            let dot_disc = check_common_framing(term, allow_initiator, true, ctx.schema)?;
            let mut occ_ops = InspectorCtx {
                schema: ctx.schema,
                live_slots: ctx.live_slots,
                out_ops: Vec::new(),
                skipped_count: ctx.skipped_count,
                checked_count: ctx.checked_count,
            };
            emit_framing_prefix(&mut occ_ops, term, allow_initiator)?;

            let (asserts, fatal_facets) = compile_term_asserts(ctx, term)?;
            lower_inspector_simple(
                &mut occ_ops,
                &SimpleLowerSpec {
                    term,
                    simple_type: *simple_type,
                    codec,
                    validation,
                    fatal_facets,
                },
            )?;
            occ_ops.out_ops.extend(asserts);
            ctx.skipped_count = occ_ops.skipped_count;
            ctx.checked_count = occ_ops.checked_count;
            emit_occurrence_wrapper(ctx, term, occurrence, dot_disc, occ_ops.out_ops)
        }
        SemanticTermKind::Choice(choice_plan) => {
            let _ = check_common_framing(term, false, false, ctx.schema)?;
            if framing.alignment_bits > 1 {
                ctx.out_ops.push(ValidatorOp::AlignCursor {
                    term_id: node_id,
                    alignment_bits: framing.alignment_bits,
                    manual: framing.alignment_kind == AlignmentKind::Manual,
                });
            }
            lower_inspector_choice(ctx, term, choice_plan)
        }
    }
}

/// Wraps a single occurrence body in `DynamicArrayLoop`, `ParsedArrayLoop`, or repeats it
/// inline for fixed counts.
fn emit_occurrence_wrapper(
    ctx: &mut InspectorCtx<'_>,
    term: &SemanticTerm,
    occ: &dfdl_sir::semantic::OccurrencePlan,
    dot_discriminator: bool,
    body: Vec<ValidatorOp>,
) -> Result<(), CapabilityDiagnostic> {
    if occ.min_occurs == 1 && occ.max_occurs == Some(1) {
        if dot_discriminator {
            ctx.out_ops.push(ValidatorOp::ParsedArrayLoop {
                term_id: term.id,
                min_occurs: 1,
                max_occurs: Some(1),
                dot_discriminator: true,
                body,
            });
        } else {
            ctx.out_ops.extend(body);
        }
        return Ok(());
    }
    match occ.occurs_count_kind {
        OccursCountKind::Expression => {
            let count_expr = compile_origin_expr(ctx, term, ExprOrigin::OccursCount)?;
            ctx.out_ops.push(ValidatorOp::DynamicArrayLoop {
                term_id: term.id,
                count_expr,
                min_occurs: occ.min_occurs,
                max_occurs: occ.max_occurs,
                body,
            });
            Ok(())
        }
        OccursCountKind::Fixed => {
            let Some(max) = occ.max_occurs else {
                return Err(diag(term, UnsupportedReason::VariableOrDynamicOccurs));
            };
            if max != occ.min_occurs {
                return Err(diag(term, UnsupportedReason::VariableOrDynamicOccurs));
            }
            for _ in 0..max {
                ctx.out_ops.extend(body.iter().cloned());
            }
            Ok(())
        }
        OccursCountKind::Implicit => {
            if occ.max_occurs == Some(occ.min_occurs) && !dot_discriminator {
                for _ in 0..occ.min_occurs {
                    ctx.out_ops.extend(body.iter().cloned());
                }
            } else {
                ctx.out_ops.push(ValidatorOp::ParsedArrayLoop {
                    term_id: term.id,
                    min_occurs: occ.min_occurs,
                    max_occurs: occ.max_occurs,
                    dot_discriminator,
                    body,
                });
            }
            Ok(())
        }
        OccursCountKind::Parsed => {
            ctx.out_ops.push(ValidatorOp::ParsedArrayLoop {
                term_id: term.id,
                min_occurs: occ.min_occurs,
                max_occurs: occ.max_occurs,
                dot_discriminator,
                body,
            });
            Ok(())
        }
        OccursCountKind::StopValue => Err(diag(term, UnsupportedReason::VariableOrDynamicOccurs)),
    }
}

/// Bundled metadata for lowering a single simple scalar occurrence in IPS v2 plans.
struct SimpleLowerSpec<'a> {
    /// Target simple element term.
    term: &'a SemanticTerm,
    /// Declared XSD simple type.
    simple_type: dfdl_core::infoset::DfdlSimpleType,
    /// Lowered physical codec plan.
    codec: &'a PhysicalCodecPlan,
    /// Compiled XSD facet/fixed validation plan.
    validation: &'a dfdl_sir::semantic::CompiledValidationPlan,
    /// Whether XSD facet mismatches are treated as fatal assertions.
    fatal_facets: bool,
}

/// Lowers one simple scalar occurrence into `CheckBcdCalendar`, `DynamicSkip`,
/// `SkipRelativeBits`, or `CheckRelativeScalar`.
fn lower_inspector_simple(
    ctx: &mut InspectorCtx<'_>,
    spec: &SimpleLowerSpec<'_>,
) -> Result<(), CapabilityDiagnostic> {
    let SimpleLowerSpec {
        term,
        simple_type,
        codec,
        validation,
        fatal_facets,
    } = *spec;
    let framing = &term.framing;

    // 1. Strict packed BCD calendar validation via `dfdl-kernel`.
    if let PhysicalCodecPlan::BinaryCalendar {
        rep: BinaryCalendarRep::Bcd,
        ..
    } = codec
    {
        let layout = ctx
            .schema
            .term_calendar(term.id)
            .filter(|c| c.check_policy == CalendarCheckPolicy::Strict)
            .and_then(|c| c.bcd_layout)
            .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedSimpleType(simple_type)))?;
        if ctx.live_slots.contains_key(&term.id.0) || validation.constraints.is_some() {
            return Err(diag(
                term,
                UnsupportedReason::UnsupportedSimpleType(simple_type),
            ));
        }
        ctx.out_ops.push(ValidatorOp::CheckBcdCalendar {
            term_id: term.id,
            layout,
        });
        ctx.checked_count = ctx.checked_count.saturating_add(1);
        return Ok(());
    }

    // 2. Dynamic explicit-length opaque `hexBinary` or ASCII `xs:string`.
    if let ContentBoundary::ExplicitExpr(units) = framing.content_boundary {
        let is_ascii = match codec {
            PhysicalCodecPlan::BinaryHex { .. } => false,
            PhysicalCodecPlan::TextString {
                encoding,
                string_as_xml,
                ..
            } => {
                if *string_as_xml
                    || !matches!(
                        encoding,
                        dfdl_sir::semantic::RuntimeValue::Static(EncodingKind::Ascii)
                    )
                    || validation.constraints.is_some()
                    || ctx.live_slots.contains_key(&term.id.0)
                {
                    return Err(diag(
                        term,
                        UnsupportedReason::UnsupportedSimpleType(simple_type),
                    ));
                }
                true
            }
            _ => {
                return Err(diag(
                    term,
                    UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                ))
            }
        };
        let unit_bits = unit_bits_for(units, is_ascii).ok_or_else(|| {
            diag(
                term,
                UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            )
        })?;
        let len_expr = compile_origin_expr(ctx, term, ExprOrigin::Length)?;
        if is_ascii {
            ctx.out_ops.push(ValidatorOp::AlignCursor {
                term_id: term.id,
                alignment_bits: 8,
                manual: framing.alignment_kind == AlignmentKind::Manual,
            });
        }
        ctx.out_ops.push(ValidatorOp::DynamicSkip {
            term_id: term.id,
            len_expr,
            unit_bits,
            is_ascii,
            error_on_non_ascii: framing.encoding_error_policy_error,
        });
        ctx.checked_count = ctx.checked_count.saturating_add(1);
        return Ok(());
    }

    // 3. Enforce ASCII-only text strings (fixed-length `TextString` or `RepType` wrapping it).
    let is_ascii_text = matches!(codec, PhysicalCodecPlan::TextString { .. })
        || matches!(codec, PhysicalCodecPlan::RepType { wire_plan, .. } if matches!(wire_plan.as_ref(), PhysicalCodecPlan::TextString { .. }));
    if is_ascii_text {
        let encoding = match codec {
            PhysicalCodecPlan::TextString { encoding, .. } => encoding,
            PhysicalCodecPlan::RepType { wire_plan, .. } => match wire_plan.as_ref() {
                PhysicalCodecPlan::TextString { encoding, .. } => encoding,
                _ => return Err(diag(term, UnsupportedReason::NonBinaryRepresentation)),
            },
            _ => return Err(diag(term, UnsupportedReason::NonBinaryRepresentation)),
        };
        if !matches!(
            encoding,
            dfdl_sir::semantic::RuntimeValue::Static(EncodingKind::Ascii)
        ) {
            return Err(diag(term, UnsupportedReason::NonBinaryRepresentation));
        }
        ctx.out_ops.push(ValidatorOp::AlignCursor {
            term_id: term.id,
            alignment_bits: 8,
            manual: framing.alignment_kind == AlignmentKind::Manual,
        });
    }

    // 4. Build scalar op using the shared `build_scalar_op` helper. For ASCII text with
    //    `encodingErrorPolicy="replace"` and pure-ASCII literals, temporarily evaluate with
    //    `error_policy` satisfied because U+FFFD never equals any ASCII literal.
    let retain_slot = ctx.live_slots.get(&term.id.0).copied();
    let lower_ctx = LowerCtx {
        schema: ctx.schema,
        live_slots: ctx.live_slots,
        cursor: 0,
        verified_cursor: 0,
        current_bit_order: framing.bit_order,
        out_ops: Vec::new(),
        skipped_count: 0,
        checked_count: 0,
    };
    let mut tmp_framing = *framing;
    let orig_error_on_non_ascii = framing.encoding_error_policy_error;
    if is_ascii_text
        && !orig_error_on_non_ascii
        && text_constraints_are_ascii(validation.constraints.as_deref())
    {
        tmp_framing.encoding_error_policy_error = true;
    }
    let mut sc = build_scalar_op(
        &lower_ctx,
        term,
        simple_type,
        &tmp_framing,
        codec,
        validation,
        retain_slot,
    )?;
    sc.error_on_non_ascii = orig_error_on_non_ascii;
    sc.fatal_facets = fatal_facets;
    if matches!(sc.wire_kind, WireKind::AsciiString) {
        sc.text_constraints =
            build_ascii_facet_spec(ctx.schema, term, validation.constraints.as_deref())?;
    } else if validation.constraints.as_deref().is_some_and(
        dfdl_sir::semantic::LoweredValidationConstraints::has_unsupported_simple_facets,
    ) {
        return Err(diag(
            term,
            UnsupportedReason::UnsupportedSimpleType(simple_type),
        ));
    }

    let can_skip = retain_slot.is_none()
        && matches!(sc.wire_kind, WireKind::Int { .. } | WireKind::HexBinary)
        && sc.fixed.is_none()
        && sc.enumeration.is_none()
        && sc.range.is_none()
        && sc.rep_values.is_none()
        && !sc.fatal_facets;

    if can_skip {
        ctx.out_ops.push(ValidatorOp::SkipRelativeBits {
            term_id: term.id,
            bit_length: sc.bit_length,
        });
        ctx.skipped_count = ctx.skipped_count.saturating_add(1);
    } else {
        ctx.out_ops.push(ValidatorOp::CheckRelativeScalar(sc));
        ctx.checked_count = ctx.checked_count.saturating_add(1);
    }
    Ok(())
}

/// Lowers a direct-dispatch choice into `ValidatorOp::CursorTaggedChoice`.
fn lower_inspector_choice(
    ctx: &mut InspectorCtx<'_>,
    term: &SemanticTerm,
    choice_plan: &dfdl_sir::semantic::ChoicePlan,
) -> Result<(), CapabilityDiagnostic> {
    let disallow_coercion = ctx.schema.tunables().disallow_expression_result_coercion;
    let (tag_source, exact_key_map, key_ranges_list) = match &choice_plan.parse_dispatch {
        ChoiceParseDispatch::Direct {
            lookahead,
            exact_keys,
            key_ranges,
            ..
        } => {
            let src = if let Some(la) = lookahead {
                if disallow_coercion && !la.cast_to_string {
                    return Err(diag(term, UnsupportedReason::UnsupportedChoiceDispatch));
                }
                ChoiceTagSource::LookAheadBits {
                    bit_offset: la.offset_bits,
                    bit_count: la.bit_count,
                    bit_order: la.bit_order,
                    byte_order: la.byte_order,
                }
            } else {
                let entry = ctx
                    .schema
                    .expr_plan(term.id)
                    .into_iter()
                    .flat_map(|ep| ep.expr_ids.iter().copied())
                    .filter_map(|eid| ctx.schema.expr_entry(eid))
                    .find(|e| e.origin == ExprOrigin::ChoiceDispatchKey && e.parsed)
                    .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedChoiceDispatch))?;
                let is_direct_ast = entry.ast.as_ref().is_some_and(|ast| {
                    if disallow_coercion {
                        dfdl_sir::semantic::capability::is_string_wrapped_dispatch_key_ast(ast)
                    } else {
                        dfdl_sir::semantic::capability::is_direct_dispatch_key_ast(ast)
                    }
                });
                if !is_direct_ast {
                    return Err(diag(term, UnsupportedReason::UnsupportedChoiceDispatch));
                }
                let target_id = entry
                    .deps
                    .path_refs
                    .first()
                    .and_then(|pr| pr.target_nodes.first().copied())
                    .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedChoiceDispatch))?;
                let slot = ctx
                    .live_slots
                    .get(&target_id.0)
                    .copied()
                    .ok_or_else(|| diag(term, UnsupportedReason::UnsupportedChoiceDispatch))?;
                ChoiceTagSource::Slot(slot)
            };
            (src, exact_keys, key_ranges)
        }
        ChoiceParseDispatch::Sequential { .. } => {
            return Err(diag(term, UnsupportedReason::UnsupportedChoiceDispatch));
        }
    };

    let mut branches = Vec::with_capacity(choice_plan.branches.len());
    for bp in &choice_plan.branches {
        let mut exact_keys = Vec::new();
        for (k_str, &target_bid) in exact_key_map {
            if target_bid == bp.branch_id {
                let trimmed = k_str.trim();
                let parsed = trimmed
                    .parse::<i128>()
                    .map_err(|_| diag(term, UnsupportedReason::UnsupportedChoiceDispatch))?;
                if trimmed != alloc::format!("{parsed}") {
                    return Err(diag(term, UnsupportedReason::UnsupportedChoiceDispatch));
                }
                if !exact_keys.contains(&parsed) {
                    exact_keys.push(parsed);
                }
            }
        }
        if exact_keys.is_empty() {
            if let Some(tag) = bp.single_byte_tag {
                exact_keys.push(i128::from(tag));
            }
        }
        let mut key_ranges = Vec::new();
        for kr in key_ranges_list {
            if kr.branch_id == bp.branch_id {
                key_ranges.push((kr.min, kr.max));
            }
        }
        let mut branch_ctx = InspectorCtx {
            schema: ctx.schema,
            live_slots: ctx.live_slots,
            out_ops: Vec::new(),
            skipped_count: ctx.skipped_count,
            checked_count: ctx.checked_count,
        };
        lower_inspector_term(&mut branch_ctx, bp.branch_id, true)?;
        ctx.skipped_count = branch_ctx.skipped_count;
        ctx.checked_count = branch_ctx.checked_count;
        branches.push(CursorChoiceBranch {
            exact_keys,
            key_ranges,
            ops: branch_ctx.out_ops,
        });
    }

    ctx.out_ops.push(ValidatorOp::CursorTaggedChoice {
        choice_term_id: term.id,
        tag_source,
        branches,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::decode_single_ascii_pad_byte;

    #[test]
    fn test_decode_single_ascii_pad_byte_entities() {
        assert_eq!(decode_single_ascii_pad_byte("%#r00;"), Some(0));
        assert_eq!(decode_single_ascii_pad_byte("%SP;"), Some(b' '));
        assert_eq!(decode_single_ascii_pad_byte(" "), Some(b' '));
        assert_eq!(decode_single_ascii_pad_byte("%#r80;"), None);
    }
}
