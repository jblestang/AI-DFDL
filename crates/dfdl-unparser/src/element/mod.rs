//! Serialization, length resolution, and validation dispatch for DFDL simple and complex elements.
//!
//! This module serves as the central unparser coordinator for element payloads:
//! - `binary`: binary integer, decimal/`BigInt`, packed/BCD, IEEE/IBM float, boolean, calendar,
//!   `hexBinary`, and binary-encoded string serialization.
//! - `nil`: nilled-element emission (`dfdl:nilKind` literal value, literal character, logical
//!   value, and indicator) as well as bounded raw-byte serialization.
//! - `text`: text representation encoding, justification/padding, number pattern/radix
//!   formatting, calendar formatting, and unmappable character checks.
//! - `validation`: unparse-time facet, fixed-value, and text-number rounding checks backed by
//!   Semantic IR.
//!
//! # Key Invariants
//! - Every typed simple element (`simple_type.is_some()`) MUST have a precomputed
//!   `PhysicalCodecPlan` in Semantic IR (`Schema::codec_plan`); missing plans raise
//!   `DFDLErrorKind::InternalInvariant`.
//! - `PhysicalCodecPlan::RepType` wrappers are unwrapped to their underlying `wire_plan` here;
//!   logical-to-representation mapping (`dfdlx:repType`) is performed by callers before invoking
//!   `unparse_simple_value_with_resolved_plan`.
//! - `LengthKind::Prefixed` elements delegate to `unparse_with_prefix_length_exact`, taking a
//!   direct-emit fast path when `TermAnalysis::constant_content_and_value_bits` guarantees an
//!   exact constant binary payload bit width.
//! - `UnparserEngine::raw_stop_bytes_override` is consumed once per payload via `.take()` so
//!   raw-byte `dfdl:occursStopValue` markers do not leak into subsequent occurrences.
//!
//! # Normative References
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length of Elements
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed Length
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple Types
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) — `dfdl:representation`
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation

extern crate alloc;

// Binary simple-type unparsers (integers, floats, packed/BCD, calendars, hexBinary, strings).
mod binary;
// Complex element content unparsing (extracted from `lib.rs`, `AUD-F05`).
mod complex;
// Element unparsing lifecycle methods extracted from `lib.rs`.
mod lifecycle;
// Nilled-element unparsers and bounded raw-byte emission helpers.
mod nil;
// Text simple-type unparsers, padding, radix conversion, and encoding checks.
#[cfg(test)]
pub(crate) mod text;
#[cfg(not(test))]
mod text;
// Unparse-time facet, fixed-value, and rounding validation routines.
mod validation;

// Re-export text encoding and padding helpers for framing/prefix modules.
pub(crate) use text::{check_unmappable_text, encode_pad_bytes_for_unparse, pad_char_for_value};
// Re-export public element content measurement routines.
pub use super::measure::{measure_element_content_bits, measure_element_content_bits_with_cache};
// Re-export SIR-backed value validation entry point for element unparsing.
pub(crate) use validation::validate_unparse_value_sir;
// Re-export core rounding and unparse validators for cross-crate test wrappers.
#[doc(hidden)]
pub use validation::{
    validate_text_number_rounding_core, validate_unparse_value_core, TextNumberRoundingSpec,
    UnparseValueValidationSpec,
};
// Re-export legacy and rounding validation helpers for unit tests inside `dfdl-unparser`.
#[cfg(test)]
#[doc(hidden)]
pub use validation::{validate_text_number_rounding, validate_unparse_value};

use super::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{ExprOrigin, PhysicalCodecPlan, SemanticTerm};
use dfdl_sir::types::{LengthKind, Representation};

/// Bundled scalar write parameters passed to `unparse_simple_value_with_resolved_plan_and_exact`.
struct ResolvedSimpleWrite<'a> {
    plan_opt: Option<&'a PhysicalCodecPlan>,
    exact_bits: Option<usize>,
    val: &'a DfdlValue,
    simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
}

impl<'a> UnparserEngine<'a> {
    /// Serializes a simple scalar element using its authoritative precomputed SIR
    /// `PhysicalCodecPlan` and constant bit-width metadata.
    ///
    /// Looks up `term.id` in `self.core.schema.codec_plan`, unwraps any `RepType` wrapper to its
    /// underlying wire plan, extracts `constant_content_and_value_bits` from `TermAnalysis` for
    /// fast prefixed-length emission, and forwards to `unparse_simple_value_with_resolved_plan_and_exact`.
    ///
    /// # Arguments
    /// - `term`: Semantic IR element term describing framing, representation, and length properties.
    /// - `val`: Logical infoset value to serialize.
    /// - `simple_type`: Resolved XSD simple type when known; `None` for untyped/synthetic calls.
    ///
    /// # Returns
    /// `Ok(())` after all prefix bytes (if any) and payload bits/bytes are written to `self.writer`.
    ///
    /// # Errors
    /// - `DFDLErrorKind::InternalInvariant` if `simple_type` is `Some(_)` but `Schema::codec_plan`
    ///   has no entry for `term.id`.
    /// - Propagates any prefix-length, expression-evaluation, encoding, or range error from
    ///   downstream unparsing.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple Types
    pub(crate) fn unparse_simple_value_for_term(
        &mut self,
        term: &SemanticTerm,
        val: &DfdlValue,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        // Resolve the precomputed codec plan; unwrap `RepType` to its wire-level representation plan.
        let plan_opt = match self.core.schema.codec_plan(term.id) {
            Some(p) => Some(match p {
                PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
                other => other,
            }),
            None => {
                // Typed simple elements must always carry a SIR `PhysicalCodecPlan`.
                if simple_type.is_some() {
                    return Err(DFDLError::internal_invariant_static("Internal Semantic IR invariant violation: missing PhysicalCodecPlan for simple element",
                    ));
                }
                None
            }
        };
        // Query static constant bit-width analysis so prefixed binary elements can skip scratch buffering.
        let exact_bits = self
            .core
            .schema
            .term_analysis(term.id)
            .and_then(dfdl_sir::semantic::TermAnalysis::constant_content_and_value_bits);
        self.unparse_simple_value_with_resolved_plan_and_exact(
            ResolvedSimpleWrite {
                plan_opt,
                exact_bits,
                val,
                simple_type,
            },
            term,
        )
    }

    /// Serializes a simple scalar element against a pre-resolved wire `PhysicalCodecPlan`.
    ///
    /// Used when the caller has already selected the wire plan (for example after translating a
    /// `dfdlx:repType` logical value into its physical representation value). Passes `None` for
    /// `exact_bits`, so any `LengthKind::Prefixed` element uses scratch-buffer measurement.
    ///
    /// # Arguments
    /// - `plan_opt`: Optional pre-resolved wire `PhysicalCodecPlan` overriding `schema.codec_plan`.
    /// - `val`: Logical (or already `repType`-mapped) value to serialize.
    /// - `term`: Semantic IR element term.
    /// - `simple_type`: Effective simple type for the wire value, or `None` when untyped.
    ///
    /// # Returns
    /// `Ok(())` once the element (and any prefix length) is emitted.
    ///
    /// # Errors
    /// Propagates any prefix-length, encoding, range, or writer error from
    /// `unparse_simple_value_with_resolved_plan_and_exact`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple Types
    pub(crate) fn unparse_simple_value_with_resolved_plan(
        &mut self,
        plan_opt: Option<&PhysicalCodecPlan>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        // Delegate with `exact_bits = None` because caller-supplied wire plans bypass term-level bit-width caching.
        self.unparse_simple_value_with_resolved_plan_and_exact(
            ResolvedSimpleWrite {
                plan_opt,
                exact_bits: None,
                val,
                simple_type,
            },
            term,
        )
    }

    /// Core simple-element driver handling `dfdl:lengthKind='prefixed'` framing before payload emission.
    ///
    /// When `self.eff_length_kind(term)` is `LengthKind::Prefixed`, determines whether the element
    /// is effectively text-represented and invokes `unparse_with_prefix_length_exact` (which emits
    /// the prefix directly when `exact_bits` is `Some(bits)` for eligible binary payloads, or
    /// measures the payload in a scratch buffer otherwise). For all other `LengthKind` variants,
    /// delegates straight to `unparse_simple_payload_with_plan` with truncation enabled.
    ///
    /// # Arguments
    /// - `plan_opt`: Optional pre-resolved `PhysicalCodecPlan`.
    /// - `exact_bits`: Precomputed constant payload width in bits, when statically known.
    /// - `val`: Infoset value to serialize.
    /// - `term`: Semantic IR element term.
    /// - `simple_type`: Optional resolved `DfdlSimpleType`.
    ///
    /// # Returns
    /// `Ok(())` upon writing the optional prefix length and element payload.
    ///
    /// # Errors
    /// Propagates prefix-length computation/encoding errors and payload serialization errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed Length
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) — `dfdl:representation`
    fn unparse_simple_value_with_resolved_plan_and_exact(
        &mut self,
        write: ResolvedSimpleWrite<'_>,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        let ResolvedSimpleWrite {
            plan_opt,
            exact_bits,
            val,
            simple_type,
        } = write;
        if self.eff_length_kind(term) == LengthKind::Prefixed {
            // Only trust `plan_opt`'s representation when `simple_type` is known; untyped calls inspect `val`/`term`.
            let is_eff_text = plan_opt.filter(|_| simple_type.is_some()).map_or_else(
                || super::is_effective_text_simple(val, simple_type, term),
                |p| p.effective_representation() == Representation::Text,
            );
            // Emit prefix length around the payload closure; allow truncation for explicit-style text/binary rules.
            return self.unparse_with_prefix_length_exact(term, is_eff_text, exact_bits, |sub| {
                sub.unparse_simple_payload_with_plan(plan_opt, val, term, simple_type, true)
            });
        }

        // Non-prefixed elements emit their payload directly without scratch-buffer prefix measurement.
        self.unparse_simple_payload_with_plan(plan_opt, val, term, simple_type, true)
    }

    /// Dispatches serialization of a simple element's value payload (without prefix-length framing).
    ///
    /// Checks `self.raw_stop_bytes_override` first to handle raw-byte `dfdl:occursStopValue`
    /// markers for non-`xs:hexBinary` elements, then resolves the effective `Representation`
    /// (`Binary` vs `Text`) and delegates to `unparse_binary_value_with_plan` or
    /// `unparse_text_value_for_type_with_trunc`.
    ///
    /// # Arguments
    /// - `codec_plan`: Optional `PhysicalCodecPlan` guiding binary/text serialization.
    /// - `val`: Logical value to serialize.
    /// - `term`: Semantic IR element term.
    /// - `simple_type`: Optional resolved `DfdlSimpleType`.
    /// - `allow_truncate`: Whether text serialization may truncate oversized strings/values when
    ///   permitted by `dfdl:truncateSpecifiedLengthString`.
    ///
    /// # Returns
    /// `Ok(())` once the element's value representation has been written to `self.writer`.
    ///
    /// # Errors
    /// Propagates errors from bounded nil/raw-byte emission, binary encoding, or text encoding/padding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) — `dfdl:representation`
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Simple types text representation
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Simple types binary representation
    pub(crate) fn unparse_simple_payload_with_plan(
        &mut self,
        codec_plan: Option<&PhysicalCodecPlan>,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        // Consume any pending raw-byte `occursStopValue` override once, emitting bounded/padded raw bytes.
        if let Some(raw_bytes) = self.raw_stop_bytes_override.take() {
            let dummy = DfdlValue::String(alloc::string::String::new());
            return self.unparse_bounded_nil_bytes(
                &raw_bytes,
                &dummy,
                term.framing.representation,
                term,
                Some(false),
            );
        }
        // Determine effective representation: typed SIR plan wins, followed by intrinsic String/HexBinary rules.
        let eff_rep = match (codec_plan, simple_type, val) {
            (Some(plan), Some(_), _) => plan.effective_representation(),
            (_, Some(dfdl_core::infoset::DfdlSimpleType::String), _) => Representation::Text,
            (_, None, DfdlValue::String(_)) => Representation::Text,
            (_, _, DfdlValue::HexBinary(_)) => Representation::Binary,
            (Some(plan), _, _) => plan.effective_representation(),
            (None, _, _) => term.framing.representation,
        };
        // Route to the binary or text codec based on the resolved physical representation.
        match eff_rep {
            Representation::Binary => {
                self.unparse_binary_value_with_plan(codec_plan, val, term, simple_type)
            }
            Representation::Text => {
                self.unparse_text_value_for_type_with_trunc(val, term, simple_type, allow_truncate)
            }
        }
    }

    /// Resolves the `dfdl:length` value (in the term's `dfdl:lengthUnits`) when
    /// `dfdl:lengthKind='explicit'`.
    ///
    /// Evaluates a dynamic `ExprOrigin::Length` DFDL expression AST if present on `term.id`,
    /// coercing the numeric result to a non-negative `usize`; otherwise returns the static
    /// constant length from `eff_explicit_length_const(term)`.
    ///
    /// # Arguments
    /// - `term`: Semantic IR term whose effective `lengthKind` and `length` property are queried.
    ///
    /// # Returns
    /// - `Ok(None)` if `eff_length_kind(term)` is not `LengthKind::Explicit`, or if no static
    ///   constant or expression AST is defined.
    /// - `Ok(Some(len))` where `len` is the resolved non-negative length count in `term.framing.length_units`
    ///   (`Bits`, `Bytes`, or `Characters`).
    ///
    /// # Errors
    /// - Propagates expression context construction or XPath/DFDL evaluation errors.
    /// - Returns `DFDLErrorKind::SchemaDefinition` (via `coerce_length_expr_value`) if the
    ///   evaluated length expression is negative, non-numeric, or overflows `usize`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length of Elements
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind='explicit'`
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
    pub(crate) fn resolve_explicit_length(
        &mut self,
        term: &SemanticTerm,
    ) -> DFDLResult<Option<usize>> {
        // Only `lengthKind='explicit'` carries a target `dfdl:length` value.
        if self.eff_length_kind(term) != LengthKind::Explicit {
            return Ok(None);
        }
        // Short-circuit constant-folded or literal `dfdl:length` unless forced general eval is active.
        if !self.core.fused_telemetry.force_general_exec && !term.framing.has_dynamic_length {
            return Ok(self.eff_explicit_length_const(term));
        }
        // Prefer a compiled runtime `dfdl:length` expression entry when present on this term.
        if let Some((ast, needs_doc)) = self
            .core
            .schema
            .term_expr_entry(term.id, ExprOrigin::Length)
            .and_then(|e| e.ast.as_ref().map(|a| (a, e.needs_infoset_doc)))
        {
            let schema = self.core.schema;
            // Build expression context with full infoset path only when SIR requires it (`M02`).
            let mut ctx = self.try_make_expr_context_opt(needs_doc)?;
            ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, ExprOrigin::Length);
            // Mark context as evaluating `dfdl:length` so self-referential/valueLength guards apply.
            ctx = ctx.with_evaluating_length_expr(true);
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            return dfdl_kernel::shared::coercion::coerce_length_expr_value(&val).map(Some);
        }
        // Fall back to the pre-resolved static constant length when `dfdl:length` is literal.
        Ok(self.eff_explicit_length_const(term))
    }
}
