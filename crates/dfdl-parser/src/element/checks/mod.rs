//! Element-level validation, dynamic property resolution, and simple-value parsing dispatch.
//!
//! # Architecture Role
//!
//! This module coordinates the check and simple-element decode pipeline on `ParserEngine` inside
//! `kernel::parser::element`:
//!
//! - `asserts`: Evaluates `<dfdl:assert>` and `<dfdl:discriminator>` statements (both pattern
//!   lookahead and XPath expression forms) and commits `pou_stack` points of uncertainty.
//! - `length`: Resolves runtime `dfdl:lengthKind` values (`Explicit`, `Implicit`, `Prefixed`,
//!   `Pattern`, `EndOfParent`, `Delimited`, and `Expression`) with a hot/cold split and
//!   `cached_var_length` caching.
//! - `prefix`: Recursively parses `dfdl:prefixLengthType` simple elements across binary, packed,
//!   and text representations.
//! - `xml_validate`: Validates decoded `xs:string` values against well-formed XML 1.0 rules when
//!   `dfdlx:runtimeProperties="stringAsXml=true"` is active (re-exported via `validate_string_as_xml`).
//! - `mod.rs` (this file): Implements `parse_simple_value_with_plan`,
//!   `parse_simple_value_with_resolved_plan`, and `resolve_simple_dynamic_overrides` on
//!   `ParserEngine`.
//!
//! # Key Invariants
//!
//! - **Wire Plan Unwrapping**: Enumeration simple types backed by `dfdlx:repType` wrap their
//!   physical codec in `PhysicalCodecPlan::RepType { wire_plan, .. }`. Both entry points unwrap
//!   `RepType` to `wire_plan` before resolving representation, length, and wire decoding.
//! - **Scoped `DynamicPropOverrides` Swapping**: `parse_simple_value_with_resolved_plan` saves
//!   `self.dynamic_overrides` before resolving per-element dynamic properties and restores the
//!   previous overrides unconditionally after the inner decode closure returns (whether `Ok` or
//!   `Err`), preventing inner expression overrides from leaking to sibling or parent terms.
//! - **Dependency Ordering of `encoding` and `byteOrder`**: Inside
//!   `resolve_simple_dynamic_overrides`, a dynamic `encoding` expression is evaluated before
//!   `byteOrder` is gated so an unsignaled UTF name (`"UTF-16"` or `"UTF-32"`) can demand
//!   dynamic `byteOrder` resolution; `byteOrder` is then resolved before `EncodingKind` is
//!   finalized into `Utf16Le`/`Utf16Be` or `Utf32Le`/`Utf32Be`.
//! - **Content Start Bit Tracking**: `content_start_bit` is recorded *after* `evaluate_length_property_for_term_rep`
//!   (which consumes `LengthKind::Prefixed` prefix bits) and mandatory text alignment, and right
//!   before binary or text value decoding begins.
//! - **Post-Decode XML Validation**: `validate_string_as_xml` executes only after `dynamic_overrides`
//!   is restored and the wire decoder succeeds with `DfdlValue::String`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statement Annotations)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Property Scoping and Expressions)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Byte Order and Encoding)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Length)
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Well-Formed XML Constraints for `stringAsXml`)

extern crate alloc;

/// DFDL statement evaluation (`<dfdl:assert>` and `<dfdl:discriminator>`).
mod asserts;
/// Runtime `dfdl:lengthKind` evaluation and pattern lookahead for elements.
mod length;
/// Recursive `dfdl:prefixLengthType` prefix parsing for text and binary representations.
mod prefix;
/// Well-formed XML validation for `dfdlx:runtimeProperties="stringAsXml=true"`.
mod xml_validate;

// Re-export `validate_string_as_xml` for element-level string validation within `kernel::parser::element`.
pub(super) use xml_validate::validate_string_as_xml;

/// Trims an incomplete trailing multi-byte character when a lookahead window stops before EOF.
///
/// Prevents lossy decoding from substituting `U+FFFD` at an artificial buffer boundary and
/// causing `dfdl:lengthKind="pattern"` or pattern assertions to truncate or fail prematurely
/// (`AUD-03`). Call ONLY when `!at_eof`.
pub(super) fn trim_incomplete_trailing_char(
    bytes: &[u8],
    encoding: dfdl_core::encoding::EncodingKind,
    utf16_var: bool,
) -> &[u8] {
    use dfdl_core::encoding::EncodingKind;
    let len = bytes.len();
    if len == 0 {
        return bytes;
    }
    match encoding {
        EncodingKind::Utf8 => {
            // Walk back at most 4 bytes to locate the lead byte of the final UTF-8 scalar.
            let back_limit = len.min(4);
            let start_scan = len.saturating_sub(back_limit);
            let mut idx = len;
            while idx > start_scan {
                idx = idx.saturating_sub(1);
                let Some(&b) = bytes.get(idx) else {
                    break;
                };
                if !dfdl_core::encoding::utf8_is_continuation(b) {
                    let expected = dfdl_core::encoding::utf8_sequence_len(b);
                    if idx.saturating_add(expected) > len {
                        return bytes.get(..idx).unwrap_or(bytes);
                    }
                    return bytes;
                }
            }
            bytes
        }
        EncodingKind::Utf16Be | EncodingKind::Utf16Le => {
            let even_len = len & !1;
            let aligned = bytes.get(..even_len).unwrap_or(bytes);
            if !utf16_var || even_len < 2 {
                return aligned;
            }
            // In variable-width UTF-16, a trailing high surrogate lacks its paired low surrogate.
            let hi_pos = even_len.saturating_sub(2);
            let (Some(&b0), Some(&b1)) =
                (aligned.get(hi_pos), aligned.get(hi_pos.saturating_add(1)))
            else {
                return aligned;
            };
            let unit = if encoding == EncodingKind::Utf16Be {
                u16::from_be_bytes([b0, b1])
            } else {
                u16::from_le_bytes([b0, b1])
            };
            if (0xD800..=0xDBFF).contains(&unit) {
                return aligned.get(..hi_pos).unwrap_or(aligned);
            }
            aligned
        }
        EncodingKind::Utf32Be | EncodingKind::Utf32Le => {
            let aligned_len = len & !3;
            bytes.get(..aligned_len).unwrap_or(bytes)
        }
        _ => bytes,
    }
}

use super::super::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ParseInfosetSink};
use dfdl_core::io::traits::ByteOrder;
use dfdl_sir::semantic::{ExprOrigin, SemanticTerm};
use dfdl_sir::types::{BinaryCalendarRep, LengthKind, LengthUnits, Representation, TextNumberRep};

impl<'a> ParserEngine<'a> {
    /// Parses a simple scalar value using the authoritative precomputed
    /// `PhysicalCodecPlan` registered for `term.id` in `self.core.schema`.
    ///
    /// Looks up `self.core.schema.codec_plan(term.id)`, unwraps any `PhysicalCodecPlan::RepType`
    /// wrapper to obtain the underlying physical `wire_plan`, and delegates to
    /// `parse_simple_value_with_resolved_plan`. Callers handling `dfdlx:repType` enumerations
    /// (such as `simple.rs` and `nil.rs`) rely on this lookup when parsing the wire value before
    /// mapping `repValues`/`repValueRanges` to the logical enumeration string.
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` describing the simple element's framing, encoding,
    ///   length properties, and validation flags.
    /// - `simple_type`: Wire `DfdlSimpleType` to decode (for `repType` terms, callers pass the
    ///   representation simple type or rely on the unwrapped `wire_plan`).
    /// - `elem_name`: Optional element local name used for contextual runtime error messages and
    ///   relative XPath expression evaluation.
    /// - `builder`: Active `InfosetBuilder` providing already-parsed infoset nodes to dynamic
    ///   property and length expressions.
    ///
    /// # Returns
    ///
    /// `Ok((value, content_start_bit))` on success, where `value` is the decoded `DfdlValue` and
    /// `content_start_bit` is the 0-based bit position in `self.reader` immediately after any
    /// length-prefix consumption and mandatory text alignment.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::InternalInvariant`: If `self.core.schema.codec_plan(term.id)` is `None`,
    ///   indicating a Semantic IR lowering bug for a simple element.
    /// - Propagates any `SchemaDefinition`, `Parse`, `ImplementationLimit`, or expression errors
    ///   from `parse_simple_value_with_resolved_plan`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Length)
    pub(crate) fn parse_simple_value_with_plan(
        &mut self,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<(DfdlValue, usize)> {
        // Every lowered simple element must carry a compiled `PhysicalCodecPlan` in the schema.
        let Some(codec) = self.core.schema.codec_plan(term.id) else {
            return Err(DFDLError::internal_invariant_static("Internal Semantic IR invariant violation: missing PhysicalCodecPlan for simple element",
            ));
        };
        // Unwrap `RepType` so length evaluation and wire decoding operate on the physical type's plan.
        let plan = match codec {
            dfdl_sir::semantic::PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
            other => other,
        };
        // Forward to the resolved-plan decoder with the unwrapped wire plan.
        self.parse_simple_value_with_resolved_plan(plan, term, simple_type, elem_name, builder)
    }

    /// Parses a simple scalar value directly against a pre-resolved `PhysicalCodecPlan`.
    ///
    /// Executes the complete simple-element physical decode lifecycle:
    /// 1. Unwraps `PhysicalCodecPlan::RepType` if the caller passed the outer plan directly.
    /// 2. Conditionally resolves simple-element `DynamicPropOverrides` (preserving and restoring any
    ///    prior `self.dynamic_overrides` across the inner decode closure).
    /// 3. Evaluates dynamic or prefixed length (`evaluate_length_property_for_term_rep`) using the
    ///    plan's effective representation.
    /// 4. Enforces mandatory text alignment for `LengthKind::Prefixed` text elements (outside
    ///    `repType` enumerations) and validates the DFDL-12-088R `LengthKind::Pattern` rule for
    ///    binary elements (`xs:hexBinary` with `ISO-8859-1` only).
    /// 5. Records `content_start_bit` and dispatches to `parse_binary_value_with_plan` or
    ///    `parse_text_value_with_plan`, enriching binary runtime `SchemaDefinition` errors with the
    ///    element name when not already present.
    /// 6. Restores `self.dynamic_overrides` and runs `validate_string_as_xml` when `stringAsXml`
    ///    is enabled on the codec plan or term validation metadata.
    ///
    /// # Arguments
    ///
    /// - `plan`: Pre-resolved `PhysicalCodecPlan` (or `RepType` wrapper) governing binary/text
    ///   decoding for the element.
    /// - `term`: Pre-lowered `SemanticTerm` for the simple element.
    /// - `simple_type`: Wire `DfdlSimpleType` to decode.
    /// - `elem_name`: Optional element local name for error diagnostics and relative XPath context.
    /// - `builder`: Active `InfosetBuilder` used by dynamic property and length expressions.
    ///
    /// # Returns
    ///
    /// `Ok((value, content_start_bit))`, where `content_start_bit` is the 0-based bit offset in
    /// `self.reader` at the start of the value content (after any length prefix and mandatory
    /// alignment).
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition`: If `lengthKind="pattern"` is used on a binary element
    ///   that is not `xs:hexBinary` with `ISO-8859-1` encoding (DFDL-12-088R), or if dynamic
    ///   property/length evaluation or binary bounds validation fails.
    /// - `DFDLErrorKind::Parse`: If alignment, prefix parsing, binary/text value decoding, or
    ///   `stringAsXml` well-formedness checking fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (String Properties and XML Checking)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Well-Formed XML Rules for `stringAsXml`)
    pub(crate) fn parse_simple_value_with_resolved_plan(
        &mut self,
        plan: &dfdl_sir::semantic::PhysicalCodecPlan,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<(DfdlValue, usize)> {
        // Ensure `wire_plan` points to the physical wire codec even if the caller passed `RepType`.
        let wire_plan = match plan {
            dfdl_sir::semantic::PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
            other => other,
        };
        // Resolve per-element dynamic overrides only when outer framing set an override, the element
        // is a text `xs:boolean` not yet statically validated (`R01`), or Semantic IR flagged
        // `HAS_SIMPLE_DYNAMIC_OVERRIDES`.
        let is_text_bool = simple_type == DfdlSimpleType::Boolean
            && term.framing.representation == Representation::Text;
        let tf_extras = is_text_bool
            .then(|| {
                term.text_format(self.core.schema)
                    .and_then(|t| t.static_extras.as_deref())
            })
            .flatten();
        let static_text_bool = is_text_bool
            && !self.core.fused_telemetry.force_general_exec
            && self.dynamic_overrides.is_empty()
            && !term
                .framing
                .dynamic_props
                .contains(dfdl_sir::semantic::DynamicPropertyKey::TextBooleanTrueRep)
            && !term
                .framing
                .dynamic_props
                .contains(dfdl_sir::semantic::DynamicPropertyKey::TextBooleanFalseRep)
            && !term
                .framing
                .dynamic_props
                .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding);
        // Preserve exact pre-payload SDE timing for statically invalid text booleans (`R01`).
        if static_text_bool {
            if let Some(err) = tf_extras.and_then(|e| e.static_bool_rep_error.as_ref()) {
                return Err(err.to_dfdl_error());
            }
        }
        let bool_needs_runtime_validation = is_text_bool
            && !(static_text_bool && tf_extras.is_some_and(|e| e.static_bool_rep_validated));
        let needs_dynamic_overrides = !self.dynamic_overrides.is_empty()
            || bool_needs_runtime_validation
            || self.core.schema.term_analysis(term.id).is_some_and(|a| {
                a.local_effects
                    .contains(dfdl_sir::semantic::EffectFlags::HAS_SIMPLE_DYNAMIC_OVERRIDES)
            });
        // Swap `self.dynamic_overrides` with the element-scoped overrides and hold the previous state
        // so it can be restored unconditionally regardless of whether decoding succeeds or fails.
        let prev_overrides_opt = if needs_dynamic_overrides {
            let overrides =
                self.resolve_simple_dynamic_overrides(term, simple_type, elem_name, builder)?;
            let prev = core::mem::take(&mut self.dynamic_overrides);
            self.dynamic_overrides = overrides;
            Some(prev)
        } else {
            None
        };
        // Use the wire plan's effective representation (`xs:string` -> Text, `xs:hexBinary` -> Binary).
        let rep = wire_plan.effective_representation();
        // Initialize `content_start_bit` prior to the closure; updated once length/alignment finish.
        let mut content_start_bit = self.reader.position().0;
        let val_res = (|| {
            // Evaluate runtime length (which also parses and consumes any `LengthKind::Prefixed` header).
            let dynamic_len =
                self.evaluate_length_property_for_term_rep(term, elem_name, builder, rep)?;
            // Text elements with `lengthKind="prefixed"` (excluding `repType` wrappers whose prefix
            // belongs to the representation type) must satisfy mandatory text encoding alignment
            // between the consumed prefix and the text content.
            if term.framing.length_kind == LengthKind::Prefixed
                && rep == Representation::Text
                && !term.has_rep_type()
            {
                let enc = self.eff_encoding_sir(term);
                self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
            }
            // Enforce DFDL-12-088R: `lengthKind="pattern"` on a binary representation is valid only
            // for `xs:hexBinary` encoded in `ISO-8859-1`.
            if term.framing.length_kind == LengthKind::Pattern && rep == Representation::Binary {
                let eff_enc = self.eff_encoding_ref_sir(term);
                let is_iso8859_hex = simple_type == DfdlSimpleType::HexBinary
                    && matches!(eff_enc, dfdl_core::encoding::EncodingKind::Iso8859_1);
                if !is_iso8859_hex {
                    let target_name = elem_name.unwrap_or("element");
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:lengthKind='pattern' requires ISO-8859-1 encoding for xs:hexBinary or representation='text' (DFDL-12-088R) on element '{}'",
                        target_name
                    );
                    return Err(
                        DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue, &msg)
                            .with_element_context(),
                    );
                }
            }
            // Record the exact 0-based start bit of the value payload after prefix/alignment advancement.
            content_start_bit = self.reader.position().0;
            // Dispatch to the physical binary or text decoder matching `rep`.
            match rep {
                Representation::Binary => {
                    // Attach element name context to runtime binary Schema Definition Errors
                    // (e.g. dynamic bit-length bounds violations) so schema authors can locate the element.
                    self.parse_binary_value_with_plan(wire_plan, simple_type, term, dynamic_len)
                        .map_err(|err| match elem_name {
                            Some(name)
                                if err.kind == DFDLErrorKind::SchemaDefinition
                                    && !err.has_element_context() =>
                            {
                                let msg = alloc::format!(
                                    "{} on element '{}'",
                                    err.message.as_str(),
                                    name
                                );
                                err.wrap_message(msg).with_element_context()
                            }
                            _ => err,
                        })
                }
                Representation::Text => self.parse_text_value_with_plan(
                    wire_plan,
                    simple_type,
                    term,
                    dynamic_len,
                    builder,
                    elem_name,
                ),
            }
        })();
        // Always restore the caller's prior `dynamic_overrides` before propagating `val_res?`.
        if let Some(prev_overrides) = prev_overrides_opt {
            self.dynamic_overrides = prev_overrides;
        }
        let val = val_res?;
        // Check whether `dfdlx:runtimeProperties="stringAsXml=true"` applies via the plan or validation metadata.
        let check_xml = match wire_plan {
            dfdl_sir::semantic::PhysicalCodecPlan::TextString { string_as_xml, .. } => {
                *string_as_xml
            }
            _ => term.validation().is_some_and(|v| v.string_as_xml),
        };
        // Validate decoded string values for XML well-formedness when `stringAsXml` is enabled.
        if check_xml {
            if let DfdlValue::String(ref s) = val {
                validate_string_as_xml(s, self.core.limits.max_nesting_depth)?;
            }
        }
        Ok((val, content_start_bit))
    }

    /// Evaluates and validates runtime DFDL property expressions for a simple element.
    ///
    /// Builds a scoped `DynamicPropOverrides` seeded with any `byte_order` and `encoding`
    /// already resolved by enclosing framing (`self.dynamic_overrides`), then conditionally
    /// evaluates and validates only the dynamic properties relevant to `term` and `simple_type`:
    ///
    /// - `dfdl:encoding` (and unsignaled UTF-16 / UTF-32 resolution using the effective byte order)
    /// - `dfdl:byteOrder` (guarded against `BigEndian` with `leastSignificantBitFirst`)
    /// - `dfdl:textBooleanTrueRep` and `dfdl:textBooleanFalseRep` (followed by full text boolean
    ///   rep validation via `validate_and_decode_text_boolean_reps`)
    /// - `dfdl:textStandardExponentRep` (for standard base-10 text `xs:float`/`xs:double`)
    /// - `dfdl:calendarLanguage` and `dfdl:calendarTimeZone` (for `Packed`, `Bcd`, and
    ///   `Ibm4690Packed` binary calendars)
    /// - `dfdl:binaryFloatRep` (for binary `xs:float`/`xs:double`)
    ///
    /// Evaluation order is significant: a dynamic `encoding` expression is evaluated before
    /// `needs_byte_order` is computed so unsignaled UTF names (`"UTF-16"`, `"UTF-32"`) trigger
    /// `byteOrder` resolution, and `byteOrder` is resolved before finalizing `EncodingKind`.
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` holding expression ASTs, namespace bindings, and
    ///   static fallback framing/format metadata.
    /// - `simple_type`: Target `DfdlSimpleType` used to gate type-specific property expressions.
    /// - `elem_name`: Optional element local name for XPath evaluation and diagnostics.
    /// - `builder`: Active `InfosetBuilder` providing already-parsed nodes to XPath expressions.
    ///
    /// # Returns
    ///
    /// `Ok(DynamicPropOverrides)` containing the resolved dynamic overrides for this simple
    /// element's decode step.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition`: If a dynamic `byteOrder` resolves to `bigEndian` under
    ///   `leastSignificantBitFirst`, if a dynamic `encoding` is unsupported or sub-byte, or if any
    ///   dynamic boolean, exponent, calendar, or float-rep property fails validation/parsing.
    /// - Propagates XPath evaluation errors from `evaluate_ast_at`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Property Scoping and Expressions)
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:byteOrder` and `dfdl:bitOrder`)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding` Expressions and Byte Order)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textStandardExponentRep`)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:textBooleanTrueRep` / `dfdl:textBooleanFalseRep`)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`dfdl:binaryFloatRep`)
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarLanguage` / `dfdl:calendarTimeZone`)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
    fn resolve_simple_dynamic_overrides(
        &mut self,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        builder: &dyn ParseInfosetSink,
    ) -> DFDLResult<super::super::DynamicPropOverrides> {
        // Carry forward any `byte_order` and `encoding` already established by outer framing checks;
        // simple-element-specific slots start empty so they are freshly scoped to this term.
        let mut overrides = super::super::DynamicPropOverrides {
            byte_order: self.dynamic_overrides.byte_order,
            encoding: self.dynamic_overrides.encoding,
            ..Default::default()
        };
        use dfdl_sir::semantic::DynamicPropertyKey;
        // Step 1: Probe dynamic `encoding` expression.
        let enc_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::Encoding);
        let enc_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::Encoding)
            .then(|| self.core.schema.term_expr_entry(term.id, enc_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_encoding = enc_entry.is_some();
        let dyn_encoding_opt = if needs_encoding && overrides.encoding.is_none() {
            if let Some(entry) = enc_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self.core.schema.term_origin_namespaces(term.id, enc_origin);
                    Some(self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        // Step 2: Determine whether `dfdl:byteOrder` must be evaluated (binary non-hex/string types
        // or prefixed-length elements inheriting binary byte order).
        let bo_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::ByteOrder);
        let bo_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::ByteOrder)
            .then(|| self.core.schema.term_expr_entry(term.id, bo_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_byte_order = (term.framing.representation == Representation::Binary
            && !matches!(
                simple_type,
                DfdlSimpleType::HexBinary | DfdlSimpleType::String
            )
            || term.prefixed_inherits_byte_order(self.core.schema))
            && bo_entry.is_some();
        // Step 3: Gate text-boolean and text-number dynamic properties by simple type and format plan.
        let tf = term.text_format(self.core.schema);
        let bt_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::TextBooleanTrueRep);
        let bt_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::TextBooleanTrueRep)
            .then(|| self.core.schema.term_expr_entry(term.id, bt_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_bool_true = simple_type == DfdlSimpleType::Boolean && bt_entry.is_some();
        let bf_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::TextBooleanFalseRep);
        let bf_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::TextBooleanFalseRep)
            .then(|| self.core.schema.term_expr_entry(term.id, bf_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_bool_false = simple_type == DfdlSimpleType::Boolean && bf_entry.is_some();
        let exp_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::TextStandardExponentRep);
        let exp_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::TextStandardExponentRep)
            .then(|| self.core.schema.term_expr_entry(term.id, exp_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_exp_rep = term.framing.representation == Representation::Text
            && tf.is_some_and(|t| {
                t.text_number_rep == TextNumberRep::Standard && t.text_standard_base == 10
            })
            && matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double)
            && exp_entry.is_some();
        // Step 4: Gate `calendarLanguage` and `calendarTimeZone` for packed/BCD binary calendar types.
        let cal = term.calendar_plan(self.core.schema);
        let is_packed_cal = term.framing.representation == Representation::Binary
            && matches!(
                simple_type,
                DfdlSimpleType::DateTime | DfdlSimpleType::Date | DfdlSimpleType::Time
            )
            && matches!(
                cal.map(|c| c.binary_rep),
                Some(
                    BinaryCalendarRep::Packed
                        | BinaryCalendarRep::Bcd
                        | BinaryCalendarRep::Ibm4690Packed
                )
            );
        let cal_lang_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::CalendarLanguage);
        let cal_lang_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::CalendarLanguage)
            .then(|| self.core.schema.term_expr_entry(term.id, cal_lang_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_bin_cal_lang = is_packed_cal && cal_lang_entry.is_some();
        let cal_tz_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::CalendarTimeZone);
        let cal_tz_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::CalendarTimeZone)
            .then(|| self.core.schema.term_expr_entry(term.id, cal_tz_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_bin_cal_tz = is_packed_cal && cal_tz_entry.is_some();
        // Step 5: Gate `binaryFloatRep` for binary floating-point elements.
        let bfr_origin = ExprOrigin::DynamicProperty(DynamicPropertyKey::BinaryFloatRep);
        let bfr_entry = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::BinaryFloatRep)
            .then(|| self.core.schema.term_expr_entry(term.id, bfr_origin))
            .flatten()
            .filter(|e| e.ast.is_some());
        let needs_binary_float_rep = term.framing.representation == Representation::Binary
            && matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double)
            && bfr_entry.is_some();

        // Evaluate `byteOrder` before finalizing `encoding` so unsignaled UTF-16/UTF-32 selects
        // the right endianness variant; reject `bigEndian` when `bitOrder` is LSB-first.
        if needs_byte_order && overrides.byte_order.is_none() {
            if let Some(entry) = bo_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self.core.schema.term_origin_namespaces(term.id, bo_origin);
                    let bo = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    let parsed_bo = dfdl_core::properties::parse_byte_order(&bo)?;
                    if term.framing.bit_order
                        == dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst
                        && parsed_bo == ByteOrder::BigEndian
                    {
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::RuntimeSde,
                            "Runtime Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
                        ));
                    }
                    overrides.byte_order = Some(parsed_bo);
                }
            }
        }
        // Finalize `encoding` from the evaluated dynamic encoding name.
        // Per GFD-R-P.240 §11 (pp. 79–80), `dfdl:byteOrder` never changes text encoding endianness.
        if needs_encoding && overrides.encoding.is_none() {
            if let Some(dyn_encoding) = dyn_encoding_opt {
                let parsed_kind = dfdl_core::encoding::EncodingKind::parse_name(&dyn_encoding)
                    .map_err(|_| {
                        let msg = alloc::format!(
                            "Runtime Schema Definition Error: Unsupported encoding: {}",
                            dyn_encoding
                        );
                        DFDLError::sde(dfdl_core::SdeKind::RuntimeSde, &msg)
                    })?;
                // Sub-byte encodings (e.g. 5-bit/7-bit packed character sets) cannot be selected dynamically.
                if parsed_kind.is_sub_byte() {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
                        dyn_encoding
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg));
                }
                overrides.encoding = Some(parsed_kind);
            }
        }
        // Evaluate dynamic `textBooleanTrueRep` expression when present on a boolean element.
        if needs_bool_true {
            if let Some(entry) = bt_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self.core.schema.term_origin_namespaces(term.id, bt_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    overrides.text_boolean_true_rep = Some(s);
                }
            }
        }
        // Evaluate dynamic `textBooleanFalseRep` expression when present on a boolean element.
        if needs_bool_false {
            if let Some(entry) = bf_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self.core.schema.term_origin_namespaces(term.id, bf_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    overrides.text_boolean_false_rep = Some(s);
                }
            }
        }
        // Validate text boolean representations against the effective encoding and framing rules
        // (skipping re-validation when lowering already validated static props, `R01`).
        if simple_type == DfdlSimpleType::Boolean
            && term.framing.representation == Representation::Text
        {
            let extras = tf.and_then(|t| t.static_extras.as_deref());
            let no_runtime_bool_overrides = overrides.text_boolean_true_rep.is_none()
                && overrides.text_boolean_false_rep.is_none()
                && overrides.encoding.is_none();
            if !self.core.fused_telemetry.force_general_exec && no_runtime_bool_overrides {
                if let Some(err) = extras.and_then(|e| e.static_bool_rep_error.as_ref()) {
                    return Err(err.to_dfdl_error());
                }
                if extras.is_some_and(|e| e.static_bool_rep_validated) {
                    // Already validated during lowering.
                } else {
                    let tr = tf.and_then(|t| t.text_boolean_true_rep.as_deref());
                    let fr = tf.and_then(|t| t.text_boolean_false_rep.as_deref());
                    let enc = self.core.schema.encoding(term.framing.encoding_id);
                    self.core.fused_telemetry.record_bool_revalidation();
                    let _ = dfdl_core::properties::entities::validate_and_decode_text_boolean_reps(
                        tr,
                        fr,
                        term.framing.ignore_case,
                        dfdl_sir::semantic::text_boolean_requires_equal_length_from_framing(
                            &term.framing,
                        ),
                        term.framing.length_units == LengthUnits::Characters,
                        enc,
                    )?;
                }
            } else {
                let tr = overrides
                    .text_boolean_true_rep
                    .as_deref()
                    .or_else(|| tf.and_then(|t| t.text_boolean_true_rep.as_deref()));
                let fr = overrides
                    .text_boolean_false_rep
                    .as_deref()
                    .or_else(|| tf.and_then(|t| t.text_boolean_false_rep.as_deref()));
                let enc = overrides
                    .encoding
                    .as_ref()
                    .unwrap_or_else(|| self.core.schema.encoding(term.framing.encoding_id));
                self.core.fused_telemetry.record_bool_revalidation();
                let _ = dfdl_core::properties::entities::validate_and_decode_text_boolean_reps(
                    tr,
                    fr,
                    term.framing.ignore_case,
                    dfdl_sir::semantic::text_boolean_requires_equal_length_from_framing(
                        &term.framing,
                    ),
                    term.framing.length_units == LengthUnits::Characters,
                    enc,
                )?;
            }
        }
        // Evaluate and DFDL-entity-decode dynamic `textStandardExponentRep`.
        if needs_exp_rep {
            if let Some(entry) = exp_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self.core.schema.term_origin_namespaces(term.id, exp_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    let decoded =
                        dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardExponentRep",
                            &s,
                            false,
                        )?;
                    overrides.text_standard_exponent_rep = Some(decoded);
                }
            }
        }
        // Evaluate and syntax-validate dynamic `calendarLanguage` for packed/BCD binary calendars.
        if needs_bin_cal_lang {
            if let Some(entry) = cal_lang_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self
                        .core
                        .schema
                        .term_origin_namespaces(term.id, cal_lang_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    crate::calendar::validate_calendar_language_syntax(&s)?;
                    overrides.calendar_language = Some(s);
                }
            }
        }
        // Evaluate and validate dynamic `calendarTimeZone` for packed/BCD binary calendars.
        if needs_bin_cal_tz {
            if let Some(entry) = cal_tz_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self
                        .core
                        .schema
                        .term_origin_namespaces(term.id, cal_tz_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    crate::calendar::validate_calendar_time_zone(&s)?;
                    overrides.calendar_time_zone = Some(s);
                }
            }
        }
        // Evaluate and parse dynamic `binaryFloatRep` (`ieee` or `ibm390Hex`) for binary floats.
        if needs_binary_float_rep {
            if let Some(entry) = bfr_entry {
                if let Some(ast) = entry.ast.as_ref() {
                    let ns = self.core.schema.term_origin_namespaces(term.id, bfr_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    overrides.binary_float_rep =
                        Some(dfdl_sir::common::parse_binary_float_rep(&s)?);
                }
            }
        }
        Ok(overrides)
    }
}
