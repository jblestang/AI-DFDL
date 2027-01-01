//! DFDL Runtime Unparser Engine.
//!
//! Serializes an in-memory DFDL Infoset (`InfosetDocument`) or flat `InfosetArena`
//! into an outgoing bitstream (`BitWriter`) according to a compiled semantic schema
//! (`SemanticSchema`).
//!
//! # Architecture Role
//!
//! `mod.rs` defines the core `UnparserEngine` state machine and coordinates the
//! specialized unparser submodules:
//! - `arena`: zero-allocation fast-path unparsing directly from a flat `InfosetArena`.
//! - `element`: simple-value representation serialization, formatting, and value validation.
//! - `framing`: delimiter resolution, entity decoding, padding/trimming, and `fillByte` emission.
//! - `groups`: sequence and separator unparsing, including suspended separators and fused plans.
//! - `measure`: `dfdl:contentLength` and `dfdl:valueLength` measurement via scratch unparsers.
//! - `prefix`: `dfdl:lengthKind="prefixed"` length-prefix sub-writer buffering and emission.
//! - `suspensions`: backward/forward expression suspension queues, checkpoints, and `UndoMap`.
//!
//! # Execution Pipeline
//!
//! ```text
//! unparse_document
//!   └─▶ unparse_element_with_index (saves/restores namespaces, term_id, dynamic_overrides)
//!         ├─▶ unparse_ivc_element               (dfdl:inputValueCalc: zero bits emitted)
//!         ├─▶ prepare_element_framing_and_delims (dynamic byteOrder/encoding, terminators, escape check)
//!         ├─▶ apply_left_framing + initiator     (leadingSkip, alignment, bitOrder, delimiter policy)
//!         ├─▶ unparse_{ovc,nilled,valued,empty_or_default}_element_content
//!         │     └─▶ unparse_complex_element_content -> unparse_term -> Sequence / Choice / GroupRef
//!         └─▶ apply_right_framing + setVariable  (terminator, trailingSkip, bitOrder restore)
//! ```
//!
//! # Error Taxonomy
//!
//! - `DFDLErrorKind::SchemaDefinition`: invalid dynamic/static schema configuration
//!   (e.g., `parseOnly` elements, `bigEndian` + `leastSignificantBitFirst`, UPA ambiguity,
//!   unregistered layers, sub-byte dynamic encoding, static escape/delimiter conflicts).
//! - `DFDLErrorKind::Unparse`: runtime infoset/data violations (root mismatch, missing
//!   required elements, occurrence overflow, `choiceLength` or complex `explicit` overflow,
//!   dynamic escape conflicts, unresolved OVC/expression errors).
//! - `DFDLErrorKind::Validation`: non-fatal facet, `fixed`, `minOccurs`/`maxOccurs`, and
//!   `stringAsXml` diagnostics collected when `validation_mode` is `Limited` or `Full`.
//!
//! # Key Invariants
//!
//! - Panic-free `#![no_std]` + `alloc` execution throughout the unparser pipeline.
//! - Byte-aligned `dfdl:bitOrder` transitions: `ensure_bit_order` enforces DFDL §11.3 / §11.4
//!   by requiring a byte boundary whenever the active bit order changes.
//! - Speculative suspension safety: `checkpoint_for_suspension` and `rollback_for_suspension`
//!   revert bitstream output, variable mutations, `ovc_values`, and diagnostics while
//!   preserving `unparsed_start_bits` anchors for downstream length expressions.
//! - Dynamic property isolation: `dynamic_overrides`, `current_term_id`, and
//!   `current_namespaces` are saved and restored around every term/element boundary.
//! - Stop-value side-effect suppression: `suppress_stop_value_side_effects` prevents
//!   `dfdl:setVariable`, `dfdl:newVariableInstance`, and validation side effects when
//!   emitting synthetic `occursCountKind="stopValue"` trailers.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Defaults and empty/nil unparsing)
//! - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparser overview & Infoset augmentation)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Encoding, byte order, and bit order)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, alignment, delimiters, and length)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences, separators, and layers)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated values: `inputValueCalc` / `outputValueCalc`)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:contentLength` / `dfdl:valueLength`)

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

// Direct zero-allocation unparsing from flat `InfosetArena`.
mod arena;
// Leaf stateless binary bit-width bounds validators shared by `element` and `measure`.
pub(crate) mod binary_bounds;
// Simple-type value serialization, numeric/text/calendar codecs, and unparse validation.
// Engine property-evaluation and term-dispatch implementations extracted from `lib.rs`.
pub mod element;
mod engine;
// Framing, alignment, delimiter evaluation, padding, and fill-byte helpers.
pub(crate) mod framing;
// Sequence body, separator emission, and fused binary sequence execution.
pub(crate) mod groups;
// Bit-length measurement helpers for `dfdl:contentLength` and `dfdl:valueLength`.
pub(crate) mod measure;
pub use measure::{MeasurementRequest, UnparserContentMeasurer, UNPARSER_CONTENT_MEASURER};
// Symmetric TX streaming adapter over `BytePusher`.
pub mod stream;
pub use stream::{MessageSink, SendOutcome};
// Suspension records, variable/OVC rollback checkpoints, and `UndoMap`.
pub(crate) mod suspensions;
// Unit tests covering unparser semantics, framing, OVC, choices, and layers.
#[cfg(test)]
pub(crate) mod tests;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::tree::InfosetDocument;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::infoset::{InfosetArena, InfosetNodeRef, ARENA_NONE};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm};
use dfdl_sir::types::Representation;

pub use arena::unparse_arena;

/// Unparses an owned [`InfosetDocument`] into a [`BitWriter<BS>`].
///
/// Convenience wrapper over [`UnparserEngine::new`] and [`UnparserEngine::unparse_document`].
/// For zero-allocation, low-latency steady-state unparsing on eligible schemas, use
/// [`unparse_arena`].
///
/// # Arguments
/// - `schema`: Compiled schema (`&SemanticSchema` or wrapper implementing `AsRef<SemanticSchema>`).
/// - `writer`: Mutable [`BitWriter<BS>`] positioned at the start of the output stream.
/// - `doc`: Source [`InfosetDocument`] to serialize.
///
/// # Errors
/// Propagates any unparse, schema definition, validation, or sink I/O [`DFDLError`].
///
/// # Normative References
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing an Infoset)
#[inline]
pub fn unparse_document<'a, BS: ByteSink + 'a, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &'a S,
    writer: &'a mut BitWriter<BS>,
    doc: &'a InfosetDocument,
) -> DFDLResult<()> {
    let mut unparser = UnparserEngine::new(schema.as_ref(), writer);
    unparser.unparse_document(doc)
}
pub use element::measure_element_content_bits;
pub use framing::decode_unparse_delimiter;
pub(crate) use framing::{fill_byte_value_sir, write_fill_padding};

/// Returns `true` when an unparsed simple element has effective `Text` representation.
///
/// An element is treated as text-represented when its XSD simple type is `xs:string`,
/// the runtime value variant is `DfdlValue::String`, or `term.framing.representation`
/// is `Representation::Text` for a non-`xs:hexBinary` value/type (since `xs:hexBinary`
/// always unparses as raw octets even if an enclosing format sets `representation="text"`).
///
/// # Arguments
///
/// * `val` - Runtime `DfdlValue` being unparsed.
/// * `simple_type` - Optional resolved `DfdlSimpleType` of `term`.
/// * `term` - Compiled `SemanticTerm` providing framing metadata.
///
/// # Returns
///
/// `true` if text representation rules (encoding, text padding, escape schemes) apply.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties common to all representations)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple types and `dfdl:representation`)
#[inline]
pub(crate) fn is_effective_text_simple(
    val: &DfdlValue,
    simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
    term: &SemanticTerm,
) -> bool {
    // Strings are always text; otherwise honor `Representation::Text` except for `xs:hexBinary`.
    simple_type == Some(dfdl_core::infoset::DfdlSimpleType::String)
        || matches!(val, DfdlValue::String(_))
        || (term.framing.representation == Representation::Text
            && !matches!(val, DfdlValue::HexBinary(_))
            && simple_type != Some(dfdl_core::infoset::DfdlSimpleType::HexBinary))
}

/// Returns `true` if `err` is a byte-boundary `bitOrder` RSDE or manual MTA alignment error
/// that may resolve when probing a nested variable-width prefix at the next byte boundary.
///
/// When unparsing a prefixed element whose prefix length is itself variable-width or
/// requires byte alignment, the prefix module may probe at a non-byte-aligned bit
/// offset; encountering `DFDLErrorCode::NotByteAligned` triggers a retry after aligning.
///
/// # Arguments
///
/// * `err` - Error returned while attempting to unparse a nested prefix.
///
/// # Returns
///
/// `true` when `err.kind` is `SchemaDefinition` or `Unparse` and `err.code` is
/// `Some(DFDLErrorCode::NotByteAligned)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder` byte-boundary constraint)
/// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
#[inline]
pub(crate) fn is_nested_prefix_alignment_probe_err(err: &DFDLError) -> bool {
    matches!(
        (err.kind, err.code),
        (
            DFDLErrorKind::SchemaDefinition | DFDLErrorKind::Unparse,
            Some(dfdl_core::error::DFDLErrorCode::NotByteAligned)
        )
    )
}

/// Sparse per-element runtime property overrides evaluated from DFDL expressions.
///
/// Storing only the three dynamically overridable framing properties avoids cloning
/// the full per-element framing structure on every dynamic unparsed element or term.
/// Fields set to `None` defer to the static compiled value on `SemanticTerm`.
///
/// # Lifecycle
///
/// Saved and cleared via `core::mem::take` upon entering `unparse_term` or
/// `unparse_element_with_index`, populated by `evaluate_unparse_dynamic_bo_enc`,
/// and restored when the term scope exits.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding` expressions)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:byteOrder` expressions)
#[derive(Debug, Clone, Default)]
pub(crate) struct DynamicUnparseOverrides {
    /// Runtime-evaluated `dfdl:encoding` (or resolved unsignaled UTF-16/UTF-32 endianness).
    ///
    /// Takes precedence over `term.framing.encoding_id` in `eff_encoding_ref` and `eff_encoding_char_bits`.
    pub(crate) encoding: Option<dfdl_core::encoding::EncodingKind>,
    /// Runtime-evaluated `dfdl:byteOrder` override for the active term.
    ///
    /// Takes precedence over `term.framing.byte_order` in `eff_byte_order`.
    pub(crate) byte_order: Option<dfdl_core::io::traits::ByteOrder>,
    /// Runtime-evaluated `dfdl:fillByte` byte value re-encoded under the dynamic `encoding`.
    ///
    /// Populated only when a character-literal `fillByte` is re-encoded for a dynamic encoding;
    /// raw `%#rXX;` byte entities remain invariant across encodings.
    pub(crate) fill_byte: Option<u8>,
}

/// Measurement-time constraint suppression mode for `dfdl:valueLength` and `dfdl:contentLength`.
///
/// Replaces full `ResolvedProperties` clones inside `measure.rs` by letting the
/// unparser engine mask padding, explicit lengths, and length facets on the fly
/// while executing a scratch measurement pass.
///
/// # Variants
///
/// - `None`: standard unparse or `dfdl:contentLength` (no framing properties stripped).
/// - `Text { keep_len }`: `dfdl:valueLength` on text-represented simple elements.
/// - `HexBinary`: `dfdl:valueLength` on `xs:hexBinary` elements.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and unused/padding exclusion)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MeasureStrip {
    /// Normal unparsing or `dfdl:contentLength` (`include_element_unused = true`) measurement:
    /// use all compiled schema framing and facet properties verbatim.
    #[default]
    None,
    /// Strip text padding (`textPadKind="none"`) and optionally switch `lengthKind` to `Delimited`
    /// so `dfdl:valueLength` measures only the unpadded value (or truncated value when `keep_len` is `true`).
    Text {
        /// When `true`, preserve the schema's `lengthKind` and `explicit_length` so string
        /// truncation (`cur_len > target_len`) still bounds the measured value length.
        keep_len: bool,
    },
    /// For `xs:hexBinary` under `dfdl:valueLength`: treat `Explicit` as `Implicit` and suppress
    /// `length` / `minLength` facets so trailing fill bytes are excluded from value length.
    HexBinary,
}

/// Lightweight path frame stored on `UnparserEngine::path_stack`.
///
/// Represents `(local_name, optional_namespace_uri, optional_1_based_occurs_index)`
/// borrowed or cheaply cow-cloned as the engine descends into elements.
pub(crate) type UnparsePathFrame<'a> =
    (&'a str, Option<alloc::borrow::Cow<'a, str>>, Option<usize>);

/// Inline capacity for [`UnparsePathStack`] covering typical schema nesting depths
/// with zero heap allocation in `#![no_std]` + `alloc`.
const INLINE_PATH_STACK_CAP: usize = 16;

/// Small-vector stack storing active [`UnparsePathFrame`] entries inline up to depth 16,
/// spilling seamlessly to a `Vec` for deeper schemas.
#[derive(Clone)]
pub(crate) struct UnparsePathStack<'a> {
    inline: [Option<UnparsePathFrame<'a>>; INLINE_PATH_STACK_CAP],
    inline_len: usize,
    spill: Vec<UnparsePathFrame<'a>>,
}

impl<'a> UnparsePathStack<'a> {
    #[inline]
    pub(crate) const fn new() -> Self {
        Self {
            inline: [const { None }; INLINE_PATH_STACK_CAP],
            inline_len: 0,
            spill: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.inline_len.saturating_add(self.spill.len())
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.inline_len == 0 && self.spill.is_empty()
    }

    #[inline]
    pub(crate) fn push(&mut self, frame: UnparsePathFrame<'a>) {
        if let Some(slot) = self.inline.get_mut(self.inline_len) {
            *slot = Some(frame);
            self.inline_len = self.inline_len.saturating_add(1);
        } else {
            self.spill.push(frame);
        }
    }

    #[inline]
    pub(crate) fn pop(&mut self) -> Option<UnparsePathFrame<'a>> {
        if !self.spill.is_empty() {
            return self.spill.pop();
        }
        if self.inline_len == 0 {
            return None;
        }
        let idx = self.inline_len.saturating_sub(1);
        self.inline_len = idx;
        self.inline.get_mut(idx).and_then(Option::take)
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        for slot in self.inline.iter_mut().take(self.inline_len) {
            *slot = None;
        }
        self.inline_len = 0;
        self.spill.clear();
    }

    #[inline]
    pub(crate) fn last(&self) -> Option<&UnparsePathFrame<'a>> {
        if let Some(frame) = self.spill.last() {
            return Some(frame);
        }
        self.inline_len
            .checked_sub(1)
            .and_then(|idx| self.inline.get(idx))
            .and_then(Option::as_ref)
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl Iterator<Item = &UnparsePathFrame<'a>> {
        self.inline
            .iter()
            .take(self.inline_len)
            .filter_map(Option::as_ref)
            .chain(self.spill.iter())
    }
}

/// Entry on [`UnparserEngine::active_delimiters`] tracking either a resolved delimiter
/// alternative or an unresolved forward-referenced dynamic delimiter (`SF-12`).
#[derive(Debug, Clone)]
pub(crate) enum ActiveDelimiter {
    /// Delimiter text ready for escape-scheme generation and conflict checks.
    Resolved {
        /// Decoded DFDL delimiter string literal.
        text: String,
        /// Whether delimiter matching is case-insensitive.
        ignore_case: bool,
        /// Whether this delimiter came from a dynamic DFDL expression.
        is_dynamic: bool,
    },
    /// Dynamic delimiter expression suspended on a forward reference; escape-scheme
    /// children must suspend rather than silently omitting this delimiter.
    Deferred {
        /// Property name (`"separator"`, `"terminator"`, or `"initiator"`).
        prop_name: &'static str,
    },
}

/// Copyable unparse execution control flags grouped for exhaustive sub-engine propagation (`P2`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnparseControlState {
    /// When `true`, suppresses `setVariable`, `newVariableInstance`, and validation side effects (used for `stopValue` trailers).
    pub(crate) suppress_stop_value_side_effects: bool,
    /// `true` while measuring bit length via a scratch unparser.
    pub(crate) measuring_length: bool,
    /// Global remaining unparser suspension replay budget shared across nested sequences (`AUD-16`).
    pub(crate) suspension_replay_budget: usize,
    /// Current active sequence nesting depth for cross-sequence OVC bubbling.
    pub(crate) sequence_depth: usize,
    /// One-shot guard skipping the next leading prefix/infix separator during suspension replay.
    pub(crate) skip_next_leading_sep: bool,
    /// Active measurement-time property suppression mode for `dfdl:valueLength`.
    pub(crate) measure_strip: MeasureStrip,
    /// Current complex-element nesting depth tracked for `limits.max_nesting_depth`.
    pub(crate) current_nesting_depth: usize,
    /// Document-relative base bit offset added when recording `unparsed_start_bits` inside isolated sub-unparsers (`AUD-013`).
    pub(crate) start_bit_base_offset: usize,
}

impl Default for UnparseControlState {
    #[inline]
    fn default() -> Self {
        Self {
            suppress_stop_value_side_effects: false,
            measuring_length: false,
            suspension_replay_budget: dfdl_core::limits::ResourceLimits::default()
                .max_suspension_replays,
            sequence_depth: 0,
            skip_next_leading_sep: false,
            measure_strip: MeasureStrip::None,
            current_nesting_depth: 0,
            start_bit_base_offset: 0,
        }
    }
}

impl UnparseControlState {
    /// Copies all control fields while resetting the one-shot `skip_next_leading_sep` guard.
    #[inline]
    #[must_use]
    pub(crate) const fn fork_isolated(&self) -> Self {
        Self {
            suppress_stop_value_side_effects: self.suppress_stop_value_side_effects,
            measuring_length: self.measuring_length,
            suspension_replay_budget: self.suspension_replay_budget,
            sequence_depth: self.sequence_depth,
            skip_next_leading_sep: false,
            measure_strip: self.measure_strip,
            current_nesting_depth: self.current_nesting_depth,
            start_bit_base_offset: self.start_bit_base_offset,
        }
    }
}

/// Borrowed backing infoset for [`UnparserEngine`], supporting direct zero-copy
/// traversal of either a tree [`InfosetDocument`] or a flat [`InfosetArena`].
#[derive(Clone, Copy)]
pub(crate) enum UnparseInfoset<'a> {
    /// Owned tree-backed document infoset.
    Document(&'a InfosetDocument),
    /// Flat arena-backed infoset pool.
    Arena(&'a InfosetArena),
}

/// DFDL Runtime Streaming Unparser Engine.
///
/// Drives schema-directed unparsing of an `InfosetDocument` or `InfosetArena` into a
/// `BitWriter<dyn ByteSink>`, maintaining infoset traversal cursors, DFDL variable state,
/// active delimiter stacks, `dfdl:outputValueCalc` caches, suspension rollback checkpoints,
/// and validation diagnostics.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing architecture)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and lengths)
pub struct UnparserEngine<'a> {
    /// Shared direction-agnostic runtime core (schema, variables, diagnostics, limits, telemetry).
    pub(crate) core:
        dfdl_kernel::shared::runtime::RuntimeCore<'a, dfdl_expression::FunctionRegistry>,
    /// Target bitstream writer receiving aligned, bit-ordered, and padded output bits.
    ///
    /// Wrapped as a trait object (`dyn ByteSink + 'a`) so both production byte sinks and
    /// in-memory `VecByteSink` scratch/prefix/layer writers share the same engine methods.
    pub(crate) writer: &'a mut BitWriter<dyn ByteSink + 'a>,
    /// Source infoset (`InfosetDocument` or `InfosetArena`) used for relative/absolute XPath evaluation.
    ///
    /// `None` before `unparse_document_with_diagnostics` or `unparse_arena_root_with_diagnostics`.
    pub(crate) infoset: Option<UnparseInfoset<'a>>,
    /// Single-entry cache `(parent_raw, child_idx, child_raw)` keeping sequential `InfosetArena` child lookup O(1).
    pub(crate) arena_child_cache: core::cell::Cell<(u32, usize, u32)>,
    /// Base `InfosetPath` prefix when this engine runs as a sub-unparser rooted below `/`.
    ///
    /// Combined with `path_stack` by `try_current_infoset_path` and `try_current_infoset_path_key`.
    pub(crate) base_path: dfdl_core::types::InfosetPath,
    /// Reusable scratch `InfosetPath` buffer filled lazily via `try_fill_current_infoset_path`.
    ///
    /// Retains its underlying `Vec` capacity across expression evaluations to avoid repeated
    /// heap allocations.
    pub(crate) current_path: dfdl_core::types::InfosetPath,
    /// Stack of active element frames `(local_name, namespace_uri, occurs_index)` from `base_path` to the active element.
    ///
    /// Stored inline up to depth 16 (`UnparsePathStack`) for zero heap allocation on common schemas;
    /// populated only when `SchemaCapabilities::needs_unparse_path()` is set.
    pub(crate) path_stack: UnparsePathStack<'a>,
    /// 0-based index into the current parent `InfosetElement::children` slice during model-group consumption.
    ///
    /// Saved and reset to `0` whenever descending into a child complex element's model group.
    pub(crate) child_cursor: usize,
    /// Stack of enclosing delimiters for escape-conflict checks (`SF-12`).
    ///
    /// Tracks both resolved delimiter alternatives and deferred forward-referenced dynamic
    /// delimiters so escape-scheme child elements suspend until the delimiter resolves.
    /// Cleared temporarily inside bounded containers (`Explicit`/`Pattern` complex elements and
    /// `Explicit` `choiceLength` choices) whose children cannot be terminated by outer delimiters.
    pub(crate) active_delimiters: Vec<ActiveDelimiter>,
    /// In-scope `(prefix, namespace_uri)` bindings for QName/XPath resolution on the active term.
    ///
    /// Saved and restored around every `unparse_term` and `unparse_element_with_index` call.
    pub(crate) current_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    /// Undoable map of canonical element path key -> resolved `dfdl:outputValueCalc` value.
    ///
    /// Supports O(log N) checkpoint/rollback across suspended unparse attempts via `UndoMap`.
    pub(crate) ovc_values: crate::suspensions::UndoMap<alloc::string::String, DfdlValue>,
    /// Canonical infoset-path -> unparse start bit offset (before/after alignment/initiator) for `contentLength`/`valueLength`.
    ///
    /// Preserved across suspension rollbacks so downstream length queries targeting earlier
    /// suspended elements continue to observe the correct start anchor.
    pub(crate) unparsed_start_bits: alloc::collections::BTreeMap<alloc::string::String, usize>,
    /// Optional raw byte payload override used by `emit_direct_stop_value` for `%#rXX;` entities.
    ///
    /// Allows raw byte-entity `occursStopValue` tokens to bypass character encoding translation.
    pub(crate) raw_stop_bytes_override: Option<Vec<u8>>,
    /// Interior-mutable cache of measured element `(contentLength, valueLength)` bit counts keyed by path.
    ///
    /// Populated lazily by `measure.rs` so repeated length calls in expressions avoid
    /// re-running scratch unparsers.
    pub(crate) content_length_cache:
        core::cell::RefCell<dfdl_expression::context::ContentLengthCache>,
    /// Sparse runtime overrides for dynamically computed properties on the active term.
    ///
    /// Isolated per term/element via `core::mem::take` and restored on exit.
    pub(crate) dynamic_overrides: DynamicUnparseOverrides,
    /// Grouped control flags and budgets propagated exhaustively to sub-unparsers (`P2`).
    pub(crate) control: UnparseControlState,
    /// Enables verbose debugging trace output on stderr when the `std` feature is active.
    pub debug_trace: bool,
    /// Active stack-linked `dfdl:contentLength` / `dfdl:valueLength` frame chain (`AUD2-F03`).
    pub(crate) active_measure: Option<&'a dfdl_expression::context::MeasureEvalFrame<'a>>,
}

/// Borrows the schema term's namespace URI when it matches the infoset element's namespace,
/// avoiding per-element heap allocations on the unparser `path_stack`.
///
/// # Arguments
///
/// * `term` - Compiled schema term whose lifetime `'a` may be borrowed.
/// * `elem` - Runtime `InfosetElement` whose namespace URI is inspected.
///
/// # Returns
///
/// `None` when `elem` has no namespace; otherwise a `Cow::Borrowed` slice from `term`
/// when both URIs match, or `Cow::Owned` copy of `elem`'s namespace URI.
#[inline]
pub(crate) fn stack_ns_for<'a>(
    term: &'a SemanticTerm,
    elem: InfosetNodeRef<'_>,
) -> Option<alloc::borrow::Cow<'a, str>> {
    let elem_ns = elem.name()?.namespace.as_ref()?;
    // Fast path: borrow directly from the immutable schema term when namespaces match.
    if let Some(ref term_ns) = term.name.namespace {
        if term_ns == elem_ns {
            return Some(alloc::borrow::Cow::Borrowed(term_ns.as_str()));
        }
    }
    Some(alloc::borrow::Cow::Owned(alloc::string::String::from(
        elem_ns.as_str(),
    )))
}

/// Builds a namespace-aware `PathStep` from an unparser `path_stack` frame.
///
/// # Arguments
///
/// * `seg` - Element local name for the child axis step.
/// * `ns` - Optional namespace URI; when `Some`, produces a Clark-notation `StepTarget::Clark`.
/// * `idx` - Optional 1-based array occurrence index predicate (`[idx]`).
///
/// # Returns
///
/// A `dfdl_core::types::PathStep` along `PathAxis::Child` with no AST/string predicate.
#[inline]
pub(crate) fn path_step_from_stack(
    seg: &str,
    ns: Option<&str>,
    idx: Option<usize>,
) -> dfdl_core::types::PathStep {
    dfdl_core::types::PathStep {
        axis: dfdl_core::types::PathAxis::Child,
        target: if let Some(ns_val) = ns {
            // Format Clark notation `{uri}local` when the element is namespace-qualified.
            dfdl_core::types::StepTarget::Clark {
                raw: alloc::format!("{{{}}}{}", ns_val, seg),
                uri: alloc::string::String::from(ns_val),
                local: alloc::string::ToString::to_string(seg),
            }
        } else {
            dfdl_core::types::StepTarget::Unprefixed(alloc::string::ToString::to_string(seg))
        },
        index_predicate: idx,
        predicate_expr: None,
        predicate_ast: None,
    }
}

/// Converts an owned `DfdlValue` to its string form without formatting through `Display`
/// when it is already a `DfdlValue::String`.
///
/// # Arguments
///
/// * `val` - Owned `DfdlValue` produced by an expression or infoset node.
///
/// # Returns
///
/// The inner `String` directly for `DfdlValue::String`, or `Display`-formatted text otherwise.
#[inline]
pub(crate) fn value_into_string(val: DfdlValue) -> String {
    match val {
        DfdlValue::String(s) => s,
        other => alloc::format!("{}", other),
    }
}

impl<'a> UnparserEngine<'a> {
    /// Constructs a new `UnparserEngine` targeting `writer` using compiled `schema`.
    ///
    /// All caches, stacks, diagnostic buffers, and dynamic overrides start empty;
    /// `current_occurs_index` defaults to `1` (1-based XPath/DFDL convention),
    /// `validation_mode` defaults to `ValidationMode::Off`, and `measure_strip` defaults
    /// to `MeasureStrip::None`.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled `SemanticSchema` (or wrapper implementing `AsRef<SemanticSchema>`).
    /// * `writer` - Mutable `BitWriter` backed by any `ByteSink` outliving `'a`.
    ///
    /// # Returns
    ///
    /// Ready-to-use `UnparserEngine` with `active_variable_map` lazily uncloned until first
    /// variable mutation.
    #[inline]
    pub fn new<BS: ByteSink + 'a, S: AsRef<SemanticSchema> + ?Sized>(
        schema: &'a S,
        writer: &'a mut BitWriter<BS>,
    ) -> Self {
        Self::from_dyn_writer(schema.as_ref(), writer)
    }

    /// Constructs an `UnparserEngine` over an already type-erased `BitWriter<dyn ByteSink>`.
    pub(crate) fn from_dyn_writer(
        schema: &'a SemanticSchema,
        writer: &'a mut BitWriter<dyn ByteSink + 'a>,
    ) -> Self {
        // Initialize all traversal stacks, undo logs, and telemetry counters to clean defaults.
        Self {
            core: dfdl_kernel::shared::runtime::RuntimeCore::new(schema),
            writer,
            infoset: None,
            arena_child_cache: core::cell::Cell::new((ARENA_NONE, 0, ARENA_NONE)),
            base_path: dfdl_core::types::InfosetPath::root(),
            current_path: dfdl_core::types::InfosetPath::root(),
            path_stack: UnparsePathStack::new(),
            child_cursor: 0,
            active_delimiters: Vec::new(),
            current_namespaces: &[],
            ovc_values: crate::suspensions::UndoMap::new(),
            unparsed_start_bits: alloc::collections::BTreeMap::new(),
            raw_stop_bytes_override: None,
            content_length_cache: core::cell::RefCell::new(alloc::collections::BTreeMap::new()),
            dynamic_overrides: DynamicUnparseOverrides::default(),
            control: UnparseControlState::default(),
            debug_trace: false,
            active_measure: None,
        }
    }

    /// Returns the direct child at `idx`, using `self.arena_child_cache` for O(1)
    /// sequential traversal over flat [`InfosetArena`] sibling lists.
    #[inline]
    pub(crate) fn child_at<'e>(
        &self,
        parent: InfosetNodeRef<'e>,
        idx: usize,
    ) -> Option<InfosetNodeRef<'e>> {
        parent.child_at_cached(idx, &self.arena_child_cache)
    }

    /// Returns a zero-allocation iterator over direct children starting at `start_idx`,
    /// using `self.arena_child_cache` so sequential forward walks stay O(1).
    #[inline]
    pub(crate) fn children_from<'e>(
        &self,
        parent: InfosetNodeRef<'e>,
        start_idx: usize,
    ) -> dfdl_core::infoset::InfosetChildrenIter<'e> {
        parent.children_from_cached(start_idx, &self.arena_child_cache)
    }

    /// Returns `true` when `arena` carries this schema's non-zero `schema_uid`,
    /// enabling O(1) `ArenaNameId(term_id.0)` matching without string comparisons.
    #[inline]
    pub(crate) fn arena_is_schema_bound(&self, arena: &InfosetArena) -> bool {
        let uid = self.core.schema.schema_uid();
        uid != 0 && arena.schema_uid() == uid
    }

    /// Copies [`UnparseControlState`] and `debug_trace` exhaustively onto a sub-unparser (`P2`).
    #[inline]
    pub(crate) fn copy_control_to(&self, dst: &mut UnparserEngine<'_>, reset_skip_sep: bool) {
        dst.control = if reset_skip_sep {
            self.control.fork_isolated()
        } else {
            self.control
        };
        dst.debug_trace = self.debug_trace;
    }

    /// Configures runtime safety limits enforced by this unparser engine (builder form).
    ///
    /// Mirrors `ParserEngine::with_limits` for nesting depth, expression work, and
    /// suspension replay bounds.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: dfdl_core::limits::ResourceLimits) -> Self {
        self.control.suspension_replay_budget = limits.max_suspension_replays;
        self.core.limits = limits;
        self
    }

    /// Replaces the runtime safety limits enforced by this unparser engine in place.
    #[inline]
    pub fn set_limits(&mut self, limits: dfdl_core::limits::ResourceLimits) {
        self.control.suspension_replay_budget = limits.max_suspension_replays;
        self.core.limits = limits;
    }

    /// Maps a logical `dfdlx:repType` enumeration value to its physical wire representation
    /// via `term.facets().rep_values` and coerces the result to `rep_st` (`AUD-13`).
    pub(crate) fn map_logical_to_rep_value(
        term: &SemanticTerm,
        val_ref: &DfdlValue,
        rep_st: dfdl_core::infoset::DfdlSimpleType,
        positive_int: bool,
    ) -> DFDLResult<DfdlValue> {
        let val_str = match val_ref {
            DfdlValue::String(s) => s.as_str(),
            _ => "",
        };
        let rep_values = term
            .facets()
            .map(|f| f.rep_values.as_slice())
            .unwrap_or(&[]);
        let found_rep = if !val_str.is_empty() {
            rep_values.iter().find(|(k, _)| k.as_str() == val_str)
        } else {
            None
        };
        let rep_str_owned;
        let rep_str = if let Some((_, rs)) = found_rep {
            rs.as_str()
        } else {
            let val_formatted = alloc::format!("{}", val_ref);
            if let Some((_, rs)) = rep_values.iter().find(|(k, _)| k == &val_formatted) {
                rep_str_owned = rs.clone();
                rep_str_owned.as_str()
            } else {
                let msg = alloc::format!(
                    "Unparse Error: Value '{}' not found in enumeration",
                    val_formatted
                );
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::General, &msg));
            }
        };
        Ok(
            dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                &DfdlValue::String(String::from(rep_str)),
                &rep_st,
                positive_int,
            )
            .unwrap_or_else(|_| DfdlValue::String(String::from(rep_str))),
        )
    }

    /// Forces general member-by-member execution instead of fused semantic fast paths (`Phase B`).
    ///
    /// Used primarily for differential verification comparing `FixedBinarySequencePlan`
    /// execution against the general sequence unparser.
    ///
    /// # Arguments
    ///
    /// * `force` - When `true`, bypasses fused fixed-binary sequence plans.
    ///
    /// # Returns
    ///
    /// Updated `UnparserEngine` builder instance.
    #[inline]
    #[must_use]
    pub fn with_force_general_exec(mut self, force: bool) -> Self {
        self.core.fused_telemetry.force_general_exec = force;
        self
    }

    /// Returns `(fused_sequence_hits, fused_sequence_fallbacks)` observed by this unparser run.
    ///
    /// # Returns
    ///
    /// Tuple of `(hits, fallbacks)` counting sequences dispatched via a fused plan versus
    /// general member-by-member execution.
    #[inline]
    #[must_use]
    pub const fn fused_sequence_stats(&self) -> (usize, usize) {
        (
            self.core.fused_telemetry.hits,
            self.core.fused_telemetry.fallbacks,
        )
    }

    /// Attaches an isolated `FunctionRegistry` for user-defined DFDL expression functions.
    ///
    /// # Arguments
    ///
    /// * `registry` - Context-scoped `FunctionRegistry` used during expression evaluation.
    ///
    /// # Returns
    ///
    /// Updated `UnparserEngine` builder instance.
    #[inline]
    #[must_use]
    pub fn with_function_registry(
        mut self,
        registry: &'a dfdl_expression::FunctionRegistry,
    ) -> Self {
        self.core.function_registry = Some(registry);
        self
    }

    /// Attaches an isolated `LayerRegistry` for `dfdlx:layer` resolution.
    ///
    /// When set, layer lookups consult only this registry and never access the global fallback.
    ///
    /// # Arguments
    ///
    /// * `registry` - Context-scoped `LayerRegistry` for resolving layered sequences.
    ///
    /// # Returns
    ///
    /// Updated `UnparserEngine` builder instance.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    #[must_use]
    pub fn with_layer_registry(
        mut self,
        registry: &'a dfdl_core::kernel::layer::LayerRegistry,
    ) -> Self {
        self.core.layer_registry = Some(registry);
        self
    }

    /// Resolves a DFDL layer implementation by `name`.
    ///
    /// Consults `self.core.layer_registry` exclusively when attached; otherwise falls back to
    /// the global layer registry (`dfdl_core::kernel::layer::find_layer`).
    ///
    /// # Arguments
    ///
    /// * `name` - Layer transform identifier (e.g., `"base64_MIME"` or `"lineFolded_IMF"`).
    ///
    /// # Returns
    ///
    /// `Some(Arc<dyn Layer>)` if registered, or `None` if unknown.
    #[inline]
    pub(crate) fn find_layer(
        &self,
        name: &str,
    ) -> Option<alloc::sync::Arc<dyn dfdl_core::kernel::layer::Layer>> {
        // Isolate layer resolution to the explicit context registry whenever one is attached.
        match self.core.layer_registry {
            Some(reg) => reg.get(name),
            None => dfdl_core::kernel::layer::find_layer(name),
        }
    }

    /// Rebuilds the active structured `InfosetPath` from `base_path` and `path_stack`.
    ///
    /// Allocates a fresh `InfosetPath` sized to hold `base_path.steps().len() + path_stack.len()`
    /// steps, preserving `base_path.is_absolute()`. Prefer `try_fill_current_infoset_path`
    /// when a reusable `InfosetPath` buffer is already available on `self`.
    ///
    /// # Arguments
    ///
    /// * `&self` - Unparser engine holding `base_path` and `path_stack`.
    ///
    /// # Returns
    ///
    /// Newly constructed `InfosetPath` pointing to the currently unparsed element.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if `InfosetPath` allocation or push fails.
    pub(crate) fn try_current_infoset_path(&self) -> DFDLResult<dfdl_core::types::InfosetPath> {
        // Pre-compute exact step count to avoid intermediate `Vec` reallocations.
        let needed = self
            .base_path
            .steps()
            .len()
            .saturating_add(self.path_stack.len());
        let mut p =
            dfdl_core::types::InfosetPath::with_capacity(needed, self.base_path.is_absolute());
        // Copy any enclosing sub-unparser base steps before appending active stack frames.
        for step in self.base_path.steps() {
            p.try_push_step(step.clone())?;
        }
        // Convert each lightweight `UnparsePathFrame` into a namespace-qualified `PathStep`.
        for (seg, ns, idx) in self.path_stack.iter() {
            p.try_push_step(path_step_from_stack(seg, ns.as_deref(), *idx))?;
        }
        Ok(p)
    }

    /// Refills `self.current_path` in place from `base_path` and `path_stack`, retaining its
    /// `Vec<PathStep>` heap allocation across evaluations.
    ///
    /// # Returns
    ///
    /// `Ok(())` once `self.current_path` mirrors `base_path` followed by `path_stack`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if `InfosetPath` capacity reservation fails.
    pub(crate) fn try_fill_current_infoset_path(&mut self) -> DFDLResult<()> {
        let is_abs = self.base_path.is_absolute();
        // Reset length to 0 without deallocating the backing step buffer.
        self.current_path.clear_as(is_abs);
        let needed = self
            .base_path
            .steps()
            .len()
            .saturating_add(self.path_stack.len());
        self.current_path.try_reserve_steps(needed)?;
        // Replay base steps followed by live stack frames into the cleared buffer.
        for step in self.base_path.steps() {
            self.current_path.try_push_step(step.clone())?;
        }
        for (seg, ns, idx) in self.path_stack.iter() {
            self.current_path
                .try_push_step(path_step_from_stack(seg, ns.as_deref(), *idx))?;
        }
        Ok(())
    }

    /// Formats the active infoset path key matching `unparsed_start_bits` and `ovc_values`
    /// entries in a single heap allocation.
    ///
    /// Produces canonical Clark-notation steps with 1-based array predicates
    /// (e.g., `/root/{urn:ns}item[2]/field`) without intermediate `PathStep` allocations.
    ///
    /// # Returns
    ///
    /// Canonical infoset path string, or `"/"` when at an empty absolute root.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if reserving the output `String` fails.
    pub(crate) fn try_current_infoset_path_key(&self) -> DFDLResult<String> {
        let base_steps = self.base_path.steps();
        let is_abs = self.base_path.is_absolute();
        // Fast path for empty absolute root.
        if is_abs && base_steps.is_empty() && self.path_stack.is_empty() {
            return Ok(String::from("/"));
        }

        // Compute upper-bound byte capacity for single-buffer formatting.
        let mut cap = 0usize;
        if is_abs {
            cap = cap.saturating_add(1);
        }
        for step in base_steps {
            // Reserve worst-case extra punctuation per axis: `..(target)` (+4), `.(target)` (+3),
            // plus `/` separator and up to 12 bytes for `[predicate]`.
            let extra = match step.axis {
                dfdl_core::types::PathAxis::Child => 0,
                dfdl_core::types::PathAxis::Parent => 4,
                dfdl_core::types::PathAxis::SelfAxis => 3,
            };
            cap = cap
                .saturating_add(extra)
                .saturating_add(step.raw_target().len())
                .saturating_add(13);
        }
        for (seg, ns, idx) in self.path_stack.iter() {
            // Reserve `/`, optional `{ns}`, local segment, and up to 22 bytes for `[usize]`.
            cap = cap
                .saturating_add(1)
                .saturating_add(seg.len())
                .saturating_add(ns.as_ref().map_or(0, |n| n.len().saturating_add(2)))
                .saturating_add(if idx.is_some() { 22 } else { 0 });
        }

        let mut out = String::new();
        out.try_reserve(cap).map_err(|_| {
            DFDLError::limit(
                dfdl_core::LimitKind::OutOfMemory,
                "InfosetPath growth allocation failed",
            )
        })?;

        // Stack-allocated integer scratch buffer avoids `format!` allocations per index predicate.
        let mut ubuf = [0u8; 40];
        let mut first = true;
        // Emit leading `/` for absolute paths or inter-step `/` for relative paths.
        let write_sep = |dst: &mut String, first_flag: &mut bool| {
            if is_abs || !*first_flag {
                dst.push('/');
            }
            *first_flag = false;
        };

        // Emit base_path steps first (when running as a sub-unparser with a non-root base_path).
        for step in base_steps {
            write_sep(&mut out, &mut first);
            let target_str = step.raw_target();
            match step.axis {
                dfdl_core::types::PathAxis::Parent => {
                    out.push_str("..");
                    // Preserve optional node-test qualifier when parent axis names a target.
                    if !target_str.is_empty() && target_str != ".." && target_str != "." {
                        out.push('(');
                        out.push_str(target_str);
                        out.push(')');
                    }
                }
                dfdl_core::types::PathAxis::SelfAxis => {
                    out.push('.');
                    // Preserve optional node-test qualifier when self axis names a target.
                    if !target_str.is_empty() && target_str != "." {
                        out.push('(');
                        out.push_str(target_str);
                        out.push(')');
                    }
                }
                dfdl_core::types::PathAxis::Child => {
                    out.push_str(target_str);
                }
            }
            // Prefer raw expression predicate text if present; otherwise render 1-based numeric index.
            if let Some(ref p) = step.predicate_expr {
                out.push('[');
                out.push_str(p);
                out.push(']');
            } else if let Some(idx) = step.index_predicate {
                out.push('[');
                out.push_str(dfdl_core::util::format_u64_stack(idx as u64, &mut ubuf));
                out.push(']');
            }
        }

        // Append active stack frames from the current unparser traversal.
        for (seg, ns, idx) in self.path_stack.iter() {
            write_sep(&mut out, &mut first);
            if let Some(ns_val) = ns {
                out.push('{');
                out.push_str(ns_val);
                out.push('}');
            }
            out.push_str(seg);
            if let Some(n) = idx {
                out.push('[');
                out.push_str(dfdl_core::util::format_u64_stack(*n as u64, &mut ubuf));
                out.push(']');
            }
        }

        Ok(out)
    }

    /// Returns a slice of runtime warnings emitted during unparsing.
    ///
    /// Warnings include ignored schema properties (such as constant `choiceDispatchKey`
    /// during unparse) and non-fatal diagnostics unless escalated via `set_escalate_warnings`.
    ///
    /// # Returns
    ///
    /// Read-only slice of warning message strings in emission order.
    #[inline]
    pub fn warnings(&self) -> &[String] {
        &self.core.diagnostics.warnings
    }

    /// Returns an immutable reference to the active runtime `VariableMap`, if materialized (`AUD-H01`).
    ///
    /// Never falls back to `SemanticSchema` so schemas remain strictly immutable and `Sync`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
    #[inline]
    pub fn variable_map(&self) -> Option<&dfdl_core::expr::variables::VariableMap> {
        self.core.active_variable_map.as_ref()
    }

    /// Returns a mutable reference to the active `VariableMap`, lazily instantiating from immutable
    /// schema definitions on first mutation.
    ///
    /// # Returns
    ///
    /// Mutable reference to the runtime `VariableMap` scoped to this unparser run.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
    #[inline]
    pub fn variable_map_mut(&mut self) -> &mut dfdl_core::expr::variables::VariableMap {
        // Instantiate the compiled schema's immutable declarations only when first modified.
        self.core
            .active_variable_map
            .get_or_insert_with(|| self.core.schema.instantiate_variable_map())
    }

    /// Sets the DFDL validation strictness mode for the unparser.
    ///
    /// # Arguments
    ///
    /// * `mode` - `ValidationMode::Off`, `Limited`, or `Full`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    #[inline]
    pub fn set_validation_mode(&mut self, mode: dfdl_core::kernel::ValidationMode) {
        self.core.validation_mode = mode;
    }

    /// Captures an allocation-free composite checkpoint before attempting a potentially suspendable region.
    ///
    /// Snapshots the bitstream writer cursor, variable map undo log, `ovc_values` undo log,
    /// diagnostic vector lengths, and `skip_next_leading_sep` so failed or suspended attempts
    /// can be cleanly rewound without heap copies.
    ///
    /// # Returns
    ///
    /// An `UnparseCheckpoint` token passed to `rollback_for_suspension`.
    #[inline]
    pub(crate) fn checkpoint_for_suspension(&self) -> suspensions::UnparseCheckpoint {
        suspensions::UnparseCheckpoint {
            // Bitstream position + buffered sub-byte accumulator state.
            writer_cp: self.writer.checkpoint(),
            // Variable undo-log cursor (None if no variable map has been cloned yet).
            vmap_cp: self
                .core
                .active_variable_map
                .as_ref()
                .map(dfdl_core::expr::variables::VariableMap::checkpoint),
            // UndoMap checkpoint for `ovc_values`.
            ovc_cp: self.ovc_values.checkpoint(),
            // Vector lengths suffice because diagnostics are strictly append-only.
            val_err_len: self.core.diagnostics.errors.len(),
            warn_len: self.core.diagnostics.warnings.len(),
            skip_next_leading_sep: self.control.skip_next_leading_sep,
        }
    }

    /// Rolls back variable mutations, `ovc_values`, diagnostics, and optionally the output
    /// bitstream (along with `skip_next_leading_sep`) back to `cp`.
    ///
    /// Note: `unparsed_start_bits` anchors are intentionally preserved across suspension rollback
    /// so downstream `contentLength`/`valueLength` expressions referencing an earlier suspended
    /// complex element still observe its start bit offset.
    ///
    /// # Arguments
    ///
    /// * `cp` - Checkpoint previously captured by `checkpoint_for_suspension`.
    /// * `rollback_writer` - When `true`, also rewinds `self.writer` and `skip_next_leading_sep`.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all engine undo logs and optional bitstream cursor have been rewound.
    ///
    /// # Errors
    ///
    /// Propagates bitstream rollback errors when `rollback_writer` is `true`.
    pub(crate) fn rollback_for_suspension(
        &mut self,
        cp: &suspensions::UnparseCheckpoint,
        rollback_writer: bool,
    ) -> DFDLResult<()> {
        // Rewind the bitstream writer and separator suppression flag only when requested.
        if rollback_writer {
            self.writer.rollback(cp.writer_cp)?;
            self.control.skip_next_leading_sep = cp.skip_next_leading_sep;
        }
        // Roll back variable map mutations only if a cloned map and checkpoint both exist.
        if let (Some(ref mut vm), Some(vcp)) = (&mut self.core.active_variable_map, cp.vmap_cp) {
            vm.rollback(vcp);
        }
        self.ovc_values.rollback(cp.ovc_cp);
        // Truncate any diagnostics emitted during the aborted speculative pass.
        self.core.diagnostics.errors.truncate(cp.val_err_len);
        self.core.diagnostics.warnings.truncate(cp.warn_len);
        Ok(())
    }

    /// Returns a slice of non-fatal validation errors collected during unparsing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation diagnostics)
    #[inline]
    pub fn validation_errors(&self) -> &[DFDLError] {
        &self.core.diagnostics.errors
    }

    /// Returns the number of validation diagnostics dropped due to buffer allocation failure.
    ///
    /// Non-zero only when an OOM / capacity limit prevented pushing onto `validation_errors`
    /// inside `#![no_std]` + `alloc`.
    #[inline]
    #[must_use]
    pub const fn validation_errors_dropped(&self) -> usize {
        self.core.diagnostics.errors_dropped
    }

    /// Sets an external variable value on the unparser's active variable map.
    ///
    /// Per DFDL v1.0 §7.7, an external variable binding overrides the `defaultValue`
    /// of the variable defined by `dfdl:defineVariable`, maintaining its `Defined` state
    /// for subsequent runtime modifications or scoped instantiations.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable QName or local name string.
    /// * `value` - Lexical external value to bind.
    ///
    /// # Errors
    ///
    /// Returns an error if the variable is undefined, not declared `external="true"`,
    /// or fails type conversion.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:defineVariable` and external variables)
    pub fn set_external_variable(&mut self, name: &str, value: &str) -> DFDLResult<()> {
        self.variable_map_mut().set_external_variable(name, value)
    }

    /// Configures whether runtime warnings escalate to fatal errors (`daf:escalateWarningsToErrors`).
    ///
    /// # Arguments
    ///
    /// * `escalate` - When `true`, warnings are treated as errors by variable/expression checks.
    #[inline]
    pub fn set_escalate_warnings(&mut self, escalate: bool) {
        self.variable_map_mut().escalate_warnings = escalate;
    }

    /// Unparses an `InfosetDocument` into the output bitstream, returning `(written_bits, validation_errors)`.
    ///
    /// Resets traversal cursors, validates that `doc.root` matches `schema.root_element_id()`
    /// by local name and namespace URI, invokes `unparse_element`, flushes the `BitWriter`,
    /// and drains collected validation errors when `validation_mode` is not `Off`.
    ///
    /// # Arguments
    ///
    /// * `doc` - In-memory `InfosetDocument` whose root element is serialized.
    ///
    /// # Returns
    ///
    /// `(written_bits, validation_errors)` where `written_bits` is the final bit position
    /// of `self.writer` prior to trailing byte flush.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if `doc.root` is `None` or its QName mismatches the
    /// schema root element, `DFDLErrorKind::SchemaDefinition` if the root term is missing,
    /// or any unparse/framing/serialization error encountered during traversal.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation diagnostics)
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing an Infoset)
    pub fn unparse_document_with_diagnostics(
        &mut self,
        doc: &'a InfosetDocument,
    ) -> DFDLResult<(usize, Vec<DFDLError>)> {
        let root_elem = doc.root.as_ref().ok_or_else(|| {
            DFDLError::unparse_static(
                dfdl_core::UnparseKind::General,
                "Cannot unparse an empty InfosetDocument with no root element",
            )
        })?;
        self.infoset = Some(UnparseInfoset::Document(doc));
        self.unparse_root_node_with_diagnostics(InfosetNodeRef::Tree(root_elem))
    }

    /// Unparses directly from a flat [`InfosetArena`] whose lifetime matches `'a`,
    /// returning `(written_bits, validation_errors)` with zero intermediate tree rebuild.
    pub(crate) fn unparse_arena_root_with_diagnostics(
        &mut self,
        arena: &'a InfosetArena,
    ) -> DFDLResult<(usize, Vec<DFDLError>)> {
        let root_id = arena.root().ok_or_else(|| {
            DFDLError::unparse_static(
                dfdl_core::UnparseKind::MissingInfosetElement,
                "Unparse Error: InfosetArena is empty (no root element)",
            )
        })?;
        self.infoset = Some(UnparseInfoset::Arena(arena));
        self.unparse_root_node_with_diagnostics(InfosetNodeRef::Arena { arena, id: root_id })
    }

    /// Shared root validation, namespace seeding, unparse invocation, flush, and diagnostics drain.
    fn unparse_root_node_with_diagnostics(
        &mut self,
        root_elem: InfosetNodeRef<'a>,
    ) -> DFDLResult<(usize, Vec<DFDLError>)> {
        self.arena_child_cache.set((ARENA_NONE, 0, ARENA_NONE));
        self.current_path = dfdl_core::types::InfosetPath::root();
        self.path_stack.clear();
        self.child_cursor = 0;
        let root_term_id = self.core.schema.root_element_id();
        let root_name = root_elem.name().ok_or_else(|| {
            DFDLError::unparse_static(
                dfdl_core::UnparseKind::MissingInfosetElement,
                "Unparse Error: root element node is invalid",
            )
        })?;
        // Resolve the compiled schema root element declaration.
        let root_term = self
            .core
            .schema
            .semantic_term(root_term_id)
            .ok_or_else(|| {
                DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Term NodeId missing from compiled schema graph",
                )
            })?;
        // Enforce strict root QName match between compiled schema root and infoset root.
        if root_term.name.local_name != root_name.local_name
            || root_term.name.namespace != root_name.namespace
        {
            // Render Clark-notation `{uri}local` QNames for diagnostic clarity.
            let expected_qname = match &root_term.name.namespace {
                Some(ns) => alloc::format!("{{{}}}{}", ns.as_str(), root_term.name.local_name),
                None => alloc::format!("{{}}{}", root_term.name.local_name),
            };
            let received_qname = match &root_name.namespace {
                Some(ns) => alloc::format!("{{{}}}{}", ns.as_str(), root_name.local_name),
                None => alloc::format!("{{}}{}", root_name.local_name),
            };
            let msg = alloc::format!(
                "Unparse Error: expected element start '{}', received '{}'",
                expected_qname,
                received_qname
            );
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::MissingInfosetElement,
                &msg,
            ));
        }

        // Seed root namespace bindings before entering root element unparsing.
        let root_ns = self.core.schema.term_namespaces(root_term_id);
        if !root_ns.is_empty() {
            self.current_namespaces = root_ns;
        }

        self.unparse_element(root_term_id, root_elem)?;
        // Record total payload bits before flushing partial final byte padding.
        let written_bits = self.writer.position().0;
        self.writer.flush()?;

        // Drain validation diagnostics only when validation was enabled.
        let val_errs = if self.core.validation_mode != dfdl_core::kernel::ValidationMode::Off {
            core::mem::take(&mut self.core.diagnostics.errors)
        } else {
            Vec::new()
        };

        Ok((written_bits, val_errs))
    }

    /// Unparses an `InfosetDocument` into the output bitstream according to the compiled schema.
    ///
    /// Convenience wrapper around `unparse_document_with_diagnostics` that fails with the first
    /// collected validation error if validation is enabled and any constraint failed.
    ///
    /// # Arguments
    ///
    /// * `doc` - In-memory `InfosetDocument` to unparse.
    ///
    /// # Errors
    ///
    /// Propagates unparse errors or returns the first `DFDLErrorKind::Validation` error.
    #[inline]
    pub fn unparse_document(&mut self, doc: &'a InfosetDocument) -> DFDLResult<()> {
        let (_, mut val_errs) = self.unparse_document_with_diagnostics(doc)?;
        // Surface the earliest validation failure when caller requested strict error return.
        if !val_errs.is_empty() {
            let first_val_err = val_errs.remove(0);
            return Err(first_val_err);
        }
        Ok(())
    }

    /// Streams events from any [`dfdl_core::infoset::InfosetSource`] (such as `InfosetArenaSource`
    /// or `InfosetTreeSource`) and unparses into `self.writer`, returning `(written_bits, diagnostics)`.
    pub fn unparse_from_source_with_diagnostics<S: dfdl_core::infoset::InfosetSource>(
        &mut self,
        source: &mut S,
    ) -> DFDLResult<(usize, Vec<DFDLError>)> {
        use dfdl_core::infoset::{InfosetBuilder, InfosetEventSink};

        let mut builder = InfosetBuilder::with_limits(self.core.limits);
        while let Some(ev) = source.next_event()? {
            builder.push_event(ev)?;
        }
        let doc = builder.take_document()?;

        let ctrl = self.control.fork_isolated();
        let dbg = self.debug_trace;
        let mut sub = UnparserEngine::from_dyn_writer(self.core.schema, &mut *self.writer);
        sub.core = self.core.fork_for_subengine(false, false);
        sub.control = ctrl;
        sub.debug_trace = dbg;
        sub.core.active_variable_map = self.core.active_variable_map.take();
        let res = sub.unparse_document_with_diagnostics(&doc);
        self.core.merge_subengine(sub.core, false);
        res
    }

    /// Streams events from any [`dfdl_core::infoset::InfosetSource`] and unparses into
    /// `self.writer`, failing on the first validation diagnostic when `ValidationMode != Off`.
    pub fn unparse_from_source<S: dfdl_core::infoset::InfosetSource>(
        &mut self,
        source: &mut S,
    ) -> DFDLResult<()> {
        let (_, mut val_errs) = self.unparse_from_source_with_diagnostics(source)?;
        if self.core.validation_mode != dfdl_core::kernel::ValidationMode::Off
            && !val_errs.is_empty()
        {
            return Err(val_errs.remove(0));
        }
        Ok(())
    }

    /// Test-helper accessor indicating whether the variable map was lazily materialized.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[must_use]
    pub fn has_active_variable_map(&self) -> bool {
        self.core.active_variable_map.is_some()
    }
}

#[cfg(test)]
mod state_substruct_tests {
    use dfdl_kernel::shared::runtime::{FusedExecTelemetry, RuntimeDiagnostics};

    /// Verifies default initialization on unparser state sub-structs.
    #[test]
    fn test_unparser_state_substructs() {
        let diag = RuntimeDiagnostics::default();
        assert!(diag.errors.is_empty());
        assert_eq!(diag.errors_dropped, 0);
        assert!(diag.warnings.is_empty());

        let tel = FusedExecTelemetry::default();
        assert!(!tel.force_general_exec);
        assert_eq!(tel.hits, 0);
        assert_eq!(tel.fallbacks, 0);

        let mut d = RuntimeDiagnostics::default();
        d.push_error(dfdl_core::DFDLError::validation(
            dfdl_core::ValidationKind::MinOccurs,
            "count below minOccurs",
        ));
        assert_eq!(d.errors.len(), 1);
        assert_eq!(d.errors_dropped, 0);
    }

    /// Verifies `UnparseControlState::fork_isolated` and `UnparserEngine::copy_control_to`
    /// propagate every control field plus `debug_trace`, resetting `skip_next_leading_sep` only
    /// when requested.
    #[test]
    fn test_copy_control_to_propagates_all_fields() {
        use super::{MeasureStrip, UnparseControlState, UnparserEngine};
        use dfdl_core::io::bitstream::BitWriter;
        use dfdl_core::io::{BitOrder, ByteOrder, VecByteSink};

        let schema = dfdl_sir::semantic::SemanticSchema::default();
        let mut w_parent = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parent = UnparserEngine::new(&schema, &mut w_parent);
        parent.control = UnparseControlState {
            suppress_stop_value_side_effects: true,
            measuring_length: true,
            suspension_replay_budget: 7,
            sequence_depth: 3,
            skip_next_leading_sep: true,
            measure_strip: MeasureStrip::Text { keep_len: true },
            current_nesting_depth: 4,
            start_bit_base_offset: 24,
        };
        parent.debug_trace = true;

        let mut w_direct = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut direct_child = UnparserEngine::new(&schema, &mut w_direct);
        parent.copy_control_to(&mut direct_child, false);
        assert!(direct_child.control.suppress_stop_value_side_effects);
        assert!(direct_child.control.measuring_length);
        assert_eq!(direct_child.control.suspension_replay_budget, 7);
        assert_eq!(direct_child.control.sequence_depth, 3);
        assert!(direct_child.control.skip_next_leading_sep);
        assert_eq!(
            direct_child.control.measure_strip,
            MeasureStrip::Text { keep_len: true }
        );
        assert_eq!(direct_child.control.current_nesting_depth, 4);
        assert_eq!(direct_child.control.start_bit_base_offset, 24);
        assert!(direct_child.debug_trace);

        let mut w_iso = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut iso_child = UnparserEngine::new(&schema, &mut w_iso);
        parent.copy_control_to(&mut iso_child, true);
        assert!(iso_child.control.suppress_stop_value_side_effects);
        assert!(iso_child.control.measuring_length);
        assert_eq!(iso_child.control.suspension_replay_budget, 7);
        assert_eq!(iso_child.control.sequence_depth, 3);
        assert!(!iso_child.control.skip_next_leading_sep);
        assert_eq!(
            iso_child.control.measure_strip,
            MeasureStrip::Text { keep_len: true }
        );
        assert_eq!(iso_child.control.current_nesting_depth, 4);
        assert_eq!(iso_child.control.start_bit_base_offset, 24);
        assert!(iso_child.debug_trace);
    }
}
