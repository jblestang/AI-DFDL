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
// Simple-type value serialization, numeric/text/calendar codecs, and unparse validation.
pub mod element;
// Framing, alignment, delimiter evaluation, padding, and fill-byte helpers.
pub(crate) mod framing;
// Sequence body, separator emission, and fused binary sequence execution.
pub(crate) mod groups;
// Bit-length measurement helpers for `dfdl:contentLength` and `dfdl:valueLength`.
pub(crate) mod measure;
pub use measure::{MeasurementRequest, UnparserContentMeasurer, UNPARSER_CONTENT_MEASURER};
// Suspension records, variable/OVC rollback checkpoints, and `UndoMap`.
pub(crate) mod suspensions;
// Unit tests covering unparser semantics, framing, OVC, choices, and layers.
#[cfg(test)]
pub(crate) mod tests;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_core::io::VecByteSink;
use dfdl_sir::semantic::{
    ChoicePlan, ExprOrigin, FramingPlan, SemanticSchema, SemanticTerm, SemanticTermKind,
    SequencePlan,
};
use dfdl_sir::types::{
    AlignmentKind, EmptyValueDelimiterPolicy, EscapeKind, GenerateEscapeBlock, LengthKind,
    LengthUnits, NilValueDelimiterPolicy, NodeId, OccursCountKind, ParseUnparsePolicy,
    Representation, TextPadKind, Utf16Width,
};

pub use arena::unparse_arena;
pub use element::measure_element_content_bits;
use element::validate_unparse_value_sir;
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

/// Accumulated non-fatal validation errors, dropped-error count, and runtime warnings
/// collected during an unparse execution.
#[derive(Debug, Clone, Default)]
pub(crate) struct UnparseDiagnostics {
    /// Accumulated non-fatal validation errors collected during unparsing.
    pub(crate) errors: Vec<DFDLError>,
    /// Number of validation diagnostics dropped due to buffer allocation failure.
    pub(crate) errors_dropped: usize,
    /// Runtime schema-definition or unparse warnings emitted during unparsing.
    pub(crate) warnings: Vec<String>,
}

impl UnparseDiagnostics {
    /// Appends a non-fatal validation diagnostic, tracking overflow via `errors_dropped`.
    pub(crate) fn push_error(&mut self, err: DFDLError) {
        if dfdl_core::util::try_push(&mut self.errors, err).is_err() {
            self.errors_dropped = self.errors_dropped.saturating_add(1);
        }
    }
}

/// Fused fixed-binary sequence execution switch and hit/fallback counters.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FusedExecTelemetry {
    /// Diagnostic switch disabling fused fixed-binary sequence execution for differential verification.
    pub(crate) force_general_exec: bool,
    /// Number of sequences executed through `FixedBinarySequencePlan`.
    pub(crate) hits: usize,
    /// Number of sequence entries handled by general execution instead of a fused plan.
    pub(crate) fallbacks: usize,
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

/// DFDL Runtime Streaming Unparser Engine.
///
/// Drives schema-directed unparsing of an `InfosetDocument` into a `BitWriter<dyn ByteSink>`,
/// maintaining infoset traversal cursors, DFDL variable state, active delimiter stacks,
/// `dfdl:outputValueCalc` caches, suspension rollback checkpoints, and validation diagnostics.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing architecture)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and lengths)
pub struct UnparserEngine<'a> {
    /// Compiled semantic schema graph guiding unparse traversal, framing, and expressions.
    ///
    /// Immutable for the lifetime of the unparse run; shared across sub-unparsers (layers,
    /// prefixed lengths, and scratch length measurements).
    pub(crate) schema: &'a SemanticSchema,
    /// Target bitstream writer receiving aligned, bit-ordered, and padded output bits.
    ///
    /// Wrapped as a trait object (`dyn ByteSink + 'a`) so both production byte sinks and
    /// in-memory `VecByteSink` scratch/prefix/layer writers share the same engine methods.
    pub(crate) writer: &'a mut BitWriter<dyn ByteSink + 'a>,
    /// Lazily cloned runtime `VariableMap` holding `dfdl:newVariableInstance` and `dfdl:setVariable` mutations.
    ///
    /// Remains `None` until the first variable write or external binding so schemas without
    /// runtime variable mutations pay zero cloning cost.
    pub(crate) active_variable_map: Option<dfdl_core::expr::variables::VariableMap>,
    /// Source `InfosetDocument` being unparsed, used for relative/absolute XPath expression evaluation.
    ///
    /// `None` before `unparse_document_with_diagnostics` or during direct arena unparsing.
    pub(crate) doc: Option<&'a InfosetDocument>,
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
    /// Pushed on entry to `unparse_element_with_index_internal` (after NVI evaluation) and
    /// popped unconditionally on exit.
    pub(crate) path_stack: Vec<UnparsePathFrame<'a>>,
    /// 1-based occurrence index (`dfdl:occursIndex()`) of the element currently being unparsed.
    ///
    /// Defaults to `1`; updated per array element inside `unparse_indexed_element_occ`.
    pub(crate) current_occurs_index: usize,
    /// `true` while unparsing an element belonging to an array (`maxOccurs > 1` or `children_count > 1`).
    ///
    /// Controls whether `dfdl:occursIndex()` reflects an array occurrence and whether path keys
    /// carry `[index]` predicates.
    pub(crate) in_array_context: bool,
    /// When `true`, suppresses `setVariable`, `newVariableInstance`, and validation side effects (used for `stopValue` trailers).
    ///
    /// Ensures synthetic `occursCountKind="stopValue"` trailer serialization never mutates
    /// user variables or emits spurious validation diagnostics.
    pub(crate) suppress_stop_value_side_effects: bool,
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
    /// Active schema term `NodeId` for lazy `dfdl:property()` lookups during expression evaluation.
    ///
    /// Saved and restored around each term/element boundary.
    pub(crate) current_term_id: Option<NodeId>,
    /// Active DFDL validation strictness (`Off`, `Limited`, or `Full`) per §9.6.
    pub(crate) validation_mode: dfdl_core::kernel::ValidationMode,
    /// Accumulated non-fatal validation errors, dropped count, and runtime warnings.
    pub(crate) diagnostics: UnparseDiagnostics,
    /// Sparse runtime overrides for dynamically computed properties on the active term.
    ///
    /// Isolated per term/element via `core::mem::take` and restored on exit.
    pub(crate) dynamic_overrides: DynamicUnparseOverrides,
    /// `true` while measuring bit length via a scratch unparser; allows fixed-width OVC fields
    /// whose forward variable/path dependencies are not yet bound to emit zero-width-accurate
    /// placeholders without polluting `ovc_values`.
    pub(crate) measuring_length: bool,
    /// Global remaining unparser suspension replay budget shared across nested sequences (`AUD-16`).
    pub(crate) suspension_replay_budget: usize,
    /// Current active sequence nesting depth for cross-sequence OVC bubbling.
    ///
    /// Incremented and decremented inside `groups.rs` sequence execution.
    pub(crate) sequence_depth: usize,
    /// Enables verbose debugging trace output on stderr when the `std` feature is active.
    pub debug_trace: bool,
    /// One-shot guard skipping the next leading prefix/infix separator during suspension replay.
    ///
    /// Saved and restored in `UnparseCheckpoint` when rolling back speculative separator writes.
    pub(crate) skip_next_leading_sep: bool,
    /// Optional context-scoped user-defined function registry for expression evaluation.
    ///
    /// Passed to expression evaluation contexts alongside built-in DFDL/XPath functions.
    pub(crate) function_registry: Option<&'a dfdl_expression::FunctionRegistry>,
    /// Optional context-scoped layer registry for DFDL layer resolution.
    ///
    /// When `Some`, `find_layer` bypasses the global layer registry for strict isolation.
    pub(crate) layer_registry: Option<&'a dfdl_core::kernel::layer::LayerRegistry>,
    /// Diagnostic switch and telemetry counters for fused fixed-binary sequence execution.
    pub(crate) fused_telemetry: FusedExecTelemetry,
    /// Active measurement-time property suppression mode for `dfdl:valueLength`.
    ///
    /// Controls `eff_length_kind`, `eff_text_pad_kind`, `eff_explicit_length_const`,
    /// and `eff_facets_*` during `measure.rs` scratch unparsing.
    pub(crate) measure_strip: MeasureStrip,
    /// Runtime resource limits enforced during unparsing (nesting depth, expression work,
    /// suspension replay budget).
    pub(crate) limits: dfdl_core::limits::ResourceLimits,
    /// Current complex-element nesting depth tracked for `limits.max_nesting_depth`.
    pub(crate) current_nesting_depth: usize,
    /// Document-relative base bit offset added when recording `unparsed_start_bits` inside
    /// isolated sub-unparsers (such as `dfdlx:layer` scratch writers) (`AUD-013`).
    pub(crate) start_bit_base_offset: usize,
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
    elem: &InfosetElement,
) -> Option<alloc::borrow::Cow<'a, str>> {
    let elem_ns = elem.name.namespace.as_ref()?;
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
        let schema = schema.as_ref();
        // Initialize all traversal stacks, undo logs, and telemetry counters to clean defaults.
        Self {
            active_variable_map: None,
            schema,
            writer,
            doc: None,
            base_path: dfdl_core::types::InfosetPath::root(),
            current_path: dfdl_core::types::InfosetPath::root(),
            path_stack: Vec::new(),
            current_occurs_index: 1,
            in_array_context: false,
            suppress_stop_value_side_effects: false,
            child_cursor: 0,
            active_delimiters: Vec::new(),
            current_namespaces: &[],
            ovc_values: crate::suspensions::UndoMap::new(),
            unparsed_start_bits: alloc::collections::BTreeMap::new(),
            raw_stop_bytes_override: None,
            content_length_cache: core::cell::RefCell::new(alloc::collections::BTreeMap::new()),
            current_term_id: None,
            validation_mode: dfdl_core::kernel::ValidationMode::Off,
            diagnostics: UnparseDiagnostics::default(),
            dynamic_overrides: DynamicUnparseOverrides::default(),
            measuring_length: false,
            suspension_replay_budget: dfdl_core::limits::ResourceLimits::default()
                .max_suspension_replays,
            sequence_depth: 0,
            debug_trace: false,
            skip_next_leading_sep: false,
            function_registry: None,
            layer_registry: None,
            fused_telemetry: FusedExecTelemetry::default(),
            measure_strip: MeasureStrip::None,
            limits: dfdl_core::limits::ResourceLimits::default(),
            current_nesting_depth: 0,
            start_bit_base_offset: 0,
        }
    }

    /// Configures runtime safety limits enforced by this unparser engine (builder form).
    ///
    /// Mirrors `ParserEngine::with_limits` for nesting depth, expression work, and
    /// suspension replay bounds.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: dfdl_core::limits::ResourceLimits) -> Self {
        self.suspension_replay_budget = limits.max_suspension_replays;
        self.limits = limits;
        self
    }

    /// Replaces the runtime safety limits enforced by this unparser engine in place.
    #[inline]
    pub fn set_limits(&mut self, limits: dfdl_core::limits::ResourceLimits) {
        self.suspension_replay_budget = limits.max_suspension_replays;
        self.limits = limits;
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
        self.fused_telemetry.force_general_exec = force;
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
        (self.fused_telemetry.hits, self.fused_telemetry.fallbacks)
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
        self.function_registry = Some(registry);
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
        self.layer_registry = Some(registry);
        self
    }

    /// Resolves a DFDL layer implementation by `name`.
    ///
    /// Consults `self.layer_registry` exclusively when attached; otherwise falls back to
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
        match self.layer_registry {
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
        for (seg, ns, idx) in &self.path_stack {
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
        for (seg, ns, idx) in &self.path_stack {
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
        for (seg, ns, idx) in &self.path_stack {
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
        &self.diagnostics.warnings
    }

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
        match self.measure_strip {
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
        match self.measure_strip {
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
        match self.measure_strip {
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
        match self.measure_strip {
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
        match self.measure_strip {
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
        prop_name: &'static str,
        static_val: Option<&'p str>,
    ) -> DFDLResult<Option<alloc::borrow::Cow<'p, str>>> {
        let origin = ExprOrigin::DynamicProperty(prop_name);
        if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
            let schema = self.schema;
            // Construct expression context only requesting full `current_path` if the AST uses it.
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, origin);
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            return Ok(Some(alloc::borrow::Cow::Owned(value_into_string(val))));
        }
        // Static literal property: zero-copy borrow.
        Ok(static_val.map(alloc::borrow::Cow::Borrowed))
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
    fn has_value_independent_bit_width(
        &self,
        term: &SemanticTerm,
        eff_enc: &dfdl_core::encoding::EncodingKind,
    ) -> bool {
        // Check `lengthKind="explicit"` with a statically known constant length.
        if self.eff_length_kind(term) == LengthKind::Explicit
            && self.eff_explicit_length_const(term).is_some()
        {
            // Variable-width character encodings (UTF-8 or variable UTF-16) vary byte length per code point.
            if term.framing.length_units == LengthUnits::Characters
                && (eff_enc.is_variable_width()
                    || (eff_enc.is_utf16() && term.framing.utf16_width == Utf16Width::Variable))
            {
                return false;
            }
            if let Some(st) = term.simple_type() {
                // `xs:hexBinary` with `lengthUnits="characters"` is disallowed/value-dependent.
                if st == dfdl_core::infoset::DfdlSimpleType::HexBinary
                    && term.framing.length_units == LengthUnits::Characters
                {
                    return false;
                }
                // Calendar text formats and ICU `textNumberPattern` formats can change output width by value.
                if term.framing.representation == Representation::Text
                    && (matches!(
                        st,
                        dfdl_core::infoset::DfdlSimpleType::Date
                            | dfdl_core::infoset::DfdlSimpleType::Time
                            | dfdl_core::infoset::DfdlSimpleType::DateTime
                    ) || term
                        .text_format(self.schema)
                        .and_then(|tf| tf.text_number_pattern.as_deref())
                        .is_some())
                {
                    return false;
                }
            }
            return true;
        }
        // Check `lengthKind="implicit"` binary primitives with fixed IEEE-754 / two's-complement bit widths.
        if self.eff_length_kind(term) == LengthKind::Implicit
            && term.framing.representation == Representation::Binary
        {
            // Only fixed-width binary scalars (1-bit/byte-aligned bool, 8/16/32/64-bit ints,
            // 32/64-bit IEEE-754 floats) have value-independent lengths; variable binary decimals,
            // packed/BCD numbers, and strings/hexBinary are excluded.
            if let Some(st) = term.simple_type() {
                return matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Boolean
                        | dfdl_core::infoset::DfdlSimpleType::Byte
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedByte
                        | dfdl_core::infoset::DfdlSimpleType::Short
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                        | dfdl_core::infoset::DfdlSimpleType::Int
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                        | dfdl_core::infoset::DfdlSimpleType::Long
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                        | dfdl_core::infoset::DfdlSimpleType::Float
                        | dfdl_core::infoset::DfdlSimpleType::Double
                );
            }
        }
        // All other combinations (Delimited, Prefixed, Pattern, Complex, etc.) depend on value/content.
        false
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
    /// Borrowed `&EncodingKind` from `dynamic_overrides` if active, else from `self.schema`.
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
            .unwrap_or_else(|| self.schema.encoding(term.framing.encoding_id))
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
        // Fast bailout when the compiled schema uses no dynamic encoding or byteOrder.
        if !self
            .schema
            .capabilities()
            .has_dynamic_bo_enc_or_unsignaled_utf()
        {
            return Ok(());
        }
        // Step 1: Evaluate dynamic `dfdl:encoding` expression if present.
        let enc_origin = ExprOrigin::DynamicProperty("encoding");
        let schema = self.schema;
        let dyn_encoding_opt = if let Some(ast) = schema.term_expr_ast(term.id, enc_origin) {
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, enc_origin);
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            Some(value_into_string(val))
        } else {
            None
        };
        // Step 2: Evaluate dynamic `dfdl:byteOrder` only when needed by binary codecs
        // or inherited prefixed lengths (per GFD-R-P.240 §11, byteOrder never affects text).
        let bo_origin = ExprOrigin::DynamicProperty("byteOrder");
        let bo_ast = schema.term_expr_ast(term.id, bo_origin);
        let should_eval_bo =
            bo_ast.is_some() && (reads_byte_order || term.prefixed_inherits_byte_order(schema));
        if should_eval_bo {
            if let Some(ast) = bo_ast {
                let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                ctx.in_scope_namespaces = schema.term_origin_namespaces(term.id, bo_origin);
                let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
                // Parse `"bigEndian"` or `"littleEndian"` from evaluated expression result.
                let bo = dfdl_core::properties::parse_byte_order(&alloc::format!("{}", val))?;
                // DFDL §11.3: `bitOrder="leastSignificantBitFirst"` forbids `byteOrder="bigEndian"`.
                if term.framing.bit_order
                    == dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst
                    && bo == dfdl_core::io::traits::ByteOrder::BigEndian
                {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::RuntimeSde,
                        "Runtime Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
                    ));
                }
                self.dynamic_overrides.byte_order = Some(bo);
            }
        }
        // Step 3: Resolve dynamic encoding and re-encode `fillByte`.
        if let Some(dyn_encoding) = dyn_encoding_opt {
            // Map canonical/IANA encoding name to `EncodingKind` (byteOrder ignored per GFD-R-P.240 §11).
            let parsed_kind = dfdl_core::encoding::EncodingKind::parse_name(&dyn_encoding)
                .map_err(|_| {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Unsupported encoding: {}",
                        dyn_encoding
                    );
                    DFDLError::sde(dfdl_core::SdeKind::RuntimeSde, &msg)
                })?;
            // DFDL §11.1: Sub-byte encodings (e.g. 7-bit ASCII) must be static literals, not expressions.
            if parsed_kind.is_sub_byte() {
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
                    dyn_encoding
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg));
            }
            // Re-encode non-raw character `fillByte` in the dynamically selected encoding
            // and verify it maps to exactly one byte.
            if let Some(fb) = self
                .schema
                .term_property_introspection(term.id)
                .and_then(|pi| pi.fill_byte_raw.as_deref())
            {
                // Raw byte entities (`%#rXX;`) specify an exact octet independent of character encoding.
                let is_raw =
                    fb.starts_with("%#r") && fb.ends_with(';') && fb.matches(';').count() == 1;
                if !is_raw {
                    let decoded =
                        dfdl_core::properties::entities::decode_dfdl_character_entities(fb);
                    // Only single-character `fillByte` literals require encoding validation/re-encoding.
                    if decoded.chars().count() == 1 {
                        // Ensure the character exists in the target encoding's repertoire.
                        if let Some(unmapped) =
                            dfdl_core::encoding::find_unmappable_char(&decoded, parsed_kind)
                        {
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: fillByte character '{}' is not representable in encoding '{}'",
                                unmapped, parsed_kind
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::RuntimeSde, &msg));
                        }
                        let encoded =
                            dfdl_core::encoding::try_encode_text_string(&decoded, parsed_kind)?;
                        // DFDL §12.1: A character-based `fillByte` must encode to a single byte.
                        if encoded.len() != 1 {
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: fillByte property must be a single-byte character for encoding '{}', but '{}' takes {} bytes",
                                parsed_kind, decoded, encoded.len()
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::RuntimeSde, &msg));
                        }
                        if let Some(&b) = encoded.first() {
                            self.dynamic_overrides.fill_byte = Some(b);
                        }
                    }
                }
            }
            self.dynamic_overrides.encoding = Some(parsed_kind);
        }
        // Per GFD-R-P.240 §11 (pp. 79–80), `dfdl:byteOrder` never changes text encoding endianness.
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
            fill_byte_value_sir(self.schema, term)
        }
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
        self.active_variable_map.as_ref()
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
        self.active_variable_map
            .get_or_insert_with(|| self.schema.instantiate_variable_map())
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
        self.validation_mode = mode;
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
                .active_variable_map
                .as_ref()
                .map(dfdl_core::expr::variables::VariableMap::checkpoint),
            // UndoMap checkpoint for `ovc_values`.
            ovc_cp: self.ovc_values.checkpoint(),
            // Vector lengths suffice because diagnostics are strictly append-only.
            val_err_len: self.diagnostics.errors.len(),
            warn_len: self.diagnostics.warnings.len(),
            skip_next_leading_sep: self.skip_next_leading_sep,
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
            self.skip_next_leading_sep = cp.skip_next_leading_sep;
        }
        // Roll back variable map mutations only if a cloned map and checkpoint both exist.
        if let (Some(ref mut vm), Some(vcp)) = (&mut self.active_variable_map, cp.vmap_cp) {
            vm.rollback(vcp);
        }
        self.ovc_values.rollback(cp.ovc_cp);
        // Truncate any diagnostics emitted during the aborted speculative pass.
        self.diagnostics.errors.truncate(cp.val_err_len);
        self.diagnostics.warnings.truncate(cp.warn_len);
        Ok(())
    }

    /// Returns a slice of non-fatal validation errors collected during unparsing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation diagnostics)
    #[inline]
    pub fn validation_errors(&self) -> &[DFDLError] {
        &self.diagnostics.errors
    }

    /// Returns the number of validation diagnostics dropped due to buffer allocation failure.
    ///
    /// Non-zero only when an OOM / capacity limit prevented pushing onto `validation_errors`
    /// inside `#![no_std]` + `alloc`.
    #[inline]
    #[must_use]
    pub const fn validation_errors_dropped(&self) -> usize {
        self.diagnostics.errors_dropped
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
        // Bind document and reset path/cursor state to the document root.
        self.doc = Some(doc);
        self.current_path = dfdl_core::types::InfosetPath::root();
        self.path_stack.clear();
        self.child_cursor = 0;
        let root_term_id = self.schema.root_element_id();
        // A valid infoset document must contain a root element node.
        let root_elem = doc.root.as_ref().ok_or_else(|| {
            DFDLError::unparse_static(
                dfdl_core::UnparseKind::General,
                "Cannot unparse an empty InfosetDocument with no root element",
            )
        })?;
        // Resolve the compiled schema root element declaration.
        let root_term = self.schema.semantic_term(root_term_id).ok_or_else(|| {
            DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        // Enforce strict root QName match between compiled schema root and infoset root.
        if root_term.name.local_name != root_elem.name.local_name
            || root_term.name.namespace != root_elem.name.namespace
        {
            // Render Clark-notation `{uri}local` QNames for diagnostic clarity.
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
                expected_qname,
                received_qname
            );
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::MissingInfosetElement,
                &msg,
            ));
        }

        // Seed root namespace bindings before entering root element unparsing.
        let root_ns = self.schema.term_namespaces(root_term_id);
        if !root_ns.is_empty() {
            self.current_namespaces = root_ns;
        }

        self.unparse_element(root_term_id, root_elem)?;
        // Record total payload bits before flushing partial final byte padding.
        let written_bits = self.writer.position().0;
        self.writer.flush()?;

        // Drain validation diagnostics only when validation was enabled.
        let val_errs = if self.validation_mode != dfdl_core::kernel::ValidationMode::Off {
            core::mem::take(&mut self.diagnostics.errors)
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
    pub fn unparse_document(&mut self, doc: &'a InfosetDocument) -> DFDLResult<()> {
        let (_, mut val_errs) = self.unparse_document_with_diagnostics(doc)?;
        // Surface the earliest validation failure when caller requested strict error return.
        if !val_errs.is_empty() {
            let first_val_err = val_errs.remove(0);
            return Err(first_val_err);
        }
        Ok(())
    }

    /// Dispatches unparsing of any schema term (`Element`, `Sequence`, `Choice`, or `GroupRef`),
    /// saving and restoring `current_namespaces`, `current_term_id`, and `dynamic_overrides`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the term to unparse.
    /// * `parent_elem` - Enclosing complex `InfosetElement` whose `children` are consumed.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the term and its model-group framing have finished unparsing.
    ///
    /// # Errors
    ///
    /// Propagates any schema definition or unparse error from `unparse_term_internal`.
    pub(crate) fn unparse_term(
        &mut self,
        term_id: NodeId,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        // Save enclosing scope metadata so child terms never pollute sibling evaluations.
        let prev_ns = self.current_namespaces;
        let prev_term_id = self.current_term_id;
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_term_internal(term_id, parent_elem);
        // Always restore parent scope state even on error so suspension/choice probing stays clean.
        self.dynamic_overrides = prev_overrides;
        self.current_term_id = prev_term_id;
        self.current_namespaces = prev_ns;
        res
    }

    /// Internal term unparser executed after `unparse_term` has isolated dynamic state.
    ///
    /// For non-element terms (`Sequence`, `Choice`, `GroupRef`), scopes `dfdl:newVariableInstance`
    /// and `dfdl:setVariable`, evaluates dynamic `byteOrder`/`encoding`, applies left framing
    /// and initiator, dispatches by `SemanticTermKind`, and applies right framing (terminator,
    /// `trailingSkip`, and `bitOrder` restoration). Element terms delegate framing and NVI
    /// per-occurrence inside `unparse_element_with_index_internal`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the compiled `SemanticTerm`.
    /// * `parent_elem` - Enclosing `InfosetElement` providing child elements.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the term body and right framing succeed.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `term_id` is absent from `self.schema`,
    /// or propagates framing, delimiter, variable, and child unparse errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and skip framing)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence and group references)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice)
    pub(crate) fn unparse_term_internal(
        &mut self,
        term_id: NodeId,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let term = self.schema.semantic_term(term_id).ok_or_else(|| {
            DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        self.current_term_id = Some(term_id);

        // Inherit enclosing namespaces if this term introduces none of its own.
        let term_ns = self.schema.term_namespaces(term_id);
        if !term_ns.is_empty() {
            self.current_namespaces = term_ns;
        }

        let is_element = term.is_element();

        // Elements scope NVI per occurrence inside unparse_element_with_index_internal so
        // root unparse and sequence element members run NVI cleanly per occurrence.
        let has_nvi = !is_element && term.stmt_flags.has_new_variable_instances();
        if has_nvi {
            self.execute_new_variable_instances(term)?;
        }

        let framing = &term.framing;

        // Run body in an inner closure so NVI pops reliably on both Ok and Err paths.
        let is_root_choice =
            self.sequence_depth == 0 && matches!(&term.kind, SemanticTermKind::Choice(_));
        let outer_res: DFDLResult<()> = (|| {
            // Capture enclosing bit order for byte-aligned restoration upon model-group exit.
            let outer_saved_bit_order = self.writer.bit_order();
            if !is_element {
                // Non-element model groups execute `setVariable`, dynamic properties, and left framing once.
                if term.stmt_flags.has_set_variables() {
                    self.execute_set_variables(term)?;
                }
                self.evaluate_unparse_dynamic_bo_enc(term, false)?;
                // Switch bit order proactively only when already on a byte boundary; otherwise `apply_left_framing` pads first.
                if framing.bit_order != outer_saved_bit_order
                    && self.writer.position().0.checked_rem(8) == Some(0)
                {
                    self.writer.set_bit_order(framing.bit_order);
                }
                self.apply_left_framing(framing, term)?;
                if !is_root_choice {
                    self.emit_term_delimiter(term, "initiator", framing.initiator)?;
                }
            }

            // Dispatch term body according to its compiled semantic kind.
            let res = match &term.kind {
                SemanticTermKind::SimpleElement { .. }
                | SemanticTermKind::ComplexElement { .. } => {
                    self.unparse_element_term_fallback(term, term_id, parent_elem)
                }
                SemanticTermKind::Sequence(seq) => {
                    // Layered sequences buffer and transform their serialized payload via `Layer`.
                    if let Some(layer_name) = term
                        .extended_framing(self.schema)
                        .and_then(|fe| fe.layer.as_deref())
                    {
                        self.unparse_layered_sequence_term(term, seq, parent_elem, layer_name)
                    } else {
                        self.unparse_sequence_body(term, seq, parent_elem)
                    }
                }
                SemanticTermKind::Choice(choice) => {
                    if is_root_choice {
                        self.unparse_choice_with_suspensions(
                            term,
                            choice,
                            parent_elem,
                            outer_saved_bit_order,
                        )
                    } else {
                        self.unparse_choice_term(term, choice, parent_elem)
                    }
                }
                SemanticTermKind::GroupRef(gref) => {
                    self.unparse_group_ref_term(term, gref.immediate_target, parent_elem)
                }
            };

            // Emit terminator/trailingSkip for model groups only when body succeeded.
            if res.is_ok() && !is_element && !is_root_choice {
                self.apply_right_framing(framing, term, true, outer_saved_bit_order)?;
            }
            res
        })();

        // Pop model-group NVI bindings regardless of body success or failure.
        if has_nvi {
            self.pop_new_variable_instances(term);
        }

        outer_res
    }

    /// Applies DFDL left framing before a term's initiator: `leadingSkip`, `alignment`, and `bitOrder`.
    ///
    /// Writes `leading_skip_bits` of `fillByte`, pads to the next `alignment` boundary, and
    /// verifies/transitions `self.writer` to `framing.bit_order` (§12.1).
    ///
    /// # Arguments
    ///
    /// * `framing` - Compiled `FramingPlan` specifying skip, alignment, and bit order.
    /// * `term` - Active `SemanticTerm` used to resolve effective `fillByte`.
    ///
    /// # Errors
    ///
    /// Fails if bit-order transition is attempted at a non-byte-aligned position or writer I/O fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment, `leadingSkip`, and `fillByte`)
    fn apply_left_framing(&mut self, framing: &FramingPlan, term: &SemanticTerm) -> DFDLResult<()> {
        // 1. Emit `leadingSkip` fill bits first (in current bit order).
        if framing.leading_skip_bits > 0 {
            let fill = self.eff_fill_byte_value(term)?;
            write_fill_padding(self.writer, fill, framing.leading_skip_bits)?;
        }
        // 2. Pad to `dfdl:alignment` boundary relative to stream start.
        let pad = framing.alignment_pad_bits(self.writer.position().0);
        if pad > 0 {
            let fill = self.eff_fill_byte_value(term)?;
            write_fill_padding(self.writer, fill, pad)?;
        }
        // 3. Enforce byte-aligned transition to `framing.bit_order`.
        self.ensure_bit_order(framing.bit_order)
    }

    /// Applies DFDL right framing after a term's content: optional `terminator`, `trailingSkip`,
    /// and restoring `saved_bit_order` if the writer ends on a byte boundary.
    ///
    /// # Arguments
    ///
    /// * `framing` - Compiled `FramingPlan` for the term.
    /// * `term` - Active `SemanticTerm` used for terminator and `fillByte` resolution.
    /// * `emit_terminator` - Whether `framing.terminator` should be emitted (controlled by
    ///   `emptyValueDelimiterPolicy` / `nilValueDelimiterPolicy` on elements).
    /// * `saved_bit_order` - Enclosing `BitOrder` to restore when byte-aligned upon exit.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`trailingSkip`)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`terminator`)
    pub(crate) fn apply_right_framing(
        &mut self,
        framing: &FramingPlan,
        term: &SemanticTerm,
        emit_terminator: bool,
        saved_bit_order: dfdl_core::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        // 1. Emit terminator if policy permits and term declares one.
        if emit_terminator && !framing.terminator.is_none() {
            self.emit_term_delimiter(term, "terminator", framing.terminator)?;
        }
        // 2. Emit `trailingSkip` fill bits using this term's `bitOrder` and `fillByte`.
        if framing.trailing_skip_bits > 0 {
            self.ensure_bit_order(framing.bit_order)?;
            let fill = self.eff_fill_byte_value(term)?;
            write_fill_padding(self.writer, fill, framing.trailing_skip_bits)?;
        }
        // 3. Restore enclosing bitOrder only when finishing on a byte boundary (§11.3).
        if self.writer.bit_order() != saved_bit_order
            && self.writer.position().0.checked_rem(8) == Some(0)
        {
            self.writer.set_bit_order(saved_bit_order);
        }
        Ok(())
    }

    /// Unparses a single occurrence of an element while scoping `current_occurs_index` and
    /// `in_array_context` for array elements (`is_array = true`).
    ///
    /// Preserves the caller's `current_occurs_index` and `in_array_context` across the call
    /// so nested child elements or sibling expressions observe accurate array indices.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element declaration.
    /// * `elem` - Infoset element occurrence (real or synthesized default/nil/hidden) to unparse.
    /// * `occ` - 0-based occurrence index; converted to 1-based `dfdl:occursIndex()` when `is_array`.
    /// * `is_array` - `true` when the element declaration allows or contains multiple occurrences.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by `unparse_element_with_index` after restoring
    /// `current_occurs_index` and `in_array_context`.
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
            // DFDL / XPath occurrence indices are 1-based.
            let oi = occ.saturating_add(1);
            self.current_occurs_index = oi;
            self.in_array_context = true;
            Some(oi)
        } else {
            // Scalar elements leave `occurs_index = None` so path keys omit `[1]`.
            None
        };
        let res = self.unparse_element_with_index(term_id, elem, occurs_idx);
        // Restore enclosing array context regardless of element outcome.
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        res
    }

    /// Unparses all occurrences of an element declaration within `parent_elem`, handling
    /// absent/default/hidden/OVC/stopValue synthesis and occurrence-count validation.
    ///
    /// Consumes matching consecutive child elements from `parent_elem.children` starting at
    /// `self.child_cursor`, enforces `minOccurs`/`maxOccurs` rules per `dfdl:occursCountKind`,
    /// synthesizes missing default, nil, hidden, or `outputValueCalc` occurrences up to
    /// `minOccurs`, and emits the trailing `dfdl:occursStopValue` for `StopValue` arrays.
    ///
    /// # Arguments
    ///
    /// * `term` - Compiled element `SemanticTerm`.
    /// * `term_id` - `NodeId` of `term`.
    /// * `parent_elem` - Enclosing `InfosetElement` holding child occurrences.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all present and synthesized occurrences (and any `stopValue` trailer)
    /// have been unparsed.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if required occurrences are missing without a default/nil/OVC
    /// fallback, if `children_count > maxOccurs` (for non-`Parsed`/`StopValue`/`Expression` kinds),
    /// or if a required hidden simple element cannot be synthesized.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Defaulting missing elements on unparse)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Hidden groups)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `dfdl:occursCountKind`)
    fn unparse_element_term_fallback(
        &mut self,
        term: &SemanticTerm,
        term_id: NodeId,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        // Extract occurrence metadata and calculation flags from the compiled element term.
        let occ = term.occurrence();
        let occurs_count_kind = occ.map(|o| o.occurs_count_kind).unwrap_or_default();
        let use_nil_for_default = occ.is_some_and(|o| o.use_nil_for_default);
        let has_ivc = self.has_ivc(term);
        let has_ovc = self.has_ovc(term);

        let max_occurs = term.max_occurs();
        let min_occurs = term.min_occurs();
        let is_nillable = term.is_nillable();
        let is_simple = term.simple_type().is_some();
        let is_stop_value = occurs_count_kind == OccursCountKind::StopValue;
        // For `occursCountKind="parsed"` with `maxOccurs=1`, cap the scan at 1 child so
        // an adjacent same-named sibling branch does not get greedily absorbed.
        let cap_for_branch =
            if occurs_count_kind == OccursCountKind::Parsed && max_occurs == Some(1) {
                Some(1)
            } else {
                None
            };
        // Identify the contiguous slice `[c_start..c_end)` of matching child elements in `parent_elem`.
        let (c_start, c_end) =
            self.find_child_elements_range_capped(parent_elem, term_id, cap_for_branch);
        let children_count = c_end.saturating_sub(c_start);
        // Treat element as an array when multiple children exist or schema `maxOccurs` > 1 (or unbounded).
        let is_array =
            children_count > 1 || max_occurs.is_none() || max_occurs.is_some_and(|m| m > 1);
        let eff_default = term.effective_default_value();

        // Branch A: Zero matching occurrences present in the infoset.
        if children_count == 0 {
            if has_ivc {
                // DFDL §17.1: Absent inputValueCalc elements produce no physical representation.
                return Ok(());
            }
            if term.framing.is_hidden {
                // Hidden groups are absent from the infoset by design; synthesize at least `minOccurs`
                // (or 1 for hidden OVC fields even when `minOccurs == 0` so OVC still writes).
                let emit_count = if has_ovc {
                    min_occurs.max(1)
                } else {
                    min_occurs
                };
                for occ in 0..emit_count {
                    // Priority order for hidden element synthesis:
                    // 1. Nil when nillable + !OVC + useNilForDefault
                    // 2. XSD default/fixed value
                    // 3. Error for required simple element lacking default/OVC
                    // 4. Empty complex element (children will be recursively synthesized)
                    let dummy_elem = if is_nillable && !has_ovc && use_nil_for_default {
                        InfosetElement::simple(term.name.clone(), ElementState::Nil)
                            .with_hidden(true)
                    } else if let Some(def_val) = eff_default {
                        InfosetElement::simple(
                            term.name.clone(),
                            ElementState::Value(def_val.clone()),
                        )
                        .with_hidden(true)
                    } else if !has_ovc && is_simple {
                        let msg = alloc::format!(
                            "Unparse Error: Required hidden simple element '{}' has no default value, outputValueCalc, or nillable useNilForDefault",
                            term.name.local_name
                        );
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::NilMismatch,
                            &msg,
                        ));
                    } else {
                        InfosetElement::complex(term.name.clone()).with_hidden(true)
                    };
                    // Record synthesized non-OVC hidden defaults so sibling expressions can reference them
                    // (OVC hidden elements record their computed value inside `unparse_ovc_element_content`).
                    if let ElementState::Value(ref def_val) = dummy_elem.state {
                        if !has_ovc {
                            self.record_synth_hidden_value(&term.name, occ, is_array, def_val)?;
                        }
                    }
                    self.unparse_indexed_element_occ(term_id, &dummy_elem, occ, is_array)?;
                }
            } else if has_ovc {
                // Synthesize `minOccurs` occurrences for absent OVC elements; OVC value resolves during unparse.
                for occ in 0..min_occurs {
                    let dummy_elem = if let Some(def_val) = eff_default {
                        InfosetElement::simple(
                            term.name.clone(),
                            ElementState::Value(def_val.clone()),
                        )
                    } else {
                        InfosetElement::complex(term.name.clone())
                    };
                    self.unparse_indexed_element_occ(term_id, &dummy_elem, occ, is_array)?;
                }
            } else if is_stop_value {
                // StopValue array with 0 elements still emits its terminating stopValue and validates underflow.
                self.push_occurs_underflow_validation(term, 0);
                self.emit_direct_stop_value(term_id)?;
            } else if min_occurs > 0
                && !matches!(
                    occurs_count_kind,
                    OccursCountKind::Parsed | OccursCountKind::Expression
                )
                && is_nillable
                && use_nil_for_default
            {
                // DFDL §9.4.3: Nillable required element with `useNilForDefault="true"` synthesizes Nil.
                let dummy_nil = InfosetElement::simple(term.name.clone(), ElementState::Nil);
                for occ in 0..min_occurs {
                    self.unparse_indexed_element_occ(term_id, &dummy_nil, occ, is_array)?;
                }
            } else if min_occurs > 0
                && !matches!(
                    occurs_count_kind,
                    OccursCountKind::Parsed | OccursCountKind::Expression
                )
                && eff_default.is_some()
            {
                // DFDL §9.4.3: Synthesize `minOccurs` copies of the XSD `default`/`fixed` value.
                if let Some(def_val) = eff_default {
                    let dummy_def = InfosetElement::simple(
                        term.name.clone(),
                        ElementState::Value(def_val.clone()),
                    );
                    for occ in 0..min_occurs {
                        self.unparse_indexed_element_occ(term_id, &dummy_def, occ, is_array)?;
                    }
                }
            } else if min_occurs > 0
                && !matches!(
                    occurs_count_kind,
                    OccursCountKind::Parsed | OccursCountKind::Expression
                )
                && self.element_can_default_complex(term)
            {
                // Synthesize defaultable complex elements (e.g., all children optional or defaultable).
                let dummy_complex = InfosetElement::complex(term.name.clone());
                for occ in 0..min_occurs {
                    self.unparse_indexed_element_occ(term_id, &dummy_complex, occ, is_array)?;
                }
            } else if min_occurs > 0
                && (eff_default.is_none() || occurs_count_kind == OccursCountKind::Expression)
                && occurs_count_kind != OccursCountKind::Parsed
            {
                // Required element missing from infoset with no default strategy: emit mismatch or end-of-parent error.
                let needed = min_occurs.saturating_sub(children_count);
                // If another sibling element sits at `child_cursor`, report the unexpected element start.
                if let Some(child_node) = parent_elem.children.get(self.child_cursor) {
                    let received = match child_node {
                        InfosetNode::Element(e) => e.name.clark_notation(),
                    };
                    return Err(DFDLError::unparse(dfdl_core::UnparseKind::MissingInfosetElement,
                        &alloc::format!(
                            "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                            term.name.clark_notation(), needed, received
                        ),
                    ));
                }
                // Otherwise the parent element ended prematurely before `minOccurs` could be satisfied.
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::MinOccursViolation,
                    &alloc::format!(
                        "Unparse Error: Required element '{}' (minOccurs={}) missing from infoset: Expected element start event for '{}', Expected {} additional, received element end event / received array end event for '{}'",
                        term.name.clark_notation(),
                        min_occurs,
                        term.name.clark_notation(),
                        needed,
                        parent_elem.name.clark_notation()
                    ),
                ));
            } else if occurs_count_kind == OccursCountKind::Parsed && min_occurs > 0 {
                // `occursCountKind="parsed"` allows 0 occurrences at runtime, recording validation if enabled.
                self.push_occurs_underflow_validation(term, 0);
            }
            return Ok(());
        }

        // Branch B: One or more matching occurrences exist; check min/max bounds per `occursCountKind`.
        let can_use_nil_default = is_nillable && use_nil_for_default;
        let can_default_complex = self.element_can_default_complex(term);
        if !matches!(
            occurs_count_kind,
            OccursCountKind::Parsed | OccursCountKind::StopValue
        ) {
            let is_expr_ock = occurs_count_kind == OccursCountKind::Expression;
            // Fixed/Implicit arrays fail with an Unparse Error on underflow unless missing occurrences can be defaulted.
            if !is_expr_ock
                && children_count < min_occurs
                && eff_default.is_none()
                && !can_use_nil_default
                && !can_default_complex
                && !has_ovc
            {
                let needed = min_occurs.saturating_sub(children_count);
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::NilMismatch,
                    &alloc::format!(
                        "Unparse Error: Expected at least {} occurrence(s) of element '{}' (Expected element start event for '{}', Expected {} additional, received array end event / received element end event for '{}'), but found {}",
                        min_occurs,
                        term.name.local_name,
                        term.name.clark_notation(),
                        needed,
                        parent_elem.name.clark_notation(),
                        children_count
                    ),
                ));
            }
            if is_expr_ock {
                // `occursCountKind="expression"` treats min/maxOccurs as validation facets only.
                self.record_occurs_bounds_validation(term, children_count);
            } else if let Some(max) = max_occurs {
                // Exceeding `maxOccurs` on Fixed/Implicit arrays is an unrecoverable Unparse Error.
                if children_count > max {
                    return Err(DFDLError::unparse(dfdl_core::UnparseKind::MissingInfosetElement,
                        &alloc::format!(
                            "Unparse Error: Expected array end event for '{}' (or expected element end for '{}'), received element start event for '{}' (found {} occurrences exceeding maxOccurs {})",
                            term.name.local_name,
                            parent_elem.name.clark_notation(),
                            term.name.clark_notation(),
                            children_count,
                            max
                        ),
                    ));
                }
            }
        } else {
            // `Parsed` and `StopValue` enforce minOccurs/maxOccurs only as validation diagnostics.
            self.record_occurs_bounds_validation(term, children_count);
        }
        // Serialize each present occurrence with its 0-based (mapped to 1-based) index.
        if let Some(children_slice) = parent_elem.children.get(c_start..c_end) {
            for (idx, child_node) in children_slice.iter().enumerate() {
                let InfosetNode::Element(ref child_elem) = child_node;
                self.unparse_indexed_element_occ(term_id, child_elem, idx, is_array)?;
            }
        }
        // Pad remaining `[children_count .. min_occurs]` occurrences using default/nil/OVC synthesis when permitted.
        if children_count < min_occurs
            && !matches!(
                occurs_count_kind,
                OccursCountKind::Parsed | OccursCountKind::StopValue | OccursCountKind::Expression
            )
        {
            // Select synthesis template in priority order: OVC -> nil default -> scalar default -> complex default.
            let synth_elem_template = if has_ovc {
                eff_default
                    .map(|dv| {
                        InfosetElement::simple(term.name.clone(), ElementState::Value(dv.clone()))
                    })
                    .or_else(|| {
                        Some(InfosetElement::simple(
                            term.name.clone(),
                            ElementState::NoValue,
                        ))
                    })
            } else if can_use_nil_default {
                Some(InfosetElement::simple(term.name.clone(), ElementState::Nil))
            } else if let Some(def_val) = eff_default {
                Some(InfosetElement::simple(
                    term.name.clone(),
                    ElementState::Value(def_val.clone()),
                ))
            } else if can_default_complex {
                Some(InfosetElement::complex(term.name.clone()))
            } else {
                None
            };
            if let Some(dummy) = synth_elem_template {
                for occ in children_count..min_occurs {
                    self.unparse_indexed_element_occ(term_id, &dummy, occ, is_array)?;
                }
            }
        }
        // Terminate `occursCountKind="stopValue"` arrays with the schema's first stopValue token.
        if is_stop_value {
            self.emit_direct_stop_value(term_id)?;
        }
        Ok(())
    }

    /// Records a `DFDLErrorKind::Validation` diagnostic when `validation_mode != Off` and
    /// `count < term.min_occurs()`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` providing `minOccurs`.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Occurrence facets)
    fn push_occurs_underflow_validation(&mut self, term: &SemanticTerm, count: usize) {
        let min_occurs = term.min_occurs();
        if self.validation_mode != dfdl_core::kernel::ValidationMode::Off && count < min_occurs {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                term.name.local_name,
                count,
                min_occurs
            );
            self.diagnostics.push_error(DFDLError::validation(
                dfdl_core::ValidationKind::MinOccurs,
                &msg,
            ));
        }
    }

    /// Records both underflow (`< minOccurs`) and overflow (`> maxOccurs`) validation diagnostics
    /// when `validation_mode != ValidationMode::Off`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` providing `minOccurs` and optional `maxOccurs`.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    fn record_occurs_bounds_validation(&mut self, term: &SemanticTerm, count: usize) {
        if self.validation_mode == dfdl_core::kernel::ValidationMode::Off {
            return;
        }
        self.push_occurs_underflow_validation(term, count);
        if let Some(max) = term.max_occurs() {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    term.name.local_name,
                    count,
                    max
                );
                self.diagnostics.push_error(DFDLError::validation(
                    dfdl_core::ValidationKind::MinOccurs,
                    &msg,
                ));
            }
        }
    }

    /// Unparses a sequence decorated with `dfdlx:layer` by serializing its body into an
    /// isolated byte buffer, invoking `Layer::unparse_transform`, and writing the transformed
    /// bytes to `self.writer`.
    ///
    /// Preserves and merges `child_cursor`, `active_variable_map`, `ovc_values`,
    /// `unparsed_start_bits`, `validation_errors`, and `warnings` across the sub-unparser.
    ///
    /// # Arguments
    ///
    /// * `term` - Sequence `SemanticTerm` carrying the `dfdlx:layer` property.
    /// * `seq` - Compiled `SequencePlan` for the sequence body.
    /// * `parent_elem` - Enclosing `InfosetElement`.
    /// * `layer_name` - Registered layer identifier.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `layer_name` is unregistered, or
    /// propagates sequence unparsing / layer transform / writer errors.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    fn unparse_layered_sequence_term(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        parent_elem: &InfosetElement,
        layer_name: &str,
    ) -> DFDLResult<()> {
        let Some(layer) = self.find_layer(layer_name) else {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::General,
                &alloc::format!(
                    "Schema Definition Error: Layer '{}' is not registered",
                    layer_name
                ),
            ));
        };
        // Spin up a sub-writer and sub-unparser backed by an in-memory `VecByteSink`.
        let sink = VecByteSink::new();
        let eff_bo = self.eff_byte_order(term);
        let mut sub_writer =
            dfdl_core::io::bitstream::BitWriter::new(sink, self.writer.bit_order(), eff_bo);
        let mut sub_unparser = UnparserEngine::new(self.schema, &mut sub_writer);
        // Mirror infoset context, path, occurrence, and side-effect flags into the sub-unparser.
        sub_unparser.doc = self.doc;
        sub_unparser.base_path = self.base_path.clone();
        sub_unparser.current_path = self.current_path.clone();
        sub_unparser.path_stack = self.path_stack.clone();
        sub_unparser.current_namespaces = self.current_namespaces;
        sub_unparser.current_occurs_index = self.current_occurs_index;
        sub_unparser.in_array_context = self.in_array_context;
        sub_unparser.suppress_stop_value_side_effects = self.suppress_stop_value_side_effects;
        // Propagate mutable variable/OVC state so expressions inside the layer see prior values.
        sub_unparser.active_variable_map = self.active_variable_map.clone();
        sub_unparser
            .ovc_values
            .replace_map(self.ovc_values.clone_map());
        // Share start-bit anchors only when the schema evaluates `contentLength`/`valueLength`.
        if self.schema.needs_unparsed_start_bits() {
            sub_unparser.unparsed_start_bits = self.unparsed_start_bits.clone();
        }
        // Carry parent child cursor, validation mode, and dynamic overrides into the layer body.
        sub_unparser.child_cursor = self.child_cursor;
        sub_unparser.validation_mode = self.validation_mode;
        sub_unparser.dynamic_overrides = self.dynamic_overrides.clone();
        sub_unparser.measuring_length = self.measuring_length;
        sub_unparser.sequence_depth = self.sequence_depth;
        sub_unparser.current_term_id = self.current_term_id;
        sub_unparser.debug_trace = self.debug_trace;
        // Forward isolated function/layer registries, limits, and active `MeasureStrip` mode.
        sub_unparser.function_registry = self.function_registry;
        sub_unparser.layer_registry = self.layer_registry;
        sub_unparser.measure_strip = self.measure_strip;
        sub_unparser.limits = self.limits;
        sub_unparser.suspension_replay_budget = self.suspension_replay_budget;
        sub_unparser.current_nesting_depth = self.current_nesting_depth;
        // Translate child start-bit anchors into document-relative coordinates (`AUD-013`).
        sub_unparser.start_bit_base_offset = self
            .start_bit_base_offset
            .saturating_add(self.writer.position().0);

        // Serialize sequence contents into the layer's scratch bitstream.
        sub_unparser.unparse_sequence_body(term, seq, parent_elem)?;

        // Merge cursor, variable state, OVC values, start-bit anchors, and diagnostics back.
        self.child_cursor = sub_unparser.child_cursor;
        // Replace parent variable map if the layer initialized or mutated variables.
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
        // Propagate remaining suspension replay budget back from layer body (`AUD-16`).
        self.suspension_replay_budget = sub_unparser.suspension_replay_budget;
        // Append any non-fatal validation errors and warnings emitted inside the layer.
        self.diagnostics
            .errors
            .extend(sub_unparser.diagnostics.errors);
        self.diagnostics
            .warnings
            .extend(sub_unparser.diagnostics.warnings);

        // Capture exact payload bit length before flushing trailing bits, then transform & emit.
        // Passing `bit_length` lets bit-aware layers distinguish payload bits from final-byte flush pad.
        let bit_length = sub_writer.position().0;
        sub_writer.flush()?;
        let mut buf = sub_writer.into_sink().into_vec();

        // Run layer transform (e.g., Base64 encode, checksum update, line folding) with variable access.
        let mut ctx = dfdl_core::kernel::layer::LayerUnparseContext {
            variable_map: self.variable_map_mut(),
            bit_length,
        };
        layer.unparse_transform(&mut buf, &mut ctx)?;
        // Enforce byte alignment before emitting octet-oriented layer payload (`AUD-013`).
        if !self.writer.position().0.is_multiple_of(8) {
            return Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::LayerError,
                "Unparse Error: Layer output requires byte-aligned stream position",
            )
            .with_code(dfdl_core::error::DFDLErrorCode::NotByteAligned));
        }
        // Emit transformed layer octets into the enclosing parent bitstream.
        self.writer.write_bytes(&buf)
    }

    /// Unparses a `ChoicePlan` by matching the next infoset child element against choice branches
    /// (falling back to `default_empty_branch` when permitted) and enforcing `dfdl:choiceLength`.
    ///
    /// # Arguments
    ///
    /// * `term` - Choice `SemanticTerm`.
    /// * `choice` - Compiled `ChoicePlan` containing branch index and `choiceLengthKind`.
    /// * `parent_elem` - Enclosing `InfosetElement` whose `children[child_cursor]` selects the branch.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the selected branch is serialized and any `dfdl:choiceLength` padding is written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on UPA ambiguity across branches, or
    /// `DFDLErrorKind::Unparse` if the next child (or end-of-element) matches no branch
    /// or if serialized branch bits exceed `dfdl:choiceLength`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceLengthKind` and `dfdl:choiceLength`)
    pub(crate) fn unparse_choice_term(
        &mut self,
        term: &SemanticTerm,
        choice: &ChoicePlan,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let framing = &term.framing;

        // Emit a one-time warning when constant `choiceDispatchKey` is present on unparse (parse-only hint).
        if let Some(cdk) = choice.constant_dispatch_key_raw() {
            let w = alloc::format!(
                "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                cdk
            );
            if !self.diagnostics.warnings.contains(&w) {
                self.diagnostics.warnings.push(w);
            }
        }

        // Hidden choices have no visible infoset children: bypass `parent_elem.children` (DFDL §14.5).
        let current_child_opt = if term.framing.is_hidden {
            None
        } else {
            match parent_elem.children.get(self.child_cursor) {
                Some(InfosetNode::Element(current_child)) => Some(current_child),
                _ => None,
            }
        };
        let chosen_branch_opt = if choice.branches.is_empty() {
            // Empty `<xs:choice/>` with zero branches emits nothing (other than choiceLength fill if explicit).
            None
        } else if let Some(current_child) = current_child_opt {
            // Look up the next infoset element QName in the precomputed branch dispatch table.
            match choice.select_unparse_branch(&current_child.name) {
                Some(dfdl_sir::semantic::ChoiceUnparseMatch::Ambiguous { .. }) => {
                    // Two or more branches could accept the same leading element (DFDL UPA error).
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                        &alloc::format!(
                            "Schema Definition Error: UPA Violation: element '{}' is ambiguous across multiple choice branches",
                            current_child.name.local_name
                        ),
                    ));
                }
                Some(dfdl_sir::semantic::ChoiceUnparseMatch::Unique(b_id)) => Some(b_id),
                // Next child belongs after the choice: fall back to a defaultable/empty branch if one exists.
                None => match choice.default_empty_branch {
                    Some(b_id) => Some(b_id),
                    None => {
                        let branch_list = choice
                            .branches
                            .iter()
                            .filter_map(|b| {
                                self.schema
                                    .semantic_term(b.branch_id)
                                    .map(|t| t.name.clark_notation())
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::General,
                            &alloc::format!(
                                "Unparse Error: Found next element '{}', expected one of branches: {}",
                                current_child.name.clark_notation(),
                                branch_list
                            ),
                        ));
                    }
                },
            }
        } else if let Some(b_id) = choice.default_empty_branch {
            // No remaining children on parent: use default empty branch when allowed.
            Some(b_id)
        } else {
            let branch_list = choice
                .branches
                .iter()
                .filter_map(|b| {
                    self.schema
                        .semantic_term(b.branch_id)
                        .map(|t| t.name.clark_notation())
                })
                .collect::<Vec<_>>()
                .join(", ");
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::General,
                &alloc::format!(
                    "Unparse Error: Expected one of branches: {}, received element end event",
                    branch_list
                ),
            ));
        };

        let choice_len_kind = choice.choice_length_kind;
        let start_pos = self.writer.position().0;
        if let Some(chosen_branch) = chosen_branch_opt {
            // Explicit `choiceLength` isolates the chosen branch from enclosing delimiters;
            // implicit choices push the choice's own terminator onto `active_delimiters`.
            let saved_explicit_delims = if choice_len_kind == LengthKind::Explicit {
                Some(core::mem::take(&mut self.active_delimiters))
            } else {
                None
            };
            let saved_delims_len = self.active_delimiters.len();
            if choice_len_kind != LengthKind::Explicit {
                if let Err(e) =
                    self.push_term_active_delimiters("terminator", framing.terminator, term, true)
                {
                    self.active_delimiters.truncate(saved_delims_len);
                    return Err(e);
                }
            }
            let branch_res = self.unparse_term(chosen_branch, parent_elem);
            // Restore enclosing `active_delimiters` regardless of branch success/failure.
            if let Some(d) = saved_explicit_delims {
                self.active_delimiters = d;
            } else {
                self.active_delimiters.truncate(saved_delims_len);
            }
            branch_res?;
        }
        // Pad or validate against `dfdl:choiceLength` when `choiceLengthKind="explicit"`.
        let bits_written = self.writer.position().0.saturating_sub(start_pos);
        if let Some(target_bits) = framing.explicit_bits() {
            if bits_written < target_bits {
                // Pad unused choice tail with `fillByte` in the choice's `bitOrder`.
                self.ensure_bit_order(framing.bit_order)?;
                let pad_bits = target_bits.saturating_sub(bits_written);
                let fill = self.eff_fill_byte_value(term)?;
                write_fill_padding(self.writer, fill, pad_bits)?;
            } else if bits_written > target_bits {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Unparse Error: Choice branch data exceeded choiceLength (wrote {} bits, choiceLength is {} bits)",
                        bits_written, target_bits
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Unparses a `<xs:group ref="..."/>` term by pushing the group reference's terminator
    /// onto `active_delimiters` and delegating to `target_id`.
    ///
    /// # Arguments
    ///
    /// * `term` - Group reference `SemanticTerm` owning local framing/terminator properties.
    /// * `target_id` - `NodeId` of the referenced model group definition.
    /// * `parent_elem` - Enclosing `InfosetElement`.
    ///
    /// # Errors
    ///
    /// Propagates delimiter evaluation or target model-group unparse errors after restoring
    /// `active_delimiters`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Group references)
    fn unparse_group_ref_term(
        &mut self,
        term: &SemanticTerm,
        target_id: NodeId,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let saved_delims_len = self.active_delimiters.len();
        // Push any local terminator defined on the `<xs:group ref="..."/>` site.
        if let Err(e) =
            self.push_term_active_delimiters("terminator", term.framing.terminator, term, true)
        {
            self.active_delimiters.truncate(saved_delims_len);
            return Err(e);
        }
        let g_res = self.unparse_term(target_id, parent_elem);
        // Truncate group reference's terminator before returning to enclosing sequence/choice.
        self.active_delimiters.truncate(saved_delims_len);
        g_res
    }

    /// Returns the authoritative precomputed SIR `CompiledValidationPlan` for `id`,
    /// or fails with `DFDLErrorKind::InternalInvariant`.
    ///
    /// # Arguments
    ///
    /// * `id` - `NodeId` of the element term.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if the schema graph lacks a validation plan for `id`.
    #[inline]
    pub(crate) fn require_validation_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&dfdl_sir::semantic::CompiledValidationPlan> {
        self.schema.validation_plan(id).ok_or_else(|| {
            DFDLError::internal_invariant_static("Internal Semantic IR invariant violation: missing CompiledValidationPlan for element",
            )
        })
    }

    /// Records schema facet/`stringAsXml` and `fixed` validation errors during unparse
    /// when validation mode is active (`Limited` or `Full`).
    ///
    /// Respects `suppress_stop_value_side_effects` (synthetic `stopValue` trailers never record
    /// validation errors) and `require_no_rep_type` so elements with `dfdlx:repType` validate
    /// against their logical facets prior to representation mapping without double-checking.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` being validated.
    /// * `val` - Coerced logical `DfdlValue`.
    /// * `elem_name` - Element `QName` reported in diagnostics.
    /// * `require_no_rep_type` - When `true`, skips facet checks if `vplan.has_rep_type_mapping` is set.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    pub(crate) fn validate_unparse_facets_and_fixed(
        &mut self,
        term: &SemanticTerm,
        val: &DfdlValue,
        elem_name: &dfdl_core::types::QName,
        require_no_rep_type: bool,
    ) -> DFDLResult<()> {
        // Short-circuit when validation is disabled or emitting synthetic `stopValue` trailers.
        if self.suppress_stop_value_side_effects
            || self.validation_mode == dfdl_core::kernel::ValidationMode::Off
        {
            return Ok(());
        }
        let vplan = self.require_validation_plan(term.id)?;
        let has_rep = vplan.has_rep_type_mapping;
        let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
        let check_fixed = vplan.has_fixed_constraint;
        // Skip facet checks if caller already validated logical facets prior to `repType` mapping.
        let rep_ok = !require_no_rep_type || !has_rep;
        if rep_ok && check_facets {
            let dropped = self.schema.push_facet_validation_errors(
                term,
                val,
                elem_name,
                None,
                &mut self.diagnostics.errors,
            )?;
            self.diagnostics.errors_dropped =
                self.diagnostics.errors_dropped.saturating_add(dropped);
        }
        if check_fixed {
            if let Some(st) = term.simple_type() {
                if !self.schema.push_fixed_value_validation_error(
                    term,
                    val,
                    st,
                    elem_name,
                    None,
                    &mut self.diagnostics.errors,
                ) {
                    self.diagnostics.errors_dropped =
                        self.diagnostics.errors_dropped.saturating_add(1);
                }
            }
        }
        Ok(())
    }

    /// Validates that the writer is on a byte boundary before switching `dfdl:bitOrder` to `target`.
    ///
    /// No-op when `self.writer.bit_order() == target`.
    ///
    /// # Arguments
    ///
    /// * `target` - Desired `BitOrder` (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` (`NotByteAligned`) if `self.writer.position().0`
    /// is not a multiple of 8 when changing bit order.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder` byte-boundary rule)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit order transitions)
    pub(crate) fn ensure_bit_order(
        &mut self,
        target: dfdl_core::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        if self.writer.bit_order() != target {
            dfdl_kernel::shared::framing::check_bit_order_byte_boundary(self.writer.position().0)?;
            self.writer.set_bit_order(target);
        }
        Ok(())
    }

    /// Computes the payload unit count for `dfdl:lengthKind="prefixed"` prefix emission from
    /// exact bit width and `dfdl:lengthUnits`.
    ///
    /// Handles `Bits`, `Bytes` (ceiling division by 8), and `Characters` across fixed sub-byte
    /// encodings, fixed-width UTF-16/UTF-32, variable-width UTF-16 (`utf16Width="variable"`
    /// surrogate pairs), and general multi-byte encodings (UTF-8, etc.). When the buffered
    /// payload started at a non-byte-aligned offset (`initial_pad_bits % 8 != 0`), re-frames the
    /// payload bits into an aligned scratch buffer before character decoding.
    ///
    /// # Arguments
    ///
    /// * `payload_bytes` - Raw bytes from the prefix sub-writer sink (may include `initial_pad_bits` lead-in).
    /// * `payload_bits` - Exact number of payload bits written (excluding `initial_pad_bits` and flush padding).
    /// * `initial_pad_bits` - Leading sub-byte offset bits inherited from the parent writer.
    /// * `init_bo` - Bit order used for the initial sub-byte padding alignment.
    /// * `src_bit_order` - Bit order active inside the payload sub-writer.
    /// * `term` - Element `SemanticTerm` providing `lengthUnits`, `encoding`, and `utf16Width`.
    ///
    /// # Returns
    ///
    /// Unsigned length in `term.framing.length_units` to serialize into the prefix length element.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
    pub(crate) fn count_payload_length_units(
        &self,
        payload_bytes: &[u8],
        payload_bits: usize,
        initial_pad_bits: usize,
        init_bo: dfdl_core::io::traits::BitOrder,
        src_bit_order: dfdl_core::io::traits::BitOrder,
        term: &SemanticTerm,
    ) -> usize {
        if payload_bits == 0 {
            return 0;
        }
        match term.framing.length_units {
            LengthUnits::Bits => payload_bits,
            LengthUnits::Bytes => payload_bits.div_ceil(8),
            LengthUnits::Characters => {
                // Fixed sub-byte encodings (5/6/7-bit): divide exact bit width by character bit width.
                if let Some(cb) = self.eff_encoding_char_bits(term) {
                    payload_bits.checked_div(cb).unwrap_or(0)
                } else {
                    let whole_bytes = payload_bits / 8;
                    if whole_bytes == 0 {
                        return 0;
                    }
                    // Extract strictly the unpadded whole payload bytes so synthetic leading
                    // sub-writer offset bits or trailing flushed EOF bits are never decoded.
                    let aligned: alloc::borrow::Cow<'_, [u8]> =
                        if initial_pad_bits.is_multiple_of(8) {
                            alloc::borrow::Cow::Borrowed(
                                payload_bytes
                                    .get(..payload_bytes.len().min(whole_bytes))
                                    .unwrap_or(payload_bytes),
                            )
                        } else {
                            // Re-pack bit-shifted sub-writer bytes onto a clean byte boundary.
                            let mut tmp = dfdl_core::io::bitstream::BitWriter::new(
                                VecByteSink::new(),
                                init_bo,
                                dfdl_core::io::traits::ByteOrder::BigEndian,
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
                    // Count characters according to encoding width semantics.
                    let eff_enc = self.eff_encoding_ref(term);
                    if eff_enc.is_utf16() {
                        if term.framing.utf16_width == Utf16Width::Variable {
                            // Variable UTF-16 counts Unicode scalar values (surrogate pairs = 1 char).
                            dfdl_core::encoding::decode_text_bytes(&aligned, eff_enc).map_or_else(
                                |_| aligned.len().checked_div(2).unwrap_or(0),
                                |s| s.chars().count(),
                            )
                        } else {
                            // Fixed UTF-16 counts 16-bit code units.
                            aligned.len().checked_div(2).unwrap_or(0)
                        }
                    } else if eff_enc.is_utf32() {
                        // UTF-32 always uses 4 bytes per character.
                        aligned.len().checked_div(4).unwrap_or(0)
                    } else {
                        dfdl_core::encoding::decode_text_bytes(&aligned, eff_enc).map_or_else(
                            |_| {
                                // Fallback to UTF-8 scalar count or byte length if decoding failed.
                                core::str::from_utf8(&aligned)
                                    .map_or(aligned.len(), |s| s.chars().count())
                            },
                            |s| s.chars().count(),
                        )
                    }
                }
            }
        }
    }

    /// Unparses a non-array element occurrence (or root element) with `occurs_index = None`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element declaration in `self.schema`.
    /// * `elem` - Infoset element to serialize.
    ///
    /// # Errors
    ///
    /// Propagates any schema definition, unparse, framing, or encoding error from
    /// `unparse_element_with_index`.
    pub(crate) fn unparse_element(
        &mut self,
        term_id: NodeId,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        self.unparse_element_with_index(term_id, elem, None)
    }

    /// Unparses a single element occurrence with an optional 1-based `occurs_index`,
    /// saving and restoring `current_namespaces`, `current_term_id`, and `dynamic_overrides`.
    ///
    /// Isolating these per-term fields prevents dynamic `dfdl:encoding`/`dfdl:byteOrder`
    /// overrides or nested namespace tables from leaking into sibling occurrences.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence to serialize.
    /// * `occurs_index` - `Some(1..=N)` when inside an array (`dfdl:occursIndex()`), or `None` for scalars.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the element's framing, delimiters, content, and post-element variable
    /// statements have completed.
    ///
    /// # Errors
    ///
    /// Propagates errors from `unparse_element_with_index_internal` while always restoring
    /// the enclosing scope's namespaces, term ID, and dynamic property overrides.
    pub(crate) fn unparse_element_with_index(
        &mut self,
        term_id: NodeId,
        elem: &InfosetElement,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        // Snapshot outer element context before entering child/occurrence scope.
        let prev_ns = self.current_namespaces;
        let prev_term_id = self.current_term_id;
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let res = self.unparse_element_with_index_internal(term_id, elem, occurs_index);
        // Restore enclosing term state even if unparsing fails or suspends.
        self.dynamic_overrides = prev_overrides;
        self.current_term_id = prev_term_id;
        self.current_namespaces = prev_ns;
        res
    }

    /// Core per-element unparse driver executed inside `unparse_element_with_index`.
    ///
    /// Orchestrates the full DFDL element lifecycle:
    /// 1. Validates `dfdlx:parseUnparsePolicy` (rejecting `parseOnly` elements).
    /// 2. Scopes `dfdl:newVariableInstance` per occurrence before pushing `path_stack` (§7.7).
    /// 3. Pushes `(local_name, ns, occurs_index)` onto `path_stack` and records `unparsed_start_bits`.
    /// 4. Short-circuits `dfdl:inputValueCalc` elements via `unparse_ivc_element` (no physical bits).
    /// 5. Evaluates dynamic `byteOrder`/`encoding`, pushes active terminators, and checks escape conflicts.
    /// 6. Applies left framing (`leadingSkip`, `alignment`, `bitOrder`) and validates nil/simple-child invariants.
    /// 7. Evaluates `dfdl:outputValueCalc` if present and determines `is_nil` and `is_empty_rep`.
    /// 8. Emits `initiator` per `nilValueDelimiterPolicy` / `emptyValueDelimiterPolicy`, updates
    ///    `unparsed_start_bits` to content start, and serializes OVC / nil / value / empty-or-default payload.
    /// 9. Emits `terminator` and `trailingSkip` via `apply_right_framing`, then runs post-element `dfdl:setVariable`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - `NodeId` of the element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence being serialized.
    /// * `occurs_index` - Optional 1-based array occurrence index for path tracking.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for missing schema nodes, `parseOnly`
    /// elements, or invalid dynamic properties; returns `DFDLErrorKind::Unparse` for
    /// non-nillable nil attributes, simple elements with children, or payload/framing failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Nil and empty/default unparsing)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`emptyValueDelimiterPolicy`)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`nilValueDelimiterPolicy`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` and `outputValueCalc`)
    pub(crate) fn unparse_element_with_index_internal(
        &mut self,
        term_id: NodeId,
        elem: &InfosetElement,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        let term = self.schema.semantic_term(term_id).ok_or_else(|| {
            DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Term NodeId missing from compiled schema graph",
            )
        })?;
        self.current_term_id = Some(term_id);

        // Update active namespace bindings only when this element defines a non-empty table.
        let term_ns = self.schema.term_namespaces(term_id);
        if !term_ns.is_empty() {
            self.current_namespaces = term_ns;
        }

        // Reject elements marked `dfdlx:parseUnparsePolicy="parseOnly"`.
        if term.framing.parse_unparse_policy == ParseUnparsePolicy::ParseOnly {
            let msg = alloc::format!(
                "Schema Definition Error: Cannot unparse element '{}' without unparse support (dfdlx:parseUnparsePolicy is 'parseOnly')",
                term.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }

        // Scope dfdl:newVariableInstance per occurrence before path_stack.push so NVI
        // default expressions observe the enclosing parent element context (§7.7).
        // Suppressed when emitting synthetic `stopValue` array terminators.
        let has_nvi =
            !self.suppress_stop_value_side_effects && term.stmt_flags.has_new_variable_instances();
        if has_nvi {
            self.execute_new_variable_instances(term)?;
        }

        // Push path frame and capture pre-framing bit anchor (overwritten with post-initiator
        // anchor below once initiator is emitted; retained early in case framing/OVC fails).
        self.path_stack.push((
            term.name.local_name.as_str(),
            stack_ns_for(term, elem),
            occurs_index,
        ));
        // Only allocate/format path keys when the compiled schema contains `contentLength`/`valueLength` calls.
        let start_path_key = if self.schema.needs_unparsed_start_bits() {
            let key = self.try_current_infoset_path_key()?;
            self.unparsed_start_bits.insert(
                key.clone(),
                self.writer
                    .position()
                    .0
                    .saturating_add(self.start_bit_base_offset),
            );
            key
        } else {
            String::new()
        };
        #[cfg(feature = "std")]
        if self.debug_trace {
            let _curr_pos = self.writer.position().0;
            std::eprintln!(
                "[UNP_START] elem={}, is_hidden={}, bit_pos={}",
                term.name.local_name,
                elem.is_hidden,
                _curr_pos
            );
        }
        let saved_delims_len = self.active_delimiters.len();
        let has_ivc = self.has_ivc(term);
        let has_ovc = self.has_ovc(term);
        // Resolve `nilValueDelimiterPolicy` from compiled `NilPlan` (defaults to `None`).
        let nil_delim_policy = term
            .nil_plan(self.schema)
            .map_or(NilValueDelimiterPolicy::None, |n| {
                n.nil_value_delimiter_policy
            });

        // Execute element body in an inner closure so `active_delimiters`, `path_stack`,
        // and NVI instances are always cleaned up on early return or error.
        let res = (|| {
            // `dfdl:inputValueCalc` elements emit no physical framing or content.
            if has_ivc {
                return self.unparse_ivc_element(term, elem);
            }
            // Evaluate dynamic encoding/byteOrder, push terminators, and check escape conflicts.
            self.prepare_element_framing_and_delims(term, elem)?;

            let framing = &term.framing;
            let saved_elem_bit_order = self.writer.bit_order();
            // Pre-align bitOrder if already byte-aligned; otherwise `apply_left_framing` pads first.
            if framing.bit_order != saved_elem_bit_order
                && self.writer.position().0.checked_rem(8) == Some(0)
            {
                self.writer.set_bit_order(framing.bit_order);
            }
            self.apply_left_framing(framing, term)?;

            // Enforce infoset structural invariants: non-nillable cannot carry nil; simple cannot have children.
            if term.is_element() {
                if elem.nil_attribute.is_some() && !term.is_nillable() {
                    let msg = alloc::format!(
                        "Unparse Error: Element '{}' defines nil property but is not nillable",
                        term.name.local_name
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::NilMismatch,
                        &msg,
                    ));
                }
                if term.simple_type().is_some() && !elem.children.is_empty() {
                    let msg = alloc::format!(
                        "Unparse Error: Illegal content for simple element '{}', element cannot have child elements",
                        term.name.local_name
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::MissingInfosetElement,
                        &msg,
                    ));
                }
            }

            // Resolve OVC before deciding nil/empty delimiter policies so OVC string emptiness is known.
            let ovc_resolved = self.resolve_element_ovc(term, elem)?;
            // OVC elements are never treated as nil; otherwise check `ElementState::Nil` or `xsi:nil="true"`.
            let is_nil = ovc_resolved.is_none()
                && (matches!(elem.state, ElementState::Nil) || elem.nil_attribute == Some(true));
            let is_empty_rep = !is_nil
                && self.is_empty_element_content_unparse(term, elem, ovc_resolved.as_ref())?;
            // Gate `initiator` emission on `nilValueDelimiterPolicy` (when nil) or
            // `emptyValueDelimiterPolicy` (when empty simple representation); normal values always emit.
            let emit_initiator = if is_nil {
                matches!(
                    nil_delim_policy,
                    NilValueDelimiterPolicy::Initiator | NilValueDelimiterPolicy::Both
                )
            } else if is_empty_rep {
                matches!(
                    framing.empty_value_delimiter_policy,
                    EmptyValueDelimiterPolicy::Initiator | EmptyValueDelimiterPolicy::Both
                )
            } else {
                true
            };
            if emit_initiator {
                self.emit_term_delimiter(term, "initiator", framing.initiator)?;
            }
            // Update start-bit anchor past initiator so `contentLength` / `valueLength` start at content.
            if self.schema.needs_unparsed_start_bits() {
                self.unparsed_start_bits.insert(
                    start_path_key,
                    self.writer
                        .position()
                        .0
                        .saturating_add(self.start_bit_base_offset),
                );
            }

            // Dispatch content serialization according to OVC / nil / element state.
            if let Some((val, is_measurement_placeholder)) = ovc_resolved {
                self.unparse_ovc_element_content(term, elem, val, is_measurement_placeholder)?;
            } else if is_nil {
                self.unparse_nilled_element_content(term, elem)?;
            } else {
                match &elem.state {
                    ElementState::Value(val) => {
                        self.unparse_valued_element_content(term, elem, val)?;
                    }
                    ElementState::NoValue | ElementState::Absent => {
                        // Missing/absent value: prefer XSD default/fixed before empty fallback.
                        self.unparse_empty_or_default_element_content(term, elem, false)?;
                    }
                    ElementState::Empty => {
                        // Explicit empty element: prefer empty string/hexBinary before default.
                        self.unparse_empty_or_default_element_content(term, elem, true)?;
                    }
                    // `Nil` is handled above by the `is_nil` branch.
                    ElementState::Nil => {}
                }
            }

            // Gate `terminator` emission symmetrically with `emit_initiator` per delimiter policy.
            let emit_terminator = if is_nil {
                matches!(
                    nil_delim_policy,
                    NilValueDelimiterPolicy::Terminator | NilValueDelimiterPolicy::Both
                )
            } else if is_empty_rep {
                matches!(
                    framing.empty_value_delimiter_policy,
                    EmptyValueDelimiterPolicy::Terminator | EmptyValueDelimiterPolicy::Both
                )
            } else {
                true
            };
            self.apply_right_framing(framing, term, emit_terminator, saved_elem_bit_order)?;

            // Non-OVC elements execute `dfdl:setVariable` statements after unparsing their content
            // (OVC elements execute `setVariable` right after OVC resolution inside `unparse_ovc_element_content`).
            if !has_ovc
                && !self.suppress_stop_value_side_effects
                && term.stmt_flags.has_set_variables()
            {
                self.execute_set_variables(term)?;
            }
            Ok(())
        })();

        #[cfg(feature = "std")]
        if self.debug_trace {
            std::eprintln!(
                "[UNP_END] elem={}, bit_pos={}",
                term.name.local_name,
                self.writer.position().0
            );
        }
        // Unwind delimiter stack, element path frame, and occurrence-scoped NVI in reverse entry order.
        self.active_delimiters.truncate(saved_delims_len);
        self.path_stack.pop();
        if has_nvi {
            self.pop_new_variable_instances(term);
        }
        res
    }

    /// Handles an element carrying `dfdl:inputValueCalc` during unparse (§17.1).
    ///
    /// Per DFDL §17.1, `inputValueCalc` elements have no physical representation on the wire
    /// (zero bits emitted, no framing or delimiters). Still validates nillability, absence of
    /// child elements on simple types, and simple value domain constraints when a value is
    /// present in the infoset, and executes any `dfdl:setVariable` annotations unless suppressed.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` declaring `dfdl:inputValueCalc`.
    /// * `elem` - Infoset element node (if present in the infoset).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a non-nillable element has a nil state/attribute,
    /// if a simple element carries child elements, or if simple-value validation fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` on unparse)
    fn unparse_ivc_element(
        &mut self,
        term: &SemanticTerm,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        if term.is_element() {
            // Even without physical output, non-nillable elements cannot carry `nil` in the infoset.
            if (matches!(elem.state, ElementState::Nil) || elem.nil_attribute.is_some())
                && !term.is_nillable()
            {
                let msg = alloc::format!(
                    "Unparse Error: Element '{}' defines nil property but is not nillable",
                    term.name.local_name
                );
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::NilMismatch,
                    &msg,
                ));
            }
            if let Some(ref st) = term.simple_type() {
                // Simple IVC elements cannot contain nested infoset child elements.
                if !elem.children.is_empty() {
                    let msg = alloc::format!(
                        "Unparse Error: Illegal content for simple element '{}', element cannot have child elements",
                        term.name.local_name
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::MissingInfosetElement,
                        &msg,
                    ));
                }
                // Validate non-nil simple value (or implicit empty/default value) even though no bits are written.
                if !matches!(elem.state, ElementState::Nil) && elem.nil_attribute != Some(true) {
                    let ivc_val_opt = match &elem.state {
                        ElementState::Value(v) => Some(v.clone()),
                        ElementState::Empty | ElementState::NoValue | ElementState::Absent => {
                            match st {
                                dfdl_core::infoset::DfdlSimpleType::String => {
                                    Some(DfdlValue::String(alloc::string::String::new()))
                                }
                                dfdl_core::infoset::DfdlSimpleType::HexBinary => {
                                    Some(DfdlValue::HexBinary(alloc::vec![]))
                                }
                                _ => term.effective_default_value().cloned(),
                            }
                        }
                        ElementState::Nil => None,
                    };
                    if let Some(ref val) = ivc_val_opt {
                        // Share coercion and domain validation with the normal simple-element path (`R2-M01`).
                        self.coerce_and_validate_unparse_scalar(
                            term,
                            &elem.name.local_name,
                            st,
                            val,
                        )?;
                    }
                }
            }
        }
        // Execute `dfdl:setVariable` annotations attached to the IVC element unless suppressed.
        if !self.suppress_stop_value_side_effects && term.stmt_flags.has_set_variables() {
            self.execute_set_variables(term)?;
        }
        Ok(())
    }

    /// Evaluates dynamic `byteOrder`/`encoding`, validates complex variable-width character
    /// length restrictions, pushes the element's terminator onto `active_delimiters`, and checks
    /// delimited `xs:string` escape-character conflicts before emitting left framing.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` being prepared for unparsing.
    /// * `_elem` - Infoset element occurrence (reserved for symmetry/diagnostics).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when a complex element uses `Explicit` or
    /// `Prefixed` length in `Characters` units with a variable-width encoding (e.g., UTF-8),
    /// or when an escape character conflicts with an active delimiter (§13.2.1).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Complex elements and `lengthUnits="characters"`)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape schemes and delimiter conflicts)
    fn prepare_element_framing_and_delims(
        &mut self,
        term: &SemanticTerm,
        _elem: &InfosetElement,
    ) -> DFDLResult<()> {
        // Binary numeric/boolean/calendar elements read `dfdl:byteOrder`; `HexBinary`/`String` do not
        // unless they use unsignaled UTF or inherit byte order via a prefixed length.
        let reads_byte_order = term.framing.representation == Representation::Binary
            && term.simple_type().is_some_and(|st| {
                !matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::HexBinary
                        | dfdl_core::infoset::DfdlSimpleType::String
                )
            });
        self.evaluate_unparse_dynamic_bo_enc(term, reads_byte_order)?;

        let is_complex = term.complex_child_id().is_some();
        // Complex elements with `Explicit` or `Prefixed` `lengthUnits="characters"` under
        // variable-width encodings (UTF-8, UTF-16 variable) are handled via scratch-buffer
        // character counting in `unparse_complex_element_content_inner` (GFD.240 §12.3.3/§12.3.4).

        // Complex and OVC elements may defer dynamic terminator evaluation until after content
        // when forward-referencing child/sibling values.
        let allow_defer = is_complex || self.has_ovc(term);
        self.push_term_active_delimiters("terminator", term.framing.terminator, term, allow_defer)?;

        // For delimited strings with `escapeKind="escapeCharacter"`, verify neither `escapeCharacter`
        // nor `escapeEscapeCharacter` begins any active enclosing terminator/separator.
        let is_simple_string =
            term.simple_type() == Some(dfdl_core::infoset::DfdlSimpleType::String);
        if is_simple_string
            && term.framing.length_kind == LengthKind::Delimited
            && !self.active_delimiters.is_empty()
        {
            if let Some(scheme) = term.escape_scheme(self.schema) {
                if scheme.escape_kind == EscapeKind::EscapeCharacter {
                    self.check_escape_delim_conflict(
                        scheme.escape_character.as_deref(),
                        scheme.escape_character_ast.as_deref(),
                        "escapeCharacter",
                        false,
                        term,
                    )?;
                    self.check_escape_delim_conflict(
                        scheme.escape_escape_character.as_deref(),
                        scheme.escape_escape_character_ast.as_deref(),
                        "escapeEscapeCharacter",
                        true,
                        term,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Checks that an `escapeCharacter` or `escapeEscapeCharacter` does not match the leading
    /// character of any active enclosing `dfdl:terminator` or `dfdl:separator`.
    ///
    /// # Arguments
    ///
    /// * `prop_raw` - Raw DFDL property string (literal or `{expr}`), or `None` if unset.
    /// * `precompiled_ast` - Optional precompiled expression AST for `prop_raw`.
    /// * `prop_key` - Property name (`"escapeCharacter"` or `"escapeEscapeCharacter"`).
    /// * `allow_empty` - `true` for `escapeEscapeCharacter` (may resolve to empty string).
    /// * `term` - Active element `SemanticTerm` used to resolve encoding.
    ///
    /// # Errors
    ///
    /// Emits `DFDLErrorKind::Unparse` if either the escape property or conflicting delimiter is
    /// dynamic (expression-evaluated), or `DFDLErrorKind::SchemaDefinition` if both are static.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape scheme delimiter conflict rules)
    fn check_escape_delim_conflict(
        &mut self,
        prop_raw: Option<&str>,
        precompiled_ast: Option<&dfdl_core::expr::ExprAst>,
        prop_key: &'static str,
        allow_empty: bool,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        let Some(raw) = prop_raw else {
            return Ok(());
        };
        let ch_str = self.eval_escape_char_prop(raw, precompiled_ast, prop_key, allow_empty)?;
        let eff_enc = self.eff_encoding(term);
        if let Some(ch) = ch_str.chars().next() {
            let is_dyn = dfdl_core::expr::is_expression(raw);
            for entry in &self.active_delimiters {
                let (delim, ic, delim_is_dynamic) = match entry {
                    ActiveDelimiter::Resolved {
                        text,
                        ignore_case,
                        is_dynamic,
                    } => (text.as_str(), *ignore_case, *is_dynamic),
                    ActiveDelimiter::Deferred { prop_name } => {
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::General,
                            &alloc::format!(
                                "Unparse Error: Deferred dynamic dfdl:{} must resolve before checking escape-character conflict",
                                prop_name
                            ),
                        )
                        .into_suspension_retryable());
                    }
                };
                if dfdl_kernel::shared::delimiters::try_delim_starts_with_char(
                    delim, ch, ic, &eff_enc,
                )? {
                    // Dynamic conflicts are runtime Unparse Errors; purely static conflicts are SDEs.
                    let err_kind = if delim_is_dynamic || is_dyn {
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
                    return Err(DFDLError::from_class(
                        dfdl_core::ErrorClass::default_for(err_kind),
                        &msg,
                    ));
                }
            }
        }
        Ok(())
    }

    /// Evaluates `dfdl:outputValueCalc` for `term` if present, coercing and validating the result
    /// against `term`'s simple type.
    ///
    /// During `measuring_length = true` (e.g., `dfdl:contentLength` on an enclosing complex type),
    /// if evaluating a forward-referencing OVC expression fails and `term` has a value-independent
    /// fixed bit width (`has_value_independent_bit_width`), returns a default primitive placeholder
    /// flagged with `is_measurement_placeholder = true` so measurement succeeds without polluting
    /// `ovc_values` or running `setVariable`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm` possibly declaring `dfdl:outputValueCalc`.
    /// * `elem` - Infoset element occurrence used for error context.
    ///
    /// # Returns
    ///
    /// - `Ok(None)` if `term` does not declare OVC (or lacks an OVC expression).
    /// - `Ok(Some((val, is_measurement_placeholder)))` with the coerced OVC value and placeholder flag.
    ///
    /// # Errors
    ///
    /// Propagates `SchemaDefinition` errors verbatim, or wraps expression/coercion/value-validation
    /// errors as `DFDLErrorKind::Unparse` (preserving suspension markers when applicable).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    fn resolve_element_ovc(
        &mut self,
        term: &SemanticTerm,
        elem: &InfosetElement,
    ) -> DFDLResult<Option<(DfdlValue, bool)>> {
        if !self.has_ovc(term) {
            return Ok(None);
        }
        let mut is_measurement_placeholder = false;
        let schema = self.schema;
        // Prefer precompiled SIR AST; fall back to parsing `ovc_fallback_raw` when present.
        let sir_ast = schema.term_expr_ast(term.id, ExprOrigin::OutputValueCalc);
        let eval_res = if let Some(sir_ast) = sir_ast {
            let mut ctx = self.try_make_expr_context_opt(sir_ast.needs_full_current_path())?;
            ctx.in_scope_namespaces =
                schema.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
            dfdl_expression::eval_expr(sir_ast, &mut ctx)
        } else if let Some(ovc_raw) = term
            .extended_framing(schema)
            .and_then(|fe| fe.ovc_fallback_raw.as_deref())
        {
            // Fallback path for uncompiled/raw OVC property syntax (`{ expr }` or literal).
            let inner = match dfdl_core::expr::PropertySyntax::parse(ovc_raw) {
                dfdl_core::expr::PropertySyntax::Expression(body) => body,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
            };
            dfdl_core::expr::parse_expr(inner).and_then(|ast| {
                let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                ctx.in_scope_namespaces =
                    schema.term_origin_namespaces(term.id, ExprOrigin::OutputValueCalc);
                dfdl_expression::eval_expr(&ast, &mut ctx)
            })
        } else {
            return Ok(None);
        };
        let raw_val = match eval_res {
            Ok(v) => v,
            Err(err) => {
                let eff_enc = self.eff_encoding(term);
                // Allow fixed-width OVC placeholders during scratch length measurement.
                if self.measuring_length && self.has_value_independent_bit_width(term, &eff_enc) {
                    is_measurement_placeholder = true;
                    // Synthesize a zero/empty typed dummy value matching the term's kind;
                    // its exact value does not affect bit width because `has_value_independent_bit_width` holds.
                    match &term.kind {
                        SemanticTermKind::SimpleElement { simple_type, .. } => {
                            simple_type.default_primitive_value()
                        }
                        SemanticTermKind::ComplexElement { .. } => DfdlValue::String(String::new()),
                        _ => DfdlValue::Int(0),
                    }
                } else if err.kind == DFDLErrorKind::SchemaDefinition {
                    // Preserve SchemaDefinition errors verbatim without wrapping as Unparse.
                    return Err(err);
                } else {
                    // Wrap runtime/suspension errors as `DFDLErrorKind::Unparse` while preserving error code.
                    let msg = alloc::format!("Unparse Error: {}", err);
                    return Err(err.with_kind_and_message(DFDLErrorKind::Unparse, msg));
                }
            }
        };
        // Coerce and validate real OVC results against the target simple type.
        let coerced_val = if is_measurement_placeholder {
            raw_val
        } else if let Some(ref st) = term.simple_type() {
            // Coerce evaluated XPath value into the target DFDL simple type (including `positiveInteger` checks).
            let coerced =
                dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                    &raw_val,
                    st,
                    term.is_positive_integer(),
                )
                .map_err(|e| {
                    if e.kind == DFDLErrorKind::SchemaDefinition {
                        e
                    } else {
                        let msg = alloc::format!(
                            "Unparse Error: outputValueCalc on '{}' failed coercion: {}",
                            elem.name.local_name,
                            e
                        );
                        e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
                    }
                })?;
            // Validate numeric bounds / packed BCD / hexBinary length constraints on coerced OVC value.
            validate_unparse_value_sir(
                &coerced,
                st,
                self.schema,
                term,
                self.schema.max_hex_binary_length_in_bytes(),
            )
            .map_err(|e| {
                let msg_str = e.message.as_str();
                let detail = msg_str.strip_prefix("Unparse Error: ").unwrap_or(msg_str);
                let msg = alloc::format!(
                    "Unparse Error: element '{}' {}",
                    elem.name.local_name,
                    detail
                );
                e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
            })?;
            coerced
        } else {
            raw_val
        };
        Ok(Some((coerced_val, is_measurement_placeholder)))
    }

    /// Records a resolved `outputValueCalc` value into `ovc_values` (unless it is a scratch
    /// measurement placeholder), runs post-OVC `setVariable` and validation, and serializes
    /// the simple value.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence (for QName diagnostics).
    /// * `val` - Coerced OVC value or measurement placeholder.
    /// * `is_measurement_placeholder` - `true` to skip `ovc_values`, `setVariable`, and validation.
    ///
    /// # Returns
    ///
    /// `Ok(())` once OVC side effects (when non-placeholder) and physical serialization finish.
    ///
    /// # Errors
    ///
    /// Propagates path-key allocation, `setVariable` evaluation, or value serialization errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    fn unparse_ovc_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: &InfosetElement,
        val: DfdlValue,
        is_measurement_placeholder: bool,
    ) -> DFDLResult<()> {
        if !is_measurement_placeholder {
            // Cache resolved OVC value so subsequent XPath expressions referencing this element observe it.
            let key = self.try_current_infoset_path_key()?;
            self.ovc_values.insert(key, val.clone());
            // Run `dfdl:setVariable` bindings declared to evaluate after OVC resolution.
            if !self.suppress_stop_value_side_effects {
                self.execute_set_variables_after_ovc(term)?;
            }
            // Validate facets and `fixed` constraints against the computed OVC value.
            self.validate_unparse_facets_and_fixed(term, &val, &elem.name, false)?;
        }
        self.unparse_simple_value_for_term(term, &val, term.simple_type())
    }

    /// Unparses a nilled element (`ElementState::Nil` or `nil_attribute == Some(true)`),
    /// emitting its schema-defined `dfdl:nilValue` (wrapped in a prefix length when
    /// `lengthKind="prefixed"`).
    ///
    /// # Arguments
    ///
    /// * `term` - Nillable element `SemanticTerm`.
    /// * `elem` - Infoset element verified to have neither `ElementState::Value` nor children.
    ///
    /// # Returns
    ///
    /// `Ok(())` after emitting the nil representation (and prefix length if prefixed).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a nilled element carries a value or children, if
    /// `term` is not nillable, or if `dfdl:nilValue` is undefined on `term`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil representation on unparse)
    fn unparse_nilled_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        // Nilled elements are mutually exclusive with scalar values and child elements.
        if matches!(&elem.state, ElementState::Value(_)) || !elem.children.is_empty() {
            return Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::NilMismatch,
                "Unparse Error: nilled element cannot have value or child content",
            ));
        }
        // Reject nilled infoset nodes when the schema element does not declare `nillable="true"`.
        if term.is_element() && !term.is_nillable() {
            let msg = alloc::format!(
                "Unparse Error: Element '{}' defines nil property but is not nillable",
                term.name.local_name
            );
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::NilMismatch,
                &msg,
            ));
        }
        if let Some(nil_val) = term
            .nil_plan(self.schema)
            .and_then(|n| n.nil_value.as_deref())
        {
            // Prefixed elements measure and prepend the length of the nil payload itself.
            if self.eff_length_kind(term) == LengthKind::Prefixed {
                // Determine whether nil representation is text or binary for `lengthUnits="characters"`.
                let eff_rep = dfdl_kernel::shared::coercion::effective_nil_representation_term(
                    term.simple_type(),
                    term.framing.representation,
                );
                let is_eff_text = eff_rep == Representation::Text;
                self.unparse_with_prefix_length(term, is_eff_text, |sub| {
                    sub.unparse_nil_payload_for_term(term, nil_val)
                })
            } else {
                self.unparse_nil_payload_for_term(term, nil_val)
            }
        } else {
            Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::NilMismatch,
                "Element in Nil state but nilValue property is not defined in schema",
            ))
        }
    }

    /// Coerces and validates a simple-element scalar value before unparsing or during IVC checks (`R2-M01`).
    ///
    /// Handles `xs:decimal` scientific-notation expansion, propagates `xs:positiveInteger`
    /// coercion/range errors instead of swallowing them (`AUD-M09`), and formats canonical
    /// `Unparse Error` diagnostics (including signed BCD negativity wording).
    fn coerce_and_validate_unparse_scalar(
        &self,
        term: &SemanticTerm,
        elem_name: &str,
        st: &dfdl_core::infoset::DfdlSimpleType,
        val: &DfdlValue,
    ) -> DFDLResult<DfdlValue> {
        let positive_int = term.is_positive_integer();
        // Coerce to target simple type, expanding scientific notation for `xs:decimal` strings if needed.
        // If coercion fails, preserve the original `val` so `validate_unparse_value_sir` reports the canonical error.
        let coerced_res =
            dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                val,
                st,
                positive_int,
            )
            .or_else(|err| {
                // `xs:decimal` infoset strings may arrive in scientific notation (`1.5E+2`); expand before coercing.
                if *st == dfdl_core::infoset::DfdlSimpleType::Decimal {
                    if let DfdlValue::String(raw) = val {
                        if raw.contains(['e', 'E']) {
                            let expanded =
                                dfdl_kernel::shared::rounding::expand_exponent(raw.trim());
                            return dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                &DfdlValue::String(expanded),
                                st,
                                positive_int,
                            );
                        }
                    }
                }
                Err(err)
            });
        let coerced = match coerced_res {
            Ok(c) => c,
            // Do not swallow `xs:positiveInteger` range/coercion errors (`AUD-M09`).
            Err(err) if positive_int => {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!(
                        "Unparse Error: element '{}' {}",
                        elem_name,
                        err.message.as_str()
                    ),
                ));
            }
            Err(_) => val.clone(),
        };
        // Validate representation-independent domain constraints (e.g., range, BCD sign, hexBinary max length).
        validate_unparse_value_sir(
            &coerced,
            st,
            self.schema,
            term,
            self.schema.max_hex_binary_length_in_bytes(),
        )
        .map_err(|e| {
            let msg_str = e.message.as_str();
            let detail = msg_str.strip_prefix("Unparse Error: ").unwrap_or(msg_str);
            // Preserve specialized diagnostic wording for negative signed-BCD values.
            let msg = if e.code == Some(dfdl_core::error::DFDLErrorCode::BcdNegativeValue) {
                alloc::format!(
                    "Unparse Error: Signed {} ({} cannot be negative)",
                    detail,
                    elem_name
                )
            } else {
                alloc::format!("Unparse Error: element '{}' {}", elem_name, detail)
            };
            e.with_kind_and_message(DFDLErrorKind::Unparse, msg)
        })?;
        Ok(coerced)
    }

    /// Coerces, validates, optionally maps via `dfdlx:repType`, and serializes a simple
    /// element carrying an explicit `ElementState::Value(val)`.
    ///
    /// Handles scientific-notation expansion for `xs:decimal` strings, BCD negative-value
    /// error formatting, `dfdlx:repType` logical-to-physical enumeration lookup, facet/fixed
    /// validation, and wrapping unparse errors with schema context (`QName` + source name).
    ///
    /// # Arguments
    ///
    /// * `term` - Simple element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence.
    /// * `val` - Raw `DfdlValue` from `ElementState::Value`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if value validation fails, a `repType` enumeration key
    /// is missing from `facets.rep_values`, or physical encoding fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Facet & `fixed` validation)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple types)
    fn unparse_valued_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: &InfosetElement,
        val: &DfdlValue,
    ) -> DFDLResult<()> {
        let coerced;
        let positive_int = term.is_positive_integer();
        let val_ref = if let Some(ref st) = term.simple_type() {
            coerced =
                self.coerce_and_validate_unparse_scalar(term, &elem.name.local_name, st, val)?;
            &coerced
        } else {
            val
        };

        // Handle `dfdlx:repType` enumeration mapping: validate logical value, translate to
        // physical representation string, coerce to `rep_simple_type`, and serialize via `wire_plan`.
        if let Some(dfdl_sir::semantic::PhysicalCodecPlan::RepType {
            logical_type,
            rep_simple_type,
            wire_plan,
        }) = self.schema.codec_plan(term.id)
        {
            self.validate_unparse_facets_and_fixed(term, val_ref, &elem.name, false)?;
            let rep_st = rep_simple_type.unwrap_or(*logical_type);
            let rep_val = Self::map_logical_to_rep_value(term, val_ref, rep_st, positive_int)?;
            return self.unparse_simple_value_with_resolved_plan(
                Some(wire_plan.as_ref()),
                &rep_val,
                term,
                Some(rep_st),
            );
        }

        // Standard simple element path: validate facets/fixed and emit physical value,
        // attaching schema QName & file location on error if not already present.
        self.validate_unparse_facets_and_fixed(term, val_ref, &elem.name, true)?;
        self.unparse_simple_value_for_term(term, val_ref, term.simple_type())
            .map_err(|e| {
                // Annotate error once with element QName and schema source name (`with_schema_context` prevents duplicate wrapping).
                if !e.has_schema_context() {
                    let qname = self.schema.format_element_qname(term, &elem.name);
                    let loc_ctx = self
                        .schema
                        .source_name()
                        .map_or_else(String::new, |s| alloc::format!(" Location in {}", s));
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

    /// Unparses an element whose infoset state is `Empty`, `NoValue`, or `Absent`.
    ///
    /// Delegates complex elements to `unparse_complex_element_content`. For simple elements,
    /// resolves the fallback payload per DFDL §9.4.3:
    /// - When `is_empty_state` (`ElementState::Empty`): `""` for `xs:string`, empty bytes for
    ///   `xs:hexBinary`, otherwise `effective_default_value()`.
    /// - When `NoValue`/`Absent`: `effective_default_value()` first, falling back to `""` /
    ///   empty bytes for `xs:string` / `xs:hexBinary`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm`.
    /// * `elem` - Infoset element node.
    /// * `is_empty_state` - `true` for `ElementState::Empty`, `false` for `NoValue`/`Absent`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a non-string, non-hexBinary simple element has no
    /// value and no default value, or if validation/serialization fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Empty and default values on unparse)
    fn unparse_empty_or_default_element_content(
        &mut self,
        term: &SemanticTerm,
        elem: &InfosetElement,
        is_empty_state: bool,
    ) -> DFDLResult<()> {
        if !term.is_element() {
            return Ok(());
        }
        // Complex elements ignore `is_empty_state` and recurse into their model group.
        if let Some(child_id) = term.complex_child_id() {
            return self.unparse_complex_element_content(term, child_id, elem);
        }
        let eff_default = term.effective_default_value();
        let st_opt = term.simple_type();
        // Resolve empty-string / empty-hexBinary vs schema default according to state.
        let fallback_val = if is_empty_state {
            // `ElementState::Empty` uses zero-length representation for string/hexBinary, else default.
            match st_opt {
                Some(dfdl_core::infoset::DfdlSimpleType::String) => {
                    Some(DfdlValue::String(alloc::string::String::new()))
                }
                Some(dfdl_core::infoset::DfdlSimpleType::HexBinary) => {
                    Some(DfdlValue::HexBinary(alloc::vec![]))
                }
                _ => eff_default.cloned(),
            }
        } else if let Some(def) = eff_default {
            // `NoValue` / `Absent` prefers explicit schema `default`/`fixed` value first.
            Some(def.clone())
        } else {
            // Without an explicit default, absent strings/hexBinary still default to empty.
            match st_opt {
                Some(dfdl_core::infoset::DfdlSimpleType::String) => {
                    Some(DfdlValue::String(alloc::string::String::new()))
                }
                Some(dfdl_core::infoset::DfdlSimpleType::HexBinary) => {
                    Some(DfdlValue::HexBinary(alloc::vec![]))
                }
                _ => None,
            }
        };
        // Non-string/non-hexBinary simple types without a value or default cannot be serialized.
        let Some(ref val) = fallback_val else {
            let msg = if is_empty_state {
                alloc::format!(
                    "Unparse Error: Empty non-string simple element '{}' requires a value or default",
                    term.name.local_name
                )
            } else {
                alloc::format!(
                    "Unparse Error: Non-string simple element '{}' has no value and no default",
                    term.name.local_name
                )
            };
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::General, &msg));
        };
        // Validate domain constraints on the resolved default/empty simple value.
        if let Some(ref st) = st_opt {
            validate_unparse_value_sir(
                val,
                st,
                self.schema,
                term,
                self.schema.max_hex_binary_length_in_bytes(),
            )?;
        }
        // Record facet/`fixed` validation diagnostics (if active) and serialize the physical payload.
        self.validate_unparse_facets_and_fixed(term, val, &elem.name, false)?;
        self.unparse_simple_value_for_term(term, val, st_opt)
    }

    /// Serializes a complex element's model-group content, handling `lengthKind="prefixed"` and
    /// explicit-length overflow/fillByte padding.
    ///
    /// - For `LengthKind::Prefixed`: uses `unparse_with_prefix_length_exact` (with static bit-width
    ///   hint when available from `TermAnalysis`) and asserts all `elem.children` were consumed.
    /// - For `LengthKind::Explicit` / `Pattern`: temporarily isolates `active_delimiters`,
    ///   resets `child_cursor = 0` for `elem`'s children, verifies no trailing unconsumed
    ///   children remain, and for `Explicit` checks `consumed_bits <= target_bits` while padding
    ///   any deficit with `fillByte` before right framing.
    ///
    /// # Arguments
    ///
    /// * `term` - Complex element `SemanticTerm`.
    /// * `child_id` - `NodeId` of the complex type's root model group (`Sequence` or `Choice`).
    /// * `elem` - Complex `InfosetElement` owning the child elements to unparse.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if unexpected trailing child elements remain in `elem`
    /// or if serialized content exceeds `dfdl:length` under `lengthKind="explicit"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:lengthKind="explicit"` for complex elements)
    fn unparse_complex_element_content(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        // Enforce symmetric complex-element nesting depth cap matching `ParserEngine`.
        let next_depth = self.current_nesting_depth.saturating_add(1);
        if !self.limits.check_nesting(next_depth) {
            return Err(DFDLError::limit_static(
                dfdl_core::LimitKind::NestingDepth,
                "Unparser nesting depth limit exceeded",
            ));
        }
        self.current_nesting_depth = next_depth;
        // Run content unparsing in a closure so `current_nesting_depth` always unwinds.
        let inner_res = self.unparse_complex_element_content_inner(term, child_id, elem);
        self.current_nesting_depth = self.current_nesting_depth.saturating_sub(1);
        inner_res
    }

    /// Inner body of `unparse_complex_element_content` run under the nesting-depth guard.
    fn unparse_complex_element_content_inner(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        elem: &InfosetElement,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        let eff_enc_for_len = *self.eff_encoding_ref(term);
        let is_var_width_chars = term.framing.length_units == LengthUnits::Characters
            && (eff_enc_for_len.is_variable_width()
                || (eff_enc_for_len.is_utf16()
                    && term.framing.utf16_width == Utf16Width::Variable));
        if eff_len_kind == LengthKind::Prefixed {
            // Use compile-time exact bit width only when constant and not variable-width chars.
            let exact_bits = if is_var_width_chars {
                None
            } else {
                self.schema
                    .term_analysis(term.id)
                    .and_then(dfdl_sir::semantic::TermAnalysis::constant_content_and_value_bits)
            };
            let is_eff_text = term.framing.length_units == LengthUnits::Characters;
            return self.unparse_with_prefix_length_exact(term, is_eff_text, exact_bits, |sub| {
                // Save and reset `child_cursor` and `active_delimiters` so direct-emit fast path
                // behaves identically to `fork_scratch` and non-prefixed complex unparsing (`AUD-C03`).
                let prev_cursor = sub.child_cursor;
                let prev_delims = core::mem::take(&mut sub.active_delimiters);
                sub.child_cursor = 0;
                // Serialize the complex type's model group into the prefix-length sub-writer (or direct writer).
                let body_res = (|| {
                    sub.unparse_term(child_id, elem)?;
                    // Verify the model group consumed every child present on `elem`.
                    if let Some(unconsumed) = elem.children.get(sub.child_cursor) {
                        let unconsumed_name = match unconsumed {
                            InfosetNode::Element(e) => e.name.clark_notation(),
                        };
                        let elem_name = elem.name.clark_notation();
                        let msg = alloc::format!(
                            "Unparse Error: expected element end for '{}', but received element start '{}'",
                            elem_name, unconsumed_name
                        );
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::MissingInfosetElement, &msg));
                    }
                    Ok(())
                })();
                sub.child_cursor = prev_cursor;
                sub.active_delimiters = prev_delims;
                body_res
            });
        } else if eff_len_kind == LengthKind::Explicit && is_var_width_chars {
            // Per GFD.240 §12.3.3 / §12.3.7.3: unparse variable-width character-counted complex
            // content into a scratch buffer to count Unicode scalar values before padding/splicing.
            let target_chars_opt = self.resolve_explicit_length(term)?;
            let content_start_bit = self.writer.position().0;
            let init_bo = self.writer.bit_order();
            let eff_bo = self.eff_byte_order(term);
            let sink = VecByteSink::new();
            let mut sub_writer = dfdl_core::io::bitstream::BitWriter::with_bit_offset(
                sink,
                init_bo,
                eff_bo,
                content_start_bit,
            );
            let mut sub = self.fork_scratch(&mut sub_writer);
            sub.child_cursor = 0;
            sub.active_delimiters.clear();
            let term_res = sub.unparse_term(child_id, elem);
            let inner_cursor = sub.child_cursor;
            let sub_vmap = sub.active_variable_map.take();
            let sub_ovc = core::mem::take(&mut sub.ovc_values).into_map();
            let sub_bits = core::mem::take(&mut sub.unparsed_start_bits);
            let sub_val_errs = core::mem::take(&mut sub.diagnostics.errors);
            let sub_val_dropped = sub.diagnostics.errors_dropped;
            let sub_warns = core::mem::take(&mut sub.diagnostics.warnings);
            let sub_cache = core::mem::take(&mut *sub.content_length_cache.borrow_mut());
            drop(sub);
            term_res?;
            if let Some(unconsumed) = elem.children.get(inner_cursor) {
                let unconsumed_name = match unconsumed {
                    InfosetNode::Element(e) => e.name.clark_notation(),
                };
                let elem_name = elem.name.clark_notation();
                let msg = alloc::format!(
                    "Unparse Error: expected element end for '{}', but received element start '{}'",
                    elem_name,
                    unconsumed_name
                );
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::MissingInfosetElement,
                    &msg,
                ));
            }
            let payload_bits = sub_writer.position().0.saturating_sub(content_start_bit);
            let end_bo = sub_writer.bit_order();
            if payload_bits > 0 {
                sub_writer.flush()?;
            }
            let payload_bytes = sub_writer.into_sink().into_vec();
            let emitted_chars = self.count_payload_length_units(
                &payload_bytes,
                payload_bits,
                content_start_bit % 8,
                init_bo,
                end_bo,
                term,
            );
            if let Some(target_chars) = target_chars_opt {
                if emitted_chars > target_chars {
                    let msg = alloc::format!(
                        "Unparse Error: Complex element '{}' content length ({} characters) exceeds explicit length ({} characters)",
                        elem.name.local_name, emitted_chars, target_chars
                    );
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::ValueOutOfRange,
                        &msg,
                    ));
                }
            }
            // Commit scratch side effects and splice emitted payload bits.
            if sub_vmap.is_some() {
                self.active_variable_map = sub_vmap;
            }
            for (k, v) in sub_ovc {
                self.ovc_values.insert(k, v);
            }
            if self.schema.needs_unparsed_start_bits() {
                for (k, v) in sub_bits {
                    self.unparsed_start_bits.insert(k, v);
                }
            }
            for err in sub_val_errs {
                self.diagnostics.push_error(err);
            }
            self.diagnostics.errors_dropped = self
                .diagnostics
                .errors_dropped
                .saturating_add(sub_val_dropped);
            self.diagnostics.warnings.extend(sub_warns);
            *self.content_length_cache.borrow_mut() = sub_cache;
            if payload_bits > 0 {
                suspensions::write_bit_chunk(
                    self.writer,
                    &payload_bytes,
                    payload_bits,
                    content_start_bit % 8,
                    init_bo,
                    end_bo,
                )?;
            }
            if let Some(target_chars) = target_chars_opt {
                if emitted_chars < target_chars {
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let unit_bits = if eff_enc_for_len.is_utf16() { 16 } else { 8 };
                    let pad_bits = target_chars
                        .saturating_sub(emitted_chars)
                        .saturating_mul(unit_bits);
                    let fill = self.eff_fill_byte_value(term)?;
                    write_fill_padding(self.writer, fill, pad_bits)?;
                }
            }
        } else {
            // Per GFD.240 §12.3.7.3:
            // When unparsing a complex element with dfdl:lengthKind 'explicit':
            // - The content of the complex element is unparsed.
            // - If content length > explicit length, it is an Unparse Error.
            // - If content length < explicit length, the remaining bits are
            //   filled with fillByte before any right framing (terminator/trailingSkip).
            let explicit_bits = if eff_len_kind == LengthKind::Explicit {
                if let Some(l) = self.resolve_explicit_length(term)? {
                    // Convert resolved `dfdl:length` into bits according to `dfdl:lengthUnits`.
                    let bits = match term.framing.length_units {
                        LengthUnits::Bits => l,
                        LengthUnits::Bytes => l.saturating_mul(8),
                        LengthUnits::Characters => {
                            // Variable-width character encodings on explicit complex elements were rejected in `prepare_element_framing_and_delims`.
                            let eff_enc = self.eff_encoding_ref(term);
                            l.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(eff_enc))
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
            // Bounded complex lengths (`Explicit`, `Pattern`) hide enclosing delimiters from children.
            let saved_bounded_delims =
                if matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Pattern) {
                    Some(core::mem::take(&mut self.active_delimiters))
                } else {
                    None
                };
            // Save parent `child_cursor` and reset to 0 for traversing `elem.children`.
            let prev_cursor = self.child_cursor;
            self.child_cursor = 0;
            let term_res = self.unparse_term(child_id, elem);
            let inner_cursor = self.child_cursor;
            // Restore parent cursor and outer delimiters before propagating any inner error.
            self.child_cursor = prev_cursor;
            if let Some(d) = saved_bounded_delims {
                self.active_delimiters = d;
            }
            term_res?;
            // Reject extra infoset children not matched by the complex type's model group.
            if let Some(unconsumed) = elem.children.get(inner_cursor) {
                let unconsumed_name = match unconsumed {
                    InfosetNode::Element(e) => e.name.clark_notation(),
                };
                let elem_name = elem.name.clark_notation();
                let msg = alloc::format!(
                    "Unparse Error: expected element end for '{}', but received element start '{}'",
                    elem_name,
                    unconsumed_name
                );
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::MissingInfosetElement,
                    &msg,
                ));
            }

            // Enforce explicit bit target: fail on overflow, pad deficit with `fillByte`.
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
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::ValueOutOfRange,
                        &msg,
                    ));
                }
                if consumed_bits < target_bits {
                    // Ensure writer bitOrder matches complex element before writing trailing `fillByte` bits.
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let pad_bits = target_bits.saturating_sub(consumed_bits);
                    let fill = self.eff_fill_byte_value(term)?;
                    write_fill_padding(self.writer, fill, pad_bits)?;
                }
            }
        }
        Ok(())
    }

    /// Emits Mandatory Text Alignment (MTA) fill bits before a non-empty delimiter per DFDL §12.1.2.
    ///
    /// When the effective encoding requires alignment (`mta_bits > 1`, typically 8 bits for
    /// byte-oriented encodings or 16/32 bits for UTF-16/UTF-32) and the writer is misaligned:
    /// - Under `AlignmentKind::Automatic`: pads with `fillByte` to the next `mta_bits` boundary.
    /// - Under `AlignmentKind::Manual`: returns `DFDLErrorKind::Unparse` with `DFDLErrorCode::NotByteAligned`.
    ///
    /// # Arguments
    ///
    /// * `term` - `SemanticTerm` owning the delimiter and encoding/alignment properties.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` (`NotByteAligned`) when `alignmentKind="manual"` and
    /// `self.writer` is not aligned to `mta_bits`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    pub(crate) fn align_for_delimiter(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        let eff_enc = self.eff_encoding_ref(term);
        let mta_bits = dfdl_core::encoding::encoding_mandatory_alignment_bits(eff_enc);
        if mta_bits > 1 {
            let current_pos = self.writer.position().0;
            let rem = current_pos.checked_rem(mta_bits).unwrap_or(0);
            if rem > 0 {
                if term.framing.alignment_kind == AlignmentKind::Automatic {
                    let pad = mta_bits.saturating_sub(rem);
                    let fill = self.eff_fill_byte_value(term)?;
                    write_fill_padding(self.writer, fill, pad)?;
                } else {
                    // DFDL error diagnostics report 1-based bit positions (`current_pos + 1`).
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::General,
                        &alloc::format!(
                            "Unparse Error: charset not byte aligned: current bit position is {}",
                            current_pos.saturating_add(1)
                        ),
                    )
                    .with_code(dfdl_core::error::DFDLErrorCode::NotByteAligned));
                }
            }
        }
        Ok(())
    }

    /// SIR-native check determining whether `term` always emits padding or fill bytes when unparsing.
    ///
    /// Used by `is_empty_element_content_unparse` to ensure padded fields (e.g., `textPadKind="padChar"`
    /// with positive `minLength`/`length`, or `xs:hexBinary` with positive `explicit` length) are
    /// never misclassified as empty representations under `dfdl:emptyValueDelimiterPolicy`.
    ///
    /// # Arguments
    ///
    /// * `term` - Simple element `SemanticTerm`.
    /// * `explicit_len` - Optional dynamically resolved `dfdl:length` value when `lengthKind="explicit"`.
    ///
    /// # Returns
    ///
    /// `true` if `term` guarantees non-zero padding/fill output even for an empty logical value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`emptyValueDelimiterPolicy`)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textPadKind` and `textOutputMinLength`)
    pub(crate) fn element_will_pad_unparse_sir(
        term: &SemanticTerm,
        explicit_len: Option<usize>,
    ) -> bool {
        let f = &term.framing;
        // Extract XSD length facets from compiled validation constraints.
        let facets = term
            .validation()
            .and_then(|v| v.constraints.as_deref())
            .and_then(|c| c.facets.as_ref());
        let min_length = facets.and_then(|x| x.min_length);
        let max_length = facets.and_then(|x| x.max_length);
        let length_facet = facets.and_then(|x| x.length);
        match term.simple_type() {
            Some(dfdl_core::infoset::DfdlSimpleType::HexBinary) => {
                // `xs:hexBinary` pads to positive facets (Delimited/Prefixed/Pattern/EndOfParent/Implicit)
                // or positive explicit length (`explicit_len` overrides static `f.explicit_length`).
                (matches!(
                    f.length_kind,
                    LengthKind::Delimited
                        | LengthKind::Prefixed
                        | LengthKind::Pattern
                        | LengthKind::EndOfParent
                ) && min_length.or(length_facet).is_some_and(|l| l > 0))
                    || (f.length_kind == LengthKind::Implicit
                        && length_facet
                            .or(max_length)
                            .or(min_length)
                            .is_some_and(|l| l > 0))
                    || (f.length_kind == LengthKind::Explicit
                        && explicit_len.or(f.explicit_length).is_some_and(|l| l > 0))
            }
            Some(dfdl_core::infoset::DfdlSimpleType::String) => {
                // `xs:string` pads when `textPadKind="padChar"` (or `fillByte` defined for Implicit/Explicit)
                // and a positive minimum/implicit/explicit target length applies.
                let min_len = min_length.or(length_facet).unwrap_or(0);
                // Implicit-length strings derive target width from `maxLength` or `length` facets.
                let implicit_str_len = if f.length_kind == LengthKind::Implicit {
                    max_length.or(length_facet)
                } else {
                    None
                };
                (min_len > 0
                    && f.text_pad_kind == TextPadKind::PadChar
                    && matches!(
                        f.length_kind,
                        LengthKind::Delimited
                            | LengthKind::Prefixed
                            | LengthKind::Pattern
                            | LengthKind::EndOfParent
                    ))
                    || (f.length_kind == LengthKind::Implicit
                        && implicit_str_len.is_some_and(|l| l > 0)
                        && (f.text_pad_kind == TextPadKind::PadChar || f.fill_byte_defined))
                    || (f.length_kind == LengthKind::Explicit
                        && explicit_len.or(f.explicit_length).is_some_and(|l| l > 0)
                        && (f.text_pad_kind == TextPadKind::PadChar || f.fill_byte_defined))
            }
            _ => {
                // Non-string/non-hexBinary simple types pad via `textOutputMinLength` or explicit padded length.
                (f.text_output_min_length > 0
                    && f.text_pad_kind == TextPadKind::PadChar
                    && matches!(
                        f.length_kind,
                        LengthKind::Delimited
                            | LengthKind::Prefixed
                            | LengthKind::Pattern
                            | LengthKind::EndOfParent
                    ))
                    || (f.length_kind == LengthKind::Explicit
                        && explicit_len.or(f.explicit_length).is_some_and(|l| l > 0)
                        && (f.text_pad_kind == TextPadKind::PadChar || f.fill_byte_defined))
            }
        }
    }

    /// Returns `true` when an unparsed non-nil simple element produces empty content (zero content bits)
    /// so `dfdl:emptyValueDelimiterPolicy` governs initiator/terminator emission.
    ///
    /// Returns `false` unconditionally for complex elements, measurement placeholders, `xs:string`
    /// with `escapeKind="escapeBlock"` and `generateEscapeBlock="always"`, elements that will
    /// pad (`element_will_pad_unparse_sir`), and non-empty string/hexBinary or typed scalar values.
    ///
    /// # Arguments
    ///
    /// * `term` - Element `SemanticTerm`.
    /// * `elem` - Infoset element occurrence.
    /// * `ovc_resolved` - Pre-evaluated `outputValueCalc` result and placeholder flag, if any.
    ///
    /// # Returns
    ///
    /// `true` if serialized content is zero-length and `emptyValueDelimiterPolicy` applies.
    ///
    /// # Errors
    ///
    /// Propagates errors from `resolve_explicit_length` when dynamic `dfdl:length` expressions
    /// must be evaluated to determine whether padding applies.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty representation)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:emptyValueDelimiterPolicy`)
    fn is_empty_element_content_unparse(
        &mut self,
        term: &SemanticTerm,
        elem: &InfosetElement,
        ovc_resolved: Option<&(DfdlValue, bool)>,
    ) -> DFDLResult<bool> {
        // DFDL §12.3.1: emptyValueDelimiterPolicy applies strictly to simple elements.
        let is_hex_binary = match &term.kind {
            SemanticTermKind::ComplexElement { .. } => return Ok(false),
            SemanticTermKind::SimpleElement {
                simple_type: dfdl_core::infoset::DfdlSimpleType::HexBinary,
                ..
            } => true,
            _ => false,
        };
        // Measurement placeholders always stand in for non-empty fixed-width values.
        if let Some((_, true)) = ovc_resolved {
            return Ok(false);
        }
        // Escape block with `generateEscapeBlock="always"` emits block delimiters even for "".
        let is_string_escape_block_always = term.simple_type()
            == Some(dfdl_core::infoset::DfdlSimpleType::String)
            && term.escape_scheme(self.schema).is_some_and(|es| {
                es.escape_kind == EscapeKind::EscapeBlock
                    && es.generate_escape_block == GenerateEscapeBlock::Always
            });
        if is_string_escape_block_always {
            return Ok(false);
        }
        // Evaluate dynamic `dfdl:length` only when padding/fill could turn an empty value non-empty.
        let explicit_len = if self.eff_length_kind(term) == LengthKind::Explicit
            && (is_hex_binary
                || self.eff_text_pad_kind(term) == TextPadKind::PadChar
                || term.framing.fill_byte_defined)
        {
            self.resolve_explicit_length(term)?
        } else {
            self.eff_explicit_length_const(term)
        };
        if Self::element_will_pad_unparse_sir(term, explicit_len) {
            return Ok(false);
        }
        // Check OVC-computed string/hexBinary emptiness first when OVC is active.
        if let Some((ovc_val, _)) = ovc_resolved {
            return Ok(match ovc_val {
                DfdlValue::String(s) => s.is_empty(),
                DfdlValue::HexBinary(b) => b.is_empty(),
                _ => false,
            });
        }
        // Otherwise inspect the infoset element's state and schema default.
        Ok(match &elem.state {
            ElementState::Value(DfdlValue::String(s)) => s.is_empty(),
            ElementState::Value(DfdlValue::HexBinary(b)) => b.is_empty(),
            ElementState::Empty => match &term.kind {
                SemanticTermKind::SimpleElement { simple_type, .. } => match simple_type {
                    // Empty-state strings and hexBinary serialize as 0 bytes when unpadded.
                    dfdl_core::infoset::DfdlSimpleType::String
                    | dfdl_core::infoset::DfdlSimpleType::HexBinary => true,
                    // Other simple types are empty only if no schema default will be substituted.
                    _ => term.effective_default_value().is_none(),
                },
                SemanticTermKind::ComplexElement { .. } => true,
                _ => false,
            },
            ElementState::NoValue | ElementState::Absent => match &term.kind {
                SemanticTermKind::SimpleElement { simple_type, .. } => match simple_type {
                    // Absent strings are empty unless a non-empty schema default exists.
                    dfdl_core::infoset::DfdlSimpleType::String => {
                        match term.effective_default_value() {
                            Some(DfdlValue::String(s)) => s.is_empty(),
                            Some(_) => false,
                            None => true,
                        }
                    }
                    // Absent hexBinary is empty unless a non-empty schema default exists.
                    dfdl_core::infoset::DfdlSimpleType::HexBinary => {
                        match term.effective_default_value() {
                            Some(DfdlValue::HexBinary(b)) => b.is_empty(),
                            Some(_) => false,
                            None => true,
                        }
                    }
                    // Numeric/boolean/calendar types are never empty when defaulted; only when undotted/no-default.
                    _ => term.effective_default_value().is_none(),
                },
                _ => false,
            },
            _ => false,
        })
    }

    /// Test-helper accessor indicating whether the variable map was lazily materialized.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[must_use]
    pub fn has_active_variable_map(&self) -> bool {
        self.active_variable_map.is_some()
    }
}

#[cfg(test)]
mod state_substruct_tests {
    use super::{FusedExecTelemetry, UnparseDiagnostics};

    /// Verifies default initialization on unparser state sub-structs.
    #[test]
    fn test_unparser_state_substructs() {
        let diag = UnparseDiagnostics::default();
        assert!(diag.errors.is_empty());
        assert_eq!(diag.errors_dropped, 0);
        assert!(diag.warnings.is_empty());

        let tel = FusedExecTelemetry::default();
        assert!(!tel.force_general_exec);
        assert_eq!(tel.hits, 0);
        assert_eq!(tel.fallbacks, 0);

        let mut d = UnparseDiagnostics::default();
        d.push_error(dfdl_core::DFDLError::validation(
            dfdl_core::ValidationKind::MinOccurs,
            "count below minOccurs",
        ));
        assert_eq!(d.errors.len(), 1);
        assert_eq!(d.errors_dropped, 0);
    }
}
