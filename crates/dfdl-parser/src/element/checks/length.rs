//! Runtime length property evaluation for DFDL elements during parsing.
//!
//! # Architecture Role
//!
//! This module implements the `ParserEngine` length-resolution pipeline used by simple-element
//! value decoders (`parse_simple_value_with_resolved_plan`), complex-element occurrence framing
//! (`parse_complex_occurrence`), initiator scanning (`parse_occurrence_initiator`), and nil-value
//! readers (`read_nil_text_bounded`, `read_nil_text_sub_byte`, `try_match_nil_binary`). It bridges
//! pre-lowered static metadata on `SemanticTerm` with runtime evaluation for dynamic XPath
//! expressions, `dfdl:prefixLengthType` prefixes, `dfdl:lengthPattern` regular expressions, and
//! `dfdl:lengthKind="endOfParent"`.
//!
//! # Key Invariants & Unit Semantics
//!
//! - **Hot/Cold Split**: `evaluate_length_property_for_term_rep` is `#[inline]` and resolves
//!   static `Explicit`, `Implicit`, `Delimited`, and `Expression` cases without entering the
//!   `#[cold]` slow path (`evaluate_length_property_slow`).
//! - **Unit Conventions**:
//!   - `Explicit` / `Prefixed`: returned length is expressed in the element's `dfdl:lengthUnits`
//!     (`Bits`, `Bytes`, or `Characters`). For `Prefixed`, `read_prefix_length_desc` consumes the
//!     prefix bytes/bits from `self.reader` and adjusts for `dfdl:prefixIncludesPrefixLength`.
//!   - `Implicit` (`Representation::Text`): returns the XML Schema `maxLength` or `length` facet
//!     character/byte count stored on `SemanticTerm`.
//!   - `EndOfParent`: ignores `dfdl:lengthUnits` and returns exact remaining bits in `self.reader`.
//!   - `Pattern`: returns exact bits for sub-byte encodings (ignoring `dfdl:lengthUnits`), UTF-16
//!     code units when `Utf16Width::Fixed` with `LengthUnits::Characters`, scalar counts, bytes, or
//!     bits according to `dfdl:lengthUnits` for byte-aligned encodings.
//! - **Variable Cache Coherency**: `self.cached_var_length` caches `(qname_arc_ptr, len)` across
//!   repeated evaluations of direct `ExprAst::Variable` length expressions; `ParserEngine`
//!   invalidates this cache on variable mutations, rollbacks, and layer transitions.
//! - **Non-Advancing Lookahead**: `evaluate_pattern_length` checkpoints and restores both
//!   `self.reader` position and `bit_order`, and caps lookahead at `1_048_576` bytes (1 MiB).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Length)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind` and `dfdl:length`)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthUnits`)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"` and `dfdl:lengthPattern`)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Length and Framing Semantics)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::super::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::InfosetBuilder;
use dfdl_core::infoset::InfosetBuilderQueryExt;
use dfdl_core::util::try_push;
use dfdl_sir::semantic::{ExprOrigin, SemanticTerm};
use dfdl_sir::types::{LengthKind, LengthUnits, Representation, Utf16Width};

impl<'a> ParserEngine<'a> {
    /// Evaluates the length expression or implicit length for compiled `term` using its own
    /// `term.framing.representation`.
    ///
    /// This is a convenience wrapper around `evaluate_length_property_for_term_rep` for callers
    /// (such as complex element framing, initiator probing, and nil matching) where the wire
    /// representation equals the term's declared `dfdl:representation`.
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` describing framing, length kind, and facets.
    /// - `elem_name`: Optional element local name used only for contextual error messages and
    ///   relative XPath path construction during dynamic expression evaluation.
    /// - `builder`: Active `InfosetBuilder` supplying already-parsed sibling/ancestor values to
    ///   XPath length expressions.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(len))`: Resolved element length in the units dictated by `term.framing.length_kind`
    ///   and `term.framing.length_units` (or exact bits for `EndOfParent` / sub-byte `Pattern`).
    /// - `Ok(None)`: Length is determined externally (e.g. binary `Implicit`, `Delimited`, or
    ///   logical `Expression` / `dfdl:inputValueCalc`).
    ///
    /// # Errors
    ///
    /// Propagates prefix-reading, XPath evaluation, coercion (`SchemaDefinition`), alignment, or
    /// pattern lookahead (`ImplementationLimit` / malformed encoding `Parse`) errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Length)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind` and `dfdl:length`)
    pub(crate) fn evaluate_length_property_for_term(
        &mut self,
        term: &SemanticTerm,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<Option<usize>> {
        // Forward directly to the representation-parameterized dispatcher using the term's own representation.
        self.evaluate_length_property_for_term_rep(
            term,
            elem_name,
            builder,
            term.framing.representation,
        )
    }

    /// Evaluates the length expression or implicit length using pre-lowered `SemanticTerm`
    /// metadata under an explicit wire `Representation`.
    ///
    /// Accepting `rep` separately from `term.framing.representation` allows `dfdl:repType` codecs
    /// to resolve length semantics against the physical wire representation (for example, when a
    /// logically text-typed element is backed by a binary `repType` codec plan).
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` carrying static `FramingPlan` fields.
    /// - `elem_name`: Optional element name for diagnostic context and XPath current-path lookup.
    /// - `builder`: Active `InfosetBuilder` for XPath expression evaluation.
    /// - `rep`: Effective wire `Representation` (`Text` or `Binary`) for this parse step.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(len))` when a bounded length applies (`Explicit`, text `Implicit`, `Prefixed`,
    ///   `Pattern`, or `EndOfParent`).
    /// - `Ok(None)` for binary `Implicit` (fixed by primitive width), `Delimited`, or `Expression`.
    ///
    /// # Errors
    ///
    /// Propagates errors from the `#[cold]` slow path (`evaluate_length_property_slow`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Length)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind`)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthUnits`)
    #[inline]
    pub(crate) fn evaluate_length_property_for_term_rep(
        &mut self,
        term: &SemanticTerm,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
        rep: Representation,
    ) -> DFDLResult<Option<usize>> {
        match term.framing.length_kind {
            // Static explicit lengths return directly from lowered metadata; dynamic expressions
            // (variable refs or XPath formulas) spill to the cold path.
            LengthKind::Explicit => {
                if term.framing.has_dynamic_length {
                    self.evaluate_length_property_slow(term, elem_name, builder, rep)
                } else {
                    Ok(term.framing.explicit_length)
                }
            }
            // Implicit text length derives from `xs:length` or `xs:maxLength` facets; binary
            // implicit primitives have fixed schema-type bit widths handled by the binary codec.
            LengthKind::Implicit => {
                if rep == Representation::Text {
                    Ok(term.implicit_string_length())
                } else {
                    Ok(None)
                }
            }
            // Delimited elements scan for initiators/terminators; expression elements compute
            // their value purely via `dfdl:inputValueCalc` without consuming wire bits.
            LengthKind::Delimited | LengthKind::Expression => Ok(None),
            // Prefixed, pattern, and endOfParent require stream I/O or lookahead and share the cold path.
            LengthKind::Prefixed | LengthKind::Pattern | LengthKind::EndOfParent => {
                self.evaluate_length_property_slow(term, elem_name, builder, rep)
            }
        }
    }

    /// Outlined `#[cold]` slow path for `Prefixed`, `Pattern`, `EndOfParent`, and dynamic
    /// `Explicit` (`dfdl:length="{ ... }"`) length evaluation.
    ///
    /// Keeping this logic out-of-line keeps `evaluate_length_property_for_term_rep` compact and
    /// instruction-cache friendly for the dominant static-length and delimited hot paths.
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` owning framing, expression plan, and extended framing.
    /// - `elem_name`: Optional element name used for prefix facet error reporting and XPath paths.
    /// - `builder`: Active `InfosetBuilder` supplying infoset context to XPath expressions.
    /// - `rep`: Effective wire `Representation` (`Text` or `Binary`).
    ///
    /// # Returns
    ///
    /// - `Ok(Some(len))`: Evaluated length in `term.framing.length_units` (for `Prefixed`,
    ///   dynamic `Explicit`, or byte-aligned `Pattern`), or exact bits (for `EndOfParent` or
    ///   sub-byte `Pattern`).
    /// - `Ok(None)`: Fallback when `lengthKind` has no fixed length (e.g. `Delimited`,
    ///   `Expression`, binary `Implicit`, or `Pattern` missing a compiled/raw `lengthPattern`).
    ///
    /// # Errors
    ///
    /// - `Prefixed`: Parse or SchemaDefinition errors from `read_prefix_length_desc` (EOF,
    ///   facet bounds, invalid prefix value, or `prefixIncludesPrefixLength` underflow).
    /// - `Pattern`: Alignment, `ImplementationLimit`, or malformed-encoding `Parse` errors from
    ///   `evaluate_pattern_length`.
    /// - Dynamic `Explicit`: `UndefinedVariable`, XPath evaluation failures, or
    ///   `SchemaDefinition` when `coerce_length_expr_value` rejects negative/non-integer values.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind` and `dfdl:length`)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expressions)
    #[cold]
    fn evaluate_length_property_slow(
        &mut self,
        term: &SemanticTerm,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
        rep: Representation,
    ) -> DFDLResult<Option<usize>> {
        // Extended framing holds cold-path fields (`prefixLengthType`, `lengthPattern`, regex cache)
        // omitted from the hot `FramingPlan` struct.
        let ext_framing = term.extended_framing(self.core.schema);
        if term.framing.length_kind == LengthKind::Prefixed {
            // Require a compiled `prefixLengthType` descriptor instead of guessing `xs:unsignedShort` (`SF-06`).
            let desc = ext_framing
                .and_then(|e| e.prefix_length_type.as_deref())
                .ok_or_else(|| {
                    DFDLError::sde_static(
                        dfdl_core::SdeKind::MissingRequiredProperty,
                        "Schema Definition Error: lengthKind='prefixed' requires a resolved dfdl:prefixLengthType",
                    )
                })?;
            // Snapshot the parent's effective encoding so `read_prefix_length_desc` can convert
            // prefix-consumed bits/chars when `dfdl:prefixIncludesPrefixLength="yes"`.
            let parent_enc = *self.eff_encoding_ref_sir(term);
            let req = super::prefix::PrefixLengthReadReq {
                desc,
                term,
                elem_name,
                include_prefix_len: ext_framing.is_some_and(|e| e.prefix_includes_prefix_length),
                parent_units: term.framing.length_units,
                parent_encoding: &parent_enc,
                builder,
            };
            // Consumes the prefix from `self.reader` and returns the element payload length.
            let (effective_len, _, _) = self.read_prefix_length_desc(&req)?;
            return Ok(Some(effective_len));
        }

        if term.framing.length_kind == LengthKind::Pattern {
            // Perform non-advancing regex lookahead when `dfdl:lengthPattern` is present.
            if let Some(lp_str) = ext_framing.and_then(|e| e.length_pattern.as_deref()) {
                return self.evaluate_pattern_length(term, lp_str).map(Some);
            }
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::MissingRequiredProperty,
                "Schema Definition Error: dfdl:lengthPattern is required when dfdl:lengthKind='pattern'",
            ));
        }

        if term.framing.length_kind == LengthKind::EndOfParent {
            // DFDL §12.3.8: dfdl:lengthUnits does not apply to endOfParent; return exact bit span.
            return Ok(Some(self.reader.available_bits()));
        }

        // Defensive fallback if the cold path was entered for a non-explicit kind (for example,
        // `Pattern` without a `lengthPattern` attribute, or direct internal calls).
        if term.framing.length_kind != LengthKind::Explicit {
            if term.framing.length_kind == LengthKind::Implicit && rep == Representation::Text {
                return Ok(term.implicit_string_length());
            }
            return Ok(None);
        }

        if term.framing.has_dynamic_length {
            let len_origin = ExprOrigin::Length;
            // If no AST was lowered for `dfdl:length`, fall back to any precomputed static length.
            let Some(ast) = self.core.schema.term_expr_ast(term.id, len_origin) else {
                return Ok(term.framing.explicit_length);
            };
            // Fast path for direct variable references (e.g. {$word-padding-bits})
            if let dfdl_core::expr::ast::ExprAst::Variable(ref qname) = ast {
                // Key the 1-entry cache by the `Arc` pointer of the interned `QName`; invalidated
                // elsewhere in `ParserEngine` on variable updates, rollbacks, and layer changes.
                let ptr = alloc::sync::Arc::as_ptr(qname.inner()) as usize;
                if let Some((cached_ptr, cached_len)) = self.cached_var_length {
                    if cached_ptr == ptr {
                        return Ok(Some(cached_len));
                    }
                }
                // Prefer the pre-resolved variable slot from `expr_plan` to bypass QName lookup.
                let direct_slot = self
                    .core
                    .schema
                    .expr_plan(term.id)
                    .and_then(|p| p.direct_length_var);
                let schema = self.core.schema;
                let len_ns = schema.term_origin_namespaces(term.id, len_origin);
                let variable_map = self.variable_map_mut();
                let val = if let Some(slot) = direct_slot {
                    variable_map.get_variable_validated_slot(slot, true)?
                } else {
                    // Resolve the variable QName against the length expression's in-scope XML
                    // namespaces; if an unprefixed variable is undefined in no-namespace scope,
                    // retry under the schema's `targetNamespace` for default-namespace DFDL vars.
                    let (resolved_qn, has_explicit) =
                        dfdl_expression::resolve_var_qname_in_scope(qname, len_ns)?;
                    match variable_map.get_variable_validated_qname(&resolved_qn, true) {
                        Ok(v) => v,
                        Err(e)
                            if e.code
                                == Some(dfdl_core::error::DFDLErrorCode::UndefinedVariable)
                                && !has_explicit
                                && qname.prefix.is_none() =>
                        {
                            if let Some(tns) =
                                dfdl_expression::schema_target_namespace(len_ns, Some(schema))
                            {
                                let tns_qn = dfdl_core::types::QName::with_namespace(
                                    tns,
                                    qname.local_name.as_str(),
                                    None,
                                );
                                variable_map.get_variable_validated_qname(&tns_qn, true)?
                            } else {
                                return Err(e);
                            }
                        }
                        Err(e) => return Err(e),
                    }
                };
                // Enforce non-negative integer semantics (`Runtime Schema Definition Error` otherwise).
                let len = super::super::coerce_length_expr_value(&val)?;
                self.cached_var_length = Some((ptr, len));
                return Ok(Some(len));
            }

            // General XPath expression path: avoid allocating/resolving the full `InfosetPath`
            // when static AST analysis proves the expression uses only root-independent/var terms.
            let current_path = if ast.needs_full_current_path() {
                builder.try_current_path_for_element(elem_name)?
            } else {
                dfdl_core::types::InfosetPath::root()
            };
            let len_ns = self.core.schema.term_origin_namespaces(term.id, len_origin);
            let force_general =
                self.core.fused_telemetry.force_general_exec || self.is_general_expr_eval_forced();
            let len_entry = self.core.schema.term_expr_entry(term.id, len_origin);
            // Evaluate within an `ExprContext` anchored at `current_path`; `evaluating_length_expr`
            // prevents recursive `dfdl:contentLength` / `dfdl:valueLength` self-queries.
            let val = self.with_expr_context(
                builder,
                &current_path,
                Some(term.id),
                Some(len_ns),
                |ctx| {
                    ctx.evaluating_length_expr = true;
                    match len_entry {
                        Some(entry) => {
                            dfdl_expression::eval_compiled_expr(entry, ctx, force_general)
                        }
                        None => dfdl_expression::eval_expr(ast, ctx),
                    }
                },
            )?;
            let len = super::super::coerce_length_expr_value(&val)?;
            Ok(Some(len))
        } else {
            // Non-dynamic `Explicit` branch (reachable only if called directly on the slow path).
            Ok(term.framing.explicit_length)
        }
    }

    /// Evaluates a `dfdl:lengthKind="pattern"` lookahead at the current stream position.
    ///
    /// Enforces mandatory text alignment before peeking, temporarily switches `bit_order` if
    /// required by a sub-byte encoding, reads up to `1_048_576` bytes (or decoded sub-byte ASCII
    /// chars) without permanently advancing `self.reader`, and matches `lp_str` anchored at index
    /// `0` of the decoded preview.
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` providing encoding, alignment, `utf16_width`,
    ///   `length_units`, `encodingErrorPolicy`, and cached `length_pattern_regex`.
    /// - `lp_str`: Raw `dfdl:lengthPattern` regular expression string, used if no pre-compiled
    ///   regex is cached on `ExtendedFramingPlan`.
    ///
    /// # Returns
    ///
    /// Matched element length in:
    /// - **Exact bits** when the effective encoding is sub-byte (`eff_encoding_char_bits_sir` is
    ///   `Some(cb)`), regardless of `term.framing.length_units`.
    /// - **UTF-16 code units** when `length_units == Characters`, encoding is UTF-16 (`Utf16Be` /
    ///   `Utf16Le`), and `utf16_width == Utf16Width::Fixed`.
    /// - **Unicode scalar chars / bytes / bits** according to `term.framing.length_units` for all
    ///   other byte-aligned encodings.
    /// - `0` when the pattern does not match at the current position or matches zero characters
    ///   (or if `lp_str` fails fallback regex compilation).
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse` if mandatory text alignment fails or if
    ///   `encodingErrorPolicy="error"` detects malformed bytes/unmapped sub-byte codes within the
    ///   matched prefix (or at the first character when no match occurs).
    /// - `DFDLErrorKind::ImplementationLimit` if the regex VM aborts (e.g. step limit) or if a
    ///   match reaches the end of the 1 MiB lookahead buffer while more input remains.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding and `dfdl:encodingErrorPolicy`)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"` and `dfdl:lengthPattern`)
    fn evaluate_pattern_length(&mut self, term: &SemanticTerm, lp_str: &str) -> DFDLResult<usize> {
        // Resolve the active encoding (honoring dynamic encoding overrides) and enforce mandatory
        // text alignment (advancing or verifying bit alignment per `alignmentKind`) before peeking.
        let eff_encoding = self.eff_encoding_sir(term);
        self.enforce_mandatory_text_alignment(&eff_encoding, term.framing.alignment_kind)?;
        // Sub-byte encodings (e.g. 5/6/7-bit packed, DFI) carry a fixed bit width per character
        // and may mandate a specific bit order for decoding.
        let sub_byte_bits = self.eff_encoding_char_bits_sir(term);
        // Checkpoint reader state so lookahead leaves the stream cursor untouched.
        let reader_cp = self.reader.checkpoint();
        let req_bo = if sub_byte_bits.is_some() {
            dfdl_core::encoding::encoding_required_bit_order(eff_encoding)
        } else {
            None
        };
        let prev_bo = self.reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            self.ensure_bit_order(bo)?;
        }
        let mut sub_byte_text = String::new();
        // 0-based count of sub-byte characters read so far; used to record the earliest unmapped
        // character index without eagerly failing before knowing how far the regex matches.
        let mut sub_byte_char_count: usize = 0;
        let mut first_sub_byte_unmapped: Option<usize> = None;
        // Resolve the compiled regex up front so progressive lookahead windows reuse it cleanly.
        let fallback_re;
        let compiled_re = if let Some(cached) = term
            .extended_framing(self.core.schema)
            .and_then(|e| e.length_pattern_regex.as_ref())
        {
            Some(cached.as_ref())
        } else {
            // Propagate fallback regex compilation limits and syntax SDEs (`AUD-F08`).
            let re = dfdl_core::pattern::DfdlRegex::with_options(
                lp_str,
                dfdl_core::pattern::CompileOptions::for_work_budget(
                    self.core.limits.max_expression_work,
                ),
            )
            .map_err(|err| {
                let kind = match err.kind {
                    dfdl_core::pattern::RegexErrorKind::NestingLimitExceeded
                    | dfdl_core::pattern::RegexErrorKind::CompilationFailed => {
                        DFDLErrorKind::ImplementationLimit
                    }
                    _ => DFDLErrorKind::SchemaDefinition,
                };
                DFDLError::from_class(
                    dfdl_core::ErrorClass::SchemaDefinition(dfdl_core::SdeKind::InvalidRegex)
                        .project_to_kind(kind),
                    &alloc::format!("Invalid lengthPattern regex '{}': {}", lp_str, err),
                )
            })?;
            fallback_re = re;
            Some(&fallback_re)
        };
        let Some(re) = compiled_re else {
            if switched_bo {
                let _ = self.reader.rollback(reader_cp);
                self.reader.set_bit_order(prev_bo);
            }
            return Ok(0);
        };

        // DFDL §12.3.5 (lengthKind="pattern"):
        // Scan up to 1 MiB using progressive zero-copy windows for byte-aligned streams so
        // short pattern matches (e.g. JPEG/binary markers) never copy 1 MiB per occurrence (`AUD-03`).
        const MAX_PATTERN_LOOKAHEAD_BYTES: usize = 1_048_576; // 1 MiB
        const WINDOWS: [usize; 4] = [256, 4_096, 65_536, MAX_PATTERN_LOOKAHEAD_BYTES];
        let utf16_var = term.framing.utf16_width == dfdl_sir::common::Utf16Width::Variable;

        type PatternWindowResult = (String, Vec<usize>, Vec<u8>, Option<usize>, bool);
        let (text_peek, offsets, raw_bytes_owned, match_opt, exceeded_limit): PatternWindowResult =
            if let Some(cb) = sub_byte_bits {
                let mut exceeded = false;
                while !self.reader.is_eof() {
                    if sub_byte_text.len() >= MAX_PATTERN_LOOKAHEAD_BYTES {
                        exceeded = true;
                        break;
                    }
                    match self.reader.read_bits(cb) {
                        Ok(code) => {
                            // Track the first unmapped bit pattern for `encodingErrorPolicy="error"`,
                            // substituting U+FFFD on the non-strict path so regex matching can proceed.
                            if let Some(ch) =
                                dfdl_core::encoding::decode_sub_byte_char_strict(code, eff_encoding)
                            {
                                if sub_byte_text.try_reserve(ch.len_utf8()).is_err() {
                                    let _ = self.reader.rollback(reader_cp);
                                    if switched_bo {
                                        self.reader.set_bit_order(prev_bo);
                                    }
                                    return Err(DFDLError::limit_static(
                                        dfdl_core::LimitKind::OutOfMemory,
                                        "Implementation Limit: out of memory buffering sub-byte pattern lookahead",
                                    ));
                                }
                                sub_byte_text.push(ch);
                            } else {
                                if first_sub_byte_unmapped.is_none() {
                                    first_sub_byte_unmapped = Some(sub_byte_char_count);
                                }
                                let repl =
                                    dfdl_core::encoding::decode_sub_byte_char(code, eff_encoding);
                                if sub_byte_text.try_reserve(repl.len_utf8()).is_err() {
                                    let _ = self.reader.rollback(reader_cp);
                                    if switched_bo {
                                        self.reader.set_bit_order(prev_bo);
                                    }
                                    return Err(DFDLError::limit_static(
                                        dfdl_core::LimitKind::OutOfMemory,
                                        "Implementation Limit: out of memory buffering sub-byte pattern lookahead",
                                    ));
                                }
                                sub_byte_text.push(repl);
                            }
                            sub_byte_char_count = sub_byte_char_count.saturating_add(1);
                        }
                        // Trailing partial character (< `cb` bits before EOF) ends lookahead cleanly.
                        Err(_) => break,
                    }
                }
                // Restore reader position and prior bit order before matching.
                let _ = self.reader.rollback(reader_cp);
                if switched_bo {
                    self.reader.set_bit_order(prev_bo);
                }
                let (m_opt, touched_end) = re
                    .try_match_prefix_len_with_scratch_steps_and_eof_probe(
                        &sub_byte_text,
                        &mut self.regex_scratch,
                        self.core.limits.max_regex_steps,
                    )
                    .map_err(|err| {
                        DFDLError::limit(
                            dfdl_core::LimitKind::RegexSteps,
                            &alloc::format!(
                                "Implementation Limit: dfdl:lengthPattern evaluation aborted: {}",
                                err
                            ),
                        )
                    })?;
                if exceeded && touched_end {
                    let msg = alloc::format!(
                    "Implementation Limit: dfdl:lengthPattern lookahead exceeded maximum buffer window ({} bytes)",
                    MAX_PATTERN_LOOKAHEAD_BYTES
                );
                    return Err(DFDLError::limit(dfdl_core::LimitKind::BacktrackBytes, &msg));
                }
                (sub_byte_text, Vec::new(), Vec::new(), m_opt, exceeded)
            } else {
                let mut chosen: Option<PatternWindowResult> = None;
                for &win in &WINDOWS {
                    let probe_len = win.saturating_add(1);
                    let (slice_owned, at_eof) = if let Some(zero_copy) =
                        self.reader.peek_bytes(probe_len)
                    {
                        let eof = zero_copy.len() <= win;
                        let win_slice = if eof {
                            zero_copy
                        } else {
                            zero_copy.get(..win).unwrap_or(zero_copy)
                        };
                        let trimmed = if eof {
                            win_slice
                        } else {
                            super::trim_incomplete_trailing_char(win_slice, eff_encoding, utf16_var)
                        };
                        let mut owned = Vec::new();
                        dfdl_core::util::try_extend_from_slice(&mut owned, trimmed)?;
                        (owned, eof)
                    } else {
                        // Unaligned or fragmented bitstream fallback: read up to `win + 1` bytes and roll back.
                        let mut tmp = Vec::new();
                        let mut eof = false;
                        for _ in 0..probe_len {
                            if self.reader.is_eof() {
                                eof = true;
                                break;
                            }
                            if let Ok(b) = self.reader.read_bits(8) {
                                if try_push(&mut tmp, b as u8).is_err() {
                                    let _ = self.reader.rollback(reader_cp);
                                    if switched_bo {
                                        self.reader.set_bit_order(prev_bo);
                                    }
                                    return Err(DFDLError::limit_static(dfdl_core::LimitKind::OutOfMemory,
                                    "Implementation Limit: Memory allocation failed while buffering dfdl:lengthPattern lookahead",
                                ));
                                }
                            } else {
                                eof = true;
                                break;
                            }
                        }
                        let _ = self.reader.rollback(reader_cp);
                        let eof_final = eof || tmp.len() <= win;
                        if !eof_final {
                            tmp.truncate(win);
                            let trimmed_len =
                                super::trim_incomplete_trailing_char(&tmp, eff_encoding, utf16_var)
                                    .len();
                            tmp.truncate(trimmed_len);
                        }
                        (tmp, eof_final)
                    };

                    let (dec_text, dec_offsets) =
                        dfdl_core::encoding::try_decode_text_bytes_with_offsets_and_utf16_width(
                            &slice_owned,
                            eff_encoding,
                            utf16_var,
                        )?;
                    let (m_opt, touched_end) = re
                        .try_match_prefix_len_with_scratch_steps_and_eof_probe(
                            &dec_text,
                            &mut self.regex_scratch,
                            self.core.limits.max_regex_steps,
                        )
                        .map_err(|err| {
                            let _ = self.reader.rollback(reader_cp);
                            if switched_bo {
                                self.reader.set_bit_order(prev_bo);
                            }
                            DFDLError::limit(
                                dfdl_core::LimitKind::RegexSteps,
                                &alloc::format!(
                                "Implementation Limit: dfdl:lengthPattern evaluation aborted: {}",
                                err
                            ),
                            )
                        })?;

                    // If the outcome did not depend on the artificial window end (or we reached EOF),
                    // accept it immediately without scanning larger windows.
                    if at_eof || !touched_end {
                        chosen = Some((dec_text, dec_offsets, slice_owned, m_opt, !at_eof));
                        break;
                    }
                    // At the maximum 1 MiB cap, any match/mismatch touching the boundary is ambiguous:
                    // fail explicitly with `ImplementationLimit` instead of silently returning `Ok(0)`.
                    if win == MAX_PATTERN_LOOKAHEAD_BYTES {
                        let _ = self.reader.rollback(reader_cp);
                        if switched_bo {
                            self.reader.set_bit_order(prev_bo);
                        }
                        let msg = alloc::format!(
                        "Implementation Limit: dfdl:lengthPattern lookahead exceeded maximum buffer window ({} bytes)",
                        MAX_PATTERN_LOOKAHEAD_BYTES
                    );
                        return Err(DFDLError::limit(dfdl_core::LimitKind::BacktrackBytes, &msg));
                    }
                }
                if switched_bo {
                    self.reader.set_bit_order(prev_bo);
                }
                chosen.unwrap_or_else(|| (String::new(), Vec::new(), Vec::new(), None, false))
            };
        let bytes = raw_bytes_owned;
        {
            if let Some(m_end) = match_opt.filter(|&n| n > 0) {
                // Convert UTF-8 byte end offset `m_end` into character count and physical length.
                let matched_slice = text_peek.get(..m_end).unwrap_or("");
                let chars = matched_slice.chars().count();
                // Fixed-width UTF-16 counts surrogate pairs as 2 code units (`LengthUnits::Characters`).
                let is_utf16_fixed =
                    eff_encoding.is_fixed_utf16(term.framing.utf16_width == Utf16Width::Fixed);
                let result_len = match sub_byte_bits {
                    // DFDL §12.3.5: lengthUnits does not apply to lengthKind="pattern";
                    // return exact bit count so sub-byte lengths never round up to bytes.
                    Some(cb) => chars.saturating_mul(cb),
                    // Byte-aligned and multi-byte text (UTF-8, UTF-16, UTF-32, ISO-8859-*, ASCII, EBCDIC):
                    None => match term.framing.length_units {
                        LengthUnits::Characters => {
                            if is_utf16_fixed {
                                matched_slice.encode_utf16().count()
                            } else {
                                chars
                            }
                        }
                        LengthUnits::Bytes => offsets.get(chars).copied().unwrap_or(chars),
                        LengthUnits::Bits => offsets
                            .get(chars)
                            .copied()
                            .unwrap_or(chars)
                            .saturating_mul(8),
                    },
                };
                // Validate encoding integrity strictly over the matched span (ignoring malformed
                // bytes beyond the match boundary that belong to subsequent elements).
                if term.framing.encoding_error_policy_error {
                    let has_malformed = if sub_byte_bits.is_some() {
                        first_sub_byte_unmapped.is_some_and(|idx| idx < chars)
                    } else {
                        let matched_bytes = offsets.get(chars).copied().unwrap_or(chars);
                        let slice_to_check =
                            bytes.get(..matched_bytes.min(bytes.len())).unwrap_or(&[]);
                        dfdl_core::encoding::has_malformed_input_with_utf16_width(
                            slice_to_check,
                            eff_encoding,
                            utf16_var,
                        )
                    };
                    if has_malformed {
                        return Err(DFDLError::parse(dfdl_core::ParseKind::EncodingError,
                            &alloc::format!(
                                "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                                eff_encoding
                            ),
                        ));
                    }
                }
                return Ok(result_len);
            }
            // When the regex yields no match or a zero-length match, DFDL still requires checking
            // whether the very first character at the current position failed decoding under
            // `encodingErrorPolicy="error"`.
            if term.framing.encoding_error_policy_error {
                let first_char_malformed = if sub_byte_bits.is_some() {
                    first_sub_byte_unmapped == Some(0)
                } else if !bytes.is_empty() {
                    // Trimming already removed incomplete trailing scalars when `!at_eof`.
                    let first_end = offsets
                        .get(1)
                        .copied()
                        .unwrap_or_else(|| {
                            if exceeded_limit && bytes.len() > 4 {
                                bytes.len().saturating_sub(4)
                            } else {
                                bytes.len()
                            }
                        })
                        .min(bytes.len());
                    let slice_to_check = bytes.get(..first_end).unwrap_or(&[]);
                    dfdl_core::encoding::has_malformed_input_with_utf16_width(
                        slice_to_check,
                        eff_encoding,
                        utf16_var,
                    )
                } else {
                    false
                };
                if first_char_malformed {
                    return Err(DFDLError::parse(dfdl_core::ParseKind::EncodingError,
                        &alloc::format!(
                            "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                            eff_encoding
                        ),
                    ));
                }
            }
        }
        // DFDL 1.0 §12.3.4: If the regular expression does not match at the current position,
        // the length of the element is zero.
        Ok(0)
    }
}
