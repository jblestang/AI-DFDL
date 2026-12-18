//! Hybrid JIT + Interpreter execution runtime for DFDL schemas.
//!
//! # Architecture Role
//!
//! [`HybridRuntime`] sits at the top of the `dfdl-jit` execution stack, bridging
//! ahead-of-time Cranelift native compilation ([`JitDecoder`] and [`JitEncoder`])
//! with the full-spec interpreter ([`ParserEngine`] and [`UnparserEngine`]).
//! During construction ([`HybridRuntime::new`]), every complex element in a
//! [`SemanticSchema`] is analyzed via [`JitRecordLayout::from_subtree`] and
//! classified as either [`JitEligibility::Eligible`] (native machine code
//! generated with [`JitOptimizationLevel::Aggressive`]) or
//! [`JitEligibility::InterpreterOnly`] (retained for interpreter execution).
//!
//! # Execution Tiers
//!
//! 1. **Raw subtree codecs** ([`HybridRuntime::decode_subtree_raw`] /
//!    [`HybridRuntime::encode_subtree_raw`]): Direct O(1) dispatch by [`NodeId`]
//!    into precompiled native decoders/encoders operating on caller-supplied
//!    wire and host record byte slices.
//! 2. **Whole-document direct fast path** ([`HybridRuntime::parse_document`] /
//!    [`HybridRuntime::unparse_document`]): When the root element passes
//!    `is_direct_doc_eligible` (flat sequence of fixed-width scalar or
//!    `xs:hexBinary` fields and fixed-count arrays, with no choice groups or
//!    nested complex elements), the runtime bypasses the interpreter state
//!    machine and materializes or serializes an [`InfosetDocument`] directly.
//! 3. **Interpreter fallback**: Any subtree or document outside the JIT subset
//!    (variable-length framing, DFDL expressions, nested complex layouts on the
//!    document path, or runtime length mismatches) seamlessly delegates to
//!    [`ParserEngine`] or [`UnparserEngine`] configured with
//!    [`BitOrder::MostSignificantBitFirst`] and [`ByteOrder::BigEndian`].
//!
//! # Key Invariants
//!
//! - `subtrees` is a dense vector indexed directly by `node_id.0 as usize` so
//!   hot-path lookups never hash or allocate.
//! - Direct infoset materialization and packing preserve canonical schema member
//!   order and element [`QName`] metadata so JIT outputs match [`ParserEngine`]
//!   1:1.
//! - Unparse falls back transparently to [`UnparserEngine`] whenever the input
//!   [`InfosetDocument`] shape does not match the compiled flat layout.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Length Properties)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence)

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::parser::ParserEngine;
use dfdl_core::kernel::unparser::UnparserEngine;
use dfdl_core::schema::semantic::{SemanticSchema, SemanticTermKind};
use dfdl_core::schema::types::NodeId;
use dfdl_core::types::QName;

use crate::compiler::{
    compile_encoder_with_options, compile_record_with_options, JitDecoder, JitEncoder,
};
use crate::error::JitResult;
use crate::layout::JitRecordLayout;
use crate::optimizer::JitOptimizationLevel;

/// Static JIT compilation eligibility classification for one complex element subtree.
///
/// Produced during [`HybridRuntime::new`] for each complex element found in the
/// [`SemanticSchema`] to summarize whether native Cranelift codecs were emitted
/// or why execution must remain on the interpreter path.
///
/// # Normative References
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitEligibility {
    /// Subtree was lowered and compiled cleanly to native machine code.
    Eligible {
        /// Exact minimum wire payload size in bytes required across all branches.
        min_wire_bytes: usize,
        /// Host decoded record buffer size in bytes (including any choice discriminant header).
        record_size: usize,
        /// Number of flat or dot-flattened scalar fields in the compiled layout.
        field_count: usize,
        /// Number of fixed-count scalar arrays in the compiled layout.
        array_count: usize,
        /// Number of choice branches (`0` for flat sequences without top-level choices).
        branch_count: usize,
    },
    /// Subtree requires interpreter execution because of dynamic framing, expressions, or layout bounds.
    InterpreterOnly {
        /// Diagnostic reason explaining why layout lowering or Cranelift compilation declined this subtree.
        reason: String,
    },
}

/// Per-subtree eligibility entry recorded by [`HybridRuntime::new`].
///
/// Preserves the [`NodeId`], element local name, and [`JitEligibility`] outcome
/// in schema traversal order so diagnostics and tests can inspect coverage
/// across mixed JIT / interpreter schemas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtreeEligibility {
    /// Compiled term node identifier in the [`SemanticSchema`].
    pub node_id: NodeId,
    /// Local element name of the subtree root (without XML namespace prefix).
    pub name: String,
    /// Classification result indicating native JIT readiness or interpreter fallback reason.
    pub eligibility: JitEligibility,
}

/// Internal bundle holding the compiled native codecs and direct-document flag
/// for a single JIT-eligible complex element subtree.
struct CompiledSubtree {
    /// Native Cranelift decoder lowering wire bytes into a host record buffer.
    decoder: JitDecoder,
    /// Native Cranelift encoder packing a host record buffer back into wire bytes.
    encoder: JitEncoder,
    /// `true` when the root element matches the flat direct-infoset contract of
    /// [`try_jit_parse_flat_doc`] and [`try_jit_unparse_flat_doc`].
    direct_doc_eligible: bool,
}

/// Hybrid execution runtime pairing compiled Cranelift codecs for every JIT-eligible subtree
/// with full [`ParserEngine`] / [`UnparserEngine`] fallback for interpreter-only constructs.
///
/// Holds a borrowed reference to the source [`SemanticSchema`] for lifetime `'a`,
/// a dense `NodeId`-indexed table of compiled subtree codecs, and the full
/// diagnostic [`SubtreeEligibility`] report for every complex element in the schema.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Length Properties)
pub struct HybridRuntime<'a> {
    /// Borrowed compiled semantic schema used both for metadata lookup and interpreter fallback.
    schema: &'a SemanticSchema,
    /// Ordered per-complex-element eligibility diagnostics captured at construction time.
    reports: Vec<SubtreeEligibility>,
    /// Dense slot table indexed by `node_id.0 as usize`; `Some` indicates a compiled native codec pair.
    subtrees: Vec<Option<CompiledSubtree>>,
}

impl<'a> HybridRuntime<'a> {
    /// Analyzes every complex element subtree in `schema` and precompiles all `JIT_ELIGIBLE`
    /// subtrees into native decoders and encoders.
    ///
    /// Iterates over every term in `schema`, skips non-complex terms (simple elements
    /// and group nodes), attempts [`JitRecordLayout::from_subtree`] lowering, and—when
    /// lowering succeeds—compiles both [`JitDecoder`] and [`JitEncoder`] at
    /// [`JitOptimizationLevel::Aggressive`]. Failures at any stage are non-fatal and
    /// recorded as [`JitEligibility::InterpreterOnly`] in [`Self::eligibility_report`].
    ///
    /// # Arguments
    /// - `schema`: Compiled [`SemanticSchema`] whose complex element subtrees are analyzed
    ///   and borrowed for interpreter fallback.
    ///
    /// # Returns
    /// A ready-to-execute [`HybridRuntime`] populated with dense `NodeId`-indexed codecs
    /// and per-subtree eligibility diagnostics.
    #[must_use]
    pub fn new(schema: &'a SemanticSchema) -> Self {
        // Compute the highest 0-based `NodeId` so the subtree vector can be indexed in O(1).
        let max_id = schema
            .terms_iter()
            .map(|t| t.id.0 as usize)
            .max()
            .unwrap_or(0);
        // Empty schemas allocate zero slots; non-empty schemas saturate `+ 1` to avoid overflow.
        let slot_len = if schema.term_count() == 0 {
            0
        } else {
            max_id.saturating_add(1)
        };
        let mut subtrees = Vec::with_capacity(slot_len);
        subtrees.resize_with(slot_len, || None);
        let mut reports = Vec::new();

        for term in schema.terms_iter() {
            // Only complex elements (those owning a child sequence/choice group) represent subtrees.
            if term.complex_child_id().is_none() {
                continue;
            }
            let name = term.name.local_name.clone();
            // Step 1: Lower the subtree into a fixed-offset JIT record layout.
            let layout = match JitRecordLayout::from_subtree(schema, term.id) {
                Ok(l) => l,
                Err(err) => {
                    reports.push(SubtreeEligibility {
                        node_id: term.id,
                        name,
                        eligibility: JitEligibility::InterpreterOnly {
                            reason: err.to_string(),
                        },
                    });
                    continue;
                }
            };
            // Snapshot static layout metrics before transferring ownership of `layout` to the compiler.
            let min_wire_bytes = layout.min_wire_bytes;
            let record_size = layout.record_size;
            let field_count = layout.fields.len();
            let array_count = layout.arrays.len();
            let branch_count = layout.choice_branches.len();
            // Step 2: Compile the native wire-to-host decoder (cloning `layout` for the encoder pass).
            let decoder =
                match compile_record_with_options(layout.clone(), JitOptimizationLevel::Aggressive) {
                    Ok(d) => d,
                    Err(err) => {
                        reports.push(SubtreeEligibility {
                            node_id: term.id,
                            name,
                            eligibility: JitEligibility::InterpreterOnly {
                                reason: err.to_string(),
                            },
                        });
                        continue;
                    }
                };
            // Step 3: Compile the paired native host-to-wire encoder from the same layout.
            let encoder =
                match compile_encoder_with_options(layout, JitOptimizationLevel::Aggressive) {
                    Ok(e) => e,
                    Err(err) => {
                        reports.push(SubtreeEligibility {
                            node_id: term.id,
                            name,
                            eligibility: JitEligibility::InterpreterOnly {
                                reason: err.to_string(),
                            },
                        });
                        continue;
                    }
                };
            // Step 4: Check whether whole-document infoset fast paths can bypass `ParserEngine` / `UnparserEngine`.
            let direct_doc_eligible =
                is_direct_doc_eligible(schema, term.id, decoder.layout());
            reports.push(SubtreeEligibility {
                node_id: term.id,
                name,
                eligibility: JitEligibility::Eligible {
                    min_wire_bytes,
                    record_size,
                    field_count,
                    array_count,
                    branch_count,
                },
            });
            // Install the compiled pair at the slot matching the complex element's 0-based `NodeId`.
            if let Some(slot) = subtrees.get_mut(term.id.0 as usize) {
                *slot = Some(CompiledSubtree {
                    decoder,
                    encoder,
                    direct_doc_eligible,
                });
            }
        }

        Self {
            schema,
            reports,
            subtrees,
        }
    }

    /// Returns the JIT eligibility classification for every complex element in the schema.
    ///
    /// # Returns
    /// A slice of [`SubtreeEligibility`] entries ordered identically to `schema.terms_iter()`.
    #[must_use]
    pub fn eligibility_report(&self) -> &[SubtreeEligibility] {
        &self.reports
    }

    /// Returns `true` when subtree `node_id` compiled cleanly to native Cranelift codecs.
    ///
    /// # Arguments
    /// - `node_id`: Term identifier (`NodeId`) of the complex element to query.
    ///
    /// # Returns
    /// `true` if `node_id` lies within the subtree table and holds a compiled `CompiledSubtree`;
    /// `false` for simple terms, interpreter-only complex terms, or out-of-range IDs.
    #[must_use]
    pub fn is_jit_eligible(&self, node_id: NodeId) -> bool {
        self.subtrees
            .get(node_id.0 as usize)
            .is_some_and(Option::is_some)
    }

    /// Decodes a compiled subtree buffer directly into host record buffer `dst`, returning `None`
    /// if `node_id` requires interpreter execution.
    ///
    /// # Arguments
    /// - `node_id`: Term identifier of the complex element subtree to decode.
    /// - `src`: Input binary wire slice (must contain at least `min_wire_bytes` bytes for the active layout/branch).
    /// - `dst`: Mutable host record buffer (must be at least `record_size` bytes).
    ///
    /// # Returns
    /// - `None` if `node_id` is not JIT-compiled (caller should execute the interpreter instead).
    /// - `Some(Ok(bytes_consumed))` with the wire byte count consumed on success.
    /// - `Some(Err(err))` if the native decoder encountered short input, small `dst`, or an unknown choice tag.
    pub fn decode_subtree_raw(
        &self,
        node_id: NodeId,
        src: &[u8],
        dst: &mut [u8],
    ) -> Option<JitResult<usize>> {
        // Return `None` immediately when `node_id` is out of bounds or interpreter-only.
        let compiled = self.subtrees.get(node_id.0 as usize)?.as_ref()?;
        Some(compiled.decoder.decode(src, dst))
    }

    /// Encodes host record buffer `src` into wire buffer `dst` for compiled subtree `node_id`,
    /// returning `None` if `node_id` requires interpreter execution.
    ///
    /// # Arguments
    /// - `node_id`: Term identifier of the complex element subtree to encode.
    /// - `src`: Populated host record buffer (must be at least `record_size` bytes).
    /// - `dst`: Mutable output wire byte slice (must be at least `min_wire_bytes` bytes for the active layout/branch).
    ///
    /// # Returns
    /// - `None` if `node_id` is not JIT-compiled.
    /// - `Some(Ok(bytes_written))` with the number of encoded wire bytes written into `dst`.
    /// - `Some(Err(err))` if buffer bounds or choice discriminant validation fails.
    pub fn encode_subtree_raw(
        &self,
        node_id: NodeId,
        src: &[u8],
        dst: &mut [u8],
    ) -> Option<JitResult<usize>> {
        // Return `None` immediately when `node_id` is out of bounds or interpreter-only.
        let compiled = self.subtrees.get(node_id.0 as usize)?.as_ref()?;
        Some(compiled.encoder.encode(src, dst))
    }

    /// Parses `input` via native Cranelift JIT when the root document qualifies for direct infoset
    /// materialization, otherwise delegating seamlessly to [`ParserEngine`].
    ///
    /// The JIT fast path triggers only when the root element compiled cleanly,
    /// `direct_doc_eligible` is `true`, and `input.len()` equals `min_wire_bytes`
    /// exactly (ensuring fixed-length whole-document parity without trailing-data
    /// divergence).
    ///
    /// # Arguments
    /// - `input`: Raw binary input byte slice starting at bit 0 of the document.
    ///
    /// # Returns
    /// The parsed [`InfosetDocument`] produced either by the JIT fast path or [`ParserEngine`].
    ///
    /// # Errors
    /// Returns [`DFDLError`] if JIT decoding, infoset child insertion, or interpreter parsing fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Bit/Byte Order)
    pub fn parse_document(&self, input: &[u8]) -> DFDLResult<InfosetDocument> {
        let root_id = self.schema.root_element_id();
        // Fast path: root is JIT-compiled, flat-doc eligible, and wire input matches fixed record width.
        if let Some(Some(compiled)) = self.subtrees.get(root_id.0 as usize) {
            if compiled.direct_doc_eligible && input.len() == compiled.decoder.min_wire_bytes() {
                if let Some(doc) = try_jit_parse_flat_doc(self.schema, root_id, &compiled.decoder, input)? {
                    return Ok(doc);
                }
            }
        }
        // Fallback path: wrap `input` in an MSB-first, big-endian `BitReader` and invoke the interpreter.
        let source = SliceByteSource::new(input);
        let mut reader = BitReader::new(source, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        ParserEngine::new(self.schema, &mut reader).parse_document()
    }

    /// Unparses `doc` via native Cranelift JIT when the root document qualifies for direct packing,
    /// otherwise delegating seamlessly to [`UnparserEngine`].
    ///
    /// If `try_jit_unparse_flat_doc` returns `None` (for example, due to an unexpected
    /// child name, missing value, or type mismatch), execution transparently falls
    /// back to [`UnparserEngine`] so schema diagnostics and complex recovery remain uniform.
    ///
    /// # Arguments
    /// - `doc`: In-memory [`InfosetDocument`] to serialize into binary wire bytes.
    ///
    /// # Returns
    /// A `Vec<u8>` containing the serialized DFDL binary representation.
    ///
    /// # Errors
    /// Returns [`DFDLError`] if [`UnparserEngine`] fails while unparsing `doc`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Bit/Byte Order)
    pub fn unparse_document(&self, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        let root_id = self.schema.root_element_id();
        // Fast path: root is JIT-compiled and `doc` matches the flat direct-packing contract.
        if let Some(Some(compiled)) = self.subtrees.get(root_id.0 as usize) {
            if compiled.direct_doc_eligible {
                if let Some(bytes) =
                    try_jit_unparse_flat_doc(self.schema, root_id, &compiled.encoder, doc)
                {
                    return Ok(bytes);
                }
            }
        }
        // Fallback path: serialize through an MSB-first, big-endian `BitWriter` backed by `VecByteSink`.
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(self.schema, &mut writer).unparse_document(doc)?;
        Ok(writer.into_sink().into_vec())
    }
}

/// Returns `true` only when `root_id` has a flat direct-child sequence of JIT numeric/boolean/`hexBinary`
/// elements and arrays whose infoset representation matches [`ParserEngine`] 1:1.
///
/// Specifically enforces:
/// - No compiled choice branches (`layout.choice_branches.is_empty()`).
/// - `root_id` resolves to a complex element whose direct child is a [`SemanticTermKind::Sequence`].
/// - Every sequence member is a simple element typed as boolean, fixed-width signed/unsigned
///   integer (`Byte`..`UnsignedLong`), `Float`, `Double`, or `HexBinary`.
/// - Neither `layout.fields` nor `layout.arrays` contains dot-prefixed (`'.'`) flattened nested names.
///
/// # Arguments
/// - `schema`: Compiled [`SemanticSchema`] containing `root_id` and its sequence members.
/// - `root_id`: [`NodeId`] of the complex element being evaluated for direct infoset fast paths.
/// - `layout`: Lowered [`JitRecordLayout`] produced for `root_id`.
///
/// # Returns
/// `true` if direct infoset materialization and serialization are guaranteed to match
/// [`ParserEngine`] and [`UnparserEngine`] 1:1; `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
fn is_direct_doc_eligible(schema: &SemanticSchema, root_id: NodeId, layout: &JitRecordLayout) -> bool {
    // Choice-based records carry a 4-byte discriminant header and branch variants, so they skip direct doc mode.
    if !layout.choice_branches.is_empty() {
        return false;
    }
    let Some(root_term) = schema.semantic_term(root_id) else {
        return false;
    };
    let Some(seq_id) = root_term.complex_child_id() else {
        return false;
    };
    let Some(seq_term) = schema.semantic_term(seq_id) else {
        return false;
    };
    // Direct document materialization only supports a top-level sequence group.
    let SemanticTermKind::Sequence(ref seq) = seq_term.kind else {
        return false;
    };
    let mut seq_terms_ok = true;
    for mp in &seq.members {
        let Some(mterm) = schema.semantic_term(mp.member_id) else {
            seq_terms_ok = false;
            break;
        };
        // Nested complex members or inner groups disqualify direct flat infoset construction.
        let Some(st) = mterm.simple_type() else {
            seq_terms_ok = false;
            break;
        };
        // Only fixed-layout numeric, boolean, and `xs:hexBinary` simple types have 1:1 JIT readers/writers.
        if !matches!(
            st,
            DfdlSimpleType::Boolean
                | DfdlSimpleType::Byte
                | DfdlSimpleType::UnsignedByte
                | DfdlSimpleType::Short
                | DfdlSimpleType::UnsignedShort
                | DfdlSimpleType::Int
                | DfdlSimpleType::UnsignedInt
                | DfdlSimpleType::Long
                | DfdlSimpleType::UnsignedLong
                | DfdlSimpleType::Float
                | DfdlSimpleType::Double
                | DfdlSimpleType::HexBinary
        ) {
            seq_terms_ok = false;
            break;
        }
    }
    // Reject any layout containing dot-flattened nested paths (`parent.child`).
    seq_terms_ok
        && layout.fields.iter().all(|f| !f.name.contains('.'))
        && layout.arrays.iter().all(|a| !a.name.contains('.'))
}

/// Looks up the full [`QName`] (preserving XML namespace URI and prefix) for a direct
/// sequence child of `root_id` matching `local_name`.
///
/// # Arguments
/// - `schema`: Compiled [`SemanticSchema`] owning `root_id`.
/// - `root_id`: [`NodeId`] of the complex root element.
/// - `local_name`: Unqualified local element name to match against the root sequence's direct members.
///
/// # Returns
/// `Some(&QName)` for the first matching direct child element, or `None` if `root_id`
/// does not resolve to a sequence containing an element with `local_name`.
///
/// # Normative References
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Infoset Information Items and Element QNames)
fn direct_child_qname<'a>(schema: &'a SemanticSchema, root_id: NodeId, local_name: &str) -> Option<&'a QName> {
    let root_term = schema.semantic_term(root_id)?;
    let seq_id = root_term.complex_child_id()?;
    let SemanticTermKind::Sequence(ref seq) = schema.semantic_term(seq_id)?.kind else {
        return None;
    };
    // Scan direct sequence members in declaration order for the matching element local name.
    seq.members.iter().find_map(|mp| {
        let mterm = schema.semantic_term(mp.member_id)?;
        if mterm.is_element() && mterm.name.local_name == local_name {
            return Some(&mterm.name);
        }
        None
    })
}

/// Attempts to parse `input` into a flat [`InfosetDocument`] using precompiled `decoder`.
///
/// Allocates a temporary host record buffer of `decoder.record_size()` bytes, runs native
/// Cranelift decoding over `input`, and walks the root sequence's direct members in schema
/// order to materialize simple [`InfosetElement`] nodes (expanding fixed-count arrays over
/// 0-based indices `0..arr.count`).
///
/// # Arguments
/// - `schema`: Compiled [`SemanticSchema`] describing the root sequence and child types.
/// - `root_id`: [`NodeId`] of the document root complex element.
/// - `decoder`: Precompiled [`JitDecoder`] for `root_id`.
/// - `input`: Wire payload slice whose length was already verified to match `decoder.min_wire_bytes()`.
///
/// # Returns
/// - `Ok(Some(doc))` when native decoding and infoset construction succeed completely.
/// - `Ok(None)` if schema/layout introspection detects an unexpected shape, allowing interpreter fallback.
///
/// # Errors
/// Returns [`DFDLError`] (`DFDLErrorKind::Parse`) if native `decoder.decode` fails or if
/// `InfosetElement::try_add_child` exceeds infoset capacity/validation limits.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCount`)
fn try_jit_parse_flat_doc(
    schema: &SemanticSchema,
    root_id: NodeId,
    decoder: &JitDecoder,
    input: &[u8],
) -> DFDLResult<Option<InfosetDocument>> {
    // Verify the root term still resolves to a direct sequence group before decoding.
    let root_term = match schema.semantic_term(root_id) {
        Some(t) => t,
        None => return Ok(None),
    };
    let Some(seq_id) = root_term.complex_child_id() else {
        return Ok(None);
    };
    let Some(SemanticTermKind::Sequence(ref seq)) = schema.semantic_term(seq_id).map(|t| &t.kind) else {
        return Ok(None);
    };

    // Allocate the zero-initialized host record scratch buffer and execute native decoding.
    let mut dst = vec![0u8; decoder.record_size()];
    decoder
        .decode(input, &mut dst)
        .map_err(|_| DFDLError::new_static(DFDLErrorKind::Parse, "JIT decode failed"))?;

    // Construct the root complex element and populate direct children in schema sequence order.
    let mut root_el = InfosetElement::complex(root_term.name.clone());
    for mp in &seq.members {
        let Some(mterm) = schema.semantic_term(mp.member_id) else {
            return Ok(None);
        };
        let Some(st) = mterm.simple_type() else {
            return Ok(None);
        };
        // Preserve namespace-qualified `QName` metadata from the direct sequence member.
        let qn = direct_child_qname(schema, root_id, &mterm.name.local_name)
            .cloned()
            .unwrap_or_else(|| mterm.name.clone());
        // Check whether this member was lowered as a fixed-count array (`0..arr.count`) or scalar field.
        if let Some(arr) = decoder
            .arrays()
            .iter()
            .find(|a| a.name == mterm.name.local_name)
        {
            for idx in 0..arr.count {
                let Some(val) = read_array_dfdl_value(decoder, &dst, arr.name.as_str(), idx, st) else {
                    return Ok(None);
                };
                root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
                    qn.clone(),
                    ElementState::Value(val),
                )))?;
            }
        } else if let Some(val) = read_field_dfdl_value(decoder, &dst, mterm.name.local_name.as_str(), st) {
            root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
                qn,
                ElementState::Value(val),
            )))?;
        } else {
            // Missing or unsupported field in decoded buffer: abort direct fast path.
            return Ok(None);
        }
    }

    Ok(Some(InfosetDocument::with_root(root_el)))
}

/// Reads a single scalar or `xs:hexBinary` field from decoded host record buffer `dst`
/// and converts it into a [`DfdlValue`] matching `st`.
///
/// # Arguments
/// - `decoder`: Compiled [`JitDecoder`] holding field offsets and slot widths.
/// - `dst`: Host record byte buffer populated by [`JitDecoder::decode`].
/// - `name`: Local element name of the target field in `decoder`.
/// - `st`: Expected [`DfdlSimpleType`] governing host slot width and [`DfdlValue`] variant.
///
/// # Returns
/// `Some(DfdlValue)` if `name` exists in `dst` with matching host slot width and `st` is
/// one of the supported JIT scalar/binary types (`Boolean`, signed/unsigned 8-64 bit integers,
/// `Float`, `Double`, `HexBinary`); otherwise `None`.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Simple Types)
fn read_field_dfdl_value(
    decoder: &JitDecoder,
    dst: &[u8],
    name: &str,
    st: DfdlSimpleType,
) -> Option<DfdlValue> {
    match st {
        // Booleans are stored as 1-byte unsigned integers in the host layout (`0` = false, non-zero = true).
        DfdlSimpleType::Boolean => decoder.get_value::<u8>(dst, name).map(|v| DfdlValue::Boolean(v != 0)),
        DfdlSimpleType::Byte => decoder.get_value::<i8>(dst, name).map(DfdlValue::Byte),
        DfdlSimpleType::UnsignedByte => decoder.get_value::<u8>(dst, name).map(DfdlValue::UnsignedByte),
        DfdlSimpleType::Short => decoder.get_value::<i16>(dst, name).map(DfdlValue::Short),
        DfdlSimpleType::UnsignedShort => decoder.get_value::<u16>(dst, name).map(DfdlValue::UnsignedShort),
        DfdlSimpleType::Int => decoder.get_value::<i32>(dst, name).map(DfdlValue::Int),
        DfdlSimpleType::UnsignedInt => decoder.get_value::<u32>(dst, name).map(DfdlValue::UnsignedInt),
        DfdlSimpleType::Long => decoder.get_value::<i64>(dst, name).map(DfdlValue::Long),
        DfdlSimpleType::UnsignedLong => decoder.get_value::<u64>(dst, name).map(DfdlValue::UnsignedLong),
        DfdlSimpleType::Float => decoder.get_value::<f32>(dst, name).map(DfdlValue::Float),
        DfdlSimpleType::Double => decoder.get_value::<f64>(dst, name).map(DfdlValue::Double),
        // `xs:hexBinary` fields are copied from their fixed-size slice in `dst`.
        DfdlSimpleType::HexBinary => decoder
            .get_bytes(dst, name)
            .map(|b| DfdlValue::HexBinary(b.to_vec())),
        _ => None,
    }
}

/// Reads element `idx` (0-based) from a fixed-count scalar array in decoded host record
/// buffer `dst` and converts it into a [`DfdlValue`] matching `st`.
///
/// Note that `HexBinary` is intentionally excluded here because `JitDecoder::get_array_value`
/// operates strictly on fixed-stride [`crate::compiler::JitScalar`] primitives.
///
/// # Arguments
/// - `decoder`: Compiled [`JitDecoder`] holding array descriptors and element strides.
/// - `dst`: Host record byte buffer populated by [`JitDecoder::decode`].
/// - `name`: Local element name of the fixed-count array.
/// - `idx`: Zero-based element index within `0..arr.count`.
/// - `st`: Expected [`DfdlSimpleType`] of each array occurrence.
///
/// # Returns
/// `Some(DfdlValue)` when `name` resolves, `idx` is in bounds, element stride matches `st`,
/// and `st` is a supported scalar primitive; otherwise `None`.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Simple Types)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCount`)
fn read_array_dfdl_value(
    decoder: &JitDecoder,
    dst: &[u8],
    name: &str,
    idx: usize,
    st: DfdlSimpleType,
) -> Option<DfdlValue> {
    match st {
        // Booleans are unpacked from `u8` array slots (`0` = false, non-zero = true).
        DfdlSimpleType::Boolean => decoder
            .get_array_value::<u8>(dst, name, idx)
            .map(|v| DfdlValue::Boolean(v != 0)),
        DfdlSimpleType::Byte => decoder.get_array_value::<i8>(dst, name, idx).map(DfdlValue::Byte),
        DfdlSimpleType::UnsignedByte => decoder
            .get_array_value::<u8>(dst, name, idx)
            .map(DfdlValue::UnsignedByte),
        DfdlSimpleType::Short => decoder.get_array_value::<i16>(dst, name, idx).map(DfdlValue::Short),
        DfdlSimpleType::UnsignedShort => decoder
            .get_array_value::<u16>(dst, name, idx)
            .map(DfdlValue::UnsignedShort),
        DfdlSimpleType::Int => decoder.get_array_value::<i32>(dst, name, idx).map(DfdlValue::Int),
        DfdlSimpleType::UnsignedInt => decoder
            .get_array_value::<u32>(dst, name, idx)
            .map(DfdlValue::UnsignedInt),
        DfdlSimpleType::Long => decoder.get_array_value::<i64>(dst, name, idx).map(DfdlValue::Long),
        DfdlSimpleType::UnsignedLong => decoder
            .get_array_value::<u64>(dst, name, idx)
            .map(DfdlValue::UnsignedLong),
        DfdlSimpleType::Float => decoder.get_array_value::<f32>(dst, name, idx).map(DfdlValue::Float),
        DfdlSimpleType::Double => decoder.get_array_value::<f64>(dst, name, idx).map(DfdlValue::Double),
        _ => None,
    }
}

/// Attempts to unparse `doc` directly into wire bytes using precompiled `encoder`.
///
/// Validates that `doc.root` matches `root_id`'s local name, walks the root sequence's
/// schema members in lockstep with `doc_root.children` (expanding fixed-count arrays over
/// 0-based indices `0..arr.count`), packs all scalar/`HexBinary` values into a host record
/// buffer of `encoder.record_size()` bytes, verifies no trailing children remain, and invokes
/// native `encoder.encode` into a `wire` buffer of `encoder.min_wire_bytes()` bytes.
///
/// # Arguments
/// - `schema`: Compiled [`SemanticSchema`] describing the root sequence and child types.
/// - `root_id`: [`NodeId`] of the document root complex element.
/// - `encoder`: Precompiled [`JitEncoder`] for `root_id`.
/// - `doc`: Source [`InfosetDocument`] to serialize.
///
/// # Returns
/// `Some(Vec<u8>)` on exact shape match and successful native encoding; `None` if any
/// structural, naming, value-state, or encoding check fails (triggering [`UnparserEngine`]
/// fallback in [`HybridRuntime::unparse_document`]).
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCount`)
fn try_jit_unparse_flat_doc(
    schema: &SemanticSchema,
    root_id: NodeId,
    encoder: &JitEncoder,
    doc: &InfosetDocument,
) -> Option<Vec<u8>> {
    // Resolve root term, its child sequence group, and verify matching root element name.
    let root_term = schema.semantic_term(root_id)?;
    let seq_id = root_term.complex_child_id()?;
    let doc_root = doc.root.as_ref()?;
    if doc_root.name.local_name != root_term.name.local_name {
        return None;
    }
    let SemanticTermKind::Sequence(ref seq) = schema.semantic_term(seq_id)?.kind else {
        return None;
    };

    // Zero-initialize host staging buffer and walk `doc_root.children` sequentially via `cursor`.
    let mut src = vec![0u8; encoder.record_size()];
    let mut cursor = 0usize;
    let children = &doc_root.children;

    for mp in &seq.members {
        let mterm = schema.semantic_term(mp.member_id)?;
        let st = mterm.simple_type()?;
        if let Some(arr) = encoder
            .arrays()
            .iter()
            .find(|a| a.name == mterm.name.local_name)
        {
            // Consume exactly `arr.count` consecutive child elements matching the array's local name.
            for idx in 0..arr.count {
                let InfosetNode::Element(el) = children.get(cursor)?;
                if el.name.local_name != mterm.name.local_name {
                    return None;
                }
                // Missing, nilled, or complex element states defer to the interpreter unparser.
                let ElementState::Value(ref val) = el.state else {
                    return None;
                };
                if !write_array_dfdl_value(encoder, &mut src, arr.name.as_str(), idx, st, val) {
                    return None;
                }
                cursor = cursor.saturating_add(1);
            }
        } else {
            // Consume a single scalar or `xs:hexBinary` child element matching the field's local name.
            let InfosetNode::Element(el) = children.get(cursor)?;
            if el.name.local_name != mterm.name.local_name {
                return None;
            }
            let ElementState::Value(ref val) = el.state else {
                return None;
            };
            if !write_field_dfdl_value(encoder, &mut src, mterm.name.local_name.as_str(), st, val) {
                return None;
            }
            cursor = cursor.saturating_add(1);
        }
    }

    // Reject infosets with unexpected extra trailing children so `UnparserEngine` can diagnose them.
    if cursor != children.len() {
        return None;
    }

    // Allocate the exact fixed wire buffer and emit binary bytes via Cranelift native code.
    let mut wire = vec![0u8; encoder.min_wire_bytes()];
    encoder.encode(&src, &mut wire).ok()?;
    Some(wire)
}

/// Writes a single scalar or `xs:hexBinary` [`DfdlValue`] into host record buffer `src`
/// at the slot assigned to `name`.
///
/// # Arguments
/// - `encoder`: Compiled [`JitEncoder`] holding host field offsets and slot widths.
/// - `src`: Mutable host record staging buffer (at least `encoder.record_size()` bytes).
/// - `name`: Local element name of the target field in `encoder`.
/// - `st`: Expected [`DfdlSimpleType`] from the schema.
/// - `val`: Runtime [`DfdlValue`] from the infoset element; must match `st`.
///
/// # Returns
/// `true` if `(st, val)` is a supported matching pair and [`JitEncoder::set_value`] /
/// [`JitEncoder::set_bytes`] succeeded (including exact byte-length match for `HexBinary`);
/// `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Simple Types)
fn write_field_dfdl_value(
    encoder: &JitEncoder,
    src: &mut [u8],
    name: &str,
    st: DfdlSimpleType,
    val: &DfdlValue,
) -> bool {
    match (st, val) {
        // Normalize `bool` to `0u8` or `1u8` in the 1-byte host boolean slot.
        (DfdlSimpleType::Boolean, DfdlValue::Boolean(b)) => {
            encoder.set_value::<u8>(src, name, u8::from(*b))
        }
        (DfdlSimpleType::Byte, DfdlValue::Byte(v)) => encoder.set_value::<i8>(src, name, *v),
        (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(v)) => {
            encoder.set_value::<u8>(src, name, *v)
        }
        (DfdlSimpleType::Short, DfdlValue::Short(v)) => encoder.set_value::<i16>(src, name, *v),
        (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(v)) => {
            encoder.set_value::<u16>(src, name, *v)
        }
        (DfdlSimpleType::Int, DfdlValue::Int(v)) => encoder.set_value::<i32>(src, name, *v),
        (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(v)) => {
            encoder.set_value::<u32>(src, name, *v)
        }
        (DfdlSimpleType::Long, DfdlValue::Long(v)) => encoder.set_value::<i64>(src, name, *v),
        (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(v)) => {
            encoder.set_value::<u64>(src, name, *v)
        }
        (DfdlSimpleType::Float, DfdlValue::Float(v)) => encoder.set_value::<f32>(src, name, *v),
        (DfdlSimpleType::Double, DfdlValue::Double(v)) => encoder.set_value::<f64>(src, name, *v),
        // `set_bytes` requires `b.len() == field.dst_size`, rejecting oversized/undersized slices.
        (DfdlSimpleType::HexBinary, DfdlValue::HexBinary(b)) => encoder.set_bytes(src, name, b),
        _ => false,
    }
}

/// Writes element `idx` (0-based) of a fixed-count scalar array into host record buffer `src`.
///
/// # Arguments
/// - `encoder`: Compiled [`JitEncoder`] holding array base offsets and element strides.
/// - `src`: Mutable host record staging buffer (at least `encoder.record_size()` bytes).
/// - `name`: Local element name of the fixed-count array.
/// - `idx`: Zero-based element index within `0..arr.count`.
/// - `st`: Expected [`DfdlSimpleType`] of each array occurrence.
/// - `val`: Runtime [`DfdlValue`] from the infoset element; must match `st`.
///
/// # Returns
/// `true` if `(st, val)` is a supported scalar pair, `idx` is in bounds, and
/// [`JitEncoder::set_array_value`] succeeded; `false` otherwise (including `HexBinary` arrays
/// or type mismatches).
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Simple Types)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCount`)
fn write_array_dfdl_value(
    encoder: &JitEncoder,
    src: &mut [u8],
    name: &str,
    idx: usize,
    st: DfdlSimpleType,
    val: &DfdlValue,
) -> bool {
    match (st, val) {
        // Normalize `bool` to `0u8` or `1u8` in the 1-byte host array element slot.
        (DfdlSimpleType::Boolean, DfdlValue::Boolean(b)) => {
            encoder.set_array_value::<u8>(src, name, idx, u8::from(*b))
        }
        (DfdlSimpleType::Byte, DfdlValue::Byte(v)) => encoder.set_array_value::<i8>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(v)) => {
            encoder.set_array_value::<u8>(src, name, idx, *v)
        }
        (DfdlSimpleType::Short, DfdlValue::Short(v)) => encoder.set_array_value::<i16>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(v)) => {
            encoder.set_array_value::<u16>(src, name, idx, *v)
        }
        (DfdlSimpleType::Int, DfdlValue::Int(v)) => encoder.set_array_value::<i32>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(v)) => {
            encoder.set_array_value::<u32>(src, name, idx, *v)
        }
        (DfdlSimpleType::Long, DfdlValue::Long(v)) => encoder.set_array_value::<i64>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(v)) => {
            encoder.set_array_value::<u64>(src, name, idx, *v)
        }
        (DfdlSimpleType::Float, DfdlValue::Float(v)) => encoder.set_array_value::<f32>(src, name, idx, *v),
        (DfdlSimpleType::Double, DfdlValue::Double(v)) => encoder.set_array_value::<f64>(src, name, idx, *v),
        _ => false,
    }
}
