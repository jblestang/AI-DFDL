//! Nillable element representation matching (`dfdl:nilKind`, `dfdl:nilValue`, `dfdl:nilValueDelimiterPolicy`).
//!
//! # Architecture Role
//!
//! This module is invoked by `parse_single_element_occurrence_inner` in the element
//! occurrence driver before normal initiator/payload parsing whenever `term.is_nillable()`
//! holds. A nillable element may appear in the input stream with a *nil representation*
//! rather than a normal or empty representation; when `try_parse_nil` matches that
//! representation, it emits a nil infoset element (`is_nil: true`) and skips normal
//! simple/complex payload parsing.
//!
//! # Nil Matching Modes
//!
//! Three DFDL `dfdl:nilKind` mechanisms are supported, routed according to `NilPlan`:
//!
//! - `NilKind::LogicalValue`: Decodes the physical value using the element's normal simple
//!   representation and compares the resulting `DfdlValue` logically against typed
//!   `dfdl:nilValue` targets (`try_match_nil_logical_value`).
//! - `NilKind::LiteralValue`: Matches physical text (`try_match_nil_text`) or binary bytes
//!   (`try_match_nil_binary`) against a whitespace-separated list of DFDL string literal
//!   alternatives, supporting `%ES;`, `%WSP;`, `%WSP+;`, `%WSP*;`, `%NL;`, and raw byte
//!   entities (`%#rXX;`).
//! - `NilKind::LiteralCharacter`: Matches a fixed-width representation composed entirely
//!   of repetitions of a single character or raw byte entity (before text pad trimming).
//!
//! For `LiteralValue` and `LiteralCharacter`, the effective nil representation is derived
//! via `effective_nil_representation_term` (e.g., `xs:string` forces `Text`, `xs:hexBinary`
//! forces `Binary`, and complex elements are restricted to `LiteralValue` with `%ES;`).
//!
//! # Key Invariants
//!
//! - **Speculative backtracking**: `try_parse_nil` checkpoints the `BitReader` prior to
//!   matching any initiator, alignment, content, or terminator. Non-fatal parse failures
//!   during nil probing roll back completely and return `Ok(false)` so the occurrence
//!   driver can fall through to normal value parsing. Fatal errors propagate immediately.
//! - **Delimiter policy scoping**: `dfdl:nilValueDelimiterPolicy` (`None`, `Initiator`,
//!   `Terminator`, `Both`) controls whether the element's `dfdl:initiator` and
//!   `dfdl:terminator` are expected when matching a nil representation.
//! - **Zero-length delimiter rollback**: Mandatory text alignment applied before a
//!   non-empty-only delimiter is rolled back if the delimiter matches zero bits (e.g., `%WSP*;`),
//!   preventing spurious bit-cursor advancement on non-consuming matches.
//! - **Bit-span location tracking**: Both `LogicalValue` and physical nil branches record
//!   the exact `(nil_content_start_bit, nil_content_end_bit)` span (excluding element
//!   initiator/terminator) on `InfosetBuilder::set_last_element_location`.
//! - **Post-nil lifecycle**: A successful nil match emits `StartElement { is_nil: true }`
//!   and `EndElement`, notifies `on_initiator_matched` if an initiator was consumed,
//!   applies `trailingSkip` (running `on_error` discriminators on skip failure), and
//!   executes post-occurrence statements (`occursStopValue`, `setVariable`, `discriminator`,
//!   `assert`).
//!
//! # Representation & Length Rules
//!
//! - **Effective nil representation**: `effective_nil_representation_term` overrides the
//!   element's `dfdl:representation` when `xs:string` forces `Text` or `xs:hexBinary` forces
//!   `Binary`, ensuring nil matching aligns with physical type encoding rules.
//! - **Complex element constraints**: Complex nillable elements only permit
//!   `nilKind="literalValue"` with `nilValue="%ES;"`; under `lengthKind="delimited"` or
//!   unbounded `lengthKind="implicit"`, `%ES;` additionally requires a delimiting boundary
//!   (an expected terminator, EOF, or an enclosing in-scope delimiter).
//! - **Sub-byte encodings**: Text encodings with `char_bits < 8` decode `cb`-bit units
//!   into UTF-8 strings (switching `BitReader` bit order when required) before decoded
//!   alternative matching.
//! - **Raw-byte entities**: Byte-oriented text encodings check `%#rXX;` alternatives before
//!   character decoding so raw non-character bytes can match nil values without triggering
//!   `encodingErrorPolicy="error"`.
//!
//! # `dfdl:nilValueDelimiterPolicy` Matrix
//!
//! ```text
//! Policy       | expect_initiator | expect_terminator | Behavior on Nil Match
//! -------------+------------------+-------------------+------------------------------------------
//! None         | false            | false             | Neither initiator nor terminator matched
//! Initiator    | true             | false             | Match initiator before nil payload only
//! Terminator   | false            | true              | Match terminator after nil payload only
//! Both         | true             | true              | Match both initiator and terminator
//! ```
//!
//! Note that `try_parse_nil` runs *before* normal occurrence initiator matching in
//! `parse_single_element_occurrence_inner`, so even when `dfdl:initiator` is defined on
//! the element, it is only consumed by nil probing when `expect_initiator` is `true`.
//! Likewise, `can_omit_document_final_terminator_sir` permits omitting a trailing nil
//! terminator at end-of-document when configured on the schema/element.
//!
//! # Nil Probing Flow
//!
//! ```text
//! try_parse_nil(term, builder, state)
//!   ├─ early exit if !term.is_nillable() / missing NilPlan / missing nilValue
//!   ├─ validate_nil_config (complex restrictions, literalCharacter syntax)
//!   ├─ save entry Checkpoint (nil_reader_cp)
//!   ├─ try_nil():
//!   │    ├─ [expect_initiator] evaluate & match initiator (MTA + zero-bit rollback)
//!   │    ├─ dispatch nilKind:
//!   │    │    ├─ LogicalValue ──► try_match_nil_logical_value (parse + dfdl_values_logically_equal)
//!   │    │    ├─ Text         ──► try_match_nil_text (sub_byte | delimited | bounded; raw-byte -> decoded)
//!   │    │    └─ Binary       ──► try_match_nil_binary (bounded bits | delimited boundary)
//!   │    └─ [matched && expect_terminator && !final_omitted] align + match_own_terminator
//!   ├─ on match: StartElement(is_nil=true), EndElement, set_last_element_location,
//!   │            on_initiator_matched, trailingSkip (+ on_error disc), post_occurrence_statements
//!   └─ on miss / non-fatal Err: rollback(nil_reader_cp) -> Ok(false)
//! ```
//!
//! # `dfdl:nilKind` Dispatch & Fallback Behavior
//!
//! ```text
//!                      ┌────────────────────────────┐
//!                      │  try_parse_nil(term)       │
//!                      └─────────────┬──────────────┘
//!                                    │
//!          ┌─────────────────────────┼─────────────────────────┐
//!          ▼                         ▼                         ▼
//!   LogicalValue               LiteralValue              LiteralCharacter
//!   (simple only)        (simple or complex %ES;)         (simple only)
//!          │                         │                         │
//!          ▼                 ┌───────┴───────┐                 │
//!   parse_simple_value       ▼               ▼                 │
//!   + logical equality      Text           Binary              │
//!                     (raw-byte/decoded)  (bit/delim)          │
//! ```
//!
//! When `try_parse_nil` returns `Ok(false)`, the caller (`parse_single_element_occurrence_inner`)
//! proceeds with normal element parsing from the exact `nil_reader_cp` bit position.
//! When `try_parse_nil` returns `Ok(true)`, normal payload parsing and normal occurrence
//! terminator matching are skipped completely because nil framing and post-occurrence
//! statements have already executed.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Nil Representation)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Delimiter Policies and Empty/Nil Framing)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Properties for Nillable Elements)
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:useNilForDefault`)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::OccurrenceFrameState;
use crate::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ParseInfosetSink};
use dfdl_core::util::try_push;
use dfdl_sir::semantic::{
    parse_single_delim_tokens, CompiledNilSpec, DelimToken, NilLiteralAlt, NilLogicalAlt, NilPlan,
    SemanticTerm, TextFormatPlan,
};
use dfdl_sir::types::{
    AlignmentKind, LengthKind, LengthUnits, NilKind, Representation, TextTrimKind, Utf16Width,
};

/// Parameters passed to `ParserEngine::try_match_nil_logical_value` for logical nil matching.
///
/// Bundles the precompiled `NilLogicalAlt` slice, the resolved nil representation, and whether
/// the active `dfdl:nilValueDelimiterPolicy` requires the element's own terminator to follow.
struct LogicalNilSpec<'b> {
    /// Pre-split, pre-coerced logical nil alternatives from `NilPlan::spec`.
    alternatives: &'b [NilLogicalAlt],
    /// Effective physical representation (`Text` or `Binary`) used for alignment checks.
    eff_nil_rep: Representation,
    /// `true` when `nilValueDelimiterPolicy` is `Terminator` or `Both`, indicating that
    /// the element's own terminator must remain active during simple-value parsing.
    expect_terminator: bool,
}

/// Parameters controlling sub-byte character reading in `ParserEngine::read_nil_text_sub_byte`.
///
/// Used for text encodings whose fixed character code width is strictly less than 8 bits
/// (such as 5-bit, 6-bit, or 7-bit packed encodings).
struct NilSubByteSpec {
    /// `true` when `nilValueDelimiterPolicy` is `Terminator` or `Both`, enabling peeking
    /// for the element's own terminator during delimited sub-byte scanning.
    expect_terminator: bool,
    /// Width of one encoded character in bits (strictly `< 8`).
    char_bits: usize,
}

/// Options controlling decoded text alternative matching in
/// `ParserEngine::match_nil_decoded_text_alternatives`.
struct NilDecodedMatchOpts {
    /// `true` when `nilValueDelimiterPolicy` is `Terminator` or `Both`; required when
    /// validating `%ES;` nil on delimited complex elements.
    expect_terminator: bool,
    /// `true` when the element uses delimited length (`lengthKind="delimited"` or
    /// `lengthKind="implicit"` without an implicit string length facet).
    is_delimited: bool,
    /// `true` if `read_nil_text_sub_byte` encountered an unmappable sub-byte code point
    /// while `dfdl:encodingErrorPolicy="error"` is active.
    sub_byte_malformed: bool,
}


mod binary;
mod text;

/// Shared nil-matching inputs passed to `try_match_nil_text` and `try_match_nil_binary`.
pub(super) struct NilMatchCtx<'a> {
    pub(super) term: &'a SemanticTerm,
    pub(super) nil_kind: NilKind,
    pub(super) alternatives: &'a [NilLiteralAlt],
    pub(super) expect_terminator: bool,
}

impl<'a> ParserEngine<'a> {
    /// Attempts to parse a nil representation for a nillable element `term`.
    ///
    /// Orchestrates the full nil-probing lifecycle:
    /// 1. Verifies `term.is_nillable()`, resolves its `NilPlan`, and validates schema
    ///    constraints via `validate_nil_config`.
    /// 2. Evaluates `dfdl:nilValueDelimiterPolicy` to determine whether `dfdl:initiator`
    ///    and/or `dfdl:terminator` participate in nil framing.
    /// 3. Speculatively matches the initiator (if expected), the nil payload (via
    ///    `try_match_nil_logical_value`, `try_match_nil_text`, or `try_match_nil_binary`),
    ///    and the terminator (if expected and not omitted at end-of-document), rolling back
    ///    completely on any non-fatal mismatch.
    /// 4. On match, emits `InfosetEvent::StartElement { is_nil: true }` and `EndElement`,
    ///    records the nil content bit span on `builder`, triggers `on_initiator_matched`
    ///    when an initiator was consumed, applies `trailingSkip` (invoking error
    ///    discriminators if skip fails), and runs post-occurrence statements.
    ///
    /// # Arguments
    ///
    /// - `term`: The compiled `SemanticTerm` for the current element occurrence.
    /// - `builder`: Active `InfosetBuilder` receiving nil element events, bit location,
    ///   and expression/statement context.
    /// - `state`: Mutable `OccurrenceFrameState` supplying `is_hidden`, `is_occurrence_pou`,
    ///   `parent_initiated_content`, `apply_framing`, and `check_stop_value`, and receiving
    ///   `matched_stop_value` if `occursStopValue` matches.
    ///
    /// # Returns
    ///
    /// - `Ok(true)` if `term` matched a valid nil representation, emitted its infoset
    ///   element, applied trailing framing, and completed post-occurrence statements.
    /// - `Ok(false)` if `term` is not nillable, has no `nilValue`, or did not match a nil
    ///   representation (with `self.reader` restored to its entry checkpoint).
    ///
    /// # Errors
    ///
    /// - Returns `DFDLErrorKind::SchemaDefinition` if nil configuration is invalid or a
    ///   dynamic initiator resolves to an empty-only delimiter under
    ///   `dfdl:initiatedContent="yes"`.
    /// - Propagates fatal parse/runtime errors encountered during probing, as well as
    ///   errors from infoset event emission, `apply_term_trailing_skip`, or
    ///   `run_post_occurrence_statements`.
    ///
    /// # Side Effects & State Guarantees
    ///
    /// - Updates `builder` with `StartElement { is_nil: true }`, `EndElement`, and
    ///   `set_last_element_location(nil_content_start_bit, len)` only on a confirmed match.
    /// - Calls `on_initiator_matched` when an initiator was consumed (`nil_matched_initiator`),
    ///   resolving Points of Uncertainty (`is_occurrence_pou`) and `initiatedContent` checks.
    /// - If `state.apply_framing` is `true` and `apply_term_trailing_skip` fails, invokes
    ///   `run_on_error_expr_discriminator` before propagating the error.
    /// - On `Ok(false)`, restores `self.reader` to `nil_reader_cp` with zero infoset mutation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Nil Representation)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Post-Occurrence Statement Evaluation)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`dfdl:nilKind`, `dfdl:nilValue`, `dfdl:nilValueDelimiterPolicy`)
    pub(in crate::element::occurrence) fn try_parse_nil(
        &mut self,
        term: &SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<bool> {
        // Non-nillable elements or terms without a compiled `NilPlan` or `nilValue`
        // bypass nil probing immediately with zero reader mutation.
        // Ensure `term` is nillable before resolving or validating its `NilPlan`.
        if !term.is_nillable() {
            return Ok(false);
        }
        // Without a compiled `NilPlan`, no nil representation exists for this term.
        let Some(nil_plan) = term.nil_plan(self.core.schema) else {
            return Ok(false);
        };
        // Validate static/runtime schema constraints (`complex` restrictions, `literalCharacter`).
        Self::validate_nil_config(term, nil_plan)?;
        // A nillable element without `dfdl:nilValue` cannot match a nil representation.
        if matches!(nil_plan.spec, CompiledNilSpec::Absent) {
            return Ok(false);
        }
        let parent_initiated_content = state.parent_initiated_content;
        let nil_kind = nil_plan.nil_kind;
        // Reuse precomputed initiator/terminator expectations from `NilPlan` (`SIR-03`).
        let expect_initiator = nil_plan.expect_initiator;
        let expect_terminator = nil_plan.expect_terminator;

        // Save entry checkpoint so any non-fatal mismatch during initiator, content, or
        // terminator matching rolls back cleanly before normal element parsing.
        let nil_reader_cp = self.reader.checkpoint();
        let mut nil_matched_initiator = false;
        let mut nil_content_start_bit = nil_reader_cp.bit_position.0;
        let mut nil_content_end_bit = nil_content_start_bit;

        let mut try_nil = || -> DFDLResult<bool> {
            // Phase 1: Match element initiator when `nilValueDelimiterPolicy` expects it.
            if expect_initiator && !term.framing.initiator.is_none() {
                let static_init = self.core.schema.static_delim_raw(term.framing.initiator);
                if let Some(init) = self.evaluate_delim_sir_at(
                    term,
                    dfdl_sir::semantic::DynamicPropertyKey::Initiator,
                    static_init,
                    builder,
                    Some(&term.name.local_name),
                )? {
                    let init_is_empty = Self::is_empty_only_delimiter(&init);
                    // Under `dfdl:initiatedContent="yes"`, an initiator resolving to an
                    // empty-only delimiter cannot discriminate an occurrence/branch.
                    if parent_initiated_content
                        && init.split_whitespace().any(Self::delim_token_matches_empty)
                    {
                        let msg = alloc::format!(
                            "Runtime Schema Definition Error: Dynamic initiator for element '{}' resolved to empty-only delimiter '{}' under dfdl:initiatedContent='yes'",
                            term.name.local_name,
                            init
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::RuntimeSde, &msg));
                    }
                    // Apply mandatory text alignment before matching non-empty initiators,
                    // rolling back alignment if the delimiter matched zero bits (e.g., `%WSP*;`).
                    let pre_mta_cp = self.reader.checkpoint();
                    if !init_is_empty {
                        let enc = self.eff_encoding_sir(term);
                        self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
                    }
                    let post_mta_pos = self.reader.position().0;
                    // Consume the initiator; non-fatal mismatch rolls back at `try_parse_nil` exit.
                    self.match_literal_delimiter(&init)?;
                    // Zero-length match (e.g., `%WSP*;` matching 0 chars): undo alignment shift.
                    if !init_is_empty && self.reader.position().0 == post_mta_pos {
                        let _ = self.reader.rollback(pre_mta_cp);
                    }
                    nil_matched_initiator = true;
                }
            }

            // Phase 2: Match nil content according to `nilKind` and effective representation.
            nil_content_start_bit = self.reader.position().0;
            let eff_nil_rep = crate::element::coercion::effective_nil_representation_term(
                term.simple_type(),
                term.framing.representation,
            );
            let mut nil_span = (nil_content_start_bit, nil_content_end_bit);
            let nil_matched = match &nil_plan.spec {
                CompiledNilSpec::Absent => false,
                CompiledNilSpec::DeferredError(err) => return Err(err.to_dfdl_error()),
                CompiledNilSpec::LogicalValue(alts) => {
                    // `LogicalValue` parses the typed simple value and updates `nil_span` directly.
                    let matched = self.try_match_nil_logical_value(
                        term,
                        builder,
                        LogicalNilSpec {
                            alternatives: alts,
                            eff_nil_rep,
                            expect_terminator,
                        },
                        &mut nil_span,
                    )?;
                    nil_content_start_bit = nil_span.0;
                    nil_content_end_bit = nil_span.1;
                    matched
                }
                CompiledNilSpec::LiteralCharacter(char_spec) => {
                    // Wrap the single pre-validated `LiteralCharacter` spec without heap allocation.
                    let single_alt = [NilLiteralAlt {
                        token: char_spec.token.clone(),
                        is_es: false,
                        has_raw_byte: char_spec.has_raw_byte,
                        has_nl: false,
                        has_wsp_class: false,
                        decoded_text: char_spec.ch.map(|c| {
                            let mut buf = [0u8; 4];
                            alloc::boxed::Box::from(c.encode_utf8(&mut buf))
                        }),
                    }];
                    if eff_nil_rep == Representation::Text {
                        self.try_match_nil_text(
                            &NilMatchCtx {
                                term,
                                nil_kind,
                                alternatives: &single_alt,
                                expect_terminator,
                            },
                            builder,
                            &mut nil_content_start_bit,
                        )?
                    } else {
                        self.try_match_nil_binary(
                            &NilMatchCtx {
                                term,
                                nil_kind,
                                alternatives: &single_alt,
                                expect_terminator,
                            },
                            builder,
                            &mut nil_content_start_bit,
                        )?
                    }
                }
                CompiledNilSpec::LiteralValue(alts) => {
                    if eff_nil_rep == Representation::Text {
                        // Physical text nil matching (sub-byte, delimited, or bounded).
                        self.try_match_nil_text(
                            &NilMatchCtx {
                                term,
                                nil_kind,
                                alternatives: alts,
                                expect_terminator,
                            },
                            builder,
                            &mut nil_content_start_bit,
                        )?
                    } else {
                        // Physical binary nil matching (bounded bit width or delimited boundary).
                        self.try_match_nil_binary(
                            &NilMatchCtx {
                                term,
                                nil_kind,
                                alternatives: alts,
                                expect_terminator,
                            },
                            builder,
                            &mut nil_content_start_bit,
                        )?
                    }
                }
            };
            // Physical nil modes leave the reader immediately after the nil content; capture
            // `nil_content_end_bit` before consuming any terminator.
            if nil_matched && nil_kind != NilKind::LogicalValue {
                nil_content_end_bit = self.reader.position().0;
            }
            // Phase 3: Match element terminator if expected and not omitted at document end.
            let skip_nil_term = self.can_omit_document_final_terminator_sir(term);
            if nil_matched
                && expect_terminator
                && !skip_nil_term
                && !term.framing.terminator.is_none()
            {
                let static_term = self.core.schema.static_delim_raw(term.framing.terminator);
                if let Some(term_str) = self.evaluate_delim_sir_at(
                    term,
                    dfdl_sir::semantic::DynamicPropertyKey::Terminator,
                    static_term,
                    builder,
                    Some(&term.name.local_name),
                )? {
                    Self::validate_delimited_terminator(term.framing.length_kind, &term_str)?;
                    let term_is_empty = Self::is_empty_only_delimiter(&term_str);
                    // Align/check mandatory text boundary and `bitOrder` prior to non-empty
                    // terminator matching, rolling back if zero bits are consumed.
                    let pre_mta_cp = self.reader.checkpoint();
                    if !term_is_empty {
                        // Automatic alignment advances to the next character boundary; Manual
                        // alignment verifies the cursor is already aligned without advancing.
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
                    // Preserve fatal errors (`SchemaDefinition`, `ImplementationLimit`) while
                    // wrapping non-fatal match failures as `DFDLErrorKind::Parse` (`AUD-F08`).
                    self.match_own_terminator(&term_str).map_err(|e| {
                        crate::preserve_fatal_or_parse(e, |err| {
                            alloc::format!("Terminator '{}' not found: {}", term_raw, err.message)
                        })
                    })?;
                    // Undo mandatory alignment if a non-empty-only terminator matched 0 bits.
                    if !term_is_empty && self.reader.position().0 == post_mta_pos {
                        let _ = self.reader.rollback(pre_mta_cp);
                    }
                }
            }

            Ok(nil_matched)
        };

        // Fatal errors abort immediately; non-fatal errors (e.g., missing initiator or
        // terminator) fall back to `false` so normal element parsing can run.
        let nil_matched = match try_nil() {
            Ok(matched) => matched,
            Err(e) if e.is_fatal() => return Err(e),
            Err(_) => false,
        };
        if nil_matched {
            // Emit nil element infoset events (`StartElement { is_nil: true }` + `EndElement`)
            // with the caller's hidden-group visibility flag.
            builder.start_element_term(term.id.0, &term.name, true, state.is_hidden)?;
            builder.end_element_term(term.id.0, &term.name)?;
            // Record `(start_bit, bit_len)` excluding initiator/terminator for `dfdl:contentLength`.
            builder.set_last_element_location(
                nil_content_start_bit,
                nil_content_end_bit.saturating_sub(nil_content_start_bit),
            );
            // Resolve PoU / initiatedContent state when nil matching consumed an initiator.
            if nil_matched_initiator {
                self.on_initiator_matched(state.is_occurrence_pou, state.parent_initiated_content);
            }
            // Apply `dfdl:trailingSkip` when occurrence-level framing is active; run any
            // `on_error` discriminator if trailing skip fails.
            if state.apply_framing {
                if let Err(ts_err) = self.apply_term_trailing_skip(term) {
                    // Surface any `on_error` expression discriminator before propagating `ts_err`.
                    self.run_on_error_expr_discriminator(
                        term,
                        Some(&term.name.local_name),
                        &ts_err,
                        builder,
                    )?;
                    return Err(ts_err);
                }
            }
            // Execute `occursStopValue`, `setVariable`, `discriminator`, and `assert`.
            self.run_post_occurrence_statements(term, builder, state)?;
            return Ok(true);
        }
        // Nil probe did not match: restore entry stream position before returning `Ok(false)`.
        self.rollback_reader_bounded(nil_reader_cp)?;
        Ok(false)
    }
}

