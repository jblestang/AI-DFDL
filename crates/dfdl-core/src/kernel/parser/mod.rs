//! DFDL runtime streaming parser engine.
//!
//! Aligned with DFDL 1.0 Specification §9, §10, §11, §12.
//! Operates strictly under `#![no_std]` + `alloc`.
//!
//! Normative reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104), [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117), [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130), [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::{InfosetEvent, InfosetEventSink};
use crate::infoset::{DfdlValue, InfosetBuilder, InfosetDocument};
use crate::io::bitstream::BitReader;
use crate::io::traits::ByteSource;
use crate::schema::semantic::{SemanticSchema, SemanticTerm, SemanticTermKind};
use crate::schema::types::{LengthUnits, NodeId};

pub(crate) mod binary;
pub(crate) mod calendar;
pub(crate) mod checkpoint;
pub(crate) mod delimiters;
pub(crate) mod element;
pub(crate) mod groups;
pub(crate) mod numbers;
pub(crate) use crate::kernel::shared::rounding;
pub(crate) mod text;
#[cfg(test)]
mod tests;

/// DFDL Validation Mode (§9.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ValidationMode {
    /// Validation is turned off (default). Facet mismatches do not cause parse errors.
    #[default]
    Off,
    /// Limited validation against schema facets.
    Limited,
    /// Full XML Schema validation.
    Full,
}

/// Represents the classification of a Point of Uncertainty (§9.2) during parsing.
///
/// Per DFDL v1.0 §9.2, a Point of Uncertainty is established by an `xs:choice` construct,
/// an optional element occurrence (`minOccurs="0"` or array occurrence `count >= minOccurs`),
/// or an initiated sequence/choice context under `dfdl:initiatedContent="yes"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PouKind {
    /// Choice Point of Uncertainty with its `initiatedContent` property flag.
    Choice {
        /// Whether the choice declares `dfdl:initiatedContent="yes"`.
        initiated_content: bool,
    },
    /// Occurrence Point of Uncertainty for an optional scalar or array occurrence.
    Occurrence {
        /// Whether the immediately enclosing sequence/unordered-sequence has `dfdl:initiatedContent="yes"`.
        initiated_content: bool,
    },
}

/// A Point of Uncertainty frame on the parser's backtracking stack.
///
/// Tracks whether a choice alternative or element occurrence has been resolved/discriminated
/// by a matching initiator under `dfdl:initiatedContent="yes"` (§14.3.1) or an evaluated
/// `<dfdl:discriminator>` assertion (§9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointOfUncertainty {
    /// The specific category of Point of Uncertainty.
    pub(crate) kind: PouKind,
    /// Whether this Point of Uncertainty has been resolved and cannot backtrack.
    pub(crate) is_discriminated: bool,
}

/// Sparse per-element runtime property overrides evaluated from DFDL expressions,
/// avoiding cloning per-element format metadata on dynamic elements.
#[derive(Debug, Clone, Default)]
pub(crate) struct DynamicPropOverrides {
    pub(crate) byte_order: Option<crate::io::traits::ByteOrder>,
    pub(crate) encoding: Option<crate::encoding::EncodingKind>,
    pub(crate) text_boolean_true_rep: Option<String>,
    pub(crate) text_boolean_false_rep: Option<String>,
    pub(crate) text_standard_exponent_rep: Option<String>,
    pub(crate) calendar_language: Option<String>,
    pub(crate) calendar_time_zone: Option<String>,
    pub(crate) binary_float_rep: Option<crate::schema::types::BinaryFloatRep>,
}

pub(crate) use checkpoint::{ParserCheckpoint, PouToken, RollbackMode};

impl DynamicPropOverrides {
    /// Returns `true` when no parent/dynamic property overrides are active.
    #[inline]
    pub(crate) const fn is_empty(&self) -> bool {
        self.byte_order.is_none()
            && self.encoding.is_none()
            && self.text_boolean_true_rep.is_none()
            && self.text_boolean_false_rep.is_none()
            && self.text_standard_exponent_rep.is_none()
            && self.calendar_language.is_none()
            && self.calendar_time_zone.is_none()
            && self.binary_float_rep.is_none()
    }

    /// Returns the dynamically overridden encoding if present, otherwise borrows `term`'s static encoding.
    #[inline]
    pub(crate) fn encoding_or_term<'r>(
        &'r self,
        schema: &'r SemanticSchema,
        term: &SemanticTerm,
    ) -> &'r crate::encoding::EncodingKind {
        self.encoding
            .as_ref()
            .unwrap_or_else(|| schema.encoding(term.framing.encoding_id))
    }
}

/// DFDL Runtime Streaming Parser Engine.
pub struct ParserEngine<'a> {
    pub(crate) schema: &'a SemanticSchema,
    pub(crate) reader: &'a mut BitReader<dyn ByteSource + 'a>,
    pub(crate) active_variable_map: Option<crate::expr::variables::VariableMap>,
    pub(crate) current_occurs_index: usize,
    pub(crate) in_array_context: bool,
    pub(crate) has_following_enclosing_sibling: bool,
    pub(crate) in_scope_delimiters: Vec<crate::schema::semantic::InScopeDelimiter>,
    pub(crate) in_scope_terminators: Vec<crate::schema::semantic::InScopeDelimiter>,
    pub(crate) pou_stack: Vec<PointOfUncertainty>,
    pub(crate) validation_mode: ValidationMode,
    /// Encoding of the term being parsed, so delimiters are matched in its character width
    /// (sub-byte encodings such as 7-bit packed ASCII do not use 8-bit characters).
    pub(crate) delim_encoding: crate::encoding::EncodingKind,
    /// Case sensitivity of the term being parsed (`dfdl:ignoreCase`).
    pub(crate) delim_ignore_case: bool,
    pub(crate) allow_expression_result_coercion: bool,
    pub(crate) enclosing_complex_elements: Vec<(String, usize, LengthUnits, crate::encoding::EncodingKind)>,
    pub(crate) validation_errors: Vec<DFDLError>,
    /// Number of validation diagnostics dropped due to allocation failure.
    pub(crate) validation_errors_dropped: usize,
    /// Cache for direct variable length lookups: (Arc pointer, resolved length).
    pub(crate) cached_var_length: Option<(usize, usize)>,
    /// Reusable regex VM scratch buffers shared across assertions, discriminators, and `lengthKind="pattern"`.
    pub(crate) regex_scratch: crate::pattern::RegexScratch,
    /// Sparse runtime overrides for dynamically computed properties on the active simple element.
    pub(crate) dynamic_overrides: DynamicPropOverrides,
    /// Active schema term `NodeId` for lazy `dfdl:property()` lookups.
    pub(crate) current_term_id: Option<NodeId>,
    /// Runtime warnings emitted during parsing (e.g. VariableRead state warnings).
    pub(crate) warnings: Vec<String>,
    /// True while parsing inside a `dfdl:hiddenGroupRef` subtree (§9.6, §14.5).
    pub(crate) in_hidden_group: bool,
    /// Number of enclosing bounded complex elements that cleared outer `in_scope_terminators`.
    pub(crate) outer_bounded_terminators: usize,
    /// Bit offset of the innermost active `LayerParseInput::InPlace` layer (0 at document root).
    pub(crate) layer_bit_origin: usize,
    /// Suppresses evaluating the element's own `terminator` inside `read_text_payload`
    /// during `nilKind="logicalValue"` with `nilValueDelimiterPolicy="none"|"initiator"`.
    pub(crate) suppress_own_terminator: bool,
    /// Optional context-scoped user-defined function registry for expression evaluation.
    pub(crate) function_registry: Option<&'a crate::expr::FunctionRegistry>,
    /// Optional context-scoped layer registry for DFDL layer resolution.
    pub(crate) layer_registry: Option<&'a crate::kernel::layer::LayerRegistry>,
    /// Test-only switch forcing all expressions onto general `eval_expr` for differential checks.
    #[cfg(test)]
    pub(crate) force_general_expr_eval: bool,
    /// Diagnostic switch disabling fused fixed-binary sequence execution for differential verification.
    pub(crate) force_general_exec: bool,
    /// Number of sequences executed through [`FixedBinarySequencePlan`](crate::schema::semantic::FixedBinarySequencePlan).
    pub(crate) fused_sequence_hits: usize,
    /// Number of sequence entries handled by general execution instead of a fused plan.
    pub(crate) fused_sequence_fallbacks: usize,
}

impl<'a> ParserEngine<'a> {
    /// Constructs a new [`ParserEngine`].
    #[inline]
    pub fn new<BS: ByteSource + 'a, S: AsRef<SemanticSchema> + ?Sized>(
        schema: &'a S,
        reader: &'a mut BitReader<BS>,
    ) -> Self {
        let schema = schema.as_ref();
        Self {
            active_variable_map: None,
            schema,
            reader,
            current_occurs_index: 1,
            in_array_context: false,
            has_following_enclosing_sibling: false,
            in_scope_delimiters: Vec::new(),
            in_scope_terminators: Vec::new(),
            pou_stack: Vec::new(),
            validation_mode: ValidationMode::Off,
            delim_encoding: crate::encoding::EncodingKind::Utf8,
            delim_ignore_case: false,
            allow_expression_result_coercion: !schema.disallow_expression_result_coercion(),
            enclosing_complex_elements: Vec::new(),
            validation_errors: Vec::new(),
            validation_errors_dropped: 0,
            cached_var_length: None,
            regex_scratch: crate::pattern::RegexScratch::new(),
            dynamic_overrides: DynamicPropOverrides::default(),
            current_term_id: None,
            warnings: Vec::new(),
            in_hidden_group: false,
            outer_bounded_terminators: 0,
            layer_bit_origin: 0,
            suppress_own_terminator: false,
            function_registry: None,
            layer_registry: None,
            #[cfg(test)]
            force_general_expr_eval: false,
            force_general_exec: false,
            fused_sequence_hits: 0,
            fused_sequence_fallbacks: 0,
        }
    }

    /// Forces general member-by-member execution instead of fused semantic fast paths (`Phase B`).
    #[inline]
    #[must_use]
    pub fn with_force_general_exec(mut self, force: bool) -> Self {
        self.force_general_exec = force;
        self
    }

    /// Returns `(fused_sequence_hits, fused_sequence_fallbacks)` observed by this parser run.
    #[inline]
    #[must_use]
    pub const fn fused_sequence_stats(&self) -> (usize, usize) {
        (self.fused_sequence_hits, self.fused_sequence_fallbacks)
    }

    /// Forces all expressions through general `eval_expr` instead of semantic fast paths (test-only).
    #[cfg(test)]
    #[inline]
    pub(crate) fn set_force_general_expr_eval(&mut self, force: bool) {
        self.force_general_expr_eval = force;
    }

    /// Returns `true` when tests force general expression evaluation over shared semantic views.
    #[inline]
    pub(crate) const fn is_general_expr_eval_forced(&self) -> bool {
        #[cfg(test)]
        {
            self.force_general_expr_eval
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Attaches an isolated [`FunctionRegistry`](crate::expr::FunctionRegistry) for expression evaluation.
    #[inline]
    #[must_use]
    pub fn with_function_registry(mut self, registry: &'a crate::expr::FunctionRegistry) -> Self {
        self.function_registry = Some(registry);
        self
    }

    /// Attaches an isolated [`LayerRegistry`](crate::kernel::layer::LayerRegistry) for layer resolution.
    ///
    /// When set, layer lookups consult only this registry and never access the global fallback.
    #[inline]
    #[must_use]
    pub fn with_layer_registry(
        mut self,
        registry: &'a crate::kernel::layer::LayerRegistry,
    ) -> Self {
        self.layer_registry = Some(registry);
        self
    }

    /// Resolves a layer by name from the engine's explicit registry if set, otherwise from the global fallback.
    #[inline]
    pub(crate) fn find_layer(
        &self,
        name: &str,
    ) -> Option<alloc::sync::Arc<dyn crate::kernel::layer::Layer>> {
        match self.layer_registry {
            Some(reg) => reg.get(name),
            None => crate::kernel::layer::find_layer(name),
        }
    }

    /// Returns the current bit position relative to the active `InPlace` layer origin (0 at document root).
    #[inline]
    pub(crate) fn alignment_bit_position(&self) -> usize {
        self.reader.position().0.saturating_sub(self.layer_bit_origin)
    }

    /// Returns a slice of runtime warnings emitted during parsing.
    #[inline]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Effective byte order for `term`, applying any sparse per-element expression override.
    #[inline]
    pub(crate) fn eff_byte_order_sir(&self, term: &SemanticTerm) -> crate::io::traits::ByteOrder {
        self.dynamic_overrides
            .byte_order
            .unwrap_or(term.framing.byte_order)
    }

    /// Effective `dfdl:binaryFloatRep` for `term`, applying any sparse per-element expression override.
    #[inline]
    pub(crate) fn eff_binary_float_rep_sir(
        &self,
        term: &SemanticTerm,
    ) -> crate::schema::ir::BinaryFloatRep {
        self.dynamic_overrides.binary_float_rep.unwrap_or_else(|| {
            term.binary_format(self.schema)
                .map_or_else(Default::default, |b| b.binary_float_rep)
        })
    }

    /// Borrowed effective character encoding for `term`, applying any sparse expression override.
    #[inline]
    pub(crate) fn eff_encoding_ref_sir<'r>(
        &'r self,
        term: &SemanticTerm,
    ) -> &'r crate::encoding::EncodingKind {
        self.dynamic_overrides.encoding_or_term(self.schema, term)
    }

    /// Effective character encoding for `term`, applying any sparse expression override.
    #[inline]
    pub(crate) fn eff_encoding_sir(&self, term: &SemanticTerm) -> crate::encoding::EncodingKind {
        self.eff_encoding_ref_sir(term).clone()
    }

    /// Effective sub-byte character bit width for `term`.
    #[inline]
    pub(crate) fn eff_encoding_char_bits_sir(&self, term: &SemanticTerm) -> Option<usize> {
        match self.dynamic_overrides.encoding {
            Some(ref enc) => enc.char_bits(),
            None => term.framing.encoding_char_bits.map(usize::from),
        }
    }

    /// Effective encoding unit width in bits for `term`.
    #[inline]
    pub(crate) fn eff_encoding_unit_bits_sir(&self, term: &SemanticTerm) -> usize {
        match self.dynamic_overrides.encoding {
            Some(ref enc) => enc.unit_bits(),
            None => usize::from(term.framing.encoding_unit_bits),
        }
    }

    /// Effective character width in bits (`char_bits` for sub-byte, else `unit_bits`) for `term`.
    #[inline]
    pub(crate) fn eff_encoding_char_width_bits_sir(&self, term: &SemanticTerm) -> usize {
        self.eff_encoding_char_bits_sir(term)
            .unwrap_or_else(|| self.eff_encoding_unit_bits_sir(term))
    }

    /// Effective `textBooleanTrueRep` for `term`, checking sparse dynamic overrides first.
    #[inline]
    pub(crate) fn eff_bool_true_rep_sir<'p>(&'p self, term: &'p SemanticTerm) -> Option<&'p str> {
        self.dynamic_overrides
            .text_boolean_true_rep
            .as_deref()
            .or_else(|| {
                term.text_format(self.schema)
                    .and_then(|tf| tf.text_boolean_true_rep.as_deref())
            })
    }

    /// Effective `textBooleanFalseRep` for `term`, checking sparse dynamic overrides first.
    #[inline]
    pub(crate) fn eff_bool_false_rep_sir<'p>(&'p self, term: &'p SemanticTerm) -> Option<&'p str> {
        self.dynamic_overrides
            .text_boolean_false_rep
            .as_deref()
            .or_else(|| {
                term.text_format(self.schema)
                    .and_then(|tf| tf.text_boolean_false_rep.as_deref())
            })
    }

    /// Effective `textStandardExponentRep` for `term`, checking sparse dynamic overrides first.
    #[inline]
    pub(crate) fn eff_exponent_rep_sir<'p>(&'p self, term: &'p SemanticTerm) -> Option<&'p str> {
        self.dynamic_overrides
            .text_standard_exponent_rep
            .as_deref()
            .or_else(|| {
                term.text_format(self.schema)
                    .and_then(|tf| tf.text_standard_exponent_rep.as_deref())
            })
    }

    /// Evaluates a dynamic DFDL string property from SIR `ExprOrigin::DynamicProperty(prop_name)`
    /// if present, otherwise borrows `static_val` without allocation.
    pub(crate) fn eval_sir_string_prop_opt<'p>(
        &mut self,
        term: &SemanticTerm,
        prop_name: &'static str,
        static_val: Option<&'p str>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<Option<alloc::borrow::Cow<'p, str>>> {
        let origin = crate::schema::semantic::ExprOrigin::DynamicProperty(prop_name);
        if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
            let ns = self.schema.term_origin_namespaces(term.id, origin);
            let evaluated = self.evaluate_ast_at(ast, builder, elem_name, Some(ns))?;
            return Ok(Some(alloc::borrow::Cow::Owned(evaluated)));
        }
        Ok(static_val.map(alloc::borrow::Cow::Borrowed))
    }

    /// Returns a reference to the active variable map, falling back to the compiled schema's default map.
    #[inline]
    pub fn variable_map(&self) -> &crate::expr::variables::VariableMap {
        self.active_variable_map
            .as_ref()
            .unwrap_or_else(|| self.schema.variable_map())
    }

    /// Returns a mutable reference to the active variable map, lazily copying from schema if needed.
    #[inline]
    pub fn variable_map_mut(&mut self) -> &mut crate::expr::variables::VariableMap {
        self.cached_var_length = None;
        self.active_variable_map
            .get_or_insert_with(|| self.schema.variable_map().fresh_copy())
    }

    /// Returns a checkpoint of the active variable map, or default if uninitialized.
    #[inline]
    pub(crate) fn checkpoint_variable_map(&self) -> crate::expr::variables::VariableCheckpoint {
        self.active_variable_map
            .as_ref()
            .map_or_else(Default::default, crate::expr::variables::VariableMap::checkpoint)
    }

    /// Rolls back the active variable map if initialized.
    #[inline]
    pub(crate) fn rollback_variable_map(&mut self, cp: crate::expr::variables::VariableCheckpoint) {
        if let Some(m) = self.active_variable_map.as_mut() {
            self.cached_var_length = None;
            m.rollback(cp);
        }
    }

    /// Executes `f` inside an optional explicit bit-length boundary, isolating inner
    /// delimiter/terminator stacks and restoring `bit_limit` and enclosing stacks on return.
    pub(crate) fn with_bounded_scope<R>(
        &mut self,
        builder: &mut InfosetBuilder,
        limit_bit: Option<usize>,
        has_own_terminator: bool,
        f: impl FnOnce(&mut Self, &mut InfosetBuilder) -> R,
    ) -> R {
        let prev_bit_limit = self.reader.bit_limit();
        let saved = if let Some(limit) = limit_bit {
            self.reader
                .set_bit_limit(Some(prev_bit_limit.map_or(limit, |l| l.min(limit))));
            let prev_outer = self.outer_bounded_terminators;
            let prev_following = self.has_following_enclosing_sibling;
            self.has_following_enclosing_sibling = false;
            let d = core::mem::take(&mut self.in_scope_delimiters);
            let t = core::mem::take(&mut self.in_scope_terminators);
            if !t.is_empty() || has_own_terminator {
                self.outer_bounded_terminators = self.outer_bounded_terminators.saturating_add(1);
            }
            Some((d, t, prev_outer, prev_following))
        } else {
            None
        };
        let res = f(self, builder);
        if let Some((d, t, prev_outer, prev_following)) = saved {
            self.in_scope_delimiters = d;
            self.in_scope_terminators = t;
            self.outer_bounded_terminators = prev_outer;
            self.has_following_enclosing_sibling = prev_following;
            self.reader.set_bit_limit(prev_bit_limit);
        }
        res
    }

    /// Sets an external variable value on the parser's active variable map (§7.7).
    ///
    /// Per DFDL v1.0 §7.7, an external variable binding overrides the `defaultValue`
    /// of the variable defined by `dfdl:defineVariable`, maintaining its `Defined` state
    /// for subsequent runtime modifications or scoped instantiations.
    pub fn set_external_variable(&mut self, name: &str, value: &str) -> DFDLResult<()> {
        self.cached_var_length = None;
        self.variable_map_mut().set_external_variable(name, value)
    }

    /// Sets the validation mode for the parser engine (§9.6).
    #[inline]
    pub fn set_validation_mode(&mut self, mode: ValidationMode) {
        self.validation_mode = mode;
    }

    /// Sets whether to escalate warnings to errors (daf:escalateWarningsToErrors).
    #[inline]
    pub fn set_escalate_warnings(&mut self, escalate: bool) {
        self.variable_map_mut().escalate_warnings = escalate;
    }

    /// Sets whether to allow implicit expression result coercion (daf:allowExpressionResultCoercion).
    #[inline]
    pub fn set_allow_expression_result_coercion(&mut self, allow: bool) {
        self.allow_expression_result_coercion = allow;
    }

    /// Returns non-fatal validation errors collected during parsing (§9.6).
    #[inline]
    pub fn validation_errors(&self) -> &[DFDLError] {
        &self.validation_errors
    }

    /// Returns the number of validation diagnostics dropped due to buffer allocation failure.
    #[inline]
    #[must_use]
    pub const fn validation_errors_dropped(&self) -> usize {
        self.validation_errors_dropped
    }

    /// Returns the current bit position of the input bitstream reader.
    #[inline]
    pub fn reader_position(&self) -> usize {
        self.reader.position().0
    }


    /// Parses the entire input stream into caller-provided `builder`, returning any collected
    /// validation diagnostics separately without aborting on validation failure.
    ///
    /// Resets `builder` at entry while preserving its internal stack capacity so callers can reuse
    /// one [`InfosetBuilder`] across multiple documents (`take_document()?.into_stripped_hidden()`).
    pub fn parse_document_into(
        &mut self,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<Vec<DFDLError>> {
        builder.reset();
        builder.push_event(InfosetEvent::StartDocument)?;

        let root_id = self.schema.root_element_id();
        self.parse_term(root_id, builder)?;

        builder.push_event(InfosetEvent::EndDocument)?;

        if !self.reader.is_eof() {
            let pos = self.reader.position().0;
            let rem = self.reader.available_bits();
            let root_enc = self.schema.term_encoding(root_id);
            let mut dump_preview = alloc::string::String::new();
            if rem >= 8 && crate::encoding::encoding_char_bits(root_enc).is_none() {
                let cp = self.reader.checkpoint();
                if matches!(
                    root_enc,
                    crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
                ) {
                    let aligned_byte = (pos / 8) & !1;
                    let mut aligned_cp = cp;
                    aligned_cp.bit_position =
                        crate::types::BitOffset(aligned_byte.saturating_mul(8));
                    let _ = self.reader.rollback(aligned_cp);
                }
                let avail_bytes = (self.reader.available_bits() / 8).min(64);
                let mut rem_bytes = Vec::with_capacity(avail_bytes);
                for _ in 0..avail_bytes {
                    if let Ok(v) = self.reader.read_bits(8) {
                        rem_bytes.push(v as u8);
                    } else {
                        break;
                    }
                }
                let _ = self.reader.rollback(cp);
                if let Ok(decoded) =
                    <crate::encoding::EncodingKind as crate::encoding::Encoding>::decode_text_bytes(
                        root_enc,
                        &rem_bytes,
                    )
                {
                    for ch in decoded.chars() {
                        let u = ch as u32;
                        if u <= 0x1F {
                            if let Some(pic) = char::from_u32(0x2400u32.saturating_add(u)) {
                                dump_preview.push(pic);
                            }
                        } else if u == 0x7F {
                            dump_preview.push('\u{2421}');
                        } else {
                            dump_preview.push(ch);
                        }
                    }
                }
            }
            let msg = if dump_preview.is_empty() {
                alloc::format!(
                    "Parse Error: Left over data. Consumed {} bit(s) with {} bit(s) remaining.",
                    pos,
                    rem
                )
            } else {
                alloc::format!(
                    "Parse Error: Left over data. Consumed {} bit(s) with {} bit(s) remaining. Left over data ({}): '{}'",
                    pos,
                    rem,
                    root_enc,
                    dump_preview
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
        }

        if self.validation_mode == ValidationMode::Full && !self.validation_errors.is_empty() {
            let end_byte = self.reader.position().0 / 8;
            let suffix = alloc::format!("(at byte {})", end_byte);
            for err in &mut self.validation_errors {
                let s = err.message.as_str();
                if let Some(pos) = s.rfind("(at byte ") {
                    let prefix = s.get(..pos).unwrap_or(s);
                    let updated = alloc::format!("{}{}", prefix, suffix);
                    *err = DFDLError::new(DFDLErrorKind::Validation, &updated);
                }
            }
        }
        Ok(core::mem::take(&mut self.validation_errors))
    }

    /// Parses the entire input stream into an [`InfosetDocument`], returning any collected
    /// validation diagnostics separately instead of aborting on validation failure.
    pub fn parse_document_with_diagnostics(
        &mut self,
    ) -> DFDLResult<(InfosetDocument, Vec<DFDLError>)> {
        let mut builder = InfosetBuilder::new();
        let val_errs = self.parse_document_into(&mut builder)?;
        let doc = builder.take_document()?;
        // DFDL §14.5: hidden groups participate in parsing/expressions but must not appear in output infoset.
        let doc = if self.schema.capabilities().has_hidden_groups() {
            doc.into_stripped_hidden()
        } else {
            doc
        };
        Ok((doc, val_errs))
    }

    /// Parses the entire input stream according to the compiled schema into an [`InfosetDocument`].
    pub fn parse_document(&mut self) -> DFDLResult<InfosetDocument> {
        let (doc, mut val_errs) = self.parse_document_with_diagnostics()?;
        if self.validation_mode != ValidationMode::Off && !val_errs.is_empty() {
            let first_val_err = val_errs.remove(0);
            return Err(first_val_err);
        }
        Ok(doc)
    }


    /// Parses a schema term into the infoset builder, scoping delimiter matching to the
    /// term's encoding and case sensitivity.
    pub fn parse_term(&mut self, id: NodeId, builder: &mut InfosetBuilder) -> DFDLResult<()> {
        self.parse_term_with_initiated_parent(id, builder, false)
    }

    /// Parses a schema term while propagating whether its parent group has `dfdl:initiatedContent="yes"`.
    pub(crate) fn parse_term_with_initiated_parent(
        &mut self,
        id: NodeId,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let (saved_enc, saved_case) = if let Some(term) = self.schema.semantic_term(id) {
            let enc = self.schema.encoding(term.framing.encoding_id);
            (
                if self.delim_encoding != *enc
                    || term.framing.has_dynamic_encoding
                    || term.framing.unsignaled_utf_bits != 0
                {
                    Some(core::mem::replace(&mut self.delim_encoding, enc.clone()))
                } else {
                    None
                },
                if self.delim_ignore_case != term.framing.ignore_case {
                    Some(core::mem::replace(
                        &mut self.delim_ignore_case,
                        term.framing.ignore_case,
                    ))
                } else {
                    None
                },
            )
        } else {
            (None, None)
        };
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let prev_term_id = self.current_term_id;
        let res = self.parse_term_inner_with_parent(id, builder, parent_initiated_content);
        self.current_term_id = prev_term_id;
        self.dynamic_overrides = prev_overrides;
        if let Some(enc) = saved_enc {
            self.delim_encoding = enc;
        }
        if let Some(case) = saved_case {
            self.delim_ignore_case = case;
        }
        res
    }

    /// Evaluates dynamic `byteOrder`/`encoding` overrides on `term` from SIR metadata.
    pub(crate) fn evaluate_dynamic_bo_enc_sir(
        &mut self,
        term: &SemanticTerm,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        reads_byte_order: bool,
    ) -> DFDLResult<()> {
        if !self
            .schema
            .capabilities()
            .has_dynamic_bo_enc_or_unsignaled_utf()
        {
            return Ok(());
        }
        let enc_origin = crate::schema::semantic::ExprOrigin::DynamicProperty("encoding");
        let dyn_encoding_opt = if let Some(ast) = self.schema.term_expr_ast(term.id, enc_origin) {
            let ns = self.schema.term_origin_namespaces(term.id, enc_origin);
            Some(self.evaluate_ast_at(ast, builder, elem_name, Some(ns))?)
        } else {
            None
        };
        let is_unsignaled_dyn = dyn_encoding_opt
            .as_deref()
            .is_some_and(|dyn_encoding| crate::encoding::EncodingKind::unsignaled_utf_bits(dyn_encoding) != 0);
        let bo_origin = crate::schema::semantic::ExprOrigin::DynamicProperty("byteOrder");
        let bo_ast = self.schema.term_expr_ast(term.id, bo_origin);
        let unsignaled_bits = term.framing.unsignaled_utf_bits;
        let needs_byte_order = bo_ast.is_some()
            && (reads_byte_order
                || unsignaled_bits != 0
                || is_unsignaled_dyn
                || term.prefixed_inherits_byte_order(self.schema));
        if needs_byte_order {
            if let Some(ast) = bo_ast {
                let ns = self.schema.term_origin_namespaces(term.id, bo_origin);
                let bo = self.evaluate_ast_at(ast, builder, elem_name, Some(ns))?;
                let parsed_bo = crate::expr::properties::parse_byte_order(&bo)?;
                if term.framing.bit_order == crate::io::traits::BitOrder::LeastSignificantBitFirst
                    && parsed_bo == crate::io::traits::ByteOrder::BigEndian
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
                    ));
                }
                self.dynamic_overrides.byte_order = Some(parsed_bo);
            }
        }
        let eff_bo = self
            .dynamic_overrides
            .byte_order
            .unwrap_or(term.framing.byte_order);
        if let Some(dyn_encoding) = dyn_encoding_opt {
            let parsed_kind =
                crate::encoding::EncodingKind::parse_name_with_byte_order(&dyn_encoding, eff_bo);
            if parsed_kind.is_sub_byte() {
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
                    dyn_encoding
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if matches!(parsed_kind, crate::encoding::EncodingKind::Custom(_)) {
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: Unsupported encoding: {}",
                    dyn_encoding
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            self.delim_encoding = parsed_kind.clone();
            self.dynamic_overrides.encoding = Some(parsed_kind);
        } else if unsignaled_bits != 0 {
            let static_enc = self.schema.encoding(term.framing.encoding_id);
            let resolved = match (unsignaled_bits, eff_bo) {
                (16, crate::io::traits::ByteOrder::LittleEndian) => {
                    crate::encoding::EncodingKind::Utf16Le
                }
                (16, crate::io::traits::ByteOrder::BigEndian) => {
                    crate::encoding::EncodingKind::Utf16Be
                }
                (32, crate::io::traits::ByteOrder::LittleEndian) => {
                    crate::encoding::EncodingKind::Utf32Le
                }
                (32, crate::io::traits::ByteOrder::BigEndian) => {
                    crate::encoding::EncodingKind::Utf32Be
                }
                _ => static_enc.clone(),
            };
            self.delim_encoding = resolved.clone();
            self.dynamic_overrides.encoding = Some(resolved);
        }
        Ok(())
    }

    /// Pushes an in-scope delimiter paired with its case sensitivity and encoding.
    pub(crate) fn push_in_scope_delimiter(&mut self, text: String, ignore_case: bool, encoding: crate::encoding::EncodingKind) {
        if !text.is_empty() {
            let _ = crate::util::try_push(
                &mut self.in_scope_delimiters,
                crate::schema::ir::InScopeDelimiter::new(text, ignore_case, encoding),
            );
        }
    }

    /// Pushes an in-scope terminator and mirrors it into `in_scope_delimiters` while compiling once.
    pub(crate) fn push_in_scope_terminator_and_delimiter(
        &mut self,
        text: String,
        ignore_case: bool,
        encoding: crate::encoding::EncodingKind,
    ) {
        if text.is_empty() {
            return;
        }
        let delim_entry = crate::schema::ir::InScopeDelimiter::new(text, ignore_case, encoding);
        let term_entry = crate::schema::ir::InScopeDelimiter {
            text: delim_entry.text.clone(),
            ignore_case,
            mirrored_in_delimiters: true,
            encoding: delim_entry.encoding.clone(),
            compiled: delim_entry.compiled.clone(),
        };
        let _ = crate::util::try_push(&mut self.in_scope_terminators, term_entry);
        let _ = crate::util::try_push(&mut self.in_scope_delimiters, delim_entry);
    }

    /// Pushes an in-scope terminator paired with its case sensitivity and encoding.
    #[cfg(test)]
    pub(crate) fn push_in_scope_terminator(&mut self, text: String, ignore_case: bool, encoding: crate::encoding::EncodingKind) {
        if !text.is_empty() {
            let _ = crate::util::try_push(
                &mut self.in_scope_terminators,
                crate::schema::ir::InScopeDelimiter::new(text, ignore_case, encoding),
            );
        }
    }

    /// Peeks whether the given in-scope delimiter matches at the current bitstream position,
    /// respecting its defined case sensitivity and character encoding.
    #[cfg(test)]
    pub(crate) fn peek_in_scope_delimiter(&mut self, delim: &crate::schema::ir::InScopeDelimiter) -> bool {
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

    /// Performs Mandatory Text Alignment (DFDL §12.1) to encoding boundary bits by skipping 0 to (align_bits - 1) bits.
    pub(crate) fn align_mandatory_text(&mut self, encoding: &crate::encoding::EncodingKind) -> DFDLResult<()> {
        let align_bits = encoding.mandatory_alignment_bits();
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

    /// Enforces Mandatory Text Alignment (§12.1.2): skips fill bits under `Automatic`,
    /// or verifies alignment under `Manual` (raising Parse Error when misaligned).
    pub(crate) fn enforce_mandatory_text_alignment(
        &mut self,
        encoding: &crate::encoding::EncodingKind,
        alignment_kind: crate::schema::ir::AlignmentKind,
    ) -> DFDLResult<()> {
        if alignment_kind == crate::schema::ir::AlignmentKind::Automatic {
            self.align_mandatory_text(encoding)
        } else {
            self.check_mandatory_alignment(encoding)
        }
    }

    /// Evaluates `f` with a configured [`crate::expr::ExprContext`] that provides
    /// non-advancing bitstream lookahead over the active parser reader.
    pub(crate) fn with_expr_context<R>(
        &mut self,
        builder: &InfosetBuilder,
        current_path: &crate::types::InfosetPath,
        term_id: Option<NodeId>,
        namespaces: Option<&[(String, String)]>,
        f: impl FnOnce(&mut crate::expr::ExprContext<'_>) -> R,
    ) -> R {
        let bit_pos = self.reader.position().0;
        if self.active_variable_map.is_none() && self.schema.has_runtime_variables() {
            self.active_variable_map = Some(self.schema.variable_map().fresh_copy());
        }
        let (
            variable_map,
            schema,
            enclosing_lengths,
            default_current_term_id,
            function_registry,
            reader,
        ) = (
            self.active_variable_map.as_ref(),
            self.schema,
            &self.enclosing_complex_elements,
            self.current_term_id,
            self.function_registry,
            &mut *self.reader,
        );
        let reader_cell = core::cell::RefCell::new(reader);
        let la_fn = |offset: usize, num_bits: usize| -> DFDLResult<u128> {
            reader_cell.borrow_mut().lookahead_bits(offset, num_bits)
        };
        let eff_term_id = term_id.or(default_current_term_id);
        let mut ctx = crate::expr::ExprContext::with_variable_map(
            None,
            current_path,
            &[],
            variable_map,
        )
        .with_builder(builder)
        .with_occurs_index(self.current_occurs_index)
        .with_in_array(self.in_array_context)
        .with_current_bit_pos(bit_pos)
        .with_schema(schema)
        .with_lookahead(Some(&la_fn))
        .with_enclosing_lengths(enclosing_lengths)
        .with_function_registry_opt(function_registry);
        if let Some(tid) = eff_term_id {
            ctx = ctx.with_current_term(tid);
        }
        if let Some(ns) = namespaces.or_else(|| {
            eff_term_id.map(|tid| schema.term_namespaces(tid))
        }) {
            ctx = ctx.with_namespaces(ns);
        }
        f(&mut ctx)
    }

    fn format_variable_stmt_error(
        &self,
        e: DFDLError,
        line_opt: Option<usize>,
        stmt_name: &str,
    ) -> DFDLError {
        let msg = alloc::format!("{}", e);
        let src_opt = self.schema.source_name();
        match (line_opt, src_opt) {
            (Some(line), Some(src)) => DFDLError::new(
                e.kind,
                &alloc::format!("{} in {} (Location line {} in {})", msg, stmt_name, line, src),
            ),
            (Some(line), None) => DFDLError::new(
                e.kind,
                &alloc::format!("{} in {} (Location line {})", msg, stmt_name, line),
            ),
            (None, Some(src)) => {
                DFDLError::new(e.kind, &alloc::format!("{} in {} (in {})", msg, stmt_name, src))
            }
            (None, None) => e,
        }
    }

    /// Executes the `dfdl:setVariable` statements attached to `term`. Relative paths resolve
    /// from the element `elem_name` when the statement belongs to a just-parsed element.
    pub(crate) fn execute_set_variables(
        &mut self,
        term: &SemanticTerm,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<()> {
        if !term.stmt_flags.has_set_variables() {
            return Ok(());
        }
        let Some(set_vars) = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.set_vars.as_deref())
        else {
            return Ok(());
        };
        if set_vars.is_empty() {
            return Ok(());
        }
        let schema = self.schema;
        self.cached_var_length = None;
        for stmt in set_vars {
            let slot_opt = stmt.slot;
            let vmap = self
                .active_variable_map
                .as_ref()
                .unwrap_or_else(|| schema.variable_map());
            let is_unparse_only = slot_opt
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(&stmt.var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                })
                .is_some_and(|var| {
                    var.direction == crate::expr::variables::VariableDirection::UnparseOnly
                });
            if is_unparse_only {
                continue;
            }
            let ast_opt = stmt
                .expr_id
                .and_then(|eid| schema.expr_entry(eid))
                .and_then(|e| e.ast.as_ref());
            let evaluated = if let Some(ast) = ast_opt {
                let current_path = if ast.needs_infoset_doc() {
                    builder.try_current_path_for_element(elem_name)?
                } else {
                    crate::types::InfosetPath::root()
                };
                self.with_expr_context(
                    builder,
                    &current_path,
                    Some(term.id),
                    None,
                    |ctx| crate::expr::eval_expr(ast, ctx),
                )
                .map_err(|e| {
                    self.format_variable_stmt_error(e, stmt.source_line, "dfdl:setVariable")
                })?
            } else {
                DfdlValue::String(stmt.literal_value.clone().unwrap_or_default())
            };
            self.cached_var_length = None;
            if let Some(slot) = slot_opt {
                self.variable_map_mut()
                    .set_variable_validated_slot(slot, evaluated, true)?;
            } else {
                self.variable_map_mut()
                    .set_variable_validated(&stmt.var_name, evaluated, true)?;
            }
            let drained = core::mem::take(&mut self.variable_map_mut().warnings);
            self.warnings.extend(drained);
        }
        Ok(())
    }

    /// Executes `dfdl:newVariableInstance` statements attached to `term` (§7.7).
    pub(crate) fn execute_new_variable_instances(
        &mut self,
        term: &SemanticTerm,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<()> {
        if !term.stmt_flags.has_new_variable_instances() {
            return Ok(());
        }
        let Some(nvi_vars) = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.nvi_vars.as_deref())
        else {
            return Ok(());
        };
        if nvi_vars.is_empty() {
            return Ok(());
        }
        let schema = self.schema;
        self.cached_var_length = None;
        for (idx, stmt) in nvi_vars.iter().enumerate() {
            let slot_opt = stmt.slot;
            let vmap = self
                .active_variable_map
                .as_ref()
                .unwrap_or_else(|| schema.variable_map());
            let is_unparse_only = slot_opt
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(&stmt.var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                })
                .is_some_and(|var| {
                    var.direction == crate::expr::variables::VariableDirection::UnparseOnly
                });
            if is_unparse_only {
                continue;
            }
            let ast_opt = stmt
                .expr_id
                .and_then(|eid| schema.expr_entry(eid))
                .and_then(|e| e.ast.as_ref());
            let eval_res = if let Some(ast) = ast_opt {
                let current_path = if ast.needs_infoset_doc() {
                    builder.try_current_path_for_element(elem_name)?
                } else {
                    crate::types::InfosetPath::root()
                };
                self.with_expr_context(
                    builder,
                    &current_path,
                    Some(term.id),
                    None,
                    |ctx| crate::expr::eval_expr(ast, ctx),
                )
                .map(Some)
                .map_err(|e| {
                    self.format_variable_stmt_error(
                        e,
                        stmt.source_line,
                        "dfdl:newVariableInstance",
                    )
                })
            } else {
                Ok(stmt
                    .literal_value
                    .as_ref()
                    .map(|raw_str| DfdlValue::String(raw_str.clone())))
            };
            let evaluated = match eval_res {
                Ok(val) => val,
                Err(e) => {
                    self.pop_new_variable_instances_up_to(term, idx);
                    return Err(e);
                }
            };
            let nvi_res = if let Some(slot) = slot_opt {
                self.variable_map_mut()
                    .new_variable_instance_slot(slot, evaluated)
            } else {
                self.variable_map_mut()
                    .new_variable_instance(&stmt.var_name, evaluated)
            };
            if let Err(e) = nvi_res {
                self.pop_new_variable_instances_up_to(term, idx);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Pops the first `limit` `dfdl:newVariableInstance` bindings attached to `term` in reverse order.
    fn pop_new_variable_instances_up_to(&mut self, term: &SemanticTerm, limit: usize) {
        if !term.stmt_flags.has_new_variable_instances() {
            return;
        }
        let Some(nvi_vars) = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.nvi_vars.as_deref())
        else {
            return;
        };
        let count = limit.min(nvi_vars.len());
        if count == 0 {
            return;
        }
        self.cached_var_length = None;
        let slice = crate::util::get_slice_checked(nvi_vars, 0, count).unwrap_or(&[]);
        for stmt in slice.iter().rev() {
            let vmap = self.variable_map();
            let is_unparse_only = stmt
                .slot
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(&stmt.var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                })
                .is_some_and(|var| var.direction == crate::expr::variables::VariableDirection::UnparseOnly);
            if is_unparse_only {
                continue;
            }
            if let Some(slot) = stmt.slot {
                self.variable_map_mut().pop_variable_instance_slot(slot);
            } else {
                self.variable_map_mut().pop_variable_instance(&stmt.var_name);
            }
        }
    }

    /// Pops `dfdl:newVariableInstance` statements attached to `term` (§7.7).
    #[inline]
    pub(crate) fn pop_new_variable_instances(&mut self, term: &SemanticTerm) {
        if !term.stmt_flags.has_new_variable_instances() {
            return;
        }
        let Some(nvi_vars) = self
            .schema
            .statement_plan(term.id)
            .and_then(|sp| sp.nvi_vars.as_deref())
        else {
            return;
        };
        if nvi_vars.is_empty() {
            return;
        }
        self.pop_new_variable_instances_up_to(term, nvi_vars.len());
    }

    /// Marks the relevant Point of Uncertainty as discriminated when an initiator matches.
    ///
    /// Per DFDL v1.0 §14.3.1 & §15:
    /// - If the enclosing sequence or choice has `dfdl:initiatedContent="yes"`, matching
    ///   an optional occurrence's initiator discriminates that occurrence Point of Uncertainty.
    /// - If an enclosing choice has `dfdl:initiatedContent="yes"`, matching an alternative's
    ///   initiator discriminates that choice Point of Uncertainty.
    ///
    /// Records initiator discrimination against ONLY the immediate enclosing PoU (§14.3.1, §15.1.1).
    pub(crate) fn on_initiator_matched(
        &mut self,
        _is_occurrence_pou: bool,
        parent_initiated_content: bool,
    ) {
        if !parent_initiated_content {
            return;
        }
        let len = self.pou_stack.len();
        if let Some(last) = self.pou_stack.last_mut() {
            match last.kind {
                PouKind::Choice {
                    initiated_content: true,
                } => {
                    last.is_discriminated = true;
                }
                PouKind::Occurrence {
                    initiated_content: true,
                } => {
                    last.is_discriminated = true;
                    if let Some(enclosing) = len.checked_sub(2).and_then(|idx| self.pou_stack.get_mut(idx)) {
                        if matches!(
                            enclosing.kind,
                            PouKind::Choice {
                                initiated_content: true
                            }
                        ) {
                            enclosing.is_discriminated = true;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Applies precomputed DFDL §12 left framing (`leadingSkip`, automatic alignment fill,
    /// and post-alignment `bitOrder` boundary check).
    pub(crate) fn apply_term_left_framing(
        &mut self,
        framing: &crate::schema::semantic::FramingPlan,
    ) -> DFDLResult<()> {
        if framing.leading_skip_bits > 0 {
            self.reader.skip_bits(framing.leading_skip_bits)?;
        }
        let pad = framing.alignment_pad_bits(self.alignment_bit_position());
        if pad > 0 {
            self.reader.skip_bits(pad)?;
        }
        self.ensure_bit_order(framing.bit_order)
    }

    /// Returns the authoritative precomputed SIR [`FramingPlan`] for `id` or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_framing_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<crate::schema::semantic::FramingPlan> {
        self.schema.framing_plan(id).copied().ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal Semantic IR invariant violation: missing FramingPlan for term",
            )
        })
    }

    /// Returns the authoritative precomputed SIR [`OccurrencePlan`] for `id` or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_occurrence_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&crate::schema::semantic::OccurrencePlan> {
        self.schema.occurrence_plan(id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal Semantic IR invariant violation: missing OccurrencePlan for element",
            )
        })
    }

    /// Returns the authoritative precomputed SIR [`CompiledValidationPlan`] for `id` or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_validation_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&crate::schema::semantic::CompiledValidationPlan> {
        self.schema.validation_plan(id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal Semantic IR invariant violation: missing CompiledValidationPlan for element",
            )
        })
    }

    /// Returns the authoritative precomputed SIR [`StatementPlan`] for `id` or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_statement_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&crate::schema::semantic::StatementPlan> {
        self.schema.statement_plan(id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal Semantic IR invariant violation: missing StatementPlan for term",
            )
        })
    }

    /// Skips `trailingSkip` bits after a term's own terminator and before post-parse statements.
    pub(crate) fn apply_term_trailing_skip(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        let framing = self.require_framing_plan(term.id)?;
        if framing.trailing_skip_bits > 0 {
            self.ensure_bit_order(framing.bit_order)?;
            self.reader.skip_bits(framing.trailing_skip_bits)?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn parse_term_inner(&mut self, id: NodeId, builder: &mut InfosetBuilder) -> DFDLResult<()> {
        self.parse_term_inner_with_parent(id, builder, false)
    }

    fn parse_term_inner_with_parent(
        &mut self,
        id: NodeId,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let term = self.schema.semantic_term(id).ok_or_else(|| {
            if self.schema.has_term_slot(id) {
                DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal Semantic IR invariant violation: missing SemanticTerm for term",
                )
            } else {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Term NodeId missing from compiled schema graph",
                )
            }
        })?;
        self.current_term_id = Some(id);

        let prev_in_hidden = self.in_hidden_group;
        if term.framing.is_hidden {
            self.in_hidden_group = true;
        }
        // Elements scope NVI per occurrence inside parse_single_element_occurrence so
        // sequence element members get NVI too and array iterations stay isolated.
        let is_element = term.is_element();
        let has_nvi = !is_element && term.stmt_flags.has_new_variable_instances();
        let mut nvi_pushed = false;

        let outer_res: DFDLResult<()> = (|| {
        let outer_saved_bit_order = self.reader.bit_order();
        if !is_element
            && !self.force_general_exec
            && !parent_initiated_content
            && !term.stmt_flags.has_any()
        {
            if let SemanticTermKind::Sequence(ref seq) = term.kind {
                if seq.fixed_binary.is_some() {
                    let framing = self.require_framing_plan(id)?;
                    if framing.bit_order != outer_saved_bit_order
                        && self.alignment_bit_position().is_multiple_of(8)
                    {
                        self.reader.set_bit_order(framing.bit_order);
                    }
                    self.apply_term_left_framing(&framing)?;
                    if self.try_parse_fixed_binary_sequence(term, builder)? {
                        if self.reader.bit_order() != outer_saved_bit_order
                            && self.alignment_bit_position().is_multiple_of(8)
                        {
                            self.reader.set_bit_order(outer_saved_bit_order);
                        }
                        return Ok(());
                    }
                    self.evaluate_dynamic_bo_enc_sir(term, builder, None, false)?;
                    let res = self.parse_sequence_term(
                        term,
                        seq,
                        builder,
                        parent_initiated_content,
                    );
                    if res.is_ok()
                        && self.reader.bit_order() != outer_saved_bit_order
                        && self.alignment_bit_position().is_multiple_of(8)
                    {
                        self.reader.set_bit_order(outer_saved_bit_order);
                    }
                    return res;
                }
            }
        }
        if !is_element {
            if term.stmt_flags.has_pattern_statements() {
                self.evaluate_dynamic_bo_enc_sir(term, builder, None, false)?;
            }
            // DFDL §9.5.1: Pattern statements evaluate before NVI, setVariable, and left framing.
            if term.stmt_flags.has_pattern_discriminator() {
                self.evaluate_discriminator(term, None, builder)?;
            }
            if term.stmt_flags.has_pattern_asserts() {
                self.evaluate_pattern_asserts(term, None, builder)?;
            }

            let pre_body_res: DFDLResult<()> = (|| {
                if has_nvi {
                    self.execute_new_variable_instances(term, builder, None)?;
                    nvi_pushed = true;
                }
                if term.stmt_flags.has_set_variables() {
                    self.execute_set_variables(term, builder, None)?;
                }
                self.evaluate_dynamic_bo_enc_sir(term, builder, None, false)?;
                let framing = self.require_framing_plan(id)?;
                if framing.bit_order != outer_saved_bit_order
                    && self.alignment_bit_position().is_multiple_of(8)
                {
                    self.reader.set_bit_order(framing.bit_order);
                }
                // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
                self.apply_term_left_framing(&framing)?;
                Ok(())
            })();
            if let Err(ref orig_err) = pre_body_res {
                if !orig_err.is_fatal() && term.stmt_flags.has_expr_discriminator() {
                    if let Err(disc_err) = self.evaluate_discriminator(term, None, builder) {
                        if disc_err.is_fatal() {
                            return Err(disc_err);
                        }
                    }
                }
            }
            pre_body_res?;
        }

        let res = match &term.kind {
            SemanticTermKind::SimpleElement { .. }
            | SemanticTermKind::ComplexElement { .. } => {
                self.parse_element(term, builder, parent_initiated_content)
            }
            SemanticTermKind::Sequence(seq) => {
                self.parse_sequence_term(term, seq, builder, parent_initiated_content)
            }
            SemanticTermKind::Choice(choice) => {
                self.parse_choice_term(term, choice, builder, parent_initiated_content)
            }
            SemanticTermKind::GroupRef(gref) => self.parse_group_ref_term(
                term,
                gref.immediate_target,
                builder,
                parent_initiated_content,
            ),
        };

        if res.is_ok()
            && !is_element
            && self.reader.bit_order() != outer_saved_bit_order
            && self.alignment_bit_position().is_multiple_of(8)
        {
            self.reader.set_bit_order(outer_saved_bit_order);
        }

        res
        })();

        if nvi_pushed {
            self.pop_new_variable_instances(term);
        }

        self.in_hidden_group = prev_in_hidden;
        outer_res
    }

    /// Executes a closure using a child [`ParserEngine`] bound to a sub-stream [`BitReader`].
    ///
    /// Preserves parser engine execution state (schema, occurring indices,
    /// in-scope delimiters, and enclosing complexes) while synchronizing mutated variable state
    /// back upon completion.
    ///
    /// # Arguments
    ///
    /// * `sub_reader` - The bit reader over the transformed or partitioned byte slice.
    /// * `f` - The execution closure to evaluate against the sub-engine.
    ///
    /// # Returns
    ///
    /// The result of evaluating `f`.
    pub(crate) fn run_sub_engine<F, R>(
        &mut self,
        sub_reader: &mut BitReader<crate::io::SliceByteSource<'_>>,
        f: F,
    ) -> R
    where
        F: FnOnce(&mut ParserEngine<'_>) -> R,
    {
        let mut sub_engine = ParserEngine {
            schema: self.schema,
            reader: sub_reader,
            active_variable_map: self.active_variable_map.clone(),
            current_occurs_index: self.current_occurs_index,
            in_array_context: self.in_array_context,
            has_following_enclosing_sibling: false,
            in_scope_delimiters: Vec::new(),
            in_scope_terminators: Vec::new(),
            pou_stack: self.pou_stack.clone(),
            validation_mode: self.validation_mode,
            delim_encoding: self.delim_encoding.clone(),
            delim_ignore_case: self.delim_ignore_case,
            allow_expression_result_coercion: self.allow_expression_result_coercion,
            enclosing_complex_elements: self.enclosing_complex_elements.clone(),
            validation_errors: self.validation_errors.clone(),
            validation_errors_dropped: self.validation_errors_dropped,
            cached_var_length: self.cached_var_length,
            regex_scratch: crate::pattern::RegexScratch::new(),
            dynamic_overrides: self.dynamic_overrides.clone(),
            current_term_id: self.current_term_id,
            warnings: Vec::new(),
            in_hidden_group: self.in_hidden_group,
            outer_bounded_terminators: self.outer_bounded_terminators,
            layer_bit_origin: 0,
            suppress_own_terminator: false,
            function_registry: self.function_registry,
            layer_registry: self.layer_registry,
            #[cfg(test)]
            force_general_expr_eval: self.force_general_expr_eval,
            force_general_exec: self.force_general_exec,
            fused_sequence_hits: 0,
            fused_sequence_fallbacks: 0,
        };
        let res = f(&mut sub_engine);
        self.fused_sequence_hits = self
            .fused_sequence_hits
            .saturating_add(sub_engine.fused_sequence_hits);
        self.fused_sequence_fallbacks = self
            .fused_sequence_fallbacks
            .saturating_add(sub_engine.fused_sequence_fallbacks);
        if sub_engine.active_variable_map.is_some() {
            self.active_variable_map = sub_engine.active_variable_map;
        }
        self.cached_var_length = None;
        self.pou_stack = sub_engine.pou_stack;
        self.validation_errors = sub_engine.validation_errors;
        self.validation_errors_dropped = sub_engine.validation_errors_dropped;
        self.warnings.extend(sub_engine.warnings);
        res
    }

    /// Returns `true` when at document EOF and `documentFinalTerminatorCanBeMissing`
    /// allows omitting a delimiter/terminator because no enclosing terminator is in scope.
    #[inline]
    pub(crate) fn can_omit_document_final_terminator_sir(&self, term: &SemanticTerm) -> bool {
        self.reader.is_document_eof()
            && term.framing.document_final_terminator_can_be_missing
            && self.in_scope_terminators.is_empty()
            && self.outer_bounded_terminators == 0
    }

    /// Validates that the reader is on a byte boundary before switching `dfdl:bitOrder` to `target` (§11.3, §11.4).
    pub(crate) fn ensure_bit_order(
        &mut self,
        target: crate::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        if self.reader.bit_order() != target {
            crate::kernel::shared::framing::check_bit_order_byte_boundary(
                self.alignment_bit_position(),
            )?;
            self.reader.set_bit_order(target);
        }
        Ok(())
    }

    /// Returns `true` when `delim` is empty or contains only `%ES;` alternatives (§12.1.3).
    #[inline]
    pub(crate) fn is_empty_only_delimiter(delim: &str) -> bool {
        delim.is_empty() || delim.split_whitespace().all(|tok| tok == "%ES;")
    }

    /// Returns `true` when a single delimiter alternative can match zero characters (`%ES;` or `%WSP*;`).
    #[inline]
    pub(crate) fn delim_token_matches_empty(tok: &str) -> bool {
        delimiters::delim_token_matches_empty(tok)
    }
}

