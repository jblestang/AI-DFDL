//! Element and occurrence parsing logic for the DFDL parser engine.
//!
//! This module orchestrates parsing of `<xs:element>` declarations—both scalars and arrays—across
//! separated and unseparated sequences, `dfdl:inputValueCalc` computed elements, and
//! representation-less elements.
//!
//! # Architecture
//!
//! - **Top-level driver (`parse_element`, `parse_element_with_separators`)**: Saves and restores
//!   per-element cursor context (`current_term_id`, `current_occurs_index`, `in_array_context`)
//!   and dispatches to fast paths or the general separated-occurrence loop.
//! - **Occurrence bounds & loops (`resolve_element_max_occurs`, `parse_separators_none_element`,
//!   `try_parse_separated_attempt`)**: Resolves `dfdl:occursCountKind` (`fixed`, `implicit`,
//!   `parsed`, `expression`, `stopValue`), manages `PouKind::Occurrence` Points of Uncertainty,
//!   and enforces `maxOccursBounds` tunable limits.
//! - **Separator & suppression handling (`match_sequence_separator`, `handle_*_err`)**: Applies
//!   Mandatory Text Alignment (MTA), longer-delimiter disambiguation, and recovery across
//!   `never`, `anyEmpty`, `trailingEmpty`, and `trailingEmptyStrict` policies.
//! - **Submodules**: Single-occurrence representation parsing lives in `occurrence`, unordered
//!   sequence helpers in `unordered`, value/XML validation in `checks`, and shared type coercion
//!   in `dfdl_kernel::shared::coercion`.
//!
//! ## Control-Flow Overview
//!
//! ```text
//! parse_element / parse_element_with_separators
//!   └─ parse_element_with_separators_inner
//!        ├─ [unparseOnly] ──────────────────────────────► Err(SchemaDefinition)
//!        ├─ [scalar, no sep, no IVC, has repr] ─────────► parse_mandatory_scalar_fast_path
//!        ├─ [IVC or no representation] ─────────────────► parse_separators_none_element
//!        ├─ [optional simple at EOF fast path] ─────────► Ok((0, 0))
//!        └─ [general occurrence loop]
//!             ├─ should_skip_slot_at_eof ──► break
//!             ├─ try_parse_separated_attempt (PoU + sep + body + postfix sep)
//!             │    ├─ Ok(()) ──► handle_separated_attempt_ok
//!             │    └─ Err(e) ──► handle_separated_attempt_err
//!             │                    ├─ handle_prefix_empty_sep_err
//!             │                    ├─ handle_never_empty_array_err
//!             │                    ├─ handle_infix_or_consumed_sep_empty_err
//!             │                    └─ finalize_separated_attempt_err
//!             └─ finalize_separated_element (stopValue / minOccurs / validation / Never slots)
//! ```
//!
//! ## Fast Paths
//!
//! - `parse_mandatory_scalar_fast_path`: Elides `PouStack` pushes and loop state for `1..1`
//!   represented elements without sequence separators or `dfdl:inputValueCalc`.
//! - `try_optional_simple_eof_fast_path`: Returns `(0, 0)` immediately when an optional simple
//!   element without EOF statements, `%ES;` nil values, or `Never`-policy separators begins at EOF.
//! - Simple-path `dfdl:occursCount` lookup: Reads non-negative integer counts directly via
//!   `InfosetBuilderView` without allocating a full XPath evaluation context.
//!
//! ## Separator Suppression & Rollback Semantics
//!
//! ```text
//! Policy                | Trailing empty slot | Interior empty slot         | Required slots
//! ----------------------+---------------------+-----------------------------+---------------
//! AnyEmpty              | suppressed          | suppressed (incl. leading)  | minOccurs only
//! TrailingEmpty         | suppressed          | preserved (Implicit bounds) | minOccurs only
//! TrailingEmptyStrict   | Parse Error         | preserved (Implicit bounds) | minOccurs only
//! Never                 | Parse Error / kept  | preserved (slot counted)    | all maxOccurs
//! ```
//!
//! - `RollbackMode::Full`: restores reader, infoset, variables, diagnostics
//!   (and resets bit order) on speculative PoU exit or discriminated PoU failure.
//! - `RollbackMode::KeepReaderPos`: discards speculative/stop-value infoset node while keeping
//!   the advanced cursor past the consumed separator or stop value.
//! - `RollbackMode::ToReaderPosResetBitOrder(pos)`: rolls back infoset/variables and rewinds
//!   specifically to `pos` (`pre_elem_cp` vs `cp.reader_cp`) while resetting bit order.
//! - `RollbackMode::PreserveVariables` / `FatalPreserveDiagnostics`: retains variables or
//!   diagnostics across fatal/required failures so error reporting sees full state.
//!
//! # Key Invariants
//!
//! - `current_occurs_index` is 1-based for `fn:occursIndex()` whenever `occ.is_array()` is `true`,
//!   and is always restored on return even when an error occurs.
//! - Speculative occurrences past `min_occurs` (except under `Expression`, `Fixed`, and
//!   `StopValue`) execute inside a `PouKind::Occurrence` frame so non-fatal failures roll back
//!   cleanly unless a discriminator or `initiatedContent` resolved the PoU.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Infoset element states
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Separator suppression policies
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and optional elements
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCountKind` and `dfdl:occursStopValue`
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`

extern crate alloc;

/// Element-level content, pattern, facet, and XML validity checks.
mod checks;
/// Shared DFDL type coercion and logical equality helpers used by expressions, IVC, and stop values.
pub(crate) use dfdl_kernel::shared::coercion;
/// Ordered `xs:sequence` parsing helpers when one or more elements declare `dfdl:floating="yes"`.
mod floating;
/// Single-occurrence element parsing (framing, length, nil, default, and simple/complex content).
mod occurrence;
mod separated;
/// Unordered `xs:sequence` (`dfdl:sequenceKind="unordered"`) parsing helpers.
#[cfg(test)]
pub(crate) use unordered::UnorderedElemCtx;
pub(crate) use unordered::UnorderedSeqSepOpts;
mod unordered;

/// Unit tests exercising element occurrence loops, separators, stop values, and IVC coercion.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

/// Re-exported coercion helpers used across parser submodules for length expressions and logical comparison.
pub(crate) use coercion::{
    coerce_length_expr_value, dfdl_values_logically_equal, validate_expression_result_coercion,
};
/// Test-only re-exports of DFDL simple type and value display-name helpers.
#[cfg(test)]
pub(crate) use coercion::{dfdl_simple_type_name, dfdl_value_type_name};
/// Test-only wrapper around `coercion::coerce_and_validate_ivc_value_with_positive` that derives
/// the `xs:positiveInteger` check (`minExclusive == "0"`) from resolved element facets.
///
/// # Arguments
///
/// * `raw_val` - Raw expression evaluation result produced by `dfdl:inputValueCalc`.
/// * `st` - Target `DfdlSimpleType` of the element being populated.
/// * `props` - Resolved schema properties carrying XSD facet constraints.
///
/// # Errors
///
/// Returns a DFDL error if `raw_val` cannot be coerced to `st` or violates facet constraints.
#[cfg(test)]
pub(crate) fn coerce_and_validate_ivc_value(
    raw_val: &DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    props: &dfdl_hir::ir::ResolvedProperties,
) -> DFDLResult<DfdlValue> {
    // Delegate with `positive_int` flag derived from XSD `minExclusive="0"` facet.
    coercion::coerce_and_validate_ivc_value_with_positive(
        raw_val,
        st,
        props.facets.min_exclusive.as_deref() == Some("0"),
    )
}
/// Test-only import of XML 1.0 character-validity helper for string values.
#[cfg(test)]
use checks::validate_string_as_xml;

use super::{ParserEngine, PouKind, PouToken, RollbackMode, ValidationMode};
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::{DfdlValue, ParseInfosetSink};
use dfdl_sir::semantic::{OccurrencePlan, SemanticSchema, SemanticTerm, SemanticTermKind};
use dfdl_sir::types::{
    AlignmentKind, EmptyElementParsePolicy, NodeId, OccursCountKind, ParseUnparsePolicy,
    SeparatorPosition, SeparatorSuppressionPolicy,
};

/// Separator and positional context passed when parsing an element member inside a sequence.
///
/// Constructed either with `sep_opt: None` for unseparated contexts (e.g., root elements,
/// choice branches, or `dfdl:separator=""`) or by sequence traversal to govern separator
/// matching, suppression policy, and alignment.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — `dfdl:separator` and `dfdl:separatorPosition`
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — `dfdl:separatorSuppressionPolicy`
#[derive(Clone, Copy)]
pub(crate) struct SeparatorParseContext<'a> {
    /// Enclosing sequence's resolved separator string (may contain DFDL character entities or
    /// whitespace-separated alternatives), or `None` when parsing without sequence separators.
    pub(crate) sep_opt: Option<&'a str>,
    /// Position of the separator relative to sequence members (`Prefix`, `Infix`, or `Postfix`).
    pub(crate) sep_pos: SeparatorPosition,
    /// Policy governing whether separators for empty/absent optional occurrences may be suppressed.
    pub(crate) sep_policy: SeparatorSuppressionPolicy,
    /// Alignment mode (`Automatic` vs `Manual`) inherited from the enclosing sequence for separator MTA.
    pub(crate) seq_alignment_kind: AlignmentKind,
    /// Bit order (`MSBF` / `LSBF`) active on the enclosing sequence when matching its separator.
    pub(crate) seq_bit_order: dfdl_core::io::traits::BitOrder,
    /// Running count of sequence occurrences/slots processed across prior members of the sequence;
    /// used to decide whether an infix separator precedes the first occurrence of this member.
    pub(crate) total_element_count: usize,
    /// Zero-based index of this member within the enclosing sequence's member list.
    pub(crate) member_idx: usize,
    /// `true` when this element is the final member of the enclosing sequence.
    pub(crate) is_last_member: bool,
    /// `true` when the immediately enclosing sequence/group declares `dfdl:initiatedContent="yes"`.
    pub(crate) parent_initiated_content: bool,
}

/// Parameters describing how an enclosing sequence's separator is aligned, decoded, and diagnosed.
///
/// Passed to `ParserEngine::match_sequence_separator` for prefix, infix, and postfix matches.
pub(super) struct SeparatorMatchSpec<'b> {
    /// Literal or entity-encoded separator pattern (may list whitespace-delimited alternatives).
    pub(super) sep: &'b str,
    /// Relative placement (`Prefix`, `Infix`, or `Postfix`) used in diagnostic error messages.
    pub(super) pos: SeparatorPosition,
    /// Enclosing sequence's alignment kind controlling automatic vs manual Mandatory Text Alignment.
    pub(super) alignment_kind: AlignmentKind,
    /// Bit order required while aligning and scanning the separator.
    pub(super) bit_order: dfdl_core::io::traits::BitOrder,
    /// Character encoding used for Mandatory Text Alignment checks prior to scanning `sep`.
    pub(super) encoding: &'b dfdl_core::encoding::EncodingKind,
}

/// Mutable state threaded through the separated-element occurrence parsing loop.
///
/// Tracks bounds, array indexing offsets, occurrence counters, slot consumption for
/// `separatorSuppressionPolicy="never"`, stop-value termination, and the most recent
/// non-fatal speculative error for `minOccurs` diagnostics.
pub(super) struct SeparatedLoopState<'b, 'a> {
    /// Semantic element term currently being parsed.
    term: &'a SemanticTerm,
    /// Enclosing sequence separator configuration and running sequence-level element count.
    sep_ctx: SeparatorParseContext<'b>,
    /// Pre-lowered occurrence plan capturing cardinality, `occursCountKind`, nillability, and
    /// empty-element parse policy flags.
    occ: OccurrencePlan,
    /// Effective minimum number of occurrences required by the parsing loop (note: under
    /// `OccursCountKind::Parsed` or `StopValue`, `min_occurs` is `0` for arrays and `1` for scalars).
    min_occurs: usize,
    /// Effective upper bound on loop iterations (`usize::MAX` for unbounded arrays).
    max_occurs: usize,
    /// Number of existing sibling elements with the same QName already appended in the parent
    /// infoset node prior to this member (used to compute 1-based `fn:occursIndex()`).
    initial_occurrences: usize,
    /// Number of successfully parsed (and retained) occurrences of this element so far.
    count: usize,
    /// Set to `true` once an occurrence matches `dfdl:occursStopValue` and stops the loop.
    found_stop_value: bool,
    /// Total separator/occurrence slots consumed by this element (including suppressed or empty
    /// slots kept for `maxOccurs` accounting and `separatorSuppressionPolicy="never"`).
    slots_processed: usize,
    /// Last non-fatal parse error recorded when exiting speculative parsing, surfaced if `count`
    /// fails to satisfy XSD `minOccurs` under non-parsed kinds.
    last_parse_err: Option<DFDLError>,
}

/// Outcome of a single separated-element occurrence parse attempt.
///
/// Captures whether the attempt succeeded, whether a PoU frame was created, whether the element
/// or separator consumed zero vs non-zero input, and the exact bit-stream checkpoint immediately
/// before parsing the element payload (after any prefix/infix separator).
pub(super) struct SeparatedAttemptOutcome {
    /// `Ok(())` if separator(s), pattern statements, and single-occurrence parse all succeeded.
    res: DFDLResult<()>,
    /// `Some(token)` when this attempt ran inside a speculative `PouKind::Occurrence`, or `None`
    /// for required occurrences (`count < min_occurs`), `Expression`/`Fixed`, or `StopValue`.
    pou_token: Option<PouToken>,
    /// `true` when the element body itself consumed zero bits, was treated as absent, or produced
    /// a zero-length empty string/hexBinary under `EmptyElementParsePolicy::TreatAsAbsent`.
    elem_consumed_zero: bool,
    /// `true` when a prefix or infix separator was consumed before attempting the element body.
    sep_consumed: bool,
    /// `true` when the parsed occurrence logically matched `dfdl:occursStopValue`.
    matched_stop_value: bool,
    /// Bit-stream checkpoint captured immediately before `evaluate_element_pattern_statements`
    /// and element parsing (i.e., positioned right after any leading prefix/infix separator).
    pre_elem_cp: dfdl_core::io::Checkpoint,
}

/// Loop policy context passed to [`ParserEngine::parse_separators_none_element`].
pub(super) struct SepNoneElemCtx {
    pub(super) occurs_count_kind: OccursCountKind,
    pub(super) has_ivc: bool,
    pub(super) max_occurs: usize,
    pub(super) is_array: bool,
}

impl<'a> ParserEngine<'a> {
    /// Matches an enclosing sequence's separator after applying Mandatory Text Alignment (MTA)
    /// and checking for longer in-scope enclosing delimiters.
    ///
    /// Restores `pre_mta_cp` when the matched separator token is zero-width (e.g. `%ES;`) so
    /// alignment padding is not spuriously consumed on an empty delimiter match.
    ///
    /// # Arguments
    ///
    /// * `spec` - Separator pattern, position, alignment mode, bit order, and delimiter encoding.
    /// * `builder` - Infoset builder used to resolve the enclosing sequence QName for diagnostics.
    /// * `elem_ctx` - Optional element term providing context in separator-failure diagnostics.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if manual alignment fails (without an empty-matching
    /// alternative), an enclosing terminator matches strictly longer than `spec.sep`, another
    /// in-scope delimiter is encountered instead of `spec.sep`, or `spec.sep` is absent.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and Mandatory Text Alignment
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters and longest-match disambiguation
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence separators
    pub(super) fn match_sequence_separator(
        &mut self,
        spec: SeparatorMatchSpec<'_>,
        builder: &dyn ParseInfosetSink,
        elem_ctx: Option<&SemanticTerm>,
    ) -> DFDLResult<()> {
        // An empty-only separator (e.g. `%ES;`) always matches zero bits without advancing or aligning.
        if Self::is_empty_only_delimiter(spec.sep) {
            return Ok(());
        }
        // Snapshot position before MTA so a zero-width match can roll back alignment skips.
        let pre_mta_cp = self.reader.checkpoint();
        // Apply Mandatory Text Alignment for the separator's encoding when alignment is automatic;
        // this aligns the bitstream to a character boundary before scanning delimiter bytes/bits.
        if spec.alignment_kind == AlignmentKind::Automatic {
            self.align_mandatory_text(spec.encoding)?;
        }
        // Switch bitstream bit order to match the enclosing sequence's bitOrder property.
        // This runs after automatic alignment because alignment itself may depend on prior bit order.
        self.ensure_bit_order(spec.bit_order)?;
        if spec.alignment_kind == AlignmentKind::Manual {
            // Under manual alignment, an alignment check failure is tolerated only when the
            // separator list contains an empty-matching token (such as `%ES;`), in which case
            // we roll back any pre-scan cursor changes and succeed with a zero-width match.
            if let Err(e) = self.check_mandatory_alignment(spec.encoding) {
                if spec
                    .sep
                    .split_whitespace()
                    .any(Self::delim_token_matches_empty)
                {
                    let _ = self.reader.rollback(pre_mta_cp);
                    return Ok(());
                }
                return Err(e);
            }
        }
        // Longest-match rule (DFDL §12.2): if an enclosing terminator matches strictly more characters
        // than the sequence separator, the input belongs to the enclosing group, not this separator.
        if let Some(sep_len) = self.peek_delimiter_match_length(spec.sep) {
            if let Some(enclosing_term) = self.find_longer_in_scope_terminator(sep_len) {
                let pos_str = match spec.pos {
                    SeparatorPosition::Prefix => "prefix",
                    SeparatorPosition::Infix => "infix",
                    SeparatorPosition::Postfix => "postfix",
                };
                // Resolve the enclosing sequence's QName from the current infoset path; fall back
                // to the element context QName or generic `"sequence"` if path lookup returns None.
                let curr_path = builder.try_current_path()?;
                let enc_qname = self
                    .core
                    .schema
                    .find_term_by_path(&curr_path)
                    .and_then(|pt| self.core.schema.format_term_qname(pt.id))
                    .or_else(|| elem_ctx.and_then(|t| self.core.schema.format_term_qname(t.id)))
                    .unwrap_or_else(|| alloc::string::String::from("sequence"));
                let msg = alloc::format!(
                    "Parse Error: {} separator: Found enclosing delimiter: '{}' during scan for local delimiter(s): '{}' (Separator '{}' from {}; Delimiter mismatch: in-scope terminator matches longer than separator)",
                    pos_str, enclosing_term, spec.sep, spec.sep, enc_qname
                );
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::SeparatorMismatch,
                    &msg,
                ));
            }
        }
        // Record post-MTA bit cursor to detect zero-width delimiter matches (e.g. `%ES;`) below.
        let post_mta_pos = self.reader.position().0;
        self.match_literal_delimiter(spec.sep).map_err(|e| {
            // Never downgrade fatal delimiter/encoding errors (`SchemaDefinition`,
            // `ImplementationLimit`) into backtrackable `Parse` errors (`AUD-F08`).
            if e.is_fatal() {
                return e;
            }
            // Preserve the raw delimiter error when no element context was supplied (e.g. sequence-level scan).
            let Some(term) = elem_ctx else {
                return e;
            };
            // Render `%SP;` as a literal space in diagnostic messages for readability.
            let disp_sep = if spec.sep == "%SP;" { " " } else { spec.sep };
            match spec.pos {
                SeparatorPosition::Prefix | SeparatorPosition::Infix => {
                    // Distinguish "another in-scope delimiter appeared instead" (no schema context suffix)
                    // from a missing expected separator (enriched with `.with_schema_context()`).
                    if self.peek_any_in_scope_delimiter() {
                        DFDLError::parse(dfdl_core::ParseKind::SeparatorMismatch,
                            &alloc::format!(
                                "Parse Error: Found delimiter instead of expected separator '{}' for element '{}'",
                                spec.sep, term.name.local_name
                            ),
                        )
                    } else {
                        DFDLError::parse(
                            dfdl_core::ParseKind::SeparatorMismatch,
                            &alloc::format!(
                                "Parse Error: Separator '{}' not found (elem prefix/infix sep for '{}' failed: {}; Schema context: sequence)",
                                disp_sep, term.name.local_name, e
                            ),
                        )
                        .with_schema_context()
                    }
                }
                // Postfix separators always attach sequence schema context when missing after element content.
                SeparatorPosition::Postfix => DFDLError::parse(
                    dfdl_core::ParseKind::SeparatorMismatch,
                    &alloc::format!(
                        "Parse Error: Separator '{}' not found (elem postfix sep for '{}' failed: {}; Schema context: sequence)",
                        disp_sep, term.name.local_name, e
                    ),
                )
                .with_schema_context(),
            }
        })?;
        // If matching the delimiter consumed zero bits (e.g. `%ES;` alternative), undo MTA skip.
        if self.reader.position().0 == post_mta_pos {
            let _ = self.reader.rollback(pre_mta_cp);
        }
        Ok(())
    }

    /// Parses an element term (scalar or array) in an unseparated context.
    ///
    /// Thin wrapper over `parse_element_with_separators` using `sep_opt: None` and the
    /// element's own framing alignment kind.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic `<xs:element>` term to parse.
    /// * `builder` - Infoset builder receiving the parsed element node(s).
    /// * `parent_initiated_content` - `true` when the enclosing group declares `dfdl:initiatedContent="yes"`.
    ///
    /// # Errors
    ///
    /// Propagates any schema definition, parse, or implementation-limit error from element parsing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Infoset elements
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and optional elements
    pub(crate) fn parse_element(
        &mut self,
        term: &'a SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let _ = self.parse_element_with_separators(
            term,
            builder,
            SeparatorParseContext {
                // No sequence separator in unseparated contexts (root, choice branch, or separator="").
                sep_opt: None,
                sep_pos: SeparatorPosition::Infix,
                sep_policy: SeparatorSuppressionPolicy::AnyEmpty,
                // Inherit alignment from the element itself; preserve the reader's active bit order.
                seq_alignment_kind: term.framing.alignment_kind,
                seq_bit_order: self.reader.bit_order(),
                total_element_count: 0,
                member_idx: 0,
                is_last_member: true,
                parent_initiated_content,
            },
        )?;
        Ok(())
    }

    /// Parses an element term within an enclosing sequence's separator and suppression context.
    ///
    /// Saves and restores `current_occurs_index`, `in_array_context`, and `current_term_id` around
    /// `parse_element_with_separators_inner` so nested child elements never clobber the parent's
    /// `fn:occursIndex()` or error-context term ID.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic `<xs:element>` term to parse.
    /// * `builder` - Infoset builder receiving parsed element occurrence(s).
    /// * `sep_ctx` - Enclosing sequence separator, alignment, position, and suppression context.
    ///
    /// # Returns
    ///
    /// Returns `(occurrences_parsed, slots_processed)` where `occurrences_parsed` is the count of
    /// materialized infoset elements and `slots_processed` includes any empty/suppressed slots
    /// tracked for separator sequencing.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` on schema definition violations (e.g., `unparseOnly`), missing required
    /// occurrences, separator mismatch, stop-value failure, or `maxOccursBounds` overflow.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence separator positioning
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Element occurrence counts
    pub(crate) fn parse_element_with_separators(
        &mut self,
        term: &'a SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        sep_ctx: SeparatorParseContext<'_>,
    ) -> DFDLResult<(usize, usize)> {
        // Save caller's occurrence-index, array-context, and term-ID state for nested restoration.
        let prev_occurs_index = self.core.current_occurs_index;
        let prev_in_array = self.core.in_array_context;
        let prev_term_id = self.core.current_term_id;
        self.core.current_term_id = Some(term.id);
        let res = self.parse_element_with_separators_inner(term, builder, sep_ctx);
        // Always restore saved cursor metadata regardless of parse success or failure.
        self.core.current_term_id = prev_term_id;
        self.core.current_occurs_index = prev_occurs_index;
        self.core.in_array_context = prev_in_array;
        res
    }

    /// Inner occurrence-dispatch and separated-loop driver for `parse_element_with_separators`.
    ///
    /// Selects among:
    /// 1. `parse_mandatory_scalar_fast_path` (unseparated, represented scalar without IVC),
    /// 2. `parse_separators_none_element` (IVC or representation-less elements),
    /// 3. `try_optional_simple_eof_fast_path` (optional simple elements already at EOF), and
    /// 4. the general PoU-backed occurrence loop with `try_parse_separated_attempt` and
    ///    `finalize_separated_element`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic `<xs:element>` term to parse.
    /// * `builder` - Infoset builder receiving materialized occurrences.
    /// * `sep_ctx` - Enclosing sequence separator, alignment, position, and suppression context.
    ///
    /// # Returns
    ///
    /// Returns `(occurrences_parsed, slots_processed)` matching `parse_element_with_separators`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when `dfdlx:parseUnparsePolicy="unparseOnly"`
    /// or when `occursCountKind` configuration is invalid, or `DFDLErrorKind::Parse` on input/limit failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Occurrence PoU lifecycle
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind` loop bounds
    fn parse_element_with_separators_inner(
        &mut self,
        term: &'a SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        sep_ctx: SeparatorParseContext<'_>,
    ) -> DFDLResult<(usize, usize)> {
        let occ = *self.require_occurrence_plan(term.id)?;

        // Reject elements compiled solely for unparsing before touching the bitstream.
        if term.framing.parse_unparse_policy == ParseUnparsePolicy::UnparseOnly {
            let msg = alloc::format!(
                "Schema Definition Error: Cannot parse element '{}' without parse support (dfdlx:parseUnparsePolicy is 'unparseOnly')",
                term.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }

        // Fast path: an unseparated (`sep_opt.is_none()`), represented scalar (`1..1`) without
        // `dfdl:inputValueCalc` can bypass `resolve_element_max_occurs`, loop state, and PoUs.
        let has_ivc = term.has_ivc();
        if occ.is_scalar()
            && sep_ctx.sep_opt.is_none()
            && !has_ivc
            && self.core.schema.term_has_representation(term.id)
        {
            return self.parse_mandatory_scalar_fast_path(
                term,
                builder,
                sep_ctx.parent_initiated_content,
            );
        }

        // Compute the upper bound on iterations (`1` for scalars, evaluated expression, or `usize::MAX`).
        let max_occurs =
            self.resolve_element_max_occurs(term, occ.occurs_count_kind, builder, occ.is_scalar())?;

        // Elements computed via `dfdl:inputValueCalc` or lacking physical representation do not
        // consume sequence separators and follow `parse_separators_none_element`.
        if has_ivc || !self.core.schema.term_has_representation(term.id) {
            return self.parse_separators_none_element(
                term,
                &SepNoneElemCtx {
                    occurs_count_kind: occ.occurs_count_kind,
                    has_ivc,
                    max_occurs,
                    is_array: occ.is_array(),
                },
                builder,
            );
        }

        // Per DFDL v1.0 §16.1.4: When dfdl:occursCountKind is 'parsed', the number of occurrences
        // is determined solely through speculative parsing. There is no reliance on xs:minOccurs
        // to control the parsing loop. minOccurs/maxOccurs are checked as schema validation errors
        // after parsing when validation is enabled.
        let min_occurs = match occ.occurs_count_kind {
            // `Parsed`/`StopValue`: arrays speculate from 0; strict scalars (`1..1`) require 1.
            OccursCountKind::Parsed | OccursCountKind::StopValue => usize::from(occ.is_scalar()),
            // `Expression`/`Fixed`: every expected occurrence up to `max_occurs` is required.
            OccursCountKind::Expression | OccursCountKind::Fixed => max_occurs,
            // `Implicit`: XSD `minOccurs` controls the required prefix before speculative slots.
            _ => occ.min_occurs,
        };
        // Seed 1-based `fn:occursIndex()` offset from existing same-QName siblings in the parent;
        // hidden-group elements query the hidden child list rather than the visible infoset.
        let initial_occurrences = if !occ.is_array() {
            0
        } else {
            let is_hidden = self.frame_flags.in_hidden_group || term.framing.is_hidden;
            builder.count_child_occurrences_qname(&term.name, is_hidden)
        };
        let mut state = SeparatedLoopState {
            term,
            sep_ctx,
            occ,
            min_occurs,
            max_occurs,
            initial_occurrences,
            count: 0,
            found_stop_value: false,
            slots_processed: 0,
            last_parse_err: None,
        };

        // Avoid PoU/checkpoint overhead for optional simple elements when already at EOF.
        if let Some(res) = self.try_optional_simple_eof_fast_path(&state) {
            return res;
        }
        // Second scalar fast path: handles scalars whose `occursCountKind` (e.g. `Expression` or
        // `Implicit` after resolution) yielded `max_occurs == 1` with no separator and no stopValue.
        if !state.occ.is_stop_value
            && state.occ.is_scalar()
            && state.max_occurs == 1
            && state.sep_ctx.sep_opt.is_none()
        {
            return self.parse_mandatory_scalar_fast_path(
                term,
                builder,
                state.sep_ctx.parent_initiated_content,
            );
        }

        // Main occurrence loop bounded by both parsed occurrences and separator slots processed.
        while state.count < state.max_occurs && state.slots_processed < state.max_occurs {
            // Skip remaining optional slots cleanly at EOF unless EOF statements, `%ES;` stop values,
            // or required `Never`-policy separators demand an explicit attempt.
            if self.should_skip_slot_at_eof(&mut state) {
                break;
            }
            // Enforce tunable `maxOccursBounds` and runtime `max_array_occurrences` ceilings
            // on `Fixed`/`Expression` arrays before attempting the next slot (`Parsed`/`Implicit`
            // check this in `handle_separated_attempt_ok` so empty suppressed slots do not
            // trigger premature limit errors). Both emit fatal `ImplementationLimit` so PoUs
            // cannot silently backtrack past resource exhaustion.
            if !state.occ.is_stop_value
                && matches!(
                    state.occ.occurs_count_kind,
                    OccursCountKind::Fixed | OccursCountKind::Expression
                )
            {
                if let Some(bound) = self.core.schema.max_occurs_bounds() {
                    if state.count >= bound {
                        let msg = alloc::format!(
                            "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                            bound,
                            term.name.local_name
                        );
                        return Err(DFDLError::limit(
                            dfdl_core::LimitKind::ArrayOccurrences,
                            &msg,
                        ));
                    }
                }
                if !self
                    .core
                    .limits
                    .check_array_occurrences(state.count.saturating_add(1))
                {
                    let msg = alloc::format!(
                        "Implementation Limit: max_array_occurrences limit of {} exceeded for element '{}'",
                        self.core.limits.max_array_occurrences,
                        term.name.local_name
                    );
                    return Err(DFDLError::limit(
                        dfdl_core::LimitKind::ArrayOccurrences,
                        &msg,
                    ));
                }
            }
            // Checkpoint bitstream, infoset, variables, and diagnostics before each occurrence attempt.
            let cp = self.checkpoint_state(builder);
            let mut attempt = self.try_parse_separated_attempt(&mut state, builder, &cp);
            // Move `attempt.res` out while keeping `attempt` inspectable by the outcome handlers.
            let res = core::mem::replace(&mut attempt.res, Ok(()));
            let should_continue = match res {
                Ok(()) => self.handle_separated_attempt_ok(&mut state, builder, &cp, &attempt)?,
                Err(e) => {
                    self.handle_separated_attempt_err(&mut state, builder, &cp, &attempt, e)?
                }
            };
            if !should_continue {
                break;
            }
        }

        // Verify post-loop invariants (stopValue presence, minOccurs, validation, Never-policy slots).
        self.finalize_separated_element(&state)
    }

    /// Resolves the upper occurrence bound (`max_occurs`) for an element based on its
    /// `dfdl:occursCountKind` and `dfdl:occursCount` expression or XSD `minOccurs`/`maxOccurs`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic `<xs:element>` term whose bounds are resolved.
    /// * `occurs_count_kind` - Effective `dfdl:occursCountKind` (`Fixed`, `Implicit`, `Parsed`,
    ///   `Expression`, or `StopValue`).
    /// * `builder` - Infoset builder used to evaluate `dfdl:occursCount` path/XPath expressions.
    /// * `is_scalar` - `true` when `minOccurs == 1` and `maxOccurs == Some(1)`.
    ///
    /// # Returns
    ///
    /// Returns the iteration ceiling (`usize::MAX` for unbounded `Implicit`, `Parsed`, or `StopValue`
    /// arrays, `1` for scalars under `Expression`, or the evaluated `dfdl:occursCount` value).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `occursCountKind="expression"` lacks a
    /// `dfdl:occursCount` on a non-scalar element or if `occursCountKind="fixed"` has
    /// `minOccurs != maxOccurs` or unbounded `maxOccurs`. Returns `DFDLErrorKind::Parse` or
    /// `ImplementationLimit` if an `occursCount` expression evaluates to a negative, non-integral,
    /// or out-of-range value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursCountKind` and `dfdl:occursCount`
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — DFDL expression evaluation
    fn resolve_element_max_occurs(
        &mut self,
        term: &'a SemanticTerm,
        occurs_count_kind: OccursCountKind,
        builder: &dyn ParseInfosetSink,
        is_scalar: bool,
    ) -> DFDLResult<usize> {
        let min_occurs = term.min_occurs();
        let max_occurs = term.max_occurs();
        match occurs_count_kind {
            // Scalar elements (`1..1`) under `expression` always occur once without evaluating `occursCount`.
            OccursCountKind::Expression if is_scalar => Ok(1),
            OccursCountKind::Expression => {
                // Evaluate the compiled `dfdl:occursCount` AST against the infoset, using a zero-alloc
                // slot-lookup fast path for simple unpredicated path expressions when allowed.
                let eval_ast_fn = |ast: &dfdl_core::expr::ast::ExprAst,
                                   needs_infoset_doc: bool,
                                   this: &mut Self|
                 -> DFDLResult<usize> {
                    // Build the full current element path only when precompiled SIR flags
                    // infoset access (`M02`); strip any QName prefix.
                    let current_path = if needs_infoset_doc {
                        let mut path = builder.try_current_path()?;
                        let clean_name = term
                            .name
                            .local_name
                            .split(':')
                            .next_back()
                            .unwrap_or(&term.name.local_name);
                        path.try_push(clean_name)?;
                        path
                    } else {
                        dfdl_core::types::InfosetPath::root()
                    };
                    // Fast path: directly read non-negative integer value from an unpredicated
                    // path expression without constructing a full `ExprContext` or boxing `DfdlValue`.
                    // Disabled when `is_general_expr_eval_forced()` is active (e.g. strict mode/tests).
                    if !this.is_general_expr_eval_forced() {
                        if let dfdl_core::expr::ast::ExprAst::Path(path) = ast {
                            if path
                                .steps()
                                .iter()
                                .all(|s| s.predicate_expr.is_none() && s.index_predicate.is_none())
                            {
                                let oc_ns = this.core.schema.term_origin_namespaces(
                                    term.id,
                                    dfdl_sir::semantic::ExprOrigin::OccursCount,
                                );
                                // Bind slot 0 to the path expression rooted at `current_path` with origin
                                // namespaces and unqualified-step resolution policy from the schema.
                                let binding = [dfdl_core::kernel::state::SlotBinding {
                                    path,
                                    current_path: &current_path,
                                    namespaces: oc_ns,
                                    policy: this.core.schema.unqualified_path_step_policy(),
                                }];
                                // Construct a lightweight read-only view carrying current array index
                                // and bit position in case the path uses `fn:occursIndex()` or position.
                                if let Some(tree_builder) = builder.as_tree_builder() {
                                    let view =
                                        dfdl_core::kernel::state::InfosetBuilderView::with_bindings(
                                            tree_builder,
                                            &binding,
                                            this.core.current_occurs_index,
                                            this.reader.position().0,
                                        );
                                    if let Ok(Some(count)) =
                                        dfdl_core::kernel::state::read_non_negative_usize(
                                            &view,
                                            dfdl_core::kernel::state::ValueSlotId(0),
                                        )
                                    {
                                        return Ok(count);
                                    }
                                } else if let Some(arena) = builder.as_arena() {
                                    let view =
                                        dfdl_core::kernel::state::InfosetArenaView::with_bindings(
                                            arena,
                                            &binding,
                                            this.core.current_occurs_index,
                                            this.reader.position().0,
                                        );
                                    if let Ok(Some(count)) =
                                        dfdl_core::kernel::state::read_non_negative_usize(
                                            &view,
                                            dfdl_core::kernel::state::ValueSlotId(0),
                                        )
                                    {
                                        return Ok(count);
                                    }
                                }
                            }
                        }
                    }
                    // General path: evaluate the full XPath/DFDL expression in element context
                    // using the namespace bindings in scope at `ExprOrigin::OccursCount`.
                    let oc_ns = this.core.schema.term_origin_namespaces(
                        term.id,
                        dfdl_sir::semantic::ExprOrigin::OccursCount,
                    );
                    let val = this.with_expr_context(
                        builder,
                        &current_path,
                        Some(term.id),
                        Some(oc_ns),
                        |ctx| dfdl_expression::eval_expr(ast, ctx),
                    )?;
                    // Enforce strict expression-result type rules when implicit coercion is disabled.
                    if !this.options.allow_expression_result_coercion {
                        coercion::validate_expression_result_coercion(
                            &val,
                            &dfdl_core::infoset::DfdlSimpleType::Integer,
                        )?;
                    }
                    // Helper constructing an `ImplementationLimit` error if the count exceeds `usize::MAX`.
                    let range_err = || {
                        DFDLError::limit_static(
                            dfdl_core::LimitKind::ExpressionWork,
                            "occursCount expression exceeds addressable usize range",
                        )
                    };
                    // Convert integral/decimal/string expression results to a non-negative `usize`.
                    // Negative signed values, non-integral decimals, and unparseable strings fail.
                    match val {
                        // Signed 32-bit/64-bit integers must be non-negative and fit in `usize`.
                        DfdlValue::Int(v) if v >= 0 => usize::try_from(v).map_err(|_| range_err()),
                        DfdlValue::Long(v) if v >= 0 => usize::try_from(v).map_err(|_| range_err()),
                        // Unsigned 64-bit/32-bit integers require range validation on 32-bit targets.
                        DfdlValue::UnsignedLong(v) => usize::try_from(v).map_err(|_| range_err()),
                        DfdlValue::UnsignedInt(v) => usize::try_from(v).map_err(|_| range_err()),
                        // 16-bit and 8-bit unsigned integers always widen losslessly into `usize`.
                        DfdlValue::UnsignedShort(v) => Ok(usize::from(v)),
                        DfdlValue::UnsignedByte(v) => Ok(usize::from(v)),
                        // Signed 16-bit/8-bit integers require non-negativity before conversion.
                        DfdlValue::Short(v) if v >= 0 => {
                            usize::try_from(v).map_err(|_| range_err())
                        }
                        DfdlValue::Byte(v) if v >= 0 => usize::try_from(v).map_err(|_| range_err()),
                        // `xs:integer`/`xs:decimal` values stored as decimal strings must have no
                        // fractional part and no negative sign.
                        DfdlValue::Decimal(ref s) => {
                            dfdl_core::util::parse_non_neg_integral_decimal(s).ok_or_else(|| {
                                DFDLError::parse_static(dfdl_core::ParseKind::ValueOutOfRange,
                                    "occursCount expression must evaluate to a non-negative integer",
                                )
                            })
                        }
                        // Coerced string results are trimmed and parsed as unsigned decimal integers.
                        DfdlValue::String(ref s) => s.trim().parse::<usize>().map_err(|_| {
                            DFDLError::parse_static(dfdl_core::ParseKind::ConversionFailed,
                                "occursCount expression string must be a non-negative integer",
                            )
                        }),
                        // Any other value type (boolean, float, dateTime, negative int) is invalid.
                        _ => Err(DFDLError::parse_static(dfdl_core::ParseKind::InvalidBooleanLexical,
                            "occursCount expression must evaluate to a non-negative integer",
                        )),
                    }
                };
                if !self.core.fused_telemetry.force_general_exec {
                    if let Some(v) = self
                        .require_occurrence_plan(term.id)
                        .ok()
                        .and_then(|occ| occ.occurs_count_constant)
                    {
                        return Ok(v);
                    }
                }
                if let Some((ast, needs_doc)) = self
                    .core
                    .schema
                    .term_expr_entry(term.id, dfdl_sir::semantic::ExprOrigin::OccursCount)
                    .and_then(|e| e.ast.as_ref().map(|a| (a, e.needs_infoset_doc)))
                {
                    return eval_ast_fn(ast, needs_doc, self);
                }
                if let Some(v) = self
                    .require_occurrence_plan(term.id)
                    .ok()
                    .and_then(|occ| occ.occurs_count_constant)
                {
                    // Use pre-folded constant `dfdl:occursCount` when no dynamic AST is present.
                    Ok(v)
                } else if max_occurs.is_none() || max_occurs > Some(1) || min_occurs == 0 {
                    // Non-scalar elements (`minOccurs == 0` or `maxOccurs > 1`) with
                    // `occursCountKind="expression"` require an explicit `dfdl:occursCount`.
                    Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:occursCount must be specified when occursCountKind is 'expression' on element '{}'",
                            term.name.local_name
                        ),
                    )
                    .with_element_context())
                } else {
                    // Fallback for implicit scalar (`minOccurs=1, maxOccurs=1`) without `occursCount`.
                    Ok(1)
                }
            }
            // Under `occursCountKind="parsed"` (or `stopValue`), the parser continues looking for
            // occurrences until speculative parsing fails or the stop value matches
            // ([DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)).
            // `maxOccurs` is only enforced as a validation check when validation is enabled.
            // Strictly scalar elements (`minOccurs=1` and `maxOccurs=1`) occur exactly once.
            OccursCountKind::Parsed | OccursCountKind::StopValue => {
                Ok(if is_scalar { 1 } else { usize::MAX })
            }
            // Under `implicit`, XSD `maxOccurs` bounds the loop (`usize::MAX` if `unbounded`).
            OccursCountKind::Implicit => Ok(max_occurs.unwrap_or(usize::MAX)),
            // Under `fixed`, `minOccurs` must equal a bounded `maxOccurs` (or scalar `1..1`,
            // where XSD defaults `minOccurs=1` and `maxOccurs` may be omitted/`Some(1)`).
            OccursCountKind::Fixed => {
                if (max_occurs.is_none() || max_occurs > Some(1) || min_occurs == 0)
                    && max_occurs != Some(min_occurs)
                {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                        &alloc::format!(
                            "Schema Definition Error: occursCountKind='fixed' requires minOccurs == maxOccurs and bounded maxOccurs on element '{}'",
                            term.name.local_name
                        ),
                    )
                    .with_element_context());
                }
                Ok(max_occurs.unwrap_or(1))
            }
        }
    }

    /// Parses an element whose occurrences consume no sequence separators—either because it defines
    /// `dfdl:inputValueCalc` (`has_ivc == true`) or because it has no physical representation.
    ///
    /// Runs `target_occurs` iterations (exact `max_occurs` for `Expression`, `0` when `maxOccurs=0`,
    /// otherwise `min_occurs.max(1)`), maintaining 1-based `current_occurs_index` for arrays and
    /// suppressing non-fatal speculative failures or empty optional complex elements past `min_occurs`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic `<xs:element>` term to evaluate/populate.
    /// * `occurs_count_kind` - Effective `dfdl:occursCountKind` governing PoU creation.
    /// * `has_ivc` - `true` when the element carries `dfdl:inputValueCalc`.
    /// * `builder` - Infoset builder receiving computed or empty element nodes.
    /// * `max_occurs` - Pre-resolved occurrence ceiling (used directly when `Expression`).
    /// * `is_array` - `true` when `term` is an array (`maxOccurs > 1` or `unbounded`, GFD.240 §5.3.1).
    ///
    /// # Returns
    ///
    /// Returns `(count, count)` since no separate empty separator slots exist.
    ///
    /// # Errors
    ///
    /// Returns any fatal error, or any non-fatal error when `!is_occurrence_pou` or when the PoU
    /// was already discriminated.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`
    fn parse_separators_none_element(
        &mut self,
        term: &'a SemanticTerm,
        ctx: &SepNoneElemCtx,
        builder: &mut dyn ParseInfosetSink,
    ) -> DFDLResult<(usize, usize)> {
        let SepNoneElemCtx {
            occurs_count_kind,
            has_ivc,
            max_occurs,
            is_array,
        } = *ctx;
        let min_occurs = term.min_occurs();
        let max_occurs_bound = term.max_occurs();
        // Determine exact iteration count:
        // - `Expression`: exact `dfdl:occursCount` result (`max_occurs`, possibly 0).
        // - `maxOccurs="0"`: skip loop completely (`0` iterations).
        // - All other kinds (`Implicit`, `Fixed`, `Parsed`, `StopValue`): attempt `min_occurs.max(1)`
        //   times so an optional `0..1` IVC/no-repr element still executes once inside a PoU.
        let target_occurs = match occurs_count_kind {
            OccursCountKind::Expression => max_occurs,
            _ if max_occurs_bound == Some(0) => 0,
            _ => min_occurs.max(1),
        };
        // Enforce tunable `maxOccursBounds` and runtime `max_array_occurrences` ceilings
        // before running the IVC / non-represented occurrence loop (`AUD-F04`).
        if is_array || target_occurs > 1 {
            if let Some(bound) = self.core.schema.max_occurs_bounds() {
                if target_occurs > bound {
                    let msg = alloc::format!(
                        "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                        bound,
                        term.name.local_name
                    );
                    return Err(DFDLError::limit(
                        dfdl_core::LimitKind::ArrayOccurrences,
                        &msg,
                    ));
                }
            }
            if !self.core.limits.check_array_occurrences(target_occurs) {
                let msg = alloc::format!(
                    "Implementation Limit: max_array_occurrences limit of {} exceeded for element '{}'",
                    self.core.limits.max_array_occurrences,
                    term.name.local_name
                );
                return Err(DFDLError::limit(
                    dfdl_core::LimitKind::ArrayOccurrences,
                    &msg,
                ));
            }
        }
        let mut count: usize = 0;
        // Count pre-existing sibling occurrences for 1-based `fn:occursIndex()` when parsing an array.
        // Scalar elements (`maxOccurs=1`) skip the infoset scan since they cannot index `occursIndex`.
        let initial_occurrences = if max_occurs_bound == Some(1) {
            0
        } else {
            let is_hidden = self.frame_flags.in_hidden_group || term.framing.is_hidden;
            builder.count_child_occurrences_qname(&term.name, is_hidden)
        };
        for _ in 0..target_occurs {
            // Publish 1-based array occurrence index for expressions evaluated inside this iteration.
            if is_array {
                self.core.current_occurs_index =
                    initial_occurrences.saturating_add(count).saturating_add(1);
                self.core.in_array_context = true;
            }
            // Speculative occurrences past `min_occurs` (except `Expression`/`Fixed`) open an Occurrence PoU
            // so failed assertions or absent optional complex bodies can roll back without aborting.
            let is_occurrence_pou = !matches!(
                occurs_count_kind,
                OccursCountKind::Expression | OccursCountKind::Fixed
            ) && count >= min_occurs;
            let cp = self.checkpoint_state(builder);
            let pou_token = if is_occurrence_pou {
                Some(self.begin_pou(PouKind::Occurrence {
                    initiated_content: false,
                }))
            } else {
                None
            };
            // Evaluate attached pattern statements (asserts/discriminators/setVariable), then
            // populate the single IVC or representation-less element occurrence (no delimiters/stop).
            let ivc_res = self
                .evaluate_element_pattern_statements(term, builder)
                .and_then(|()| {
                    // Unused out-params: IVC/no-repr elements have no stopValue and no separator slot.
                    let mut unused_stop = false;
                    let mut unused_taa = false;
                    self.parse_single_element_occurrence_with_stop(
                        term,
                        builder,
                        occurrence::OccurrenceFlags {
                            is_occurrence_pou,
                            // Not governed by parent initiatedContent.
                            parent_initiated_content: false,
                            // Not inside a separated sequence slot.
                            apply_framing: false,
                            // Not matching `dfdl:occursStopValue`.
                            check_stop_value: false,
                        },
                        &mut unused_stop,
                        &mut unused_taa,
                    )
                });
            // Close PoU frame and check whether an assert/discriminator resolved it.
            let discriminated = pou_token.is_some_and(|tok| self.end_pou(tok));
            match ivc_res {
                Ok(()) => {
                    // Roll back an optional, non-discriminated, non-IVC complex element that produced
                    // neither nil state nor child elements (an absent optional complex element).
                    // Note: IVC complex elements are impossible in DFDL, and nilled elements are kept.
                    let empty_opt_complex = is_occurrence_pou
                        && !discriminated
                        && !has_ivc
                        && term.complex_child_id().is_some()
                        && builder.sink_checkpoint() != cp.builder_cp
                        && builder.last_child_summary().is_some_and(|e| {
                            !e.is_nil && !e.has_nil_attribute && e.is_empty_children
                        });
                    if empty_opt_complex {
                        self.rollback_checkpoint(builder, &cp, RollbackMode::Full)?;
                        break;
                    }
                    count = count.saturating_add(1);
                }
                Err(e) => {
                    // Check fatal errors before full rollback so backtrack limits never mask SDE/invariant errors (`AUD-M05`).
                    if e.is_fatal() {
                        return Err(e);
                    }
                    // Restore checkpoint; break cleanly on undiscriminated non-fatal optional failure.
                    self.rollback_checkpoint(builder, &cp, RollbackMode::Full)?;
                    if is_occurrence_pou && !discriminated {
                        break;
                    }
                    return Err(e);
                }
            }
        }
        // Record validation diagnostics (non-fatal) when validation is enabled and the total
        // sibling occurrence count violates XSD `minOccurs` or `maxOccurs`.
        if self.core.validation_mode != crate::ValidationMode::Off {
            let total_occ = initial_occurrences.saturating_add(count);
            // Check lower bound across all cumulative occurrences with this QName.
            if total_occ < min_occurs {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                    term.name.local_name,
                    total_occ,
                    min_occurs
                );
                self.push_validation_error(DFDLError::validation(
                    dfdl_core::ValidationKind::MinOccurs,
                    &msg,
                ));
            }
            // Check upper bound when `maxOccurs` is finite.
            if let Some(max) = max_occurs_bound {
                if total_occ > max {
                    let msg =
                        alloc::format!(
                        "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                        term.name.local_name, total_occ, max
                    );
                    self.push_validation_error(DFDLError::validation(
                        dfdl_core::ValidationKind::MinOccurs,
                        &msg,
                    ));
                }
            }
        }
        Ok((count, count))
    }

    /// Returns `true` when the next occurrence slot requires a sequence separator under
    /// `dfdl:separatorSuppressionPolicy="never"` and `dfdl:occursCountKind="implicit"`.
    ///
    /// For `Prefix` and `Postfix` separators every slot requires a separator; for `Infix`,
    /// every slot after the very first non-empty position in the sequence requires one.
    ///
    /// # Arguments
    ///
    /// * `state` - Current separated-element loop state supplying `sep_ctx`, `occ`, `count`,
    ///   and `slots_processed`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — `separatorSuppressionPolicy="never"`
    pub(super) fn slot_requires_sep(&self, state: &SeparatedLoopState<'_, '_>) -> bool {
        // Applies strictly to `Never` + `Implicit` elements in sequences with a non-empty separator.
        state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
            && state.occ.occurs_count_kind == OccursCountKind::Implicit
            && state
                .sep_ctx
                .sep_opt
                .is_some_and(|s| !Self::is_empty_only_delimiter(s))
            && match state.sep_ctx.sep_pos {
                // Prefix and postfix always associate a separator with each occurrence slot.
                SeparatorPosition::Prefix | SeparatorPosition::Postfix => true,
                SeparatorPosition::Infix => {
                    // Infix requires a preceding separator once any prior occurrence, slot, or
                    // sequence sibling element has appeared before this slot.
                    state.count > 0
                        || state.slots_processed > 0
                        || state.sep_ctx.member_idx > 0
                        || state.sep_ctx.total_element_count > 0
                }
            }
    }

    /// Attempts a zero-allocation fast path when an optional simple represented element starts
    /// at EOF, immediately returning `Ok((0, 0))` without establishing a PoU or checkpoint.
    ///
    /// Returns `None` (falling back to the general loop) if the element uses `stopValue`, lies
    /// in an `initiatedContent="yes"` group, requires at least one occurrence (`min_occurs != 0`),
    /// allows an empty nil value (`%ES;`) at EOF, is complex/non-simple, declares EOF statements,
    /// or has a `Never`-policy separator.
    ///
    /// # Arguments
    ///
    /// * `state` - Initialized `SeparatedLoopState` prior to entering the occurrence loop.
    ///
    /// # Arguments
    ///
    /// * `state` - Initialized `SeparatedLoopState` prior to entering the occurrence loop.
    ///
    /// # Returns
    ///
    /// * `Some(Ok((0, 0)))` when safe to short-circuit at EOF (also recording a validation error
    ///   if `ValidationMode` is active and XSD `minOccurs > 0`, e.g. under `occursCountKind="parsed"`).
    /// * `None` when the general loop must run.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Occurrence PoU elision
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Empty `nilValue` (`%ES;`) at EOF
    fn try_optional_simple_eof_fast_path(
        &mut self,
        state: &SeparatedLoopState<'_, '_>,
    ) -> Option<DFDLResult<(usize, usize)>> {
        // Fast-path: Optional simple represented elements at EOF immediately return 0 occurrences
        // without establishing Points of Uncertainty, checkpointing, or counting children
        // (unless the element declares statements, NVI, or empty-matching nilValues at EOF).
        // Also bail out for `stopValue` (must check `%ES;` or fail), `initiatedContent="yes"`
        // (must check initiator / fail), or required `min_occurs > 0`.
        if state.occ.is_stop_value
            || state.sep_ctx.parent_initiated_content
            || state.min_occurs != 0
            || state.occ.nillable_allows_empty_at_eof
            || !self.reader.is_at_eof()
        {
            return None;
        }
        // Complex elements may contain IVC/empty children, `has_eof_statements` must execute even
        // at EOF, and `Never`-policy separated slots must still verify/report missing separators.
        if !state.occ.is_simple_repr
            || state.occ.has_eof_statements
            || (state.sep_ctx.sep_opt.is_some()
                && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never)
        {
            return None;
        }
        // Under `occursCountKind="parsed"`, `state.min_occurs` is 0 even when XSD `minOccurs > 0`,
        // so emit a validation error when validation is enabled.
        let elem_min_occurs = state.term.min_occurs();
        if self.core.validation_mode != crate::ValidationMode::Off && elem_min_occurs > 0 {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs 0 times, less than minOccurs {}",
                state.term.name.local_name,
                elem_min_occurs
            );
            self.push_validation_error(DFDLError::validation(
                dfdl_core::ValidationKind::MinOccurs,
                &msg,
            ));
        }
        Some(Ok((0, 0)))
    }

    /// Parses a mandatory scalar (`1..1`) element without separators using a lightweight
    /// checkpoint path that avoids PoU stack pushes and occurrence-loop overhead.
    ///
    /// On error, rolls back infoset/diagnostics using `RollbackMode::KeepReaderAndVariables` so
    /// the caller observes the failure position and any side-effected variables expected by
    /// error diagnostics, then propagates `Err(e)`.
    ///
    /// # Arguments
    ///
    /// * `term` - Scalar `<xs:element>` term with physical representation and no IVC.
    /// * `builder` - Infoset builder receiving the single element occurrence.
    /// * `parent_initiated_content` - `true` when the enclosing group declares `dfdl:initiatedContent="yes"`.
    ///
    /// # Returns
    ///
    /// Always returns `Ok((1, 1))` on success (one occurrence parsed, one slot processed).
    ///
    /// # Errors
    ///
    /// Propagates any pattern-statement or single-occurrence parse error after rolling back
    /// partial infoset nodes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Scalar element representation
    #[inline]
    fn parse_mandatory_scalar_fast_path(
        &mut self,
        term: &'a SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        parent_initiated_content: bool,
    ) -> DFDLResult<(usize, usize)> {
        // Fast-path: Mandatory scalar element without separators elides all occurrence PoU
        // checkpointing, stack allocations, and rollback bookkeeping.
        let cp = self.checkpoint_state(builder);
        let fast_res: DFDLResult<()> = (|| {
            // Evaluate attached assertions/discriminators/setVariable statements first.
            self.evaluate_element_pattern_statements(term, builder)?;
            // Unused out-params: scalar fast path never evaluates `occursStopValue` or `TreatAsAbsent`.
            let mut unused_stop = false;
            let mut unused_taa = false;
            self.parse_single_element_occurrence_with_stop(
                term,
                builder,
                occurrence::OccurrenceFlags {
                    // Not an occurrence PoU (`minOccurs=1, maxOccurs=1`).
                    is_occurrence_pou: false,
                    parent_initiated_content,
                    // Still inside a sequence member framing check if nested under an unseparated sequence.
                    apply_framing: true,
                    // Stop-value matching disabled for mandatory scalars.
                    check_stop_value: false,
                },
                &mut unused_stop,
                &mut unused_taa,
            )
        })();
        if let Err(e) = fast_res {
            // Undo partial infoset writes while keeping reader cursor/variables for diagnostics.
            let _ = self.rollback_checkpoint(builder, &cp, RollbackMode::KeepReaderAndVariables);
            return Err(e);
        }
        Ok((1, 1))
    }

    /// Determines whether the separated-occurrence loop can stop cleanly at EOF without running
    /// another speculative parse attempt.
    ///
    /// Accounts for `initiatedContent="yes"` with empty/dynamic initiators, elements that may still
    /// produce nil/EOF-statement results on the first (`count == 0`) attempt, complex elements with
    /// zero-representation required work, `dfdl:occursStopValue` matching `%ES;` at EOF, and
    /// `separatorSuppressionPolicy="never"` slots that still require a separator.
    ///
    /// When skipping under `Never` policy, increments `state.slots_processed` (up to `max_occurs`)
    /// so post-loop missing-occurrence checks stay accurate.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state; `slots_processed` is incremented when skipping a trailing
    ///   `Never`-policy slot at EOF.
    ///
    /// # Returns
    ///
    /// `true` if the loop should terminate before attempting another slot at EOF; `false` otherwise.
    pub(super) fn should_skip_slot_at_eof(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_>,
    ) -> bool {
        // Under `parent_initiated_content`, only a static non-whitespace initiator is guaranteed to
        // fail at EOF; empty or expression-based initiators still require an actual parse attempt.
        let ic_has_non_empty_const_init = !state.sep_ctx.parent_initiated_content
            || self
                .core
                .schema
                .delimiter_static(state.term.framing.initiator)
                .is_some_and(|sd| !sd.is_whitespace_only);
        // Decide if an attempt at EOF can be skipped without missing required zero-width semantics:
        // - Already parsed >= 1 occurrence (`count > 0`): further occurrences at EOF cannot succeed.
        // - First slot of a simple element with EOF statements or `%ES;` nilValue: must try once.
        // - Any other simple element or element requiring non-zero representation: safe to skip.
        // - Complex element without required zero-repr work (e.g. no child IVCs/statements): safe to skip.
        let skip_at_eof = if !ic_has_non_empty_const_init {
            false
        } else if state.count > 0 {
            true
        } else if state.occ.is_simple_repr
            && (state.occ.has_eof_statements || state.occ.nillable_allows_empty_at_eof)
        {
            false
        } else if state.occ.is_simple_repr
            || self.core.schema.term_requires_representation(state.term.id)
        {
            true
        } else {
            self.core.schema.term_has_representation(state.term.id)
                && !self
                    .core
                    .schema
                    .term_has_required_zero_repr_work(state.term.id)
        };
        // Stop-value elements whose `occursStopValue` includes `%ES;` must attempt one match at EOF
        // rather than skipping straight to the missing-stop-value error.
        let at_es_stop_eof = state.occ.is_stop_value
            && !state.found_stop_value
            && self.reader.is_at_eof()
            && stop_value_allows_es(
                state
                    .term
                    .extended_framing(self.core.schema)
                    .and_then(|fe| fe.occurs_stop_value_plan.as_deref()),
            );
        // Do not skip at EOF if `separatorSuppressionPolicy="never"` expects a separator here.
        let slot_requires_sep = self.slot_requires_sep(state);
        if skip_at_eof
            && !at_es_stop_eof
            && state.count >= state.min_occurs
            && self.reader.is_at_eof()
            && !slot_requires_sep
        {
            // Account for the trailing suppressed slot under `Never` policy within `max_occurs`.
            if state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
                && state.slots_processed < state.max_occurs
            {
                state.slots_processed = state.slots_processed.saturating_add(1);
            }
            return true;
        }
        false
    }
}

/// Collects valid choice-alternative element names around `target_id` inside the enclosing
/// `<xs:choice>` ancestor (within the enclosing complex element).
///
/// Walks upward through sequence/choice/group-ref parents (stopping at complex elements, which
/// have no group parent match, and bounded by `schema.term_count()` to guard against cycles)
/// to locate the outermost enclosing `<xs:choice>`, then recursively collects distinct element
/// local names whose `maxOccurs != Some(0)` and whose local name differs from `self_local`.
///
/// # Arguments
///
/// * `schema` - Compiled `SemanticSchema` graph.
/// * `target_id` - `NodeId` of the element that violated `maxOccurs="0"`.
/// * `self_local` - Local name of `target_id` to exclude from expected alternatives.
///
/// # Returns
///
/// Deduplicated `Vec<String>` of valid alternative element names in schema traversal order.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — `xs:choice` model groups
pub(super) fn collect_enclosing_choice_expected_elements(
    schema: &SemanticSchema,
    target_id: NodeId,
    self_local: &str,
) -> alloc::vec::Vec<alloc::string::String> {
    /// Finds the immediate model-group or group-reference parent containing `child`.
    pub(super) fn find_parent_group(
        schema: &SemanticSchema,
        child: NodeId,
    ) -> Option<&SemanticTerm> {
        schema.terms_iter().find(|t| match &t.kind {
            // Check sequence members, choice branches, or direct group-reference target.
            SemanticTermKind::Sequence(seq) => seq.members.iter().any(|m| m.member_id == child),
            SemanticTermKind::Choice(ch) => ch.branches.iter().any(|b| b.branch_id == child),
            SemanticTermKind::GroupRef(gr) => gr.immediate_target == child,
            // Stop climbing at element boundaries so we do not cross into outer complex types.
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                false
            }
        })
    }

    // Walk up through enclosing groups to find the outermost `<xs:choice>` within this complex type.
    // Overwriting `top_choice` on each `Choice` ancestor yields the outermost choice in scope.
    let mut top_choice: Option<NodeId> = None;
    let mut curr = target_id;
    let mut steps = 0usize;
    while let Some(parent) = find_parent_group(schema, curr) {
        if matches!(parent.kind, SemanticTermKind::Choice(_)) {
            top_choice = Some(parent.id);
        }
        curr = parent.id;
        steps = steps.saturating_add(1);
        // Defensive cycle guard bounded by total semantic term count.
        if steps > schema.term_count() {
            break;
        }
    }

    // Reuse precomputed instantiable element local names on `ChoicePlan` (`P2`).
    let mut out = alloc::vec::Vec::new();
    if let Some(choice_id) = top_choice {
        if let Some(SemanticTermKind::Choice(ch)) = schema.semantic_term(choice_id).map(|t| &t.kind)
        {
            for name in &ch.branch_elem_local_names {
                if name.as_ref() != self_local {
                    out.push(alloc::string::String::from(name.as_ref()));
                }
            }
        }
    }
    out
}

/// Returns `true` when `dfdl:occursStopValue` permits matching an empty value (`%ES;`).
///
/// Splits the whitespace-separated `occursStopValue` list and checks whether any token is
/// literally `%ES;` or decodes via DFDL character entities to the empty string.
///
/// # Arguments
///
/// * `raw_stop_opt` - Optional raw `dfdl:occursStopValue` attribute string.
///
/// # Returns
///
/// `true` if `raw_stop_opt` is `Some` and at least one token is `%ES;` or decodes to empty.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and `%ES;`
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursStopValue`
pub(crate) fn stop_value_allows_es(
    stop_plan_opt: Option<&dfdl_sir::semantic::StopValuePlan>,
) -> bool {
    // O(1) read of precomputed `StopValuePlan::allows_empty_string` (`M14`).
    stop_plan_opt.is_some_and(|stop_plan| stop_plan.allows_empty_string)
}

/// Checks whether a parsed infoset element matches any whitespace-separated token in
/// `dfdl:occursStopValue` by typed logical value.
///
/// For `ElementState::Empty`, matches only `%ES;` or tokens decoding to an empty string.
/// For `ElementState::Value(val)` with a known `simple_ty`, parses each stop-value token as that
/// simple type (honoring `xs:positiveInteger` via `minExclusive="0"`) and compares via
/// `dfdl_values_logically_equal` with `term.framing.ignore_case`; non-string typed tokens that fail
/// to parse do not match, while `xs:string` or untyped values fall back to formatted string
/// comparison.
///
/// # Arguments
///
/// * `raw_stop` - Raw whitespace-separated `dfdl:occursStopValue` string.
/// * `elem` - Parsed `InfosetElement` whose state/value is tested.
/// * `simple_ty` - Element's `DfdlSimpleType`, if known.
/// * `term` - Semantic element term supplying facets and `dfdl:ignoreCase`.
///
/// # Returns
///
/// `true` if `elem` matches at least one token in `raw_stop`; `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and character entities
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursStopValue` logical comparison
pub(crate) fn stop_value_matches(
    stop_plan: &dfdl_sir::semantic::StopValuePlan,
    elem: dfdl_core::infoset::InfosetNodeRef<'_>,
    simple_ty: Option<dfdl_core::infoset::DfdlSimpleType>,
    term: &SemanticTerm,
) -> bool {
    // Evaluate each precompiled stop-value alternative in schema declaration order (`SIR-02`).
    for alt in &stop_plan.alternatives {
        if elem.is_empty_state() {
            if alt.is_es || alt.decoded_text.is_empty() {
                return true;
            }
        } else if let Ok(Some(val_cow)) = elem.value_cow() {
            let val = val_cow.as_ref();
            if let Some(st) = simple_ty {
                if let Some(ref tok_val) = alt.typed_value {
                    if dfdl_values_logically_equal(val, tok_val, st, term.framing.ignore_case) {
                        return true;
                    }
                    continue;
                }
                if st != dfdl_core::infoset::DfdlSimpleType::String {
                    continue;
                }
            }
            let formatted = alloc::format!("{}", val);
            if term.framing.ignore_case {
                if formatted.eq_ignore_ascii_case(&alt.decoded_text) {
                    return true;
                }
            } else if formatted == alt.decoded_text.as_ref() {
                return true;
            }
        }
    }
    false
}
