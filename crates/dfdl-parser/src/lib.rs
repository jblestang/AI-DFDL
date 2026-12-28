//! DFDL runtime streaming parser engine.
//!
//! Coordinates schema-driven, single-pass streaming parsing over a `BitReader`
//! backed by a `ByteSource`, emitting infoset events into an
//! `InfosetBuilder` while strictly operating under `#![no_std]` + `alloc`.
//!
//! # Architecture Role
//!
//! `ParserEngine` is the central coordinator for the parser kernel (`crates/dfdl-core/src/kernel/parser`):
//!
//! - **Term dispatch**: `ParserEngine::parse_term` and its internal parent-context entry point
//!   select between the Phase B fused fixed-binary sequence fast path and general term execution
//!   across elements (`element`), sequences and choices (`groups`), and group references.
//! - **Framing and alignment**: Applies DFDL left/right framing (`leadingSkip`, `alignment`,
//!   `bitOrder` validation, `trailingSkip`), mandatory text alignment, and bounded length scopes.
//! - **Speculative backtracking**: Maintains the Point-of-Uncertainty (`pou_stack`) and delegates
//!   checkpoint capture/rollback to `checkpoint`.
//! - **Dynamic properties and variables**: Evaluates runtime expressions (`encoding`, `byteOrder`,
//!   boolean/number/calendar properties, `dfdl:setVariable`, `dfdl:newVariableInstance`) without
//!   mutating compiled `SemanticSchema` metadata.
//! - **Delimiter and layer scoping**: Tracks enclosing `in_scope_delimiters`,
//!   `in_scope_terminators`, bounded-scope termination isolation, and sub-stream execution for
//!   DFDL layers (`run_sub_engine`).
//!
//! # Key Invariants
//!
//! - `delim_encoding`, `delim_ignore_case`, `dynamic_overrides`, `current_term_id`, and
//!   `in_hidden_group` are lexically scoped per term via save/restore across `parse_term_inner_with_parent`.
//! - `dfdl:bitOrder` transitions on `BitReader` are only permitted on byte boundaries (`alignment_bit_position() % 8 == 0`).
//! - `dfdl:newVariableInstance` bindings pushed before a term body are always popped on exit, even on error.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Overview of Parsing and Unparsing)
//! - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Parsing Overview)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Error Classifications)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement Evaluation Order)
//! - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Byte Order, Bit Order, Encoding)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::events::InfosetEvent;
use dfdl_core::infoset::{DfdlValue, InfosetBuilder, InfosetDocument, ParseInfosetSink};
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::traits::ByteSource;
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm, SemanticTermKind};
use dfdl_sir::types::{LengthUnits, NodeId};

// Direct zero-allocation parsing into flat `InfosetArena`.
pub(crate) mod arena;
pub use arena::{parse_into_arena, parse_into_arena_with_reference_year};

/// Returns `true` when `schema` requires a full `InfosetBuilder` tree during general parsing
/// (XPath expressions in `expr_inventory` or `dfdl:occursStopValue` comparisons).
///
/// Schemas returning `false` (including delimited text CSV, escape schemes, unordered sequences,
/// hidden groups, nils, and calendars) can stream directly into `InfosetArena` (**ArenaSink**)
/// or `NullInfosetSink` (**NullSink**) with zero `InfosetDocument` allocation.
#[inline]
#[must_use]
pub fn schema_needs_tree_builder_for_sink(schema: &SemanticSchema) -> bool {
    // O(1) read of precomputed `SchemaCapabilities::NEEDS_INFOSET_TREE` (`M01`).
    schema.capabilities().needs_infoset_tree()
}

/// Parses a DFDL document from a [`BitReader<B>`] into an owned [`InfosetDocument`].
///
/// Convenience wrapper over [`ParserEngine::new`] and [`ParserEngine::parse_document`].
/// For zero-allocation, low-latency steady-state parsing on eligible schemas, use
/// [`parse_into_arena`].
///
/// # Arguments
/// - `schema`: Compiled schema (`&SemanticSchema` or wrapper implementing `AsRef<SemanticSchema>`).
/// - `reader`: Mutable [`BitReader<B>`] positioned at the start of the input payload.
///
/// # Errors
/// Propagates any parse, schema definition, validation, or implementation-limit [`DFDLError`].
///
/// # Normative References
/// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Parsing Overview)
#[inline]
pub fn parse_document<'a, B: ByteSource + 'a, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &'a S,
    reader: &'a mut BitReader<B>,
) -> DFDLResult<InfosetDocument> {
    let mut parser = ParserEngine::new(schema.as_ref(), reader);
    parser.parse_document()
}
// Binary scalar and byte-array element parsing helpers.
pub(crate) mod binary;
// Calendar (`xs:date`, `xs:time`, `xs:dateTime`) text and binary parsing helpers.
pub(crate) mod calendar;
// Backtracking checkpoint capture, rollback modes, and PoU stack guards.
pub(crate) mod checkpoint;
// Initiator, separator, and terminator scanning and matching routines.
pub(crate) mod delimiters;
// Simple and complex element framing, nil handling, assertions, and validation.
pub(crate) mod element;
// Sequence, choice, unordered-sequence, and group-reference parsing routines.
pub(crate) mod groups;
// Text and binary numeric parsing, ICU-style patterns, and BCD/packed decimals.
pub(crate) mod numbers;
// Shared half-even / decimal rounding helpers used by both parser and unparser.
pub(crate) use dfdl_kernel::shared::rounding;
// Text string extraction, padding/trimming, escape schemes, and entity handling.
pub(crate) mod text;
// Parser unit test suite covering framing, backtracking, delimiters, and expressions.
#[cfg(test)]
mod tests;

/// DFDL validation mode shared across parser and unparser kernels.
pub use dfdl_core::kernel::ValidationMode;

/// Classification of a Point of Uncertainty (PoU) pushed onto `ParserEngine::pou_stack`.
///
/// A PoU marks a speculative parse boundary where a processing error triggers backtracking
/// unless the PoU has already been discriminated by an assertion/discriminator or a matching
/// initiator under `dfdl:initiatedContent="yes"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PouKind {
    /// Choice branch Point of Uncertainty created while evaluating an `xs:choice` alternative.
    Choice {
        /// `true` when the enclosing `xs:choice` declares `dfdl:initiatedContent="yes"`.
        initiated_content: bool,
    },
    /// Occurrence Point of Uncertainty for an optional element (`minOccurs="0"`) or speculative array occurrence.
    Occurrence {
        /// `true` when the immediately enclosing sequence or unordered sequence declares `dfdl:initiatedContent="yes"`.
        initiated_content: bool,
    },
}

/// Backtracking frame stored on `ParserEngine::pou_stack` for an active Point of Uncertainty.
///
/// Tracks the PoU classification (`kind`) and whether a `<dfdl:discriminator>` expression or
/// initiated-content initiator match has resolved the PoU so errors inside it become fatal to
/// the enclosing scope instead of backtracking.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
/// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Resolving Points of Uncertainty)
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointOfUncertainty {
    /// Category of the Point of Uncertainty (`Choice` or `Occurrence`) and its `initiatedContent` setting.
    pub(crate) kind: PouKind,
    /// `true` once a discriminator or matching initiator resolves this PoU, preventing further backtracking at this frame.
    pub(crate) is_discriminated: bool,
}

/// Sparse per-term runtime property overrides evaluated from DFDL expressions.
///
/// Stored directly on `ParserEngine` and swapped in/out around each `parse_term_inner_with_parent`
/// call so dynamic properties never require cloning static `SemanticTerm` format records.
///
/// # Normative References
///
/// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Property Scoping and Expressions)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Byte Order and Encoding)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
#[derive(Debug, Clone, Default)]
pub(crate) struct DynamicPropOverrides {
    /// Dynamically evaluated `dfdl:byteOrder` override for the active term, if any.
    pub(crate) byte_order: Option<dfdl_core::io::traits::ByteOrder>,
    /// Dynamically evaluated or unsignaled-UTF-resolved `dfdl:encoding` override for the active term, if any.
    pub(crate) encoding: Option<dfdl_core::encoding::EncodingKind>,
    /// Dynamically evaluated `dfdl:textBooleanTrueRep` override for the active simple element.
    pub(crate) text_boolean_true_rep: Option<String>,
    /// Dynamically evaluated `dfdl:textBooleanFalseRep` override for the active simple element.
    pub(crate) text_boolean_false_rep: Option<String>,
    /// Dynamically evaluated `dfdl:textStandardExponentRep` override for the active simple element.
    pub(crate) text_standard_exponent_rep: Option<String>,
    /// Dynamically evaluated `dfdl:calendarLanguage` override for the active calendar element.
    pub(crate) calendar_language: Option<String>,
    /// Dynamically evaluated `dfdl:calendarTimeZone` override for the active calendar element.
    pub(crate) calendar_time_zone: Option<String>,
    /// Dynamically evaluated `dfdl:binaryFloatRep` override for the active binary float element.
    pub(crate) binary_float_rep: Option<dfdl_sir::types::BinaryFloatRep>,
}

// Re-export checkpoint primitives so parser submodules share one import surface.
pub(crate) use checkpoint::{ParserCheckpoint, PouToken, RollbackMode};

impl DynamicPropOverrides {
    /// Returns `true` when all dynamic property override slots are `None`.
    ///
    /// Used on hot paths to skip override inspection when a term relies purely on static schema properties.
    ///
    /// # Returns
    ///
    /// `true` if no overrides are set; `false` otherwise.
    #[inline]
    pub(crate) const fn is_empty(&self) -> bool {
        // Check every optional override slot without allocating.
        self.byte_order.is_none()
            && self.encoding.is_none()
            && self.text_boolean_true_rep.is_none()
            && self.text_boolean_false_rep.is_none()
            && self.text_standard_exponent_rep.is_none()
            && self.calendar_language.is_none()
            && self.calendar_time_zone.is_none()
            && self.binary_float_rep.is_none()
    }

    /// Borrows the dynamically overridden encoding if present, falling back to `term`'s static encoding.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled `SemanticSchema` owning the interned `EncodingKind` table.
    /// * `term` - Active `SemanticTerm` whose `framing.encoding_id` supplies the static fallback.
    ///
    /// # Returns
    ///
    /// Borrowed reference to the effective `EncodingKind` without cloning.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding)
    #[inline]
    pub(crate) fn encoding_or_term<'r>(
        &'r self,
        schema: &'r SemanticSchema,
        term: &SemanticTerm,
    ) -> &'r dfdl_core::encoding::EncodingKind {
        // Prefer the runtime expression override (or resolved unsignaled UTF) over the static pool entry.
        self.encoding
            .as_ref()
            .unwrap_or_else(|| schema.encoding(term.framing.encoding_id))
    }
}

/// Preserves fatal errors (`SchemaDefinition`, `ImplementationLimit`, `TypeError`,
/// `InternalInvariant`) unchanged while wrapping non-fatal processing errors as `DFDLErrorKind::Parse`.
///
/// Prevents enclosing Points of Uncertainty from catching resource exhaustion or schema errors
/// and silently backtracking into alternate branches (`AUD-F03`, `AUD-F08`).
#[inline]
pub(crate) fn preserve_fatal_or_parse(
    err: DFDLError,
    build_msg: impl FnOnce(&DFDLError) -> alloc::string::String,
) -> DFDLError {
    if err.is_fatal() {
        err
    } else {
        DFDLError::parse(dfdl_core::ParseKind::InputSourceError, &build_msg(&err))
    }
}

/// Active delimiter/terminator stacks and active character-matching settings for text scanning.
#[derive(Debug, Clone)]
pub(crate) struct DelimiterScope {
    /// Stack of active enclosing delimiters (separators and mirrored terminators) checked during text scanning.
    pub(crate) in_scope_delimiters: Vec<dfdl_sir::semantic::InScopeDelimiter>,
    /// Stack of active enclosing terminators protecting outer group/element boundaries.
    pub(crate) in_scope_terminators: Vec<dfdl_sir::semantic::InScopeDelimiter>,
    /// Number of enclosing bounded complex elements that cleared outer `in_scope_terminators`.
    pub(crate) outer_bounded_terminators: usize,
    /// Encoding of the term being parsed, so delimiters are matched in its character width.
    pub(crate) encoding: dfdl_core::encoding::EncodingKind,
    /// Case sensitivity of the term being parsed (`dfdl:ignoreCase`).
    pub(crate) ignore_case: bool,
}

impl Default for DelimiterScope {
    /// Initializes an empty delimiter scope with UTF-8 case-sensitive matching.
    #[inline]
    fn default() -> Self {
        Self {
            in_scope_delimiters: Vec::new(),
            in_scope_terminators: Vec::new(),
            outer_bounded_terminators: 0,
            encoding: dfdl_core::encoding::EncodingKind::Utf8,
            ignore_case: false,
        }
    }
}

/// Stack of active Points of Uncertainty (PoUs) for backtracking and discriminator resolution.
#[derive(Debug, Clone, Default)]
pub(crate) struct PouTracker {
    /// Underlying LIFO stack of live PoU frames.
    pub(crate) stack: Vec<PointOfUncertainty>,
}

impl PouTracker {
    /// Pushes a new PoU frame onto the tracker stack.
    #[inline]
    pub(crate) fn push(&mut self, pou: PointOfUncertainty) {
        self.stack.push(pou);
    }

    /// Returns the number of active PoU frames.
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.stack.len()
    }

    /// Returns `true` when no PoU frames are active.
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Returns a mutable reference to the innermost PoU frame, if any.
    #[inline]
    pub(crate) fn last_mut(&mut self) -> Option<&mut PointOfUncertainty> {
        self.stack.last_mut()
    }

    /// Truncates the tracker stack back to `len`.
    #[inline]
    pub(crate) fn truncate(&mut self, len: usize) {
        self.stack.truncate(len);
    }

    /// Returns a slice of all active PoU frames.
    #[cfg(test)]
    #[inline]
    pub(crate) fn as_slice(&self) -> &[PointOfUncertainty] {
        &self.stack
    }
}

/// Adapter connecting `ParserEngine` to `dfdl_kernel::shared::runtime::execute_*_core`.
struct ParserVarStmtHost<'p, 'a, 'b> {
    engine: &'p mut ParserEngine<'a>,
    builder: &'b dyn ParseInfosetSink,
    elem_name: Option<&'b str>,
}

impl<'a> dfdl_kernel::shared::runtime::VarStmtHost<'a, dfdl_expression::FunctionRegistry>
    for ParserVarStmtHost<'_, 'a, '_>
{
    #[inline]
    fn core(
        &self,
    ) -> &dfdl_kernel::shared::runtime::RuntimeCore<'a, dfdl_expression::FunctionRegistry> {
        &self.engine.core
    }

    #[inline]
    fn core_mut(
        &mut self,
    ) -> &mut dfdl_kernel::shared::runtime::RuntimeCore<'a, dfdl_expression::FunctionRegistry> {
        &mut self.engine.core
    }

    fn eval_var_stmt_ast(
        &mut self,
        term_id: NodeId,
        ast: &dfdl_core::expr::ExprAst,
        needs_infoset_doc: bool,
    ) -> DFDLResult<DfdlValue> {
        let current_path = if needs_infoset_doc {
            self.builder.try_current_path_for_element(self.elem_name)?
        } else {
            dfdl_core::types::InfosetPath::root()
        };
        self.engine
            .with_expr_context(self.builder, &current_path, Some(term_id), None, |ctx| {
                dfdl_expression::eval_expr(ast, ctx)
            })
    }

    #[inline]
    fn on_variable_mutated(&mut self) {
        self.engine.cached_var_length = None;
    }
}

/// Copyable execution options propagated verbatim into layer sub-parsers (`P2`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParserExecOptions {
    /// Whether XPath expression results may be implicitly coerced to the target type (`daf:allowExpressionResultCoercion`).
    pub(crate) allow_expression_result_coercion: bool,
    /// Opt-in tunable truncating parsed `xs:dateTime` fractional seconds to millisecond precision.
    pub(crate) truncate_datetime_to_millis: bool,
    /// Optional deterministic reference year for GFD.240 §13.11 `calendarCenturyStart` windowing (`AUD-F10b`).
    pub(crate) reference_year: Option<i32>,
    /// Test-only switch forcing all expressions onto general `eval_expr` for differential checks.
    #[cfg(test)]
    pub(crate) force_general_expr_eval: bool,
}

/// Per-frame parser context flags grouped so sub-engine forks remain exhaustive (`P2`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ParserFrameFlags {
    /// `true` when an enclosing sequence/element still has following siblings that can supply delimiters.
    pub(crate) has_following_enclosing_sibling: bool,
    /// `true` while parsing inside a `dfdl:hiddenGroupRef` subtree (§9.6, §14.5).
    pub(crate) in_hidden_group: bool,
    /// Bit offset of the innermost active `LayerParseInput::InPlace` layer (0 at document root).
    pub(crate) layer_bit_origin: usize,
    /// Suppresses evaluating the element's own `terminator` inside `read_text_payload`
    /// during `nilKind="logicalValue"` with `nilValueDelimiterPolicy="none"|"initiator"`.
    pub(crate) suppress_own_terminator: bool,
}

impl ParserFrameFlags {
    /// Produces isolated frame flags for a layer sub-parser while preserving `in_hidden_group`.
    #[inline]
    #[must_use]
    pub(crate) const fn fork_for_layer(&self) -> Self {
        Self {
            has_following_enclosing_sibling: false,
            in_hidden_group: self.in_hidden_group,
            layer_bit_origin: 0,
            suppress_own_terminator: false,
        }
    }
}

/// DFDL Runtime Streaming Parser Engine.
///
/// Drives single-pass schema-guided parsing over a `BitReader` and constructs a DFDL infoset
/// in `InfosetBuilder`. Holds transient runtime execution state (variable bindings, delimiter
/// and terminator stacks, backtracking PoU stack, validation diagnostics, and sparse dynamic
/// property overrides) separately from the immutable compiled `SemanticSchema`.
///
/// # Lifetime
///
/// `'a` ties the engine to the borrowed `SemanticSchema`, the underlying `BitReader` stream,
/// and optional context-scoped `FunctionRegistry` / `LayerRegistry` instances.
///
/// # Normative References
///
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and Unparsing)
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Delimiters)
pub struct ParserEngine<'a> {
    /// Shared direction-agnostic runtime core (schema, variables, diagnostics, limits, telemetry).
    pub(crate) core:
        dfdl_kernel::shared::runtime::RuntimeCore<'a, dfdl_expression::FunctionRegistry>,
    /// Stateful bit-level input stream tracking bit offset, bit limit, and active `dfdl:bitOrder`.
    pub(crate) reader: &'a mut BitReader<dyn ByteSource + 'a>,
    /// Active delimiter/terminator stacks and matching settings for text scanning.
    pub(crate) delim_scope: DelimiterScope,
    /// Stack of active Points of Uncertainty for backtracking and discriminator resolution.
    pub(crate) pou: PouTracker,
    /// Copyable execution options propagated verbatim into sub-parsers.
    pub(crate) options: ParserExecOptions,
    /// Per-frame context flags (following sibling, hidden group, layer origin, terminator suppression).
    pub(crate) frame_flags: ParserFrameFlags,
    /// Stack of enclosing complex elements `(name, length_bits_or_0, length_units, encoding)` for `dfdl:contentLength`/`valueLength`.
    pub(crate) enclosing_complex_elements: Vec<(
        String,
        usize,
        LengthUnits,
        dfdl_core::encoding::EncodingKind,
    )>,
    /// Cache for direct variable length lookups: `(Arc pointer, resolved length)`.
    pub(crate) cached_var_length: Option<(usize, usize)>,
    /// Reusable regex VM scratch buffers shared across assertions, discriminators, and `lengthKind="pattern"`.
    pub(crate) regex_scratch: dfdl_core::pattern::RegexScratch,
    /// Sparse runtime overrides for dynamically computed properties on the active simple element.
    pub(crate) dynamic_overrides: DynamicPropOverrides,
}

/// Enforces DFDL §9.1 / §9.3 full-input consumption (`reader.is_eof()`), formatting a diagnostic
/// leftover-data preview when unconsumed bits remain after parsing `root_id`.
#[inline]
pub(crate) fn check_eof_leftover<B: ByteSource + ?Sized>(
    schema: &SemanticSchema,
    reader: &mut BitReader<B>,
    root_id: NodeId,
) -> DFDLResult<()> {
    if reader.is_eof() {
        return Ok(());
    }
    let pos = reader.position().0;
    let rem = reader.available_bits();
    let root_enc = schema.term_encoding(root_id);
    let mut dump_preview = alloc::string::String::new();
    // Decode up to 64 leftover bytes for diagnostic context when root uses a byte-aligned encoding.
    if rem >= 8 && dfdl_core::encoding::encoding_char_bits(root_enc).is_none() {
        let cp = reader.checkpoint();
        // Align down to a 2-byte boundary for UTF-16/UCS-2 so preview decoding does not split code units.
        if root_enc.is_utf16_or_ucs2() {
            let aligned_byte = (pos / 8) & !1;
            let mut aligned_cp = cp;
            aligned_cp.bit_position = dfdl_core::types::BitOffset(aligned_byte.saturating_mul(8));
            let _ = reader.rollback(aligned_cp);
        }
        let avail_bytes = (reader.available_bits() / 8).min(64);
        let mut rem_bytes = Vec::with_capacity(avail_bytes);
        for _ in 0..avail_bytes {
            if let Ok(v) = reader.read_bits(8) {
                rem_bytes.push(v as u8);
            } else {
                break;
            }
        }
        // Restore reader position after peeking diagnostic bytes.
        let _ = reader.rollback(cp);
        if let Ok(decoded) =
            <dfdl_core::encoding::EncodingKind as dfdl_core::encoding::Encoding>::decode_text_bytes(
                root_enc, &rem_bytes,
            )
        {
            // Map ASCII C0 controls and DEL to Unicode Control Pictures (U+2400..U+241F, U+2421)
            // for readable single-line diagnostics matching Daffodil's leftover-data format.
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
    Err(DFDLError::parse(dfdl_core::ParseKind::LeftoverData, &msg))
}

impl<'a> ParserEngine<'a> {
    /// Constructs a new `ParserEngine` bound to `schema` and `reader`.
    ///
    /// Initializes 1-based occurrence indexing (`current_occurs_index = 1`), disables validation
    /// (`ValidationMode::Off`), inherits `allow_expression_result_coercion` from schema defaults,
    /// and leaves `active_variable_map` unallocated until a variable is read or mutated.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled schema (or wrapper implementing `AsRef<SemanticSchema>`).
    /// * `reader` - Bit-level reader over any `ByteSource`.
    ///
    /// # Returns
    ///
    /// A freshly initialized `ParserEngine` ready for `parse_document`, `parse_document_into`,
    /// or `parse_term`.
    #[inline]
    pub fn new<BS: ByteSource + 'a, S: AsRef<SemanticSchema> + ?Sized>(
        schema: &'a S,
        reader: &'a mut BitReader<BS>,
    ) -> Self {
        let schema = schema.as_ref();
        Self {
            core: dfdl_kernel::shared::runtime::RuntimeCore::new(schema),
            reader,
            delim_scope: DelimiterScope::default(),
            pou: PouTracker::default(),
            options: ParserExecOptions {
                // Respect schema-level coercion policy unless overridden via `set_allow_expression_result_coercion`.
                allow_expression_result_coercion: !schema.disallow_expression_result_coercion(),
                // Preserve full sub-millisecond `xs:dateTime` precision unless enabled via tunable/setter.
                truncate_datetime_to_millis: schema.truncate_datetime_to_millis(),
                // Use ambient UTC year (`2026` under `#![no_std]`) unless overridden explicitly.
                reference_year: None,
                #[cfg(test)]
                force_general_expr_eval: false,
            },
            frame_flags: ParserFrameFlags::default(),
            enclosing_complex_elements: Vec::new(),
            cached_var_length: None,
            regex_scratch: dfdl_core::pattern::RegexScratch::new(),
            dynamic_overrides: DynamicPropOverrides::default(),
        }
    }

    /// Configures runtime safety limits enforced by this parser engine.
    ///
    /// Controls term nesting depth, array occurrence ceilings, backtracking window size,
    /// and expression evaluation work budgets. Exceeding any limit raises a fatal
    /// `DFDLErrorKind::ImplementationLimit` that cannot backtrack across PoUs.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: dfdl_core::limits::ResourceLimits) -> Self {
        self.core.limits = limits;
        self
    }

    /// Replaces the runtime safety limits enforced by this parser engine in place.
    #[inline]
    pub fn set_limits(&mut self, limits: dfdl_core::limits::ResourceLimits) {
        self.core.limits = limits;
    }

    /// Forces general member-by-member execution instead of fused semantic fast paths (`Phase B`).
    ///
    /// Used primarily by differential testing and diagnostics to compare fused fixed-binary
    /// sequence execution against the general term interpreter.
    ///
    /// # Arguments
    ///
    /// * `force` - When `true`, skips `try_parse_fixed_binary_sequence`.
    ///
    /// # Returns
    ///
    /// `self` with `force_general_exec` updated.
    #[inline]
    #[must_use]
    pub fn with_force_general_exec(mut self, force: bool) -> Self {
        self.core.fused_telemetry.force_general_exec = force;
        self
    }

    /// Returns `(fused_sequence_hits, fused_sequence_fallbacks)` observed by this parser run.
    ///
    /// Useful for verifying whether eligible fixed-binary sequences executed on the fused path
    /// or fell back due to unaligned bit positions, bit-order mismatches, or truncated input.
    ///
    /// # Returns
    ///
    /// A pair `(hits, fallbacks)` aggregated across the root engine and any child sub-engines.
    #[inline]
    #[must_use]
    pub const fn fused_sequence_stats(&self) -> (usize, usize) {
        (
            self.core.fused_telemetry.hits,
            self.core.fused_telemetry.fallbacks,
        )
    }

    /// Returns the number of runtime `validate_and_decode_text_boolean_reps` calls performed (`R01`).
    #[inline]
    #[must_use]
    pub const fn runtime_bool_revalidations(&self) -> usize {
        self.core.fused_telemetry.runtime_bool_revalidations
    }

    /// Forces all expressions through general `eval_expr` instead of semantic fast paths (test-only).
    ///
    /// # Arguments
    ///
    /// * `force` - When `true`, disables specialized expression evaluation shortcuts.
    #[cfg(test)]
    #[inline]
    pub(crate) fn set_force_general_expr_eval(&mut self, force: bool) {
        self.options.force_general_expr_eval = force;
    }

    /// Returns `true` when tests force general expression evaluation over shared semantic views.
    ///
    /// Always evaluates to `false` in non-test builds so release code optimizes away the branch.
    ///
    /// # Returns
    ///
    /// `true` in test builds when `force_general_expr_eval` is enabled; `false` otherwise.
    #[inline]
    pub(crate) const fn is_general_expr_eval_forced(&self) -> bool {
        #[cfg(test)]
        {
            self.options.force_general_expr_eval
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Attaches an isolated `FunctionRegistry` for user-defined XPath function evaluation.
    ///
    /// # Arguments
    ///
    /// * `registry` - Borrowed registry consulted during expression evaluation inside `with_expr_context`.
    ///
    /// # Returns
    ///
    /// `self` with `function_registry` configured.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
    #[inline]
    #[must_use]
    pub fn with_function_registry(
        mut self,
        registry: &'a dfdl_expression::FunctionRegistry,
    ) -> Self {
        self.core.function_registry = Some(registry);
        self
    }

    /// Attaches an isolated `LayerRegistry` for DFDL layer resolution.
    ///
    /// When set, layer lookups consult only this registry and never access the global fallback.
    ///
    /// # Arguments
    ///
    /// * `registry` - Borrowed layer registry to consult for `dfdlx:layerTransform` resolution.
    ///
    /// # Returns
    ///
    /// `self` with `layer_registry` configured.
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

    /// Resolves a DFDL layer transform by name.
    ///
    /// Consults `self.core.layer_registry` exclusively when attached, falling back to the process-wide
    /// `dfdl_core::kernel::layer::find_layer` registry only when no explicit registry was provided.
    ///
    /// # Arguments
    ///
    /// * `name` - Layer transform name (typically QName or short transform identifier).
    ///
    /// # Returns
    ///
    /// `Some(Arc<dyn Layer>)` when registered; `None` if unknown.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    pub(crate) fn find_layer(
        &self,
        name: &str,
    ) -> Option<alloc::sync::Arc<dyn dfdl_core::kernel::layer::Layer>> {
        // Keep engine-scoped registries isolated from global registrations when explicitly supplied.
        match self.core.layer_registry {
            Some(reg) => reg.get(name),
            None => dfdl_core::kernel::layer::find_layer(name),
        }
    }

    /// Returns the current 0-based bit offset relative to the active `InPlace` layer origin.
    ///
    /// At document root `layer_bit_origin` is `0`, so this equals the absolute bit position. Inside
    /// an in-place layer, alignment calculations are measured from the start of that layer stream.
    ///
    /// # Returns
    ///
    /// Non-negative relative bit offset (`saturating_sub` prevents underflow if a caller rolls back).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    pub(crate) fn alignment_bit_position(&self) -> usize {
        self.reader
            .position()
            .0
            .saturating_sub(self.frame_flags.layer_bit_origin)
    }

    /// Returns a slice of runtime warnings emitted during parsing.
    ///
    /// Warnings include variable state diagnostics (such as reading before setting or multiple
    /// assignments) that did not escalate into errors.
    ///
    /// # Returns
    ///
    /// Borrowed slice of human-readable warning strings in emission order.
    #[inline]
    pub fn warnings(&self) -> &[String] {
        &self.core.diagnostics.warnings
    }

    /// Returns the effective `dfdl:byteOrder` for `term`, applying any sparse per-term expression override.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` providing the static `framing.byte_order` fallback.
    ///
    /// # Returns
    ///
    /// Effective `ByteOrder` (`BigEndian` or `LittleEndian`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Byte Order)
    #[inline]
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
        let origin = dfdl_sir::semantic::ExprOrigin::DynamicProperty(prop_key);
        // Evaluate compiled expression entry if this property was authored as `{ ... }`.
        if let Some(entry) = self.core.schema.term_expr_entry(term.id, origin) {
            if let Some(ast) = entry.ast.as_ref() {
                let ns = self.core.schema.term_origin_namespaces(term.id, origin);
                let evaluated = self.evaluate_ast_at(
                    ast,
                    entry.needs_infoset_doc,
                    builder,
                    elem_name,
                    Some(ns),
                )?;
                return Ok(Some(alloc::borrow::Cow::Owned(evaluated)));
            }
        }
        // Otherwise borrow the static schema string directly with zero heap allocation.
        Ok(static_val.map(alloc::borrow::Cow::Borrowed))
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

    /// Returns a mutable reference to the active variable map, lazily instantiating from immutable
    /// schema definitions if needed.
    ///
    /// Invalidates `cached_var_length` because variable mutations may alter expression-driven lengths.
    ///
    /// # Returns
    ///
    /// Mutable reference to `active_variable_map`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
    #[inline]
    pub fn variable_map_mut(&mut self) -> &mut dfdl_core::expr::variables::VariableMap {
        // Any variable mutation can invalidate cached variable-backed element lengths.
        self.cached_var_length = None;
        self.core
            .active_variable_map
            .get_or_insert_with(|| self.core.schema.instantiate_variable_map())
    }

    /// Returns a checkpoint of the active variable map, or default if uninitialized.
    ///
    /// # Returns
    ///
    /// `VariableCheckpoint` capturing current variable stack depth and mutation log watermark.
    #[inline]
    pub(crate) fn checkpoint_variable_map(&self) -> dfdl_core::expr::variables::VariableCheckpoint {
        self.core.active_variable_map.as_ref().map_or_else(
            Default::default,
            dfdl_core::expr::variables::VariableMap::checkpoint,
        )
    }

    /// Rolls back the active variable map if initialized.
    ///
    /// Clears `cached_var_length` when rolling back so stale variable lengths cannot leak across PoUs.
    ///
    /// # Arguments
    ///
    /// * `cp` - Previously captured `VariableCheckpoint`.
    #[inline]
    pub(crate) fn rollback_variable_map(
        &mut self,
        cp: dfdl_core::expr::variables::VariableCheckpoint,
    ) {
        if let Some(m) = self.core.active_variable_map.as_mut() {
            // Invalidate variable length cache whenever variable state rewinds.
            self.cached_var_length = None;
            m.rollback(cp);
        }
    }

    /// Executes `f` inside an optional explicit bit-length boundary, isolating inner
    /// delimiter/terminator stacks and restoring `bit_limit` and enclosing stacks on return.
    ///
    /// When `limit_bit` is `Some(limit)`:
    /// 1. Tightens `reader.bit_limit()` to `min(prev_bit_limit, limit)` so inner variable-length
    ///    reads cannot overrun the explicit parent boundary.
    /// 2. Saves and clears `in_scope_delimiters`, `in_scope_terminators`, and
    ///    `has_following_enclosing_sibling` so inner delimited terms do not prematurely match
    ///    enclosing delimiters outside this fixed/explicit length box.
    /// 3. Increments `outer_bounded_terminators` if outer terminators existed or the bounded term
    ///    has its own terminator, preventing `documentFinalTerminatorCanBeMissing` from firing
    ///    inside a bounded sub-element.
    ///
    /// # Arguments
    ///
    /// * `builder` - Mutable `InfosetBuilder` threaded through `f`.
    /// * `limit_bit` - Optional absolute bit position upper bound in `reader`, or `None` for unbounded scope.
    /// * `has_own_terminator` - `true` when the bounded term itself declares a non-empty terminator.
    /// * `f` - Closure executed inside the isolated framing scope.
    ///
    /// # Returns
    ///
    /// Value returned by `f`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Delimiters)
    pub(crate) fn with_bounded_scope<R>(
        &mut self,
        builder: &mut dyn ParseInfosetSink,
        limit_bit: Option<usize>,
        has_own_terminator: bool,
        f: impl FnOnce(&mut Self, &mut dyn ParseInfosetSink) -> R,
    ) -> R {
        let prev_bit_limit = self.reader.bit_limit();
        let saved = if let Some(limit) = limit_bit {
            // Never relax a tighter outer bit limit; intersect with `limit`.
            self.reader
                .set_bit_limit(Some(prev_bit_limit.map_or(limit, |l| l.min(limit))));
            let prev_outer = self.delim_scope.outer_bounded_terminators;
            let prev_following = self.frame_flags.has_following_enclosing_sibling;
            // Inside a bounded length scope, outer siblings' delimiters are shielded.
            self.frame_flags.has_following_enclosing_sibling = false;
            let d = core::mem::take(&mut self.delim_scope.in_scope_delimiters);
            let t = core::mem::take(&mut self.delim_scope.in_scope_terminators);
            // Track hidden outer terminators so EOF omission rules still know an outer boundary exists.
            if !t.is_empty() || has_own_terminator {
                self.delim_scope.outer_bounded_terminators =
                    self.delim_scope.outer_bounded_terminators.saturating_add(1);
            }
            Some((d, t, prev_outer, prev_following))
        } else {
            None
        };
        let res = f(self, builder);
        // Unconditionally restore saved delimiter stacks and reader bit limit on exit.
        if let Some((d, t, prev_outer, prev_following)) = saved {
            self.delim_scope.in_scope_delimiters = d;
            self.delim_scope.in_scope_terminators = t;
            self.delim_scope.outer_bounded_terminators = prev_outer;
            self.frame_flags.has_following_enclosing_sibling = prev_following;
            self.reader.set_bit_limit(prev_bit_limit);
        }
        res
    }

    /// Sets an external variable value on the parser's active variable map.
    ///
    /// Per DFDL v1.0 §7.7, an external variable binding overrides the `defaultValue`
    /// of the variable defined by `dfdl:defineVariable`, maintaining its `Defined` state
    /// for subsequent runtime modifications or scoped instantiations.
    ///
    /// # Arguments
    ///
    /// * `name` - Variable name or QName matching a declared `dfdl:defineVariable`.
    /// * `value` - Lexical string representation parsed according to the variable's XSD type.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` when the variable is undefined, not declared `external="true"`,
    /// already read/set in an incompatible state, or `value` fails type conversion.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:defineVariable`)
    pub fn set_external_variable(&mut self, name: &str, value: &str) -> DFDLResult<()> {
        self.cached_var_length = None;
        self.variable_map_mut().set_external_variable(name, value)
    }

    /// Sets the validation mode for the parser engine.
    ///
    /// # Arguments
    ///
    /// * `mode` - Target `ValidationMode` (`Off`, `Limited`, or `Full`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    #[inline]
    pub fn set_validation_mode(&mut self, mode: ValidationMode) {
        self.core.validation_mode = mode;
    }

    /// Sets whether to escalate runtime warnings to errors (`daf:escalateWarningsToErrors`).
    ///
    /// # Arguments
    ///
    /// * `escalate` - When `true`, variable state warnings escalate into `DFDLError`s.
    #[inline]
    pub fn set_escalate_warnings(&mut self, escalate: bool) {
        self.variable_map_mut().escalate_warnings = escalate;
    }

    /// Sets whether to allow implicit expression result coercion (`daf:allowExpressionResultCoercion`).
    ///
    /// # Arguments
    ///
    /// * `allow` - When `true`, XPath expressions coerce results (e.g. string-to-integer) implicitly.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
    #[inline]
    pub fn set_allow_expression_result_coercion(&mut self, allow: bool) {
        self.options.allow_expression_result_coercion = allow;
    }

    /// Configures whether parsed `xs:dateTime` values truncate fractional seconds to milliseconds.
    ///
    /// Defaults to `false` (full sub-millisecond precision preserved).
    #[inline]
    pub fn set_truncate_datetime_to_millis(&mut self, truncate: bool) {
        self.options.truncate_datetime_to_millis = truncate;
    }

    /// Configures a deterministic reference year for GFD.240 §13.11 `dfdl:calendarCenturyStart`
    /// two-digit year resolution across `std` and `#![no_std]` (`AUD-F10b`).
    #[inline]
    pub fn set_reference_year(&mut self, year: Option<i32>) {
        self.options.reference_year = year;
    }

    /// Builder-style setter configuring an explicit deterministic reference year (`AUD-F10b`).
    #[inline]
    #[must_use]
    pub fn with_reference_year(mut self, year: i32) -> Self {
        self.options.reference_year = Some(year);
        self
    }

    /// Returns non-fatal validation errors collected during parsing.
    ///
    /// # Returns
    ///
    /// Slice of accumulated `DFDLError` diagnostics with `DFDLErrorKind::Validation`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    #[inline]
    pub fn validation_errors(&self) -> &[DFDLError] {
        &self.core.diagnostics.errors
    }

    /// Returns the number of validation diagnostics dropped due to buffer allocation failure.
    ///
    /// # Returns
    ///
    /// Count of validation errors that could not be pushed under `#![no_std]` OOM bounds.
    #[inline]
    #[must_use]
    pub const fn validation_errors_dropped(&self) -> usize {
        self.core.diagnostics.errors_dropped
    }

    /// Appends a non-fatal validation diagnostic while tracking dropped diagnostics on capacity
    /// exhaustion (`AUD-F20`).
    #[inline]
    pub(crate) fn push_validation_error(&mut self, err: DFDLError) {
        if dfdl_core::util::try_push(&mut self.core.diagnostics.errors, err).is_err() {
            self.core.diagnostics.errors_dropped =
                self.core.diagnostics.errors_dropped.saturating_add(1);
        }
    }

    /// Returns the current 0-based bit position of the input bitstream reader.
    ///
    /// # Returns
    ///
    /// Absolute bit offset from the start of the underlying `ByteSource`.
    #[inline]
    pub fn reader_position(&self) -> usize {
        self.reader.position().0
    }

    /// Parses the entire input stream into caller-provided `builder`, returning any collected
    /// validation diagnostics separately without aborting on validation failure.
    ///
    /// Resets `builder` at entry while preserving its internal stack capacity so callers can reuse
    /// one `InfosetBuilder` across multiple documents (`take_document()?.into_stripped_hidden()`).
    /// After parsing the root element, enforces complete consumption of the input stream (raising
    /// a `"Left over data"` parse error with a decoded preview of remaining bytes when unconsumed
    /// bits remain) and normalizes `ValidationMode::Full` byte offsets to end-of-document position.
    ///
    /// # Arguments
    ///
    /// * `builder` - Reusable `InfosetBuilder` receiving `StartDocument`, root term events, and `EndDocument`.
    ///
    /// # Returns
    ///
    /// Parses the entire input stream into any [`ParseInfosetSink`] (`InfosetBuilder`,
    /// `InfosetArena`, or `NullInfosetSink`) without allocating an intermediate `InfosetDocument`.
    pub fn parse_into_sink(
        &mut self,
        sink: &mut dyn ParseInfosetSink,
    ) -> DFDLResult<Vec<DFDLError>> {
        // Clear prior document events without releasing sink heap capacity.
        sink.sink_reset();
        sink.push_event(InfosetEvent::StartDocument)?;

        let root_id = self.core.schema.root_element_id();
        self.parse_term_into_sink(root_id, sink)?;

        sink.push_event(InfosetEvent::EndDocument)?;
        // Strip hidden groups before returning so callers receive a public DFDL 1.0 §14.5 Infoset
        // without hidden nodes (`AUD-18`), skipping when the schema has zero hidden groups.
        if self.core.schema.capabilities().has_hidden_groups() {
            sink.try_strip_hidden_in_place()?;
        }

        self.finish_document_parse(root_id)
    }

    /// Parses the entire input stream into `builder`, reusing its allocations.
    pub fn parse_document_into(
        &mut self,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<Vec<DFDLError>> {
        self.parse_into_sink(builder)
    }

    /// Validates an input stream without constructing an `InfosetDocument` when possible.
    ///
    /// Routes expression-free schemas straight through [`dfdl_core::infoset::NullInfosetSink`]
    /// and falls back to `parse_document_with_diagnostics` for schemas requiring XPath/stopValue.
    pub fn validate_stream(&mut self) -> DFDLResult<Vec<DFDLError>> {
        if !schema_needs_tree_builder_for_sink(self.core.schema) {
            let mut null_sink = dfdl_core::infoset::NullInfosetSink::with_limits(self.core.limits);
            return self.parse_into_sink(&mut null_sink);
        }
        self.parse_document_with_diagnostics().map(|(_, errs)| errs)
    }

    /// Completes top-level document parsing by enforcing full-input consumption (`!is_eof`)
    /// and finalizing `ValidationMode::Full` error byte offsets.
    pub(crate) fn finish_document_parse(&mut self, root_id: NodeId) -> DFDLResult<Vec<DFDLError>> {
        // DFDL §9.1 / §9.3: top-level parsing must consume the entire input stream.
        check_eof_leftover(self.core.schema, self.reader, root_id)?;

        // In Full validation mode, Daffodil reports validation errors relative to document completion byte.
        if self.core.validation_mode == ValidationMode::Full
            && !self.core.diagnostics.errors.is_empty()
        {
            let end_byte = self.reader.position().0 / 8;
            let suffix = alloc::format!("(at byte {})", end_byte);
            for err in &mut self.core.diagnostics.errors {
                let s = err.message.as_str();
                if let Some(pos) = s.rfind("(at byte ") {
                    let prefix = s.get(..pos).unwrap_or(s);
                    let updated = alloc::format!("{}{}", prefix, suffix);
                    let prev = core::mem::replace(
                        err,
                        DFDLError::validation_static(dfdl_core::ValidationKind::General, ""),
                    );
                    *err = prev.wrap_message(updated);
                }
            }
        }
        Ok(core::mem::take(&mut self.core.diagnostics.errors))
    }

    /// Parses the entire input stream into an `InfosetDocument`, returning any collected
    /// validation diagnostics separately instead of aborting on validation failure.
    ///
    /// Automatically strips hidden-group subtrees (`dfdl:hiddenGroupRef`) from the materialized
    /// document when `schema.capabilities().has_hidden_groups()` is `true`.
    ///
    /// # Returns
    ///
    /// `(doc, validation_errors)` tuple upon successful parse.
    ///
    /// # Errors
    ///
    /// Propagates any fatal parse or schema definition error from `parse_document_into` or
    /// `InfosetBuilder::take_document`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (Infoset)
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    pub fn parse_document_with_diagnostics(
        &mut self,
    ) -> DFDLResult<(InfosetDocument, Vec<DFDLError>)> {
        let mut builder = InfosetBuilder::new();
        let val_errs = self.parse_document_into(&mut builder)?;
        let doc = builder.take_document()?;
        // DFDL §14.5: hidden groups participate in parsing/expressions but must not appear in output infoset.
        let doc = if self.core.schema.capabilities().has_hidden_groups() {
            doc.into_stripped_hidden()
        } else {
            doc
        };
        Ok((doc, val_errs))
    }

    /// Parses the entire input stream according to the compiled schema into an `InfosetDocument`.
    ///
    /// When `validation_mode` is `Limited` or `Full` and at least one validation diagnostic was
    /// recorded, returns the first validation `DFDLError` as `Err(...)`.
    ///
    /// # Returns
    ///
    /// Completed `InfosetDocument` with hidden groups stripped.
    ///
    /// # Errors
    ///
    /// Returns parse, schema definition, or (when validation is enabled) validation errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Parsing Overview)
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130) (Validation)
    #[inline]
    pub fn parse_document(&mut self) -> DFDLResult<InfosetDocument> {
        let (doc, mut val_errs) = self.parse_document_with_diagnostics()?;
        // Surface the first validation failure when validation is active.
        if self.core.validation_mode != ValidationMode::Off && !val_errs.is_empty() {
            let first_val_err = val_errs.remove(0);
            return Err(first_val_err);
        }
        Ok(doc)
    }

    /// Parses a schema term into `builder`, scoping delimiter matching to the term's
    /// encoding and case sensitivity without an initiated-content parent group.
    ///
    /// # Arguments
    ///
    /// * `id` - Compiled schema `NodeId` of the term (element, sequence, choice, or group ref).
    /// * `builder` - Target `InfosetBuilder` receiving emitted infoset events.
    ///
    /// # Errors
    ///
    /// Propagates any parse, validation, or schema definition error encountered in the subtree.
    /// Parses a schema term directly into any [`ParseInfosetSink`].
    pub fn parse_term_into_sink(
        &mut self,
        id: NodeId,
        sink: &mut dyn ParseInfosetSink,
    ) -> DFDLResult<()> {
        self.parse_term_with_initiated_parent(id, sink, false)
    }

    /// Parses a schema term into `builder`, reusing its allocations.
    pub fn parse_term(&mut self, id: NodeId, builder: &mut InfosetBuilder) -> DFDLResult<()> {
        self.parse_term_into_sink(id, builder)
    }

    /// Parses a schema term while propagating whether its enclosing group has `dfdl:initiatedContent="yes"`.
    ///
    /// Saves and restores `delim_encoding`, `delim_ignore_case`, `dynamic_overrides`, and
    /// `current_term_id` around the inner call so child property overrides never leak back into
    /// enclosing or sibling terms.
    ///
    /// # Arguments
    ///
    /// * `id` - Compiled schema `NodeId` of the term to parse.
    /// * `builder` - Active `InfosetBuilder`.
    /// * `parent_initiated_content` - `true` when the immediately enclosing sequence or choice
    ///   declares `dfdl:initiatedContent="yes"`.
    ///
    /// # Errors
    ///
    /// Propagates any error from `parse_term_inner_with_parent`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Property Scoping)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
    pub(crate) fn parse_term_with_initiated_parent(
        &mut self,
        id: NodeId,
        builder: &mut dyn ParseInfosetSink,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        // Track term recursion depth and abort fatally before overflowing the call stack.
        self.core.recursion_depth = self.core.recursion_depth.saturating_add(1);
        if !self.core.limits.check_nesting(self.core.recursion_depth) {
            self.core.recursion_depth = self.core.recursion_depth.saturating_sub(1);
            return Err(DFDLError::limit_static(
                dfdl_core::LimitKind::NestingDepth,
                "Implementation Limit: maximum term nesting depth exceeded",
            ));
        }
        // Save delimiter encoding/case-sensitivity whenever this term changes or dynamically computes them.
        let (saved_enc, saved_case) = if let Some(term) = self.core.schema.semantic_term(id) {
            let enc = self.core.schema.encoding(term.framing.encoding_id);
            (
                if self.delim_scope.encoding != *enc || term.framing.has_dynamic_encoding {
                    Some(core::mem::replace(&mut self.delim_scope.encoding, *enc))
                } else {
                    None
                },
                if self.delim_scope.ignore_case != term.framing.ignore_case {
                    Some(core::mem::replace(
                        &mut self.delim_scope.ignore_case,
                        term.framing.ignore_case,
                    ))
                } else {
                    None
                },
            )
        } else {
            (None, None)
        };
        // Isolate sparse dynamic overrides and current term ID for this lexical term scope.
        let prev_overrides = core::mem::take(&mut self.dynamic_overrides);
        let prev_term_id = self.core.current_term_id;
        let res = self.parse_term_inner_with_parent(id, builder, parent_initiated_content);
        self.core.current_term_id = prev_term_id;
        self.dynamic_overrides = prev_overrides;
        if let Some(enc) = saved_enc {
            self.delim_scope.encoding = enc;
        }
        if let Some(case) = saved_case {
            self.delim_scope.ignore_case = case;
        }
        // Always decrement recursion depth on exit to keep nesting checks exact across siblings.
        self.core.recursion_depth = self.core.recursion_depth.saturating_sub(1);
        res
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

    /// Executes the `dfdl:setVariable` statements attached to `term`.
    pub(crate) fn execute_set_variables(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<()> {
        let mut host = ParserVarStmtHost {
            engine: self,
            builder,
            elem_name,
        };
        dfdl_kernel::shared::runtime::execute_set_variables_core(
            &mut host,
            term,
            dfdl_kernel::shared::runtime::RuntimeDirection::Parse,
            false,
        )
    }

    /// Executes `dfdl:newVariableInstance` statements attached to `term`, rolling back earlier
    /// pushes in reverse LIFO order if a later instance fails.
    pub(crate) fn execute_new_variable_instances(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<()> {
        let mut host = ParserVarStmtHost {
            engine: self,
            builder,
            elem_name,
        };
        dfdl_kernel::shared::runtime::execute_new_variable_instances_core(
            &mut host,
            term,
            dfdl_kernel::shared::runtime::RuntimeDirection::Parse,
        )
    }

    /// Pops all `dfdl:newVariableInstance` bindings attached to `term` in reverse order.
    #[inline]
    pub(crate) fn pop_new_variable_instances(&mut self, term: &SemanticTerm) {
        self.cached_var_length = None;
        dfdl_kernel::shared::runtime::pop_new_variable_instances_core(
            &mut self.core,
            term,
            dfdl_kernel::shared::runtime::RuntimeDirection::Parse,
            None,
        );
    }

    /// Marks the relevant Point of Uncertainty as discriminated when a term's initiator matches.
    ///
    /// Per DFDL v1.0 §14.3 and §15:
    /// - If the enclosing `xs:choice` has `dfdl:initiatedContent="yes"`, matching an alternative's
    ///   initiator discriminates that `Choice` PoU.
    /// - If the enclosing `xs:sequence` has `dfdl:initiatedContent="yes"`, matching an optional
    ///   element's initiator discriminates that `Occurrence` PoU, and if that occurrence sits
    ///   directly inside an initiated `Choice` PoU, also discriminates that immediate enclosing
    ///   `Choice` PoU.
    ///
    /// # Arguments
    ///
    /// * `_is_occurrence_pou` - Reserved indicator for occurrence context (unused; inferred from `pou_stack`).
    /// * `parent_initiated_content` - `true` when the immediately enclosing group declares
    ///   `dfdl:initiatedContent="yes"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Resolving Points of Uncertainty)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Branch Resolution)
    pub(crate) fn on_initiator_matched(
        &mut self,
        _is_occurrence_pou: bool,
        parent_initiated_content: bool,
    ) {
        if !parent_initiated_content {
            return;
        }
        let len = self.pou.len();
        if let Some(last) = self.pou.last_mut() {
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
                    // When an initiated optional/array element is itself the direct child of an
                    // initiated choice, matching its initiator resolves both PoU frames.
                    if let Some(enclosing) = len
                        .checked_sub(2)
                        .and_then(|idx| self.pou.stack.get_mut(idx))
                    {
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
    ///
    /// # Arguments
    ///
    /// * `framing` - Precomputed SIR `FramingPlan` for the active term.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `reader.skip_bits` hits EOF, or
    /// `DFDLErrorKind::SchemaDefinition` if `ensure_bit_order` detects a non-byte-aligned `bitOrder` change.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
    pub(crate) fn apply_term_left_framing(
        &mut self,
        framing: &dfdl_sir::semantic::FramingPlan,
    ) -> DFDLResult<()> {
        let align_pos = self.alignment_bit_position();
        dfdl_kernel::shared::framing::apply_left_framing_plan_at(self.reader, align_pos, framing, 0)
    }

    /// Returns the authoritative precomputed SIR `FramingPlan` for `id`, or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_framing_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<dfdl_sir::semantic::FramingPlan> {
        self.core.require_framing_plan(id)
    }

    /// Returns the authoritative precomputed SIR `OccurrencePlan` for `id`, or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_occurrence_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&dfdl_sir::semantic::OccurrencePlan> {
        self.core.require_occurrence_plan(id)
    }

    /// Returns the authoritative precomputed SIR `CompiledValidationPlan` for `id`, or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_validation_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&dfdl_sir::semantic::CompiledValidationPlan> {
        self.core.require_validation_plan(id)
    }

    /// Returns the authoritative precomputed SIR `StatementPlan` for `id`, or fails with `InternalInvariant`.
    #[inline]
    pub(crate) fn require_statement_plan(
        &self,
        id: NodeId,
    ) -> DFDLResult<&dfdl_sir::semantic::StatementPlan> {
        self.core.require_statement_plan(id)
    }

    /// Skips `trailingSkip` bits after a term's own terminator and before post-parse statements.
    pub(crate) fn apply_term_trailing_skip(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        let framing = self.require_framing_plan(term.id)?;
        let align_pos = self.alignment_bit_position();
        dfdl_kernel::shared::framing::apply_trailing_skip_at(
            self.reader,
            align_pos,
            framing.trailing_skip_bits,
            framing.bit_order,
            0,
        )
    }

    /// Test-only helper forwarding `parse_term_inner_with_parent` with `parent_initiated_content = false`.
    ///
    /// # Arguments
    ///
    /// * `id` - Compiled `NodeId` of the term to parse.
    /// * `builder` - Target `InfosetBuilder`.
    ///
    /// # Errors
    ///
    /// Propagates any error from `parse_term_inner_with_parent`.
    #[cfg(test)]
    fn parse_term_inner(
        &mut self,
        id: NodeId,
        builder: &mut dyn ParseInfosetSink,
    ) -> DFDLResult<()> {
        self.parse_term_inner_with_parent(id, builder, false)
    }

    /// Core term dispatcher handling hidden-group scoping, Phase B fused fixed-binary sequence
    /// execution, pre-body pattern/variable/framing statements, kind dispatch, and bit-order
    /// / NVI unwinding.
    ///
    /// Execution order for non-element terms (groups and group refs) follows DFDL §9.5:
    /// 1. Eligible statement-free fixed-binary sequences take the fused `try_parse_fixed_binary_sequence`
    ///    fast path and fall back to `parse_sequence_term` only when runtime preconditions fail.
    /// 2. Pattern-based `<dfdl:discriminator>` and `<dfdl:assert>` statements execute before NVI,
    ///    `setVariable`, and left framing (`§9.5`).
    /// 3. `dfdl:newVariableInstance` and `dfdl:setVariable` execute next, followed by dynamic
    ///    `byteOrder`/`encoding` evaluation and left framing (`leadingSkip` + `alignment`).
    /// 4. If step 3 fails with a non-fatal error and an expression-based `<dfdl:discriminator>` is
    ///    attached, that discriminator is still evaluated so a `true` result resolves the enclosing PoU.
    /// 5. Dispatches by `SemanticTermKind` (`Element`, `Sequence`, `Choice`, or `GroupRef`).
    /// 6. Restores `outer_saved_bit_order` on byte-aligned group exit and always pops any pushed NVI
    ///    bindings and restores `in_hidden_group`.
    ///
    /// # Arguments
    ///
    /// * `id` - Compiled `NodeId` of the term to execute.
    /// * `builder` - Mutable `InfosetBuilder` receiving emitted infoset events.
    /// * `parent_initiated_content` - `true` if the enclosing group has `dfdl:initiatedContent="yes"`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` / `DFDLErrorKind::SchemaDefinition` for missing
    /// schema terms, or propagates parse/validation/expression errors from statements and child terms.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statements)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit Order)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    fn parse_term_inner_with_parent(
        &mut self,
        id: NodeId,
        builder: &mut dyn ParseInfosetSink,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let term = self.core.schema.semantic_term(id).ok_or_else(|| {
            if self.core.schema.has_term_slot(id) {
                DFDLError::internal_invariant_static(
                    "Internal Semantic IR invariant violation: missing SemanticTerm for term",
                )
            } else {
                DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Term NodeId missing from compiled schema graph",
                )
            }
        })?;
        self.core.current_term_id = Some(id);

        // Preserve and propagate hidden-group flag down into descendant subtrees.
        let prev_in_hidden = self.frame_flags.in_hidden_group;
        if term.framing.is_hidden {
            self.frame_flags.in_hidden_group = true;
        }
        // Elements scope NVI per occurrence inside parse_single_element_occurrence so
        // sequence element members get NVI too and array iterations stay isolated.
        let is_element = term.is_element();
        let has_nvi = !is_element && term.stmt_flags.has_new_variable_instances();
        let mut nvi_pushed = false;

        let outer_res: DFDLResult<()> = (|| {
            let outer_saved_bit_order = self.reader.bit_order();
            // Phase B fast path: statement-free fixed-binary sequences bypass general statement/member dispatch.
            if !is_element
                && !self.core.fused_telemetry.force_general_exec
                && !parent_initiated_content
                && !term.stmt_flags.has_any()
            {
                if let SemanticTermKind::Sequence(ref seq) = term.kind {
                    if seq.fixed_binary.is_some() {
                        let framing = self.require_framing_plan(id)?;
                        // Pre-set byte-aligned target bitOrder before leadingSkip/alignment checks.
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
                        // Fallback: evaluate dynamic BO/encoding if needed and run general sequence execution.
                        self.evaluate_dynamic_bo_enc_sir(term, builder, None, false)?;
                        let res =
                            self.parse_sequence_term(term, seq, builder, parent_initiated_content);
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
                // Pattern statements may depend on dynamic encoding/byteOrder on the group itself.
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

                // Group NVI, setVariable, dynamic framing properties, and left alignment/skip.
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
                // DFDL §9.2 / §9.5: Even if pre-body framing/statements fail non-fatally, evaluate any
                // attached expression discriminator so a true result can still discriminate the PoU.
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

            // Dispatch to element, sequence, choice, or group-reference parser implementation.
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

            // Restore caller's bitOrder after a non-element group finishes on a byte boundary.
            if res.is_ok()
                && !is_element
                && self.reader.bit_order() != outer_saved_bit_order
                && self.alignment_bit_position().is_multiple_of(8)
            {
                self.reader.set_bit_order(outer_saved_bit_order);
            }

            res
        })();

        // Always unwind NVI variable bindings and hidden-group flag regardless of parse success/failure.
        if nvi_pushed {
            self.pop_new_variable_instances(term);
        }

        self.frame_flags.in_hidden_group = prev_in_hidden;
        outer_res
    }

    /// Executes a closure using a child `ParserEngine` bound to a sub-stream `BitReader`.
    ///
    /// Used by DFDL layer transforms to parse a transformed or slice-backed sub-stream (`layer_bit_origin = 0`,
    /// isolated `in_scope_delimiters` / `in_scope_terminators`), while forwarding current variable
    /// bindings, `pou_stack`, `enclosing_complex_elements`, validation diagnostics, and registries.
    /// Upon completion, merges mutated `active_variable_map`, `pou_stack`, `validation_errors`,
    /// `validation_errors_dropped`, `warnings`, and fused-sequence counters back into `self` and
    /// invalidates `cached_var_length`.
    ///
    /// # Arguments
    ///
    /// * `sub_reader` - Bit reader over the transformed or partitioned byte slice.
    /// * `f` - Execution closure evaluated against the isolated child `ParserEngine`.
    ///
    /// # Returns
    ///
    /// Value returned by `f`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    pub(crate) fn run_sub_engine<F, R>(
        &mut self,
        sub_reader: &mut BitReader<dfdl_core::io::SliceByteSource<'_>>,
        f: F,
    ) -> R
    where
        F: FnOnce(&mut ParserEngine<'_>) -> R,
    {
        // Construct a sub-engine with fresh delimiter stacks and zeroed layer origin.
        let mut sub_engine = ParserEngine {
            core: self.core.fork_for_subengine(true, true),
            reader: sub_reader,
            delim_scope: DelimiterScope {
                in_scope_delimiters: Vec::new(),
                in_scope_terminators: Vec::new(),
                outer_bounded_terminators: self.delim_scope.outer_bounded_terminators,
                encoding: self.delim_scope.encoding,
                ignore_case: self.delim_scope.ignore_case,
            },
            pou: self.pou.clone(),
            options: self.options,
            frame_flags: self.frame_flags.fork_for_layer(),
            enclosing_complex_elements: self.enclosing_complex_elements.clone(),
            cached_var_length: self.cached_var_length,
            regex_scratch: dfdl_core::pattern::RegexScratch::new(),
            dynamic_overrides: self.dynamic_overrides.clone(),
        };
        let res = f(&mut sub_engine);
        // Merge execution statistics, variable mutations, PoU discriminations, and diagnostics back.
        self.core.merge_subengine(sub_engine.core, true);
        self.cached_var_length = None;
        self.pou.stack = sub_engine.pou.stack;
        res
    }

    /// Returns `true` when at document EOF and `dfdl:documentFinalTerminatorCanBeMissing`
    /// allows omitting a delimiter/terminator because no enclosing terminator is in scope.
    ///
    /// Checks `outer_bounded_terminators == 0` in addition to `in_scope_terminators.is_empty()`
    /// so bounded complex elements do not suppress required terminators when outer terminators exist.
    ///
    /// # Arguments
    ///
    /// * `term` - Active `SemanticTerm` whose `framing.document_final_terminator_can_be_missing` flag is tested.
    ///
    /// # Returns
    ///
    /// `true` if a missing final terminator at document EOF is permitted by schema and scope.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`dfdl:documentFinalTerminatorCanBeMissing`)
    #[inline]
    pub(crate) fn can_omit_document_final_terminator_sir(&self, term: &SemanticTerm) -> bool {
        self.reader.is_document_eof()
            && term.framing.document_final_terminator_can_be_missing
            && self.delim_scope.in_scope_terminators.is_empty()
            && self.delim_scope.outer_bounded_terminators == 0
    }

    /// Validates that the reader is on a byte boundary before switching `dfdl:bitOrder` to `target`.
    ///
    /// No-ops immediately when `self.reader.bit_order() == target`. Otherwise checks
    /// `alignment_bit_position() % 8 == 0` via `check_bit_order_byte_boundary` before updating
    /// the reader's active bit order.
    ///
    /// # Arguments
    ///
    /// * `target` - Desired `BitOrder` (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` (`NotByteAligned`) when switching `bitOrder` at
    /// a non-byte-aligned bit position.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit Order)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Interaction of `bitOrder` and `byteOrder`)
    #[inline]
    pub(crate) fn ensure_bit_order(
        &mut self,
        target: dfdl_core::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        let align_pos = self.alignment_bit_position();
        dfdl_kernel::shared::framing::ensure_bit_order_at(self.reader, align_pos, target)
    }

    /// Returns `true` when `delim` is empty or contains only `%ES;` (empty-string) alternatives.
    ///
    /// # Arguments
    ///
    /// * `delim` - Raw whitespace-separated DFDL delimiter specification string.
    ///
    /// # Returns
    ///
    /// `true` if `delim` is empty or every whitespace-delimited alternative token is `"%ES;"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Delimiters and `%ES;`)
    #[inline]
    pub(crate) fn is_empty_only_delimiter(delim: &str) -> bool {
        delim.is_empty() || delim.split_whitespace().all(|tok| tok == "%ES;")
    }

    /// Returns `true` when a single delimiter alternative can match zero characters (`%ES;` or `%WSP*;`).
    ///
    /// Delegates to `delimiters::delim_token_matches_empty`.
    ///
    /// # Arguments
    ///
    /// * `tok` - Single whitespace-separated DFDL delimiter alternative token.
    ///
    /// # Returns
    ///
    /// `true` when `tok` can match zero characters; `false` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Character Entities)
    #[inline]
    pub(crate) fn delim_token_matches_empty(tok: &str) -> bool {
        delimiters::delim_token_matches_empty(tok)
    }
}

#[cfg(test)]
mod state_substruct_tests {
    use super::{DelimiterScope, PointOfUncertainty, PouKind, PouTracker};
    use dfdl_core::encoding::EncodingKind;
    use dfdl_kernel::shared::runtime::RuntimeDiagnostics;

    /// Verifies default initialization and stack operations on parser state sub-structs.
    #[test]
    fn test_parser_state_substructs() {
        let diag = RuntimeDiagnostics::default();
        assert!(diag.errors.is_empty());
        assert_eq!(diag.errors_dropped, 0);
        assert!(diag.warnings.is_empty());

        let scope = DelimiterScope::default();
        assert!(scope.in_scope_delimiters.is_empty());
        assert!(scope.in_scope_terminators.is_empty());
        assert_eq!(scope.outer_bounded_terminators, 0);
        assert_eq!(scope.encoding, EncodingKind::Utf8);
        assert!(!scope.ignore_case);

        let mut pou = PouTracker::default();
        assert!(pou.is_empty());
        pou.push(PointOfUncertainty {
            kind: PouKind::Choice {
                initiated_content: false,
            },
            is_discriminated: false,
        });
        assert_eq!(pou.len(), 1);
        if let Some(top) = pou.last_mut() {
            top.is_discriminated = true;
        }
        assert!(pou.as_slice().first().is_some_and(|p| p.is_discriminated));
        pou.truncate(0);
        assert!(pou.is_empty());
    }

    /// Verifies `RuntimeCore::fork_for_subengine` and `merge_subengine` propagate limits,
    /// registries, telemetry, validation errors, and drained variable warnings.
    #[test]
    fn test_runtime_core_fork_and_merge_propagates_all_fields() -> dfdl_core::error::DFDLResult<()>
    {
        use dfdl_core::error::DFDLError;
        use dfdl_core::expr::variables::VariableMap;
        use dfdl_core::infoset::DfdlSimpleType;
        use dfdl_core::kernel::ValidationMode;
        use dfdl_core::types::QName;
        use dfdl_hir::builder::SchemaBuilder;
        use dfdl_hir::ir::{CompiledElement, CompiledType, TermKind};
        use dfdl_kernel::shared::runtime::RuntimeCore;

        let mut b = SchemaBuilder::new();
        let root = b.add_term(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )?;
        b.set_root(root);
        let schema = b.build_semantic()?;

        let mut parent: RuntimeCore<'_, ()> = RuntimeCore::new(&schema);
        let dummy_reg = ();
        parent.function_registry = Some(&dummy_reg);
        parent.validation_mode = ValidationMode::Full;
        parent.current_occurs_index = 3;
        parent.in_array_context = true;
        parent.limits.max_nesting_depth = 42;
        parent.recursion_depth = 5;
        parent.fused_telemetry.force_general_exec = true;
        parent.fused_telemetry.record_hit();
        parent.diagnostics.warnings.push("p-warn".into());

        let mut child = parent.fork_for_subengine(false, false);
        assert_eq!(child.validation_mode, ValidationMode::Full);
        assert_eq!(child.current_occurs_index, 3);
        assert!(child.in_array_context);
        assert_eq!(child.limits.max_nesting_depth, 42);
        assert_eq!(child.recursion_depth, 5);
        assert!(child.fused_telemetry.force_general_exec);
        assert_eq!(child.fused_telemetry.hits, 0);
        assert!(child.function_registry.is_some());
        child.fused_telemetry.record_hit();
        child.fused_telemetry.record_fallback();
        child.diagnostics.warnings.push("c-warn".into());
        child.diagnostics.errors_dropped = 1;
        child.diagnostics.push_error(DFDLError::validation(
            dfdl_core::ValidationKind::MinOccurs,
            "c-err",
        ));
        let mut vm = VariableMap::new();
        vm.warnings.push("vm-warn".into());
        child.diagnostics.drain_variable_warnings(&mut vm);
        assert!(vm.warnings.is_empty());

        parent.merge_subengine(child, false);
        assert_eq!(parent.fused_telemetry.hits, 2);
        assert_eq!(parent.fused_telemetry.fallbacks, 1);
        assert_eq!(parent.diagnostics.errors.len(), 1);
        assert_eq!(parent.diagnostics.errors_dropped, 1);
        assert_eq!(
            parent.diagnostics.warnings,
            vec!["p-warn", "c-warn", "vm-warn"]
        );
        Ok(())
    }

    /// Verifies `ParserFrameFlags::fork_for_layer` preserves `in_hidden_group` while resetting
    /// enclosing-sibling, layer-origin, and terminator-suppression flags.
    #[test]
    fn test_parser_frame_flags_fork_for_layer() {
        use super::ParserFrameFlags;

        let hidden = ParserFrameFlags {
            has_following_enclosing_sibling: true,
            in_hidden_group: true,
            layer_bit_origin: 64,
            suppress_own_terminator: true,
        };
        let forked = hidden.fork_for_layer();
        assert!(!forked.has_following_enclosing_sibling);
        assert!(forked.in_hidden_group);
        assert_eq!(forked.layer_bit_origin, 0);
        assert!(!forked.suppress_own_terminator);

        let visible = ParserFrameFlags {
            in_hidden_group: false,
            ..hidden
        };
        let forked_visible = visible.fork_for_layer();
        assert!(!forked_visible.in_hidden_group);
        assert!(!forked_visible.has_following_enclosing_sibling);
        assert_eq!(forked_visible.layer_bit_origin, 0);
        assert!(!forked_visible.suppress_own_terminator);
    }
}
