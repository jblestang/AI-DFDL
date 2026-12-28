//! Single element occurrence parsing, nillable handling, framing, and simple/complex dispatch.
//!
//! This module coordinates the full parse lifecycle of one element occurrence (`SemanticTerm`)
//! once element-level pattern statements (`testKind="pattern"`) have already cleared in the
//! enclosing element/array driver. It owns cross-phase state tracking via `OccurrenceFrameState`,
//! runtime delimiter expression evaluation, delimited-terminator validation, framing and
//! `bitOrder` boundary management, `dfdl:newVariableInstance` scoping, initiator/terminator
//! matching under `dfdl:emptyValueDelimiterPolicy` (EVDP), and post-occurrence statement /
//! error-discriminator execution.
//!
//! # Submodule Architecture
//!
//! - `ivc`: Computes `dfdl:inputValueCalc` elements without consuming physical bitstream framing.
//! - `nil`: Evaluates `dfdl:nilKind` (`literalValue`, `literalCharacter`, `logicalValue`) and
//!   `dfdl:nilValueDelimiterPolicy` before falling back to normal value parsing.
//! - `simple`: Parses simple-typed payloads, `dfdl:repType` enumeration mapping, empty-element
//!   defaulting, and `dfdl:emptyElementParsePolicy="treatAsAbsent"`.
//! - `complex`: Pushes complex element `InfosetEvent::StartElement` containers, dispatches child
//!   model groups, enforces explicit/delimited bounds, and closes `EndElement`.
//! - `statements`: Runs `testKind="pattern"` pre-framing statements, `dfdl:occursStopValue`
//!   checks, `dfdl:setVariable`, expression `dfdl:discriminator`, and `dfdl:assert` statements.
//!
//! # Occurrence Parse Lifecycle
//!
//! ```text
//! parse_single_element_occurrence_with_stop
//!   ├─ save/set current_term_id, dynamic_overrides, delim_encoding, delim_ignore_case
//!   ├─ push dfdl:newVariableInstance (if present)
//!   ├─ apply_framing: optional byte-aligned bitOrder switch + apply_term_left_framing
//!   ├─ parse_single_element_occurrence_inner
//!   │    ├─ evaluate dynamic byteOrder/encoding (when not IVC)
//!   │    ├─ try_parse_ivc ──(true)──► return Ok(())
//!   │    ├─ validate initiatedContent="yes" preconditions
//!   │    ├─ try_parse_nil ──(true)──► propagate stop/absent flags & return Ok(())
//!   │    ├─ parse_occurrence_initiator (mandatory text alignment, initiator / EVDP bypass)
//!   │    ├─ dispatch SimpleElement -> parse_simple_occurrence
//!   │    │       or ComplexElement -> parse_complex_occurrence
//!   │    ├─ parse_occurrence_terminator (EVDP initiator check, own terminator, trailingSkip)
//!   │    └─ run_post_occurrence_statements (on Ok) or run_on_error_expr_discriminator (on Err)
//!   ├─ restore bitOrder (unless treat_as_absent_out)
//!   ├─ pop dfdl:newVariableInstance
//!   └─ restore delim_encoding, delim_ignore_case, dynamic_overrides, current_term_id
//! ```
//!
//! # Key Invariants
//!
//! - **State isolation across backtracking**: `current_term_id`, `dynamic_overrides`,
//!   `delim_encoding`, `delim_ignore_case`, and `dfdl:newVariableInstance` frames are always
//!   restored on both `Ok` and `Err` return paths so failed PoU probes leave no stale state.
//! - **Error discriminator path anchoring**: While `OccurrenceFrameState::complex_elem_open` is
//!   `true`, the complex element itself is already the active infoset node in `InfosetBuilder`,
//!   so `run_on_error_expr_discriminator` receives `None` for the element name override.
//! - **Absent occurrences**: When `treat_as_absent_out` becomes `true` (via
//!   `dfdl:emptyElementParsePolicy="treatAsAbsent"`), `trailingSkip`, post-occurrence statements,
//!   and `bitOrder` restoration on exit are bypassed to match an absent optional/array item.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation: Empty, Absent, Missing, Nil, Normal)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty and Discrimination)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Parsing Elements and Empty Representation)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statement Annotations)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:emptyValueDelimiterPolicy`)

mod complex;
mod ivc;
mod nil;
mod simple;
mod statements;

extern crate alloc;
use alloc::string::String;

use crate::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, ParseInfosetSink};
use dfdl_sir::semantic::{DelimiterKind, SemanticTerm, SemanticTermKind};
use dfdl_sir::types::{
    AlignmentKind, EmptyValueDelimiterPolicy, LengthKind, NilValueDelimiterPolicy, Representation,
};

/// Mutable cross-phase state for a single element occurrence parse attempt.
///
/// Tracks occurrence-scoped framing flags, EVDP bypass decisions, initiator match results,
/// infoset container open state, and stop/absent outcomes shared across `parse_occurrence_initiator`,
/// `try_parse_nil`, `parse_simple_occurrence`, `parse_complex_occurrence`,
/// `parse_occurrence_terminator`, and `run_post_occurrence_statements`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Overview of Parsing and Unparsing)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:emptyValueDelimiterPolicy`)
pub(super) struct OccurrenceFrameState {
    /// Whether emitted infoset events for this occurrence must be marked hidden
    /// (`self.in_hidden_group || term.framing.is_hidden`).
    pub(super) is_hidden: bool,
    /// `true` when `term` has a simple type (`term.simple_type().is_some()`); gates EVDP rules,
    /// which apply exclusively to simple elements per [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151).
    pub(super) is_simple_elem: bool,
    /// `true` when the caller is probing an occurrence-level Point of Uncertainty (optional or
    /// variable-count array occurrence); controls `treatAsAbsent` eligibility and final-terminator omission.
    pub(super) is_occurrence_pou: bool,
    /// `true` when the enclosing sequence or choice has `dfdl:initiatedContent="yes"`, requiring
    /// a non-empty-matching initiator and resolving the PoU upon matching it.
    pub(super) parent_initiated_content: bool,
    /// `true` when element-level left framing (`leadingSkip`, alignment) and `trailingSkip`
    /// should be applied around this occurrence.
    pub(super) apply_framing: bool,
    /// `true` when `dfdl:occursStopValue` evaluation is active for this occurrence (array loops).
    pub(super) check_stop_value: bool,
    /// Effective `dfdl:emptyValueDelimiterPolicy` (`None`, `Initiator`, `Terminator`, or `Both`)
    /// resolved on the element term.
    pub(super) evdp: EmptyValueDelimiterPolicy,
    /// Set by `parse_occurrence_initiator` when `evdp == None` permits omitting both initiator
    /// and terminator for an empty simple element; read by `parse_occurrence_terminator`.
    pub(super) skipped_all_delims_for_empty: bool,
    /// Set by `parse_occurrence_initiator` when a non-empty initiator physically consumed input
    /// (`post_init_pos > post_mta_pos`); used by `simple` and `parse_occurrence_terminator` to
    /// reject empty values when EVDP forbids a leading initiator.
    pub(super) matched_physical_initiator: bool,
    /// Set by `parse_occurrence_initiator` when `evdp == Terminator` allows omitting the initiator
    /// because the element's terminator (or valid empty boundary) follows; signals existence to `simple`.
    pub(super) skipped_init_for_evdp_term: bool,
    /// Set by `simple` when `dfdl:emptyElementParsePolicy="treatAsAbsent"` produces an absent
    /// occurrence; suppresses `trailingSkip` and post-occurrence statements and propagates to `treat_as_absent_out`.
    pub(super) treat_as_absent_skipped: bool,
    /// Set by `complex` while `InfosetEvent::StartElement` is open on `InfosetBuilder` and not yet
    /// closed by `EndElement`; governs XPath anchor handling during `on_error` discrimination.
    pub(super) complex_elem_open: bool,
    /// Set by `simple` when the occurrence resolved via empty representation (defaulting, nil-for-default,
    /// or `treatAsAbsent`); triggers EVDP consistency checks in `parse_occurrence_terminator`.
    pub(super) used_empty_rep: bool,
    /// Set by `run_post_occurrence_statements` or `try_parse_nil` when the parsed item matches
    /// `dfdl:occursStopValue`, signaling the array loop to terminate cleanly.
    pub(super) matched_stop_value: bool,
}

/// Flags controlling framing, PoU, and stop-value behavior for single element occurrences.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OccurrenceFlags {
    /// Whether this occurrence executes inside an occurrence-level Point of Uncertainty.
    pub(crate) is_occurrence_pou: bool,
    /// Whether the enclosing model group specifies `dfdl:initiatedContent="yes"`.
    pub(crate) parent_initiated_content: bool,
    /// Whether element-level framing (`leadingSkip`, alignment, `bitOrder`, `trailingSkip`) applies.
    pub(crate) apply_framing: bool,
    /// Whether to evaluate `dfdl:occursStopValue` matching for `occursCountKind="stopValue"`.
    pub(crate) check_stop_value: bool,
}

impl<'a> ParserEngine<'a> {
    /// Evaluates a DFDL delimiter property (`initiator`, `terminator`, or `separator`) from Schema IR
    /// and validates runtime character-entity syntax when computed by an expression.
    ///
    /// Checks `self.core.schema.term_expr_ast` for `ExprOrigin::DynamicProperty(prop_name)` first; when
    /// present, evaluates the compiled AST in the term's XML namespace scope and validates the
    /// resulting string with `validate_dfdl_property_entities_evaluated`. Otherwise falls back to
    /// `static_raw`. Empty strings (whether static or dynamically evaluated) are normalized to `None`.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` owning the delimiter property.
    /// * `prop_name` - DFDL property name (`"initiator"`, `"terminator"`, or `"separator"`).
    /// * `static_raw` - Pre-resolved static delimiter string when the property is not an expression.
    /// * `builder` - Active `InfosetBuilder` providing XPath context for dynamic expressions.
    /// * `elem_name` - Optional local name of `term` used to anchor relative expression paths
    ///   before `StartElement` is pushed.
    ///
    /// # Returns
    ///
    /// `Ok(Some(delim))` when a non-empty delimiter string is produced, or `Ok(None)` when the
    /// property is absent or evaluates to `""`.
    ///
    /// # Errors
    ///
    /// Propagates expression evaluation failures or `DFDLErrorKind::SchemaDefinition` when a
    /// dynamically evaluated delimiter contains invalid DFDL character-entity syntax.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Character Entities)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Specifying Delimiters)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
    pub(super) fn evaluate_delim_sir_at(
        &mut self,
        term: &SemanticTerm,
        prop_key: dfdl_sir::semantic::DynamicPropertyKey,
        static_raw: Option<&str>,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<Option<String>> {
        if !term.framing.dynamic_props.contains(prop_key) {
            return Ok(static_raw.filter(|s| !s.is_empty()).map(String::from));
        }
        // Dynamic delimiter expressions are keyed by `ExprOrigin::DynamicProperty(prop_key)` in SIR.
        let origin = dfdl_sir::semantic::ExprOrigin::DynamicProperty(prop_key);
        if let Some(entry) = self.core.schema.resolve_term_expr(term.id, origin)? {
            if let Some(ast) = entry.ast.as_ref() {
                // Bind the exact XML namespace prefix table captured at schema compile time for this origin.
                let ns = self.core.schema.term_origin_namespaces(term.id, origin);
                let evaluated = self.evaluate_ast_at(
                    ast,
                    entry.needs_infoset_doc,
                    builder,
                    elem_name,
                    Some(ns),
                )?;
                // Validate DFDL entity escapes (e.g., `%NL;`, `%WSP*;`, `%%`) on runtime-evaluated values.
                dfdl_core::properties::entities::validate_dfdl_property_entities_evaluated(
                    prop_key.as_dfdl_name(),
                    &evaluated,
                )?;
                // Treat an empty runtime evaluation result identically to an absent delimiter.
                return Ok((!evaluated.is_empty()).then_some(evaluated));
            }
        }
        // Static path: filter out empty strings so callers only see actionable delimiter patterns.
        Ok(static_raw.filter(|s| !s.is_empty()).map(String::from))
    }

    /// Rejects zero-length-capable terminator tokens (`%ES;`, `%WSP*;`) when `dfdl:lengthKind="delimited"`.
    ///
    /// Under `lengthKind="delimited"`, a terminator that can match the empty string (`%ES;` alone or
    /// `%WSP*;` with zero whitespace) would match immediately at every position without scanning
    /// content, which DFDL forbids as a Schema Definition Error.
    ///
    /// # Arguments
    ///
    /// * `length_kind` - Effective `dfdl:lengthKind` of the element or enclosing term.
    /// * `term_str` - Whitespace-separated list of DFDL terminator alternatives to validate.
    ///
    /// # Returns
    ///
    /// `Ok(())` when `length_kind != LengthKind::Delimited` or no alternative token can match empty.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` with a specific diagnostic distinguishing `%ES;`
    /// from other empty-matching tokens such as `%WSP*;`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Specifying Delimiters)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthKind="delimited"`)
    pub(super) fn validate_delimited_terminator(
        length_kind: LengthKind,
        term_str: &str,
    ) -> DFDLResult<()> {
        // Only delimited length scanning is ambiguous with empty-matching terminators; explicit/implicit
        // lengths bound content independently.
        if length_kind == LengthKind::Delimited
            && term_str
                .split_whitespace()
                .any(Self::delim_token_matches_empty)
        {
            // Report `%ES;` distinctly because `%ES;` cannot appear as a standalone alternative here.
            if term_str.split_whitespace().any(|tok| tok == "%ES;") {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                    "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                ));
            }
            // Any remaining empty-matching token (e.g., `%WSP*;`) is also invalid for delimited scanning.
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: dfdl:terminator cannot match empty string when dfdl:lengthKind=\"delimited\" (%WSP*; can match empty string)",
            ));
        }
        Ok(())
    }

    /// Parses a single element occurrence with variable scoping, delimiter setup, left framing,
    /// `bitOrder` management, and stop-value / absent-occurrence reporting.
    ///
    /// This is the main entry point invoked by single-element and array element loops after
    /// `evaluate_element_pattern_statements` has already run pre-framing pattern assertions and
    /// discriminators. It establishes occurrence-scoped engine state (`current_term_id`,
    /// `dynamic_overrides`, `delim_encoding`, `delim_ignore_case`, `dfdl:newVariableInstance`, and
    /// `bitOrder`), applies `leadingSkip` and alignment when `apply_framing` is `true`, delegates
    /// payload/nil/delimiter parsing to `parse_single_element_occurrence_inner`, and guarantees
    /// deterministic restoration of all scoped parser state regardless of success or error.
    ///
    /// # Arguments
    ///
    /// * `term` - Schema IR `SemanticTerm` describing the element being parsed.
    /// * `builder` - Mutable `InfosetBuilder` receiving emitted element events and value locations.
    /// * `is_occurrence_pou` - `true` when parsing an optional or array occurrence inside a PoU.
    /// * `parent_initiated_content` - `true` if the enclosing group specifies `dfdl:initiatedContent="yes"`.
    /// * `apply_framing` - `true` to switch `bitOrder` (if byte-aligned) and apply `leadingSkip` /
    ///   alignment / `trailingSkip`; `false` when framing is handled by the caller.
    /// * `check_stop_value` - `true` to compare parsed/nil occurrences against `dfdl:occursStopValue`.
    /// * `matched_stop_value` - Out-parameter set to `true` if `dfdl:occursStopValue` matched.
    /// * `treat_as_absent_out` - Out-parameter reset to `false` on entry and set to `true` when
    ///   `dfdl:emptyElementParsePolicy="treatAsAbsent"` causes the occurrence to be treated as absent.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the occurrence parses (or is cleanly treated as absent via `treat_as_absent_out`).
    ///
    /// # Errors
    ///
    /// Returns parse or schema-definition errors from `newVariableInstance` setup, left framing,
    /// delimiter evaluation, nil/content/terminator parsing, or post-occurrence statements. Fatal
    /// errors from `on_error` discriminators are propagated immediately.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:newVariableInstance`)
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation Lifecycle)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statement Annotations)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder`)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
    pub(crate) fn parse_single_element_occurrence_with_stop(
        &mut self,
        term: &'a SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        flags: OccurrenceFlags,
        matched_stop_value: &mut bool,
        treat_as_absent_out: &mut bool,
    ) -> DFDLResult<()> {
        let OccurrenceFlags { apply_framing, .. } = flags;
        // Track the active term ID for `dfdl:property()` and error diagnostics; restored on exit.
        let prev_term_id = self.core.current_term_id;
        self.core.current_term_id = Some(term.id);
        // Reset out-flag defensively so callers never observe a stale `true` on early failure.
        *treat_as_absent_out = false;
        // Skip delimiter encoding/case snapshot overhead for purely binary unframed elements unless
        // nillability, dynamic encoding, own delimiters, or active enclosing delimiters
        // require text delimiter matching.
        let needs_delim_setup = term.framing.representation == Representation::Text
            || term.is_nillable()
            || term.framing.has_dynamic_encoding
            || !term.framing.initiator.is_none()
            || !term.framing.terminator.is_none()
            || !self.delim_scope.in_scope_delimiters.is_empty()
            || !self.delim_scope.in_scope_terminators.is_empty();

        // Isolate dynamic `byteOrder`/`encoding` overrides to this occurrence frame.
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let (saved_delim_enc, saved_delim_case) = if needs_delim_setup {
            let term_enc = self.core.schema.encoding(term.framing.encoding_id);
            // Update `delim_encoding` whenever the term's static encoding differs or dynamic
            // encoding resolution may mutate it later in the inner phase.
            let enc = if self.delim_scope.encoding != *term_enc || term.framing.has_dynamic_encoding
            {
                Some(core::mem::replace(
                    &mut self.delim_scope.encoding,
                    *term_enc,
                ))
            } else {
                None
            };
            // Sync delimiter case-sensitivity (`dfdl:ignoreCase`) only when it changes for this term.
            let case = if self.delim_scope.ignore_case != term.framing.ignore_case {
                Some(core::mem::replace(
                    &mut self.delim_scope.ignore_case,
                    term.framing.ignore_case,
                ))
            } else {
                None
            };
            (enc, case)
        } else {
            (None, None)
        };
        // DFDL §9.5.1: testKind="pattern" discriminators and asserts run prior to NVI & framing
        // inside evaluate_element_pattern_statements.
        let res = (|| -> DFDLResult<()> {
            // Scope dfdl:newVariableInstance per element occurrence before left framing / payload.
            let has_nvi = term.stmt_flags.has_new_variable_instances();
            if has_nvi {
                self.execute_new_variable_instances(term, builder, Some(&term.name.local_name))?;
            }
            // Inner closure guarantees `pop_new_variable_instances` runs even if framing or body fails.
            let body_res = (|| -> DFDLResult<()> {
                let saved_bit_order = self.reader.bit_order();
                if apply_framing {
                    let framing = self.require_framing_plan(term.id)?;
                    // DFDL §11.3 permits switching `bitOrder` prior to left framing only on a byte boundary;
                    // non-byte-aligned transitions are caught after alignment by `apply_term_left_framing`.
                    if framing.bit_order != saved_bit_order
                        && self.alignment_bit_position().is_multiple_of(8)
                    {
                        self.reader.set_bit_order(framing.bit_order);
                    }
                    // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
                    let left_framing_res = self.apply_term_left_framing(&framing);
                    if let Err(ref orig_err) = left_framing_res {
                        // Give expression discriminators a chance to resolve enclosing PoUs on framing error.
                        self.run_on_error_expr_discriminator(
                            term,
                            Some(&term.name.local_name),
                            orig_err,
                            builder,
                        )?;
                    }
                    left_framing_res?;
                }
                self.parse_single_element_occurrence_inner(
                    term,
                    builder,
                    flags,
                    matched_stop_value,
                    treat_as_absent_out,
                )?;
                // Restore caller `bitOrder` after parsing when on a byte boundary; skip if the element
                // was treated as absent (caller retains pre-occurrence reader state).
                if apply_framing
                    && !*treat_as_absent_out
                    && self.reader.bit_order() != saved_bit_order
                    && self.alignment_bit_position().is_multiple_of(8)
                {
                    self.reader.set_bit_order(saved_bit_order);
                }
                Ok(())
            })();
            // Always unwind NVI bindings pushed for this occurrence before propagating `body_res`.
            if has_nvi {
                self.pop_new_variable_instances(term);
            }
            body_res
        })();
        // Restore delimiter encoding, delimiter case flag, dynamic overrides, and active term ID.
        if let Some(enc) = saved_delim_enc {
            self.delim_scope.encoding = enc;
        }
        if let Some(case) = saved_delim_case {
            self.delim_scope.ignore_case = case;
        }
        self.dynamic_overrides = prev_overrides;
        self.core.current_term_id = prev_term_id;
        res
    }

    /// Enforces mandatory text alignment, pre-evaluates simple-element terminators, and matches
    /// the element's `dfdl:initiator` under `dfdl:emptyValueDelimiterPolicy` and `dfdl:initiatedContent`.
    ///
    /// Performs four ordered checks:
    /// 1. Mandatory text alignment (`enforce_mandatory_text_alignment`) for simple non-prefixed,
    ///    non-`repType` text representations (including `xs:string` regardless of representation).
    /// 2. Pre-evaluation and validation (`validate_delimited_terminator`) of a simple element's own
    ///    `dfdl:terminator` so it is available both to EVDP initiator-bypass checks and to `simple`.
    /// 3. Initiator matching: resolves static or dynamic `dfdl:initiator`, rejects empty-capable
    ///    initiators under `parent_initiated_content`, aligns before peeking, consumes the initiator
    ///    if present (rolling back alignment if a zero-width initiator consumed 0 bits), and marks
    ///    `state.matched_physical_initiator` plus `on_initiator_matched`.
    /// 4. EVDP empty-bypass recovery when the initiator is absent: sets
    ///    `state.skipped_all_delims_for_empty` (`evdp == None`) or `state.skipped_init_for_evdp_term`
    ///    (`evdp == Terminator`) when an empty simple element boundary is confirmed; otherwise fails
    ///    with a `Parse` error showing the next byte/EOF preview.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being parsed.
    /// * `builder` - `InfosetBuilder` used when evaluating dynamic initiator/terminator/length expressions.
    /// * `state` - Mutable `OccurrenceFrameState` updated with `matched_physical_initiator`,
    ///   `skipped_all_delims_for_empty`, or `skipped_init_for_evdp_term`.
    ///
    /// # Returns
    ///
    /// `Ok(Some(terminator))` for simple elements declaring a non-empty `dfdl:terminator`, or
    /// `Ok(None)` for complex elements or elements without a terminator.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition`: Invalid delimited terminator (`%ES;` / `%WSP*;`),
    ///   missing/empty/empty-capable initiator under `dfdl:initiatedContent="yes"`, or invalid
    ///   alignment/expression evaluation.
    /// - `DFDLErrorKind::Parse`: Mandatory alignment failure or missing required initiator.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:emptyValueDelimiterPolicy`)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="explicit"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="prefixed"`)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
    fn parse_occurrence_initiator(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<Option<String>> {
        // `xs:string` always has text representation semantics; other non-hexBinary simple types
        // require mandatory text alignment when `dfdl:representation="text"`.
        let has_rep_type = term.has_rep_type();
        let is_simple_eff_text = term.simple_type().is_some_and(|st| {
            st == DfdlSimpleType::String
                || (st != DfdlSimpleType::HexBinary
                    && term.framing.representation == Representation::Text)
        });
        // Capture checkpoint before element-level MTA so empty EVDP bypass rolls back alignment (`AUD-H12`).
        let pre_elem_mta_cp = self.reader.checkpoint();
        // Prefixed and `repType` elements defer alignment to their length-prefix / representation codec.
        if is_simple_eff_text && term.framing.length_kind != LengthKind::Prefixed && !has_rep_type {
            let enc = self.eff_encoding_sir(term);
            self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
        }

        // Pre-evaluate a simple element's terminator before checking the initiator so EVDP='terminator'
        // can look ahead for the element's own terminator when the initiator is omitted.
        let simple_term = if state.is_simple_elem && !term.framing.terminator.is_none() {
            let static_term = self.core.schema.static_delim_raw(term.framing.terminator);
            if let Some(evaluated) = self.evaluate_delim_sir_at(
                term,
                dfdl_sir::semantic::DynamicPropertyKey::Terminator,
                static_term,
                builder,
                Some(&term.name.local_name),
            )? {
                Self::validate_delimited_terminator(term.framing.length_kind, &evaluated)?;
                Some(evaluated)
            } else {
                None
            }
        } else {
            None
        };
        if !term.framing.initiator.is_none() {
            // Use precomputed static delimiter flags when available; otherwise evaluate dynamically
            // and classify `%ES;` / empty-matching tokens at runtime.
            let (init, init_is_empty, init_can_match_empty) =
                if let Some(sd) = self.core.schema.delimiter_static(term.framing.initiator) {
                    (
                        alloc::borrow::Cow::Borrowed(sd.raw.as_ref()),
                        sd.is_empty,
                        sd.can_match_empty,
                    )
                } else {
                    let s = self
                        .evaluate_delim_sir_at(
                            term,
                            dfdl_sir::semantic::DynamicPropertyKey::Initiator,
                            None,
                            builder,
                            Some(&term.name.local_name),
                        )?
                        .unwrap_or_default();
                    let is_empty = s.is_empty() || s.split_whitespace().all(|tok| tok == "%ES;");
                    let can_empty =
                        s.is_empty() || s.split_whitespace().any(Self::delim_token_matches_empty);
                    (alloc::borrow::Cow::Owned(s), is_empty, can_empty)
                };
            // Under `dfdl:initiatedContent="yes"`, an initiator that can match empty (e.g., `%ES;` or `%WSP*;`)
            // cannot unambiguously discriminate a branch or occurrence.
            if state.parent_initiated_content && init_can_match_empty {
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: Initiator for element '{}' evaluated to empty under dfdl:initiatedContent='yes'",
                    term.name.local_name
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::RuntimeSde, &msg));
            }
            if !init.is_empty() {
                // DFDL §12.1.4: Align to mandatory text boundary before peeking delimiter.
                let pre_mta_cp = self.reader.checkpoint();
                if !init_is_empty {
                    let enc = self.eff_encoding_sir(term);
                    self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
                }
                let post_mta_pos = self.reader.position().0;
                let init_matched = self.try_peek_literal_delimiter(&init)?;
                if init_matched {
                    self.match_literal_delimiter(&init)?;
                    let post_init_pos = self.reader.position().0;
                    // If a non-empty-only initiator (e.g. `%WSP*;`) matched zero bits, roll back
                    // mandatory text alignment so an unaligned non-consuming match does not shift position.
                    if !init_is_empty && post_init_pos == post_mta_pos {
                        let _ = self.reader.rollback(pre_mta_cp);
                    }
                    // Record physical consumption so EVDP='none'/'terminator' can reject empty payloads
                    // that were preceded by a non-empty initiator.
                    state.matched_physical_initiator =
                        !init_is_empty && post_init_pos > post_mta_pos;
                    self.on_initiator_matched(
                        state.is_occurrence_pou,
                        state.parent_initiated_content,
                    );
                } else {
                    // Initiator did not match: undo mandatory text alignment before probing EVDP empty paths.
                    let _ = self.reader.rollback(pre_mta_cp);
                    // Helper probing whether a simple `lengthKind="explicit"` element has static/dynamic length 0
                    // without advancing the reader across length expression evaluation.
                    let is_zero_fixed_len = |this: &mut Self| -> DFDLResult<bool> {
                        if !state.is_simple_elem || term.framing.length_kind != LengthKind::Explicit
                        {
                            return Ok(false);
                        }
                        let check_cp = this.reader.checkpoint();
                        let res = this.evaluate_length_property_for_term(
                            term,
                            Some(&term.name.local_name),
                            builder,
                        );
                        let _ = this.reader.rollback(check_cp);
                        Ok(res? == Some(0))
                    };
                    // Under EVDP='none', both initiator and terminator are omitted on empty simple content
                    // when the stream is already at EOF, at an enclosing delimiter, or has explicit length 0.
                    if state.is_simple_elem
                        && !state.parent_initiated_content
                        && state.evdp == EmptyValueDelimiterPolicy::None
                        && (self.reader.is_eof()
                            || self.peek_any_in_scope_delimiter()
                            || is_zero_fixed_len(self)?)
                    {
                        let _ = self.reader.rollback(pre_elem_mta_cp);
                        state.skipped_all_delims_for_empty = true;
                    // Under EVDP='terminator', only the initiator is omitted on empty simple content when
                    // the element's own terminator is next (or lawfully omitted at document EOF outside a PoU),
                    // or—when no own terminator exists—at EOF, an in-scope delimiter, or explicit length 0.
                    } else if state.is_simple_elem
                        && !state.parent_initiated_content
                        && state.evdp == EmptyValueDelimiterPolicy::Terminator
                        && match simple_term.as_deref() {
                            Some(t) => {
                                self.try_peek_literal_delimiter(t)?
                                    || (!state.is_occurrence_pou
                                        && self.can_omit_document_final_terminator_sir(term))
                            }
                            None => {
                                self.reader.is_eof()
                                    || self.peek_any_in_scope_delimiter()
                                    || is_zero_fixed_len(self)?
                            }
                        }
                    {
                        // Under emptyValueDelimiterPolicy='terminator', only the initiator is
                        // omitted on empty content when the element's own terminator follows.
                        let _ = self.reader.rollback(pre_elem_mta_cp);
                        state.skipped_init_for_evdp_term = true;
                    } else {
                        // Capture a 1-byte lookahead preview for diagnostics on missing initiator.
                        let found_preview =
                            match self.reader.peek_bytes(1).and_then(|b| b.first().copied()) {
                                Some(byte) if byte.is_ascii() => alloc::format!("{}", byte as char),
                                Some(byte) => alloc::format!("0x{:02X}", byte),
                                None => String::from("EOF"),
                            };
                        return Err(DFDLError::parse(dfdl_core::ParseKind::DelimiterMismatch,
                                &alloc::format!(
                                    "Parse Error: Init('{}') - {}: Delimiter not found! Was looking for ({}) but found \"{}\" instead (Initiator '{}' not found for element '{}')",
                                    init,
                                    term.name.local_name,
                                    init,
                                    found_preview,
                                    init,
                                    term.name.local_name
                                ),
                            ));
                    }
                }
            }
        } else if state.parent_initiated_content {
            // Distinguish an omitted `dfdl:initiator` attribute (static SDE) from an attribute
            // explicitly defined as empty string `""` (Runtime SDE).
            let msg = if term.framing.initiator_defined {
                alloc::format!(
                    "Runtime Schema Definition Error: Empty initiator for element '{}' under dfdl:initiatedContent='yes'",
                    term.name.local_name
                )
            } else {
                alloc::format!(
                    "Schema Definition Error: Element '{}' under dfdl:initiatedContent='yes' must define dfdl:initiator",
                    term.name.local_name
                )
            };
            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
        }

        Ok(simple_term)
    }

    /// Enforces `dfdl:emptyValueDelimiterPolicy` initiator rules, consumes the element's own
    /// `dfdl:terminator` when required, and applies `dfdl:trailingSkip`.
    ///
    /// When `inner_res` is `Ok(())`:
    /// 1. Rejects an empty simple element (`state.used_empty_rep`) if a physical initiator was matched
    ///    under `evdp == None | Terminator`, since those policies forbid an initiator on empty content.
    /// 2. When `term` defines a `dfdl:terminator` and it is not skipped (by document-final terminator
    ///    omission, `state.skipped_all_delims_for_empty`, or `state.used_empty_rep` under
    ///    `evdp == None | Initiator`), aligns/checks mandatory text alignment according to
    ///    `alignment_kind`, enforces `bitOrder`, and matches the terminator via `match_own_terminator`
    ///    (rolling back alignment if a zero-width match consumed 0 bits).
    /// 3. Applies `apply_term_trailing_skip` when `state.apply_framing` is `true` and the occurrence
    ///    was not treated as absent (`!state.treat_as_absent_skipped`).
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being terminated.
    /// * `builder` - `InfosetBuilder` used if `dfdl:terminator` is a dynamic expression.
    /// * `state` - Shared `OccurrenceFrameState` supplying EVDP, initiator, empty, and framing flags.
    /// * `inner_res` - Result from parsing the simple or complex element body.
    ///
    /// # Returns
    ///
    /// Returns `inner_res` unchanged if body parsing failed, or `Ok(())` once EVDP validation,
    /// terminator matching, and `trailingSkip` succeed.
    ///
    /// # Errors
    ///
    /// - Propagates `inner_res` errors without masking them behind missing-terminator errors.
    /// - Returns `DFDLErrorKind::Parse` when EVDP forbids the matched initiator, mandatory text
    ///   alignment fails, or `match_own_terminator` cannot find the terminator.
    /// - Returns `DFDLErrorKind::SchemaDefinition` on invalid dynamic terminator expressions or
    ///   unaligned `bitOrder` transitions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder`)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:emptyValueDelimiterPolicy`)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthKind="delimited"` / Document-Final Terminators)
    fn parse_occurrence_terminator(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        state: &OccurrenceFrameState,
        inner_res: DFDLResult<()>,
    ) -> DFDLResult<()> {
        // Only validate EVDP and match terminators when the body succeeded; otherwise preserve `inner_res`.
        if inner_res.is_ok() {
            // Under EVDP='none' or 'terminator', an empty simple element must not have been preceded
            // by a physical initiator.
            if state.is_simple_elem
                && state.used_empty_rep
                && state.matched_physical_initiator
                && matches!(
                    state.evdp,
                    EmptyValueDelimiterPolicy::None | EmptyValueDelimiterPolicy::Terminator
                )
            {
                return Err(DFDLError::parse_static(dfdl_core::ParseKind::DelimiterMismatch,
                    "Parse Error: Initiator found on empty simple element where forbidden by emptyValueDelimiterPolicy",
                ));
            }
            if !term.framing.terminator.is_none() {
                // DFDL §12.3.1: emptyValueDelimiterPolicy applies strictly to simple elements.
                let skip_term = self.can_omit_document_final_terminator_sir(term)
                    || (state.is_simple_elem
                        && (state.skipped_all_delims_for_empty
                            || (state.used_empty_rep
                                && matches!(
                                    state.evdp,
                                    EmptyValueDelimiterPolicy::None
                                        | EmptyValueDelimiterPolicy::Initiator
                                ))));
                let static_term = self.core.schema.static_delim_raw(term.framing.terminator);
                if !skip_term {
                    if let Some(term_str) = self.evaluate_delim_sir_at(
                        term,
                        dfdl_sir::semantic::DynamicPropertyKey::Terminator,
                        static_term,
                        builder,
                        Some(&term.name.local_name),
                    )? {
                        let term_is_empty = Self::is_empty_only_delimiter(&term_str);
                        let pre_mta_cp = self.reader.checkpoint();
                        if !term_is_empty {
                            // Automatic alignment aligns before checking `bitOrder`; manual alignment
                            // switches/checks `bitOrder` first and verifies the reader is already aligned.
                            if term.framing.alignment_kind == AlignmentKind::Automatic {
                                let enc = self.eff_encoding_sir(term);
                                self.align_mandatory_text(&enc)?;
                            }
                            self.ensure_bit_order(term.framing.bit_order)?;
                            if term.framing.alignment_kind == AlignmentKind::Manual {
                                let enc = self.eff_encoding_sir(term);
                                self.check_mandatory_alignment(&enc)?;
                            }
                        }
                        let post_mta_pos = self.reader.position().0;
                        let term_raw = static_term.unwrap_or(&term_str);
                        self.match_own_terminator(&term_str).map_err(|e| {
                            crate::preserve_fatal_or_parse(e, |err| {
                                alloc::format!(
                                    "Terminator '{}' not found: {}",
                                    term_raw,
                                    err.message
                                )
                            })
                        })?;
                        // Undo mandatory text alignment when a non-empty-only terminator (e.g., `%WSP*;`)
                        // matched zero bits so position does not drift.
                        if !term_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                    }
                }
            }
        }
        // Apply `trailingSkip` only for present, successfully parsed occurrences with framing enabled.
        if inner_res.is_ok() && state.apply_framing && !state.treat_as_absent_skipped {
            self.apply_term_trailing_skip(term)?;
        }
        inner_res
    }

    /// Executes the interior phases of a single element occurrence after NVI setup and left framing.
    ///
    /// Coordinates:
    /// 1. Dynamic `dfdl:byteOrder` and `dfdl:encoding` evaluation (skipped for `inputValueCalc`
    ///    elements), propagating any dynamic encoding override to `self.delim_encoding` and running
    ///    expression discriminators if dynamic property evaluation fails.
    /// 2. `dfdl:inputValueCalc` short-circuit via `try_parse_ivc`.
    /// 3. Pre-parse `dfdl:initiatedContent="yes"` structural checks (requiring a non-empty,
    ///    non-whitespace-only initiator and disallowing `nilValueDelimiterPolicy="none" | "terminator"`).
    /// 4. Nillable representation matching via `try_parse_nil`.
    /// 5. Framed content parsing (`parse_occurrence_initiator` -> `parse_simple_occurrence` or
    ///    `parse_complex_occurrence` -> `parse_occurrence_terminator`).
    /// 6. Post-occurrence statements (`occursStopValue`, `setVariable`, expression `discriminator`,
    ///    `assert`) on non-absent success, or `run_on_error_expr_discriminator` on failure (omitting
    ///    the element name override while `state.complex_elem_open` is `true`).
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being parsed.
    /// * `builder` - Mutable `InfosetBuilder` collecting element events and values.
    /// * `is_occurrence_pou` - `true` when inside an occurrence-level Point of Uncertainty.
    /// * `parent_initiated_content` - `true` when the enclosing group has `dfdl:initiatedContent="yes"`.
    /// * `apply_framing` - `true` when element framing (`trailingSkip`) applies to this occurrence.
    /// * `check_stop_value` - `true` when `dfdl:occursStopValue` checking is active.
    /// * `matched_stop_value` - Out-parameter set to `true` if `dfdl:occursStopValue` matched.
    /// * `treat_as_absent_out` - Out-parameter set to `true` when `treatAsAbsent` triggered.
    ///
    /// # Returns
    ///
    /// `Ok(())` when IVC, nil, or normal content + post-occurrence statements succeed.
    ///
    /// # Errors
    ///
    /// Propagates errors from dynamic `byteOrder`/`encoding` expressions, `try_parse_ivc`,
    /// `initiatedContent` validation, `try_parse_nil`, initiator/content/terminator parsing,
    /// post-occurrence statements, or fatal `on_error` discriminators.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`)
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation Rules)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement Annotation Order)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`dfdl:nilValueDelimiterPolicy`)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    fn parse_single_element_occurrence_inner(
        &mut self,
        term: &SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        flags: OccurrenceFlags,
        matched_stop_value: &mut bool,
        treat_as_absent_out: &mut bool,
    ) -> DFDLResult<()> {
        let OccurrenceFlags {
            is_occurrence_pou,
            parent_initiated_content,
            apply_framing,
            check_stop_value,
        } = flags;
        // Hidden status is inherited from enclosing hidden groups or set directly on the term.
        let is_hidden = self.frame_flags.in_hidden_group || term.framing.is_hidden;
        let is_ivc = term.has_ivc();

        if !is_ivc {
            // Binary non-string, non-hexBinary simple types inspect `dfdl:byteOrder` at runtime;
            // evaluate dynamic `byteOrder` / `encoding` expressions before any delimiter or nil peek.
            let reads_byte_order = term.framing.representation == Representation::Binary
                && term.simple_type().is_some_and(|st| {
                    !matches!(st, DfdlSimpleType::HexBinary | DfdlSimpleType::String)
                });
            if let Err(orig_err) = self.evaluate_dynamic_bo_enc_sir(
                term,
                builder,
                Some(&term.name.local_name),
                reads_byte_order,
            ) {
                // Allow an expression discriminator on this element to fire on non-fatal property errors.
                self.run_on_error_expr_discriminator(
                    term,
                    Some(&term.name.local_name),
                    &orig_err,
                    builder,
                )?;
                return Err(orig_err);
            }
            // Mirror any runtime-evaluated encoding into `delim_encoding` for subsequent delimiter matching.
            if let Some(ref dyn_enc) = self.dynamic_overrides.encoding {
                self.delim_scope.encoding = *dyn_enc;
            }
        }

        // IVC elements compute their value from expressions without reading bitstream framing or delimiters.
        if self.try_parse_ivc(term, builder, is_hidden)? {
            return Ok(());
        }

        // Initialize per-occurrence cross-phase state carried between initiator, body, and terminator.
        let mut state = OccurrenceFrameState {
            is_hidden,
            is_simple_elem: term.simple_type().is_some(),
            is_occurrence_pou,
            parent_initiated_content,
            apply_framing,
            check_stop_value,
            evdp: term.framing.empty_value_delimiter_policy,
            skipped_all_delims_for_empty: false,
            matched_physical_initiator: false,
            skipped_init_for_evdp_term: false,
            treat_as_absent_skipped: false,
            complex_elem_open: false,
            used_empty_rep: false,
            matched_stop_value: false,
        };

        if parent_initiated_content {
            // Every child under `dfdl:initiatedContent="yes"` must define a non-empty, non-whitespace
            // initiator so matching it can resolve the parent's Point of Uncertainty.
            match term.framing.initiator {
                DelimiterKind::None if !term.framing.initiator_defined => {
                    let msg = alloc::format!(
                        "Schema Definition Error: Element '{}' under dfdl:initiatedContent='yes' must define dfdl:initiator",
                        term.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
                DelimiterKind::None => {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Empty initiator for element '{}' under dfdl:initiatedContent='yes'",
                        term.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::RuntimeSde, &msg));
                }
                DelimiterKind::Static(sd_id)
                    if self
                        .core
                        .schema
                        .static_delim(sd_id)
                        .is_some_and(|sd| sd.is_whitespace_only) =>
                {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Empty initiator for element '{}' under dfdl:initiatedContent='yes'",
                        term.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                        &msg,
                    ));
                }
                _ => {}
            }
            // Nillable elements in initiated content must require the initiator on nil occurrences too.
            if term.is_nillable()
                && matches!(
                    term.nil_plan(self.core.schema)
                        .map(|n| n.nil_value_delimiter_policy),
                    Some(NilValueDelimiterPolicy::None | NilValueDelimiterPolicy::Terminator)
                )
            {
                let msg = alloc::format!(
                    "Schema Definition Error: nilValueDelimiterPolicy cannot be 'none' or 'terminator' on nillable element '{}' under dfdl:initiatedContent='yes'",
                    term.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }

        // Attempt nil representation first; if matched, `try_parse_nil` already emitted the nil element,
        // applied trailingSkip, and executed post-occurrence statements.
        if self.try_parse_nil(term, builder, &mut state)? {
            *matched_stop_value = state.matched_stop_value;
            *treat_as_absent_out = state.treat_as_absent_skipped;
            return Ok(());
        }

        // Parse initiator -> element content (simple or complex) -> terminator + trailingSkip.
        let res: DFDLResult<()> = (|| -> DFDLResult<()> {
            let simple_term = self.parse_occurrence_initiator(term, builder, &mut state)?;
            let inner_res = match &term.kind {
                SemanticTermKind::SimpleElement { simple_type, .. } => self
                    .parse_simple_occurrence(
                        term,
                        *simple_type,
                        builder,
                        simple_term.as_ref(),
                        &mut state,
                    ),
                SemanticTermKind::ComplexElement { child_id, .. } => {
                    self.parse_complex_occurrence(term, *child_id, builder, &mut state)
                }
                _ => Ok(()),
            };
            self.parse_occurrence_terminator(term, builder, &state, inner_res)
        })();

        // On success for a present occurrence, check `occursStopValue` and run setVariable / assert /
        // discriminator statements; on failure, invoke any expression `discriminator` for error recovery.
        if res.is_ok() && !state.treat_as_absent_skipped {
            self.run_post_occurrence_statements(term, builder, &mut state)?;
            *matched_stop_value = state.matched_stop_value;
        } else if let Err(ref orig_err) = res {
            // Once a complex element's `StartElement` is pushed (`state.complex_elem_open`), `builder`
            // already points at it, so pass `None` instead of repeating `term.name.local_name`.
            self.run_on_error_expr_discriminator(
                term,
                if state.complex_elem_open {
                    None
                } else {
                    Some(&term.name.local_name)
                },
                orig_err,
                builder,
            )?;
        }
        // Always propagate `treat_as_absent_skipped` so callers can drop absent occurrences cleanly.
        *treat_as_absent_out = state.treat_as_absent_skipped;
        res
    }
}
