//! DFDL Runtime Unparser Engine.
//!
//! Serializes an in-memory DFDL Infoset (`InfosetDocument`) into an outgoing bitstream (`BitWriter`)
//! according to a compiled schema graph (`CompiledSchema`).
//!
//! Aligned with DFDL 1.0 Specification §11, §12. Panic-free `#![no_std]` + `alloc`.
//!
//! Normative reference: [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124), [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212).

pub mod element;
pub mod framing;
pub(crate) mod groups;
pub(crate) mod measure;
mod prefix;
pub mod suspensions;
#[cfg(test)]
mod tests;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::traits::ByteSink;
use crate::io::VecByteSink;
use crate::schema::ir::{CompiledSchema, NodeId, TermKind};

pub use element::measure_element_content_bits;
pub use framing::decode_unparse_delimiter;
pub(crate) use framing::{fill_byte_value, write_fill_padding};
use element::validate_unparse_value;

/// Returns the effective unparse default value for an element (`default` attribute or
/// `fixed` value per DFDL §9.4.2 / §16).
#[inline]
pub(super) fn effective_default_value<'b>(
    el: &'b crate::schema::ir::CompiledElement,
    props: &'b crate::schema::ir::ResolvedProperties,
) -> Option<&'b DfdlValue> {
    el.default_value.as_ref().or_else(|| props.fixed_value())
}

/// Returns `true` when an unparsed simple element has effective `Text` representation
/// (`xs:string`, or `Representation::Text` for non-`xs:hexBinary` types).
#[inline]
pub(super) fn is_effective_text_simple(
    val: &DfdlValue,
    simple_type: Option<crate::infoset::DfdlSimpleType>,
    props: &crate::schema::ir::ResolvedProperties,
) -> bool {
    simple_type == Some(crate::infoset::DfdlSimpleType::String)
        || matches!(val, DfdlValue::String(_))
        || (props.representation == crate::schema::ir::Representation::Text
            && !matches!(val, DfdlValue::HexBinary(_))
            && simple_type != Some(crate::infoset::DfdlSimpleType::HexBinary))
}

/// Returns `true` if `err` is a byte-boundary `bitOrder` RSDE or manual MTA alignment error
/// that may resolve when probing a nested variable-width prefix at the next byte boundary.
#[inline]
pub(super) fn is_nested_prefix_alignment_probe_err(err: &DFDLError) -> bool {
    matches!(
        (err.kind, err.code),
        (
            DFDLErrorKind::SchemaDefinition | DFDLErrorKind::Unparse,
            Some(crate::error::DFDLErrorCode::NotByteAligned)
        )
    )
}

/// Sparse per-element runtime property overrides evaluated from DFDL expressions,
/// avoiding cloning an entire [`crate::schema::ir::ResolvedProperties`] struct on dynamic unparsed elements.
#[derive(Debug, Clone, Default)]
pub(crate) struct DynamicUnparseOverrides {
    pub(crate) encoding: Option<crate::encoding::EncodingKind>,
    pub(crate) byte_order: Option<crate::io::traits::ByteOrder>,
    pub(crate) fill_byte: Option<u8>,
}

/// Lightweight path frame stored on [`UnparserEngine::path_stack`].
pub(crate) type UnparsePathFrame<'a> = (&'a str, Option<alloc::borrow::Cow<'a, str>>, Option<usize>);

/// DFDL Runtime Streaming Unparser Engine.
pub struct UnparserEngine<'a> {
    pub(crate) schema: &'a CompiledSchema,
    pub(crate) writer: &'a mut BitWriter<dyn ByteSink + 'a>,
    pub(crate) active_variable_map: Option<crate::expr::variables::VariableMap>,
    pub(crate) doc: Option<&'a InfosetDocument>,
    pub(crate) base_path: crate::types::InfosetPath,
    pub(crate) current_path: crate::types::InfosetPath,
    pub(crate) path_stack: Vec<UnparsePathFrame<'a>>,
    pub(crate) current_occurs_index: usize,
    pub(crate) in_array_context: bool,
    pub(crate) suppress_stop_value_side_effects: bool,
    pub(crate) child_cursor: usize,
    pub(crate) active_delimiters: Vec<(String, bool, bool)>,
    pub(crate) current_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    pub(crate) ovc_values: crate::kernel::unparser::suspensions::UndoMap<alloc::string::String, DfdlValue>,
    /// Canonical infoset-path -> unparse start bit offset (before alignment/framing) for `contentLength`/`valueLength`.
    pub(crate) unparsed_start_bits: alloc::collections::BTreeMap<alloc::string::String, usize>,
    /// Optional raw byte payload override used by `emit_direct_stop_value` for `%#rXX;` entities.
    pub(crate) raw_stop_bytes_override: Option<Vec<u8>>,
    pub(crate) content_length_cache: core::cell::RefCell<crate::expr::eval::context::ContentLengthCache>,
    pub(crate) current_props: Option<&'a crate::schema::ir::ResolvedProperties>,
    pub(crate) validation_mode: crate::kernel::ValidationMode,
    pub(crate) validation_errors: Vec<DFDLError>,
    /// Number of validation diagnostics dropped due to buffer allocation failure.
    pub(crate) validation_errors_dropped: usize,
    /// Sparse runtime overrides for dynamically computed properties on the active term.
    pub(crate) dynamic_overrides: DynamicUnparseOverrides,
    /// True while measuring bit length via a scratch unparser; allows fixed-width OVC fields
    /// whose forward variable/path dependencies are not yet bound to emit zero-width-accurate
    /// placeholders without polluting `ovc_values`.
    pub(crate) measuring_length: bool,
    /// Current active `TermKind::Sequence` nesting depth for cross-sequence OVC bubbling.
    pub(crate) sequence_depth: usize,
    /// Enables verbose debugging trace.
    pub debug_trace: bool,
    /// Runtime warnings emitted during unparsing.
    pub(crate) warnings: Vec<String>,
    /// One-shot guard skipping the next leading prefix/infix separator during suspension replay.
    pub(crate) skip_next_leading_sep: bool,
    /// Optional context-scoped user-defined function registry for expression evaluation.
    pub(crate) function_registry: Option<&'a crate::expr::FunctionRegistry>,
    /// Optional context-scoped layer registry for DFDL layer resolution.
    pub(crate) layer_registry: Option<&'a crate::kernel::layer::LayerRegistry>,
    /// Diagnostic switch disabling fused fixed-binary sequence execution for differential verification.
    pub(crate) force_general_exec: bool,
    /// Number of sequences executed through [`FixedBinarySequencePlan`](crate::schema::semantic::FixedBinarySequencePlan).
    pub(crate) fused_sequence_hits: usize,
    /// Number of sequence entries handled by general execution instead of a fused plan.
    pub(crate) fused_sequence_fallbacks: usize,
}

/// Borrows the schema term's namespace URI when it matches the infoset element's namespace,
/// avoiding per-element heap allocations on the unparser `path_stack`.
#[inline]
pub(crate) fn stack_ns_for<'a>(
    term: &'a crate::schema::ir::CompiledTerm,
    elem: &InfosetElement,
) -> Option<alloc::borrow::Cow<'a, str>> {
    let elem_ns = elem.name.namespace.as_ref()?;
    if let Some(ref term_ns) = term.name.namespace {
        if term_ns == elem_ns {
            return Some(alloc::borrow::Cow::Borrowed(term_ns.as_str()));
        }
    }
    Some(alloc::borrow::Cow::Owned(alloc::string::String::from(
        elem_ns.as_str(),
    )))
}

/// Builds a namespace-aware [`crate::types::PathStep`] from an unparser `path_stack` frame.
#[inline]
pub(crate) fn path_step_from_stack(
    seg: &str,
    ns: Option<&str>,
    idx: Option<usize>,
) -> crate::types::PathStep {
    crate::types::PathStep {
        axis: crate::types::PathAxis::Child,
        target: if let Some(ns_val) = ns {
            crate::types::StepTarget::Clark {
                raw: alloc::format!("{{{}}}{}", ns_val, seg),
                uri: alloc::string::String::from(ns_val),
                local: alloc::string::ToString::to_string(seg),
            }
        } else {
            crate::types::StepTarget::Unprefixed(alloc::string::ToString::to_string(seg))
        },
        index_predicate: idx,
        predicate_expr: None,
        predicate_ast: None,
    }
}

/// Converts an owned [`DfdlValue`] to its string form without formatting through `Display` when already a `String`.
#[inline]
pub(crate) fn value_into_string(val: DfdlValue) -> String {
    match val {
        DfdlValue::String(s) => s,
        other => alloc::format!("{}", other),
    }
}

impl<'a> UnparserEngine<'a> {
    /// Constructs a new [`UnparserEngine`].
    #[inline]
    pub fn new<S: ByteSink + 'a>(
        schema: &'a CompiledSchema,
        writer: &'a mut BitWriter<S>,
    ) -> Self {
        Self {
            active_variable_map: Some(schema.variable_map().fresh_copy()),
            schema,
            writer,
            doc: None,
            base_path: crate::types::InfosetPath::root(),
            current_path: crate::types::InfosetPath::root(),
            path_stack: Vec::new(),
            current_occurs_index: 1,
            in_array_context: false,
            suppress_stop_value_side_effects: false,
            child_cursor: 0,
            active_delimiters: Vec::new(),
            current_namespaces: &[],
            ovc_values: crate::kernel::unparser::suspensions::UndoMap::new(),
            unparsed_start_bits: alloc::collections::BTreeMap::new(),
            raw_stop_bytes_override: None,
            content_length_cache: core::cell::RefCell::new(alloc::collections::BTreeMap::new()),
            current_props: None,
            validation_mode: crate::kernel::ValidationMode::Off,
            validation_errors: Vec::new(),
            validation_errors_dropped: 0,
            dynamic_overrides: DynamicUnparseOverrides::default(),
            measuring_length: false,
            sequence_depth: 0,
            debug_trace: false,
            warnings: Vec::new(),
            skip_next_leading_sep: false,
            function_registry: None,
            layer_registry: None,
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

    /// Returns `(fused_sequence_hits, fused_sequence_fallbacks)` observed by this unparser run.
    #[inline]
    #[must_use]
    pub const fn fused_sequence_stats(&self) -> (usize, usize) {
        (self.fused_sequence_hits, self.fused_sequence_fallbacks)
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

    /// Rebuilds the active structured [`crate::types::InfosetPath`] from `base_path` and `path_stack`.
    pub(crate) fn try_current_infoset_path(&self) -> DFDLResult<crate::types::InfosetPath> {
        let mut p = self.base_path.clone();
        for (seg, ns, idx) in &self.path_stack {
            p.try_push_step(path_step_from_stack(seg, ns.as_deref(), *idx))?;
        }
        Ok(p)
    }

    /// Formats the active infoset path key matching `unparsed_start_bits` entries in a single allocation.
    pub(crate) fn try_current_infoset_path_key(&self) -> DFDLResult<String> {
        let base_steps = self.base_path.steps();
        let is_abs = self.base_path.is_absolute();
        if is_abs && base_steps.is_empty() && self.path_stack.is_empty() {
            return Ok(String::from("/"));
        }

        // Compute upper-bound byte capacity for single-buffer formatting.
        let mut cap = 0usize;
        if is_abs {
            cap = cap.saturating_add(1);
        }
        for step in base_steps {
            let extra = match step.axis {
                crate::types::PathAxis::Child => 0,
                crate::types::PathAxis::Parent => 4,
                crate::types::PathAxis::SelfAxis => 3,
            };
            cap = cap
                .saturating_add(extra)
                .saturating_add(step.raw_target().len())
                .saturating_add(13);
        }
        for (seg, ns, idx) in &self.path_stack {
            cap = cap
                .saturating_add(1)
                .saturating_add(seg.len())
                .saturating_add(ns.as_ref().map_or(0, |n| n.len().saturating_add(2)))
                .saturating_add(if idx.is_some() { 22 } else { 0 });
        }

        let mut out = String::new();
        out.try_reserve(cap).map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                "InfosetPath growth allocation failed",
            )
        })?;

        let mut ubuf = [0u8; 40];
        let mut first = true;
        let write_sep = |dst: &mut String, first_flag: &mut bool| {
            if is_abs || !*first_flag {
                dst.push('/');
            }
            *first_flag = false;
        };

        for step in base_steps {
            write_sep(&mut out, &mut first);
            let target_str = step.raw_target();
            match step.axis {
                crate::types::PathAxis::Parent => {
                    out.push_str("..");
                    if !target_str.is_empty() && target_str != ".." && target_str != "." {
                        out.push('(');
                        out.push_str(target_str);
                        out.push(')');
                    }
                }
                crate::types::PathAxis::SelfAxis => {
                    out.push('.');
                    if !target_str.is_empty() && target_str != "." {
                        out.push('(');
                        out.push_str(target_str);
                        out.push(')');
                    }
                }
                crate::types::PathAxis::Child => {
                    out.push_str(target_str);
                }
            }
            if let Some(ref p) = step.predicate_expr {
                out.push('[');
                out.push_str(p);
                out.push(']');
            } else if let Some(idx) = step.index_predicate {
                out.push('[');
                out.push_str(crate::util::format_u64_stack(idx as u64, &mut ubuf));
                out.push(']');
            }
        }

        for (seg, ns, idx) in &self.path_stack {
            write_sep(&mut out, &mut first);
            if let Some(ns_val) = ns {
                out.push('{');
                out.push_str(ns_val);
                out.push('}');
            }
            out.push_str(seg);
            if let Some(n) = idx {
                out.push('[');
                out.push_str(crate::util::format_u64_stack(*n as u64, &mut ubuf));
                out.push(']');
            }
        }

        Ok(out)
    }

    /// Returns a slice of runtime warnings emitted during unparsing.
    #[inline]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Returns `true` when an element's serialized bit width is strictly independent of its scalar value.
    fn has_value_independent_bit_width(
        term: &crate::schema::CompiledTerm,
        eff_enc: &crate::encoding::EncodingKind,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> bool {
        if props.length_kind == crate::schema::ir::LengthKind::Explicit && props.length.is_some() {
            if props.length_units == crate::schema::ir::LengthUnits::Characters {
                let is_var_width = *eff_enc == crate::encoding::EncodingKind::Utf8
                    || (matches!(
                        eff_enc,
                        crate::encoding::EncodingKind::Utf16Be
                            | crate::encoding::EncodingKind::Utf16Le
                    ) && props.utf16_width() == crate::schema::ir::Utf16Width::Variable);
                if is_var_width {
                    return false;
                }
            }
            if let TermKind::Element(ref el) = term.kind {
                if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                    if *st == crate::infoset::DfdlSimpleType::HexBinary
                        && props.length_units == crate::schema::ir::LengthUnits::Characters
                    {
                        return false;
                    }
                    if props.representation == crate::schema::ir::Representation::Text
                        && (matches!(
                            st,
                            crate::infoset::DfdlSimpleType::Date
                                | crate::infoset::DfdlSimpleType::Time
                                | crate::infoset::DfdlSimpleType::DateTime
                        ) || props.text_number_pattern().is_some())
                    {
                        return false;
                    }
                }
            }
            return true;
        }
        if props.length_kind == crate::schema::ir::LengthKind::Implicit
            && props.representation == crate::schema::ir::Representation::Binary
        {
            if let TermKind::Element(ref el) = term.kind {
                if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                    return matches!(
                        st,
                        crate::infoset::DfdlSimpleType::Boolean
                            | crate::infoset::DfdlSimpleType::Byte
                            | crate::infoset::DfdlSimpleType::UnsignedByte
                            | crate::infoset::DfdlSimpleType::Short
                            | crate::infoset::DfdlSimpleType::UnsignedShort
                            | crate::infoset::DfdlSimpleType::Int
                            | crate::infoset::DfdlSimpleType::UnsignedInt
                            | crate::infoset::DfdlSimpleType::Long
                            | crate::infoset::DfdlSimpleType::UnsignedLong
                            | crate::infoset::DfdlSimpleType::Float
                            | crate::infoset::DfdlSimpleType::Double
                    );
                }
            }
        }
        false
    }

    /// Borrowed effective character encoding for the active unparsed term, applying any dynamic override without cloning.
    #[inline]
    pub(crate) fn eff_encoding_ref<'r>(
        &'r self,
        props: &'r crate::schema::ir::ResolvedProperties,
    ) -> &'r crate::encoding::EncodingKind {
        self.dynamic_overrides.encoding.as_ref().unwrap_or(&props.encoding)
    }

    /// Effective character encoding for the active unparsed term, applying any dynamic override.
    #[inline]
    pub(crate) fn eff_encoding(&self, props: &crate::schema::ir::ResolvedProperties) -> crate::encoding::EncodingKind {
        self.eff_encoding_ref(props).clone()
    }

    /// Effective sub-byte character bit width for the active unparsed term.
    #[inline]
    pub(crate) fn eff_encoding_char_bits(&self, props: &crate::schema::ir::ResolvedProperties) -> Option<usize> {
        match self.dynamic_overrides.encoding {
            Some(ref enc) => enc.char_bits(),
            None => props.encoding_char_bits,
        }
    }

    /// Effective byte order for the active unparsed term, applying any dynamic override.
    #[inline]
    pub(crate) fn eff_byte_order(&self, props: &crate::schema::ir::ResolvedProperties) -> crate::io::traits::ByteOrder {
        self.dynamic_overrides.byte_order.unwrap_or(props.byte_order)
    }

    /// Evaluates dynamic `byteOrder`, `encoding` (including unsignaled UTF-16/UTF-32), and runtime `fillByte` re-encoding (§11.1, §11.3, §12.1).
    pub(crate) fn evaluate_unparse_dynamic_bo_enc(
        &mut self,
        props: &crate::schema::ir::ResolvedProperties,
        reads_byte_order: bool,
    ) -> DFDLResult<()> {
        let dyn_encoding_opt = if let Some(ast) = props.encoding_prop.expr_ast() {
            let mut ctx = self.try_make_expr_context()?;
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            Some(value_into_string(val))
        } else {
            None
        };
        let is_unsignaled_dyn = dyn_encoding_opt
            .as_deref()
            .is_some_and(|dyn_encoding| crate::encoding::EncodingKind::unsignaled_utf_bits(dyn_encoding) != 0);
        let should_eval_bo = props.byte_order_prop.is_expression()
            && (reads_byte_order
                || props.unsignaled_utf_bits() != 0
                || is_unsignaled_dyn
                || props.prefixed_inherits_byte_order());
        if should_eval_bo {
            if let Some(ast) = props.byte_order_prop.expr_ast() {
                let mut ctx = self.try_make_expr_context()?;
                let val = crate::expr::eval_expr(ast, &mut ctx)?;
                let bo = crate::expr::properties::parse_byte_order(&alloc::format!("{}", val))?;
                if props.bit_order == crate::io::traits::BitOrder::LeastSignificantBitFirst
                    && bo == crate::io::traits::ByteOrder::BigEndian
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
                    ));
                }
                self.dynamic_overrides.byte_order = Some(bo);
            }
        }
        let eff_bo = self.eff_byte_order(props);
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
            if let Some(fb) = props.fill_byte_raw() {
                let is_raw = fb.starts_with("%#r") && fb.ends_with(';') && fb.matches(';').count() == 1;
                if !is_raw {
                    let decoded = crate::expr::properties::entities::decode_dfdl_character_entities(fb);
                    if decoded.chars().count() == 1 {
                        if let Some(unmapped) = crate::encoding::find_unmappable_char(&decoded, &parsed_kind) {
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: fillByte character '{}' is not representable in encoding '{}'",
                                unmapped, parsed_kind
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        let encoded = crate::encoding::encode_text_string(&decoded, &parsed_kind);
                        if encoded.len() != 1 {
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: fillByte property must be a single-byte character for encoding '{}', but '{}' takes {} bytes",
                                parsed_kind, decoded, encoded.len()
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if let Some(&b) = encoded.first() {
                            self.dynamic_overrides.fill_byte = Some(b);
                        }
                    }
                }
            }
            self.dynamic_overrides.encoding = Some(parsed_kind);
        } else if props.unsignaled_utf_bits() != 0 {
            let resolved = match (props.unsignaled_utf_bits(), eff_bo) {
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
                _ => props.encoding.clone(),
            };
            self.dynamic_overrides.encoding = Some(resolved);
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn eff_fill_byte_value(
        &self,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<u64> {
        if let Some(b) = self.dynamic_overrides.fill_byte {
            Ok(u64::from(b))
        } else {
            fill_byte_value(props)
        }
    }

    /// Returns a reference to the active variable map, falling back to the compiled schema's default map.
    #[inline]
    pub fn variable_map(&self) -> &crate::expr::variables::VariableMap {
        self.active_variable_map
            .as_ref()
            .unwrap_or(self.schema.variable_map())
    }

    /// Returns a mutable reference to the active variable map, lazily copying from schema if needed.
    #[inline]
    pub fn variable_map_mut(&mut self) -> &mut crate::expr::variables::VariableMap {
        self.active_variable_map
            .get_or_insert_with(|| self.schema.variable_map().fresh_copy())
    }

    /// Sets the validation mode for the unparser (§9.6).
    #[inline]
    pub fn set_validation_mode(&mut self, mode: crate::kernel::ValidationMode) {
        self.validation_mode = mode;
    }

    /// Captures an allocation-free composite checkpoint before attempting a potentially suspendable region.
    #[inline]
    pub(crate) fn checkpoint_for_suspension(&self) -> suspensions::UnparseCheckpoint {
        suspensions::UnparseCheckpoint {
            writer_cp: self.writer.checkpoint(),
            vmap_cp: self
                .active_variable_map
                .as_ref()
                .map(crate::expr::variables::VariableMap::checkpoint),
            ovc_cp: self.ovc_values.checkpoint(),
            val_err_len: self.validation_errors.len(),
            warn_len: self.warnings.len(),
            skip_next_leading_sep: self.skip_next_leading_sep,
        }
    }

    /// Rolls back variable mutations, `ovc_values`, diagnostics, and optionally the output
    /// bitstream (along with `skip_next_leading_sep`) back to `cp`.
    ///
    /// Note: `unparsed_start_bits` anchors are intentionally preserved across suspension rollback
    /// so downstream `contentLength`/`valueLength` expressions referencing an earlier suspended
    /// complex element still observe its start bit offset.
    pub(crate) fn rollback_for_suspension(
        &mut self,
        cp: &suspensions::UnparseCheckpoint,
        rollback_writer: bool,
    ) -> DFDLResult<()> {
        if rollback_writer {
            self.writer.rollback(cp.writer_cp)?;
            self.skip_next_leading_sep = cp.skip_next_leading_sep;
        }
        if let (Some(ref mut vm), Some(vcp)) = (&mut self.active_variable_map, cp.vmap_cp) {
            vm.rollback(vcp);
        }
        self.ovc_values.rollback(cp.ovc_cp);
        self.validation_errors.truncate(cp.val_err_len);
        self.warnings.truncate(cp.warn_len);
        Ok(())
    }

    /// Returns a slice of collected validation errors.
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

    /// Sets an external variable value on the unparser's active variable map (§7.7).
    ///
    /// Per DFDL v1.0 §7.7, an external variable binding overrides the `defaultValue`
    /// of the variable defined by `dfdl:defineVariable`, maintaining its `Defined` state
    /// for subsequent runtime modifications or scoped instantiations.
    pub fn set_external_variable(&mut self, name: &str, value: &str) -> DFDLResult<()> {
        self.variable_map_mut().set_external_variable(name, value)
    }

    /// Sets whether to escalate warnings to errors (daf:escalateWarningsToErrors).
    #[inline]
    pub fn set_escalate_warnings(&mut self, escalate: bool) {
        self.variable_map_mut().escalate_warnings = escalate;
    }

    /// Unparses an [`InfosetDocument`] into the output bitstream, returning `(written_bits, validation_errors)`.
    pub fn unparse_document_with_diagnostics(
        &mut self,
        doc: &'a InfosetDocument,
    ) -> DFDLResult<(usize, Vec<DFDLError>)> {
        self.doc = Some(doc);
        self.current_path = crate::types::InfosetPath::root();
        self.path_stack.clear();
        self.child_cursor = 0;
        let root_term_id = self.schema.root_element_id();
        let root_elem = doc.root.as_ref().ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Cannot unparse an empty InfosetDocument with no root element",
            )
        })?;
        let root_term = self.schema.get_term(root_term_id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        if root_term.name.local_name != root_elem.name.local_name
            || root_term.name.namespace != root_elem.name.namespace
        {
            let expected_qname = match &root_term.name.namespace {
                Some(ns) => alloc::format!("{{{}}}{}", ns.as_str(), root_term.name.local_name),
                None => alloc::format!("{{}}{}", root_term.name.local_name),
            };
            let received_qname = match &root_elem.name.namespace {
                Some(ns) => alloc::format!("{{{}}}{}", ns.as_str(), root_elem.name.local_name),
                None => alloc::format!("{{}}{}", root_elem.name.local_name),
            };
            let msg = alloc::format!(
                "Unparse Error: expected element start '{}', received '{}'",
                expected_qname, received_qname
            );
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        }

        if !root_term.properties.in_scope_namespaces.is_empty() {
            self.current_namespaces = &root_term.properties.in_scope_namespaces;
        }

        self.unparse_element(root_term_id, root_elem)?;
        let written_bits = self.writer.position().0;
        self.writer.flush()?;

        let val_errs = if self.validation_mode != crate::kernel::ValidationMode::Off {
            core::mem::take(&mut self.validation_errors)
        } else {
            Vec::new()
        };

        Ok((written_bits, val_errs))
    }

    /// Unparses an [`InfosetDocument`] into the output bitstream according to the compiled schema.
    pub fn unparse_document(&mut self, doc: &'a InfosetDocument) -> DFDLResult<()> {
        let (_, mut val_errs) = self.unparse_document_with_diagnostics(doc)?;
        if !val_errs.is_empty() {
            let first_val_err = val_errs.remove(0);
            return Err(first_val_err);
        }
        Ok(())
    }

    pub(crate) fn unparse_term(&mut self, term_id: NodeId, parent_elem: &InfosetElement) -> DFDLResult<()> {
        let prev_ns = self.current_namespaces;
        let prev_props = self.current_props;
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_term_internal(term_id, parent_elem);
        self.dynamic_overrides = prev_overrides;
        self.current_props = prev_props;
        self.current_namespaces = prev_ns;
        res
    }

    pub(crate) fn unparse_term_internal(&mut self, term_id: NodeId, parent_elem: &InfosetElement) -> DFDLResult<()> {
        let term = self.schema.get_term(term_id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        self.current_props = Some(&term.properties);

        if !term.properties.in_scope_namespaces.is_empty() {
            self.current_namespaces = &term.properties.in_scope_namespaces;
        }

        let is_element = matches!(term.kind, TermKind::Element(_));

        // Elements scope NVI per occurrence inside unparse_element_with_index_internal so
        // root unparse and sequence element members run NVI cleanly per occurrence.
        let has_nvi =
            !is_element && !term.properties.new_variable_instances_compiled.is_empty();
        if has_nvi {
            self.execute_new_variable_instances(term)?;
        }

        let framing = self.require_framing_plan(term_id)?;

        let outer_res: DFDLResult<()> = (|| {
            let outer_saved_bit_order = self.writer.bit_order();
            if !is_element {
                self.execute_set_variables(term)?;
                self.evaluate_unparse_dynamic_bo_enc(&term.properties, false)?;
                if framing.bit_order != outer_saved_bit_order
                    && self.writer.position().0.checked_rem(8) == Some(0)
                {
                    self.writer.set_bit_order(framing.bit_order);
                }
                self.apply_left_framing(&framing, &term.properties)?;
                if let Some(init) = term.properties.initiator_str() {
                    if !self.resolve_delimiter_string(init, &term.properties)?.is_empty() {
                        self.align_for_delimiter(&term.properties)?;
                        self.write_evaluated_delimiter(init, &term.properties)?;
                    }
                }
            }

            let res = match &term.kind {
                TermKind::Element(ref el) => {
                    self.unparse_element_term_fallback(term, el, term_id, parent_elem)
                }
                TermKind::Sequence(seq) => {
                    if let Some(layer_name) = term.properties.layer() {
                        self.unparse_layered_sequence_term(term, seq, parent_elem, layer_name)
                    } else {
                        self.unparse_sequence_body(term, seq, parent_elem)
                    }
                }
                TermKind::Choice(choice) => {
                    self.unparse_choice_term(term, choice, parent_elem)
                }
                TermKind::GroupRef(target_id) => {
                    self.unparse_group_ref_term(term, *target_id, parent_elem)
                }
            };

            if res.is_ok() && !is_element {
                self.apply_right_framing(&framing, &term.properties, true, outer_saved_bit_order)?;
            }
            res
        })();

        if has_nvi {
            self.pop_new_variable_instances(term);
        }

        outer_res
    }

    fn apply_left_framing(
        &mut self,
        framing: &crate::schema::semantic::FramingPlan,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        if framing.leading_skip_bits > 0 {
            let fill = self.eff_fill_byte_value(props)?;
            write_fill_padding(self.writer, fill, framing.leading_skip_bits)?;
        }
        let pad = framing.alignment_pad_bits(self.writer.position().0);
        if pad > 0 {
            let fill = self.eff_fill_byte_value(props)?;
            write_fill_padding(self.writer, fill, pad)?;
        }
        self.ensure_bit_order(framing.bit_order)
    }

    fn apply_right_framing(
        &mut self,
        framing: &crate::schema::semantic::FramingPlan,
        props: &crate::schema::ir::ResolvedProperties,
        emit_terminator: bool,
        saved_bit_order: crate::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        if emit_terminator && !framing.terminator.is_none() {
            if let Some(term_str) = props.terminator_str() {
                if !self.resolve_delimiter_string(term_str, props)?.is_empty() {
                    self.align_for_delimiter(props)?;
                    self.ensure_bit_order(framing.bit_order)?;
                    self.write_evaluated_delimiter(term_str, props)?;
                }
            }
        }
        if framing.trailing_skip_bits > 0 {
            self.ensure_bit_order(framing.bit_order)?;
            let fill = self.eff_fill_byte_value(props)?;
            write_fill_padding(self.writer, fill, framing.trailing_skip_bits)?;
        }
        if self.writer.bit_order() != saved_bit_order
            && self.writer.position().0.checked_rem(8) == Some(0)
        {
            self.writer.set_bit_order(saved_bit_order);
        }
        Ok(())
    }

    fn unparse_indexed_element_occ(
        &mut self,
        term_id: NodeId,
        elem: &InfosetElement,
        occ: usize,
        is_array: bool,
    ) -> DFDLResult<()> {
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        let occurs_idx = if is_array {
            let oi = occ.saturating_add(1);
            self.current_occurs_index = oi;
            self.in_array_context = true;
            Some(oi)
        } else {
            None
        };
        let res = self.unparse_element_with_index(term_id, elem, occurs_idx);
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        res
    }

    fn unparse_element_term_fallback(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        el: &crate::schema::ir::CompiledElement,
        term_id: NodeId,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let is_stop_value =
            term.properties.occurs_count_kind == crate::schema::ir::OccursCountKind::StopValue;
        let cap_for_branch = if term.properties.occurs_count_kind
            == crate::schema::ir::OccursCountKind::Parsed
            && el.max_occurs == Some(1)
        {
            Some(1)
        } else {
            None
        };
        let (c_start, c_end) =
            self.find_child_elements_range_capped(parent_elem, term_id, cap_for_branch);
        let children_count = c_end.saturating_sub(c_start);
        let is_array = children_count > 1
            || el.max_occurs.is_none()
            || el.max_occurs.is_some_and(|m| m > 1);
        let eff_default = effective_default_value(el, &term.properties);

        if children_count == 0 {
            if term.properties.input_value_calc_prop.is_some() {
                // DFDL §17.1: Absent inputValueCalc elements produce no physical representation.
                return Ok(());
            }
            if term.properties.is_hidden {
                let emit_count = if term.properties.output_value_calc_prop.is_some() {
                    el.min_occurs.max(1)
                } else {
                    el.min_occurs
                };
                for occ in 0..emit_count {
                    let dummy_elem = if el.is_nillable
                        && term.properties.output_value_calc_prop.is_none()
                        && term.properties.use_nil_for_default()
                    {
                        InfosetElement::simple(el.name.clone(), ElementState::Nil)
                            .with_hidden(true)
                    } else if let Some(def_val) = eff_default {
                        InfosetElement::simple(
                            el.name.clone(),
                            ElementState::Value(def_val.clone()),
                        )
                        .with_hidden(true)
                    } else if term.properties.output_value_calc_prop.is_none()
                        && matches!(el.type_ir, crate::schema::ir::CompiledType::Simple(_))
                    {
                        let msg = alloc::format!(
                            "Unparse Error: Required hidden simple element '{}' has no default value, outputValueCalc, or nillable useNilForDefault",
                            el.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                    } else {
                        InfosetElement::complex(el.name.clone()).with_hidden(true)
                    };
                    if let ElementState::Value(ref def_val) = dummy_elem.state {
                        if term.properties.output_value_calc_prop.is_none() {
                            self.record_synth_hidden_value(&el.name, occ, is_array, def_val)?;
                        }
                    }
                    self.unparse_indexed_element_occ(term_id, &dummy_elem, occ, is_array)?;
                }
            } else if term.properties.output_value_calc_prop.is_some() {
                for occ in 0..el.min_occurs {
                    let dummy_elem = if let Some(def_val) = eff_default {
                        InfosetElement::simple(
                            el.name.clone(),
                            ElementState::Value(def_val.clone()),
                        )
                    } else {
                        InfosetElement::complex(el.name.clone())
                    };
                    self.unparse_indexed_element_occ(term_id, &dummy_elem, occ, is_array)?;
                }
            } else if is_stop_value {
                self.push_occurs_underflow_validation(el, 0);
                self.emit_direct_stop_value(term_id)?;
            } else if el.min_occurs > 0
                && !matches!(
                    term.properties.occurs_count_kind,
                    crate::schema::ir::OccursCountKind::Parsed
                        | crate::schema::ir::OccursCountKind::Expression
                )
                && el.is_nillable
                && term.properties.use_nil_for_default()
            {
                let dummy_nil = InfosetElement::simple(el.name.clone(), ElementState::Nil);
                for occ in 0..el.min_occurs {
                    self.unparse_indexed_element_occ(term_id, &dummy_nil, occ, is_array)?;
                }
            } else if el.min_occurs > 0
                && !matches!(
                    term.properties.occurs_count_kind,
                    crate::schema::ir::OccursCountKind::Parsed
                        | crate::schema::ir::OccursCountKind::Expression
                )
                && eff_default.is_some()
            {
                if let Some(def_val) = eff_default {
                    let dummy_def = InfosetElement::simple(
                        el.name.clone(),
                        ElementState::Value(def_val.clone()),
                    );
                    for occ in 0..el.min_occurs {
                        self.unparse_indexed_element_occ(term_id, &dummy_def, occ, is_array)?;
                    }
                }
            } else if el.min_occurs > 0
                && !matches!(
                    term.properties.occurs_count_kind,
                    crate::schema::ir::OccursCountKind::Parsed
                        | crate::schema::ir::OccursCountKind::Expression
                )
                && self.element_can_default_complex(term)
            {
                let dummy_complex = InfosetElement::complex(el.name.clone());
                for occ in 0..el.min_occurs {
                    self.unparse_indexed_element_occ(term_id, &dummy_complex, occ, is_array)?;
                }
            } else if el.min_occurs > 0
                && (eff_default.is_none()
                    || term.properties.occurs_count_kind
                        == crate::schema::ir::OccursCountKind::Expression)
                && term.properties.occurs_count_kind != crate::schema::ir::OccursCountKind::Parsed
            {
                let needed = el.min_occurs.saturating_sub(children_count);
                if let Some(child_node) = parent_elem.children.get(self.child_cursor) {
                    let received = match child_node {
                        InfosetNode::Element(e) => e.name.clark_notation(),
                    };
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                            term.name.clark_notation(), needed, received
                        ),
                    ));
                }
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Required element '{}' (minOccurs={}) missing from infoset: Expected element start event for '{}', Expected {} additional, received element end event / received array end event for '{}'",
                        term.name.clark_notation(),
                        el.min_occurs,
                        term.name.clark_notation(),
                        needed,
                        parent_elem.name.clark_notation()
                    ),
                ));
            } else if term.properties.occurs_count_kind == crate::schema::ir::OccursCountKind::Parsed
                && el.min_occurs > 0
            {
                self.push_occurs_underflow_validation(el, 0);
            }
            return Ok(());
        }

        let can_use_nil_default = el.is_nillable && term.properties.use_nil_for_default();
        let can_default_complex = self.element_can_default_complex(term);
        let has_ovc = term.properties.output_value_calc_prop.is_some();
        if !matches!(
            term.properties.occurs_count_kind,
            crate::schema::ir::OccursCountKind::Parsed
                | crate::schema::ir::OccursCountKind::StopValue
        ) {
            let is_expr_ock =
                term.properties.occurs_count_kind == crate::schema::ir::OccursCountKind::Expression;
            if !is_expr_ock
                && children_count < el.min_occurs
                && eff_default.is_none()
                && !can_use_nil_default
                && !can_default_complex
                && !has_ovc
            {
                let needed = el.min_occurs.saturating_sub(children_count);
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Expected at least {} occurrence(s) of element '{}' (Expected element start event for '{}', Expected {} additional, received array end event / received element end event for '{}'), but found {}",
                        el.min_occurs,
                        el.name.local_name,
                        el.name.clark_notation(),
                        needed,
                        parent_elem.name.clark_notation(),
                        children_count
                    ),
                ));
            }
            if is_expr_ock {
                self.record_occurs_bounds_validation(el, children_count);
            } else if let Some(max) = el.max_occurs {
                if children_count > max {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Expected array end event for '{}' (or expected element end for '{}'), received element start event for '{}' (found {} occurrences exceeding maxOccurs {})",
                            el.name.local_name,
                            parent_elem.name.clark_notation(),
                            el.name.clark_notation(),
                            children_count,
                            max
                        ),
                    ));
                }
            }
        } else {
            self.record_occurs_bounds_validation(el, children_count);
        }
        if let Some(children_slice) = parent_elem.children.get(c_start..c_end) {
            for (idx, child_node) in children_slice.iter().enumerate() {
                let InfosetNode::Element(ref child_elem) = child_node;
                self.unparse_indexed_element_occ(term_id, child_elem, idx, is_array)?;
            }
        }
        if children_count < el.min_occurs
            && !matches!(
                term.properties.occurs_count_kind,
                crate::schema::ir::OccursCountKind::Parsed
                    | crate::schema::ir::OccursCountKind::StopValue
                    | crate::schema::ir::OccursCountKind::Expression
            )
        {
            let synth_elem_template = if has_ovc {
                eff_default
                    .map(|dv| {
                        InfosetElement::simple(el.name.clone(), ElementState::Value(dv.clone()))
                    })
                    .or_else(|| {
                        Some(InfosetElement::simple(el.name.clone(), ElementState::NoValue))
                    })
            } else if can_use_nil_default {
                Some(InfosetElement::simple(el.name.clone(), ElementState::Nil))
            } else if let Some(def_val) = eff_default {
                Some(InfosetElement::simple(
                    el.name.clone(),
                    ElementState::Value(def_val.clone()),
                ))
            } else if can_default_complex {
                Some(InfosetElement::complex(el.name.clone()))
            } else {
                None
            };
            if let Some(dummy) = synth_elem_template {
                for occ in children_count..el.min_occurs {
                    self.unparse_indexed_element_occ(term_id, &dummy, occ, is_array)?;
                }
            }
        }
        if is_stop_value {
            self.emit_direct_stop_value(term_id)?;
        }
        Ok(())
    }

    fn push_occurs_underflow_validation(
        &mut self,
        el: &crate::schema::ir::CompiledElement,
        count: usize,
    ) {
        if self.validation_mode != crate::kernel::ValidationMode::Off && count < el.min_occurs {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                el.name.local_name, count, el.min_occurs
            );
            let _ = crate::util::try_push(
                &mut self.validation_errors,
                DFDLError::new(DFDLErrorKind::Validation, &msg),
            );
        }
    }

    fn record_occurs_bounds_validation(
        &mut self,
        el: &crate::schema::ir::CompiledElement,
        count: usize,
    ) {
        if self.validation_mode == crate::kernel::ValidationMode::Off {
            return;
        }
        self.push_occurs_underflow_validation(el, count);
        if let Some(max) = el.max_occurs {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    el.name.local_name, count, max
                );
                let _ = crate::util::try_push(
                    &mut self.validation_errors,
                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                );
            }
        }
    }

    fn unparse_layered_sequence_term(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        seq: &crate::schema::ir::CompiledSequence,
        parent_elem: &InfosetElement,
        layer_name: &str,
    ) -> DFDLResult<()> {
        let Some(layer) = self.find_layer(layer_name) else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Layer '{}' is not registered", layer_name),
            ));
        };
        let sink = VecByteSink::new();
        let eff_bo = self.eff_byte_order(&term.properties);
        let mut sub_writer =
            crate::io::bitstream::BitWriter::new(sink, self.writer.bit_order(), eff_bo);
        let mut sub_unparser = UnparserEngine::new(self.schema, &mut sub_writer);
        sub_unparser.doc = self.doc;
        sub_unparser.base_path = self.base_path.clone();
        sub_unparser.current_path = self.current_path.clone();
        sub_unparser.path_stack = self.path_stack.clone();
        sub_unparser.current_namespaces = self.current_namespaces;
        sub_unparser.current_occurs_index = self.current_occurs_index;
        sub_unparser.in_array_context = self.in_array_context;
        sub_unparser.suppress_stop_value_side_effects = self.suppress_stop_value_side_effects;
        sub_unparser.active_variable_map = self.active_variable_map.clone();
        sub_unparser.ovc_values.replace_map(self.ovc_values.clone_map());
        if self.schema.needs_unparsed_start_bits() {
            sub_unparser.unparsed_start_bits = self.unparsed_start_bits.clone();
        }
        sub_unparser.child_cursor = self.child_cursor;
        sub_unparser.validation_mode = self.validation_mode;
        sub_unparser.dynamic_overrides = self.dynamic_overrides.clone();
        sub_unparser.measuring_length = self.measuring_length;
        sub_unparser.sequence_depth = self.sequence_depth;
        sub_unparser.current_props = self.current_props;
        sub_unparser.debug_trace = self.debug_trace;
        sub_unparser.function_registry = self.function_registry;
        sub_unparser.layer_registry = self.layer_registry;

        sub_unparser.unparse_sequence_body(term, seq, parent_elem)?;

        self.child_cursor = sub_unparser.child_cursor;
        if sub_unparser.active_variable_map.is_some() {
            self.active_variable_map = sub_unparser.active_variable_map;
        }
        for (k, v) in sub_unparser.ovc_values.into_map() {
            self.ovc_values.insert(k, v);
        }
        if self.schema.needs_unparsed_start_bits() {
            for (k, v) in sub_unparser.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
        }
        self.validation_errors.extend(sub_unparser.validation_errors);
        self.warnings.extend(sub_unparser.warnings);

        let bit_length = sub_writer.position().0;
        sub_writer.flush()?;
        let mut buf = sub_writer.into_sink().into_vec();

        let mut ctx = crate::kernel::layer::LayerUnparseContext {
            variable_map: self.variable_map_mut(),
            bit_length,
        };
        layer.unparse_transform(&mut buf, &mut ctx)?;
        self.writer.write_bytes(&buf)
    }

    fn unparse_choice_term(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        choice: &crate::schema::ir::CompiledChoice,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let choice_plan = self.schema.choice_plan(term.id);
        let framing = self.require_framing_plan(term.id)?;

        if choice_plan.is_some_and(crate::schema::semantic::ChoicePlan::has_constant_dispatch_key) {
            if let Some(ref cdk) = term.properties.choice_dispatch_key {
                let w = alloc::format!(
                    "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                    cdk
                );
                if !self.warnings.contains(&w) {
                    self.warnings.push(w);
                }
            }
        }

        let current_child_opt = match parent_elem.children.get(self.child_cursor) {
            Some(InfosetNode::Element(current_child)) => Some(current_child),
            _ => None,
        };
        let chosen_branch_opt = if choice.branches.is_empty() {
            None
        } else {
            let plan = choice_plan.ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: ChoicePlan missing for choice term",
                )
            })?;
            if let Some(current_child) = current_child_opt {
                match plan.select_unparse_branch(&current_child.name) {
                    Some(crate::schema::semantic::ChoiceUnparseMatch::Ambiguous { .. }) => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: UPA Violation: element '{}' is ambiguous across multiple choice branches",
                                current_child.name.local_name
                            ),
                        ));
                    }
                    Some(crate::schema::semantic::ChoiceUnparseMatch::Unique(b_id)) => Some(b_id),
                    None => match plan.default_empty_branch {
                        Some(b_id) => Some(b_id),
                        None => {
                            let branch_list = choice
                                .branches
                                .iter()
                                .filter_map(|&b_id| {
                                    self.schema.get_term(b_id).map(|t| t.name.clark_notation())
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Found next element '{}', expected one of branches: {}",
                                    current_child.name.clark_notation(),
                                    branch_list
                                ),
                            ));
                        }
                    },
                }
            } else if let Some(b_id) = plan.default_empty_branch {
                Some(b_id)
            } else {
                let branch_list = choice
                    .branches
                    .iter()
                    .filter_map(|&b_id| {
                        self.schema.get_term(b_id).map(|t| t.name.clark_notation())
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Expected one of branches: {}, received element end event",
                        branch_list
                    ),
                ));
            }
        };

        let start_pos = self.writer.position().0;
        if let Some(chosen_branch) = chosen_branch_opt {
            let saved_explicit_delims =
                if term.properties.choice_length_kind == crate::schema::ir::LengthKind::Explicit {
                    Some(core::mem::take(&mut self.active_delimiters))
                } else {
                    None
                };
            let saved_delims_len = self.active_delimiters.len();
            if term.properties.choice_length_kind != crate::schema::ir::LengthKind::Explicit {
                if let Some(term_str) = term.properties.terminator_str() {
                    if !term_str.is_empty() {
                        let is_dyn = term
                            .properties
                            .terminator_prop
                            .as_ref()
                            .is_some_and(crate::schema::ir::DfdlProp::is_expression);
                        match self.extract_delimiter_tokens(
                            "terminator",
                            term_str,
                            &term.properties,
                        ) {
                            Ok(term_tokens) => {
                                self.active_delimiters
                                    .extend(term_tokens.into_iter().map(|(tok, ic)| (tok, ic, is_dyn)));
                            }
                            Err(e) if is_dyn && e.is_suspension_retryable() => {}
                            Err(e) => {
                                self.active_delimiters.truncate(saved_delims_len);
                                return Err(e);
                            }
                        }
                    }
                }
            }
            let branch_res = self.unparse_term(chosen_branch, parent_elem);
            if let Some(d) = saved_explicit_delims {
                self.active_delimiters = d;
            } else {
                self.active_delimiters.truncate(saved_delims_len);
            }
            branch_res?;
        }
        let bits_written = self.writer.position().0.saturating_sub(start_pos);
        if let Some(target_bits) = framing.explicit_bits() {
            if bits_written < target_bits {
                self.ensure_bit_order(framing.bit_order)?;
                let pad_bits = target_bits.saturating_sub(bits_written);
                let fill = self.eff_fill_byte_value(&term.properties)?;
                write_fill_padding(self.writer, fill, pad_bits)?;
            } else if bits_written > target_bits {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Choice branch data exceeded choiceLength (wrote {} bits, choiceLength is {} bits)",
                        bits_written, target_bits
                    ),
                ));
            }
        }
        Ok(())
    }

    fn unparse_group_ref_term(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        target_id: NodeId,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let saved_delims_len = self.active_delimiters.len();
        if let Some(term_str) = term.properties.terminator_str() {
            if !term_str.is_empty() {
                let is_dyn = term
                    .properties
                    .terminator_prop
                    .as_ref()
                    .is_some_and(crate::schema::ir::DfdlProp::is_expression);
                match self.extract_delimiter_tokens("terminator", term_str, &term.properties) {
                    Ok(term_tokens) => {
                        self.active_delimiters
                            .extend(term_tokens.into_iter().map(|(tok, ic)| (tok, ic, is_dyn)));
                    }
                    Err(e) if is_dyn && e.is_suspension_retryable() => {}
                    Err(e) => {
                        self.active_delimiters.truncate(saved_delims_len);
                        return Err(e);
                    }
                }
            }
        }
        let g_res = self.unparse_term(target_id, parent_elem);
        self.active_delimiters.truncate(saved_delims_len);
        g_res
    }

    /// Returns the authoritative precomputed SIR [`FramingPlan`](crate::schema::semantic::FramingPlan)
    /// for `id` or fails with `InternalInvariant`.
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

    /// Returns the authoritative precomputed SIR [`CompiledValidationPlan`](crate::schema::semantic::CompiledValidationPlan)
    /// for `id` or fails with `InternalInvariant`.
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

    /// Records schema facet/stringAsXml and `fixed` validation errors during unparse
    /// when validation mode is active (`Limited` or `Full`).
    pub(crate) fn validate_unparse_facets_and_fixed(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
        val: &DfdlValue,
        elem_name: &crate::types::QName,
        require_no_rep_type: bool,
    ) -> DFDLResult<()> {
        if self.suppress_stop_value_side_effects
            || self.validation_mode == crate::kernel::ValidationMode::Off
        {
            return Ok(());
        }
        let vplan = self.require_validation_plan(term.id)?;
        let has_rep = vplan.has_rep_type_mapping;
        let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
        let check_fixed = vplan.has_fixed_constraint;
        let rep_ok = !require_no_rep_type || !has_rep;
        if rep_ok && check_facets {
            let dropped =
                props.push_facet_validation_errors(val, elem_name, None, &mut self.validation_errors);
            self.validation_errors_dropped =
                self.validation_errors_dropped.saturating_add(dropped);
        }
        if check_fixed {
            if let TermKind::Element(ref el) = term.kind {
                if let crate::schema::ir::CompiledType::Simple(st) = el.type_ir {
                    if !props.push_fixed_value_validation_error(
                        val,
                        st,
                        elem_name,
                        None,
                        &mut self.validation_errors,
                    ) {
                        self.validation_errors_dropped =
                            self.validation_errors_dropped.saturating_add(1);
                    }
                }
            }
        }
        Ok(())
    }

    /// Counts the length of a serialized prefixed payload in `props.length_units`, honoring
    /// Validates that the writer is on a byte boundary before switching `dfdl:bitOrder` to `target` (§11.3, §11.4).
    pub(crate) fn ensure_bit_order(
        &mut self,
        target: crate::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        if self.writer.bit_order() != target {
            crate::kernel::shared::framing::check_bit_order_byte_boundary(
                self.writer.position().0,
            )?;
            self.writer.set_bit_order(target);
        }
        Ok(())
    }

    /// Computes payload unit count for prefix length emission from exact bit width and `lengthUnits`,
    /// supporting sub-byte bit widths and `utf16Width="variable"` surrogate-pair character counting.
    pub(crate) fn count_payload_length_units(
        &self,
        payload_bytes: &[u8],
        payload_bits: usize,
        initial_pad_bits: usize,
        init_bo: crate::io::traits::BitOrder,
        src_bit_order: crate::io::traits::BitOrder,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> usize {
        if payload_bits == 0 {
            return 0;
        }
        match props.length_units {
            crate::schema::ir::LengthUnits::Bits => payload_bits,
            crate::schema::ir::LengthUnits::Bytes => payload_bits.div_ceil(8),
            crate::schema::ir::LengthUnits::Characters => {
                if let Some(cb) = self.eff_encoding_char_bits(props) {
                    payload_bits.checked_div(cb).unwrap_or(0)
                } else {
                    let whole_bytes = payload_bits / 8;
                    if whole_bytes == 0 {
                        return 0;
                    }
                    // Extract strictly the unpadded whole payload bytes so synthetic leading
                    // sub-writer offset bits or trailing flushed EOF bits are never decoded.
                    let aligned: alloc::borrow::Cow<'_, [u8]> = if initial_pad_bits.is_multiple_of(8) {
                        alloc::borrow::Cow::Borrowed(
                            payload_bytes
                                .get(..payload_bytes.len().min(whole_bytes))
                                .unwrap_or(payload_bytes),
                        )
                    } else {
                        let mut tmp = crate::io::bitstream::BitWriter::new(
                            VecByteSink::new(),
                            init_bo,
                            crate::io::traits::ByteOrder::BigEndian,
                        );
                        if suspensions::write_bit_chunk(
                            &mut tmp,
                            payload_bytes,
                            payload_bits,
                            initial_pad_bits,
                            init_bo,
                            src_bit_order,
                        )
                        .is_ok()
                        {
                            // Do NOT flush: only complete bytes (`whole_bytes`) are decoded.
                            alloc::borrow::Cow::Owned(tmp.into_sink().into_vec())
                        } else {
                            alloc::borrow::Cow::Borrowed(payload_bytes)
                        }
                    };
                    let eff_enc = self.eff_encoding_ref(props);
                    match eff_enc {
                        crate::encoding::EncodingKind::Utf16Be
                        | crate::encoding::EncodingKind::Utf16Le => {
                            if props.utf16_width() == crate::schema::ir::Utf16Width::Variable {
                                crate::encoding::decode_text_bytes(&aligned, eff_enc).map_or_else(
                                    |_| aligned.len().checked_div(2).unwrap_or(0),
                                    |s| s.chars().count(),
                                )
                            } else {
                                aligned.len().checked_div(2).unwrap_or(0)
                            }
                        }
                        crate::encoding::EncodingKind::Utf32Be
                        | crate::encoding::EncodingKind::Utf32Le => {
                            aligned.len().checked_div(4).unwrap_or(0)
                        }
                        _ => crate::encoding::decode_text_bytes(&aligned, eff_enc)
                            .map_or_else(
                                |_| {
                                    core::str::from_utf8(&aligned)
                                        .map_or(aligned.len(), |s| s.chars().count())
                                },
                                |s| s.chars().count(),
                            ),
                    }
                }
            }
        }
    }

    /// Evaluates a raw delimiter property, selecting the first alternative and decoding entities.
    pub(crate) fn unparse_element(&mut self, term_id: NodeId, elem: &InfosetElement) -> DFDLResult<()> {
        self.unparse_element_with_index(term_id, elem, None)
    }


    pub(crate) fn unparse_element_with_index(
        &mut self,
        term_id: NodeId,
        elem: &InfosetElement,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        let prev_ns = self.current_namespaces;
        let prev_props = self.current_props;
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_element_with_index_internal(term_id, elem, occurs_index);
        self.dynamic_overrides = prev_overrides;
        self.current_props = prev_props;
        self.current_namespaces = prev_ns;
        res
    }

    pub(crate) fn unparse_element_with_index_internal(
        &mut self,
        term_id: NodeId,
        elem: &InfosetElement,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        let term = self.schema.get_term(term_id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        self.current_props = Some(&term.properties);

        if !term.properties.in_scope_namespaces.is_empty() {
            self.current_namespaces = &term.properties.in_scope_namespaces;
        }

        if term.properties.parse_unparse_policy == crate::schema::ir::ParseUnparsePolicy::ParseOnly {
            let msg = alloc::format!(
                "Schema Definition Error: Cannot unparse element '{}' without unparse support (dfdlx:parseUnparsePolicy is 'parseOnly')",
                term.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        // Scope dfdl:newVariableInstance per occurrence before path_stack.push so NVI
        // default expressions observe the enclosing parent element context (§7.7).
        let has_nvi = !self.suppress_stop_value_side_effects
            && !term.properties.new_variable_instances_compiled.is_empty();
        if has_nvi {
            self.execute_new_variable_instances(term)?;
        }

        self.path_stack.push((
            term.name.local_name.as_str(),
            stack_ns_for(term, elem),
            occurs_index,
        ));
        let start_path_key = if self.schema.needs_unparsed_start_bits() {
            let key = self.try_current_infoset_path_key()?;
            self.unparsed_start_bits
                .insert(key.clone(), self.writer.position().0);
            key
        } else {
            String::new()
        };
        #[cfg(feature = "std")]
        if self.debug_trace {
            let _curr_pos = self.writer.position().0;
            std::eprintln!("[UNP_START] elem={}, is_hidden={}, bit_pos={}", term.name.local_name, elem.is_hidden, _curr_pos);
        }
        let saved_delims_len = self.active_delimiters.len();

        let res = (|| {
            if term.properties.input_value_calc_prop.is_some() {
                return self.unparse_ivc_element(term, elem);
            }
            let props = &term.properties;
            self.prepare_element_framing_and_delims(term, props, elem)?;

            let framing = self.require_framing_plan(term_id)?;
            let saved_elem_bit_order = self.writer.bit_order();
            if framing.bit_order != saved_elem_bit_order
                && self.writer.position().0.checked_rem(8) == Some(0)
            {
                self.writer.set_bit_order(framing.bit_order);
            }
            self.apply_left_framing(&framing, props)?;

            if let TermKind::Element(ref el) = term.kind {
                if elem.nil_attribute.is_some() && !el.is_nillable {
                    let msg = alloc::format!(
                        "Unparse Error: Element '{}' defines nil property but is not nillable",
                        el.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                if let crate::schema::ir::CompiledType::Simple(_) = el.type_ir {
                    if !elem.children.is_empty() {
                        let msg = alloc::format!(
                            "Unparse Error: Illegal content for simple element '{}', element cannot have child elements",
                            el.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                    }
                }
            }

            let ovc_resolved = self.resolve_element_ovc(term, props, elem)?;
            let is_nil = ovc_resolved.is_none()
                && (matches!(elem.state, ElementState::Nil) || elem.nil_attribute == Some(true));
            let is_empty_rep =
                !is_nil && self.is_empty_element_content_unparse(term, elem, ovc_resolved.as_ref())?;
            let emit_initiator = if is_nil {
                matches!(
                    props.nil_value_delimiter_policy,
                    crate::schema::ir::NilValueDelimiterPolicy::Initiator
                        | crate::schema::ir::NilValueDelimiterPolicy::Both
                )
            } else if is_empty_rep {
                matches!(
                    props.empty_value_delimiter_policy,
                    crate::schema::ir::EmptyValueDelimiterPolicy::Initiator
                        | crate::schema::ir::EmptyValueDelimiterPolicy::Both
                )
            } else {
                true
            };
            if emit_initiator {
                if let Some(init) = props.initiator_str() {
                    if !self.resolve_delimiter_string(init, props)?.is_empty() {
                        self.align_for_delimiter(props)?;
                        self.write_evaluated_delimiter(init, props)?;
                    }
                }
            }
            if self.schema.needs_unparsed_start_bits() {
                self.unparsed_start_bits
                    .insert(start_path_key, self.writer.position().0);
            }

            if let Some((val, is_measurement_placeholder)) = ovc_resolved {
                self.unparse_ovc_element_content(term, props, elem, val, is_measurement_placeholder)?;
            } else if is_nil {
                self.unparse_nilled_element_content(term, props, elem)?;
            } else {
                match &elem.state {
                    ElementState::Value(val) => {
                        self.unparse_valued_element_content(term, props, elem, val)?;
                    }
                    ElementState::NoValue | ElementState::Absent => {
                        self.unparse_empty_or_default_element_content(term, props, elem, false)?;
                    }
                    ElementState::Empty => {
                        self.unparse_empty_or_default_element_content(term, props, elem, true)?;
                    }
                    ElementState::Nil => {}
                }
            }

            let emit_terminator = if is_nil {
                matches!(
                    props.nil_value_delimiter_policy,
                    crate::schema::ir::NilValueDelimiterPolicy::Terminator
                        | crate::schema::ir::NilValueDelimiterPolicy::Both
                )
            } else if is_empty_rep {
                matches!(
                    props.empty_value_delimiter_policy,
                    crate::schema::ir::EmptyValueDelimiterPolicy::Terminator
                        | crate::schema::ir::EmptyValueDelimiterPolicy::Both
                )
            } else {
                true
            };
            self.apply_right_framing(&framing, props, emit_terminator, saved_elem_bit_order)?;

            if props.output_value_calc_prop.is_none() && !self.suppress_stop_value_side_effects {
                self.execute_set_variables(term)?;
            }
            Ok(())
        })();

        #[cfg(feature = "std")]
        if self.debug_trace {
            std::eprintln!("[UNP_END] elem={}, bit_pos={}", term.name.local_name, self.writer.position().0);
        }
        self.active_delimiters.truncate(saved_delims_len);
        self.path_stack.pop();
        if has_nvi {
            self.pop_new_variable_instances(term);
        }
        res
    }

    fn unparse_ivc_element(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        if let TermKind::Element(ref el) = term.kind {
            if (matches!(elem.state, ElementState::Nil) || elem.nil_attribute.is_some())
                && !el.is_nillable
            {
                let msg = alloc::format!(
                    "Unparse Error: Element '{}' defines nil property but is not nillable",
                    el.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
            if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                if !elem.children.is_empty() {
                    let msg = alloc::format!(
                        "Unparse Error: Illegal content for simple element '{}', element cannot have child elements",
                        el.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                if !matches!(elem.state, ElementState::Nil) && elem.nil_attribute != Some(true) {
                    let ivc_val_opt = match &elem.state {
                        ElementState::Value(v) => Some(v.clone()),
                        ElementState::Empty | ElementState::NoValue | ElementState::Absent => {
                            match st {
                                crate::infoset::DfdlSimpleType::String => {
                                    Some(DfdlValue::String(alloc::string::String::new()))
                                }
                                crate::infoset::DfdlSimpleType::HexBinary => {
                                    Some(DfdlValue::HexBinary(alloc::vec![]))
                                }
                                _ => effective_default_value(el, &term.properties).cloned(),
                            }
                        }
                        ElementState::Nil => None,
                    };
                    if let Some(ref val) = ivc_val_opt {
                        let coerced = crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                            val,
                            st,
                            &term.properties,
                        )
                        .unwrap_or_else(|_| val.clone());
                        validate_unparse_value(
                            &coerced,
                            st,
                            &term.properties,
                            self.schema.max_hex_binary_length_in_bytes(),
                        )?;
                    }
                }
            }
        }
        if !self.suppress_stop_value_side_effects {
            self.execute_set_variables(term)?;
        }
        Ok(())
    }

    fn prepare_element_framing_and_delims(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
        _elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let reads_byte_order = props.representation == crate::schema::ir::Representation::Binary
            && matches!(
                term.kind,
                TermKind::Element(ref el)
                    if matches!(
                        el.type_ir,
                        crate::schema::ir::CompiledType::Simple(st)
                            if !matches!(
                                st,
                                crate::infoset::DfdlSimpleType::HexBinary
                                    | crate::infoset::DfdlSimpleType::String
                            )
                    )
            );
        self.evaluate_unparse_dynamic_bo_enc(props, reads_byte_order)?;

        if let TermKind::Element(ref el) = term.kind {
            if matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
                && matches!(
                    props.length_kind,
                    crate::schema::ir::LengthKind::Explicit
                        | crate::schema::ir::LengthKind::Prefixed
                )
                && props.length_units == crate::schema::ir::LengthUnits::Characters
            {
                let eff_enc = self.eff_encoding_ref(props);
                let is_var = crate::encoding::is_variable_width_encoding(eff_enc)
                    || (props.utf16_width() == crate::schema::ir::Utf16Width::Variable
                        && matches!(
                            eff_enc,
                            crate::encoding::EncodingKind::Utf16Be
                                | crate::encoding::EncodingKind::Utf16Le
                        ));
                if is_var {
                    let kind_str = match props.length_kind {
                        crate::schema::ir::LengthKind::Explicit => "lengthKind 'explicit'",
                        _ => "lengthKind 'prefixed'",
                    };
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Variable width character encoding '{}' with {} and lengthUnits 'characters' is not supported for complex types on element '{}'",
                        eff_enc, kind_str, term.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        if let Some(term_str) = props.terminator_str() {
            if !term_str.is_empty() {
                let is_dyn = props
                    .terminator_prop
                    .as_ref()
                    .is_some_and(crate::schema::ir::DfdlProp::is_expression);
                let can_defer_dyn = is_dyn
                    && (matches!(
                        term.kind,
                        TermKind::Element(ref el)
                            if matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
                    ) || props.output_value_calc_prop.is_some());
                match self.extract_delimiter_tokens("terminator", term_str, props) {
                    Ok(term_tokens) => {
                        self.active_delimiters
                            .extend(term_tokens.into_iter().map(|(tok, ic)| (tok, ic, is_dyn)));
                    }
                    Err(e) if can_defer_dyn && e.is_suspension_retryable() => {}
                    Err(e) => return Err(e),
                }
            }
        }

        let is_simple_string = matches!(
            term.kind,
            TermKind::Element(ref el)
                if matches!(
                    el.type_ir,
                    crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String)
                )
        );
        if is_simple_string
            && props.length_kind == crate::schema::ir::LengthKind::Delimited
            && !self.active_delimiters.is_empty()
        {
            if let Some(ref scheme) = props.escape_scheme {
                if scheme.escape_kind == crate::schema::ir::EscapeKind::EscapeCharacter {
                    self.check_escape_delim_conflict(
                        scheme.escape_character.as_deref(),
                        "escapeCharacter",
                        false,
                        props,
                    )?;
                    self.check_escape_delim_conflict(
                        scheme.escape_escape_character.as_deref(),
                        "escapeEscapeCharacter",
                        true,
                        props,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn check_escape_delim_conflict(
        &mut self,
        prop_raw: Option<&str>,
        prop_key: &str,
        allow_empty: bool,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        let Some(raw) = prop_raw else {
            return Ok(());
        };
        let ch_str = self.eval_escape_char_prop(raw, prop_key, allow_empty)?;
        let eff_enc = self.eff_encoding(props);
        if let Some(ch) = ch_str.chars().next() {
            let is_dyn = crate::expr::is_expression(raw);
            for (delim, ic, delim_is_dynamic) in &self.active_delimiters {
                if crate::kernel::shared::delimiters::delim_starts_with_char(
                    delim, ch, *ic, &eff_enc,
                ) {
                    let err_kind = if *delim_is_dynamic || is_dyn {
                        DFDLErrorKind::Unparse
                    } else {
                        DFDLErrorKind::SchemaDefinition
                    };
                    let pfx = if err_kind == DFDLErrorKind::Unparse {
                        "Unparse Error"
                    } else {
                        "Schema Definition Error"
                    };
                    let msg = alloc::format!(
                        "{}: dfdl:terminator and dfdl:separator may not begin with the dfdl:{} '{}'",
                        pfx, prop_key, ch_str
                    );
                    return Err(DFDLError::new(err_kind, &msg));
                }
            }
        }
        Ok(())
    }

    fn resolve_element_ovc(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
        elem: &InfosetElement,
    ) -> DFDLResult<Option<(DfdlValue, bool)>> {
        let Some(ref ovc_prop) = props.output_value_calc_prop else {
            return Ok(None);
        };
        let mut is_measurement_placeholder = false;
        let sir_ast = self
            .schema
            .term_expr_ast(term.id, crate::schema::semantic::ExprOrigin::OutputValueCalc);
        let mut ctx = self.try_make_expr_context()?;
        let eval_res = if let Some(sir_ast) = sir_ast {
            crate::expr::eval_expr(sir_ast, &mut ctx)
        } else {
            match ovc_prop {
                crate::schema::ir::DfdlProp::Constant(c) => {
                    let inner = match crate::expr::PropertySyntax::parse(c) {
                        crate::expr::PropertySyntax::Expression(body) => body,
                        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(crate::expr::PropertySyntax::unterminated_error(u));
                        }
                        crate::expr::PropertySyntax::Literal(lit) => lit.trim(),
                    };
                    crate::expr::parse_expr(inner).and_then(|ast| crate::expr::eval_expr(&ast, &mut ctx))
                }
                crate::schema::ir::DfdlProp::Expression(expr) => {
                    crate::expr::eval_expr(&expr.ast, &mut ctx)
                }
            }
        };
        let raw_val = match eval_res {
            Ok(v) => v,
            Err(err) => {
                let eff_enc = self.eff_encoding(props);
                if self.measuring_length
                    && Self::has_value_independent_bit_width(term, &eff_enc, props)
                {
                    is_measurement_placeholder = true;
                    match &term.kind {
                        TermKind::Element(ref el) => match &el.type_ir {
                            crate::schema::ir::CompiledType::Simple(st) => {
                                st.default_primitive_value()
                            }
                            crate::schema::ir::CompiledType::Complex(_) => {
                                DfdlValue::String(String::new())
                            }
                        },
                        _ => DfdlValue::Int(0),
                    }
                } else if err.kind == DFDLErrorKind::SchemaDefinition {
                    return Err(err);
                } else {
                    let msg = alloc::format!("Unparse Error: {}", err);
                    return Err(err.with_kind_and_message(DFDLErrorKind::Unparse, msg));
                }
            }
        };
        let coerced_val = if is_measurement_placeholder {
            raw_val
        } else {
            match term.kind {
                TermKind::Element(ref el) => match el.type_ir {
                    crate::schema::ir::CompiledType::Simple(ref st) => {
                        let coerced = crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                            &raw_val, st, props,
                        )
                        .map_err(|e| {
                            if e.kind == DFDLErrorKind::SchemaDefinition {
                                e
                            } else {
                                let msg = alloc::format!(
                                    "Unparse Error: outputValueCalc on '{}' failed coercion: {}",
                                    elem.name.local_name, e
                                );
                                e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
                            }
                        })?;
                        validate_unparse_value(
                            &coerced,
                            st,
                            props,
                            self.schema.max_hex_binary_length_in_bytes(),
                        )
                        .map_err(|e| {
                            let msg_str = e.message.as_str();
                            let detail = msg_str.strip_prefix("Unparse Error: ").unwrap_or(msg_str);
                            let msg = alloc::format!(
                                "Unparse Error: element '{}' {}",
                                elem.name.local_name, detail
                            );
                            e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
                        })?;
                        coerced
                    }
                    _ => raw_val,
                },
                _ => raw_val,
            }
        };
        Ok(Some((coerced_val, is_measurement_placeholder)))
    }

    fn unparse_ovc_element_content(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
        elem: &InfosetElement,
        val: DfdlValue,
        is_measurement_placeholder: bool,
    ) -> DFDLResult<()> {
        if !is_measurement_placeholder {
            let key = self.try_current_infoset_path_key()?;
            self.ovc_values.insert(key, val.clone());
            if !self.suppress_stop_value_side_effects {
                self.execute_set_variables_after_ovc(term)?;
            }
            self.validate_unparse_facets_and_fixed(term, props, &val, &elem.name, false)?;
        }
        let st_opt = match &term.kind {
            TermKind::Element(el) => match el.type_ir {
                crate::schema::ir::CompiledType::Simple(st) => Some(st),
                _ => None,
            },
            _ => None,
        };
        self.unparse_simple_value_for_term(term.id, &val, props, st_opt)
    }

    fn unparse_nilled_element_content(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        if matches!(&elem.state, ElementState::Value(_)) || !elem.children.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: nilled element cannot have value or child content",
            ));
        }
        let el_opt = match &term.kind {
            TermKind::Element(ref el) => {
                if !el.is_nillable {
                    let msg = alloc::format!(
                        "Unparse Error: Element '{}' defines nil property but is not nillable",
                        el.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                Some(el)
            }
            _ => None,
        };
        if let Some(nil_val) = term.properties.nil_value_str() {
            if term.properties.length_kind == crate::schema::ir::LengthKind::Prefixed {
                let eff_rep = crate::kernel::shared::coercion::effective_nil_representation(
                    el_opt.map(|el| &el.type_ir),
                    props,
                );
                let is_eff_text = eff_rep == crate::schema::ir::Representation::Text;
                self.unparse_with_prefix_length(props, is_eff_text, |sub| {
                    sub.unparse_nil_payload_for_term(Some(term.id), el_opt, nil_val, props)
                })
            } else {
                self.unparse_nil_payload_for_term(Some(term.id), el_opt, nil_val, props)
            }
        } else {
            Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Element in Nil state but nilValue property is not defined in schema",
            ))
        }
    }

    fn unparse_valued_element_content(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
        elem: &InfosetElement,
        val: &DfdlValue,
    ) -> DFDLResult<()> {
        let coerced;
        let val_ref = if let TermKind::Element(ref el) = term.kind {
            if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                coerced = crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                    val, st, props,
                )
                .or_else(|err| {
                    if *st == crate::infoset::DfdlSimpleType::Decimal {
                        if let DfdlValue::String(raw) = val {
                            if raw.contains(['e', 'E']) {
                                let expanded =
                                    crate::kernel::shared::rounding::expand_exponent(raw.trim());
                                return crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                                    &DfdlValue::String(expanded),
                                    st,
                                    props,
                                );
                            }
                        }
                    }
                    Err(err)
                })
                .unwrap_or_else(|_| val.clone());
                validate_unparse_value(
                    &coerced,
                    st,
                    props,
                    self.schema.max_hex_binary_length_in_bytes(),
                )
                .map_err(|e| {
                    let msg_str = e.message.as_str();
                    let detail = msg_str.strip_prefix("Unparse Error: ").unwrap_or(msg_str);
                    let msg = if e.code == Some(crate::error::DFDLErrorCode::BcdNegativeValue) {
                        alloc::format!(
                            "Unparse Error: Signed {} ({} cannot be negative)",
                            detail, elem.name.local_name
                        )
                    } else {
                        alloc::format!(
                            "Unparse Error: element '{}' {}",
                            elem.name.local_name, detail
                        )
                    };
                    e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
                })?;
                &coerced
            } else {
                val
            }
        } else {
            val
        };

        if let Some(crate::schema::semantic::PhysicalCodecPlan::RepType {
            logical_type,
            rep_simple_type,
            wire_plan,
        }) = self.schema.codec_plan(term.id)
        {
            self.validate_unparse_facets_and_fixed(term, props, val_ref, &elem.name, false)?;
            let val_str = match val_ref {
                DfdlValue::String(s) => s.as_str(),
                _ => "",
            };
            let found_rep = if !val_str.is_empty() {
                props.facets.rep_values.iter().find(|(k, _)| k.as_str() == val_str)
            } else {
                None
            };
            let rep_str_owned;
            let rep_str = if let Some((_, rs)) = found_rep {
                rs.as_str()
            } else {
                let val_formatted = alloc::format!("{}", val_ref);
                if let Some((_, rs)) =
                    props.facets.rep_values.iter().find(|(k, _)| k == &val_formatted)
                {
                    rep_str_owned = rs.clone();
                    rep_str_owned.as_str()
                } else {
                    let msg =
                        alloc::format!("Unparse Error: Value '{}' not found in enumeration", val_formatted);
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
            };
            let rep_st = rep_simple_type.unwrap_or(*logical_type);
            let rep_val = crate::kernel::shared::coercion::coerce_and_validate_ivc_value(
                &DfdlValue::String(String::from(rep_str)),
                &rep_st,
                props,
            )
            .unwrap_or_else(|_| DfdlValue::String(String::from(rep_str)));
            return self.unparse_simple_value_with_resolved_plan(
                Some(wire_plan.as_ref()),
                &rep_val,
                props,
                Some(rep_st),
            );
        }

        self.validate_unparse_facets_and_fixed(term, props, val_ref, &elem.name, true)?;
        let st_opt = match &term.kind {
            TermKind::Element(el) => match el.type_ir {
                crate::schema::ir::CompiledType::Simple(st) => Some(st),
                _ => None,
            },
            _ => None,
        };
        self.unparse_simple_value_for_term(term.id, val_ref, props, st_opt).map_err(|e| {
            if !e.has_schema_context() {
                let qname = props.format_element_qname(&elem.name);
                let loc_ctx = self.schema.source_name().map_or_else(
                    String::new,
                    |s| alloc::format!(" Location in {}", s),
                );
                let wrapped_msg = alloc::format!(
                    "{} (Schema context: {}{})",
                    e.message.as_str(),
                    qname,
                    loc_ctx
                );
                e.wrap_message(wrapped_msg).with_schema_context()
            } else {
                e
            }
        })
    }

    fn unparse_empty_or_default_element_content(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
        elem: &InfosetElement,
        is_empty_state: bool,
    ) -> DFDLResult<()> {
        let TermKind::Element(ref el) = term.kind else {
            return Ok(());
        };
        if let crate::schema::ir::CompiledType::Complex(child_id) = el.type_ir {
            return self.unparse_complex_element_content(term, child_id, elem);
        }
        let eff_default = effective_default_value(el, props);
        let fallback_val = if is_empty_state {
            match el.type_ir {
                crate::schema::ir::CompiledType::Simple(
                    crate::infoset::DfdlSimpleType::String,
                ) => Some(DfdlValue::String(alloc::string::String::new())),
                crate::schema::ir::CompiledType::Simple(
                    crate::infoset::DfdlSimpleType::HexBinary,
                ) => Some(DfdlValue::HexBinary(alloc::vec![])),
                _ => eff_default.cloned(),
            }
        } else if let Some(def) = eff_default {
            Some(def.clone())
        } else {
            match el.type_ir {
                crate::schema::ir::CompiledType::Simple(
                    crate::infoset::DfdlSimpleType::String,
                ) => Some(DfdlValue::String(alloc::string::String::new())),
                crate::schema::ir::CompiledType::Simple(
                    crate::infoset::DfdlSimpleType::HexBinary,
                ) => Some(DfdlValue::HexBinary(alloc::vec![])),
                _ => None,
            }
        };
        let Some(ref val) = fallback_val else {
            let msg = if is_empty_state {
                alloc::format!(
                    "Unparse Error: Empty non-string simple element '{}' requires a value or default",
                    el.name.local_name
                )
            } else {
                alloc::format!(
                    "Unparse Error: Non-string simple element '{}' has no value and no default",
                    el.name.local_name
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        };
        if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
            validate_unparse_value(
                val,
                st,
                props,
                self.schema.max_hex_binary_length_in_bytes(),
            )?;
        }
        self.validate_unparse_facets_and_fixed(term, props, val, &elem.name, false)?;
        let st_opt = match el.type_ir {
            crate::schema::ir::CompiledType::Simple(st) => Some(st),
            _ => None,
        };
        self.unparse_simple_value_for_term(term.id, val, props, st_opt)
    }

    /// Serializes a complex element's model-group content, handling `lengthKind="prefixed"` and
    /// explicit-length overflow/fillByte padding (§12.3.4, §12.3.7.3).
    fn unparse_complex_element_content(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        child_id: NodeId,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        if term.properties.length_kind == crate::schema::ir::LengthKind::Prefixed {
            let exact_bits = self
                .schema
                .term_analysis(term.id)
                .and_then(crate::schema::semantic::TermAnalysis::constant_content_and_value_bits);
            return self.unparse_with_prefix_length_exact(&term.properties, false, exact_bits, |sub| {
                sub.unparse_term(child_id, elem)?;
                if let Some(unconsumed) = elem.children.get(sub.child_cursor) {
                    let unconsumed_name = match unconsumed {
                        InfosetNode::Element(e) => e.name.clark_notation(),
                    };
                    let elem_name = elem.name.clark_notation();
                    let msg = alloc::format!(
                        "Unparse Error: expected element end for '{}', but received element start '{}'",
                        elem_name, unconsumed_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                Ok(())
            });
        } else {
            // Per GFD.240 §12.3.7.3:
            // When unparsing a complex element with dfdl:lengthKind 'explicit':
            // - The content of the complex element is unparsed.
            // - If content length > explicit length, it is an Unparse Error.
            // - If content length < explicit length, the remaining bits are
            //   filled with fillByte before any right framing (terminator/trailingSkip).
            let explicit_bits = if term.properties.length_kind
                == crate::schema::ir::LengthKind::Explicit
            {
                if let Some(l) = self.resolve_explicit_length(&term.properties)? {
                    let bits = match term.properties.length_units {
                        crate::schema::ir::LengthUnits::Bits => l,
                        crate::schema::ir::LengthUnits::Bytes => l.saturating_mul(8),
                        crate::schema::ir::LengthUnits::Characters => {
                            let eff_enc = self.eff_encoding_ref(&term.properties);
                            l.saturating_mul(crate::encoding::encoding_char_width_bits(eff_enc))
                        }
                    };
                    Some(bits)
                } else {
                    None
                }
            } else {
                None
            };

            let content_start_bit = self.writer.position().0;
            let saved_bounded_delims = if matches!(
                term.properties.length_kind,
                crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Pattern
            ) {
                Some(core::mem::take(&mut self.active_delimiters))
            } else {
                None
            };
            let prev_cursor = self.child_cursor;
            self.child_cursor = 0;
            let term_res = self.unparse_term(child_id, elem);
            let inner_cursor = self.child_cursor;
            self.child_cursor = prev_cursor;
            if let Some(d) = saved_bounded_delims {
                self.active_delimiters = d;
            }
            term_res?;
            if let Some(unconsumed) = elem.children.get(inner_cursor) {
                let unconsumed_name = match unconsumed {
                    InfosetNode::Element(e) => e.name.clark_notation(),
                };
                let elem_name = elem.name.clark_notation();
                let msg = alloc::format!(
                    "Unparse Error: expected element end for '{}', but received element start '{}'",
                    elem_name, unconsumed_name
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }

            if let Some(target_bits) = explicit_bits {
                let current_bit = self.writer.position().0;
                let consumed_bits = current_bit.saturating_sub(content_start_bit);
                if consumed_bits > target_bits {
                    let msg = alloc::format!(
                        "Unparse Error: Complex element '{}' content length ({} bits) exceeds explicit length ({} bits)",
                        elem.name.local_name,
                        consumed_bits,
                        target_bits
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                if consumed_bits < target_bits {
                    self.ensure_bit_order(term.properties.bit_order)?;
                    let pad_bits = target_bits.saturating_sub(consumed_bits);
                    let fill = self.eff_fill_byte_value(&term.properties)?;
                    write_fill_padding(self.writer, fill, pad_bits)?;
                }
            }
        }
        Ok(())
    }

    /// Emits Mandatory Text Alignment fill bits before a non-empty delimiter per DFDL §12.1.2.
    pub(crate) fn align_for_delimiter(
        &mut self,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        let eff_enc = self.eff_encoding_ref(props);
        let mta_bits = crate::encoding::encoding_mandatory_alignment_bits(eff_enc);
        if mta_bits > 1 {
            let current_pos = self.writer.position().0;
            let rem = current_pos.checked_rem(mta_bits).unwrap_or(0);
            if rem > 0 {
                if props.alignment_kind == crate::schema::ir::AlignmentKind::Automatic {
                    let pad = mta_bits.saturating_sub(rem);
                    let fill = self.eff_fill_byte_value(props)?;
                    write_fill_padding(self.writer, fill, pad)?;
                } else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: charset not byte aligned: current bit position is {}",
                            current_pos.saturating_add(1)
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::NotByteAligned));
                }
            }
        }
        Ok(())
    }

    /// Returns `true` if `term` always emits padding or fill bytes when unparsing its content.
    pub(crate) fn element_will_pad_unparse(term: &crate::schema::CompiledTerm) -> bool {
        Self::element_will_pad_unparse_with_len(term, term.properties.length)
    }

    /// Variant of [`Self::element_will_pad_unparse`] that uses a runtime-resolved `explicit_len`.
    pub(crate) fn element_will_pad_unparse_with_len(
        term: &crate::schema::CompiledTerm,
        explicit_len: Option<usize>,
    ) -> bool {
        let props = &term.properties;
        match &term.kind {
            TermKind::Element(el)
                if matches!(
                    el.type_ir,
                    crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::HexBinary)
                ) =>
            {
                (matches!(
                    props.length_kind,
                    crate::schema::ir::LengthKind::Delimited
                        | crate::schema::ir::LengthKind::Prefixed
                        | crate::schema::ir::LengthKind::Pattern
                        | crate::schema::ir::LengthKind::EndOfParent
                ) && props
                    .facets
                    .min_length
                    .or(props.facets.length)
                    .is_some_and(|l| l > 0))
                    || (props.length_kind == crate::schema::ir::LengthKind::Implicit
                        && props
                            .facets
                            .length
                            .or(props.facets.max_length)
                            .or(props.facets.min_length)
                            .is_some_and(|l| l > 0))
                    || (props.length_kind == crate::schema::ir::LengthKind::Explicit
                        && explicit_len.or(props.length).is_some_and(|l| l > 0))
            }
            TermKind::Element(el)
                if matches!(
                    el.type_ir,
                    crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String)
                ) =>
            {
                let min_len = props.facets.min_length.or(props.facets.length).unwrap_or(0);
                (min_len > 0
                    && props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                    && matches!(
                        props.length_kind,
                        crate::schema::ir::LengthKind::Delimited
                            | crate::schema::ir::LengthKind::Prefixed
                            | crate::schema::ir::LengthKind::Pattern
                            | crate::schema::ir::LengthKind::EndOfParent
                    ))
                    || (props.length_kind == crate::schema::ir::LengthKind::Implicit
                        && props.implicit_string_length().is_some_and(|l| l > 0)
                        && (props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                            || props.fill_byte_defined))
                    || (props.length_kind == crate::schema::ir::LengthKind::Explicit
                        && explicit_len.or(props.length).is_some_and(|l| l > 0)
                        && (props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                            || props.fill_byte_defined))
            }
            _ => {
                (props.text_output_min_length > 0
                    && props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                    && matches!(
                        props.length_kind,
                        crate::schema::ir::LengthKind::Delimited
                            | crate::schema::ir::LengthKind::Prefixed
                            | crate::schema::ir::LengthKind::Pattern
                            | crate::schema::ir::LengthKind::EndOfParent
                    ))
                    || (props.length_kind == crate::schema::ir::LengthKind::Explicit
                        && explicit_len.or(props.length).is_some_and(|l| l > 0)
                        && (props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                            || props.fill_byte_defined))
            }
        }
    }

    /// Returns `true` when an unparsed non-nil element produces empty content (zero content bits)
    /// so `dfdl:emptyValueDelimiterPolicy` governs initiator/terminator emission (§12.3.1).
    fn is_empty_element_content_unparse(
        &mut self,
        term: &crate::schema::CompiledTerm,
        elem: &InfosetElement,
        ovc_resolved: Option<&(DfdlValue, bool)>,
    ) -> DFDLResult<bool> {
        // DFDL §12.3.1: emptyValueDelimiterPolicy applies strictly to simple elements.
        let is_hex_binary = match &term.kind {
            TermKind::Element(ref el) => match el.type_ir {
                crate::schema::ir::CompiledType::Complex(_) => return Ok(false),
                crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::HexBinary) => true,
                _ => false,
            },
            _ => false,
        };
        let props = &term.properties;
        if let Some((_, true)) = ovc_resolved {
            return Ok(false);
        }
        let is_string_escape_block_always = matches!(
            &term.kind,
            TermKind::Element(el)
                if matches!(
                    el.type_ir,
                    crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String)
                )
        ) && props.escape_scheme.as_ref().is_some_and(|es| {
            es.escape_kind == crate::schema::ir::EscapeKind::EscapeBlock
                && es.generate_escape_block == crate::schema::ir::GenerateEscapeBlock::Always
        });
        if is_string_escape_block_always {
            return Ok(false);
        }
        let explicit_len = if props.length_kind == crate::schema::ir::LengthKind::Explicit
            && (is_hex_binary
                || props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                || props.fill_byte_defined)
        {
            self.resolve_explicit_length(props)?
        } else {
            props.length
        };
        if Self::element_will_pad_unparse_with_len(term, explicit_len) {
            return Ok(false);
        }
        if let Some((ovc_val, _)) = ovc_resolved {
            return Ok(match ovc_val {
                DfdlValue::String(s) => s.is_empty(),
                DfdlValue::HexBinary(b) => b.is_empty(),
                _ => false,
            });
        }
        Ok(match &elem.state {
            ElementState::Value(DfdlValue::String(s)) => s.is_empty(),
            ElementState::Value(DfdlValue::HexBinary(b)) => b.is_empty(),
            ElementState::Empty => match &term.kind {
                TermKind::Element(el) => match el.type_ir {
                    crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::String
                        | crate::infoset::DfdlSimpleType::HexBinary,
                    ) => true,
                    crate::schema::ir::CompiledType::Complex(_) => true,
                    _ => effective_default_value(el, &term.properties).is_none(),
                },
                _ => false,
            },
            ElementState::NoValue | ElementState::Absent => match &term.kind {
                TermKind::Element(el) => match el.type_ir {
                    crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::String,
                    ) => match effective_default_value(el, &term.properties) {
                        Some(DfdlValue::String(s)) => s.is_empty(),
                        Some(_) => false,
                        None => true,
                    },
                    crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::HexBinary,
                    ) => match effective_default_value(el, &term.properties) {
                        Some(DfdlValue::HexBinary(b)) => b.is_empty(),
                        Some(_) => false,
                        None => true,
                    },
                    crate::schema::ir::CompiledType::Complex(_) => false,
                    _ => effective_default_value(el, &term.properties).is_none(),
                },
                _ => false,
            },
            _ => false,
        })
    }

}
