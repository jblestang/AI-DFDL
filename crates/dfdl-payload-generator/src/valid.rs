//! Valid payload synthesis from DFDL schema definitions.
//!
//! Generates well-formed DFDL Infoset DOM trees conforming to schema facets,
//! simple/complex types, occurrence bounds, and choice branches, and unparses
//! them into binary wire payloads via `UnparserEngine` and `BitWriter`.
//!
//! # Architecture & Invariants
//! - **Cycle-safe traversal**: [`ValidPayloadBuilder`] tracks active complex-type
//!   `NodeId` ancestors in a `BTreeSet<NodeId>` so recursive schema cycles
//!   terminate cleanly without blocking DAG reuse across sibling branches.
//! - **Facet-guided scalar synthesis**: Simple elements honor schema
//!   `default_value`, `enumeration` facets, and inclusive numeric bounds
//!   (`minInclusive` / `maxInclusive`), while bounding unbounded string and
//!   hex-binary fields to at most 32 chars/bytes to keep payloads compact.
//! - **Protocol reconciliation**: `ValidPayloadBuilder::reconcile_element_consistency`
//!   and [`stanag5602_wire_fixup`] repair cross-field protocol invariants
//!   (such as STANAG 5602 SIMPLE packet dispatch codes, word counts, and checksums)
//!   that cannot be expressed solely through independent per-field facets.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset model)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (DFDL simple types)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Element defaults and validation)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and lengths)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and occurrence counts)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining facets)

use std::collections::BTreeSet;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::io::VecByteSink;
use dfdl_core::types::QName;
use dfdl_sir::semantic::{
    CompiledValidationPlan, ContentBoundary, SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_sir::types::NodeId;
use dfdl_unparser::UnparserEngine;

use crate::prng::FastPrng;
use crate::schema_walk::SchemaAnalysis;

/// Configuration options controlling valid DFDL payload synthesis.
///
/// Governs choice branch selection, array cardinality, boundary-value bias,
/// and optional wire-byte truncation during [`ValidPayloadBuilder`] execution.
///
/// # Normative References
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice branch selection)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array occurrences)
#[derive(Debug, Clone)]
pub struct GenerationConfig {
    /// Zero-based index of the choice branch to select deterministically.
    ///
    /// When `None`, branches are sampled pseudorandomly via `FastPrng`. When
    /// `Some(idx)` exceeds the branch count of a choice, selection falls back
    /// to the first branch (`index 0`).
    pub preferred_branch_index: Option<usize>,
    /// Target occurrence count for repeating array elements (`max_occurs != Some(1)`).
    ///
    /// Clamped at generation time into `[min_occurs, max_occurs.unwrap_or(3)]`
    /// so unbounded arrays stay small while satisfying schema `minOccurs`.
    pub array_occurrences: usize,
    /// Enables boundary-value bias during scalar generation.
    ///
    /// When `true`, `DfdlSimpleType::UnsignedByte` emits its inclusive upper
    /// bound (`max`) with 50% probability instead of uniform range sampling.
    pub use_boundary_values: bool,
    /// Optional maximum output length in bytes for unparsed payloads.
    ///
    /// If the serialized byte vector exceeds this limit, [`ValidPayloadBuilder::unparse_to_bytes`]
    /// truncates the buffer before invoking any wire post-processor.
    pub max_payload_size: Option<usize>,
}

impl Default for GenerationConfig {
    /// Returns a conservative default [`GenerationConfig`].
    ///
    /// Uses random choice selection (`None`), single-element arrays (`1`),
    /// uniform interior sampling (`false`), and no payload truncation (`None`).
    fn default() -> Self {
        Self {
            preferred_branch_index: None,
            array_occurrences: 1,
            use_boundary_values: false,
            max_payload_size: None,
        }
    }
}

/// Repairs NATO STANAG 5602 (SIMPLE) wire framing headers and checksums in-place.
///
/// Recomputes length, word-count, and additive checksum fields after DFDL
/// unparsing so synthetic SIMPLE packets match Wireshark `packet-simple`
/// dissector expectations. Packets shorter than 16 bytes or lacking the
/// `0x49 0x36` synchronization header are left untouched.
///
/// # Arguments
/// * `bytes` - Mutable serialized payload buffer in wire byte order.
///
/// # Wire Layout Patched
/// - Bytes `0..2`: Verified sync magic `[0x49, 0x36]` (read-only guard).
/// - Bytes `2..4`: Total packet byte length as little-endian `u16` (clamped at `u16::MAX`).
/// - Byte `10`: Payload 16-bit word count `(len - 8) / 2` as `u8`, clamped to `[4, u8::MAX]`.
/// - Last 2 bytes (`len - 2..len`): 16-bit little-endian wrapping byte sum over `0..len - 2`.
pub fn stanag5602_wire_fixup(bytes: &mut [u8]) {
    // Only patch frames carrying the 2-byte STANAG 5602 sync marker and minimum 16-byte envelope.
    if bytes.len() >= 16 && bytes.first() == Some(&0x49) && bytes.get(1) == Some(&0x36) {
        // Store total frame length in bytes (little-endian u16) at header offset 2..4.
        let total_len = (bytes.len().min(usize::from(u16::MAX))) as u16;
        if let Some(len_slot) = bytes.get_mut(2..4) {
            len_slot.copy_from_slice(&total_len.to_le_bytes());
        }
        // Compute 16-bit word count excluding 8-byte framing overhead; minimum dissector floor is 4 words.
        let packet_words = ((bytes.len().saturating_sub(8) / 2).min(usize::from(u8::MAX))) as u8;
        if let Some(words_slot) = bytes.get_mut(10) {
            *words_slot = packet_words.max(4);
        }
        // Compute 16-bit wrapping additive byte checksum over the entire packet excluding the trailing 2-byte slot.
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

/// Synthesizes valid DFDL Infoset trees and serializes them via `UnparserEngine`.
///
/// Walks the compiled `SemanticSchema` top-down from its root element using
/// deterministic pseudorandom sampling (`FastPrng`) and schema validation facets
/// to produce unparseable `InfosetDocument` instances and wire-ready byte streams.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (Infoset structure)
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple types)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice resolution)
pub struct ValidPayloadBuilder<'a, 'p> {
    /// Compiled Semantic IR (SIR) graph describing elements, groups, and facets.
    schema: &'a SemanticSchema,
    /// Precomputed schema analysis metadata retained for caller inspection.
    analysis: &'a SchemaAnalysis,
    /// Borrowed mutable deterministic PRNG so sequence calls advance caller state (`AUD-017`).
    prng: &'p mut FastPrng,
    /// Generation constraints (branch preference, array count, bounds, size cap).
    config: GenerationConfig,
    /// Optional wire-level post-processor executed after unparsing and truncation.
    post_processor: Option<fn(&mut [u8])>,
}

impl<'a, 'p> ValidPayloadBuilder<'a, 'p> {
    /// Creates a new [`ValidPayloadBuilder`] bound to a compiled schema and analysis.
    ///
    /// # Arguments
    /// * `schema` - Lowered `SemanticSchema` whose root element will be synthesized.
    /// * `analysis` - Pre-walked [`SchemaAnalysis`] summary for the schema.
    /// * `prng` - Mutable reference to deterministic [`FastPrng`] advancing state across calls.
    /// * `config` - [`GenerationConfig`] parameters for branch, array, and size control.
    ///
    /// # Returns
    /// A configured builder with `post_processor` initially set to `None`.
    pub fn new(
        schema: &'a SemanticSchema,
        analysis: &'a SchemaAnalysis,
        prng: &'p mut FastPrng,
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
    ///
    /// When set, the hook runs on the serialized `Vec<u8>` after `UnparserEngine`
    /// completes and after any `max_payload_size` truncation has been applied.
    ///
    /// # Arguments
    /// * `post_processor` - Optional mutating fixup function such as [`stanag5602_wire_fixup`].
    ///
    /// # Returns
    /// The updated builder instance for fluent method chaining.
    #[must_use]
    pub fn with_post_processor(mut self, post_processor: Option<fn(&mut [u8])>) -> Self {
        self.post_processor = post_processor;
        self
    }

    /// Returns a shared reference to the [`SchemaAnalysis`] held by this builder.
    pub fn analysis(&self) -> &SchemaAnalysis {
        self.analysis
    }

    /// Generates a valid Infoset DOM document rooted at the schema's root element.
    ///
    /// Verifies that the schema defines a root term of element kind (`SimpleElement`
    /// or `ComplexElement`) and recursively populates its subtree while guarding
    /// against cyclic complex-type definitions.
    ///
    /// # Returns
    /// A populated `InfosetDocument` ready for inspection or unparsing.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if the schema has no root term
    /// or if the root term is a model group rather than an element.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (Infoset Document & Element)
    pub fn build_infoset(&mut self) -> DFDLResult<InfosetDocument> {
        // Resolve the entry element of the compiled SIR graph.
        let root_term = self.schema.root_term().ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Root element not found in schema graph",
            )
        })?;

        // A valid DFDL Infoset document must be rooted at an element, not a bare group.
        if !matches!(
            root_term.kind,
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. }
        ) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Root term is not an Element",
            ));
        }

        // Track active complex-type NodeIds on the recursion stack to break cycles.
        let mut visited = BTreeSet::new();
        let root_elem = self.build_element(root_term, &mut visited)?;
        Ok(InfosetDocument::with_root(root_elem))
    }

    /// Serializes an Infoset document to raw binary DFDL bytes using `UnparserEngine`.
    ///
    /// Writes bits MSB-first in big-endian byte order into an in-memory `BitWriter`,
    /// flushes any trailing partial byte, optionally truncates to `max_payload_size`,
    /// and executes `post_processor` if configured.
    ///
    /// # Arguments
    /// * `doc` - Well-formed `InfosetDocument` to unparse.
    ///
    /// # Returns
    /// The synthesized wire payload as a `Vec<u8>`.
    ///
    /// # Errors
    /// Propagates any unparser or `BitWriter` I/O or framing error from `dfdl_core`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and bit alignment)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple-type unparsing)
    pub fn unparse_to_bytes(&self, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        // Initialize an in-memory sink with canonical MSB-first / big-endian bit framing.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(self.schema, &mut writer);

        // Unparse the Infoset tree and flush buffered bits into complete wire bytes.
        unparser.unparse_document(doc)?;
        writer.flush()?;
        let mut bytes = writer.into_sink().into_vec();
        // Enforce optional caller byte budget prior to wire fixups.
        if let Some(max_len) = self.config.max_payload_size {
            if bytes.len() > max_len {
                bytes.truncate(max_len);
            }
        }

        // Apply optional protocol-level fixup hook (e.g. length & checksum patching).
        if let Some(hook) = self.post_processor {
            hook(&mut bytes);
        }

        Ok(bytes)
    }

    /// Generates raw binary payload bytes directly for the schema root.
    ///
    /// Convenience wrapper that invokes [`Self::build_infoset`] followed by
    /// [`Self::unparse_to_bytes`].
    ///
    /// # Returns
    /// Synthesized and unparsed wire bytes for one payload instance.
    ///
    /// # Errors
    /// Propagates schema-definition or unparsing errors from [`Self::build_infoset`]
    /// or [`Self::unparse_to_bytes`].
    pub fn generate_bytes(&mut self) -> DFDLResult<Vec<u8>> {
        let doc = self.build_infoset()?;
        self.unparse_to_bytes(&doc)
    }

    /// Reconciles cross-field protocol consistency inside synthesized complex elements.
    ///
    /// For STANAG 5602 `SimplePacket` elements, inspects which choice branch was
    /// materialized (`link16` or `control` sub-message) and updates sibling header
    /// discriminators (`packetType` and `sourceSubnode`) so the generated Infoset
    /// matches protocol dispatch rules:
    /// - `link16` -> `packetType = 1`, `sourceSubnode = 206`
    /// - `control/status` -> `packetType = 61`, `sourceSubnode = 6`
    /// - `control/timeSync` -> `packetType = 61`, `sourceSubnode = 7`
    /// - `control/rfEvent` -> `packetType = 61`, `sourceSubnode = 4`
    /// - `control/filterConfig` -> `packetType = 61`, `sourceSubnode = 5`
    ///
    /// # Arguments
    /// * `elem` - Mutable complex `InfosetElement` whose children have already been built.
    fn reconcile_element_consistency(elem: &mut InfosetElement) {
        // Apply STANAG 5602 SIMPLE header-to-payload discriminator coupling.
        if elem.name.local_name == "SimplePacket" {
            let mut has_link16 = false;
            let mut has_control = false;
            let mut subnode_val = None;

            // Scan direct children to detect which payload choice branch was instantiated.
            for child in &elem.children {
                let InfosetNode::Element(ref child_elem) = child;
                if child_elem.name.local_name == "link16" {
                    has_link16 = true;
                } else if child_elem.name.local_name == "control" {
                    has_control = true;
                    // Inspect control grandchild to determine the matching STANAG 5602 subnode ID.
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

            // Overwrite independent random header values with the branch-consistent discriminators.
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

    /// Updates the scalar `ElementState::Value` of the first matching child element.
    ///
    /// Performs a linear scan over `parent.children` comparing `local_name`.
    /// If no child matches `name`, the call is a no-op.
    ///
    /// # Arguments
    /// * `parent` - Mutable parent complex `InfosetElement`.
    /// * `name` - Local name of the direct child element to overwrite.
    /// * `new_val` - Replacement `DfdlValue` wrapped in `ElementState::Value`.
    fn update_child_value(parent: &mut InfosetElement, name: &str, new_val: DfdlValue) {
        for child in &mut parent.children {
            let InfosetNode::Element(ref mut child_elem) = child;
            if child_elem.name.local_name == name {
                child_elem.state = ElementState::Value(new_val);
                return;
            }
        }
    }

    /// Builds an `InfosetElement` from a lowered SIR element term.
    ///
    /// For simple elements, prefers `default_value` when present and otherwise
    /// synthesizes a facet-compliant scalar via [`Self::generate_simple_value`].
    /// For complex elements, guards against recursive schema cycles using `visited`,
    /// populates children from `child_id`, and runs [`Self::reconcile_element_consistency`].
    ///
    /// # Arguments
    /// * `term` - SIR `SemanticTerm` expected to be `SimpleElement` or `ComplexElement`.
    /// * `visited` - Set of active ancestor complex-type `NodeId`s on the current DFS path.
    ///
    /// # Returns
    /// The constructed simple or complex `InfosetElement`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if `term` is not an element term,
    /// or propagates child-construction/insertion errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Element information items)
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Default values)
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
                // Use schema-specified default/fixed value when available; otherwise synthesize one.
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
                // Populate the complex container from its referenced model-group term if resolved.
                let pop_res = if let Some(child_term) = self.schema.semantic_term(type_term_id) {
                    self.populate_complex_children(child_term, &mut complex_elem, visited)
                } else {
                    Ok(())
                };
                // Remove from active stack before propagating errors so sibling DAG paths stay enabled.
                visited.remove(&type_term_id);
                pop_res?;
                // Reconcile any cross-field invariants (e.g., STANAG 5602 packetType/subnode).
                Self::reconcile_element_consistency(&mut complex_elem);
                Ok(complex_elem)
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Expected element term when building infoset node",
            )),
        }
    }

    /// Populates child nodes inside a complex `InfosetElement` from a model-group or element term.
    ///
    /// Dispatches sequences in member order, picks one branch for choices
    /// (honoring `config.preferred_branch_index` or falling back to `first()` / PRNG),
    /// dereferences `GroupRef` targets, and appends element terms directly.
    ///
    /// # Arguments
    /// * `term` - SIR term defining the complex type's content model.
    /// * `parent` - Mutable parent complex `InfosetElement` receiving child nodes.
    /// * `visited` - Active-ancestor cycle guard passed down recursive element builds.
    ///
    /// # Errors
    /// Propagates child element synthesis or `try_add_child` errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
    fn populate_complex_children(
        &mut self,
        term: &SemanticTerm,
        parent: &mut InfosetElement,
        visited: &mut BTreeSet<NodeId>,
    ) -> DFDLResult<()> {
        match &term.kind {
            SemanticTermKind::Sequence(seq) => {
                // Materialize every sequence member in schema declaration order.
                for member in &seq.members {
                    if let Some(member_term) = self.schema.semantic_term(member.member_id) {
                        self.populate_term_into(member_term, parent, visited)?;
                    }
                }
            }
            SemanticTermKind::Choice(choice) => {
                // Select either the caller-preferred branch (clamped to first on OOB) or a PRNG choice.
                let selected_branch_id = if let Some(idx) = self.config.preferred_branch_index {
                    choice
                        .branches
                        .get(idx)
                        .or_else(|| choice.branches.first())
                        .map(|b| b.branch_id)
                } else {
                    self.prng.choose(&choice.branches).map(|b| b.branch_id)
                };

                // Populate only the chosen branch into the parent complex element.
                if let Some(branch_id) = selected_branch_id {
                    if let Some(branch_term) = self.schema.semantic_term(branch_id) {
                        self.populate_term_into(branch_term, parent, visited)?;
                    }
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                // Follow resolved group reference directly to its underlying sequence or choice.
                if let Some(target_term) = self.schema.semantic_term(gref.ultimate_target) {
                    self.populate_complex_children(target_term, parent, visited)?;
                }
            }
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                // Direct element content (e.g., an unboxed choice branch element).
                let child = self.build_element(term, visited)?;
                parent.try_add_child(InfosetNode::Element(child))?;
            }
        }
        Ok(())
    }

    /// Populates a term (element, sequence, choice, or group reference) into `parent`.
    ///
    /// For element terms, computes the occurrence count: required scalars
    /// (`max_occurs == Some(1)`) emit exactly `1` instance, while arrays clamp
    /// `config.array_occurrences` to `[occurrence.min_occurs, occurrence.max_occurs.unwrap_or(3)]`.
    /// Model-group terms flatten recursively into `parent` via [`Self::populate_complex_children`].
    ///
    /// # Arguments
    /// * `term` - SIR child term inside a sequence or choice branch.
    /// * `parent` - Mutable parent complex `InfosetElement`.
    /// * `visited` - Active-ancestor cycle guard.
    ///
    /// # Errors
    /// Propagates errors from [`Self::build_element`] or `InfosetElement::try_add_child`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCount`)
    fn populate_term_into(
        &mut self,
        term: &SemanticTerm,
        parent: &mut InfosetElement,
        visited: &mut BTreeSet<NodeId>,
    ) -> DFDLResult<()> {
        match &term.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                // Emit 1 instance for non-array elements; clamp array repetitions to [min, min(max, 3)].
                let count = if occurrence.max_occurs == Some(1) {
                    1
                } else {
                    self.config
                        .array_occurrences
                        .max(occurrence.min_occurs)
                        .min(occurrence.max_occurs.unwrap_or(3))
                };

                // Build and append each occurrence as an independent Infoset child element.
                for _ in 0..count {
                    let child = self.build_element(term, visited)?;
                    parent.try_add_child(InfosetNode::Element(child))?;
                }
            }
            SemanticTermKind::Sequence(_)
            | SemanticTermKind::Choice(_)
            | SemanticTermKind::GroupRef(_) => {
                // Nested model groups share the same parent Infoset container.
                self.populate_complex_children(term, parent, visited)?;
            }
        }
        Ok(())
    }

    /// Generates a valid scalar `DfdlValue` conforming to element type, framing, and validation facets.
    ///
    /// Precedence order:
    /// 1. Non-empty `enumeration` facet values (sampled uniformly and parsed via [`Self::parse_value_from_str`]).
    /// 2. Type-specific domain bounded by `minInclusive` / `maxInclusive` facets when parseable,
    ///    or safe default ranges otherwise.
    /// 3. Framing-derived byte/char length for `String` and `HexBinary`, capped at `32`.
    ///
    /// # Arguments
    /// * `term` - SIR element term providing framing `ContentBoundary` hints.
    /// * `simple_type` - Target `DfdlSimpleType` variant for the value.
    /// * `validation` - Compiled XSD/DFDL facet constraints (`enumeration`, `minInclusive`, `maxInclusive`).
    ///
    /// # Returns
    /// A `DfdlValue` compatible with `simple_type` and `UnparserEngine`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (DFDL Simple Types)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facets: `enumeration`, `minInclusive`, `maxInclusive`)
    fn generate_simple_value(
        &mut self,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
        validation: &CompiledValidationPlan,
    ) -> DfdlValue {
        let constraints = validation.constraints.as_ref();

        // Check for enumeration facet first; enumerated literals override numeric range synthesis.
        if let Some(enums) = constraints
            .map(|c| c.enumeration())
            .filter(|e| !e.is_empty())
        {
            if let Some(enum_val) = self.prng.choose(enums) {
                return self.parse_value_from_str(enum_val, simple_type);
            }
        }

        // Extract optional inclusive range bounds as raw facet strings for per-type parsing.
        let min_inc = constraints.and_then(|c| c.min_inclusive());
        let max_inc = constraints.and_then(|c| c.max_inclusive());

        match simple_type {
            // 8-bit unsigned integer [0..=255]; honors boundary-value spike when configured.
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
            // 16-bit unsigned integer [0..=65535].
            DfdlSimpleType::UnsignedShort => {
                let min = min_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let max = max_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(65535);
                let val = self.prng.next_range_u64(min, max);
                DfdlValue::UnsignedShort(val as u16)
            }
            // 32-bit unsigned integer; defaults to [0..=100_000] to avoid extreme test counts/lengths.
            DfdlSimpleType::UnsignedInt => {
                let min = min_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let max = max_inc
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(100_000);
                let val = self.prng.next_range_u64(min, max);
                DfdlValue::UnsignedInt(val as u32)
            }
            // 64-bit unsigned integer; defaults to [0..=1_000_000_000].
            DfdlSimpleType::UnsignedLong => {
                let min = min_inc.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let max = max_inc
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(1_000_000_000);
                let val = self.prng.next_range_u64(min, max);
                DfdlValue::UnsignedLong(val)
            }
            // 8-bit signed integer [-128..=127].
            DfdlSimpleType::Byte => {
                let min = min_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(-128);
                let max = max_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(127);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Byte(val as i8)
            }
            // 16-bit signed integer [-32768..=32767].
            DfdlSimpleType::Short => {
                let min = min_inc
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(-32768);
                let max = max_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(32767);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Short(val as i16)
            }
            // 32-bit signed integer; defaults to non-negative [0..=100_000] for length-ref safety.
            DfdlSimpleType::Int => {
                let min = min_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                let max = max_inc
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(100_000);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Int(val as i32)
            }
            // 64-bit signed integer; defaults to non-negative [0..=1_000_000_000].
            DfdlSimpleType::Long => {
                let min = min_inc.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                let max = max_inc
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(1_000_000_000);
                let val = self.prng.next_range_i64(min, max);
                DfdlValue::Long(val)
            }
            // IEEE-754 single-precision float quantized into 1000 steps across [min, max].
            DfdlSimpleType::Float => {
                let min = min_inc.and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                let max = max_inc
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(1000.0);
                let norm = (self.prng.next_u32().checked_rem(1000).unwrap_or(0)) as f32 / 1000.0;
                let val = min + norm * (max - min);
                DfdlValue::Float(val)
            }
            // IEEE-754 double-precision float quantized into 1000 steps across [min, max].
            DfdlSimpleType::Double => {
                let min = min_inc.and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let max = max_inc
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(1000.0);
                let norm = f64::from(self.prng.next_u32().checked_rem(1000).unwrap_or(0)) / 1000.0;
                let val = min + norm * (max - min);
                DfdlValue::Double(val)
            }
            // Uniform 50/50 boolean selection.
            DfdlSimpleType::Boolean => DfdlValue::Boolean(self.prng.gen_bool(0.5)),
            // ASCII uppercase string sized from fixed framing length (or 5 chars), capped at 32.
            DfdlSimpleType::String => {
                let len = match term.framing.content_boundary {
                    ContentBoundary::FixedChars(n) => n,
                    ContentBoundary::FixedBits(b) => b.div_ceil(8),
                    _ => 5,
                }
                .min(32);
                let mut s = String::with_capacity(len);
                for _ in 0..len {
                    // Map uniform remainder in [0..26) onto ASCII 'A'..='Z'.
                    let letter_idx = self.prng.next_u32().checked_rem(26).unwrap_or(0) as u8;
                    let ch = b'A'.saturating_add(letter_idx) as char;
                    s.push(ch);
                }
                DfdlValue::String(s)
            }
            // Raw byte sequence sized from fixed bit/char boundary (or 4 bytes), capped at 32.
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
            // Representative ISO-8601 time literal for xs:time elements.
            DfdlSimpleType::Time => DfdlValue::String("01:02:03".into()),
            // Representative ISO-8601 calendar date literal for xs:date elements.
            DfdlSimpleType::Date => DfdlValue::String("2026-11-02".into()),
            // Representative UTC ISO-8601 timestamp literal for xs:dateTime elements.
            DfdlSimpleType::DateTime => DfdlValue::String("2026-11-02T12:00:00Z".into()),
            // Representative canonical xs:decimal string value.
            DfdlSimpleType::Decimal => DfdlValue::Decimal("42.0".into()),
            // Representative canonical xs:integer / xs:nonNegativeInteger decimal string value.
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger => {
                DfdlValue::Decimal("42".into())
            }
        }
    }

    /// Parses a string representation (typically from an `enumeration` facet) into a typed `DfdlValue`.
    ///
    /// Numeric variants default to `0` / `0.0` if `s` fails to parse; `Boolean` accepts
    /// case-insensitive `"true"` or `"1"` as `true` and all other strings as `false`.
    /// Temporal, string, decimal, and binary types retain `s` verbatim as `DfdlValue::String`.
    ///
    /// # Arguments
    /// * `s` - Lexical facet literal extracted from the schema.
    /// * `simple_type` - Target `DfdlSimpleType` guiding the conversion.
    ///
    /// # Returns
    /// The parsed `DfdlValue` matching `simple_type`.
    fn parse_value_from_str(&self, s: &str, simple_type: DfdlSimpleType) -> DfdlValue {
        match simple_type {
            DfdlSimpleType::UnsignedByte => DfdlValue::UnsignedByte(s.parse::<u8>().unwrap_or(0)),
            DfdlSimpleType::UnsignedShort => {
                DfdlValue::UnsignedShort(s.parse::<u16>().unwrap_or(0))
            }
            DfdlSimpleType::UnsignedInt => DfdlValue::UnsignedInt(s.parse::<u32>().unwrap_or(0)),
            DfdlSimpleType::UnsignedLong => DfdlValue::UnsignedLong(s.parse::<u64>().unwrap_or(0)),
            DfdlSimpleType::Byte => DfdlValue::Byte(s.parse::<i8>().unwrap_or(0)),
            DfdlSimpleType::Short => DfdlValue::Short(s.parse::<i16>().unwrap_or(0)),
            DfdlSimpleType::Int => DfdlValue::Int(s.parse::<i32>().unwrap_or(0)),
            DfdlSimpleType::Long => DfdlValue::Long(s.parse::<i64>().unwrap_or(0)),
            DfdlSimpleType::Float => DfdlValue::Float(s.parse::<f32>().unwrap_or(0.0)),
            DfdlSimpleType::Double => DfdlValue::Double(s.parse::<f64>().unwrap_or(0.0)),
            DfdlSimpleType::Boolean => {
                DfdlValue::Boolean(s.eq_ignore_ascii_case("true") || s == "1")
            }
            _ => DfdlValue::String(s.to_string()),
        }
    }
}
