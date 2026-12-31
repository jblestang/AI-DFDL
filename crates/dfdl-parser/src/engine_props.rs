//! Effective property resolution, dynamic overrides, delimiter scopes, and expression context
//! helpers on [`ParserEngine`].

extern crate alloc;
use alloc::string::String;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::ParseInfosetSink;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::NodeId;

use crate::ParserEngine;

impl<'a> ParserEngine<'a> {
    pub(crate) fn eff_byte_order_sir(
        &self,
        term: &SemanticTerm,
    ) -> dfdl_core::io::traits::ByteOrder {
        self.dynamic_overrides
            .byte_order
            .unwrap_or(term.framing.byte_order)
    }

    /// Returns the effective `dfdl:binaryFloatRep` for `term`, applying any sparse expression override.
    ///
    /// Falls back to `term.binary_format` in `self.core.schema`, or `BinaryFloatRep::default()` (`ieee`)
    /// when the term carries no binary format plan.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being parsed.
    ///
    /// # Returns
    ///
    /// Effective `BinaryFloatRep` representation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    #[inline]
    pub(crate) fn eff_binary_float_rep_sir(
        &self,
        term: &SemanticTerm,
    ) -> dfdl_sir::types::BinaryFloatRep {
        self.dynamic_overrides.binary_float_rep.unwrap_or_else(|| {
            term.binary_format(self.core.schema)
                .map_or_else(Default::default, |b| b.binary_float_rep)
        })
    }

    /// Borrows the effective character encoding for `term`, applying any sparse expression override.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` providing the static `encoding_id` fallback.
    ///
    /// # Returns
    ///
    /// Borrowed `EncodingKind` without copying when only needed by reference.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding)
    #[inline]
    pub(crate) fn eff_encoding_ref_sir<'r>(
        &'r self,
        term: &SemanticTerm,
    ) -> &'r dfdl_core::encoding::EncodingKind {
        self.dynamic_overrides
            .encoding_or_term(self.core.schema, term)
    }

    /// Returns the effective character encoding by value for `term`, applying any sparse override.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being parsed.
    ///
    /// # Returns
    ///
    /// Copied `EncodingKind` value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding)
    #[inline]
    pub(crate) fn eff_encoding_sir(
        &self,
        term: &SemanticTerm,
    ) -> dfdl_core::encoding::EncodingKind {
        *self.eff_encoding_ref_sir(term)
    }

    /// Returns the effective sub-byte character bit width for `term`, if its encoding is sub-byte.
    ///
    /// Returns `None` for byte-aligned encodings (8-bit, 16-bit, 32-bit, or variable-width UTF-8).
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being parsed.
    ///
    /// # Returns
    ///
    /// `Some(bits)` (e.g., `Some(7)` for 7-bit packed ASCII) or `None` for byte-unit encodings.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding)
    #[inline]
    pub(crate) fn eff_encoding_char_bits_sir(&self, term: &SemanticTerm) -> Option<usize> {
        // Dynamic encodings are restricted to byte-sized code units, so `char_bits()` will be `None`.
        match self.dynamic_overrides.encoding {
            Some(ref enc) => enc.char_bits(),
            None => term.framing.encoding_char_bits.map(usize::from),
        }
    }

    /// Returns the effective encoding code-unit width in bits for `term` (e.g. `8`, `16`, or `32`).
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being parsed.
    ///
    /// # Returns
    ///
    /// Code-unit size in bits.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    #[inline]
    pub(crate) fn eff_encoding_unit_bits_sir(&self, term: &SemanticTerm) -> usize {
        match self.dynamic_overrides.encoding {
            Some(ref enc) => enc.unit_bits(),
            None => usize::from(term.framing.encoding_unit_bits),
        }
    }

    /// Returns the effective character width in bits (`char_bits` for sub-byte, else `unit_bits`) for `term`.
    ///
    /// Used when converting character counts or character lengths into bit counts.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` being parsed.
    ///
    /// # Returns
    ///
    /// Width of one character/code-unit in bits.
    #[inline]
    pub(crate) fn eff_encoding_char_width_bits_sir(&self, term: &SemanticTerm) -> usize {
        self.eff_encoding_char_bits_sir(term)
            .unwrap_or_else(|| self.eff_encoding_unit_bits_sir(term))
    }

    /// Returns the effective `dfdl:textBooleanTrueRep` for `term`, checking sparse dynamic overrides first.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` providing the static `text_format` fallback.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if configured statically or via expression; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Booleans)
    #[inline]
    pub(crate) fn eff_bool_true_rep_sir<'p>(&'p self, term: &'p SemanticTerm) -> Option<&'p str> {
        self.dynamic_overrides
            .text_boolean_true_rep
            .as_deref()
            .or_else(|| {
                term.text_format(self.core.schema)
                    .and_then(|tf| tf.text_boolean_true_rep.as_deref())
            })
    }

    /// Returns the effective `dfdl:textBooleanFalseRep` for `term`, checking sparse dynamic overrides first.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` providing the static `text_format` fallback.
    ///
    /// # Returns
    ///
    /// `Some(&str)` if configured statically or via expression; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Booleans)
    #[inline]
    pub(crate) fn eff_bool_false_rep_sir<'p>(&'p self, term: &'p SemanticTerm) -> Option<&'p str> {
        self.dynamic_overrides
            .text_boolean_false_rep
            .as_deref()
            .or_else(|| {
                term.text_format(self.core.schema)
                    .and_then(|tf| tf.text_boolean_false_rep.as_deref())
            })
    }

    /// Returns the effective `dfdl:textStandardExponentRep` for `term`, checking sparse dynamic overrides first.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` providing the static `text_format` fallback.
    ///
    /// # Returns
    ///
    /// `Some(&str)` exponent marker string if configured; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Numbers)
    #[inline]
    pub(crate) fn eff_exponent_rep_sir<'p>(&'p self, term: &'p SemanticTerm) -> Option<&'p str> {
        self.dynamic_overrides
            .text_standard_exponent_rep
            .as_deref()
            .or_else(|| {
                term.text_format(self.core.schema)
                    .and_then(|tf| tf.text_standard_exponent_rep.as_deref())
            })
    }

    /// Evaluates a dynamic DFDL string property from SIR `ExprOrigin::DynamicProperty(prop_key)`
    /// if present, otherwise borrows `static_val` without allocation.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` whose expression table is queried.
    /// * `prop_key` - Typed [`dfdl_sir::semantic::DynamicPropertyKey`].
    /// * `static_val` - Pre-lowered static property value used when no dynamic expression exists.
    /// * `builder` - Current `InfosetBuilder` supplying context for relative XPath paths.
    /// * `elem_name` - Optional name of the active element for relative path resolution.
    ///
    /// # Returns
    ///
    /// `Ok(Some(Cow::Owned(..)))` when evaluated from an expression, `Ok(Some(Cow::Borrowed(..)))`
    /// when static, or `Ok(None)` when neither exists.
    ///
    /// # Errors
    ///
    /// Propagates any XPath evaluation or type conversion error from `evaluate_ast_at`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
    pub(crate) fn eval_sir_string_prop_opt<'p>(
        &mut self,
        term: &SemanticTerm,
        prop_key: dfdl_sir::semantic::DynamicPropertyKey,
        static_val: Option<&'p str>,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<Option<alloc::borrow::Cow<'p, str>>> {
        // O(1) bitmask fast exit for static properties (unless forced general eval is active).
        if !self.core.fused_telemetry.force_general_exec
            && !term.framing.dynamic_props.contains(prop_key)
        {
            return Ok(static_val.map(alloc::borrow::Cow::Borrowed));
        }
        // Evaluate compiled expression entry if this property was authored as `{ ... }`.
        if let Some(evaluated) = self.eval_dynamic_prop_str(term, prop_key, builder, elem_name)? {
            return Ok(Some(alloc::borrow::Cow::Owned(evaluated)));
        }
        // Otherwise borrow the static schema string directly with zero heap allocation.
        Ok(static_val.map(alloc::borrow::Cow::Borrowed))
    }

    /// Evaluates dynamic `dfdl:byteOrder` and `dfdl:encoding` expressions on `term` from SIR metadata.
    ///
    /// Enforces GFD-R-P.240 §11 and §11.3 rules:
    /// - Skips all work immediately if `schema.capabilities().has_dynamic_bo_enc_or_unsignaled_utf()` is false.
    /// - Evaluates `byteOrder` only when `reads_byte_order` is true or a prefixed length inherits binary byte order.
    /// - Rejects `bigEndian` paired with `leastSignificantBitFirst` (`DFDLErrorKind::SchemaDefinition`).
    /// - Rejects unsupported or sub-byte dynamic encodings (`DFDLErrorKind::SchemaDefinition`).
    /// - Updates both `self.dynamic_overrides` and `self.delim_encoding`.
    /// - Per GFD-R-P.240 §11 (pp. 79–80), `dfdl:byteOrder` never affects text encodings.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm`.
    /// * `builder` - Current `InfosetBuilder` for XPath context resolution.
    /// * `elem_name` - Optional element name for relative XPath path resolution.
    /// * `reads_byte_order` - `true` when the term's representation itself consumes `byteOrder`
    ///   (e.g., binary integers/floats).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on invalid `byteOrder` / `bitOrder` combinations,
    /// unknown encoding names, or sub-byte dynamic encodings; propagates XPath evaluation errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:encoding`, `dfdl:byteOrder`)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Character encoding errors)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Interaction of `bitOrder` and `byteOrder`)
    pub(crate) fn evaluate_dynamic_bo_enc_sir(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
        reads_byte_order: bool,
    ) -> DFDLResult<()> {
        let schema = self.core.schema;
        let res = dfdl_kernel::shared::runtime::evaluate_dynamic_bo_enc_core(
            schema,
            term,
            reads_byte_order,
            false,
            |_origin, ast, needs_doc, ns| {
                self.evaluate_ast_at(ast, needs_doc, builder, elem_name, Some(ns))
            },
        )?;
        if let Some(bo) = res.byte_order {
            self.dynamic_overrides.byte_order = Some(bo);
        }
        if let Some(enc) = res.encoding {
            self.delim_scope.encoding = enc;
            self.dynamic_overrides.encoding = Some(enc);
        }
        Ok(())
    }

    /// Pushes an in-scope delimiter paired with its case sensitivity and encoding.
    ///
    /// Empty delimiter strings are ignored as no-ops because an empty delimiter cannot delimit
    /// scanned content.
    ///
    /// # Arguments
    ///
    /// * `text` - Raw DFDL delimiter literal (whitespace-separated list of delimiter alternatives).
    /// * `ignore_case` - `true` when `dfdl:ignoreCase="yes"` applies to this delimiter.
    /// * `encoding` - Character encoding used to decode/match `text` against the bitstream.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Delimiters)
    pub(crate) fn push_in_scope_delimiter(
        &mut self,
        text: String,
        ignore_case: bool,
        encoding: dfdl_core::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        if !text.is_empty() {
            let compiled = self
                .core
                .schema
                .compiled_delim_by_raw(&text, &encoding)
                .cloned()
                .or_else(|| {
                    dfdl_sir::semantic::CompiledDelimiter::compile(&text, &encoding)
                        .map(alloc::sync::Arc::new)
                });
            dfdl_core::util::try_push(
                &mut self.delim_scope.in_scope_delimiters,
                dfdl_sir::semantic::InScopeDelimiter::with_compiled(
                    text,
                    ignore_case,
                    encoding,
                    compiled,
                ),
            )?;
        }
        Ok(())
    }

    /// Pushes an in-scope terminator and mirrors it into `in_scope_delimiters` while compiling once.
    ///
    /// Mirroring ensures `lengthKind="delimited"` scans inside the terminated group/element stop
    /// at the enclosing terminator without compiling the delimiter matcher twice.
    /// Capacity is reserved atomically on both stacks before pushing so OOM leaves both stacks
    /// symmetric and unchanged.
    ///
    /// # Arguments
    ///
    /// * `text` - Raw DFDL terminator string; empty strings are ignored.
    /// * `ignore_case` - `true` when `dfdl:ignoreCase="yes"` applies.
    /// * `encoding` - Character encoding of the terminator's defining term.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Delimiters)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties Common to Delimiters)
    pub(crate) fn push_in_scope_terminator_and_delimiter(
        &mut self,
        text: String,
        ignore_case: bool,
        encoding: dfdl_core::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        // Reuse the SIR-interned `Arc<CompiledDelimiter>` when static (`P1`); compile only on miss.
        let compiled = self
            .core
            .schema
            .compiled_delim_by_raw(&text, &encoding)
            .cloned()
            .or_else(|| {
                dfdl_sir::semantic::CompiledDelimiter::compile(&text, &encoding)
                    .map(alloc::sync::Arc::new)
            });
        let delim_entry = dfdl_sir::semantic::InScopeDelimiter::with_compiled(
            text,
            ignore_case,
            encoding,
            compiled,
        );
        let term_entry = dfdl_sir::semantic::InScopeDelimiter {
            text: delim_entry.text.clone(),
            ignore_case,
            mirrored_in_delimiters: true,
            encoding: delim_entry.encoding,
            compiled: delim_entry.compiled.clone(),
        };
        // Reserve capacity on BOTH stacks before mutating either so OOM keeps them symmetric.
        self.delim_scope
            .in_scope_terminators
            .try_reserve(1)
            .map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: out of memory pushing in-scope terminator",
                )
            })?;
        self.delim_scope
            .in_scope_delimiters
            .try_reserve(1)
            .map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: out of memory pushing mirrored in-scope delimiter",
                )
            })?;
        self.delim_scope.in_scope_terminators.push(term_entry);
        self.delim_scope.in_scope_delimiters.push(delim_entry);
        Ok(())
    }

    /// Pushes an in-scope terminator paired with its case sensitivity and encoding (test-only).
    ///
    /// # Arguments
    ///
    /// * `text` - Raw DFDL terminator string; empty strings are ignored.
    /// * `ignore_case` - `true` when matching is case-insensitive.
    /// * `encoding` - Character encoding used for matching.
    #[cfg(test)]
    pub(crate) fn push_in_scope_terminator(
        &mut self,
        text: String,
        ignore_case: bool,
        encoding: dfdl_core::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        if !text.is_empty() {
            dfdl_core::util::try_push(
                &mut self.delim_scope.in_scope_terminators,
                dfdl_sir::semantic::InScopeDelimiter::new(text, ignore_case, encoding),
            )?;
        }
        Ok(())
    }

    /// Peeks whether the given in-scope delimiter matches at the current bitstream position,
    /// respecting its defined case sensitivity and character encoding (test-only).
    ///
    /// Does not advance `self.reader`.
    ///
    /// # Arguments
    ///
    /// * `delim` - Compiled or literal `InScopeDelimiter` entry to test at the cursor.
    ///
    /// # Returns
    ///
    /// `true` if `delim` matches at the current bitstream offset; `false` otherwise.
    #[cfg(test)]
    pub(crate) fn peek_in_scope_delimiter(
        &mut self,
        delim: &dfdl_sir::semantic::InScopeDelimiter,
    ) -> bool {
        // Dispatch to precompiled automaton when available, else fallback to literal matcher.
        match delim.compiled {
            Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                compiled,
            )
            .is_some(),
            None => Self::peek_literal_delimiter_bits_on(
                self.reader,
                &delim.encoding,
                delim.ignore_case,
                &delim.text,
            )
            .is_some(),
        }
    }

    /// Performs Mandatory Text Alignment to encoding unit boundary bits by skipping
    /// `0` to `align_bits - 1` fill bits.
    ///
    /// Alignment is measured relative to the active `InPlace` layer origin via
    /// `alignment_bit_position()`.
    ///
    /// # Arguments
    ///
    /// * `encoding` - Effective character encoding whose `mandatory_alignment_bits()` defines the boundary.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` (insufficient bits) if skipping alignment fill hits EOF.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    pub(crate) fn align_mandatory_text(
        &mut self,
        encoding: &dfdl_core::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        let align_bits = encoding.mandatory_alignment_bits();
        // Sub-byte encodings (align_bits == 1) need no mandatory alignment skip.
        if align_bits > 1 {
            let bit_pos = self.alignment_bit_position();
            let rem = bit_pos.checked_rem(align_bits).unwrap_or(0);
            if rem != 0 {
                let skip = align_bits.saturating_sub(rem);
                self.reader.skip_bits(skip)?;
            }
        }
        Ok(())
    }

    /// Enforces Mandatory Text Alignment: skips fill bits under `AlignmentKind::Automatic`,
    /// or verifies alignment under `AlignmentKind::Manual` (raising a Parse Error when misaligned).
    ///
    /// # Arguments
    ///
    /// * `encoding` - Effective character encoding requiring mandatory alignment.
    /// * `alignment_kind` - Schema `dfdl:alignmentKind` policy (`Automatic` vs `Manual`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when manual alignment fails or automatic alignment hits EOF.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    pub(crate) fn enforce_mandatory_text_alignment(
        &mut self,
        encoding: &dfdl_core::encoding::EncodingKind,
        alignment_kind: dfdl_sir::types::AlignmentKind,
    ) -> DFDLResult<()> {
        if alignment_kind == dfdl_sir::types::AlignmentKind::Automatic {
            self.align_mandatory_text(encoding)
        } else {
            self.check_mandatory_alignment(encoding)
        }
    }

    /// Evaluates `f` with a configured `ExprContext` that provides non-advancing bitstream
    /// lookahead over the active parser reader.
    ///
    /// Lazily materializes `active_variable_map` when the schema declares runtime variables,
    /// wires up `current_occurs_index`, `in_array_context`, `current_bit_pos`, `enclosing_complex_elements`,
    /// `function_registry`, and XML namespace bindings, and exposes a `RefCell`-guarded lookahead
    /// callback over `self.reader`.
    ///
    /// # Arguments
    ///
    /// * `builder` - Current `InfosetBuilder` supplying node values for XPath path evaluation.
    /// * `current_path` - Anchor infoset path for relative XPath steps.
    /// * `term_id` - Optional overriding `NodeId` for `dfdl:property()` and namespace lookup;
    ///   defaults to `self.core.current_term_id` when `None`.
    /// * `namespaces` - Optional explicit XML namespace prefix mappings overriding term namespaces.
    /// * `f` - Closure evaluated against the constructed `ExprContext`.
    ///
    /// # Returns
    ///
    /// Result returned by `f`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
    pub(crate) fn with_expr_context<R>(
        &mut self,
        builder: &dyn ParseInfosetSink,
        current_path: &dfdl_core::types::InfosetPath,
        term_id: Option<NodeId>,
        namespaces: Option<&[(String, String)]>,
        f: impl FnOnce(&mut dfdl_expression::ExprContext<'_>) -> R,
    ) -> R {
        let bit_pos = self.reader.position().0;
        // Materialize a mutable variable map copy only if the schema actually uses runtime variables.
        if self.core.active_variable_map.is_none() && self.core.schema.has_runtime_variables() {
            self.core.active_variable_map = Some(self.core.schema.instantiate_variable_map());
        }
        // Disjointly borrow engine fields so `reader` can be mutably wrapped in `RefCell` for lookahead.
        let (
            variable_map,
            schema,
            enclosing_lengths,
            default_current_term_id,
            function_registry,
            reader,
        ) = (
            self.core.active_variable_map.as_ref(),
            self.core.schema,
            &self.enclosing_complex_elements,
            self.core.current_term_id,
            self.core.function_registry,
            &mut *self.reader,
        );
        let reader_cell = core::cell::RefCell::new(reader);
        // Non-advancing bit lookahead closure used by `dfdlx:lookAhead(...)`.
        let la_fn = |offset: usize, num_bits: usize| -> DFDLResult<u128> {
            reader_cell.borrow_mut().lookahead_bits(offset, num_bits)
        };
        let eff_term_id = term_id.or(default_current_term_id);
        let mut ctx =
            dfdl_expression::ExprContext::with_variable_map(None, current_path, &[], variable_map)
                .with_occurs_index(self.core.current_occurs_index)
                .with_in_array(self.core.in_array_context)
                .with_current_bit_pos(bit_pos)
                .with_schema(schema)
                .with_lookahead(Some(&la_fn))
                .with_enclosing_lengths(enclosing_lengths)
                .with_function_registry_opt(function_registry)
                .with_max_work(self.core.limits.max_expression_work)
                .with_disallow_extensions(schema.disallow_extensions())
                .with_truncate_datetime_to_millis(self.options.truncate_datetime_to_millis);
        if let Some(tree_builder) = builder.as_tree_builder() {
            ctx = ctx.with_builder(tree_builder);
        } else if let Some(arena) = builder.as_arena() {
            ctx = ctx.with_arena(arena);
        }
        if let Some(tid) = eff_term_id {
            ctx = ctx.with_current_term(tid);
        }
        if let Some(ns) = namespaces.or_else(|| eff_term_id.map(|tid| schema.term_namespaces(tid)))
        {
            ctx = ctx.with_namespaces(ns);
        }
        f(&mut ctx)
    }

}
