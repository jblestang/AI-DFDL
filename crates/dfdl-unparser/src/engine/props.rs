//! Effective property, encoding, byte-order, override, and expression evaluation on [`UnparserEngine`].

extern crate alloc;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{
    ExprOrigin, SemanticTerm,
};
use dfdl_sir::types::{LengthKind, NodeId, TextPadKind, Utf16Width};
use crate::{fill_byte_value_sir, value_into_string, MeasureStrip, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Returns the effective `dfdl:lengthKind` for `term`, applying any active `MeasureStrip`.
    ///
    /// Under `MeasureStrip::Text { keep_len: false }`, forces `LengthKind::Delimited` so
    /// text length measurement excludes fixed-field padding. Under `MeasureStrip::HexBinary`,
    /// downgrades `Explicit` to `Implicit` so `xs:hexBinary` value length excludes trailing fill.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` whose `length_kind` is queried.
    ///
    /// # Returns
    ///
    /// Effective `LengthKind` governing measurement or unparsing of `term`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind`)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
    #[inline]
    pub(crate) fn eff_length_kind(&self, term: &SemanticTerm) -> LengthKind {
        match self.control.measure_strip {
            MeasureStrip::None | MeasureStrip::Text { keep_len: true } => term.framing.length_kind,
            MeasureStrip::Text { keep_len: false } => LengthKind::Delimited,
            MeasureStrip::HexBinary => {
                if term.framing.length_kind == LengthKind::Explicit {
                    LengthKind::Implicit
                } else {
                    term.framing.length_kind
                }
            }
        }
    }

    /// Returns the effective `dfdl:textPadKind` for `term`, applying any active `MeasureStrip`.
    ///
    /// Suppresses `TextPadKind::PadChar` to `TextPadKind::None` whenever `MeasureStrip::Text`
    /// is active so `dfdl:valueLength` ignores text pad characters.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` whose `text_pad_kind` is queried.
    ///
    /// # Returns
    ///
    /// `TextPadKind::None` when measuring text value length, otherwise `term.framing.text_pad_kind`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textPadKind`)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
    #[inline]
    pub(crate) fn eff_text_pad_kind(&self, term: &SemanticTerm) -> TextPadKind {
        match self.control.measure_strip {
            MeasureStrip::Text { .. } => TextPadKind::None,
            MeasureStrip::None | MeasureStrip::HexBinary => term.framing.text_pad_kind,
        }
    }

    /// Returns the effective static `dfdl:length` constant for `term`, applying any `MeasureStrip`.
    ///
    /// Cleared to `None` under `MeasureStrip::Text { keep_len: false }` and `MeasureStrip::HexBinary`;
    /// preserved when `MeasureStrip::Text { keep_len: true }` (string truncation applies).
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` whose static `explicit_length` is queried.
    ///
    /// # Returns
    ///
    /// Static explicit length constant if unstripped, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
    #[inline]
    pub(crate) fn eff_explicit_length_const(&self, term: &SemanticTerm) -> Option<usize> {
        match self.control.measure_strip {
            MeasureStrip::Text { keep_len: false } | MeasureStrip::HexBinary => None,
            MeasureStrip::None | MeasureStrip::Text { keep_len: true } => {
                term.framing.explicit_length
            }
        }
    }

    /// Returns the effective `xs:minLength` facet for `term`, honoring `MeasureStrip::HexBinary`.
    ///
    /// Cleared to `None` under `MeasureStrip::HexBinary` so `dfdl:valueLength` measures the
    /// raw octet count without `minLength` zero-padding.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` whose `minLength` facet is queried.
    ///
    /// # Returns
    ///
    /// Effective `minLength` facet in characters/bytes, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
    #[inline]
    pub(crate) fn eff_facets_min_length(&self, term: &SemanticTerm) -> Option<usize> {
        match self.control.measure_strip {
            MeasureStrip::HexBinary => None,
            _ => term.facets().and_then(|f| f.min_length),
        }
    }

    /// Returns the effective `xs:length` facet for `term`, honoring `MeasureStrip::HexBinary`.
    ///
    /// Cleared to `None` under `MeasureStrip::HexBinary` so `dfdl:valueLength` measures the
    /// raw octet count without fixed `xs:length` padding.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` whose `length` facet is queried.
    ///
    /// # Returns
    ///
    /// Effective `xs:length` facet in characters/bytes, or `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
    #[inline]
    pub(crate) fn eff_facets_length(&self, term: &SemanticTerm) -> Option<usize> {
        match self.control.measure_strip {
            MeasureStrip::HexBinary => None,
            _ => term.facets().and_then(|f| f.length),
        }
    }

    /// Returns the effective `xs:maxLength` facet for `term`, if declared in the schema.
    ///
    /// Note that `maxLength` is never stripped by `MeasureStrip`, because truncation to
    /// `maxLength` affects the logical/value representation itself.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` whose `maxLength` facet is queried.
    ///
    /// # Returns
    ///
    /// Declared `xs:maxLength` facet value, or `None` if unbounded.
    #[inline]
    pub(crate) fn eff_facets_max_length(&self, term: &SemanticTerm) -> Option<usize> {
        term.facets().and_then(|f| f.max_length)
    }

    /// Returns `true` when `term` declares `dfdl:outputValueCalc`.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` to inspect.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[inline]
    #[must_use]
    pub(crate) fn has_ovc(&self, term: &SemanticTerm) -> bool {
        term.has_ovc()
    }

    /// Returns `true` when `term` declares `dfdl:inputValueCalc`.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` to inspect.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    #[inline]
    #[must_use]
    pub(crate) fn has_ivc(&self, term: &SemanticTerm) -> bool {
        term.has_ivc()
    }

    /// Evaluates a dynamic DFDL string property from SIR `ExprOrigin::DynamicProperty` if present,
    /// otherwise borrows `static_val` without allocation.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` owning the property.
    /// * `prop_name` - DFDL property name key (e.g., `"textStandardDecimalSeparator"`).
    /// * `static_val` - Pre-compiled static string literal fallback when no expression exists.
    ///
    /// # Returns
    ///
    /// `Ok(Some(Cow::Owned(_)))` when a dynamic expression evaluated,
    /// `Ok(Some(Cow::Borrowed(_)))` when `static_val` is `Some`, or `Ok(None)` if unset.
    ///
    /// # Errors
    ///
    /// Propagates expression context construction or XPath evaluation failures.
    pub(crate) fn eval_sir_string_prop_opt<'p>(
        &mut self,
        term: &SemanticTerm,
        prop_key: dfdl_sir::semantic::DynamicPropertyKey,
        static_val: Option<&'p str>,
    ) -> DFDLResult<Option<alloc::borrow::Cow<'p, str>>> {
        if !self.core.fused_telemetry.force_general_exec
            && !term.framing.dynamic_props.contains(prop_key)
        {
            return Ok(static_val.map(alloc::borrow::Cow::Borrowed));
        }
        let origin = ExprOrigin::DynamicProperty(prop_key);
        if let Some(entry) = self.core.schema.term_expr_entry(term.id, origin) {
            if !self.core.fused_telemetry.force_general_exec {
                if let Some(dfdl_sir::semantic::BoundExprOp::Literal(ref lit)) = entry.bound_op {
                    return Ok(Some(alloc::borrow::Cow::Owned(value_into_string(
                        lit.clone(),
                    ))));
                }
            }
            if entry.ast.is_some() {
                let schema = self.core.schema;
                let force_general = self.core.fused_telemetry.force_general_exec;
                // Construct expression context only requesting full `current_path` when SIR requires it (`M02`).
                let mut ctx = self.try_make_expr_context_opt(entry.needs_infoset_doc)?;
                ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, origin);
                let val = dfdl_expression::eval_compiled_expr(entry, &mut ctx, force_general)?;
                return Ok(Some(alloc::borrow::Cow::Owned(value_into_string(val))));
            }
        }
        // Static literal property: zero-copy borrow.
        Ok(static_val.map(alloc::borrow::Cow::Borrowed))
    }

    /// Evaluates a compiled term expression via `term_expr_entry` (no deferred-error check),
    /// using precompiled `needs_infoset_doc` and origin-scoped XML namespaces (`M02`).
    #[inline]
    pub(crate) fn eval_term_expr_opt(
        &mut self,
        term_id: NodeId,
        origin: ExprOrigin,
    ) -> DFDLResult<Option<DfdlValue>> {
        let Some((ast, needs_doc)) = self
            .core
            .schema
            .term_expr_entry(term_id, origin)
            .and_then(|e| e.ast.as_ref().map(|a| (a, e.needs_infoset_doc)))
        else {
            return Ok(None);
        };
        let schema = self.core.schema;
        let mut ctx = self.try_make_expr_context_opt(needs_doc)?;
        ctx.in_scope_namespaces = schema.term_origin_namespaces(term_id, origin);
        dfdl_expression::eval_expr(ast, &mut ctx).map(Some)
    }

    /// Resolves and evaluates a compiled term expression via `resolve_term_expr` (surfacing
    /// deferred lowering-time SDEs), using precompiled `needs_infoset_doc` and origin namespaces.
    #[inline]
    pub(crate) fn resolve_and_eval_term_expr_opt(
        &mut self,
        term_id: NodeId,
        origin: ExprOrigin,
    ) -> DFDLResult<Option<DfdlValue>> {
        let Some((ast, needs_doc)) = self
            .core
            .schema
            .resolve_term_expr(term_id, origin)?
            .and_then(|e| e.ast.as_ref().map(|a| (a, e.needs_infoset_doc)))
        else {
            return Ok(None);
        };
        let schema = self.core.schema;
        let mut ctx = self.try_make_expr_context_opt(needs_doc)?;
        ctx.in_scope_namespaces = schema.term_origin_namespaces(term_id, origin);
        dfdl_expression::eval_expr(ast, &mut ctx).map(Some)
    }

    /// Returns `true` when an element's serialized bit width is strictly independent of its scalar value.
    ///
    /// Used during `dfdl:contentLength` / `dfdl:valueLength` measurement (`measuring_length = true`)
    /// to decide whether an `dfdl:outputValueCalc` element whose forward dependencies are not yet
    /// bound can safely emit a default-valued placeholder of identical bit length.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` being measured.
    /// * `eff_enc` - Effective `EncodingKind` resolved for `term`.
    ///
    /// # Returns
    ///
    /// `true` for fixed-bit-width explicit elements (excluding variable-width character encodings,
    /// `xs:hexBinary` in `characters` units, text calendar types, and formatted text numbers) and
    /// fixed-width binary implicit scalar primitives.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties)
    /// - [DFDL 1.0 §17.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc` forward references)
    pub(crate) fn has_value_independent_bit_width(
        &self,
        term: &SemanticTerm,
        eff_enc: &dfdl_core::encoding::EncodingKind,
    ) -> bool {
        use dfdl_sir::semantic::StaticLengthFlags;
        // O(1) read of precomputed `TermAnalysis::static_length_flags` combined with dynamic
        // `MeasureStrip` and effective runtime encoding (`M07`).
        let flags = term.analysis.static_length_flags;
        match self.control.measure_strip {
            MeasureStrip::Text { keep_len: false } => false,
            MeasureStrip::HexBinary => {
                matches!(
                    term.framing.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit
                ) && flags.contains(StaticLengthFlags::IMPLICIT_BINARY_FIXED_WIDTH)
            }
            MeasureStrip::None | MeasureStrip::Text { keep_len: true } => {
                if flags.contains(StaticLengthFlags::IMPLICIT_VALUE_INDEPENDENT)
                    || flags.contains(StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_STATIC_ENC)
                {
                    true
                } else if flags
                    .contains(StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_IF_FIXED_CHAR_ENC)
                {
                    !eff_enc.is_variable_width()
                        && !(eff_enc.is_utf16() && term.framing.utf16_width == Utf16Width::Variable)
                } else {
                    false
                }
            }
        }
    }

    /// Returns a borrowed reference to the effective character encoding for `term`,
    /// preferring `dynamic_overrides.encoding` without cloning.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` providing the static `encoding_id` fallback.
    ///
    /// # Returns
    ///
    /// Borrowed `&EncodingKind` from `dynamic_overrides` if active, else from `self.core.schema`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding`)
    #[inline]
    pub(crate) fn eff_encoding_ref<'r>(
        &'r self,
        term: &SemanticTerm,
    ) -> &'r dfdl_core::encoding::EncodingKind {
        self.dynamic_overrides
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.core.schema.encoding(term.framing.encoding_id))
    }

    /// Returns the effective `EncodingKind` by value for `term`, applying any dynamic override.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` providing the static encoding fallback.
    ///
    /// # Returns
    ///
    /// Copied `EncodingKind` active for `term`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding`)
    #[inline]
    pub(crate) fn eff_encoding(&self, term: &SemanticTerm) -> dfdl_core::encoding::EncodingKind {
        *self.eff_encoding_ref(term)
    }

    /// Returns the effective sub-byte character bit width (e.g., 5/6/7-bit packed encodings)
    /// for `term`, consulting `dynamic_overrides.encoding` first when present.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` providing the precomputed `encoding_char_bits`.
    ///
    /// # Returns
    ///
    /// `Some(bits)` for sub-byte character encodings, or `None` for byte-aligned encodings.
    #[inline]
    pub(crate) fn eff_encoding_char_bits(&self, term: &SemanticTerm) -> Option<usize> {
        match self.dynamic_overrides.encoding {
            Some(ref enc) => enc.char_bits(),
            None => term.framing.encoding_char_bits.map(usize::from),
        }
    }

    /// Returns the effective `ByteOrder` for `term`, preferring `dynamic_overrides.byte_order`
    /// when evaluated from a runtime `dfdl:byteOrder` expression.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled `SemanticTerm` providing the static `byte_order` fallback.
    ///
    /// # Returns
    ///
    /// Active `ByteOrder` (`BigEndian` or `LittleEndian`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:byteOrder`)
    #[inline]
    pub(crate) fn eff_byte_order(&self, term: &SemanticTerm) -> dfdl_core::io::traits::ByteOrder {
        self.dynamic_overrides
            .byte_order
            .unwrap_or(term.framing.byte_order)
    }

    /// Evaluates dynamic `dfdl:byteOrder`, `dfdl:encoding` (including unsignaled UTF-16/UTF-32),
    /// and runtime `dfdl:fillByte` character re-encoding for `term`.
    ///
    /// Populates `self.dynamic_overrides` so downstream framing, delimiter, and payload
    /// unparsers observe consistent runtime properties without cloning schema metadata.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` whose dynamic expressions are inspected.
    /// * `reads_byte_order` - `true` when `term` is a binary numeric/boolean element that
    ///   directly consumes `dfdl:byteOrder`; expressions are also evaluated when `term` uses
    ///   unsignaled UTF-16/UTF-32 or a prefixed length inheriting `byteOrder`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on:
    /// - `byteOrder="bigEndian"` combined with `bitOrder="leastSignificantBitFirst"` (§11.3).
    /// - Unsupported or sub-byte dynamic `dfdl:encoding` expression values (§11.1).
    /// - A character `dfdl:fillByte` that cannot be mapped or takes >1 byte in the dynamic encoding (§12.1).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding` and unsignaled UTF-16/UTF-32)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:byteOrder`)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder` vs `byteOrder`)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`dfdl:fillByte` encoding constraints)
    pub(crate) fn evaluate_unparse_dynamic_bo_enc(
        &mut self,
        term: &SemanticTerm,
        reads_byte_order: bool,
    ) -> DFDLResult<()> {
        let schema = self.core.schema;
        let res = dfdl_kernel::shared::runtime::evaluate_dynamic_bo_enc_core(
            schema,
            term,
            reads_byte_order,
            true,
            |_origin, ast, needs_doc, ns| {
                let mut ctx = self.try_make_expr_context_opt(needs_doc)?;
                ctx.in_scope_namespaces = ns;
                let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
                Ok(value_into_string(val))
            },
        )?;
        if let Some(bo) = res.byte_order {
            self.dynamic_overrides.byte_order = Some(bo);
        }
        if let Some(fb) = res.fill_byte {
            self.dynamic_overrides.fill_byte = Some(fb);
        }
        if let Some(enc) = res.encoding {
            self.dynamic_overrides.encoding = Some(enc);
        }
        Ok(())
    }

    /// Returns the effective `dfdl:fillByte` octet as a `u64` (in `0..=255`) for padding emission.
    ///
    /// Uses `dynamic_overrides.fill_byte` when re-encoded under a dynamic `dfdl:encoding`,
    /// otherwise delegates to `fill_byte_value_sir`.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` owning the `dfdl:fillByte` property.
    ///
    /// # Errors
    ///
    /// Propagates entity-decoding or encoding errors from `fill_byte_value_sir`.
    #[inline]
    pub(crate) fn eff_fill_byte_value(&self, term: &SemanticTerm) -> DFDLResult<u64> {
        if let Some(b) = self.dynamic_overrides.fill_byte {
            Ok(u64::from(b))
        } else {
            fill_byte_value_sir(self.core.schema, term)
        }
    }

}
