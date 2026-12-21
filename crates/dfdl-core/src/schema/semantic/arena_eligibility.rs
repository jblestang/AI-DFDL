//! Static direct-arena parse and unparse eligibility analysis over lowered SIR plans.
//!
//! Computes once during `SemanticSchema` lowering whether a schema can execute directly
//! against a reusable [`InfosetArena`](crate::infoset::InfosetArena) with zero steady-state
//! heap allocations, caching the result inside [`SchemaCapabilities`](super::lowering::SchemaCapabilities)
//! (`DIRECT_ARENA_PARSE` and `DIRECT_ARENA_UNPARSE` bitflags).
//!
//! # Architecture & Dependency Invariant
//!
//! Keeps a strictly one-way dependency from runtime `kernel::parser::arena` and
//! `kernel::unparser::arena` modules down into `schema::semantic::arena_eligibility` without
//! duplicating traversal, framing, or pad/initiator helpers across engines:
//!
//! ```text
//! SemanticSchema::build (lowering.rs)
//!     ├──► compute_direct_arena_parse  ──► SchemaCapabilities::DIRECT_ARENA_PARSE
//!     └──► compute_direct_arena_unparse ─► SchemaCapabilities::DIRECT_ARENA_UNPARSE
//!
//! kernel::{parser, unparser}::arena
//!     └──► shared helpers (static_ascii_initiator, decode_single_ascii_pad_byte,
//!                          extract_parent_sibling_local, extract_ovc_count_sibling_local,
//!                          has_dot_pattern_discriminator_only)
//! ```
//!
//! # Eligibility Invariants
//!
//! - **Bounded static graph**: Total reachable term IDs must remain under
//!   `MAX_DIRECT_ARENA_TERMS` (`2048`), tracked on the stack via `StackVisited` without heap
//!   allocation.
//! - **Zero hidden groups or dynamic framing**: Hidden groups (`dfdl:hiddenGroupRef`), escape
//!   schemes, alignment/skip bits, terminators, separators, dynamic property expressions,
//!   layers, `lengthKind="pattern"`, and `lengthKind="prefixed"` disqualify direct-arena mode.
//! - **Deterministic occurrence & dispatch bounds**: Sequences must be ordered without
//!   separators; choices must use `choiceLengthKind="implicit"` and (on parse) precompiled
//!   `dfdlx:lookAhead` direct dispatch; arrays must have fixed, constant/parent-sibling
//!   `occursCount`, or `testPattern="."` complex repetition.
//! - **Supported simple codecs**: Restricted to fixed-width binary integers (`1..=64` bits),
//!   IEEE 754 floats (`32`/`64` bits), binary booleans (`1..=32` bits), byte-aligned binary hex,
//!   fixed-width ASCII strings, and strict fixed-length BCD calendars.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing, alignment,
//!   delimiters, and content length boundaries
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple type physical
//!   representations (binary numbers, floats, booleans, calendars, strings, hexBinary)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice dispatch
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind`
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Calculated values
//!   (`dfdl:inputValueCalc` and `dfdl:outputValueCalc`)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Relative path steps and `fn:count`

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
///
/// Determines the fixed stack bitset size (`2048 / 64 = 32` `u64` words = 256 bytes) used by
/// `StackVisited`. Any schema whose reachable `NodeId` indices equal or exceed this bound is
/// conservatively treated as ineligible for direct-arena execution and routed to the general
/// parser/unparser engine instead of allocating a heap bitset during lowering.
const MAX_DIRECT_ARENA_TERMS: usize = 2048;

/// Zero-allocation bitset tracking visited `NodeId` values during static eligibility walks.
///
/// Prevents infinite recursion on cyclic or shared DAG subtrees (`GroupRef` or repeated complex
/// elements) while keeping static verification completely free of heap allocations.
struct StackVisited {
    /// Fixed 2048-bit mask stored purely on the stack (`32` × `64`-bit words).
    ///
    /// Bit `id.0 % 64` inside `words[id.0 / 64]` is `1` once `NodeId(id.0)` has been entered.
    words: [u64; MAX_DIRECT_ARENA_TERMS / 64],
}

impl StackVisited {
    /// Creates an empty visited set with all `2048` node bits cleared.
    ///
    /// # Returns
    ///
    /// A zero-initialized `StackVisited` ready for a fresh root-to-leaf walk.
    #[inline]
    const fn new() -> Self {
        Self {
            words: [0; MAX_DIRECT_ARENA_TERMS / 64],
        }
    }

    /// Marks `id` as visited if within the `2048`-node stack bitset capacity.
    ///
    /// # Arguments
    ///
    /// * `id` - Zero-based `NodeId` of the semantic term about to be inspected.
    ///
    /// # Returns
    ///
    /// * `Ok(true)` if `id` was not yet visited and has now been marked.
    /// * `Ok(false)` if `id` was already visited earlier in the same walk (DAG/cycle short-circuit).
    ///
    /// # Errors
    ///
    /// Returns `Err(())` if `id.0 as usize >= MAX_DIRECT_ARENA_TERMS`, signaling that the term
    /// table exceeds the stack-allocated bitset and cannot be verified without heap allocation.
    #[inline]
    fn insert(&mut self, id: NodeId) -> Result<bool, ()> {
        // Compute word slot and single-bit mask for zero-based `NodeId`.
        let idx = id.0 as usize;
        let word_idx = idx / 64;
        let bit_mask = 1u64 << (idx % 64);
        // Reject schemas whose node indices exceed the fixed 2048-bit stack mask.
        let Some(word) = self.words.get_mut(word_idx) else {
            return Err(());
        };
        if (*word & bit_mask) != 0 {
            // Already validated or currently active on the call stack.
            Ok(false)
        } else {
            *word |= bit_mask;
            Ok(true)
        }
    }
}

/// Extracts an exact single-token ASCII literal `dfdl:initiator` when statically representable.
///
/// Both static eligibility checks and the runtime direct-arena parser/unparser call this helper
/// so that initiator acceptance and byte-slice emission stay strictly consistent.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` owning encoding and interned static delimiter tables.
/// * `term` - Target `SemanticTerm` whose `framing.initiator` and `framing.encoding_id` are tested.
///
/// # Returns
///
/// * `Some(&[])` when `term.framing.initiator` is `DelimiterKind::None`.
/// * `Some(bytes)` containing the exact unescaped ASCII initiator bytes when `initiator` is a
///   single-alternative, non-empty, static ASCII literal in a single-byte-compatible encoding
///   (`Ascii`, `Utf8`, or `Iso8859_1`) without `%NL;` or `%#rXX;` raw-byte entities.
/// * `None` for dynamic `{ expr }` initiators, multi-alternative lists, `%ES;`/`%WSP*;` empty
///   matchers, `%NL;`, `%#rXX;`, non-ASCII characters, or multi-byte encodings (`UTF-16`/`UTF-32`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — Character entities
///   (`%ES;`, `%WSP*;`, `%NL;`, `%#rXX;`)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Initiator delimiter
///   specifications and unparse first-alternative semantics
pub(crate) fn static_ascii_initiator<'s>(
    schema: &'s SemanticSchema,
    term: &SemanticTerm,
) -> Option<&'s [u8]> {
    match term.framing.initiator {
        // Absence of an initiator requires matching/emitting zero prefix bytes.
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
            // Reject empty-matching delimiters, multi-alternative lists (`raw != first_alt`),
            // newline entities (dependent on `dfdl:outputNewLine`), and raw-byte entities.
            if delim.can_match_empty
                || delim.is_empty
                || delim.unparse_has_nl
                || delim.unparse_has_raw_byte
                || delim.raw.as_ref() != delim.unparse_first_alt.as_ref()
            {
                return None;
            }
            // Require a pre-decoded literal composed strictly of one or more 7-bit ASCII bytes.
            let lit = delim.unparse_decoded_text.as_deref()?;
            if lit.is_empty() || !lit.is_ascii() {
                return None;
            }
            Some(lit.as_bytes())
        }
        // Expression-driven initiators (`{ expr }`) require general runtime evaluation.
        DelimiterKind::Dynamic => None,
    }
}

/// Decodes a DFDL single-byte ASCII pad character specification (literal char, `%#rXX;`, `%SP;`, etc.).
///
/// Used by both static eligibility analysis (`simple_codec_supported` and `check_term_direct_arena`)
/// and runtime direct-arena string trimming/padding routines to guarantee identical handling of
/// `dfdl:textStringPadCharacter`.
///
/// # Arguments
///
/// * `raw` - Raw `dfdl:textStringPadCharacter` property string from `TextFormatPlan`.
///
/// # Returns
///
/// * `Some(byte)` when `raw` resolves to a single 7-bit ASCII byte (`0x00..=0x7F`), either via
///   a `%#rXX;` raw-byte entity or via DFDL character-entity decoding yielding one ASCII byte.
/// * `None` when `raw` is empty, decodes to multiple bytes, or specifies a byte `>= 0x80`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL character and
///   raw-byte entities
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — `dfdl:textStringPadCharacter`
pub(crate) fn decode_single_ascii_pad_byte(raw: &str) -> Option<u8> {
    // Fast-path raw byte entities (`%#rXX;`), keeping only 7-bit ASCII values (`<= 0x7F`).
    if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(raw) {
        return (rb <= 0x7F).then_some(rb);
    }
    // Otherwise expand named/numeric DFDL entities (e.g., `%SP;`, `%NUL;`) and verify 1-byte ASCII.
    let decoded = crate::expr::properties::decode_dfdl_character_entities(raw);
    if decoded.len() == 1 && decoded.is_ascii() {
        decoded.as_bytes().first().copied()
    } else {
        None
    }
}

/// Checks whether a term's `ExtendedFramingPlan` only carries benign defaults rather than complex
/// framing features.
///
/// Specifically, `output_new_line` (e.g. default `outputNewLine="%LF;"`) is ignored when no `%NL;`
/// entities exist, whereas regex patterns, prefix-length headers, Daffodil layers, stop-value
/// arrays, or uncompiled IVC/OVC fallback strings force general-engine execution.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` storing optional `ExtendedFramingPlan` entries.
/// * `term` - Target `SemanticTerm` to inspect.
///
/// # Returns
///
/// `true` if `term` has no `ExtendedFramingPlan` or all disqualifying extended fields are `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthPattern`)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:prefixLengthType`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` /
///   `dfdl:outputValueCalc` fallback diagnostics)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer`)
pub(crate) fn extended_framing_ok(schema: &SemanticSchema, term: &SemanticTerm) -> bool {
    // Terms with default extended properties carry no `ExtendedFramingPlan` entry (`None`).
    let Some(ext) = term.extended_framing(schema) else {
        return true;
    };
    // Every advanced framing or uncompiled IVC/OVC fallback feature must be absent.
    ext.length_pattern.is_none()
        && ext.prefix_length_type.is_none()
        && ext.layer.is_none()
        && ext.occurs_stop_value.is_none()
        && ext.ivc_fallback_raw.is_none()
        && ext.ovc_fallback_raw.is_none()
}

/// Checks whether `ast` is a relative sibling path `../<local>` with no predicates or prefixes.
///
/// Used to recognize direct-arena-supported `dfdl:occursCount` expressions and the argument inside
/// `fn:count(../<local>)` for `dfdl:outputValueCalc`. Runtime arena engines resolve `<local>` in
/// `O(fields)` across the parent's already-materialized children without full XPath evaluation.
///
/// # Arguments
///
/// * `ast` - Parsed `ExprAst` expression tree to match.
///
/// # Returns
///
/// * `Some(local)` containing the target sibling element's local name when `ast` has the exact
///   shape `../<local>` (relative path, two steps, parent step followed by unpredicated child step
///   with either an unprefixed name or a `QName` without an explicit namespace URI).
/// * `None` for any other expression shape, absolute path, multi-hop path, or predicated step.
///
/// # Normative References
///
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL Expression Language
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Abbreviated parent (`..`) and child axis steps
pub(crate) fn extract_parent_sibling_local(ast: &ExprAst) -> Option<&str> {
    let ExprAst::Path(path) = ast else {
        return None;
    };
    // Require a relative 2-step path: `..` followed by `<local>`.
    if path.is_absolute() || path.steps().len() != 2 {
        return None;
    }
    let s0 = path.steps().first()?;
    let s1 = path.steps().get(1)?;
    // Verify step 0 is bare `..` and step 1 is a bare child-axis step without predicates.
    if !s0.is_parent()
        || s0.index_predicate.is_some()
        || s0.predicate_expr.is_some()
        || s1.axis != PathAxis::Child
        || s1.index_predicate.is_some()
        || s1.predicate_expr.is_some()
    {
        return None;
    }
    // Accept unprefixed names or QNames with `namespace: None` (resolved by local name at runtime).
    match &s1.target {
        StepTarget::Unprefixed(local) => Some(local.as_str()),
        StepTarget::QName(q) if q.namespace.is_none() => Some(q.local_name.as_str()),
        _ => None,
    }
}

/// Extracts `<local>` when `ast` is `fn:count(../<local>)`.
///
/// Recognizes the single `dfdl:outputValueCalc` expression form supported by the direct-arena
/// unparser, allowing a preceding integer header field to emit the count of a sibling array
/// without invoking the full XPath evaluator.
///
/// # Arguments
///
/// * `ast` - Parsed `ExprAst` lowered from `dfdl:outputValueCalc`.
///
/// # Returns
///
/// * `Some(local)` if `ast` is a 1-argument call whose local function name is `"count"` and whose
///   sole argument satisfies `extract_parent_sibling_local`.
/// * `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (`fn:count`)
pub(crate) fn extract_ovc_count_sibling_local(ast: &ExprAst) -> Option<&str> {
    let ExprAst::FnCall { name, args } = ast else {
        return None;
    };
    // Match `count(<arg>)` with a single argument and delegate sibling path checks.
    if name.local_name != "count" || args.len() != 1 {
        return None;
    }
    extract_parent_sibling_local(args.first()?)
}

/// Validates framing invariants and dynamic expression restrictions shared by parse and unparse.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` holding `ExprPlan` and `ExtendedFramingPlan` tables.
/// * `term` - Target `SemanticTerm` being validated.
/// * `allow_initiator` - `true` for elements (may carry a `static_ascii_initiator`), `false` for
///   sequences, choices, and group refs (must have `DelimiterKind::None`).
/// * `validate_ovc` - `true` during unparse eligibility checks, requiring any present
///   `dfdl:outputValueCalc` expression on `term` to match `fn:count(../<local>)`; `false` during
///   parse eligibility checks where `dfdl:outputValueCalc` is ignored.
///
/// # Returns
///
/// `true` if `term` uses zero hidden framing, zero escape schemes, zero skip bits, automatic
/// alignment, no terminators or separators, an admissible initiator, and only supported static or
/// arena-handled expressions.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and skip
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters and escapes
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `inputValueCalc` /
///   `outputValueCalc`
fn framing_and_exprs_ok(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    allow_initiator: bool,
    validate_ovc: bool,
) -> bool {
    let f = &term.framing;
    // Reject hidden terms, escape schemes, non-default extended framing, non-zero skip regions,
    // explicit alignment overrides, terminators, and separators.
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
    // Elements allow static single-token ASCII initiators; model groups must have no initiator.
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
        // On unparse, any `outputValueCalc` must lower to `fn:count(../<local>)`.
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
///
/// Complex array elements with `occursCountKind="implicit"` and `maxOccurs != 1` commonly use
/// `testPattern="."` as an EOF/data-available guard in DFDL schemas. The direct-arena parser
/// implements this pattern directly as a single-byte/character availability check instead of
/// compiling or executing a full regex statement engine.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` holding `StatementPlan` and encoding tables.
/// * `term` - Target `SemanticTerm` whose `stmt_flags` and discriminator pattern are inspected.
/// * `require_single_byte_encoding` - When `true` (parse mode), restricts `term`'s encoding to
///   single-byte-compatible encodings (`Ascii`, `Utf8`, or `Iso8859_1`) so `"."` matches one
///   available input byte/UTF-8 unit safely.
///
/// # Returns
///
/// `true` when `term` has a pattern discriminator whose raw regex is strictly `"."`, has no other
/// statements (no expression discriminator, asserts, `setVariable`, or `newVariableInstance`),
/// and satisfies the optional single-byte encoding check.
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) — DFDL Statement
///   Annotations (`dfdl:discriminator`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Implicit array
///   termination with discriminators
pub(crate) fn has_dot_pattern_discriminator_only(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    require_single_byte_encoding: bool,
) -> bool {
    // Require strictly a pattern discriminator with zero other statement annotations.
    if !term.stmt_flags.has_pattern_discriminator()
        || term.stmt_flags.has_expr_discriminator()
        || term.stmt_flags.has_pattern_asserts()
        || term.stmt_flags.has_expr_asserts()
        || term.stmt_flags.has_set_variables()
        || term.stmt_flags.has_new_variable_instances()
    {
        return false;
    }
    // Check that the lowered discriminator regex string is literally `"."`.
    let has_dot = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.discriminator.as_ref())
        .is_some_and(|d| d.raw == ".");
    // On parse, require a single-byte-compatible encoding so `.` maps to `>= 1` remaining byte.
    has_dot
        && (!require_single_byte_encoding
            || matches!(
                schema.encoding(term.framing.encoding_id),
                EncodingKind::Ascii | EncodingKind::Utf8 | EncodingKind::Iso8859_1
            ))
}

/// Validates occurrence configuration for direct arena element parsing or unparsing.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` for statement and expression AST lookups.
/// * `term` - Element `SemanticTerm` owning `occ`.
/// * `occ` - Precomputed `OccurrencePlan` (`min_occurs`, `max_occurs`, `occurs_count_kind`).
/// * `is_complex` - `true` for `ComplexElement`, `false` for `SimpleElement`.
/// * `is_unparse` - `true` for unparse eligibility, `false` for parse eligibility.
///
/// # Returns
///
/// `true` if occurrence bounds are deterministically executable in the direct-arena engine:
/// - `Fixed`: `min_occurs == max_occurs` (bounded fixed count).
/// - `Implicit`: either fixed (`min_occurs == max_occurs`), or a repeating/optional complex
///   element (`is_complex && max_occurs != Some(1)`) on unparse or guarded by `testPattern="."`.
/// - `Expression`: scalar, constant `occurs_count_constant`, or `../<local>` sibling path.
/// - `Parsed` / `StopValue`: always `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCountKind`
///   (`fixed`, `implicit`, `expression`, `parsed`, `stopValue`) and `dfdl:occursCount`
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
fn occurrence_ok(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    occ: &OccurrencePlan,
    is_complex: bool,
    is_unparse: bool,
) -> bool {
    if is_unparse {
        // Direct-arena unparsing only computes `outputValueCalc` on strictly scalar elements.
        let has_ovc = schema
            .expr_plan(term.id)
            .is_some_and(|ep| ep.ovc_expr.is_some());
        if has_ovc && !occ.is_scalar {
            return false;
        }
    }
    match occ.occurs_count_kind {
        // `fixed` requires matching finite `minOccurs == maxOccurs` (disallows unbounded).
        OccursCountKind::Fixed => occ.max_occurs.is_some_and(|m| occ.min_occurs == m),
        OccursCountKind::Implicit => {
            if occ.max_occurs.is_some_and(|m| occ.min_occurs == m) {
                // Degenerate fixed-bounds `implicit` element (e.g. `1..=1` scalar or `N..=N` array).
                true
            } else if is_complex && occ.max_occurs != Some(1) {
                // Optional/unbounded complex arrays are driven by infoset children on unparse,
                // or by the `testPattern="."` remaining-input loop on parse.
                is_unparse || has_dot_pattern_discriminator_only(schema, term, true)
            } else {
                false
            }
        }
        OccursCountKind::Expression => {
            // Scalars and constant `occursCount` literals need no runtime path lookup.
            if occ.is_scalar || occ.occurs_count_constant.is_some() {
                return true;
            }
            // Dynamic array counts must reference an earlier sibling scalar via `../<local>`.
            schema
                .term_expr_ast(term.id, ExprOrigin::OccursCount)
                .is_some_and(|ast| extract_parent_sibling_local(ast).is_some())
        }
        // Speculative `parsed` arrays and sentinel `stopValue` arrays require general engine support.
        OccursCountKind::Parsed | OccursCountKind::StopValue => false,
    }
}

/// Checks whether `codec` and `term` framing are supported by standalone simple-element arena codecs.
///
/// Enforces exact bit-width, byte-order, float-representation, boolean-rep, string-padding, and
/// BCD calendar invariants implemented by the direct-arena scalar read/write primitives.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` for `TextFormatPlan` and `CalendarPlan` lookups.
/// * `term` - Simple element `SemanticTerm` owning `codec`.
/// * `codec` - Lowered `PhysicalCodecPlan` for `term`.
///
/// # Returns
///
/// `true` when `codec` and its associated framing/format plans are fully handled without
/// falling back to the general engine.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `lengthKind`,
///   `lengthUnits`
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text trimming/padding
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — String properties
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary integers
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — Binary floats
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary booleans
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) — Binary calendars
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — `xs:hexBinary`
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
            // Support 1..=64-bit unsigned ints and 2..=64-bit signed two's-complement ints
            // (a 1-bit signed two's-complement integer has no positive magnitude range).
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
            // IEEE 754 `xs:float` must be 32 bits and `xs:double` must be 64 bits.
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
            // Binary booleans are bounded to 1..=32 bits (default implicit width is 32 bits).
            let bits = explicit_bits.unwrap_or(32);
            if bits == 0 || bits > 32 {
                return false;
            }
            // Validate each concrete rep fits unsigned within `bits` (`0..2^bits`) and `0..=u32::MAX`.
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
                    // Wildcard/unspecified reps (`NotSpecified` / `Empty`) match any non-matching value.
                    BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Empty => Some(None),
                }
            };
            let Some(t) = validate_rep(*true_rep) else {
                return false;
            };
            let Some(f) = validate_rep(*false_rep) else {
                return false;
            };
            // True and false representations cannot collide on the same integer pattern.
            !matches!((t, f), (Some(tv), Some(fv)) if tv == fv)
        }
        // Fixed-length `xs:hexBinary` must be non-empty and whole-byte aligned (`bits % 8 == 0`).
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
            // ASCII fixed-width strings must have a non-zero whole-byte bit count.
            if *bits == 0 || *bits % 8 != 0 {
                return false;
            }
            // When `textTrimKind="padChar"`, the pad character must resolve to a single ASCII byte.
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
            // Support strictly validated BCD calendars whose `bcd_layout.byte_len * 8` matches `FixedBits`.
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
        // Reject BigInt/Decimal, packed numbers, non-BCD calendars, non-ASCII/variable strings, etc.
        _ => false,
    }
}

/// Validates reachability and direct-arena compatibility for one term subtree.
///
/// Performs a depth-first traversal starting from `term_id`, using `visited` to short-circuit
/// already-checked DAG nodes and enforce the `MAX_DIRECT_ARENA_TERMS` cap.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` containing all lowered `SemanticTerm` nodes.
/// * `term_id` - Root `NodeId` of the subtree to inspect.
/// * `visited` - Stack-allocated `StackVisited` bitset preventing redundant work or cycles.
/// * `is_unparse` - `false` when checking direct-arena parse eligibility, `true` when checking
///   direct-arena unparse eligibility.
///
/// # Returns
///
/// `true` if `term_id` and every reachable descendant satisfy all direct-arena invariants for the
/// requested direction (`parse` vs `unparse`); `false` if any term is missing, exceeds
/// `MAX_DIRECT_ARENA_TERMS`, or uses an unsupported framing/codec/statement/occurrence feature.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing and boundaries
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice dispatch
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:outputValueCalc`
fn check_term_direct_arena(
    schema: &SemanticSchema,
    term_id: NodeId,
    visited: &mut StackVisited,
    is_unparse: bool,
) -> bool {
    // Reject if `term_id` exceeds `MAX_DIRECT_ARENA_TERMS`; short-circuit if already verified.
    let Ok(is_new) = visited.insert(term_id) else {
        return false;
    };
    if !is_new {
        return true;
    }
    // Missing term IDs indicate malformed or incomplete lowering; conservatively reject.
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
            // Simple elements must not be nillable, defaulted, IVC-backed, repType-mapped,
            // statement-annotated, or violate framing/occurrence invariants.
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
                // `fn:count(../<local>)` OVC targets on unparse must have an integer simple type
                // capable of receiving a `usize` element count.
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
            // Verify physical codec and format plan details.
            simple_codec_supported(schema, term, codec)
        }
        SemanticTermKind::ComplexElement {
            child_id,
            is_nillable,
            default_value,
            occurrence,
            ..
        } => {
            // Complex elements must not be nillable/defaulted and may only use `Implicit` or
            // constant `FixedBits` content boundaries.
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
            // Recurse into the complex element's model group (`Sequence`, `Choice`, or `GroupRef`).
            check_term_direct_arena(schema, *child_id, visited, is_unparse)
        }
        SemanticTermKind::Sequence(seq) => {
            // Only ordered sequences without separators or statement annotations are supported.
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
                // Reject representationless/empty-sequence members that require general handling.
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
            // Choices must use implicit length, carry no statements, and pass group framing checks.
            if ch.choice_length_kind != LengthKind::Implicit
                || term.stmt_flags.has_any()
                || !framing_and_exprs_ok(schema, term, false, is_unparse)
            {
                return false;
            }
            if !is_unparse {
                // Direct-arena parsing requires precompiled `dfdlx:lookAhead` direct dispatch so
                // branch selection never triggers speculative backtracking.
                let ChoiceParseDispatch::Direct {
                    lookahead: Some(_), ..
                } = &ch.parse_dispatch
                else {
                    return false;
                };
            }
            // Every branch subtree must itself be direct-arena eligible.
            for br in &ch.branches {
                if !check_term_direct_arena(schema, br.branch_id, visited, is_unparse) {
                    return false;
                }
            }
            true
        }
        SemanticTermKind::GroupRef(gr) => {
            // Hidden group chains and statement-annotated group refs are ineligible; otherwise
            // validate framing on the ref itself and follow `ultimate_target`.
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
///
/// Called once during `SemanticSchema` lowering (`lowering.rs`) to populate
/// `SchemaCapabilities::DIRECT_ARENA_PARSE`.
///
/// # Arguments
///
/// * `schema` - Fully lowered `SemanticSchema` whose root term graph and capabilities are
///   already populated.
///
/// # Returns
///
/// `true` if `schema` contains no hidden groups and its entire term graph reachable from
/// `schema.root_element_id()` satisfies all direct-arena parse invariants.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups
#[must_use]
pub(crate) fn compute_direct_arena_parse(schema: &SemanticSchema) -> bool {
    // Fast reject if any hidden group exists anywhere in the schema.
    if schema.capabilities().has_hidden_groups() {
        return false;
    }
    let root_id = schema.root_element_id();
    let mut visited = StackVisited::new();
    // Walk from the root element in parse mode (`is_unparse = false`).
    check_term_direct_arena(schema, root_id, &mut visited, false)
}

/// Computes statically whether `schema` is eligible for direct zero-allocation arena unparsing.
///
/// Called once during `SemanticSchema` lowering (`lowering.rs`) to populate
/// `SchemaCapabilities::DIRECT_ARENA_UNPARSE`.
///
/// # Arguments
///
/// * `schema` - Fully lowered `SemanticSchema` whose root term graph and capabilities are
///   already populated.
///
/// # Returns
///
/// `true` if `schema` contains no hidden groups and its entire term graph reachable from
/// `schema.root_element_id()` satisfies all direct-arena unparse invariants (including
/// `fn:count(../<local>)` validation on any `dfdl:outputValueCalc` and ASCII pad-byte checks).
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
#[must_use]
pub(crate) fn compute_direct_arena_unparse(schema: &SemanticSchema) -> bool {
    // Fast reject if any hidden group exists anywhere in the schema.
    if schema.capabilities().has_hidden_groups() {
        return false;
    }
    let root_id = schema.root_element_id();
    let mut visited = StackVisited::new();
    // Walk from the root element in unparse mode (`is_unparse = true`).
    check_term_direct_arena(schema, root_id, &mut visited, true)
}

/// Unit tests verifying `SchemaCapabilities` direct-arena bitflags and static eligibility lowering.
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

    /// Verifies compact struct sizes and non-destructive toggling of direct-arena capability bits.
    #[test]
    fn test_direct_arena_capability_bits_layout_and_toggle() {
        // Guard against accidental size regressions on `SchemaCapabilities` (2 bytes) and `SemanticSchema`.
        assert_eq!(size_of::<SchemaCapabilities>(), 2);
        assert!(size_of::<SemanticSchema>() <= 600);

        // Arrange: start with `has_length_fn_exprs = true` and direct-arena flags unset.
        let base = SchemaCapabilities::from_flags(false, true, false);
        assert!(!base.supports_direct_arena_parse());
        assert!(!base.supports_direct_arena_unparse());
        assert!(!base.has_hidden_groups());
        assert!(base.has_length_fn_exprs());

        // Act/Assert: enable both direct-arena bits and confirm pre-existing bits remain intact.
        let both = base.with_direct_arena(true, true);
        assert!(both.supports_direct_arena_parse());
        assert!(both.supports_direct_arena_unparse());
        assert!(both.has_length_fn_exprs());
        assert!(!both.has_hidden_groups());
        assert!(!both.has_dynamic_bo_enc_or_unsignaled_utf());

        // Act/Assert: clear only unparse bit and verify parse + length-expr bits stay preserved.
        let parse_only = both.with_direct_arena(true, false);
        assert!(parse_only.supports_direct_arena_parse());
        assert!(!parse_only.supports_direct_arena_unparse());
        assert!(parse_only.has_length_fn_exprs());
    }

    /// Verifies that `SemanticSchema` lowering precomputes the exact same direct-arena flags as
    /// `compute_direct_arena_parse` / `compute_direct_arena_unparse` for eligible and ineligible schemas.
    #[test]
    fn test_direct_arena_precomputation_matches_lowering_eligible_and_ineligible() {
        // 1. Fixed binary schema -> eligible for both parse and unparse.
        // Arrange: build a 1-field (`xs:unsignedInt`, big-endian, implicit fixed length) complex root.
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
        // Act: lower to `SemanticSchema`.
        let eligible = sb.build_semantic().unwrap();
        // Assert: cached capabilities match standalone eligibility computations and are both `true`.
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
        // Arrange: build a UTF-8 delimited `xs:string` inside a comma-separated sequence.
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
        // Act: lower to `SemanticSchema`.
        let delimited = sb2.build_semantic().unwrap();
        // Assert: cached capabilities are both `false` and match standalone eligibility calls.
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
