//! Simple-typed element occurrence content parsing, `dfdlx:repType` mapping, defaulting, and EVDP handling.
//!
//! # Architecture Role
//!
//! This module implements the body-parsing phase for simple-typed `<xs:element>` occurrences.
//! It is invoked by `ParserEngine::parse_single_element_occurrence_inner` in `occurrence/mod.rs`
//! after nil detection (`try_parse_nil`) and initiator consumption (`parse_occurrence_initiator`),
//! and immediately precedes occurrence terminator consumption (`parse_occurrence_terminator`).
//!
//! # Processing Flow
//!
//! ```text
//! simple_term? ──▶ push onto in_scope_terminators & in_scope_delimiters
//!       │
//!       ▼
//! codec_plan(term.id)
//!   ├─ PhysicalCodecPlan::RepType ──▶ parse wire value ──▶ map via rep_values_numeric / rep_values
//!   └─ standard simple plan       ──▶ parse_simple_value_with_plan
//!       │
//!       ▼
//! pop simple_term (unconditional, before inspecting Ok/Err)
//!       │
//!       ▼
//! empty-rep & known_to_exist classification (EVDP, EEPP, occursStopValue, useNilForDefault)
//!   ├─ TreatAsAbsent (required -> Parse Err; optional PoU -> skip infoset emission)
//!   ├─ Nil           (known_to_exist && nillable && useNilForDefault)
//!   └─ Value         (default/fixed substitution on empty, or parsed value; validate & push)
//! ```
//!
//! # EVDP × Empty-Content Classification Matrix
//!
//! ```text
//! EVDP policy  │ matched_physical_initiator │ zero content bits classification
//! ─────────────┼────────────────────────────┼────────────────────────────────────────────
//! None         │ true                       │ normal zero-length value (not empty rep)
//! Terminator   │ true                       │ normal zero-length value (not empty rep)
//! Initiator    │ true / false               │ empty rep (known_to_exist if init matched)
//! Both         │ true / false               │ empty rep (known_to_exist if init or term)
//! Terminator   │ false                      │ empty rep (known_to_exist if term peeks)
//! ```
//!
//! # Key Invariants
//!
//! - Any occurrence-level `simple_term` passed in is temporarily pushed onto both
//!   `in_scope_terminators` and `in_scope_delimiters` for the duration of the simple-value
//!   read and unconditionally popped afterward (on both `Ok` and `Err` paths).
//! - Empty-representation detection separates truly empty content (`content_empty_zero`) from
//!   a zero-length payload preceded by a matched physical initiator under
//!   `EmptyValueDelimiterPolicy::None` or `EmptyValueDelimiterPolicy::Terminator`, which is
//!   treated as normal representation rather than empty representation.
//! - Under `EmptyElementParsePolicy::TreatAsAbsent`, an empty simple string/hexBinary
//!   occurrence fails with a `Parse` error when the occurrence is required (`!is_occurrence_pou`
//!   or already discriminated), and otherwise suppresses infoset emission and sets
//!   `state.treat_as_absent_skipped` so post-occurrence statements are skipped.
//! - When `ValidationMode` is not `Off`, facet and `fixed` constraints record diagnostics into
//!   `self.validation_errors` (tracking overflows via `self.validation_errors_dropped`) without
//!   aborting the parse.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Representations and known-to-exist semantics
//! - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) — Empty representation
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Missing vs. empty elements
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Element defaults when parsing
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length properties and delimited content
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple types
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — `dfdl:emptyValueDelimiterPolicy`
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — `dfdl:useNilForDefault`
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursStopValue`
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Validation

extern crate alloc;
use alloc::string::{String, ToString};

use super::OccurrenceFrameState;
use crate::{ParserEngine, ValidationMode};
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::events::InfosetEvent;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::{EmptyElementParsePolicy, EmptyValueDelimiterPolicy, LengthKind};

impl<'a> ParserEngine<'a> {
    /// Parses the content of a single simple-typed element occurrence, resolves `repType`
    /// enumerations and empty/default/nil policies, validates facets/`fixed`, and pushes the
    /// resulting infoset event(s) to `builder`.
    ///
    /// # RepType & Empty-Element Resolution Rules
    ///
    /// - **Enumeration `dfdlx:repType` mapping**: Parses the underlying wire type using
    ///   `wire_plan` (falling back to `st` when `rep_simple_type` is `None`), widens signed and
    ///   in-range unsigned integers (`UnsignedLong <= i64::MAX`) for binary search over
    ///   `rep_values_numeric`, and falls back to `format_i64_stack` or `Display` string matching
    ///   against `rep_values`.
    /// - **Empty-representation precedence** (when `content_empty_zero` holds and
    ///   `stop_allows_es` is false):
    ///   1. `EmptyElementParsePolicy::TreatAsAbsent` on empty `String` or `HexBinary` rejects
    ///      required elements (`!is_occurrence_pou || pou_discriminated`) and suppresses infoset
    ///      events on optional PoU elements.
    ///   2. `known_to_exist && is_nillable() && use_nil_for_default` resolves to `SimpleParsed::Nil`.
    ///   3. `known_to_exist && (default_value.is_some() || fixed_value.is_some())` substitutes
    ///      `default` before `fixed`.
    ///   4. Otherwise preserves the decoded empty `String`/`HexBinary` value (or propagates the
    ///      parse error when decoding failed).
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic descriptor for the simple-typed element being parsed.
    /// * `st` - Logical `DfdlSimpleType` of the element (distinct from `rep_simple_type` when
    ///   `dfdlx:repType` is active).
    /// * `builder` - Target `InfosetBuilder` receiving the committed value or nil element.
    /// * `simple_term` - Optional evaluated occurrence-level `dfdl:terminator` literal pushed onto
    ///   the in-scope delimiter stack while reading the element's simple content.
    /// * `state` - Per-occurrence mutable frame state; this method reads `evdp`,
    ///   `is_occurrence_pou`, `check_stop_value`, `matched_physical_initiator`,
    ///   `skipped_init_for_evdp_term`, and `is_hidden`, and updates `used_empty_rep` and
    ///   `treat_as_absent_skipped`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` after emitting a typed simple value, emitting a nil element (when
    /// `useNilForDefault` applies), or suppressing output under `TreatAsAbsent`.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` if:
    /// - A `repType` wire value cannot be mapped to any declared `repValues` enumeration entry.
    /// - Empty content occurs on a required element with `EmptyElementParsePolicy::TreatAsAbsent`.
    /// - Underlying simple value decoding fails and is ineligible for empty-representation fallback
    ///   (wrapping `Parse` errors with schema element context and delimited-separator hints).
    /// - Validation-plan lookup or `builder` emission returns an error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) — Empty representation
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Element defaults when parsing
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `dfdl:lengthKind="delimited"`
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — `dfdl:emptyValueDelimiterPolicy`
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — `dfdl:useNilForDefault`
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursStopValue`
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Validation
    pub(super) fn parse_simple_occurrence(
        &mut self,
        term: &SemanticTerm,
        st: DfdlSimpleType,
        builder: &mut InfosetBuilder,
        simple_term: Option<&String>,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<()> {
        // Snapshot the effective EVDP resolved during framing setup so empty-content checks below
        // reflect the element's `dfdl:emptyValueDelimiterPolicy`.
        let evdp = state.evdp;
        // When an occurrence-level terminator was evaluated for this element, push it onto both
        // `in_scope_terminators` and `in_scope_delimiters` using the term's SIR encoding and case
        // sensitivity so delimited simple-value readers stop at the boundary without consuming it.
        if let Some(ref t) = simple_term {
            let eff_enc = self.eff_encoding_sir(term);
            self.push_in_scope_terminator_and_delimiter(
                t.to_string(),
                term.framing.ignore_case,
                eff_enc,
            );
        }
        // Cache local element name for expression/SIR error context and codec calls.
        let elem_local_name = term.name.local_name.as_str();
        // Record the 0-based bit cursor before reading content so we can later tell whether
        // zero bits were consumed (empty representation vs. populated content).
        let pre_simple_pos = self.reader.position().0;
        // Dispatch to either `dfdlx:repType` wire-parse + enumeration mapping or direct simple
        // value parsing using the element's compiled codec plan.
        // Wrap simple-value parsing so `in_scope_terminators` and `in_scope_delimiters`
        // are ALWAYS popped on every exit path, including `repType` wire-parse errors (`AUD-F20`).
        let simple_val_res = (|| -> DFDLResult<(DfdlValue, usize)> {
            if let Some(dfdl_sir::semantic::PhysicalCodecPlan::RepType {
                rep_simple_type,
                wire_plan,
                ..
            }) = self.schema.codec_plan(term.id)
            {
                // Decode the physical wire value using `repType`'s simple type and pre-resolved plan.
                let rep_st = rep_simple_type.unwrap_or(st);
                // Propagate wire-parse failures immediately; empty-rep fallback does not bypass a
                // failed `repType` wire decode before enumeration mapping.
                let (wire_res, content_start_bit) = self.parse_simple_value_with_resolved_plan(
                    wire_plan,
                    term,
                    rep_st,
                    Some(elem_local_name),
                    builder,
                )?;
                // Widen fixed-width integer wire values to `i64` for fast binary search against
                // `rep_values_numeric`; `UnsignedLong` values exceeding `i64::MAX` fall back to
                // string-formatted matching below to avoid sign wrap-around.
                let wire_i64 = match &wire_res {
                    DfdlValue::UnsignedInt(u) => Some(*u as i64),
                    DfdlValue::UnsignedShort(u) => Some(*u as i64),
                    DfdlValue::UnsignedByte(u) => Some(*u as i64),
                    // Guard against casting `u64` values larger than `i64::MAX` into negative `i64`.
                    DfdlValue::UnsignedLong(u) if *u <= i64::MAX as u64 => Some(*u as i64),
                    DfdlValue::Int(i) => Some(*i as i64),
                    DfdlValue::Short(s) => Some(*s as i64),
                    DfdlValue::Byte(b) => Some(*b as i64),
                    DfdlValue::Long(l) => Some(*l),
                    // Non-integer types (`String`, `Decimal`, `Integer`, etc.) use text lookup below.
                    _ => None,
                };
                // Map the decoded wire representation to its logical enumeration string via `repValues`.
                // Each facet stores `(logical_enum_value, wire_rep_value)` pairs in `rep_values`, plus
                // a sorted `(i64, logical_enum_value)` index in `rep_values_numeric` for integer types.
                let facets = term.facets();
                let mapped: DFDLResult<DfdlValue> = if let Some(num) = wire_i64 {
                    // Only use the numeric binary-search index when the schema compiler populated it.
                    if let Some(rep_num) = facets.filter(|f| !f.rep_values_numeric.is_empty()) {
                        // Prefer sorted numeric binary search when `rep_values_numeric` was prebuilt.
                        if let Ok(idx) = rep_num
                            .rep_values_numeric
                            .binary_search_by_key(&num, |(n, _)| *n)
                        {
                            // Defensive bounds check on the index returned by `binary_search_by_key`.
                            if let Some((_, enum_val)) = rep_num.rep_values_numeric.get(idx) {
                                Ok(DfdlValue::String(enum_val.clone()))
                            } else {
                                // Should be unreachable unless `rep_values_numeric` changed concurrently.
                                Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Enumeration representation lookup out of bounds",
                                ))
                            }
                        } else {
                            // Binary search miss: fall back to string comparison in `rep_values`
                            // using a 40-byte stack buffer (covers `i64::MIN`'s 20 chars without heap
                            // allocation) to catch non-numeric or duplicate string-keyed entries.
                            let mut stack_buf = [0u8; 40];
                            let wire_str = dfdl_core::util::format_i64_stack(num, &mut stack_buf);
                            if let Some((enum_str, _)) = rep_num
                                .rep_values
                                .iter()
                                .find(|(_, r)| r.as_str() == wire_str)
                            {
                                Ok(DfdlValue::String(enum_str.clone()))
                            } else {
                                // Report unmapped integer wire value as a recoverable `Parse` error.
                                let msg = alloc::format!(
                                    "Parse Error: Value '{}' not found in enumeration repValues",
                                    num
                                );
                                Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                            }
                        }
                    } else {
                        // No prebuilt numeric table: format `i64` on the stack and scan `rep_values`.
                        let mut stack_buf = [0u8; 40];
                        let wire_str = dfdl_core::util::format_i64_stack(num, &mut stack_buf);
                        if let Some((enum_str, _)) = facets
                            .into_iter()
                            .flat_map(|f| f.rep_values.iter())
                            .find(|(_, r)| r.as_str() == wire_str)
                        {
                            Ok(DfdlValue::String(enum_str.clone()))
                        } else {
                            // No enumeration facet matched the formatted wire integer.
                            let msg = alloc::format!(
                                "Parse Error: Value '{}' not found in enumeration repValues",
                                num
                            );
                            Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                        }
                    }
                } else {
                    // Non-i64 wire values (strings, decimals, huge `u64`, etc.): check raw text first,
                    // then fall back to `Display` formatting against `rep_values`.
                    let wire_str = match &wire_res {
                        DfdlValue::String(s) => s.as_str(),
                        DfdlValue::Decimal(s) => s.as_str(),
                        _ => "",
                    };
                    // Empty strings/decimals fall through to the `Display` branch so both empty and
                    // non-string variants share one canonical formatted lookup path.
                    if !wire_str.is_empty() {
                        // Fast path for non-empty `String` or `Decimal` without extra allocation.
                        if let Some((enum_str, _)) = facets
                            .into_iter()
                            .flat_map(|f| f.rep_values.iter())
                            .find(|(_, r)| r.as_str() == wire_str)
                        {
                            Ok(DfdlValue::String(enum_str.clone()))
                        } else {
                            // Raw slice did not match; retry with formatted `Display` output.
                            let wire_formatted = alloc::format!("{}", wire_res);
                            if let Some((enum_str, _)) = facets
                                .into_iter()
                                .flat_map(|f| f.rep_values.iter())
                                .find(|(_, r)| r == &wire_formatted)
                            {
                                Ok(DfdlValue::String(enum_str.clone()))
                            } else {
                                // Unmatched wire string/decimal representation.
                                let msg = alloc::format!(
                                    "Parse Error: Value '{}' not found in enumeration repValues",
                                    wire_formatted
                                );
                                Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                            }
                        }
                    } else {
                        // Empty `String`/`Decimal` or non-string variant (e.g., `UnsignedLong > i64::MAX`,
                        // `Integer`, `Boolean`): format via `Display` and scan `rep_values`.
                        let wire_formatted = alloc::format!("{}", wire_res);
                        if let Some((enum_str, _)) = facets
                            .into_iter()
                            .flat_map(|f| f.rep_values.iter())
                            .find(|(_, r)| r == &wire_formatted)
                        {
                            Ok(DfdlValue::String(enum_str.clone()))
                        } else {
                            // Unmatched formatted wire value.
                            let msg = alloc::format!(
                                "Parse Error: Value '{}' not found in enumeration repValues",
                                wire_formatted
                            );
                            Err(DFDLError::new(DFDLErrorKind::Parse, &msg))
                        }
                    }
                };
                // Preserve the wire `content_start_bit` alongside the mapped logical `String` value.
                mapped.map(|v| (v, content_start_bit))
            } else {
                // Standard simple-type path: decode directly according to the term's codec plan.
                self.parse_simple_value_with_plan(term, st, Some(elem_local_name), builder)
            }
        })();
        // Always pop the occurrence-local terminator/delimiter entries pushed above so the
        // enclosing delimiter stacks remain balanced even when simple-value parsing fails.
        // Both stacks were pushed together when `simple_term` was `Some`, so popping both
        // restores the exact pre-call stack depth before any error return below.
        if simple_term.is_some() {
            let _ = self.delim_scope.in_scope_terminators.pop();
            let _ = self.delim_scope.in_scope_delimiters.pop();
        }
        // Determine whether zero bits of simple content were consumed (`content_empty_zero`)
        // by comparing the post-read 0-based bit position to `pre_simple_pos`, then derive the
        // DFDL §9.2 / §9.3 / §9.4.2 predicates that govern empty representation, defaults, and
        // `TreatAsAbsent`.
        let content_empty_zero = self.reader.position().0 == pre_simple_pos;
        // An occurrence PoU that has already discriminated is no longer optional for empty-absent
        // suppression (e.g. a `dfdl:discriminator` or initiator already locked this branch).
        let pou_discriminated = state.is_occurrence_pou
            && self.pou.stack.last().is_some_and(|p| {
                matches!(p.kind, crate::PouKind::Occurrence { .. }) && p.is_discriminated
            });
        // Check whether a non-empty-only terminator sits at the cursor when EVDP expects one
        // (`terminator` or `both`), establishing known-to-exist even at zero content bits.
        // Delimiters that can match `%ES;` alone (`is_empty_only_delimiter`) cannot establish
        // physical presence at an empty position.
        let matched_empty_terminator = content_empty_zero
            && matches!(
                evdp,
                EmptyValueDelimiterPolicy::Terminator | EmptyValueDelimiterPolicy::Both
            )
            && simple_term.is_some_and(|t| {
                !Self::is_empty_only_delimiter(t) && self.peek_literal_delimiter(t)
            });
        // When `occursStopValue` permits `%ES;`, an empty occurrence is a stop-value candidate
        // rather than a default/nil/absent trigger, so keep the raw empty value for stop matching.
        let stop_allows_es = state.check_stop_value
            && crate::element::stop_value_allows_es(
                term.extended_framing(self.schema)
                    .and_then(|fe| fe.occurs_stop_value.as_deref()),
            );
        // DFDL §13.15: `useNilForDefault="true"` turns empty representations of nillable elements
        // into nilled elements rather than substituting a schema `default` value.
        let use_nil_for_default = term.occurrence().is_some_and(|occ| occ.use_nil_for_default);
        // Capture `dfdl:emptyElementParsePolicy` and optional `fixed` value for empty resolution.
        let eepp = term.framing.empty_element_parse_policy;
        let fixed_val = term.fixed_value();
        // Per DFDL §9.3, an element is known to exist when any of the following holds:
        // - it is a required/fixed occurrence (not an occurrence PoU and not stop-value checked);
        // - its occurrence PoU has already been discriminated;
        // - its physical initiator or EVDP-skipped initiator matched; or
        // - a non-empty terminator is peeking at the empty content boundary.
        let known_to_exist = (!state.is_occurrence_pou && !state.check_stop_value)
            || pou_discriminated
            || state.matched_physical_initiator
            || state.skipped_init_for_evdp_term
            || matched_empty_terminator;
        /// Outcome of resolving raw simple content against DFDL empty, default, and nil rules.
        enum SimpleParsed {
            /// Parsed or defaulted logical simple value paired with its 0-based content start bit.
            Value(DfdlValue, usize),
            /// Empty representation resolved to a nilled element via `dfdl:useNilForDefault="true"`.
            Nil,
            /// Empty element omitted from the infoset under `dfdl:emptyElementParsePolicy="treatAsAbsent"`.
            TreatAsAbsent,
        }
        // Classify the decoded result (or recoverable empty-content failure) into `SimpleParsed`.
        let parsed_opt = match simple_val_res {
            Ok((v, content_start_bit)) => {
                // Under EVDP `none` or `terminator`, a matched physical initiator with zero content
                // is a valid normal representation (DFDL §9.2.1 / §13.2), not an empty representation.
                let normal_zero_len_with_init = content_empty_zero
                    && state.matched_physical_initiator
                    && matches!(
                        evdp,
                        EmptyValueDelimiterPolicy::None | EmptyValueDelimiterPolicy::Terminator
                    );
                // Only treat zero-bit content as an empty representation when it was not already
                // satisfied as a normal initiated zero-length representation.
                let is_empty_rep = content_empty_zero && !normal_zero_len_with_init;
                // Under `treatAsAbsent`, an empty string/hexBinary occurrence (when not matching
                // an `%ES;` stop value) either fails if required or is omitted from the infoset.
                if is_empty_rep
                    && !stop_allows_es
                    && eepp == EmptyElementParsePolicy::TreatAsAbsent
                    && (matches!(v, DfdlValue::String(ref s) if s.is_empty())
                        || matches!(v, DfdlValue::HexBinary(ref b) if b.is_empty()))
                {
                    // Required or already-discriminated occurrences cannot be treated as absent.
                    if !state.is_occurrence_pou || pou_discriminated {
                        let msg = alloc::format!(
                            "Parse Error: Empty element not allowed in this position for required element '{}'",
                            term.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                    // Optional PoU occurrence: mark empty/absent flags so terminator and
                    // post-occurrence statement phases skip normal emission.
                    state.used_empty_rep = true;
                    state.treat_as_absent_skipped = true;
                    SimpleParsed::TreatAsAbsent
                } else if is_empty_rep
                    && known_to_exist
                    && term.is_nillable()
                    && use_nil_for_default
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    // DFDL §13.15: Empty known-to-exist nillable element defaults to nil before
                    // falling back to schema `default` or `fixed` values.
                    state.used_empty_rep = true;
                    SimpleParsed::Nil
                } else if is_empty_rep
                    && known_to_exist
                    && (term.default_value().is_some() || fixed_val.is_some())
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    // DFDL §9.4.2: Substitute schema `default` (preferred) or `fixed` on empty
                    // representation, keeping `content_start_bit` as the logical location start.
                    // The `None` arm is unreachable under the outer guard and falls back to `Nil`.
                    state.used_empty_rep = true;
                    match term.default_value().cloned().or_else(|| fixed_val.cloned()) {
                        Some(def_v) => SimpleParsed::Value(def_v, content_start_bit),
                        None => SimpleParsed::Nil,
                    }
                } else {
                    // Normal parsed value (or empty string/hexBinary kept as an empty value).
                    if is_empty_rep {
                        state.used_empty_rep = true;
                    }
                    SimpleParsed::Value(v, content_start_bit)
                }
            }
            Err(e) => {
                // A non-fatal parse failure at zero consumed bits (e.g., empty text for a numeric
                // type) is still eligible for `useNilForDefault` or `default`/`fixed` substitution.
                let empty_eligible = !e.is_fatal() && content_empty_zero;
                if empty_eligible
                    && known_to_exist
                    && term.is_nillable()
                    && use_nil_for_default
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    // Recover empty failure into nil via `useNilForDefault`.
                    state.used_empty_rep = true;
                    SimpleParsed::Nil
                } else if empty_eligible
                    && known_to_exist
                    && (term.default_value().is_some() || fixed_val.is_some())
                    && !stop_allows_es
                    && eepp != EmptyElementParsePolicy::TreatAsAbsent
                {
                    // Recover empty failure into schema `default` (preferred) or `fixed`, anchored
                    // at `pre_simple_pos` because no content start bit was returned by the erring read.
                    // The `None` arm is unreachable under the outer guard and falls back to `Nil`.
                    state.used_empty_rep = true;
                    match term.default_value().cloned().or_else(|| fixed_val.cloned()) {
                        Some(def_v) => SimpleParsed::Value(def_v, pre_simple_pos),
                        None => SimpleParsed::Nil,
                    }
                } else {
                    // For `lengthKind="delimited"` elements with a terminator, surface a specific
                    // diagnostic when scanning hit an enclosing separator before the terminator.
                    if e.kind == DFDLErrorKind::Parse
                        && term.framing.length_kind == LengthKind::Delimited
                        && !term.framing.terminator.is_none()
                    {
                        // Resolve static or SIR-evaluated terminator expression before probing
                        // the current cursor for an enclosing delimiter.
                        let static_term = self.schema.static_delim_raw(term.framing.terminator);
                        if let Ok(Some(term_str)) = self.eval_sir_string_prop_opt(
                            term,
                            "terminator",
                            static_term,
                            builder,
                            Some(&term.name.local_name),
                        ) {
                            // Confirm the expected terminator is absent at the cursor while an
                            // enclosing delimiter is present, indicating premature stop at separator.
                            if !term_str.is_empty()
                                && !self.peek_literal_delimiter(&term_str)
                                && self.peek_any_in_scope_delimiter()
                            {
                                let msg = alloc::format!(
                                    "Parse Error: Terminator '{}' not found (stopped at enclosing Separator before '{}'; {})",
                                    term_str,
                                    term.name.local_name,
                                    e
                                );
                                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                            }
                        }
                    }
                    // Attach schema QName context once to parse errors that lack it; fatal or
                    // already-annotated errors pass through unchanged.
                    let qname = self.schema.format_element_qname(term, &term.name);
                    let err = if e.kind == DFDLErrorKind::Parse && !e.has_schema_context() {
                        let msg =
                            alloc::format!("{} (Schema context: {})", e.message.as_str(), qname);
                        e.wrap_message(msg).with_schema_context()
                    } else {
                        e
                    };
                    return Err(err);
                }
            }
        };
        // Commit the resolved simple occurrence to the infoset and run validation when enabled.
        match parsed_opt {
            SimpleParsed::Value(value, content_start_bit) => {
                // DFDL §17: Run facet, `stringAsXml`, and `fixed` value checks without failing the
                // parse itself; bounded error buffers record overflow via `validation_errors_dropped`.
                // Note: `SimpleParsed::Nil` bypasses this block because nilled elements carry no value.
                if self.validation_mode != ValidationMode::Off {
                    // Fetch precompiled validation flags for this element term.
                    let vplan = self.require_validation_plan(term.id)?;
                    let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
                    let check_fixed = vplan.has_fixed_constraint;
                    if check_facets || check_fixed {
                        // Validation diagnostics report the current 0-based byte offset.
                        let byte_pos = self.reader.position().0 / 8;
                        if check_facets {
                            // Check XSD facets (pattern, min/max, length, enumeration) and `stringAsXml`.
                            let dropped = self.schema.push_facet_validation_errors(
                                term,
                                &value,
                                &term.name,
                                Some(byte_pos),
                                &mut self.diagnostics.errors,
                            )?;
                            self.diagnostics.errors_dropped =
                                self.diagnostics.errors_dropped.saturating_add(dropped);
                        }
                        // Validate against `xs:fixed` using the logical `DfdlSimpleType` (`st`) so typed
                        // equality rules match DFDL schema semantics rather than raw string equality.
                        if check_fixed
                            && !self.schema.push_fixed_value_validation_error(
                                term,
                                &value,
                                st,
                                &term.name,
                                Some(byte_pos),
                                &mut self.diagnostics.errors,
                            )
                        {
                            // Increment overflow counter when `validation_errors` could not accept
                            // the `fixed`-value mismatch error.
                            self.diagnostics.errors_dropped =
                                self.diagnostics.errors_dropped.saturating_add(1);
                        }
                    }
                }
                // Record the value along with its `[content_start_bit, bit_length]` span for
                // `dfdl:valueLength` / `dfdl:contentLength` inspection, preserving `state.is_hidden`
                // when inside a `dfdl:hiddenGroupRef`.
                let elem_end_bit = self.reader.position().0;
                builder.push_simple_value_with_location(
                    term.name.clone(),
                    value,
                    state.is_hidden,
                    Some((
                        content_start_bit,
                        elem_end_bit.saturating_sub(content_start_bit),
                    )),
                )
            }
            SimpleParsed::Nil => {
                // Emit an empty nilled element (`is_nil: true`, respecting `state.is_hidden`) and
                // record a 0-bit span at `nil_pos` (`0`-based bit offset).
                let nil_pos = self.reader.position().0;
                builder.push_event_with_hidden(
                    InfosetEvent::StartElement {
                        name: term.name.clone(),
                        is_nil: true,
                    },
                    state.is_hidden,
                )?;
                // Immediately close the nilled simple element so it carries no value payload.
                builder.end_element(&term.name)?;
                builder.set_last_element_location(nil_pos, 0);
                Ok(())
            }
            // Nothing to emit to the infoset when the empty element is treated as absent.
            SimpleParsed::TreatAsAbsent => Ok(()),
        }
    }
}
