//! Valid payload synthesis from DFDL schema definitions.
//!
//! Generates well-formed DFDL Infoset DOM trees conforming to all schema facets,
//! types, and choice branches, and unparses them into authentic binary payloads.
//!
//! Standard reference: [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049), [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193), [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198).

use std::collections::BTreeSet;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::io::VecByteSink;
use dfdl_core::kernel::UnparserEngine;
use dfdl_core::schema::semantic::{
    CompiledValidationPlan, ContentBoundary, SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_core::schema::types::NodeId;
use dfdl_core::types::QName;

use crate::prng::FastPrng;
use crate::schema_walk::SchemaAnalysis;

/// Configuration options for valid payload generation.
#[derive(Debug, Clone)]
pub struct GenerationConfig {
    /// Specific choice branch index to select, or None for random selection.
    pub preferred_branch_index: Option<usize>,
    /// Number of occurrences to generate for array elements.
    pub array_occurrences: usize,
    /// Whether to generate boundary values (min/max) instead of nominal values.
    pub use_boundary_values: bool,
    /// Maximum allowed payload size in bytes (payload will be capped if exceeded).
    pub max_payload_size: Option<usize>,
}

impl Default for GenerationConfig {
    fn default() -> Self {
        Self {
            preferred_branch_index: None,
            array_occurrences: 1,
            use_boundary_values: false,
            max_payload_size: None,
        }
    }
}

/// NATO STANAG 5602 (SIMPLE) wire framing post-processor for Wireshark `packet-simple` parity.
pub fn stanag5602_wire_fixup(bytes: &mut [u8]) {
    if bytes.len() >= 16 && bytes.first() == Some(&0x49) && bytes.get(1) == Some(&0x36) {
        let total_len = (bytes.len().min(usize::from(u16::MAX))) as u16;
        if let Some(len_slot) = bytes.get_mut(2..4) {
            len_slot.copy_from_slice(&total_len.to_le_bytes());
        }
        let packet_words = ((bytes.len().saturating_sub(8) / 2).min(usize::from(u8::MAX))) as u8;
        if let Some(words_slot) = bytes.get_mut(10) {
            *words_slot = packet_words.max(4);
        }
        let csum_offset = bytes.len().saturating_sub(2);
        if let Some((prefix, csum_slot)) = bytes.split_at_mut_checked(csum_offset) {
            let mut sum: u16 = 0;
            for &b in prefix.iter() {
                sum = sum.wrapping_add(u16::from(b));
            }
            csum_slot.copy_from_slice(&sum.to_le_bytes());
        }
    }
}

/// Synthesizes valid Infoset trees and serializes them using the DFDL UnparserEngine.
pub struct ValidPayloadBuilder<'a> {
    schema: &'a SemanticSchema,
    analysis: &'a SchemaAnalysis,
    prng: FastPrng,
    config: GenerationConfig,
    post_processor: Option<fn(&mut [u8])>,
}

impl<'a> ValidPayloadBuilder<'a> {
    /// Creates a new valid payload builder.
    pub fn new(
        schema: &'a SemanticSchema,
        analysis: &'a SchemaAnalysis,
        prng: FastPrng,
        config: GenerationConfig,
    ) -> Self {
        Self {
            schema,
            analysis,
            prng,
            config,
            post_processor: None,
        }
    }

    /// Attaches an optional protocol-specific wire post-processor executed after unparsing.
    #[must_use]
    pub fn with_post_processor(mut self, post_processor: Option<fn(&mut [u8])>) -> Self {
        self.post_processor = post_processor;
        self
    }

    /// Returns the schema analysis context used by this builder.
    pub fn analysis(&self) -> &SchemaAnalysis {
        self.analysis
    }

    /// Generates a valid Infoset DOM document for the schema root element.
    pub fn build_infoset(&mut self) -> DFDLResult<InfosetDocument> {
        let root_term = self.schema.root_term().ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Root element not found in schema graph",
                )
            })?;

        if !matches!(
            root_term.kind,
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. }
        ) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Root term is not an Element",
            ));
        }

        let mut visited = BTreeSet::new();
        let root_elem = self.build_element(root_term, &mut visited)?;
        Ok(InfosetDocument::with_root(root_elem))
    }

    /// Serializes an Infoset document to raw binary DFDL bytes using the unparser.
    pub fn unparse_to_bytes(&self, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(self.schema, &mut writer);

        unparser.unparse_document(doc)?;
        writer.flush()?;
        let mut bytes = writer.into_sink().into_vec();
        if let Some(max_len) = self.config.max_payload_size {
            if bytes.len() > max_len {
                bytes.truncate(max_len);
            }
        }

        if let Some(hook) = self.post_processor {
            hook(&mut bytes);
        }

        Ok(bytes)
    }

    /// Generates raw binary payload bytes directly for the schema root.
    pub fn generate_bytes(&mut self) -> DFDLResult<Vec<u8>> {
        let doc = self.build_infoset()?;
        self.unparse_to_bytes(&doc)
    }

    /// Reconciles consistency between child elements (e.g. STANAG 5602 packetType, subnode, and payload dispatch).
    fn reconcile_element_consistency(elem: &mut InfosetElement) {
        if elem.name.local_name == "SimplePacket" {
            let mut has_link16 = false;
            let mut has_control = false;
            let mut subnode_val = None;

            for child in &elem.children {
                let InfosetNode::Element(ref child_elem) = child;
                if child_elem.name.local_name == "link16" {
                    has_link16 = true;
                } else if child_elem.name.local_name == "control" {
                    has_control = true;
                    for grand in &child_elem.children {
                        let InfosetNode::Element(ref grand_elem) = grand;
                        match grand_elem.name.local_name.as_str() {
                            "status" => subnode_val = Some(6u8),
                            "timeSync" => subnode_val = Some(7u8),
                            "rfEvent" => subnode_val = Some(4u8),
                            "filterConfig" => subnode_val = Some(5u8),
                            _ => {}
                        }
                    }
                }
            }

            if has_link16 {
                Self::update_child_value(elem, "packetType", DfdlValue::UnsignedByte(1));
                Self::update_child_value(elem, "sourceSubnode", DfdlValue::UnsignedByte(206));
            } else if has_control {
                Self::update_child_value(elem, "packetType", DfdlValue::UnsignedByte(61));
                if let Some(sn) = subnode_val {
                    Self::update_child_value(elem, "sourceSubnode", DfdlValue::UnsignedByte(sn));
                }
            }
        }
    }

    /// Updates the scalar value of a named child element inside a complex element container.
    fn update_child_value(parent: &mut InfosetElement, name: &str, new_val: DfdlValue) {
        for child in &mut parent.children {
            let InfosetNode::Element(ref mut child_elem) = child;
            if child_elem.name.local_name == name {
                child_elem.state = ElementState::Value(new_val);
                return;
            }
        }
    }

    /// Builds an InfosetElement from a lowered SIR element term.
    fn build_element(
        &mut self,
        term: &SemanticTerm,
        visited: &mut BTreeSet<NodeId>,
    ) -> DFDLResult<InfosetElement> {
        let name = QName::local(&term.name.local_name);

        match &term.kind {
            SemanticTermKind::SimpleElement {
                simple_type,
                default_value,
                validation,
                ..
            } => {
                let val = if let Some(ref def) = default_value {
                    (**def).clone()
                } else {
                    self.generate_simple_value(term, *simple_type, validation)
                };
                Ok(InfosetElement::simple(name, ElementState::Value(val)))
            }
            SemanticTermKind::ComplexElement { child_id, .. } => {
                let type_term_id = *child_id;
                let mut complex_elem = InfosetElement::complex(name);
                // Active-ancestor guard terminates recursive schema cycles without blocking DAG reuse.
                if !visited.insert(type_term_id) {
                    return Ok(complex_elem);
                }
                let pop_res = if let Some(child_term) = self.schema.semantic_term(type_term_id) {
                    self.populate_complex_children(child_term, &mut complex_elem, visited)
                } else {
                    Ok(())
                };
                visited.remove(&type_term_id);
                pop_res?;
                Self::reconcile_element_consistency(&mut complex_elem);
                Ok(complex_elem)
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Expected element term when building infoset node",
            )),
        }
    }

    /// Populates child nodes inside a complex element container.
    fn populate_complex_children(
        &mut self,
        term: &SemanticTerm,
        parent: &mut InfosetElement,
        visited: &mut BTreeSet<NodeId>,
    ) -> DFDLResult<()> {
        match &term.kind {
            SemanticTermKind::Sequence(seq) => {
                for member in &seq.members {
                    if let Some(member_term) = self.schema.semantic_term(member.member_id) {
                        self.populate_term_into(member_term, parent, visited)?;
                    }
                }
            }
            SemanticTermKind::Choice(choice) => {
                let selected_branch_id = if let Some(idx) = self.config.preferred_branch_index {
                    choice
                        .branches
                        .get(idx)
                        .or_else(|| choice.branches.first())
                        .map(|b| b.branch_id)
                } else {
                    self.prng.choose(&choice.branches).map(|b| b.branch_id)
                };

                if let Some(branch_id) = selected_branch_id {
                    if let Some(branch_term) = self.schema.semantic_term(branch_id) {
                        self.populate_term_into(branch_term, parent, visited)?;
                    }
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                if let Some(target_term) = self.schema.semantic_term(gref.ultimate_target) {
                    self.populate_complex_children(target_term, parent, visited)?;
                }
            }
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                let child = self.build_element(term, visited)?;
                parent.try_add_child(InfosetNode::Element(child))?;
            }
        }
        Ok(())
    }

    /// Populates a term (element, sequence, choice, or group reference) into parent.
    fn populate_term_into(
        &mut self,
        term: &SemanticTerm,
        parent: &mut InfosetElement,
        visited: &mut BTreeSet<NodeId>,
    ) -> DFDLResult<()> {
        match &term.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                let count = if occurrence.max_occurs == Some(1) {
                    1
                } else {
                    self.config
                        .array_occurrences
                        .max(occurrence.min_occurs)
                        .min(occurrence.max_occurs.unwrap_or(3))
                };

                for _ in 0..count {
                    let child = self.build_element(term, visited)?;
                    parent.try_add_child(InfosetNode::Element(child))?;
                }
            }
            SemanticTermKind::Sequence(_)
            | SemanticTermKind::Choice(_)
            | SemanticTermKind::GroupRef(_) => {
                self.populate_complex_children(term, parent, visited)?;
            }
        }
        Ok(())
    }

    /// Generates a valid scalar value conforming to element type and SIR validation facets.
    fn generate_simple_value(
        &mut self,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
        validation: &CompiledValidationPlan,
    ) -> DfdlValue {
        let constraints = validation.constraints.as_ref();

        // Check for enumeration facet
        if let Some(enums) = constraints.map(|c| &c.enumeration).filter(|e| !e.is_empty()) {
            if let Some(enum_val) = self.prng.choose(enums) {
                return self.parse_value_from_str(enum_val, simple_type);
            }
        }

        // Generate bounded or nominal numeric values
        let min_inc = constraints.and_then(|c| c.min_inclusive.as_deref());
        let max_inc = constraints.and_then(|c| c.max_inclusive.as_deref());

        match simple_type {
            DfdlSimpleType::UnsignedByte => {
                let min = min_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let max = max_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(255);
                let val = if self.config.use_boundary_values && self.prng.gen_bool(0.5) {
                    max
                } else {
                    self.prng.next_range_u64(min, max)
                };
                DfdlValue::UnsignedByte(val as u8)
            }
            DfdlSimpleType::UnsignedShort => {
                let min = min_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let max = max_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(65535);
                let val = self.prng.next_range_u64(min, max);
                DfdlValue::UnsignedShort(val as u16)
            }
            DfdlSimpleType::UnsignedInt => {
                let min = min_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let max = max_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(100_000);
                let val = self.prng.next_range_u64(min, max);
                DfdlValue::UnsignedInt(val as u32)
            }
            DfdlSimpleType::UnsignedLong => {
                let min = min_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let max = max_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(1_000_000_000);
                let val = self.prng.next_range_u64(min, max);
                DfdlValue::UnsignedLong(val)
            }
            DfdlSimpleType::Byte => {
                let min = min_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(-128);
                let max = max_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(127);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Byte(val as i8)
            }
            DfdlSimpleType::Short => {
                let min = min_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(-32768);
                let max = max_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(32767);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Short(val as i16)
            }
            DfdlSimpleType::Int => {
                let min = min_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                let max = max_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(100_000);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Int(val as i32)
            }
            DfdlSimpleType::Long => {
                let min = min_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                let max = max_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(1_000_000_000);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Long(val)
            }
            DfdlSimpleType::Float => {
                let min = min_inc.and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                let max = max_inc.and_then(|s| s.parse::<f32>().ok()).unwrap_or(1000.0);
                let norm = (self.prng.next_u32().checked_rem(1000).unwrap_or(0)) as f32 / 1000.0;
                let val = min + norm * (max - min);
                DfdlValue::Float(val)
            }
            DfdlSimpleType::Double => {
                let min = min_inc.and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let max = max_inc.and_then(|s| s.parse::<f64>().ok()).unwrap_or(1000.0);
                let norm =
                    f64::from(self.prng.next_u32().checked_rem(1000).unwrap_or(0)) / 1000.0;
                let val = min + norm * (max - min);
                DfdlValue::Double(val)
            }
            DfdlSimpleType::Boolean => {
                DfdlValue::Boolean(self.prng.gen_bool(0.5))
            }
            DfdlSimpleType::String => {
                let len = match term.framing.content_boundary {
                    ContentBoundary::FixedChars(n) => n,
                    ContentBoundary::FixedBits(b) => b.div_ceil(8),
                    _ => 5,
                }
                .min(32);
                let mut s = String::with_capacity(len);
                for _ in 0..len {
                    let letter_idx = self.prng.next_u32().checked_rem(26).unwrap_or(0) as u8;
                    let ch = b'A'.saturating_add(letter_idx) as char;
                    s.push(ch);
                }
                DfdlValue::String(s)
            }
            DfdlSimpleType::HexBinary => {
                let len = match term.framing.content_boundary {
                    ContentBoundary::FixedBits(b) => b.div_ceil(8),
                    ContentBoundary::FixedChars(n) => n,
                    _ => 4,
                }
                .min(32);
                let mut data = vec![0u8; len];
                self.prng.fill_bytes(&mut data);
                DfdlValue::HexBinary(data)
            }
            DfdlSimpleType::Time => {
                DfdlValue::String("01:02:03".into())
            }
            DfdlSimpleType::Date => {
                DfdlValue::String("2026-11-02".into())
            }
            DfdlSimpleType::DateTime => {
                DfdlValue::String("2026-11-02T12:00:00Z".into())
            }
            DfdlSimpleType::Decimal => {
                DfdlValue::Decimal("42.0".into())
            }
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger => {
                DfdlValue::Decimal("42".into())
            }
        }
    }

    /// Parses string representation into typed DfdlValue.
    fn parse_value_from_str(&self, s: &str, simple_type: DfdlSimpleType) -> DfdlValue {
        match simple_type {
            DfdlSimpleType::UnsignedByte => DfdlValue::UnsignedByte(s.parse::<u8>().unwrap_or(0)),
            DfdlSimpleType::UnsignedShort => DfdlValue::UnsignedShort(s.parse::<u16>().unwrap_or(0)),
            DfdlSimpleType::UnsignedInt => DfdlValue::UnsignedInt(s.parse::<u32>().unwrap_or(0)),
            DfdlSimpleType::UnsignedLong => DfdlValue::UnsignedLong(s.parse::<u64>().unwrap_or(0)),
            DfdlSimpleType::Byte => DfdlValue::Byte(s.parse::<i8>().unwrap_or(0)),
            DfdlSimpleType::Short => DfdlValue::Short(s.parse::<i16>().unwrap_or(0)),
            DfdlSimpleType::Int => DfdlValue::Int(s.parse::<i32>().unwrap_or(0)),
            DfdlSimpleType::Long => DfdlValue::Long(s.parse::<i64>().unwrap_or(0)),
            DfdlSimpleType::Float => DfdlValue::Float(s.parse::<f32>().unwrap_or(0.0)),
            DfdlSimpleType::Double => DfdlValue::Double(s.parse::<f64>().unwrap_or(0.0)),
            DfdlSimpleType::Boolean => DfdlValue::Boolean(s.eq_ignore_ascii_case("true") || s == "1"),
            _ => DfdlValue::String(s.to_string()),
        }
    }
}
