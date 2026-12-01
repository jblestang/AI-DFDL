//! DFDL Runtime Unparser Engine.
//!
//! Serializes an in-memory DFDL Infoset (`InfosetDocument`) into an outgoing bitstream (`BitWriter`)
//! according to a compiled schema graph (`CompiledSchema`).
//!
//! Aligned with DFDL 1.0 Specification §11, §12. Panic-free `#![no_std]` + `alloc`.

pub mod element;
pub mod framing;
pub(crate) mod groups;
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
use crate::util::try_push;

pub use element::measure_element_content_bits;
pub use framing::decode_unparse_delimiter;
pub(crate) use framing::{fill_byte_value, write_fill_padding};
use element::validate_unparse_value;

/// Sparse per-element runtime property overrides evaluated from DFDL expressions,
/// avoiding cloning an entire [`ResolvedProperties`] struct on dynamic unparsed elements.
#[derive(Debug, Clone, Default)]
pub(crate) struct DynamicUnparseOverrides {
    pub(crate) encoding: Option<crate::encoding::EncodingKind>,
    pub(crate) byte_order: Option<crate::io::traits::ByteOrder>,
}

/// DFDL Runtime Streaming Unparser Engine.
pub struct UnparserEngine<'a, S: ByteSink> {
    pub(crate) schema: &'a CompiledSchema,
    pub(crate) writer: &'a mut BitWriter<S>,
    pub(crate) active_variable_map: Option<crate::expr::variables::VariableMap>,
    pub(crate) doc: Option<&'a InfosetDocument>,
    pub(crate) base_path: crate::types::InfosetPath,
    pub(crate) current_path: crate::types::InfosetPath,
    pub(crate) path_stack: Vec<(&'a str, Option<usize>)>,
    pub(crate) current_occurs_index: usize,
    pub(crate) child_cursor: usize,
    pub(crate) active_delimiters: Vec<String>,
    pub(crate) current_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    pub(crate) ovc_values: alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    pub(crate) content_length_cache: core::cell::RefCell<crate::expr::eval::context::ContentLengthCache>,
    pub(crate) validation_mode: crate::kernel::ValidationMode,
    pub(crate) validation_errors: Vec<DFDLError>,
    /// Sparse runtime overrides for dynamically computed properties on the active term.
    pub(crate) dynamic_overrides: DynamicUnparseOverrides,
    /// True while measuring bit length via a scratch unparser; allows fixed-width OVC fields
    /// whose forward variable/path dependencies are not yet bound to emit zero-width-accurate
    /// placeholders without polluting `ovc_values`.
    pub(crate) measuring_length: bool,
    /// Enables verbose debugging trace.
    pub debug_trace: bool,
    /// Runtime warnings emitted during unparsing.
    pub(crate) warnings: Vec<String>,
}

/// Converts an owned [`DfdlValue`] to its string form without formatting through `Display` when already a `String`.
#[inline]
pub(crate) fn value_into_string(val: DfdlValue) -> String {
    match val {
        DfdlValue::String(s) => s,
        other => alloc::format!("{}", other),
    }
}

impl<'a, S: ByteSink> UnparserEngine<'a, S> {
    /// Constructs a new [`UnparserEngine`].
    #[inline]
    pub fn new(
        schema: &'a CompiledSchema,
        writer: &'a mut BitWriter<S>,
    ) -> Self {
        Self {
            active_variable_map: None,
            schema,
            writer,
            doc: None,
            base_path: crate::types::InfosetPath::root(),
            current_path: crate::types::InfosetPath::root(),
            path_stack: Vec::new(),
            current_occurs_index: 1,
            child_cursor: 0,
            active_delimiters: Vec::new(),
            current_namespaces: &[],
            ovc_values: alloc::collections::BTreeMap::new(),
            content_length_cache: core::cell::RefCell::new(alloc::collections::BTreeMap::new()),
            validation_mode: crate::kernel::ValidationMode::Off,
            validation_errors: Vec::new(),
            dynamic_overrides: DynamicUnparseOverrides::default(),
            measuring_length: false,
            debug_trace: false,
            warnings: Vec::new(),
        }
    }

    /// Returns a slice of runtime warnings emitted during unparsing.
    #[inline]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Returns `true` when an element's serialized bit width is strictly independent of its scalar value.
    fn has_value_independent_bit_width(
        term: &crate::schema::CompiledTerm,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> bool {
        if props.length_kind == crate::schema::ir::LengthKind::Explicit && props.length.is_some() {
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

    /// Returns a reference to the active variable map, falling back to the compiled schema's default map.
    #[inline]
    pub fn variable_map(&self) -> &crate::expr::variables::VariableMap {
        self.active_variable_map
            .as_ref()
            .unwrap_or(&self.schema.variable_map)
    }

    /// Returns a mutable reference to the active variable map, lazily copying from schema if needed.
    #[inline]
    pub fn variable_map_mut(&mut self) -> &mut crate::expr::variables::VariableMap {
        self.active_variable_map
            .get_or_insert_with(|| self.schema.variable_map.fresh_copy())
    }

    /// Sets the validation mode for the unparser (§21).
    #[inline]
    pub fn set_validation_mode(&mut self, mode: crate::kernel::ValidationMode) {
        self.validation_mode = mode;
    }

    /// Returns a slice of collected validation errors.
    #[inline]
    pub fn validation_errors(&self) -> &[DFDLError] {
        &self.validation_errors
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
        let root_term_id = self.schema.root_element_id;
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
            if root_term.name.namespace != root_elem.name.namespace {
                let msg = alloc::format!(
                    "Unparse Error: expected element start '{}', received '{}' (Schema Definition Error: No global element {})",
                    expected_qname, received_qname, received_qname
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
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
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_term_internal(term_id, parent_elem);
        self.dynamic_overrides = prev_overrides;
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

        if !term.properties.in_scope_namespaces.is_empty() {
            self.current_namespaces = &term.properties.in_scope_namespaces;
        }

        let is_element = matches!(term.kind, TermKind::Element(_));

        let has_nvi = !term.properties.new_variable_instances_compiled.is_empty();
        if has_nvi {
            self.execute_new_variable_instances(term)?;
        }

        if !is_element {
            self.execute_set_variables(term)?;
            // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
            if term.properties.leading_skip > 0 {
                let skip_bits = match term.properties.alignment_units {
                    crate::schema::ir::AlignmentUnits::Bytes => {
                        term.properties.leading_skip.saturating_mul(8)
                    }
                    crate::schema::ir::AlignmentUnits::Bits => term.properties.leading_skip,
                };
                let fill = fill_byte_value(&term.properties)?;
                write_fill_padding(self.writer, fill, skip_bits)?;
            }

            let align_bits = match term.properties.alignment_units {
                crate::schema::ir::AlignmentUnits::Bytes => {
                    term.properties.alignment.saturating_mul(8)
                }
                crate::schema::ir::AlignmentUnits::Bits => term.properties.alignment,
            };
            if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
                && align_bits > 1
            {
                let current_pos = self.writer.position().0;
                let rem = current_pos.checked_rem(align_bits).unwrap_or(0);
                if rem > 0 {
                    let pad = align_bits.saturating_sub(rem);
                    let fill = fill_byte_value(&term.properties)?;
                    write_fill_padding(self.writer, fill, pad)?;
                }
            }

            // Enforce bitOrder change only on byte boundary (§11.2)
            // Left framing (leadingSkip / alignment) precedes bitOrder change per DFDL §11.2.
            if term.properties.bit_order != self.writer.bit_order() {
                let current_pos = self.writer.position().0;
                let rem = current_pos % 8;
                if rem != 0 {
                    let bit_in_byte_1based = rem.saturating_add(1);
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                        bit_in_byte_1based
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                self.writer.set_bit_order(term.properties.bit_order);
            }

            if let Some(init) = term.properties.initiator_str() {
                self.write_evaluated_delimiter(init, &term.properties)?;
            }
        }

        let res = match &term.kind {
            TermKind::Element(ref el) => {
                let cap_for_branch = if term.properties.occurs_count_kind
                    == crate::schema::ir::OccursCountKind::Parsed
                {
                    el.max_occurs
                } else {
                    None
                };
                let (c_start, c_end) =
                    self.find_child_elements_range_capped(parent_elem, term_id, cap_for_branch);
                let children_count = c_end.saturating_sub(c_start);
                if children_count == 0 {
                    if (term.properties.is_hidden
                        && (el.min_occurs > 0
                            || el.default_value.is_some()
                            || term.properties.output_value_calc_prop.is_some()))
                        || term.properties.output_value_calc_prop.is_some()
                    {
                        let dummy_elem = if let Some(ref def_val) = el.default_value {
                            InfosetElement::simple(
                                el.name.clone(),
                                ElementState::Value(def_val.clone()),
                            )
                            .with_hidden(true)
                        } else {
                            InfosetElement::complex(el.name.clone()).with_hidden(true)
                        };
                        self.unparse_element(term_id, &dummy_elem)?;
                    } else if el.min_occurs > 0
                        && el.default_value.is_none()
                        && term.properties.occurs_count_kind != crate::schema::ir::OccursCountKind::Parsed
                    {
                        if let Some(child_node) = parent_elem.children.get(self.child_cursor) {
                            let received = match child_node {
                                InfosetNode::Element(e) => e.name.clark_notation(),
                            };
                            let expected = term.name.clark_notation();
                            let needed = el.min_occurs.saturating_sub(children_count);
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                                    expected, needed, received
                                ),
                            ));
                        } else {
                            let needed = el.min_occurs.saturating_sub(children_count);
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
                        }
                    }
                } else {
                    if term.properties.occurs_count_kind != crate::schema::ir::OccursCountKind::Parsed {
                        if children_count < el.min_occurs && el.default_value.is_none() {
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
                        if term.properties.occurs_count_kind != crate::schema::ir::OccursCountKind::Expression {
                            if let Some(max) = el.max_occurs {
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
                        }
                    } else if self.validation_mode != crate::kernel::ValidationMode::Off {
                        if children_count < el.min_occurs {
                            let msg = alloc::format!(
                                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                                el.name.local_name, children_count, el.min_occurs
                            );
                            let _ = crate::util::try_push(
                                &mut self.validation_errors,
                                DFDLError::new(DFDLErrorKind::Validation, &msg),
                            );
                        }
                        if let Some(max) = el.max_occurs {
                            if children_count > max {
                                let msg = alloc::format!(
                                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                                    el.name.local_name, children_count, max
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                        }
                    }
                    let is_array = children_count > 1
                        || match term.kind {
                            TermKind::Element(ref el) => {
                                el.max_occurs.is_none()
                                    || el.max_occurs.is_some_and(|m| m > 1)
                                    || (term.properties.occurs_count_kind
                                        == crate::schema::ir::OccursCountKind::Expression
                                        && term.properties.occurs_count_prop.is_some())
                            }
                            _ => false,
                        };
                    if let Some(children_slice) = parent_elem.children.get(c_start..c_end) {
                        for (idx, child_node) in children_slice.iter().enumerate() {
                            let InfosetNode::Element(ref child_elem) = child_node;
                            let prev_idx = self.current_occurs_index;
                            let occurs_idx = if is_array {
                                let oi = idx.saturating_add(1);
                                self.current_occurs_index = oi;
                                Some(oi)
                            } else {
                                None
                            };
                            let elem_res = self.unparse_element_with_index(term_id, child_elem, occurs_idx);
                            self.current_occurs_index = prev_idx;
                            elem_res?;
                        }
                    }
                }
                Ok(())
            }
            TermKind::Sequence(seq) => {
                if let Some(layer_name) = term.properties.layer() {
                    if let Some(layer) = crate::kernel::layer::find_layer(layer_name) {
                        let sink = VecByteSink::new();
                        let mut sub_writer = crate::io::bitstream::BitWriter::new(
                            sink,
                            self.writer.bit_order(),
                            term.properties.byte_order,
                        );
                        let mut sub_unparser = UnparserEngine::new(
                            self.schema,
                            &mut sub_writer,
                        );
                        sub_unparser.doc = self.doc;
                        sub_unparser.base_path = self.base_path.clone();
                        sub_unparser.current_path = self.current_path.clone();
                        sub_unparser.path_stack = self.path_stack.clone();
                        sub_unparser.active_variable_map = self.active_variable_map.clone();
                        sub_unparser.child_cursor = self.child_cursor;
                        sub_unparser.validation_mode = self.validation_mode;
                        sub_unparser.debug_trace = self.debug_trace;

                        for &member_id in &seq.members {
                            sub_unparser.unparse_term(member_id, parent_elem)?;
                        }

                        self.child_cursor = sub_unparser.child_cursor;
                        if sub_unparser.active_variable_map.is_some() {
                            self.active_variable_map = sub_unparser.active_variable_map;
                        }
                        self.validation_errors.extend(sub_unparser.validation_errors);

                        sub_writer.flush()?;
                        let mut buf = sub_writer.into_sink().into_vec();

                        let mut ctx = crate::kernel::layer::LayerUnparseContext {
                            variable_map: self.variable_map_mut(),
                        };
                        layer.unparse_transform(&mut buf, &mut ctx)?;

                        self.writer.write_bytes(&buf)?;
                        return Ok(());
                    }
                }

                let saved_delims_len = self.active_delimiters.len();
                if let Some(sep) = term.properties.separator_str() {
                    if !sep.is_empty() {
                        let sep_tokens = self.extract_delimiter_tokens(sep, &term.properties);
                        self.active_delimiters.extend(sep_tokens);
                    }
                }
                if let Some(term_str) = term.properties.terminator_str() {
                    if !term_str.is_empty() {
                        let term_tokens = self.extract_delimiter_tokens(term_str, &term.properties);
                        self.active_delimiters.extend(term_tokens);
                    }
                }
                let sep_opt = term.properties.separator_str().filter(|s| !s.is_empty());
                let sep_pos = term.properties.separator_position;
                let mut total_element_count: usize = 0;

                let mut collected_segments: Vec<suspensions::DeferredSegment> = Vec::new();
                let seq_args = groups::SequenceUnparseArgs {
                    term,
                    seq,
                    parent_elem,
                    sep_opt,
                    sep_pos,
                };
                self.unparse_sequence_members(
                    &seq_args,
                    0,
                    &mut total_element_count,
                    &mut collected_segments,
                )?;
                if !collected_segments.is_empty() {
                    self.resolve_and_splice_suspensions(&collected_segments)?;
                }
                self.active_delimiters.truncate(saved_delims_len);
                Ok(())
            }
            TermKind::Choice(choice) => {
                // Per DFDL 1.0 §15.1.3: choiceDispatchKey is used ONLY during parsing.
                // On unparsing: 1. Match child element in infoset (checking UPA ambiguity); 2. First branch that can be empty.
                if let Some(ref cdk) = term.properties.choice_dispatch_key {
                    let trimmed = cdk.trim();
                    let is_const = trimmed
                        .strip_prefix('{')
                        .and_then(|s| s.strip_suffix('}'))
                        .map(str::trim)
                        .is_some_and(|inner| {
                            !inner.is_empty()
                                && !inner.contains('/')
                                && !inner.contains('$')
                                && ((inner.starts_with('\'') && inner.ends_with('\''))
                                    || (inner.starts_with('"') && inner.ends_with('"'))
                                    || inner.chars().all(|c| c.is_ascii_digit() || c == '-'))
                        });
                    if is_const {
                        let w = alloc::format!(
                            "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                            cdk
                        );
                        if !self.warnings.contains(&w) {
                            self.warnings.push(w);
                        }
                    }
                }
                if let Some(InfosetNode::Element(current_child)) =
                    parent_elem.children.get(self.child_cursor)
                {
                    let match_count = choice
                        .branches
                        .iter()
                        .filter(|&&b_id| self.branch_matches_element(b_id, &current_child.name))
                        .count();
                    if match_count > 1 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: UPA Violation: element '{}' is ambiguous across multiple choice branches",
                                current_child.name.local_name
                            ),
                        ));
                    }
                }
                let chosen_branch = if let Some(&branch_id) = choice.branches.iter().find(|&&b_id| self.branch_matches_current_element(b_id, parent_elem)) {
                    branch_id
                } else if let Some(&branch_id) = choice.branches.iter().find(|&&b_id| self.branch_can_be_empty(b_id)) {
                    branch_id
                } else if let Some(child_node) = parent_elem.children.get(self.child_cursor) {
                    let child_name = match child_node {
                        InfosetNode::Element(e) => e.name.clark_notation(),
                    };
                    let mut branch_names = Vec::new();
                    for &b_id in &choice.branches {
                        if let Some(b_term) = self.schema.get_term(b_id) {
                            let _ = try_push(&mut branch_names, b_term.name.clark_notation());
                        }
                    }
                    let branch_list = branch_names.join(", ");
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Found next element '{}', expected one of branches: {}",
                            child_name,
                            branch_list
                        ),
                    ));
                } else if let Some(&first_branch) = choice.branches.first() {
                    first_branch
                } else {
                    return Ok(());
                };

                let start_pos = self.writer.position().0;
                self.unparse_term(chosen_branch, parent_elem)?;
                let bits_written = self.writer.position().0.saturating_sub(start_pos);

                if term.properties.choice_length_kind == crate::schema::ir::LengthKind::Explicit {
                    if let Some(target_len) = term.properties.choice_length {
                        // DFDL §15.1.2: dfdl:choiceLength is always specified in bytes,
                        // regardless of any in-scope dfdl:lengthUnits.
                        let target_bits = target_len.saturating_mul(8);
                        if bits_written < target_bits {
                            let pad_bits = target_bits.saturating_sub(bits_written);
                            let fill_byte = term.properties.fill_byte;
                            let full_bytes = pad_bits.checked_div(8).unwrap_or(0);
                            for _ in 0..full_bytes {
                                self.writer.write_bits(fill_byte as u64, 8)?;
                            }
                            let rem_bits = pad_bits.checked_rem(8).unwrap_or(0);
                            if rem_bits > 0 {
                                let shift = 8usize.saturating_sub(rem_bits);
                                self.writer.write_bits((fill_byte >> shift) as u64, rem_bits)?;
                            }
                        } else if bits_written > target_bits {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Choice branch data exceeded choiceLength (wrote {} bits, choiceLength is {} bits)",
                                    bits_written,
                                    target_bits
                                ),
                            ));
                        }
                    }
                }
                Ok(())
            }
            TermKind::GroupRef(target_id) => self.unparse_term(*target_id, parent_elem),
        };

        if res.is_ok() && !is_element {
            if let Some(term_str) = term.properties.terminator_str() {
                self.write_evaluated_delimiter(term_str, &term.properties)?;
            }

            // Right framing: trailingSkip
            if term.properties.trailing_skip > 0 {
                let skip_bits = match term.properties.alignment_units {
                    crate::schema::ir::AlignmentUnits::Bytes => {
                        term.properties.trailing_skip.saturating_mul(8)
                    }
                    crate::schema::ir::AlignmentUnits::Bits => term.properties.trailing_skip,
                };
                let fill = fill_byte_value(&term.properties)?;
                write_fill_padding(self.writer, fill, skip_bits)?;
            }
        }

        if has_nvi {
            self.pop_new_variable_instances(term);
        }

        res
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
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_element_with_index_internal(term_id, elem, occurs_index);
        self.dynamic_overrides = prev_overrides;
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

        if !term.properties.in_scope_namespaces.is_empty() {
            self.current_namespaces = &term.properties.in_scope_namespaces;
        }

        self.path_stack.push((term.name.local_name.as_str(), occurs_index));
        #[cfg(feature = "std")]
        if self.debug_trace {
            let _curr_pos = self.writer.position().0;
            std::eprintln!("[UNP_START] elem={}, is_hidden={}, bit_pos={}", term.name.local_name, elem.is_hidden, _curr_pos);
        }
        let saved_delims_len = self.active_delimiters.len();

        if term.properties.parse_unparse_policy == crate::schema::ir::ParseUnparsePolicy::ParseOnly {
            let msg = alloc::format!(
                "Schema Definition Error: Cannot unparse element '{}' without unparse support (dfdlx:parseUnparsePolicy is 'parseOnly')",
                term.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if let TermKind::Element(ref el) = term.kind {
            if matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
                && matches!(
                    term.properties.length_kind,
                    crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Prefixed
                )
                && term.properties.length_units == crate::schema::ir::LengthUnits::Characters
                && crate::encoding::is_variable_width_encoding(&term.properties.encoding)
            {
                let kind_str = match term.properties.length_kind {
                    crate::schema::ir::LengthKind::Explicit => "lengthKind 'explicit'",
                    _ => "lengthKind 'prefixed'",
                };
                let msg = alloc::format!(
                    "Schema Definition Error: Variable width character encoding '{}' with {} and lengthUnits 'characters' is not supported for complex types on element '{}'",
                    term.properties.encoding,
                    kind_str,
                    term.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        let res = (|| {
            self.execute_set_variables(term)?;
            // inputValueCalc elements are computed on parse and absent from the data stream.
            if term.properties.input_value_calc_prop.is_some() {
                if let (TermKind::Element(ref el), ElementState::Value(val)) =
                    (&term.kind, &elem.state)
                {
                    if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                        validate_unparse_value(
                            val,
                            st,
                            &term.properties,
                            self.schema.max_hex_binary_length_in_bytes,
                        )?;
                    }
                }
                return Ok(());
            }
            if let Some(ast) = term.properties.encoding_prop.expr_ast() {
                let mut ctx = self.make_expr_context();
                let val = crate::expr::eval_expr(ast, &mut ctx)?;
                let dyn_encoding = value_into_string(val);
                let parsed_kind = crate::encoding::EncodingKind::parse_name(&dyn_encoding);
                if parsed_kind.is_sub_byte() {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
                        dyn_encoding
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(fb) = term.properties.fill_byte_raw() {
                    if !fb.starts_with('%') && fb.chars().count() == 1 {
                        if let Some(ch) = fb.chars().next() {
                            if parsed_kind.is_sub_byte() {
                                let msg = alloc::format!(
                                    "Runtime Schema Definition Error: fillByte property requires a single-byte character for encoding '{}', but '{}' is not a byte-sized encoding",
                                    parsed_kind, parsed_kind
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            if parsed_kind == crate::encoding::EncodingKind::Utf8 && ch.len_utf8() > 1 {
                                let msg = alloc::format!(
                                    "Runtime Schema Definition Error: fillByte property must be a single-byte character for encoding '{}', but '{}' takes {} bytes",
                                    parsed_kind, ch, ch.len_utf8()
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }
                self.dynamic_overrides.encoding = Some(parsed_kind);
            }
            if let Some(ast) = term.properties.byte_order_prop.expr_ast() {
                let mut ctx = self.make_expr_context();
                if let Ok(val) = crate::expr::eval_expr(ast, &mut ctx) {
                    let bo = crate::expr::properties::parse_byte_order(&alloc::format!("{}", val))?;
                    self.dynamic_overrides.byte_order = Some(bo);
                }
            }
            let props = &term.properties;

            if let Some(term_str) = props.terminator_str() {
                if !term_str.is_empty() {
                    let term_tokens = self.extract_delimiter_tokens(term_str, props);
                    self.active_delimiters.extend(term_tokens);
                }
            }

            if let Some(ref scheme) = props.escape_scheme {
                if scheme.escape_kind == crate::schema::ir::EscapeKind::EscapeCharacter {
                    if let Some(ref ec) = scheme.escape_character {
                        if !ec.is_empty() {
                            for delim in &self.active_delimiters {
                                if delim.starts_with(ec.as_str()) {
                                    let msg = alloc::format!(
                                        "Unparse Error: Runtime Schema Definition Error: dfdl:terminator and dfdl:separator may not begin with the dfdl:escapeCharacter '{}'",
                                        ec
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                                }
                            }
                        }
                    }
                }
            }

            // On the root element at bit 0, establish the schema's initial bitOrder before left framing.
            if self.path_stack.len() == 1
                && self.writer.position().0 == 0
                && props.bit_order != self.writer.bit_order()
            {
                self.writer.set_bit_order(props.bit_order);
            }

            // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
            if props.leading_skip > 0 {
                let skip_bits = match props.alignment_units {
                    crate::schema::ir::AlignmentUnits::Bytes => {
                        props.leading_skip.saturating_mul(8)
                    }
                    crate::schema::ir::AlignmentUnits::Bits => props.leading_skip,
                };
                let fill = fill_byte_value(props)?;
                write_fill_padding(self.writer, fill, skip_bits)?;
            }

            let align_bits = match props.alignment_units {
                crate::schema::ir::AlignmentUnits::Bytes => {
                    props.alignment.saturating_mul(8)
                }
                crate::schema::ir::AlignmentUnits::Bits => props.alignment,
            };
            if props.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
                && align_bits > 1
            {
                let current_pos = self.writer.position().0;
                let rem = current_pos.checked_rem(align_bits).unwrap_or(0);
                if rem > 0 {
                    let pad = align_bits.saturating_sub(rem);
                    let fill = fill_byte_value(props)?;
                    write_fill_padding(self.writer, fill, pad)?;
                }
            }

            // Enforce bitOrder change only on byte boundary (§11.2)
            // Left framing (leadingSkip / alignment) precedes bitOrder change per DFDL §11.2.
            if props.bit_order != self.writer.bit_order() {
                let current_pos = self.writer.position().0;
                let rem = current_pos % 8;
                if rem != 0 {
                    let bit_in_byte_1based = rem.saturating_add(1);
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                        bit_in_byte_1based
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                self.writer.set_bit_order(props.bit_order);
            }

            let is_nil = matches!(elem.state, ElementState::Nil) || elem.nil_attribute == Some(true);
            let emit_initiator = !is_nil
                || matches!(
                    props.nil_value_delimiter_policy,
                    crate::schema::ir::NilValueDelimiterPolicy::Initiator
                        | crate::schema::ir::NilValueDelimiterPolicy::Both
                );
            if emit_initiator {
                if let Some(init) = props.initiator_str() {
                    if !self.resolve_delimiter_string(init, props)?.is_empty() {
                        self.align_for_delimiter(props)?;
                        self.write_evaluated_delimiter(init, props)?;
                    }
                }
            }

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

            let mut is_measurement_placeholder = false;
            let opt_val = if let Some(ref ovc_prop) = props.output_value_calc_prop {
                let mut ctx = self.make_expr_context();
                let eval_res = match ovc_prop {
                    crate::schema::ir::DfdlProp::Constant(c) => {
                        let trimmed = c.trim();
                        let inner = if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
                            trimmed.get(1..trimmed.len().saturating_sub(1)).unwrap_or("").trim()
                        } else {
                            trimmed
                        };
                        crate::expr::parse_expr(inner).and_then(|ast| crate::expr::eval_expr(&ast, &mut ctx))
                    }
                    crate::schema::ir::DfdlProp::Expression(expr) => {
                        crate::expr::eval_expr(&expr.ast, &mut ctx)
                    }
                };
                match eval_res {
                    Ok(v) => Some(v),
                    Err(err) => {
                        if self.measuring_length
                            && Self::has_value_independent_bit_width(term, props)
                        {
                            is_measurement_placeholder = true;
                            Some(DfdlValue::Int(0))
                        } else if err.kind == DFDLErrorKind::SchemaDefinition {
                            return Err(err);
                        } else {
                            let msg = alloc::format!("Unparse Error: {}", err);
                            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                        }
                    }
                }
            } else {
                None
            };

            if let Some(val) = opt_val {
                let val = match term.kind {
                    TermKind::Element(ref el) => match el.type_ir {
                        crate::schema::ir::CompiledType::Simple(ref st) => {
                            crate::kernel::parser::element::coerce_and_validate_ivc_value(
                                &val, st, props,
                            )
                            .unwrap_or(val)
                        }
                        _ => val,
                    },
                    _ => val,
                };
                if !is_measurement_placeholder {
                    let mut path = self.base_path.clone();
                    for &(seg, idx) in &self.path_stack {
                        let step = crate::types::PathStep {
                            axis: crate::types::PathAxis::Child,
                            target: crate::types::StepTarget::Unprefixed(alloc::string::ToString::to_string(seg)),
                            index_predicate: idx,
                            predicate_expr: None,
                        };
                        let _ = path.try_push_step(step);
                    }
                    self.ovc_values.insert(alloc::format!("{}", path), val.clone());
                }
                self.unparse_simple_value(&val, props)?;
            } else {
                match &elem.state {
                    ElementState::Value(val) => {
                        let coerced;
                        let val_ref = if let TermKind::Element(ref el) = term.kind {
                            if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                                coerced = crate::kernel::parser::element::coerce_and_validate_ivc_value(
                                    val, st, props,
                                )
                                .unwrap_or_else(|_| val.clone());
                                validate_unparse_value(
                                    &coerced,
                                    st,
                                    props,
                                    self.schema.max_hex_binary_length_in_bytes,
                                )
                                .map_err(|e| {
                                    let msg_str = e.message.as_str();
                                    let detail = msg_str.strip_prefix("Unparse Error: ").unwrap_or(msg_str);
                                    if detail.contains("bcd only positive, cannot be negative") {
                                        DFDLError::new(
                                            DFDLErrorKind::Unparse,
                                            &alloc::format!(
                                                "Unparse Error: Signed {} ({} cannot be negative)",
                                                detail,
                                                elem.name.local_name
                                            ),
                                        )
                                    } else {
                                        DFDLError::new(
                                            DFDLErrorKind::Unparse,
                                            &alloc::format!("Unparse Error: element '{}' {}", elem.name.local_name, detail),
                                        )
                                    }
                                })?;
                                &coerced
                            } else {
                                val
                            }
                        } else {
                            val
                        };
                        // If element defines dfdlx:repType and enumeration representation values,
                        // map the logical enum string to its canonical representation value on the wire.
                        if (props.rep_type().is_some() || props.rep_simple_type().is_some())
                            && !props.facets.rep_values.is_empty()
                        {
                            if self.validation_mode != crate::kernel::ValidationMode::Off
                                && props.facets.has_facets()
                            {
                                props.push_facet_validation_errors(
                                    val_ref,
                                    &elem.name,
                                    None,
                                    &mut self.validation_errors,
                                );
                            }
                            let val_str = match val_ref {
                                DfdlValue::String(s) => s.as_str(),
                                _ => "",
                            };
                            let found_rep = if !val_str.is_empty() {
                                props.facets.rep_values.iter().find(|(k, _)| k.as_str() == val_str)
                            } else {
                                None
                            };
                            if let Some((_, rep_str)) = found_rep {
                                let rep_st = props.rep_simple_type().unwrap_or(crate::infoset::DfdlSimpleType::UnsignedInt);
                                let rep_val = crate::kernel::parser::element::coerce_and_validate_ivc_value(
                                    &DfdlValue::String(rep_str.clone()),
                                    &rep_st,
                                    props,
                                )
                                .unwrap_or_else(|_| DfdlValue::String(rep_str.clone()));
                                self.unparse_simple_value(&rep_val, props)?;
                            } else {
                                let val_formatted = alloc::format!("{}", val_ref);
                                if let Some((_, rep_str)) = props.facets.rep_values.iter().find(|(k, _)| k == &val_formatted) {
                                    let rep_st = props.rep_simple_type().unwrap_or(crate::infoset::DfdlSimpleType::UnsignedInt);
                                    let rep_val = crate::kernel::parser::element::coerce_and_validate_ivc_value(
                                        &DfdlValue::String(rep_str.clone()),
                                        &rep_st,
                                        props,
                                    )
                                    .unwrap_or_else(|_| DfdlValue::String(rep_str.clone()));
                                    self.unparse_simple_value(&rep_val, props)?;
                                } else {
                                    let msg = alloc::format!("Unparse Error: Value '{}' not found in enumeration", val_formatted);
                                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                                }
                            }
                        } else {
                            if self.validation_mode != crate::kernel::ValidationMode::Off
                                && props.facets.has_facets()
                                && props.rep_type().is_none()
                                && props.rep_simple_type().is_none()
                            {
                                props.push_facet_validation_errors(
                                    val_ref,
                                    &elem.name,
                                    None,
                                    &mut self.validation_errors,
                                );
                            }
                            self.unparse_simple_value(val_ref, props).map_err(|e| {
                                if !e.message.as_str().contains("Schema context:") {
                                    let qname = props.format_element_qname(&elem.name);
                                    let loc_ctx = self.schema.source_name.as_deref().map_or_else(
                                        String::new,
                                        |s| alloc::format!(" Location in {}", s),
                                    );
                                    DFDLError::new(
                                        e.kind,
                                        &alloc::format!(
                                            "{} (Schema context: {}{})",
                                            e.message.as_str(),
                                            qname,
                                            loc_ctx
                                        ),
                                    )
                                } else {
                                    e
                                }
                            })?;
                        }
                    }
                    ElementState::NoValue | ElementState::Absent => {
                        if let TermKind::Element(ref el) = term.kind {
                            if let crate::schema::ir::CompiledType::Complex(child_id) = el.type_ir {
                                if term.properties.length_kind
                                    == crate::schema::ir::LengthKind::Prefixed
                                {
                                    let sink = VecByteSink::new();
                                    let mut sub_writer = crate::io::bitstream::BitWriter::new(
                                        sink,
                                        crate::io::traits::BitOrder::MostSignificantBitFirst,
                                        self.eff_byte_order(&term.properties),
                                    );
                                    let mut sub_unparser = UnparserEngine::new(
                                        self.schema,
                                        &mut sub_writer,
                                    );
                                    sub_unparser.doc = self.doc;
                                    sub_unparser.base_path = self.base_path.clone();
                                    sub_unparser.current_path = self.current_path.clone();
                                    sub_unparser.path_stack = self.path_stack.clone();
                                    sub_unparser.active_delimiters = core::mem::take(&mut self.active_delimiters);
                                    sub_unparser.current_occurs_index = self.current_occurs_index;
                                    sub_unparser.active_variable_map = self.active_variable_map.take();
                                    sub_unparser.validation_mode = self.validation_mode;
                                    sub_unparser.measuring_length = self.measuring_length;
                                    sub_unparser.debug_trace = self.debug_trace;
                                    let sub_res = sub_unparser.unparse_term(child_id, elem);
                                    self.active_delimiters = core::mem::take(&mut sub_unparser.active_delimiters);
                                    self.active_variable_map = sub_unparser.active_variable_map.take();
                                    self.validation_errors.append(&mut sub_unparser.validation_errors);
                                    sub_res?;
                                    if let Some(unconsumed) = elem.children.get(sub_unparser.child_cursor) {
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
                                    drop(sub_unparser);
                                    sub_writer.flush()?;
                                    let buf = sub_writer.into_sink().into_vec();

                                    let val_len = match term.properties.length_units {
                                        crate::schema::ir::LengthUnits::Bits => {
                                            buf.len().saturating_mul(8)
                                        }
                                        crate::schema::ir::LengthUnits::Bytes => buf.len(),
                                        crate::schema::ir::LengthUnits::Characters => {
                                            if let Some(cb) = self.eff_encoding_char_bits(&term.properties) {
                                                buf.len().saturating_mul(8).checked_div(cb).unwrap_or(0)
                                            } else {
                                                match self.eff_encoding(&term.properties) {
                                                    crate::encoding::EncodingKind::Utf16Be
                                                    | crate::encoding::EncodingKind::Utf16Le => {
                                                        buf.len().checked_div(2).unwrap_or(0)
                                                    }
                                                    crate::encoding::EncodingKind::Utf32Be
                                                    | crate::encoding::EncodingKind::Utf32Le => {
                                                        buf.len().checked_div(4).unwrap_or(0)
                                                    }
                                                    _ => core::str::from_utf8(&buf)
                                                        .map_or(buf.len(), |s| s.chars().count()),
                                                }
                                            }
                                        }
                                    };
                                    self.write_prefix_length(val_len, &term.properties)?;
                                    self.writer.write_bytes(&buf)?;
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
                                                    l.saturating_mul(crate::encoding::encoding_unit_bits(eff_enc))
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
                                    let prev_cursor = self.child_cursor;
                                    self.child_cursor = 0;
                                    let term_res = self.unparse_term(child_id, elem);
                                    term_res?;
                                    if let Some(unconsumed) = elem.children.get(self.child_cursor) {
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
                                    self.child_cursor = prev_cursor;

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
                                            let pad_bits = target_bits.saturating_sub(consumed_bits);
                                            let fill = fill_byte_value(&term.properties)?;
                                            write_fill_padding(self.writer, fill, pad_bits)?;
                                        }
                                    }
                                }
                            } else {
                                let default_val = match el.type_ir {
                                    crate::schema::ir::CompiledType::Simple(
                                        crate::infoset::DfdlSimpleType::String,
                                    ) => Some(DfdlValue::String(alloc::string::String::new())),
                                    crate::schema::ir::CompiledType::Simple(
                                        crate::infoset::DfdlSimpleType::HexBinary,
                                    ) => Some(DfdlValue::HexBinary(alloc::vec![])),
                                    _ => el.default_value.clone(),
                                };
                                if let Some(ref val) = default_val {
                                    if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                                        validate_unparse_value(
                                            val,
                                            st,
                                            props,
                                            self.schema.max_hex_binary_length_in_bytes,
                                        )?;
                                    }
                                    self.unparse_simple_value(val, props)?;
                                }
                            }
                        }
                    }
                    ElementState::Empty => {
                        if let TermKind::Element(ref el) = term.kind {
                            let empty_val = match el.type_ir {
                                crate::schema::ir::CompiledType::Simple(
                                    crate::infoset::DfdlSimpleType::String,
                                ) => Some(DfdlValue::String(alloc::string::String::new())),
                                crate::schema::ir::CompiledType::Simple(
                                    crate::infoset::DfdlSimpleType::HexBinary,
                                ) => Some(DfdlValue::HexBinary(alloc::vec![])),
                                _ => el.default_value.clone(),
                            };
                            if let Some(ref val) = empty_val {
                                if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                                    validate_unparse_value(
                                        val,
                                        st,
                                        props,
                                        self.schema.max_hex_binary_length_in_bytes,
                                    )?;
                                }
                                self.unparse_simple_value(val, props)?;
                            }
                        }
                    }
                    ElementState::Nil => {
                        if let TermKind::Element(ref el) = term.kind {
                            if !el.is_nillable {
                                let msg = alloc::format!(
                                    "Unparse Error: Element '{}' defines nil property but is not nillable",
                                    el.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                            }
                        }
                        if let Some(nil_val) = term.properties.nil_value_str() {
                            // DFDL 1.0 §13.15: When dfdl:nilKind is 'literalCharacter',
                            // the single nil character is repeated to fill the specified length
                            // of the element. When dfdl:nilKind is 'literalValue', the nil string
                            // is written as-is.
                            if term.properties.length_kind == crate::schema::ir::LengthKind::Prefixed {
                                let sink = VecByteSink::new();
                                let mut sub_writer = crate::io::bitstream::BitWriter::new(
                                    sink,
                                    self.writer.bit_order(),
                                    self.eff_byte_order(props),
                                );
                                let mut sub_unparser = UnparserEngine::new(self.schema, &mut sub_writer);
                                sub_unparser.doc = self.doc;
                                sub_unparser.base_path = self.base_path.clone();
                                sub_unparser.current_path = self.current_path.clone();
                                sub_unparser.path_stack = self.path_stack.clone();
                                sub_unparser.active_delimiters = core::mem::take(&mut self.active_delimiters);
                                sub_unparser.current_namespaces = self.current_namespaces;
                                sub_unparser.current_occurs_index = self.current_occurs_index;
                                sub_unparser.active_variable_map = self.active_variable_map.take();
                                sub_unparser.dynamic_overrides = self.dynamic_overrides.clone();
                                let sub_res = if term.properties.nil_kind
                                    == crate::schema::ir::NilKind::LiteralCharacter
                                {
                                    let target_len = self.resolve_explicit_length(props)?.unwrap_or(1);
                                    let mut r = Ok(());
                                    for _ in 0..target_len {
                                        r = sub_unparser.write_evaluated_delimiter(nil_val, props);
                                        if r.is_err() {
                                            break;
                                        }
                                    }
                                    r
                                } else {
                                    let decoded = sub_unparser
                                        .resolve_delimiter_string(nil_val, props)?
                                        .into_owned();
                                    sub_unparser.write_padded_text(
                                        alloc::borrow::Cow::Owned(decoded),
                                        &DfdlValue::String(String::new()),
                                        props,
                                        false,
                                    )
                                };
                                self.active_delimiters = core::mem::take(&mut sub_unparser.active_delimiters);
                                self.active_variable_map = sub_unparser.active_variable_map.take();
                                drop(sub_unparser);
                                sub_res?;

                                let payload_bits = sub_writer.position().0;
                                sub_writer.flush()?;
                                let payload_bytes = sub_writer.into_sink().into_vec();
                                let val_len = match props.length_units {
                                    crate::schema::ir::LengthUnits::Bits => payload_bits,
                                    crate::schema::ir::LengthUnits::Bytes => payload_bits.div_ceil(8),
                                    crate::schema::ir::LengthUnits::Characters => {
                                        if let Some(cb) = self.eff_encoding_char_bits(props) {
                                            payload_bits.checked_div(cb).unwrap_or(0)
                                        } else {
                                            core::str::from_utf8(&payload_bytes)
                                                .map_or(payload_bytes.len(), |s| s.chars().count())
                                        }
                                    }
                                };
                                self.write_prefix_length(val_len, props)?;
                                suspensions::write_bit_chunk(self.writer, &payload_bytes, payload_bits)?;
                            } else if term.properties.nil_kind == crate::schema::ir::NilKind::LiteralCharacter {
                                let target_len = self.resolve_explicit_length(props)?.unwrap_or(1);
                                for _ in 0..target_len {
                                    self.write_evaluated_delimiter(nil_val, props)?;
                                }
                            } else {
                                let decoded =
                                    self.resolve_delimiter_string(nil_val, props)?.into_owned();
                                self.write_padded_text(
                                    alloc::borrow::Cow::Owned(decoded),
                                    &DfdlValue::String(String::new()),
                                    props,
                                    false,
                                )?;
                            }
                        } else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Element in Nil state but nilValue property is not defined in schema",
                            ));
                        }
                    }
                }
            }

            let emit_terminator = !is_nil
                || matches!(
                    term.properties.nil_value_delimiter_policy,
                    crate::schema::ir::NilValueDelimiterPolicy::Terminator
                        | crate::schema::ir::NilValueDelimiterPolicy::Both
                );
            if emit_terminator {
                if let Some(term_str) = term.properties.terminator_str() {
                    if !self.resolve_delimiter_string(term_str, props)?.is_empty() {
                        self.align_for_delimiter(props)?;
                        self.write_evaluated_delimiter(term_str, props)?;
                    }
                }
            }

            // Right framing: trailingSkip
            if term.properties.trailing_skip > 0 {
                let skip_bits = match term.properties.alignment_units {
                    crate::schema::ir::AlignmentUnits::Bytes => {
                        term.properties.trailing_skip.saturating_mul(8)
                    }
                    crate::schema::ir::AlignmentUnits::Bits => term.properties.trailing_skip,
                };
                let fill = fill_byte_value(&term.properties)?;
                write_fill_padding(self.writer, fill, skip_bits)?;
            }

            Ok(())
        })();

        #[cfg(feature = "std")]
        if self.debug_trace {
            std::eprintln!("[UNP_END] elem={}, bit_pos={}", term.name.local_name, self.writer.position().0);
        }
        self.active_delimiters.truncate(saved_delims_len);
        self.path_stack.pop();
        res
    }

    /// Emits Mandatory Text Alignment fill bits before a non-empty delimiter per DFDL §12.1.4.
    fn align_for_delimiter(
        &mut self,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        let eff_enc = self.eff_encoding_ref(props);
        let mta_bits = if crate::encoding::encoding_unit_bits(eff_enc) >= 8 {
            8
        } else {
            1
        };
        if mta_bits > 1 {
            let current_pos = self.writer.position().0;
            let rem = current_pos.checked_rem(mta_bits).unwrap_or(0);
            if rem > 0 {
                let pad = mta_bits.saturating_sub(rem);
                let fill = fill_byte_value(props)?;
                write_fill_padding(self.writer, fill, pad)?;
            }
        }
        Ok(())
    }

}
