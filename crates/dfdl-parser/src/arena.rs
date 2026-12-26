//! Direct zero-allocation parsing into a reusable `InfosetArena`.
//!
//! # Architecture Role
//!
//! Bypasses per-node `InfosetElement` / `Vec` / `String` heap allocations completely for schemas
//! covered by `schema_supports_direct_arena`. Eligibility is decided statically once during
//! `SemanticSchema` lowering (cached in `SchemaCapabilities`) and guarantees the following
//! runtime behavior:
//! - Eligible schemas parse directly into the flat node table and byte slab of `InfosetArena`,
//!   with **zero steady-state heap allocations** once the arena has warmed up.
//! - Ineligible schemas delegate up-front to `ParserEngine::parse_document_with_diagnostics`
//!   followed by `InfosetArena::ingest_document`, preserving full general-parser coverage.
//! - Runtime parse or decode errors on direct-eligible schemas always return `Err(DFDLError)`
//!   directly and **never** fall back to the general `InfosetBuilder`.
//!
//! # Execution Paths
//!
//! Two public entry points share the single stack-only `DirectArenaParser` engine:
//! 1. `parse_into_arena`: stateless entry point generic over `B: ByteSource` for monomorphized
//!    I/O with `ValidationMode::Off` and default tunables.
//! 2. `ParserEngine::parse_into_arena` / `ParserEngine::parse_into_arena_checked`: stateful
//!    entry points over `dyn ByteSource` that preserve `ValidationMode`, calendar overrides,
//!    expression coercion tunables, and `fused_sequence_hits` telemetry.
//!
//! ```text
//!   parse_into_arena / ParserEngine::parse_into_arena
//!          │
//!          ├─ schema_supports_direct_arena == false
//!          │     └─► parse_document_with_diagnostics() ─► InfosetArena::ingest_document()
//!          │
//!          └─ schema_supports_direct_arena == true
//!                └─► DirectArenaParser::arena_parse_term(root_id)
//!                      ├─ Sequence (FixedBinarySequencePlan)
//!                      │     ├─ can_use_aligned_slice ─► contiguous peek_bytes loop
//!                      │     └─ fallback              ─► bit-level step loop
//!                      ├─ Choice   ─► dfdlx:lookAhead ─► lookup_u64 ─► branch term
//!                      ├─ Complex  ─► bit_limit clamp ─► children   ─► skip trailing pad
//!                      └─ Simple   ─► align/initiator ─► codec      ─► push_simple_arena_value
//! ```
//!
//! # Supported DFDL Subset (Static Eligibility Contract)
//!
//! Schemas marked direct-eligible satisfy strict invariants verified by `arena_eligibility`:
//! - **Framing**: `AlignmentKind::Automatic`, zero leading/trailing skip bits, no hidden groups,
//!   no escape schemes, no terminators or separators, and at most static single-byte-compatible
//!   ASCII initiators.
//! - **Occurrences**: `Fixed`, `Implicit` (either fixed `min == max`, or complex arrays guarded
//!   solely by `<dfdl:discriminator testKind="pattern" testPattern="."/>`), or `Expression`
//!   resolved via a static constant or unpredicated `../<local>` sibling path.
//! - **Choices**: `ChoiceParseDispatch::Direct` with `dfdlx:lookAhead` bit extraction.
//! - **Simple Codecs**: `BinaryStandardInt` (1-64 bits), IEEE `BinaryFloat` (32/64 bits),
//!   `BinaryBoolean` (1-32 bits), fixed-length `BinaryHex`, fixed-length ASCII `TextString`,
//!   and strict packed-BCD `BinaryCalendar`.
//! - **Fused Sequences**: `FixedBinarySequencePlan` executes eligible flat binary sequences
//!   via either a contiguous byte-slice fast path or a bit-level loop.
//!
//! # Arena Memory Model
//!
//! `InfosetArena` stores parsed elements in two contiguous flat arrays:
//! - A node table (`ArenaNode`) capturing `QName`, parent/sibling topology, bit span
//!   `(start_bit, bit_len)`, and inline `ArenaValue` payloads for numbers, booleans, and
//!   binary calendars.
//! - A UTF-8 / raw-byte slab (`u8`) referenced by `ArenaBytesSpan { offset, len }` for
//!   `String` and `HexBinary` elements.
//!
//! Calling `arena.reset()` rewinds both write cursors to zero without deallocating heap
//! buffers, allowing repeated invocations over reused arenas to run in **O(N)** time with
//! zero allocator calls once warmed.
//!
//! # Error & Fallback Semantics
//!
//! Direct-arena execution is strictly fail-fast:
//! - **Ineligible schemas** are routed up-front via `schema_supports_direct_arena` to the
//!   general parser and ingested into `arena` afterward.
//! - **Eligible schemas** never retry or fall back to `InfosetBuilder`
//!   when wire data is malformed, truncated, fails a `dfdlx:lookAhead` branch key, or has
//!   trailing leftover bytes after parsing the root element.
//! - **Validation** (`Limited` / `Full`) collects non-fatal XSD facet, `@fixed`, and
//!   `occursCount` cardinality errors using the same `SemanticSchema` helpers as `ParserEngine`
//!   so diagnostics match bit-for-bit.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing Overview)
//! - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Leftover Data Check)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminators)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit Order)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Alignment)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence)

extern crate alloc;
use alloc::vec::Vec;

use super::element;
use super::{check_eof_leftover, ParserEngine};
use crate::ValidationMode;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{
    ArenaElementState, ArenaNameId, ArenaNodeId, ArenaValue, BinaryTime, CalendarDate,
    CalendarDateTime, CalendarTime, DfdlSimpleType, DfdlValue, InfosetArena,
};
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::traits::ByteSource;
use dfdl_core::io::{BitOrder, ByteOrder};
use dfdl_kernel::shared::binary_scalar::{
    arena_value_to_usize, decode_aligned_int_arena, decode_aligned_int_slice,
    decode_aligned_raw_u64, decode_bcd_layout_arena_strict_with_reference_year,
    decode_bcd_layout_strict_with_reference_year, decode_binary_boolean_bits,
    decode_binary_standard_int_bits, decode_fixed_ascii_bytes, effective_int_byte_order_parse,
    extract_bool_reps, reorder_float32_bits_parse, reorder_float64_bits_parse,
    trim_fixed_ascii_slice,
};
use dfdl_sir::semantic::arena_eligibility::{
    decode_single_ascii_pad_byte, extract_parent_sibling_local, has_dot_pattern_discriminator_only,
    static_ascii_initiator,
};
use dfdl_sir::semantic::{
    AlignedScalarOp, ChoiceParseDispatch, ContentBoundary, ExprOrigin, FixedBinaryScalarCodec,
    FixedBinarySequencePlan, FusedAlignedOp, OccurrencePlan, PhysicalCodecPlan, RuntimeValue,
    SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_sir::types::{
    BinaryCalendarRep, NodeId, OccursCountKind, TextJustification, TextTrimKind,
};

/// Returns `true` when `schema` was statically precomputed as eligible for direct
/// zero-allocation parsing into `InfosetArena`.
///
/// The capability bit is computed once during `SemanticSchema` lowering by
/// `arena_eligibility::compute_direct_arena_parse` so runtime entry points perform an O(1)
/// bitmask check before dispatching.
///
/// # Arguments
/// - `schema`: Lowered semantic schema whose `SchemaCapabilities` flags are inspected.
///
/// # Returns
/// `true` iff every reachable term in `schema` satisfies the direct-arena parse invariants.
#[inline]
#[must_use]
pub(crate) const fn schema_supports_direct_arena(schema: &SemanticSchema) -> bool {
    schema.capabilities().supports_direct_arena_parse()
}

/// Converts a stack-only scalar `DfdlValue` into an `ArenaValue` with zero heap allocation.
///
/// Only inline-representable scalar variants and binary calendar representations are accepted;
/// heap-allocated or text-based variants (`String`, `HexBinary`, `Decimal`, `Integer`,
/// text calendars) return `None` because strings and byte blobs must be interned directly into
/// `InfosetArena`'s byte slab via `ArenaBytesSpan`.
///
/// # Arguments
/// - `val`: Decoded `DfdlValue` produced by a shared scalar decoder.
///
/// # Returns
/// `Some(ArenaValue)` for stack-only numeric, boolean, and binary calendar values; `None`
/// otherwise.
#[inline]
pub(crate) fn scalar_dfdl_to_arena(val: &DfdlValue) -> Option<ArenaValue> {
    // Map all fixed-width integer and binary calendar variants 1:1; reject heap/text variants.
    match val {
        // Signed 8/16/32/64-bit integer scalars stored inline in `ArenaValue`.
        DfdlValue::Int(v) => Some(ArenaValue::Int(*v)),
        DfdlValue::Long(v) => Some(ArenaValue::Long(*v)),
        DfdlValue::Short(v) => Some(ArenaValue::Short(*v)),
        DfdlValue::Byte(v) => Some(ArenaValue::Byte(*v)),
        // Unsigned 8/16/32/64-bit integer scalars stored inline in `ArenaValue`.
        DfdlValue::UnsignedLong(v) => Some(ArenaValue::UnsignedLong(*v)),
        DfdlValue::UnsignedInt(v) => Some(ArenaValue::UnsignedInt(*v)),
        DfdlValue::UnsignedShort(v) => Some(ArenaValue::UnsignedShort(*v)),
        DfdlValue::UnsignedByte(v) => Some(ArenaValue::UnsignedByte(*v)),
        // Fixed-width boolean and IEEE-754 floating-point scalars.
        DfdlValue::Boolean(v) => Some(ArenaValue::Boolean(*v)),
        DfdlValue::Float(v) => Some(ArenaValue::Float(*v)),
        DfdlValue::Double(v) => Some(ArenaValue::Double(*v)),
        // Packed-BCD / binary calendar values fit inline without string slab interning.
        DfdlValue::DateTime(CalendarDateTime::Binary(dt)) => Some(ArenaValue::DateTime(*dt)),
        DfdlValue::Date(CalendarDate::Binary(d)) => Some(ArenaValue::Date(*d)),
        DfdlValue::Time(CalendarTime::Binary(t)) => Some(ArenaValue::Time(*t)),
        // Heap-allocated strings, hex blobs, decimals, bigints, and text calendars are excluded.
        _ => None,
    }
}

/// Resolves a relative `../<local>` occurrence count directly from `parent_id`'s children in `arena`.
///
/// Scans already-committed, non-hidden child nodes under `parent_id` in `arena` to locate
/// the unique simple-value element whose local name matches `local`, then converts its value
/// to `usize` via `arena_value_to_usize`.
///
/// # Arguments
/// - `arena`: Populated `InfosetArena` holding previously parsed siblings.
/// - `parent_id`: `ArenaNodeId` of the enclosing complex element (`None` at document root).
/// - `local`: Unprefixed local element name extracted from `../<local>`.
///
/// # Returns
/// The non-negative integer occurrence count when exactly one matching sibling exists.
///
/// # Errors
/// - `DFDLErrorKind::Parse`: `parent_id` is `None`, no visible sibling named `local` has a
///   scalar value yet, or the sibling value is negative or non-integer.
/// - `DFDLErrorKind::SchemaDefinition`: More than one visible sibling matches `local`, making
///   the unpredicated path ambiguous per XPath / DFDL rules.
///
/// # Normative References
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCount`)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL Expressions)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn resolve_parent_sibling_occurs_count(
    arena: &InfosetArena,
    parent_id: Option<ArenaNodeId>,
    local: &str,
) -> DFDLResult<usize> {
    // A `../<local>` expression requires an enclosing complex parent element.
    let Some(pid) = parent_id else {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!(
                "Parse Error: Missing parent element resolving occursCount '../{}'",
                local
            ),
        ));
    };
    let mut matched: Option<ArenaValue> = None;
    let mut match_count: usize = 0;
    // Walk committed children of `parent_id`, ignoring hidden elements and complex containers.
    for (_, child) in arena.children(pid) {
        // Match only non-hidden simple-valued siblings with the exact local name.
        if !child.is_hidden()
            && arena
                .node_name(child)
                .is_some_and(|n| n.local_name == local)
        {
            if let ArenaElementState::Value(v) = child.state {
                // Keep the latest scalar value and track total matches to detect ambiguity.
                matched = Some(v);
                match_count = match_count.saturating_add(1);
            }
        }
    }
    // Zero matches means the referenced sibling was not parsed before this array element.
    if match_count == 0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!(
                "Parse Error: Missing sibling '../{}' for occursCount",
                local
            ),
        ));
    }
    // Unpredicated path expressions must resolve to a single node in DFDL.
    if match_count > 1 {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Ambiguous unpredicated path '../{}' ({} matches)",
                local,
                match_count
            ),
        ));
    }
    // Coerce the matched scalar `ArenaValue` to a non-negative `usize` count.
    // Reject non-integer siblings with `Parse` and oversized `UnsignedLong` with `ImplementationLimit` (`AUD-M04`).
    match matched {
        Some(dfdl_core::infoset::ArenaValue::UnsignedLong(u)) => usize::try_from(u).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: occursCount exceeds platform usize limit",
            )
        }),
        Some(val) => arena_value_to_usize(val).ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Invalid negative/non-integer occursCount in '../{}'",
                    local
                ),
            )
        }),
        None => Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!(
                "Parse Error: Invalid negative/non-integer occursCount in '../{}'",
                local
            ),
        )),
    }
}

/// Mutable validation diagnostic collector borrowed when `ValidationMode != Off`.
///
/// Kept behind `Option<DirectArenaParseValidation<'v>>` on `DirectArenaParser` so stateless
/// fast-path callers (`ValidationMode::Off`) pay zero pointer or capacity overhead.
///
/// # Fields
/// - `mode`: Distinguishes `Limited` (schema/facet checks) from `Full` (plus `@fixed`).
/// - `errors`: Shared vector owned by `ParserEngine`, cleared at the start of each parse.
/// - `dropped`: Counter incremented whenever bounded diagnostic storage refuses a push.
///
/// # Normative References
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
pub(super) struct DirectArenaParseValidation<'v> {
    /// Active validation strictness (`Limited` or `Full`).
    pub(super) mode: ValidationMode,
    /// Diagnostic list accumulating non-fatal validation errors.
    pub(super) errors: &'v mut Vec<DFDLError>,
    /// Counter tracking diagnostics dropped on allocation failure.
    pub(super) dropped: &'v mut usize,
}

/// Lightweight, stack-only direct arena parser (~48 B, zero `Vec` / `BTreeMap` / `RegexScratch`).
///
/// Generic over `B: ByteSource + ?Sized` so `parse_into_arena` executes with monomorphized I/O
/// while `ParserEngine::parse_into_arena` reuses the exact same implementation over `dyn ByteSource`.
///
/// # Type & Lifetime Parameters
/// - `'a`: Borrows the compiled `SemanticSchema` and mutable `BitReader` for the parse call.
/// - `'v`: Borrows `ParserEngine`'s diagnostic buffers when `ValidationMode != Off`.
/// - `B`: Concrete `ByteSource` (monomorphized in `parse_into_arena`) or `dyn ByteSource`
///   (in `ParserEngine::parse_into_arena`).
///
/// # Monomorphization vs Dynamic Dispatch
/// Defining the parser struct over `B: ByteSource + ?Sized` lets `parse_into_arena<B, S>`
/// inline `BitReader<B>` I/O calls directly, while `ParserEngine` passes `dyn ByteSource`
/// through the exact same state machine without duplicating any parsing logic.
///
/// # Memory Layout Invariant
/// Kept compact (`<= 64` bytes on 64-bit targets, verified in `tests`) so recursive descent across
/// nested complex elements and sequences incurs minimal stack frame growth.
pub(super) struct DirectArenaParser<'a, 'v, B: ByteSource + ?Sized> {
    /// Immutable lowered Semantic IR schema supplying terms, codecs, and validation plans.
    pub(super) schema: &'a SemanticSchema,
    /// Borrowed bit-level input stream positioned at the current parse offset.
    pub(super) reader: &'a mut BitReader<B>,
    /// Whether XPath expression results may be implicitly coerced (`!disallow_expression_result_coercion`).
    pub(super) allow_expression_result_coercion: bool,
    /// Forces member-by-member execution instead of `FixedBinarySequencePlan` fusion when `true`.
    pub(super) force_general_exec: bool,
    /// Whether runtime calendar overrides (`calendarLanguage` / `calendarTimeZone`) are set on `ParserEngine`.
    pub(super) has_calendar_overrides: bool,
    /// Whether an explicit deterministic `reference_year` was supplied (`AUD-F10b`).
    pub(super) has_reference_year: bool,
    /// Current recursive term depth (packed into existing padding after the `bool` fields).
    pub(super) current_nesting_depth: u16,
    /// Maximum allowed recursive term depth from `ResourceLimits::max_nesting_depth`.
    pub(super) max_nesting_depth: u16,
    /// Deterministic reference year value when `has_reference_year == true` (`AUD-F10b`).
    pub(super) reference_year: i32,
    /// Telemetry counter incremented for each sequence executed via `FixedBinarySequencePlan`.
    pub(super) fused_sequence_hits: usize,
    /// Optional validation state (`None` on fast `ValidationMode::Off` stateless runs).
    pub(super) validation: Option<DirectArenaParseValidation<'v>>,
    /// Maximum array occurrences permitted on direct-arena loops (`u32` keeps struct `<= 64` bytes).
    pub(super) max_array_occurrences: u32,
}

/// Emits XSD facet and `@fixed` validation diagnostics for an `ArenaValue` when validation is enabled.
///
/// Materializes a temporary `DfdlValue` via `arena.to_dfdl_value(val)` only when validation
/// is active (`Limited` or `Full`) and the term's `ValidationPlan` actually declares facets,
/// `stringAsXml`, or a `@fixed` attribute. Non-fatal validation errors are appended to
/// `val_state.errors` while incrementing `val_state.dropped` if diagnostic capacity is exhausted.
///
/// # Edge Cases
/// - Returns immediately with zero allocations or `DfdlValue` materialization whenever
///   `validation` is `None`, `mode == ValidationMode::Off`, or no constraints apply.
/// - `end_byte` is passed as `end_bit / 8` to align diagnostic location offsets with the
///   general element parser.
///
/// # Arguments
/// - `schema`: Compiled `SemanticSchema` containing validation plans and facet checkers.
/// - `validation`: Optional mutable validation diagnostic collector (`None` when `Off`).
/// - `term`: `SemanticTerm` of the simple element just decoded.
/// - `arena`: `InfosetArena` used to resolve `ArenaBytesSpan` strings/hex back into `DfdlValue`.
/// - `val`: Newly decoded `ArenaValue` to validate.
/// - `end_byte`: 0-based byte offset immediately following the element for diagnostic context.
///
/// # Normative References
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple Type Facets)
pub(super) fn push_arena_scalar_validation(
    schema: &SemanticSchema,
    validation: &mut Option<DirectArenaParseValidation<'_>>,
    term: &SemanticTerm,
    arena: &InfosetArena,
    val: &ArenaValue,
    end_byte: usize,
) -> DFDLResult<()> {
    // Skip entirely when validation is disabled (`None` or `ValidationMode::Off`).
    let Some(val_state) = validation.as_mut() else {
        return Ok(());
    };
    // Double-check `mode` in case a caller constructed `DirectArenaParseValidation` with `Off`.
    if val_state.mode == ValidationMode::Off {
        return Ok(());
    }
    // Avoid `to_dfdl_value` conversion unless the term actually carries facets or `@fixed`.
    let Some(vplan) = schema.validation_plan(term.id) else {
        return Ok(());
    };
    // Check whether XSD facets, `stringAsXml`, or `@fixed` require validating this scalar value.
    if !dfdl_sir::semantic::SemanticSchema::plan_needs_scalar_validation(vplan, false) {
        return Ok(());
    }
    // Materialize `DfdlValue` once and run enabled facet and `@fixed` checks.
    let dfdl_val = arena.to_dfdl_value(val);
    schema.validate_term_with_plan(
        term,
        vplan,
        &dfdl_val,
        &term.name,
        Some(end_byte),
        false,
        val_state.errors,
        val_state.dropped,
    )
}

/// Parses an entire input bitstream into a reusable [`InfosetArena`] without constructing a
/// full [`ParserEngine`] when the schema supports direct arena execution.
///
/// Resets `arena` in-place (preserving allocated node and byte-slab capacity) so steady-state
/// iterations perform zero heap allocations on direct-arena-eligible schemas, with validation
/// disabled (`ValidationMode::Off`) and static monomorphized I/O over `BitReader<B>`.
/// Ineligible schemas automatically delegate to [`ParserEngine::parse_into_arena_checked`].
///
/// # Performance & Allocation Lifecycle
/// - First call grows `arena`'s node vector and byte slab to accommodate the document.
/// - Subsequent calls with the same `arena` reuse existing capacity with zero heap allocations
///   when the schema is direct-arena-eligible and the input contains pure 7-bit ASCII strings.
/// - Using generic `B: ByteSource` enables static dispatch across `BitReader<B>` methods instead
///   of `dyn ByteSource` vtable calls.
///
/// # Arguments
/// - `schema`: Compiled schema (`&SemanticSchema` or wrapper implementing `AsRef<SemanticSchema>`).
/// - `reader`: Mutable [`BitReader`] positioned at the start of the input payload.
/// - `arena`: Reusable destination [`InfosetArena`] reset in-place prior to parsing.
///
/// # Returns
/// `Ok(())` when the root element parses completely and no unconsumed trailing bits remain.
///
/// # Errors
/// Returns any fatal parse, decode, EOF, leftover-data, or schema definition error.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing Overview)
/// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Leftover Data Check)
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors)
pub fn parse_into_arena<B: ByteSource, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
) -> DFDLResult<()> {
    parse_into_arena_with_reference_year(schema, reader, arena, None)
}

/// Like [`parse_into_arena`], propagating an explicit deterministic `reference_year` for
/// DFDL 1.0 §13.11 `dfdl:calendarCenturyStart` two-digit year resolution (`AUD-10`).
pub fn parse_into_arena_with_reference_year<B: ByteSource, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
    reference_year: Option<i32>,
) -> DFDLResult<()> {
    let schema = schema.as_ref();
    // Delegate ineligible schemas (outside both direct-arena and hybrid bytecode paths).
    let bytecode_parse_ok = schema.linear_bytecode().is_some_and(|p| p.parse_eligible);
    if !schema_supports_direct_arena(schema) && !bytecode_parse_ok {
        // Construct an ephemeral engine over `&mut BitReader<B>` and enforce strict validation.
        let mut engine = ParserEngine::new(schema, reader);
        if let Some(y) = reference_year {
            engine.set_reference_year(Some(y));
        }
        return engine.parse_into_arena_checked(arena);
    }

    // Bind schema QName pool with zero atomic traffic on reuse when bytecode is eligible.
    if let Some(plan) = schema.linear_bytecode().filter(|p| p.parse_eligible) {
        arena.reset_for_qnames(&plan.qnames);
    } else {
        arena.reset();
    }
    let root_id = schema.root_element_id();
    // Instantiate stack-only runner with validation disabled and monomorphized `BitReader<B>`.
    let default_limits = dfdl_core::limits::ResourceLimits::default();
    let mut runner = DirectArenaParser {
        schema,
        reader,
        // Mirror `ParserEngine` initialization of expression coercion from schema tunables.
        allow_expression_result_coercion: !schema.tunables().disallow_expression_result_coercion,
        // Always enable fused `FixedBinarySequencePlan` execution on stateless runs.
        force_general_exec: false,
        // Stateless API has no dynamic `ParserEngine` calendar overrides.
        has_calendar_overrides: false,
        has_reference_year: reference_year.is_some(),
        // Enforce default nesting-depth cap symmetrically with `ParserEngine` (`AUD-F05`).
        current_nesting_depth: 0,
        max_nesting_depth: u16::try_from(default_limits.max_nesting_depth).unwrap_or(u16::MAX),
        reference_year: reference_year.unwrap_or(0),
        fused_sequence_hits: 0,
        // Stateless entry point runs without validation overhead (`ValidationMode::Off`).
        validation: None,
        max_array_occurrences: u32::try_from(default_limits.max_array_occurrences)
            .unwrap_or(u32::MAX),
    };
    // Parse from the root term via direct fixed-binary bypass, compiled linear bytecode, or recursive arena.
    if let Some(plan) = schema.linear_bytecode().filter(|p| p.parse_eligible) {
        if let Some(dfr) = plan.direct_fixed_root {
            if let Some(SemanticTermKind::Sequence(seq)) =
                schema.semantic_term(dfr.seq_term_id).map(|t| &t.kind)
            {
                if let Some(ref fb) = seq.fixed_binary {
                    let tbl = usize::from(dfr.name_table_idx);
                    let name_ids = plan
                        .fixed_seq_name_ids
                        .get(tbl)
                        .map(alloc::boxed::Box::as_ref);
                    let fused_ops = plan
                        .fixed_seq_fused_ops
                        .get(tbl)
                        .map(alloc::boxed::Box::as_ref);
                    let within_array_bounds = !fb.has_array_steps
                        || fb.steps.iter().all(|s| {
                            s.repeat_count <= 1
                                || runner
                                    .arena_check_array_bounds(s.repeat_count as usize)
                                    .is_ok()
                        });
                    if within_array_bounds {
                        let root_nid = ArenaNameId(u32::from(dfr.root_qname_idx));
                        runner
                            .arena_apply_left_framing(usize::from(dfr.align_bits), dfr.bit_order)?;
                        let track_loc = arena.tracks_locations();
                        let start_bit = if track_loc {
                            runner.reader.position().0
                        } else {
                            0
                        };
                        let elem_id = arena.start_element_id(root_nid, false, None)?;
                        if runner
                            .reader
                            .position()
                            .0
                            .is_multiple_of(fb.required_alignment_bits)
                            && runner
                                .arena_parse_fixed_binary_seq(fb, name_ids, fused_ops, arena)?
                        {
                            arena.end_element_id(root_nid)?;
                            if track_loc {
                                let end_bit = runner.reader.position().0;
                                arena.set_node_location(
                                    elem_id,
                                    start_bit,
                                    end_bit.saturating_sub(start_bit),
                                );
                            }
                            return check_eof_leftover(schema, runner.reader, root_id);
                        }
                        // Insufficient bits or misaligned entry: reset arena and delegate to VM for
                        // exact error classification and cursor parity.
                        arena.reset_for_qnames(&plan.qnames);
                    }
                }
            }
        }
        if plan.has_general_calls {
            let mut call_gen = |r: &mut DirectArenaParser<'_, '_, B>,
                                term_id: NodeId,
                                arena: &mut InfosetArena|
             -> DFDLResult<()> {
                let mut builder = dfdl_core::infoset::InfosetBuilder::new();
                let mut eng = ParserEngine::new(r.schema, r.reader);
                eng.allow_expression_result_coercion = r.allow_expression_result_coercion;
                if r.has_reference_year {
                    eng.set_reference_year(Some(r.reference_year));
                }
                eng.parse_term(term_id, &mut builder)?;
                let doc = builder.build()?;
                if let Some(root_elem) = doc.root.as_ref() {
                    arena.ingest_subtree(root_elem)?;
                }
                Ok(())
            };
            super::bytecode_vm::run_parse_bytecode(&mut runner, plan, arena, Some(&mut call_gen))?;
        } else {
            super::bytecode_vm::run_parse_bytecode(&mut runner, plan, arena, None)?;
        }
    } else {
        runner.arena_parse_term(root_id, arena, None)?;
    }
    check_eof_leftover(schema, runner.reader, root_id)
}

impl<'a> ParserEngine<'a> {
    /// Parses the entire input stream into a reusable [`InfosetArena`], returning validation
    /// diagnostics without mutating arena capacities on repeated calls when eligible.
    ///
    /// When `schema_supports_direct_arena(self.schema)` is `false`, delegates to
    /// `self.parse_document_with_diagnostics()` and ingests the resulting `InfosetDocument`
    /// into `arena`. When `true`, executes directly via `DirectArenaParser` while forwarding
    /// `self.validation_mode`, `self.allow_expression_result_coercion`, `self.force_general_exec`,
    /// and dynamic calendar override flags.
    ///
    /// # Engine State Integration
    /// - Clears `self.validation_errors` and resets `self.validation_errors_dropped` on entry.
    /// - Aggregates `runner.fused_sequence_hits` back onto `self.fused_sequence_hits` so callers
    ///   observing telemetry see identical counters to `parse_document`.
    /// - Delegates final EOF/leftover-data verification to `self.finish_document_parse(root_id)`.
    ///
    /// # Arguments
    /// - `arena`: Reusable destination [`InfosetArena`] reset in-place prior to parsing.
    ///
    /// # Returns
    /// A `Vec<DFDLError>` containing non-fatal validation errors collected during parsing (empty
    /// when `validation_mode == ValidationMode::Off` or all validation constraints pass).
    ///
    /// # Errors
    /// Returns any fatal parse, decode, EOF, leftover-data, or schema definition error.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing Overview)
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
    pub fn parse_into_arena(&mut self, arena: &mut InfosetArena) -> DFDLResult<Vec<DFDLError>> {
        // Clear engine validation buffers and bind schema QName pool when bytecode is eligible.
        self.diagnostics.errors.clear();
        self.diagnostics.errors_dropped = 0;

        // Fall back up-front for schemas outside both direct-arena and hybrid bytecode paths.
        let bytecode_plan = if !self.force_general_exec {
            self.schema.linear_bytecode().filter(|p| p.parse_eligible)
        } else {
            None
        };
        if !schema_supports_direct_arena(self.schema) && bytecode_plan.is_none() {
            arena.reset();
            // Preserve parsed bit-span locations when the schema invokes `dfdl:contentLength` /
            // `dfdl:valueLength` so subsequent `unparse_arena` avoids losing spans on round-trip.
            if self.schema.capabilities().has_length_fn_exprs() {
                arena.set_track_locations(true);
            }
            // Run full general parser with diagnostics, then copy the tree into `arena`.
            let (doc, errs) = self.parse_document_with_diagnostics()?;
            arena.ingest_document(&doc)?;
            return Ok(errs);
        }
        if let Some(plan) = bytecode_plan {
            arena.reset_for_qnames(&plan.qnames);
        } else {
            arena.reset();
        }

        let root_id = self.schema.root_element_id();
        // Record whether runtime calendar overrides force general BCD calendar handling.
        let has_calendar_overrides = self.dynamic_overrides.calendar_language.is_some()
            || self.dynamic_overrides.calendar_time_zone.is_some();
        // Borrow validation diagnostic buffers only when `ValidationMode` is active.
        let validation = if self.validation_mode != ValidationMode::Off {
            Some(DirectArenaParseValidation {
                mode: self.validation_mode,
                errors: &mut self.diagnostics.errors,
                dropped: &mut self.diagnostics.errors_dropped,
            })
        } else {
            None
        };
        // Execute direct parse inside a block so `&mut self` borrows end before `finish_document_parse`.
        let res = {
            let mut runner = DirectArenaParser {
                schema: self.schema,
                reader: self.reader,
                allow_expression_result_coercion: self.allow_expression_result_coercion,
                force_general_exec: self.force_general_exec,
                has_calendar_overrides,
                has_reference_year: self.reference_year.is_some(),
                // Enforce caller-configured nesting-depth cap symmetrically with `ParserEngine`.
                current_nesting_depth: 0,
                max_nesting_depth: u16::try_from(self.limits.max_nesting_depth).unwrap_or(u16::MAX),
                reference_year: self.reference_year.unwrap_or(0),
                fused_sequence_hits: 0,
                validation,
                max_array_occurrences: u32::try_from(self.limits.max_array_occurrences)
                    .unwrap_or(u32::MAX),
            };
            // Prefer compiled linear bytecode VM when eligible and not forced general.
            let parse_res = if !self.force_general_exec {
                if let Some(plan) = self.schema.linear_bytecode().filter(|p| p.parse_eligible) {
                    if plan.has_general_calls {
                        let mut call_gen =
                            |r: &mut DirectArenaParser<'_, '_, dyn ByteSource + '_>,
                             term_id: NodeId,
                             arena: &mut InfosetArena|
                             -> DFDLResult<()> {
                                let mut builder = dfdl_core::infoset::InfosetBuilder::new();
                                let mut eng = ParserEngine::new_from_dyn(r.schema, r.reader);
                                eng.allow_expression_result_coercion =
                                    r.allow_expression_result_coercion;
                                if r.has_reference_year {
                                    eng.set_reference_year(Some(r.reference_year));
                                }
                                if let Some(ref val_state) = r.validation {
                                    eng.validation_mode = val_state.mode;
                                }
                                eng.parse_term(term_id, &mut builder)?;
                                if let Some(ref mut val_state) = r.validation {
                                    for err in core::mem::take(&mut eng.diagnostics.errors) {
                                        if dfdl_core::util::try_push(val_state.errors, err).is_err()
                                        {
                                            *val_state.dropped =
                                                val_state.dropped.saturating_add(1);
                                        }
                                    }
                                    *val_state.dropped = val_state
                                        .dropped
                                        .saturating_add(eng.diagnostics.errors_dropped);
                                }
                                let doc = builder.build()?;
                                if let Some(root_elem) = doc.root.as_ref() {
                                    arena.ingest_subtree(root_elem)?;
                                }
                                Ok(())
                            };
                        super::bytecode_vm::run_parse_bytecode(
                            &mut runner,
                            plan,
                            arena,
                            Some(&mut call_gen),
                        )
                    } else {
                        super::bytecode_vm::run_parse_bytecode(&mut runner, plan, arena, None)
                    }
                } else {
                    runner.arena_parse_term(root_id, arena, None)
                }
            } else {
                runner.arena_parse_term(root_id, arena, None)
            };
            // Propagate fused sequence telemetry back to the enclosing `ParserEngine`.
            self.fused_sequence_hits = self
                .fused_sequence_hits
                .saturating_add(runner.fused_sequence_hits);
            parse_res
        };
        // Propagate parse errors before running EOF leftover checks and returning diagnostics.
        res?;
        self.finish_document_parse(root_id)
    }

    /// Parses into a reusable [`InfosetArena`] and enforces [`ValidationMode`] checks strictly.
    ///
    /// Convenience wrapper around [`ParserEngine::parse_into_arena`] that converts the first
    /// collected validation diagnostic into `Err(...)` whenever `validation_mode != Off`.
    ///
    /// # Arguments
    /// - `arena`: Reusable destination [`InfosetArena`] reset in-place prior to parsing.
    ///
    /// # Errors
    /// Propagates any parse/decode error, or returns the first validation diagnostic when
    /// `validation_mode != ValidationMode::Off`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
    pub fn parse_into_arena_checked(&mut self, arena: &mut InfosetArena) -> DFDLResult<()> {
        let errs = self.parse_into_arena(arena)?;
        // Promote the first validation diagnostic to a hard error when validation is enabled.
        if self.validation_mode != ValidationMode::Off {
            if let Some(first) = errs.into_iter().next() {
                return Err(first);
            }
        }
        Ok(())
    }
}

impl<'a, 'v, B: ByteSource + ?Sized> DirectArenaParser<'a, 'v, B> {
    /// Validates byte-boundary alignment before switching `dfdl:bitOrder` on `self.reader`.
    ///
    /// DFDL requires that any change in bit order (`MostSignificantBitFirst` vs
    /// `LeastSignificantBitFirst`) occur on an exact byte boundary (`bit_pos % 8 == 0`).
    /// No-ops immediately when `self.reader` already operates in `target` bit order.
    ///
    /// # Invariants
    /// - Must be called before aligning or reading bits whenever a term's `framing.bit_order`
    ///   or a simple codec's `bit_order` may differ from the enclosing scope.
    /// - Leaves `self.reader` unchanged if `target` already matches `self.reader.bit_order()`.
    ///
    /// # Arguments
    /// - `target`: Required `BitOrder` for the upcoming term or scalar codec.
    ///
    /// # Errors
    /// Returns a `DFDLError` from `check_bit_order_byte_boundary` if a bit-order transition
    /// is attempted mid-byte.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit Order)
    #[inline(always)]
    pub(super) fn ensure_bit_order(&mut self, target: BitOrder) -> DFDLResult<()> {
        if self.reader.bit_order() != target {
            return self.switch_bit_order(target);
        }
        Ok(())
    }

    /// Switches the active `BitReader` bit order on an 8-bit byte boundary (cold path).
    #[cold]
    #[inline(never)]
    fn switch_bit_order(&mut self, target: BitOrder) -> DFDLResult<()> {
        // DFDL §11.4 forbids switching `bitOrder` except on an 8-bit byte boundary.
        dfdl_kernel::shared::framing::check_bit_order_byte_boundary(self.reader.position().0)?;
        self.reader.set_bit_order(target);
        Ok(())
    }

    /// Applies left framing in normative DFDL 1.0 §12.1 order: alignment first, then `bitOrder`.
    ///
    /// Aligning before calling `ensure_bit_order` matches `ParserEngine::apply_term_left_framing`
    /// so transitioning from a sub-byte MSBF element to a byte-aligned LSBF element succeeds at
    /// the post-alignment byte boundary (`AUD-F02`).
    #[inline]
    pub(super) fn arena_apply_left_framing(
        &mut self,
        align_bits: usize,
        bit_order: BitOrder,
    ) -> DFDLResult<()> {
        self.arena_align_to(align_bits)?;
        self.ensure_bit_order(bit_order)
    }

    /// Aligns the bitstream reader forward to a multiple of `align_bits` (when `align_bits > 1`).
    ///
    /// Computes `bit_pos % align_bits` and advances `self.reader` by `align_bits - rem` bits
    /// when unaligned. `align_bits <= 1` is treated as 1-bit alignment (no skip required).
    ///
    /// # Edge Cases
    /// - Uses `checked_rem` and `saturating_sub` so arbitrary alignment widths never panic.
    /// - If an explicit `bit_limit` is active on an enclosing complex frame, `skip_bits` enforces
    ///   that alignment padding does not cross the frame boundary.
    ///
    /// # Arguments
    /// - `align_bits`: Alignment modulus in bits (typically `1`, `8`, `16`, `32`, or `64`).
    ///
    /// # Errors
    /// Returns an EOF / parse error if alignment padding extends past the end of the stream or
    /// current explicit `bit_limit`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Alignment)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Implicit Alignment)
    #[inline]
    pub(super) fn arena_align_to(&mut self, align_bits: usize) -> DFDLResult<()> {
        if align_bits > 1 {
            // Compute alignment remainder in bits; skip padding bits only when misaligned.
            let bit_pos = self.reader.position().0;
            let rem = bit_pos.checked_rem(align_bits).unwrap_or(0);
            if rem != 0 {
                self.reader.skip_bits(align_bits.saturating_sub(rem))?;
            }
        }
        Ok(())
    }

    /// Matches and consumes a static ASCII literal initiator when configured on `term`.
    ///
    /// Static direct-arena eligibility restricts initiators to either `DelimiterKind::None`
    /// (empty slice, immediate `Ok(())`) or single-token ASCII byte literals (`<= 32` bytes on
    /// the non-slice fallback path). Uses a zero-copy `peek_bytes` + `skip_bits` fast path when
    /// the underlying `ByteSource` exposes a contiguous slice, falling back to a 32-byte stack
    /// buffer otherwise.
    ///
    /// # Eligibility Guarantees
    /// `arena_eligibility::static_ascii_initiator` rejects dynamic expressions, multi-alternative
    /// whitespace-separated lists, DFDL character-class entities (`%WSP;`, `%NL;`), and non-ASCII
    /// or multi-byte encodings, guaranteeing exact byte-equality comparison here.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` whose lowered `framing.initiator` is inspected.
    ///
    /// # Errors
    /// - `DFDLErrorKind::InternalInvariant`: Non-static initiator reached the direct arena path,
    ///   or static initiator exceeded the 32-byte stack buffer on a non-slice reader.
    /// - `DFDLErrorKind::Parse`: Input bytes at the current cursor did not match `lit` or EOF
    ///   was reached before `lit.len()` bytes could be read.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiators)
    #[inline]
    pub(super) fn arena_consume_initiator(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        // Retrieve pre-validated single-token ASCII initiator bytes (empty slice when `None`).
        let Some(lit) = static_ascii_initiator(self.schema, term) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Non-static initiator encountered on direct arena path",
            ));
        };
        if lit.is_empty() {
            return Ok(());
        }
        let len = lit.len();
        // Zero-copy fast path when `ByteSource` exposes a contiguous slice of at least `len` bytes.
        if let Some(peeked) = self.reader.peek_bytes(len).filter(|p| p.len() == len) {
            if peeked != lit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Expected static initiator did not match input",
                ));
            }
            // Advance reader past the matched initiator without copying into a temporary buffer.
            return self.reader.skip_bits(len.saturating_mul(8));
        }
        // Fallback path for unaligned or streaming byte sources using chunked 32-byte reads
        // so static ASCII initiators longer than 32 bytes never raise `InternalInvariant`.
        let mut stack = [0u8; 32];
        for chunk in lit.chunks(stack.len()) {
            let Some(buf) = stack.get_mut(..chunk.len()) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Static initiator chunk slice invariant failed",
                ));
            };
            self.reader.read_bytes(buf)?;
            if buf != chunk {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Expected static initiator did not match input",
                ));
            }
        }
        Ok(())
    }

    /// Dispatches one lowered `SemanticTerm` directly into `arena` without general fallback.
    ///
    /// Handles all five `SemanticTermKind` variants permitted on direct-eligible schemas:
    /// - `SimpleElement`: delegates to `arena_parse_simple_element`.
    /// - `ComplexElement`: delegates to `arena_parse_complex_element`.
    /// - `Sequence`: enforces bit order and alignment, executes `FixedBinarySequencePlan` when
    ///   available (and `!self.force_general_exec`), or parses each member sequentially.
    /// - `Choice`: enforces bit order and alignment, evaluates `dfdlx:lookAhead` dispatch key
    ///   without consuming input, validates expression coercion tunables if applicable, and
    ///   dispatches to the selected branch term.
    /// - `GroupRef`: enforces bit order and alignment, then recurses to `ultimate_target`.
    ///
    /// # Invariants
    /// - `GroupRef` wrappers never emit nodes into `InfosetArena`; only `SimpleElement` and
    ///   `ComplexElement` terms create arena nodes.
    /// - `Choice` dispatch has no Point-of-Uncertainty (PoU) backtracking: a non-matching
    ///   `dfdlx:lookAhead` key fails immediately with `DFDLErrorKind::Parse`.
    ///
    /// # Arguments
    /// - `term_id`: `NodeId` of the target `SemanticTerm` in `self.schema`.
    /// - `arena`: Reusable `InfosetArena` receiving parsed element nodes.
    /// - `parent_id`: `ArenaNodeId` of the enclosing complex element (`None` at root).
    ///
    /// # Errors
    /// Returns `InternalInvariant` if `term_id` is missing or a choice lacks lookahead dispatch,
    /// or any parse/decode/EOF error from child terms.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing Overview)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (Choice Dispatch Key)
    pub(super) fn arena_parse_term(
        &mut self,
        term_id: NodeId,
        arena: &mut InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<()> {
        // Track term recursion depth symmetrically with `ParserEngine` (`AUD-F05`).
        self.current_nesting_depth = self.current_nesting_depth.saturating_add(1);
        if self.current_nesting_depth > self.max_nesting_depth {
            self.current_nesting_depth = self.current_nesting_depth.saturating_sub(1);
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: maximum term nesting depth exceeded",
            ));
        }
        let res = self.arena_parse_term_inner(term_id, arena, parent_id);
        self.current_nesting_depth = self.current_nesting_depth.saturating_sub(1);
        res
    }

    /// Inner recursive dispatch for [`Self::arena_parse_term`], guarded by nesting-depth tracking.
    fn arena_parse_term_inner(
        &mut self,
        term_id: NodeId,
        arena: &mut InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<()> {
        // Look up precompiled `SemanticTerm`; missing ID indicates a corrupt IR graph.
        let Some(term) = self.schema.semantic_term(term_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Missing SemanticTerm during direct arena parse",
            ));
        };

        match &term.kind {
            // Standalone simple scalar/array element (outside fused fixed-binary sequences).
            SemanticTermKind::SimpleElement {
                codec, occurrence, ..
            } => self.arena_parse_simple_element(term, codec, occurrence, arena, parent_id),
            // Complex container element (sequence or choice body, optionally explicit-length framed).
            SemanticTermKind::ComplexElement {
                child_id,
                occurrence,
                ..
            } => self.arena_parse_complex_element(term, *child_id, occurrence, arena, parent_id),
            SemanticTermKind::Sequence(seq) => {
                // Apply the sequence's own left framing (alignment BEFORE bitOrder, §12.1 / `AUD-F02`).
                self.arena_apply_left_framing(term.framing.alignment_bits, term.framing.bit_order)?;
                // Enter fused fixed-binary execution ONLY when the post-alignment cursor already
                // satisfies the plan's child-LCM alignment (`AUD-F01`), matching `sequence.rs`.
                if !self.force_general_exec {
                    if let Some(ref fb) = seq.fixed_binary {
                        let within_array_bounds = fb.steps.iter().all(|s| {
                            s.repeat_count <= 1
                                || self
                                    .arena_check_array_bounds(s.repeat_count as usize)
                                    .is_ok()
                        });
                        if within_array_bounds
                            && self
                                .reader
                                .position()
                                .0
                                .is_multiple_of(fb.required_alignment_bits)
                            && self.arena_parse_fixed_binary_seq(fb, None, None, arena)?
                        {
                            return Ok(());
                        }
                    }
                }
                // Fall back to member-by-member direct arena traversal inside this sequence.
                for mp in &seq.members {
                    self.arena_parse_term(mp.member_id, arena, parent_id)?;
                }
                Ok(())
            }
            SemanticTermKind::Choice(ch) => {
                // Align before switching `bitOrder` and computing `dfdlx:lookAhead`.
                self.arena_apply_left_framing(term.framing.alignment_bits, term.framing.bit_order)?;
                // Eligibility requires `ChoiceParseDispatch::Direct` with a compiled lookahead plan.
                let ChoiceParseDispatch::Direct {
                    key_ranges,
                    lookahead: Some(la),
                    ..
                } = &ch.parse_dispatch
                else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Choice without lookahead dispatch on direct arena path",
                    ));
                };
                // Enforce strict expression coercion tunable when dispatch key is not explicitly cast.
                if !la.cast_to_string && !self.allow_expression_result_coercion {
                    // Validates whether numeric-to-string key coercion is permitted by tunables.
                    element::validate_expression_result_coercion(
                        &DfdlValue::UnsignedLong(0),
                        &DfdlSimpleType::String,
                    )?;
                }
                // Non-destructively peek `la.bit_count` bits at `la.offset_bits` ahead of cursor.
                let raw_u128 = self
                    .reader
                    .lookahead_bits(la.offset_bits, usize::from(la.bit_count))?;
                // Direct arena lookahead keys fit in `u64` (<= 64 bits).
                let raw = u64::try_from(raw_u128).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Look-ahead dispatch width exceeded 64 bits",
                    )
                })?;
                // Map the extracted dispatch key against branch keys and range intervals.
                let branch_id = la.lookup_u64(raw, key_ranges).ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Choice dispatch key ({}) failed to match any of the branch keys",
                            raw
                        ),
                    )
                })?;
                // Parse only the selected branch term without backtracking or PoU frames.
                self.arena_parse_term(branch_id, arena, parent_id)
            }
            SemanticTermKind::GroupRef(gr) => {
                // Apply wrapper framing properties (align before bitOrder) before descending.
                self.arena_apply_left_framing(term.framing.alignment_bits, term.framing.bit_order)?;
                // `GroupRef` is transparent in the infoset, forwarding the parent's `ArenaNodeId`.
                self.arena_parse_term(gr.ultimate_target, arena, parent_id)
            }
        }
    }

    /// Checks whether `<dfdl:discriminator testKind="pattern" testPattern="."/>` matches
    /// the next character without advancing the reader.
    ///
    /// Handles the three single-byte-compatible encodings allowed by
    /// `has_dot_pattern_discriminator_only` (`Ascii`, `Utf8`, `Iso8859_1`), excludes the five
    /// Unicode line terminators (`\n`, `\r`, `\u{0085}`, `\u{2028}`, `\u{2029}`), and rejects
    /// `< 8`-bit tails or malformed character bytes under `encodingErrorPolicy="error"`.
    pub(super) fn arena_dot_pattern_matches(&mut self, term: &SemanticTerm) -> DFDLResult<bool> {
        // Single-byte-compatible encodings require at least one full 8-bit unit for `.`.
        if self.reader.available_bits() < 8 {
            return Ok(false);
        }
        let enc = self.schema.encoding(term.framing.encoding_id);
        let err_pol = term.framing.encoding_error_policy_error;
        let utf16_var = term.framing.utf16_width == dfdl_sir::common::Utf16Width::Variable;
        let ch = if self.reader.is_byte_aligned() {
            let Some(slice) = self.reader.peek_bytes(4).filter(|s| !s.is_empty()) else {
                return Ok(false);
            };
            enc.peek_one_char_with_utf16_width(slice, err_pol, utf16_var)
                .map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Malformed character data in pattern discriminator '.'",
                    )
                })?
        } else {
            // Bit-unaligned fallback: read 1..=4 bytes into a stack buffer and roll back.
            let cp = self.reader.checkpoint();
            let mut stack = [0u8; 4];
            let mut len = 0usize;
            if let Ok(b0) = self.reader.read_bits(8) {
                let lead = b0 as u8;
                // Store leading byte first so malformed sequences still pass 1 byte to `peek_one_char`.
                if let Some(slot0) = stack.first_mut() {
                    *slot0 = lead;
                }
                len = 1;
                // Determine expected UTF-8 character byte width from RFC 3629 leading-byte prefixes;
                // single-byte encodings (`US-ASCII`, `ISO-8859-1`) always need exactly 1 byte.
                let need = if enc.is_utf8() {
                    dfdl_core::encoding::utf8_sequence_len(lead)
                } else {
                    1
                };
                // Peek continuation bytes without consuming past EOF or exceeding the 4-byte stack buffer.
                while len < need && self.reader.available_bits() >= 8 {
                    if let (Ok(bx), Some(slot)) = (self.reader.read_bits(8), stack.get_mut(len)) {
                        let byte = bx as u8;
                        if !dfdl_core::encoding::utf8_is_valid_continuation(
                            lead,
                            len.saturating_sub(1),
                            byte,
                        ) {
                            break;
                        }
                        *slot = byte;
                        len = len.saturating_add(1);
                    } else {
                        break;
                    }
                }
            }
            // Always restore the reader position before returning so `.` stays zero-width lookahead.
            let _ = self.reader.rollback(cp);
            let Some(slice) = stack.get(..len).filter(|s| !s.is_empty()) else {
                return Ok(false);
            };
            enc.peek_one_char_with_utf16_width(slice, err_pol, utf16_var)
                .map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Malformed character data in pattern discriminator '.'",
                    )
                })?
        };
        let Some(ch) = ch else {
            return Ok(false);
        };
        // Non-dotall `.` excludes the five Unicode line terminators defined by `dfdl-regex`.
        Ok(!matches!(
            ch,
            '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        ))
    }

    /// Enforces `max_array_occurrences` and schema `maxOccursBounds` on direct-arena arrays.
    #[inline]
    pub(super) fn arena_check_array_bounds(&self, count: usize) -> DFDLResult<()> {
        if let Some(bound) = self.schema.max_occurs_bounds() {
            if count > bound {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: maxOccursBounds exceeded",
                ));
            }
        }
        if count > self.max_array_occurrences as usize {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: max_array_occurrences exceeded",
            ));
        }
        Ok(())
    }

    /// Parses zero or more occurrences of a complex element directly into `arena`.
    ///
    /// Supports both fixed-count (`Fixed`, `Implicit` with `min == max`, or `Expression`)
    /// complex elements/arrays and EOF-terminated arrays carrying solely a
    /// `<dfdl:discriminator testKind="pattern" testPattern="."/>` guard (`dot_discrim`).
    /// For each occurrence:
    /// 1. Checks EOF termination (when `dot_discrim` is active), failing if `parsed_count < min_occurs`.
    /// 2. Enforces bit order, alignment, and optional static ASCII initiator.
    /// 3. Opens a complex node in `arena`, clamps `self.reader.bit_limit()` when
    ///    `ContentBoundary::FixedBits(exp_bits)` is configured, and parses `child_id`.
    /// 4. Restores the prior `bit_limit` (even on child error), verifies that child content
    ///    neither under-ran (skipping trailing padding bits) nor overran `exp_bits`, closes
    ///    the arena element, and records its bit span `(start_bit, bit_len)`.
    ///
    /// # Span & Framing Invariants
    /// - `start_bit` is captured immediately *after* alignment and initiator consumption so
    ///   `ContentBoundary::FixedBits(exp_bits)` measures content length rather than framing.
    /// - `arena.set_node_location(elem_id, start_bit, end_bit - start_bit)` records the full
    ///   consumed content bit span (including any skipped trailing pad bits).
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` of the complex element.
    /// - `child_id`: `NodeId` of the complex type's model group (`Sequence` or `Choice`).
    /// - `occ`: Lowered `OccurrencePlan` governing repetition bounds.
    /// - `arena`: Reusable `InfosetArena` receiving opened/closed element nodes.
    /// - `parent_id`: Enclosing `ArenaNodeId` (`None` at root).
    ///
    /// # Errors
    /// Returns parse errors on failed `.` discriminator below `min_occurs`, initiator mismatch,
    /// insufficient bits for explicit length padding, child overrun past explicit length, or
    /// any child parse failure.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminators)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Content Length)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays)
    fn arena_parse_complex_element(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        occ: &OccurrencePlan,
        arena: &mut InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<()> {
        // Detect `<dfdl:discriminator testKind="pattern" testPattern="."/>` for implicit EOF arrays.
        let dot_discrim = has_dot_pattern_discriminator_only(self.schema, term, true);
        // Only explicit fixed-bit length or implicit content-driven boundaries are direct-eligible.
        let expected_bits = match term.framing.content_boundary {
            // Explicit `dfdl:length` fixed at compile time (bits already scaled by `lengthUnits`).
            ContentBoundary::FixedBits(b) => Some(b),
            // Implicit complex element length equals the sum of its parsed children.
            ContentBoundary::Implicit => None,
            // Delimited/pattern/prefixed/endOfParent boundaries cannot execute on direct arena.
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Unsupported ContentBoundary on direct arena complex element",
                ));
            }
        };

        // Resolve exact repetition count unless driven dynamically by `.` discriminator until EOF.
        let target_count = if dot_discrim {
            // Dot-pattern arrays iterate until EOF or `occ.max_occurs`.
            None
        } else {
            // Fixed/Expression counts are resolved up-front once before the occurrence loop;
            // array bounds are enforced per iteration below to match `ParserEngine` (`element/mod.rs:649`).
            let count = self.arena_resolve_occurs_count(term, occ, arena, parent_id)?;
            // Mirror simple-element validation diagnostics for complex `occursCountKind="expression"`.
            if let Some(ref mut val_state) = self.validation {
                if occ.occurs_count_kind == OccursCountKind::Expression
                    && (count < occ.min_occurs || occ.max_occurs.is_some_and(|m| count > m))
                {
                    let msg = match occ.max_occurs {
                        Some(max) => alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, expected between '{}' and '{}'",
                            term.name.local_name, count, occ.min_occurs, max
                        ),
                        None => alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {}",
                            term.name.local_name, count, occ.min_occurs
                        ),
                    };
                    if dfdl_core::util::try_push(
                        val_state.errors,
                        DFDLError::new(DFDLErrorKind::Validation, &msg),
                    )
                    .is_err()
                    {
                        *val_state.dropped = val_state.dropped.saturating_add(1);
                    }
                }
            }
            Some(count)
        };
        // Bound loop by explicit `target_count`, else `occ.max_occurs`, else unbounded (`usize::MAX`).
        let max_iters = target_count.or(occ.max_occurs).unwrap_or(usize::MAX);

        let mut parsed_count: usize = 0;
        while parsed_count < max_iters {
            // Pattern `.` succeeds iff the next complete decoded character is not a line terminator.
            // Non-fatal parse errors (e.g., malformed UTF-8) terminate the array once `min_occurs`
            // is satisfied, matching the general parser's undiscriminated Occurrence PoU (`AUD-F13`).
            if dot_discrim {
                match self.arena_dot_pattern_matches(term) {
                    Ok(true) => {}
                    Ok(false) => {
                        if parsed_count < occ.min_occurs {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Discriminator pattern '.' failed at EOF or line terminator for element '{}'",
                                    term.name.local_name
                                ),
                            ));
                        }
                        break;
                    }
                    Err(e) if e.is_fatal() => return Err(e),
                    Err(e) => {
                        if parsed_count < occ.min_occurs {
                            return Err(e);
                        }
                        break;
                    }
                }
            }
            // Enforce configured occurrence limits before committing the next iteration.
            if !occ.is_scalar {
                self.arena_check_array_bounds(parsed_count.saturating_add(1))?;
            }
            // Frame this complex occurrence (alignment BEFORE bitOrder, MTA before initiator).
            self.arena_apply_left_framing(term.framing.alignment_bits, term.framing.bit_order)?;
            if !matches!(
                term.framing.initiator,
                dfdl_sir::semantic::DelimiterKind::None
            ) {
                // DFDL §12.1.2: Mandatory Text Alignment (8-bit boundary) precedes any text initiator.
                self.arena_align_to(8)?;
            }
            self.arena_consume_initiator(term)?;

            // Capture start bit after initiator so explicit length measures content only.
            let start_bit = self.reader.position().0;
            // Open complex element node in `arena` before descending into children.
            let elem_id = arena.start_element(term.name.clone(), false, None)?;

            // Clamp reader bit limit to `min(prev_limit, start_bit + exp_bits)` for explicit lengths.
            let prev_limit = self.reader.bit_limit();
            let new_limit = expected_bits.map(|exp_bits| {
                // Compute explicit frame end bit without overflowing `usize`.
                let target = start_bit.saturating_add(exp_bits);
                // Nested explicit lengths can only tighten an outer frame ceiling, never widen it.
                match prev_limit {
                    Some(prev) => prev.min(target),
                    None => target,
                }
            });
            // Only mutate reader bit limit when the effective ceiling actually changes.
            if new_limit != prev_limit {
                self.reader.set_bit_limit(new_limit);
            }
            // Always restore `prev_limit` before propagating `child_res` errors.
            let child_res = self.arena_parse_term(child_id, arena, Some(elem_id));
            // Restore outer frame bit limit unconditionally so callers never inherit stale bounds.
            self.reader.set_bit_limit(prev_limit);
            // Propagate child parse/EOF error after restoring `bit_limit`.
            child_res?;

            // Enforce explicit-length complex element framing: skip trailing unused bits or error on overrun.
            if let Some(exp_bits) = expected_bits {
                // Compare current cursor bit against expected frame end `start_bit + exp_bits`.
                let cur = self.reader.position().0;
                let target_bit = start_bit.saturating_add(exp_bits);
                if cur < target_bit {
                    // Restore element bit order before skipping remaining explicit-frame padding bits.
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let to_skip = target_bit.saturating_sub(cur);
                    // Fail with contextual element length error if stream ends mid-padding.
                    if self.reader.skip_bits(to_skip).is_err() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient bits in data. Needed {} bit(s) for complex element '{}'",
                                exp_bits, term.name.local_name
                            ),
                        ));
                    }
                } else if cur > target_bit {
                    // Child content consumed beyond the explicit length ceiling.
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Complex element child data exceeded explicit length",
                    ));
                }
            }

            // Finalize complex container in `arena` and attach bit-accurate source span.
            arena.end_element(&term.name)?;
            // Capture `end_bit` after trailing explicit-length padding has been skipped.
            let end_bit = self.reader.position().0;
            arena.set_node_location(elem_id, start_bit, end_bit.saturating_sub(start_bit));
            // Advance occurrence counter after full node commit.
            parsed_count = parsed_count.saturating_add(1);
        }

        Ok(())
    }

    /// Resolves exact loop count for `Fixed`, `Implicit` (when `min == max`), or `Expression`.
    ///
    /// - `Fixed` / `Implicit`: returns `1` for scalars or `occ.max_occurs` for fixed-length arrays.
    /// - `Expression`: returns `1` for scalars, `occ.occurs_count_constant` when folded at compile
    ///   time, or dynamically resolves `../<local>` against `parent_id`'s children in `arena`.
    ///
    /// # Eligibility Guarantees
    /// - `OccursCountKind::Implicit` only reaches this helper when `min_occurs == max_occurs`
    ///   (fixed-size implicit array); variable-length implicit complex arrays guarded by a
    ///   `.` pattern discriminator are handled directly by `arena_parse_complex_element`.
    /// - `OccursCountKind::Parsed` and `StopValue` are rejected statically during eligibility.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` owning the occurrence plan and optional `OccursCount` AST.
    /// - `occ`: Lowered `OccurrencePlan`.
    /// - `arena`: Populated `InfosetArena` consulted when `OccursCountKind::Expression` reads
    ///   a sibling element.
    /// - `parent_id`: Enclosing `ArenaNodeId` for `../<local>` resolution.
    ///
    /// # Returns
    /// Exact number of occurrences to parse (`>= 0`).
    ///
    /// # Errors
    /// Returns `InternalInvariant` for unsupported `OccursCountKind` or un-lowered expressions,
    /// or `Parse` / `SchemaDefinition` when `resolve_parent_sibling_occurs_count` fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    pub(super) fn arena_resolve_occurs_count(
        &self,
        term: &SemanticTerm,
        occ: &OccurrencePlan,
        arena: &InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<usize> {
        match occ.occurs_count_kind {
            OccursCountKind::Fixed | OccursCountKind::Implicit => {
                // Scalar terms always occur exactly once; arrays require a finite `max_occurs`.
                if occ.is_scalar {
                    Ok(1)
                } else {
                    // Fixed/Implicit arrays on this path always have `min_occurs == max_occurs`.
                    occ.max_occurs.ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Unbounded Fixed/Implicit array on direct arena path",
                        )
                    })
                }
            }
            OccursCountKind::Expression => {
                // Even if `occursCountKind="expression"`, scalar `maxOccurs == 1` parses 1 time.
                if occ.is_scalar {
                    return Ok(1);
                }
                // Use compile-time constant when `occursCount` folded during schema lowering.
                if let Some(c) = occ.occurs_count_constant {
                    return Ok(c);
                }
                // Otherwise extract `../<local>` from lowered AST and look up sibling in `arena`.
                let ast = self
                    .schema
                    .term_expr_ast(term.id, ExprOrigin::OccursCount)
                    .ok_or_else(|| {
                        // Every non-constant `OccursCountKind::Expression` carries a lowered AST.
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Missing occursCount AST on direct arena path",
                        )
                    })?;
                let local = extract_parent_sibling_local(ast).ok_or_else(|| {
                    // Direct arena eligibility only accepts simple `../<local>` expressions.
                    DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Unsupported occursCount expression on direct arena path",
                    )
                })?;
                // Read unique non-hidden sibling scalar value directly out of `arena`.
                resolve_parent_sibling_occurs_count(arena, parent_id, local)
            }
            // `Parsed` and `StopValue` arrays cannot execute on the direct arena path.
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Unsupported OccursCountKind on direct arena path",
            )),
        }
    }

    /// Parses one or more occurrences of a standalone simple element directly into `arena`.
    ///
    /// Resolves the occurrence count via `arena_resolve_occurs_count`, emits a DFDL §9.4/§16
    /// validation diagnostic if an `Expression`-driven count falls outside `[min_occurs, max_occurs]`,
    /// and then loops `count` times:
    /// - Enforces bit order, explicit/implicit framing alignment, and mandatory 8-bit byte alignment
    ///   for `TextString` elements.
    /// - Consumes any static ASCII initiator.
    /// - Decodes the value via `arena_decode_simple_codec`.
    /// - Emits optional facet / `@fixed` validation diagnostics and pushes the simple node into `arena`.
    ///
    /// # Diagnostic Context
    /// Validation errors recorded via `push_arena_scalar_validation` pass `end_bit / 8` as the
    /// byte offset immediately following the parsed simple value, matching the general parser's
    /// byte-position reporting.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` of the simple element.
    /// - `codec`: Lowered `PhysicalCodecPlan` describing the wire representation.
    /// - `occ`: Lowered `OccurrencePlan` governing repetition bounds.
    /// - `arena`: Destination `InfosetArena`.
    /// - `parent_id`: Enclosing `ArenaNodeId` for `../<local>` occurrence lookups.
    ///
    /// # Errors
    /// Returns any occurrence-count resolution, alignment, initiator, decode, EOF, or arena
    /// capacity error.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Implicit Alignment)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence)
    fn arena_parse_simple_element(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        occ: &OccurrencePlan,
        arena: &mut InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<()> {
        let count = self.arena_resolve_occurs_count(term, occ, arena, parent_id)?;
        // When validation is active, check `occursCount` result against XSD `minOccurs`/`maxOccurs`.
        if let Some(ref mut val_state) = self.validation {
            if occ.occurs_count_kind == OccursCountKind::Expression
                && (count < occ.min_occurs || occ.max_occurs.is_some_and(|m| count > m))
            {
                // Format bounded (`min..max`) vs lower-bounded (`min..unbounded`) diagnostic.
                let msg = match occ.max_occurs {
                    Some(max) => alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, expected between '{}' and '{}'",
                        term.name.local_name, count, occ.min_occurs, max
                    ),
                    None => alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {}",
                        term.name.local_name, count, occ.min_occurs
                    ),
                };
                // Track dropped diagnostics if the bounded error vector rejects insertion.
                if dfdl_core::util::try_push(
                    val_state.errors,
                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                )
                .is_err()
                {
                    *val_state.dropped = val_state.dropped.saturating_add(1);
                }
            }
        }

        // Enforce array bounds per iteration to match `ParserEngine` (`element/mod.rs:649`)
        // so truncated payloads report `Parse` EOF rather than premature `ImplementationLimit`.
        for i in 0..count {
            if !occ.is_scalar {
                self.arena_check_array_bounds(i.saturating_add(1))?;
            }
            // Apply element framing (alignment BEFORE bitOrder) before initiator and content.
            self.arena_apply_left_framing(term.framing.alignment_bits, term.framing.bit_order)?;
            // ASCII text strings and non-empty text initiators require 8-bit MTA per DFDL §12.1.2.
            if matches!(codec, PhysicalCodecPlan::TextString { .. })
                || !matches!(
                    term.framing.initiator,
                    dfdl_sir::semantic::DelimiterKind::None
                )
            {
                self.arena_align_to(8)?;
            }
            // Match and skip optional static ASCII initiator before recording content `start_bit`.
            self.arena_consume_initiator(term)?;
            // Capture content start bit after alignment and initiator consumption.
            let start_bit = self.reader.position().0;
            // Decode simple value directly into `ArenaValue` and obtain consumed bit width.
            let (arena_val, bit_len) = self.arena_decode_simple_codec(term, codec, arena)?;
            // Compute content end bit for validation byte-offset reporting (`end_bit / 8`).
            let end_bit = start_bit.saturating_add(bit_len);
            // Run scalar facet/`@fixed` checks before transferring ownership of `arena_val`.
            push_arena_scalar_validation(
                self.schema,
                &mut self.validation,
                term,
                arena,
                &arena_val,
                end_bit / 8,
            )?;
            // Commit simple element value and bit-location metadata (`is_hidden = false`) to `arena`.
            arena.push_simple_arena_value(
                term.name.clone(),
                arena_val,
                false,
                Some((start_bit, bit_len)),
            )?;
        }
        Ok(())
    }

    /// Decodes a standalone `PhysicalCodecPlan` scalar value directly into an `ArenaValue`.
    ///
    /// Handles all six simple-type physical codecs permitted on direct-arena-eligible schemas:
    /// - `BinaryStandardInt`: uses an aligned MSB byte-slice fast path when byte-aligned and
    ///   byte-multiple (`<= 64` bits), falling back to bit-level `read_bits` otherwise.
    /// - `BinaryFloat`: decodes IEEE-754 32-bit `float` or 64-bit `double` with bit/byte reordering.
    /// - `BinaryBoolean`: reads `explicit_bits.unwrap_or(32)` bits and validates against `true_rep` /
    ///   `false_rep` via `decode_binary_boolean_bits`.
    /// - `BinaryHex`: interns fixed-length byte payload directly into `arena`'s byte slab.
    /// - `TextString`: reads fixed-length ASCII bytes, trims optional pad characters according to
    ///   `TextJustification`, handles `encodingErrorPolicy`, and interns into `arena`'s slab.
    /// - `BinaryCalendar` (`Bcd` only): decodes strict packed-BCD calendar fields into binary
    ///   `Date` / `Time` / `DateTime` `ArenaValue`s.
    ///
    /// # Endianness & Bit-Order Semantics
    /// - Binary integers, floats, and booleans adjust byte order via
    ///   `effective_int_byte_order_parse(byte_order, bit_order)` when `bit_order` is
    ///   `LeastSignificantBitFirst` per DFDL §11.3/§11.4.
    /// - For MSB-first byte-aligned integers `<= 64` bits, `peek_bytes` + `decode_aligned_int_slice`
    ///   avoids bit-accumulator overhead completely.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` providing optional `TextFormatPlan` or `CalendarPlan` metadata.
    /// - `codec`: Pre-lowered `PhysicalCodecPlan` for the element.
    /// - `arena`: Reusable `InfosetArena` used as slab backing for `String` / `HexBinary` spans.
    ///
    /// # Returns
    /// `(arena_val, bit_len)` giving the decoded `ArenaValue` and exact consumed bit count.
    ///
    /// # Errors
    /// Returns `InternalInvariant` if an unsupported codec variant or missing BCD plan reaches
    /// this method, or any underlying I/O, decode, boolean rep, or BCD validation error.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Padding and Trimming)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Strings)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary Calendars)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (HexBinary)
    pub(super) fn arena_decode_simple_codec(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        arena: &mut InfosetArena,
    ) -> DFDLResult<(ArenaValue, usize)> {
        match *codec {
            PhysicalCodecPlan::BinaryStandardInt {
                simple_type,
                implicit_bits,
                explicit_bits,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                // Use explicit `dfdl:length` when present; otherwise use the type's implicit width.
                let bits = explicit_bits.unwrap_or(usize::from(implicit_bits));
                // Apply codec-specific `bitOrder` before checking byte alignment or reading bits.
                self.ensure_bit_order(bit_order)?;
                // Fast path: MSB-first, byte-aligned, byte-multiple integers <= 64 bits via `peek_bytes`.
                let val = if bit_order == BitOrder::MostSignificantBitFirst
                    && bits % 8 == 0
                    && bits <= 64
                    && self.reader.is_byte_aligned()
                {
                    let nbytes = bits / 8;
                    // Attempt zero-copy slice read via `peek_bytes` before falling back to `read_bits`.
                    if let Some(slice) =
                        self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes)
                    {
                        // Decode signed/unsigned 1..=8-byte integer directly from `slice`.
                        let dv = decode_aligned_int_slice(slice, simple_type, byte_order)
                            .ok_or_else(|| {
                                DFDL_INTERNAL_ERR("Aligned binary int width mismatch")
                            })?;
                        // Consume the exact integer bit width after decoding from the peeked slice.
                        self.reader.skip_bits(bits)?;
                        dv
                    } else {
                        // Stream reader returned a partial slice; fall back to bit-level `read_bits`.
                        let raw_u64 = self.reader.read_bits(bits)?;
                        // Adjust integer byte order if `bitOrder` requires reversal.
                        let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                        decode_binary_standard_int_bits(raw_u64, simple_type, bits, int_bo)
                    }
                } else {
                    // Unaligned cursor, sub-byte bit width, or LSB-first bit order.
                    let raw_u64 = self.reader.read_bits(bits)?;
                    // Adjust byte swap semantics for LSB-first bit streams per DFDL §11.3/§11.4.
                    let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                    decode_binary_standard_int_bits(raw_u64, simple_type, bits, int_bo)
                };
                // Convert decoded integer `DfdlValue` into inline `ArenaValue`.
                let av = scalar_dfdl_to_arena(&val)
                    .ok_or_else(|| DFDL_INTERNAL_ERR("Non-scalar int variant"))?;
                Ok((av, bits))
            }
            PhysicalCodecPlan::BinaryFloat {
                is_double,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                // IEEE-754 single-precision is 32 bits; double-precision is 64 bits.
                let bits = if is_double { 64 } else { 32 };
                // Validate/apply codec `bitOrder` before reading IEEE float bits.
                self.ensure_bit_order(bit_order)?;
                let raw_u64 = self.reader.read_bits(bits)?;
                // Account for `bitOrder` when normalizing float wire bytes into host order.
                let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                // Reconstruct `f64` or `f32` from reordered IEEE-754 bit pattern.
                let av = if is_double {
                    // Double-precision IEEE-754 uses full 64-bit value.
                    ArenaValue::Double(f64::from_bits(reorder_float64_bits_parse(raw_u64, int_bo)))
                } else {
                    // Single-precision IEEE-754 uses the low 32 bits returned by `read_bits(32)`.
                    ArenaValue::Float(f32::from_bits(reorder_float32_bits_parse(
                        raw_u64 as u32,
                        int_bo,
                    )))
                };
                Ok((av, bits))
            }
            PhysicalCodecPlan::BinaryBoolean {
                true_rep,
                false_rep,
                explicit_bits,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                // DFDL §13.10 implicit binary boolean length is 32 bits.
                let bits = explicit_bits.unwrap_or(32);
                // Enforce byte-boundary rule if switching `bitOrder` for this boolean element.
                self.ensure_bit_order(bit_order)?;
                // Consume `bits` (1..=32) from the bitstream into a `u64` accumulator.
                let raw_u64 = self.reader.read_bits(bits)?;
                // Resolve effective byte order and validate `raw_u64` against `true_rep`/`false_rep`.
                let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                // Extract optional integer representations (`None` falls back to default truthiness).
                let (t_rep, f_rep) = extract_bool_reps(true_rep, false_rep);
                // Validate boolean representation and convert to `ArenaValue::Boolean`.
                let b = decode_binary_boolean_bits(raw_u64, bits, int_bo, t_rep, f_rep)?;
                Ok((ArenaValue::Boolean(b), bits))
            }
            PhysicalCodecPlan::BinaryHex {
                explicit_bits: Some(bits),
                ..
            } => {
                // Eligibility enforces `bits % 8 == 0 && bits > 0`; enforce hexBinary size limit (`AUD-H02`).
                let nbytes = bits / 8;
                if let Some(max_hex) = self.schema.max_hex_binary_length_in_bytes() {
                    if nbytes > max_hex {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                                nbytes, max_hex
                            ),
                        ));
                    }
                }
                // Copy raw binary octets directly into `arena`'s byte slab without a `Vec<u8>`.
                let span = self.arena_read_bytes_to_slab(nbytes, arena)?;
                Ok((ArenaValue::HexBinary(span), bits))
            }
            PhysicalCodecPlan::TextString {
                fixed_bit_length: Some(bits),
                trim_kind,
                ..
            } => {
                // Eligibility enforces byte-multiple fixed ASCII length; resolve optional pad byte.
                let nbytes = bits / 8;
                let tf = term.text_format(self.schema);
                // Resolve single-byte pad char and trim direction from the lowered `trim_kind`
                // (`codec_from_text_simple_type` resolves `PadChar` into `Tail | Head | Both`).
                // Skip `decode_single_ascii_pad_byte` entirely when `TextTrimKind::None`.
                let (trim_pad_byte, justification) = if trim_kind == TextTrimKind::None {
                    (None, TextJustification::None)
                } else {
                    let pad_byte = match tf {
                        Some(t) => decode_single_ascii_pad_byte(&t.text_pad_char),
                        None => Some(b' '),
                    };
                    let just = match trim_kind {
                        TextTrimKind::None => TextJustification::None,
                        TextTrimKind::Tail => TextJustification::Left,
                        TextTrimKind::Head => TextJustification::Right,
                        TextTrimKind::Both => TextJustification::Center,
                        TextTrimKind::PadChar => {
                            tf.map_or(TextJustification::Left, |t| t.text_string_justification)
                        }
                    };
                    (pad_byte, just)
                };
                // Invert `encoding_error_policy_error` into `replace_invalid` (`true` -> U+FFFD).
                let span = self.arena_read_ascii_to_slab(
                    nbytes,
                    !term.framing.encoding_error_policy_error,
                    trim_pad_byte,
                    justification,
                    arena,
                )?;
                Ok((ArenaValue::String(span), bits))
            }
            PhysicalCodecPlan::BinaryCalendar {
                rep: BinaryCalendarRep::Bcd,
                ..
            } => {
                // Packed-BCD calendar decoding requires a precompiled `BcdNumericLayout`.
                let Some(cal) = term.calendar_plan(self.schema) else {
                    // Static eligibility guarantees BCD calendar terms always have a `CalendarPlan`.
                    return Err(DFDL_INTERNAL_ERR("Missing CalendarPlan on BCD element"));
                };
                let Some(layout) = cal.bcd_layout.as_ref() else {
                    // Static eligibility verifies `bcd_layout.is_some()` and `Strict` policy.
                    return Err(DFDL_INTERNAL_ERR("Missing BcdNumericLayout on BCD element"));
                };
                // Decode strict BCD calendar fields and convert binary calendar into `ArenaValue`.
                let nbytes = usize::from(layout.byte_len);
                let dv = self.arena_decode_bcd_slice(layout, nbytes)?;
                // Only binary `Date` / `Time` / `DateTime` values map into `ArenaValue`.
                let av = scalar_dfdl_to_arena(&dv)
                    .ok_or_else(|| DFDL_INTERNAL_ERR("BCD decode did not yield binary calendar"))?;
                // Return exact bit width (`byte_len * 8`) for location span tracking.
                Ok((av, nbytes.saturating_mul(8)))
            }
            // Eligibility excludes any other `PhysicalCodecPlan` variant from reaching here.
            _ => Err(DFDL_INTERNAL_ERR(
                "Unsupported PhysicalCodecPlan on direct arena path",
            )),
        }
    }

    /// Reads `nbytes` from `self.reader` directly into `arena`'s byte slab via `peek_bytes` or stack chunks.
    ///
    /// Executes with zero intermediate heap allocations across three tiers:
    /// 1. `peek_bytes` zero-copy slice copy into `arena` when the reader holds `nbytes` contiguously.
    /// 2. Single 64-byte stack buffer read for non-contiguous payloads `<= 64` bytes.
    /// 3. Streaming 64-byte stack chunk loop directly into `arena`'s slab for payloads `> 64` bytes.
    ///
    /// # Arguments
    /// - `nbytes`: Exact byte count to consume from `self.reader`.
    /// - `arena`: Destination `InfosetArena` whose byte slab stores the raw payload.
    ///
    /// # Invariants
    /// - In the chunked loop (`nbytes > 64`), all chunks are pushed sequentially without other
    ///   interleaved writes to `arena`, so `start..start + nbytes` forms one contiguous slab span.
    ///
    /// # Returns
    /// An `ArenaBytesSpan { offset, len }` pointing into `arena`'s byte slab.
    ///
    /// # Errors
    /// - `DFDLErrorKind::ImplementationLimit`: Slab offset or span length exceeds `u32::MAX`.
    /// - `DFDLErrorKind::Parse`: EOF or read failure from `self.reader`.
    fn arena_read_bytes_to_slab(
        &mut self,
        nbytes: usize,
        arena: &mut InfosetArena,
    ) -> DFDLResult<dfdl_core::infoset::ArenaBytesSpan> {
        // Fast path: contiguous slice available directly from `ByteSource`.
        if let Some(raw) = self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes) {
            // Copy contiguous bytes straight into the arena slab and advance cursor.
            let span = arena.push_bytes(raw)?;
            self.reader.skip_bits(nbytes.saturating_mul(8))?;
            return Ok(span);
        }
        // Staging buffer on the stack for non-slice readers (unaligned bit offsets or chunked sources).
        let mut stack = [0u8; 64];
        if let Some(sub) = stack.get_mut(..nbytes) {
            // Small unaligned/streaming payload fits in a single 64-byte stack read.
            self.reader.read_bytes(sub)?;
            arena.push_bytes(sub)
        } else {
            // Large non-slice payload: stream 64-byte chunks into `arena` and return the combined span.
            let mut rem = nbytes;
            // Record starting slab offset so all streamed chunks form one contiguous `ArenaBytesSpan`.
            let start = arena.bytes_len();
            while rem > 0 {
                // Clamp each iteration to the 64-byte stack buffer size.
                let take = rem.min(stack.len());
                let Some(sub) = stack.get_mut(..take) else {
                    break;
                };
                // Read next chunk from bitstream and append directly to `arena`'s byte slab.
                self.reader.read_bytes(sub)?;
                let _ = arena.push_bytes(sub)?;
                rem = rem.saturating_sub(take);
            }
            // Guard `ArenaBytesSpan` 32-bit offset and length invariants on 64-bit targets.
            let offset = u32::try_from(start).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "InfosetArena byte slab exceeded 4 GiB offset",
                )
            })?;
            // Reject individual spans exceeding `u32::MAX` bytes.
            let len = u32::try_from(nbytes).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "InfosetArena byte span exceeded u32::MAX bytes",
                )
            })?;
            Ok(dfdl_core::infoset::ArenaBytesSpan { offset, len })
        }
    }

    /// Reads fixed ASCII wire bytes, trims padding, and interns into `arena`'s slab with 0 `String` allocations.
    ///
    /// For valid 7-bit ASCII payloads (`trimmed.is_ascii()`), UTF-8 validation/transcoding is
    /// skipped entirely and the trimmed slice is pushed directly into `arena`'s byte slab.
    /// Non-ASCII bytes (`>= 0x80`) invoke `decode_fixed_ascii_bytes` so `encodingErrorPolicy`
    /// (`error` vs `replace` with `U+FFFD`) matches general parser semantics.
    ///
    /// # Edge Cases
    /// - Pad trimming runs *before* ASCII/UTF-8 validation so trailing or leading pad characters
    ///   are stripped prior to inspecting high-bit bytes (`>= 0x80`).
    /// - Non-slice fields larger than 64 bytes fall back to a temporary `Vec<u8>` because right-
    ///   or center-justified padding cannot be trimmed without seeing the full slice bounds.
    ///
    /// # Arguments
    /// - `nbytes`: Fixed wire length in bytes.
    /// - `replace_invalid`: `true` when `dfdl:encodingErrorPolicy="replace"`, `false` for `"error"`.
    /// - `trim_pad_byte`: Optional single-byte ASCII pad character to trim (`None` for no trimming).
    /// - `justification`: Alignment side (`Left`, `Right`, `Center`) controlling which edges are trimmed.
    /// - `arena`: Destination `InfosetArena` receiving the interned UTF-8 bytes.
    ///
    /// # Returns
    /// An `ArenaBytesSpan` covering the trimmed UTF-8 string inside `arena`.
    ///
    /// # Errors
    /// Returns parse errors on EOF or invalid non-ASCII bytes when `replace_invalid` is `false`,
    /// or `ImplementationLimit` if `arena` capacity overflows `u32`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Padding and Trimming)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Strings)
    fn arena_read_ascii_to_slab(
        &mut self,
        nbytes: usize,
        replace_invalid: bool,
        trim_pad_byte: Option<u8>,
        justification: TextJustification,
        arena: &mut InfosetArena,
    ) -> DFDLResult<dfdl_core::infoset::ArenaBytesSpan> {
        // Fast path: contiguous slice avoids stack/heap staging buffers completely.
        if let Some(raw) = self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes) {
            // Trim leading/trailing/both pad bytes per `TextJustification` before UTF-8 check.
            let trimmed = trim_fixed_ascii_slice(raw, trim_pad_byte, justification);
            let span = if trimmed.is_ascii() {
                // Valid 7-bit ASCII is already valid UTF-8; copy straight into the slab.
                arena.push_bytes(trimmed)?
            } else {
                // Non-ASCII bytes require `encodingErrorPolicy` handling (`error` vs U+FFFD replacement).
                let decoded = decode_fixed_ascii_bytes(trimmed, replace_invalid)?;
                arena.push_str(&decoded)?
            };
            // Advance reader cursor past the full fixed wire byte length (including trimmed padding).
            self.reader.skip_bits(nbytes.saturating_mul(8))?;
            return Ok(span);
        }
        let mut stack = [0u8; 64];
        if let Some(sub) = stack.get_mut(..nbytes) {
            // Stack-staged path for short non-slice ASCII fields (<= 64 bytes).
            self.reader.read_bytes(sub)?;
            let trimmed = trim_fixed_ascii_slice(sub, trim_pad_byte, justification);
            if trimmed.is_ascii() {
                // Push 7-bit ASCII directly to byte slab without intermediate `String`.
                arena.push_bytes(trimmed)
            } else {
                // Decode high-bit bytes according to `replace_invalid` before interning.
                let decoded = decode_fixed_ascii_bytes(trimmed, replace_invalid)?;
                arena.push_str(&decoded)
            }
        } else {
            // Rare fallback for > 64-byte non-slice ASCII fields where trimming must see full bounds.
            let mut heap_buf = alloc::vec![0u8; nbytes];
            self.reader.read_bytes(&mut heap_buf)?;
            let trimmed = trim_fixed_ascii_slice(&heap_buf, trim_pad_byte, justification);
            if trimmed.is_ascii() {
                // Push 7-bit ASCII directly to byte slab without intermediate `String`.
                arena.push_bytes(trimmed)
            } else {
                // Decode high-bit bytes according to `replace_invalid` before interning.
                let decoded = decode_fixed_ascii_bytes(trimmed, replace_invalid)?;
                arena.push_str(&decoded)
            }
        }
    }

    /// Reads and validates a strict packed-BCD byte slice from `self.reader`.
    ///
    /// Uses a zero-copy `peek_bytes` slice when available, falling back to an 8-byte stack buffer
    /// for non-slice or unaligned readers. Delegates nibble extraction, strict digit validation,
    /// and calendar field range checking to `decode_bcd_layout_strict`.
    ///
    /// # Invariants
    /// - Packed-BCD calendar patterns supported on the direct arena path encode at most 8 bytes
    ///   (16 BCD digits covering year/month/day/hour/minute/second/subsecond fields).
    /// - `decode_bcd_layout_strict` validates every digit nibble (`0..=9`) and calendar range
    ///   (month `1..=12`, day `1..=31`, etc.), failing before advancing the reader on slice paths.
    ///
    /// # Arguments
    /// - `layout`: Precompiled `BcdNumericLayout` describing field nibble offsets and target type.
    /// - `nbytes`: Exact wire byte length (`<= 8` bytes for packed-BCD calendar patterns).
    ///
    /// # Returns
    /// A binary calendar `DfdlValue` (`Date`, `Time`, or `DateTime`).
    ///
    /// # Errors
    /// Returns `InternalInvariant` if `nbytes > 8` on the non-slice fallback, or parse errors
    /// on EOF, invalid BCD nibbles, or out-of-range calendar components.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary Calendars)
    fn arena_decode_bcd_slice(
        &mut self,
        layout: &dfdl_sir::semantic::BcdNumericLayout,
        nbytes: usize,
    ) -> DFDLResult<DfdlValue> {
        let ref_year = self.has_reference_year.then_some(self.reference_year);
        // Zero-copy slice fast path when contiguous bytes are available.
        if let Some(raw) = self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes) {
            // Validate packed-BCD nibbles and calendar field ranges directly from `raw`.
            let dv = decode_bcd_layout_strict_with_reference_year(layout, raw, ref_year)?;
            // Advance reader cursor past the BCD calendar field only after validation succeeds.
            self.reader.skip_bits(nbytes.saturating_mul(8))?;
            return Ok(dv);
        }
        // Stack buffer path for non-slice readers (all supported BCD calendar layouts fit in 8 B).
        let mut stack = [0u8; 8];
        let Some(sub) = stack.get_mut(..nbytes) else {
            // Guard against corrupt or unvalidated `BcdNumericLayout` byte lengths > 8.
            return Err(DFDL_INTERNAL_ERR("BCD calendar length exceeded 8 bytes"));
        };
        // Read BCD bytes from bitstream into stack buffer and decode strictly.
        self.reader.read_bytes(sub)?;
        decode_bcd_layout_strict_with_reference_year(layout, sub, ref_year)
    }

    /// Executes a `FixedBinarySequencePlan` directly into `arena` without per-occurrence `DfdlValue` / `String` allocations.
    ///
    /// A `FixedBinarySequencePlan` flattens pure sequences (and nested `Sequence` / `GroupRef`
    /// wrappers) of fixed-width binary scalars, fixed-length arrays, and fixed-length ASCII strings
    /// that share a single `BitOrder` and require no dynamic expressions or initiators.
    ///
    /// Execution proceeds in three phases:
    /// 1. Validates/switches entry `BitOrder`, skips entry alignment padding up to
    ///    `fb.required_alignment_bits`, and verifies `self.reader.available_bits() >= fb.total_bits`
    ///    before decoding any step.
    /// 2. **Aligned Contiguous Slice Fast Path** (`can_use_aligned_slice` + `peek_bytes`): decodes
    ///    all steps directly from a single contiguous `&[u8]` slice (`wire`), advancing `off` on
    ///    each occurrence and committing a single `skip_bits(off * 8)` after the loop (so even
    ///    failing occurrences advance the cursor identically to sequential reads).
    /// 3. **Bit-Level Fallback Path**: reads each occurrence sequentially via `read_bits` or
    ///    buffered ASCII/BCD helpers when the cursor is unaligned, steps are sub-byte or LSB-first,
    ///    calendar overrides are active, or `peek_bytes` cannot return the full sequence contiguously.
    ///
    /// # Arguments
    /// - `fb`: Compiled `FixedBinarySequencePlan` attached to the sequence term.
    /// - `arena`: Reusable `InfosetArena` receiving all flattened simple element values.
    ///
    /// # Errors
    /// Returns `Parse` on insufficient bits, boolean/BCD decode failure, or invalid ASCII bytes;
    /// `ImplementationLimit` on `usize` / arena capacity overflow; or `InternalInvariant` if
    /// precompiled step metadata is inconsistent.
    ///
    /// # Performance & Cursor Parity
    /// - Zero-copy slice path avoids any per-byte reader calls and commits a single `skip_bits`.
    /// - Flattened nested `Sequence` and `GroupRef` wrappers never allocate complex nodes in `arena`.
    /// - When a `Bool`, `FixedAsciiString`, or `BinaryBcdCalendar` step fails mid-sequence on the
    ///   aligned slice path, `off` advances past the failing occurrence before `skip_bits(off * 8)`
    ///   so `self.reader.position()` matches bit-by-bit parsing on error.
    /// - Never materializes `DfdlValue::String` or `DfdlValue::HexBinary` on the heap unless
    ///   validation is enabled (`ValidationMode != Off`) and the step declares facets/`@fixed`, or
    ///   non-slice ASCII fields exceed 64 bytes.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit Order)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Alignment)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    pub(super) fn arena_parse_fixed_binary_seq(
        &mut self,
        fb: &FixedBinarySequencePlan,
        step_name_ids: Option<&[u32]>,
        fused_ops: Option<&[FusedAlignedOp]>,
        arena: &mut InfosetArena,
    ) -> DFDLResult<bool> {
        // Enforce `maxOccursBounds` and `max_array_occurrences` only when any step is an array.
        if fb.has_array_steps {
            for step in &fb.steps {
                if step.repeat_count > 1 {
                    self.arena_check_array_bounds(step.repeat_count as usize)?;
                }
            }
        }
        // Caller must already sit on a multiple of `fb.required_alignment_bits`; never skip
        // input bytes here to satisfy child LCM alignment (`AUD-F01`).
        if !self
            .reader
            .position()
            .0
            .is_multiple_of(fb.required_alignment_bits)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Fused fixed-binary sequence entered at misaligned bit position",
            ));
        }
        // Ensure active bitstream bitOrder matches the fused plan (checks byte boundary on change).
        self.ensure_bit_order(fb.bit_order)?;
        // When fewer than `fb.total_bits` remain, fall back to member-by-member parsing so
        // `ImplementationLimit` vs `Parse` order and final cursor position match `ParserEngine` (`AUD-M04`).
        if self.reader.available_bits() < fb.total_bits {
            return Ok(false);
        }

        // Record entry into the fused fixed-binary path for parity/benchmark telemetry.
        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
        let validate = self.validation.is_some();
        // Contiguous byte-slice decoding requires MSB-first byte-aligned steps (`all_byte_aligned`),
        // a byte-aligned cursor, no dynamic calendar overrides, and strict compiled BCD layouts.
        let can_use_aligned_slice = fb.all_byte_aligned
            && fb.all_bcd_strict_compiled
            // Reader cursor must sit on an exact 8-bit byte boundary.
            && self.reader.is_byte_aligned()
            // Dynamic language/timezone overrides require general calendar parsing.
            && !self.has_calendar_overrides;

        if can_use_aligned_slice {
            // Total wire span in bytes (`total_bits` is byte-aligned because `all_byte_aligned`).
            let total_bytes = fb.total_bits / 8;
            // Enter zero-vtable slice fast path only if `ByteSource` exposes all `total_bytes`.
            if let Some(wire) = self
                .reader
                .peek_bytes(total_bytes)
                .filter(|w| w.len() == total_bytes)
            {
                let base_bit = self.reader.position().0;
                // Ultra-fast pre-specialized 16-byte `fused_ops` path writing directly into
                // pre-sized `&mut [ArenaNode]` (zero per-field capacity checks or `ArenaValue` spills).
                if !validate
                    && (base_bit as u64)
                        .checked_add(fb.total_bits as u64)
                        .is_some_and(|end| end < u64::MAX)
                {
                    if let Some(fops) = fused_ops.filter(|f| !f.is_empty()) {
                        if let Ok(mut batch) = arena.begin_child_batch(fb.total_occurrences, false)
                        {
                            if let Ok(mut writer) = batch.prepare_direct_write(fb.total_occurrences)
                            {
                                let res = self.arena_parse_aligned_ops(
                                    fb,
                                    wire,
                                    fops,
                                    base_bit,
                                    &mut writer,
                                );
                                match res {
                                    Ok((consumed_bytes, written)) => {
                                        batch.commit_direct_write(written);
                                        batch.finish();
                                        if consumed_bytes > 0 {
                                            self.reader
                                                .skip_bits(consumed_bytes.saturating_mul(8))?;
                                        }
                                        return Ok(true);
                                    }
                                    Err((consumed_bytes, written, err)) => {
                                        batch.commit_direct_write(written);
                                        batch.finish();
                                        if consumed_bytes > 0 {
                                            self.reader
                                                .skip_bits(consumed_bytes.saturating_mul(8))?;
                                        }
                                        return Err(err);
                                    }
                                }
                            }
                            batch.finish();
                        }
                    }
                }
                // Fall through to outlined general/bit-level path if batch pre-reservation fails
                // (e.g., tight `max_infoset_nodes`), preserving Parse-before-Limit precedence (`AUD-17`).
            }
        }
        self.arena_parse_fixed_binary_seq_general(fb, step_name_ids, arena)
    }

    /// Outlined legacy `fb.steps` aligned + bit-level + validation path, keeping the hot
    /// `aligned_ops` entry frame small in L1I and stack memory.
    #[inline(never)]
    fn arena_parse_fixed_binary_seq_general(
        &mut self,
        fb: &FixedBinarySequencePlan,
        step_name_ids: Option<&[u32]>,
        arena: &mut InfosetArena,
    ) -> DFDLResult<bool> {
        let validate = self.validation.is_some();
        let can_use_aligned_slice = fb.all_byte_aligned
            && fb.all_bcd_strict_compiled
            && self.reader.is_byte_aligned()
            && !self.has_calendar_overrides;
        if can_use_aligned_slice {
            let total_bytes = fb.total_bits / 8;
            if let Some(wire) = self
                .reader
                .peek_bytes(total_bytes)
                .filter(|w| w.len() == total_bytes)
            {
                if let Ok(mut batch) = arena.begin_child_batch(fb.total_occurrences, false) {
                    // Base bit offset at entry so each occurrence records accurate `(start_bit, bit_len)`.
                    let base_bit = self.reader.position().0;
                    // Running byte offset into `wire`; committed via a single `skip_bits` after loop exit.
                    let mut off: usize = 0;
                    // Deferred error captured when a step or arena push fails mid-sequence.
                    let mut slice_err: Option<DFDLError> = None;

                    'aligned_steps: for (step_idx, step) in fb.steps.iter().enumerate() {
                        // Look up pre-interned zero-atomic ArenaNameId once per step when bound.
                        let step_name_id = step_name_ids
                            .and_then(|ids| ids.get(step_idx).copied())
                            .map(dfdl_core::infoset::ArenaNameId);
                        // Byte width of one occurrence (`bits_per_occ` is guaranteed `8 * occ_bytes`).
                        let occ_bytes = step.bits_per_occ / 8;
                        // Resolve the step's `SemanticTerm` once per step when facet/`@fixed` validation is enabled.
                        let step_term = if validate && step.has_facets {
                            match self.schema.semantic_term(step.term_id) {
                                Some(t) => Some(t),
                                None => {
                                    // Record internal invariant error if lowered step term ID is absent.
                                    slice_err = Some(DFDL_INTERNAL_ERR(
                                        "Missing SemanticTerm for fixed-binary arena step",
                                    ));
                                    break 'aligned_steps;
                                }
                            }
                        } else {
                            // Skip term lookup when validation is off or step has no facets/`@fixed`.
                            None
                        };
                        for _occ_idx in 0..step.repeat_count {
                            // Compute exact bit start for this occurrence from sequence `base_bit` + `off`.
                            let start_bit = base_bit.saturating_add(off.saturating_mul(8));
                            let Some(occ_slice) = wire.get(off..off.saturating_add(occ_bytes))
                            else {
                                // Defensive bounds guard; `fb.total_bits` check guarantees `wire` fits.
                                slice_err = Some(DFDL_INTERNAL_ERR(
                                    "Fixed-binary aligned wire slice out of bounds",
                                ));
                                break 'aligned_steps;
                            };
                            let arena_val = match step.codec {
                                FixedBinaryScalarCodec::Int {
                                    simple_type,
                                    byte_order,
                                    ..
                                } => {
                                    // Decode aligned 1/2/4/8-byte integer slice directly into `ArenaValue`.
                                    match decode_aligned_int_arena(
                                        occ_slice,
                                        simple_type,
                                        byte_order,
                                    ) {
                                        Some(av) => av,
                                        None => {
                                            // Width mismatch indicates inconsistent precomputed `bits_per_occ`.
                                            slice_err = Some(DFDL_INTERNAL_ERR(
                                                "Fixed-binary aligned int width mismatch",
                                            ));
                                            break 'aligned_steps;
                                        }
                                    }
                                }
                                FixedBinaryScalarCodec::Float32 { byte_order } => {
                                    // Decode 4-byte IEEE-754 single-precision float in `byte_order`.
                                    let Ok(arr): Result<[u8; 4], _> = occ_slice.try_into() else {
                                        // `Float32` requires exact 4-byte slice width.
                                        slice_err = Some(DFDL_INTERNAL_ERR(
                                            "Fixed-binary Float32 slice width mismatch",
                                        ));
                                        break 'aligned_steps;
                                    };
                                    // Reorder wire bytes to host `f32` according to `dfdl:byteOrder`.
                                    let f = match byte_order {
                                        ByteOrder::BigEndian => f32::from_be_bytes(arr),
                                        ByteOrder::LittleEndian => f32::from_le_bytes(arr),
                                    };
                                    ArenaValue::Float(f)
                                }
                                FixedBinaryScalarCodec::Float64 { byte_order } => {
                                    // Decode 8-byte IEEE-754 double-precision float in `byte_order`.
                                    let Ok(arr): Result<[u8; 8], _> = occ_slice.try_into() else {
                                        // `Float64` requires exact 8-byte slice width.
                                        slice_err = Some(DFDL_INTERNAL_ERR(
                                            "Fixed-binary Float64 slice width mismatch",
                                        ));
                                        break 'aligned_steps;
                                    };
                                    // Reorder wire bytes to host `f64` according to `dfdl:byteOrder`.
                                    let d = match byte_order {
                                        ByteOrder::BigEndian => f64::from_be_bytes(arr),
                                        ByteOrder::LittleEndian => f64::from_le_bytes(arr),
                                    };
                                    ArenaValue::Double(d)
                                }
                                FixedBinaryScalarCodec::Bool {
                                    byte_order,
                                    true_rep,
                                    false_rep,
                                    ..
                                } => {
                                    // Normalize slice according to `byte_order` into MSB `u64` before rep check.
                                    let Some(raw_u64) =
                                        decode_aligned_raw_u64(occ_slice, byte_order)
                                    else {
                                        // `decode_aligned_raw_u64` expects 1..=8 bytes matching `bits_per_occ`.
                                        slice_err = Some(DFDL_INTERNAL_ERR(
                                            "Fixed-binary boolean slice width mismatch",
                                        ));
                                        break 'aligned_steps;
                                    };
                                    // Pass `ByteOrder::BigEndian` because `decode_aligned_raw_u64` already normalized bytes.
                                    match decode_binary_boolean_bits(
                                        raw_u64,
                                        step.bits_per_occ,
                                        ByteOrder::BigEndian,
                                        true_rep,
                                        false_rep,
                                    ) {
                                        Ok(b) => ArenaValue::Boolean(b),
                                        Err(e) => {
                                            // Advance `off` past the failing bytes to match sequential reader cursor.
                                            off = off.saturating_add(occ_bytes);
                                            slice_err = Some(e);
                                            break 'aligned_steps;
                                        }
                                    }
                                }
                                FixedBinaryScalarCodec::FixedAsciiString {
                                    replace_invalid,
                                    trim_pad_byte,
                                    justification,
                                    ..
                                } => {
                                    // Trim pad characters and intern ASCII bytes (or decoded UTF-8) into slab.
                                    let trimmed = trim_fixed_ascii_slice(
                                        occ_slice,
                                        trim_pad_byte,
                                        justification,
                                    );
                                    let span_res = if trimmed.is_ascii() {
                                        // Pure 7-bit ASCII copies directly into `arena` slab with zero allocation.
                                        batch.push_bytes(trimmed)
                                    } else {
                                        // Non-ASCII bytes either error or substitute `U+FFFD` per `replace_invalid`.
                                        match decode_fixed_ascii_bytes(trimmed, replace_invalid) {
                                            Ok(s) => batch.push_str(&s),
                                            Err(e) => {
                                                // Advance `off` past failing bytes to preserve cursor parity.
                                                off = off.saturating_add(occ_bytes);
                                                slice_err = Some(e);
                                                break 'aligned_steps;
                                            }
                                        }
                                    };
                                    // Surface any `InfosetArena` capacity/offset error cleanly.
                                    match span_res {
                                        Ok(span) => ArenaValue::String(span),
                                        Err(e) => {
                                            slice_err = Some(e);
                                            break 'aligned_steps;
                                        }
                                    }
                                }
                                FixedBinaryScalarCodec::BinaryBcdCalendar {
                                    calendar_id, ..
                                } => {
                                    // Decode strict packed-BCD calendar nibbles directly into `ArenaValue`.
                                    let Some(layout) = self
                                        .schema
                                        .calendar(calendar_id)
                                        .and_then(|c| c.bcd_layout.as_ref())
                                    else {
                                        // `fb.all_bcd_strict_compiled` already verified `bcd_layout.is_some()`.
                                        slice_err = Some(DFDL_INTERNAL_ERR(
                                            "Fixed-binary BCD layout missing after precheck",
                                        ));
                                        break 'aligned_steps;
                                    };
                                    let ref_year =
                                        self.has_reference_year.then_some(self.reference_year);
                                    match decode_bcd_layout_arena_strict_with_reference_year(
                                        layout, occ_slice, ref_year,
                                    ) {
                                        Ok(av) => av,
                                        Err(e) => {
                                            // Advance `off` past failing BCD bytes to match sequential reader cursor.
                                            off = off.saturating_add(occ_bytes);
                                            slice_err = Some(e);
                                            break 'aligned_steps;
                                        }
                                    }
                                }
                            };
                            // Advance `off` past this occurrence before running validation and pushing to `arena`.
                            off = off.saturating_add(occ_bytes);
                            // Emit facet/`@fixed` diagnostics before moving `arena_val` into `batch`.
                            if let Some(sterm) = step_term {
                                // End bit is one past the final bit of this occurrence.
                                let end_bit = start_bit.saturating_add(step.bits_per_occ);
                                if let Err(e) = push_arena_scalar_validation(
                                    self.schema,
                                    &mut self.validation,
                                    sterm,
                                    batch.arena(),
                                    &arena_val,
                                    end_bit / 8,
                                ) {
                                    // Defer fatal validation limit error until cursor sync runs.
                                    slice_err = Some(e);
                                    break 'aligned_steps;
                                }
                            }
                            // Append decoded simple element and its bit-range span into pre-reserved batch.
                            let push_res = if let Some(nid) = step_name_id {
                                batch.push_simple_id(
                                    nid,
                                    arena_val,
                                    Some((start_bit, step.bits_per_occ)),
                                )
                            } else {
                                batch.push_simple(
                                    step.name.clone(),
                                    arena_val,
                                    Some((start_bit, step.bits_per_occ)),
                                )
                            };
                            if let Err(e) = push_res {
                                // Defer arena push error until `skip_bits(off * 8)` synchronizes cursor.
                                slice_err = Some(e);
                                break 'aligned_steps;
                            }
                        }
                    }
                    // Commit batch linking once (Drop also guards early break paths).
                    batch.finish();
                    // Commit cursor advance for all consumed (and failing) occurrences before returning.
                    if off > 0 {
                        // Convert total processed bytes `off` into exact bits.
                        self.reader.skip_bits(off.saturating_mul(8))?;
                    }
                    // Propagate any deferred decode or arena error after cursor synchronization.
                    if let Some(err) = slice_err {
                        return Err(err);
                    }
                    return Ok(true);
                }
            }
        }

        // Bit-level execution for unaligned cursors, sub-byte steps, or non-slice byte sources.
        for (step_idx, step) in fb.steps.iter().enumerate() {
            let step_name_id = step_name_ids
                .and_then(|ids| ids.get(step_idx).copied())
                .map(dfdl_core::infoset::ArenaNameId);
            // Look up `SemanticTerm` once per step only when validation is enabled and facets exist.
            let step_term = if validate && step.has_facets {
                Some(
                    self.schema
                        .semantic_term(step.term_id)
                        .ok_or_else(|| DFDL_INTERNAL_ERR("Missing SemanticTerm for validation"))?,
                )
            } else {
                None
            };
            // Execute `step.repeat_count` occurrences (1 for scalars, N for fixed arrays).
            for _occ in 0..step.repeat_count {
                // Capture occurrence start bit before reading bits or bytes from `self.reader`.
                let start_bit = self.reader.position().0;
                let arena_val = match step.codec {
                    FixedBinaryScalarCodec::Int {
                        simple_type,
                        bits,
                        byte_order,
                        ..
                    } => {
                        // Read `bits` at current bit cursor and decode with bit-order-adjusted byte order.
                        let bits_usize = usize::from(bits);
                        // Consume exact bit width from `BitReader` (handles unaligned & sub-byte fields).
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        // Adjust integer byte-swap direction when `fb.bit_order` is `LeastSignificantBitFirst`.
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        // Sign-extend or mask `raw_u64` according to `simple_type` and `bits_usize`.
                        let dv = decode_binary_standard_int_bits(
                            raw_u64,
                            simple_type,
                            bits_usize,
                            int_bo,
                        );
                        // Convert decoded integer scalar to `ArenaValue`.
                        scalar_dfdl_to_arena(&dv)
                            .ok_or_else(|| DFDL_INTERNAL_ERR("Non-scalar int"))?
                    }
                    FixedBinaryScalarCodec::Float32 { byte_order } => {
                        // Read 32 bits and reorder bytes/bits into IEEE-754 `f32`.
                        let raw_u32 = self.reader.read_bits(32)? as u32;
                        // Normalize byte order considering `fb.bit_order`.
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        // Reorder 32-bit IEEE float payload before constructing `f32`.
                        ArenaValue::Float(f32::from_bits(reorder_float32_bits_parse(
                            raw_u32, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Float64 { byte_order } => {
                        // Read 64 bits and reorder bytes/bits into IEEE-754 `f64`.
                        let raw_u64 = self.reader.read_bits(64)?;
                        // Normalize byte order considering `fb.bit_order`.
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        // Reorder 64-bit IEEE double payload before constructing `f64`.
                        ArenaValue::Double(f64::from_bits(reorder_float64_bits_parse(
                            raw_u64, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Bool {
                        bits,
                        byte_order,
                        true_rep,
                        false_rep,
                    } => {
                        // Read `bits` and match against configured `true_rep` / `false_rep`.
                        let bits_usize = usize::from(bits);
                        // Consume `bits_usize` boolean representation bits from stream.
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        // Normalize byte order considering `fb.bit_order`.
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        // Validate integer value against `true_rep`/`false_rep` representations.
                        let b = decode_binary_boolean_bits(
                            raw_u64, bits_usize, int_bo, true_rep, false_rep,
                        )?;
                        ArenaValue::Boolean(b)
                    }
                    FixedBinaryScalarCodec::FixedAsciiString {
                        byte_len,
                        replace_invalid,
                        trim_pad_byte,
                        justification,
                        pad_byte: _,
                    } => {
                        // Guard `u32 -> usize` narrowing on 16/32-bit targets before reading string.
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed ASCII field length exceeds addressable usize",
                            ));
                        };
                        // Trim padding and intern fixed ASCII string directly into `arena` slab.
                        let span = self.arena_read_ascii_to_slab(
                            len_usize,
                            replace_invalid,
                            trim_pad_byte,
                            justification,
                            arena,
                        )?;
                        // Store interned UTF-8 byte-slab span as `ArenaValue::String`.
                        ArenaValue::String(span)
                    }
                    FixedBinaryScalarCodec::BinaryBcdCalendar {
                        byte_len,
                        calendar_id,
                        ..
                    } => {
                        // Guard `u32 -> usize` narrowing and decode packed-BCD calendar slice.
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed BCD calendar field length exceeds addressable usize",
                            ));
                        };
                        // Fetch precompiled `BcdNumericLayout` from schema calendar table.
                        let Some(layout) = self
                            .schema
                            .calendar(calendar_id)
                            .and_then(|c| c.bcd_layout.as_ref())
                        else {
                            // Eligibility requires every BCD calendar step to carry a compiled layout.
                            return Err(DFDL_INTERNAL_ERR(
                                "Missing BcdNumericLayout on direct arena BCD step",
                            ));
                        };
                        // Decode strict BCD date/time and convert to inline binary calendar `ArenaValue`.
                        let dv = self.arena_decode_bcd_slice(layout, len_usize)?;
                        // Convert binary calendar `DfdlValue` into inline `ArenaValue`.
                        scalar_dfdl_to_arena(&dv)
                            .ok_or_else(|| DFDL_INTERNAL_ERR("BCD non-scalar"))?
                    }
                };
                // Run facet/`@fixed` validation when enabled for this step before arena insertion.
                if let Some(sterm) = step_term {
                    // End bit is one past the final bit of this occurrence.
                    let end_bit = start_bit.saturating_add(step.bits_per_occ);
                    push_arena_scalar_validation(
                        self.schema,
                        &mut self.validation,
                        sterm,
                        arena,
                        &arena_val,
                        end_bit / 8,
                    )?;
                }
                // Push simple scalar value and `(start_bit, bit_len)` location span into `arena`.
                if let Some(nid) = step_name_id {
                    arena.push_simple_arena_value_id(
                        nid,
                        arena_val,
                        false,
                        Some((start_bit, step.bits_per_occ)),
                    )?;
                } else {
                    arena.push_simple_arena_value(
                        step.name.clone(),
                        arena_val,
                        false,
                        Some((start_bit, step.bits_per_occ)),
                    )?;
                }
            }
        }
        Ok(true)
    }

    /// Executes 16-byte `FusedAlignedOp` steps directly from `wire` into pre-sized `writer.nodes`.
    ///
    /// Eliminates `madd #10` / `umull` address math, per-field `nodes.push` capacity checks,
    /// `ArenaValue` return spills, and location bit-span math when `writer.locations` is `None`.
    ///
    /// Returns `Ok((consumed_bytes, written_nodes))` or `Err((consumed_bytes, written_nodes, err))`.
    #[inline(never)]
    fn arena_parse_aligned_ops(
        &self,
        fb: &FixedBinarySequencePlan,
        wire: &[u8],
        fused_ops: &[FusedAlignedOp],
        base_bit: usize,
        writer: &mut dfdl_core::infoset::ArenaDirectBatchWriter<'_>,
    ) -> Result<(usize, usize), (usize, usize, DFDLError)> {
        let base_bit_u64 = base_bit as u64;
        let base_raw_id = writer.base_raw_id;
        let flags_shifted = (writer.flags as u32) << 24;
        let mut off: usize = 0;
        let mut node_idx: usize = 0;

        for (step_idx, aop) in fused_ops.iter().enumerate() {
            let step_bytes = aop.step_bytes as usize;
            let rep = usize::from(aop.repeat_count);
            let Some(step_slice) = wire.get(off..off.saturating_add(step_bytes)) else {
                return Err((off, node_idx, err_aligned_slice_oob()));
            };

            // Delegate homogeneous fixed-width array steps (`rep > 1`, e.g., W2b `u32×64`) out of
            // line so array decode loops stay out of the single-scalar hot path.
            if rep > 1 {
                let step_bit_off = off.saturating_mul(8) as u64;
                let res = self.arena_parse_aligned_array_step(
                    fb,
                    step_idx,
                    *aop,
                    step_slice,
                    base_bit_u64.saturating_add(step_bit_off),
                    node_idx,
                    writer,
                );
                match res {
                    Ok((consumed, written)) => {
                        off = off.saturating_add(consumed);
                        node_idx = node_idx.saturating_add(written);
                    }
                    Err((consumed, written, e)) => {
                        return Err((
                            off.saturating_add(consumed),
                            node_idx.saturating_add(written),
                            e,
                        ));
                    }
                }
                continue;
            }

            let Some(slot) = writer.nodes.get_mut(node_idx) else {
                return Err((off, node_idx, err_aligned_slice_oob()));
            };
            let decode_res = decode_single_aligned_op_into(
                self.schema,
                fb,
                step_idx,
                aop.op,
                step_slice,
                (self.has_reference_year, self.reference_year),
                &mut slot.state,
                writer.bytes,
            );
            if let Err((advance, e)) = decode_res {
                let err_off = if advance {
                    off.saturating_add(step_bytes)
                } else {
                    off
                };
                return Err((err_off, node_idx, e));
            }
            slot.name_and_flags = (aop.name_id & 0x00FF_FFFF) | flags_shifted;
            slot.next_sibling = base_raw_id
                .saturating_add(node_idx as u32)
                .saturating_add(1);
            if let Some(locs) = writer.locations.as_deref_mut() {
                if let Some(loc_slot) = locs.get_mut(node_idx) {
                    let start_bit = base_bit_u64.saturating_add((off as u64).saturating_mul(8));
                    let bit_len = (step_bytes as u64).saturating_mul(8);
                    *loc_slot = (start_bit, bit_len);
                }
            }
            off = off.saturating_add(step_bytes);
            node_idx = node_idx.saturating_add(1);
        }
        Ok((off, node_idx))
    }

    /// Executes a single aligned fixed-binary array step (`repeat_count > 1`) directly into
    /// `writer.nodes[node_idx .. node_idx + rep]` out of line.
    ///
    /// Returns `Ok((consumed_bytes, written_nodes))` or `Err((consumed_bytes, written_nodes, err))`
    /// relative to the start of this step.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn arena_parse_aligned_array_step(
        &self,
        fb: &FixedBinarySequencePlan,
        step_idx: usize,
        aop: FusedAlignedOp,
        step_slice: &[u8],
        step_start_bit: u64,
        node_idx: usize,
        writer: &mut dfdl_core::infoset::ArenaDirectBatchWriter<'_>,
    ) -> Result<(usize, usize), (usize, usize, DFDLError)> {
        let occ_bytes = usize::from(aop.byte_len);
        let rep = usize::from(aop.repeat_count);
        let step_bytes = aop.step_bytes as usize;
        let bit_stride = (occ_bytes as u64).saturating_mul(8);
        let packed_nid = (aop.name_id & 0x00FF_FFFF) | ((writer.flags as u32) << 24);
        let base_next = writer
            .base_raw_id
            .saturating_add(node_idx as u32)
            .saturating_add(1);

        let Some(dst_nodes) = writer.nodes.get_mut(node_idx..node_idx.saturating_add(rep)) else {
            return Err((0, 0, err_aligned_slice_oob()));
        };

        macro_rules! fill_arr {
            ($iter:expr, $wrap:expr) => {{
                for (i, (slot, item)) in dst_nodes.iter_mut().zip($iter).enumerate() {
                    slot.state = ArenaElementState::Value($wrap(item));
                    slot.name_and_flags = packed_nid;
                    slot.next_sibling = base_next.saturating_add(i as u32);
                }
            }};
        }

        match aop.op {
            AlignedScalarOp::U8 => fill_arr!(step_slice.iter().copied(), ArenaValue::UnsignedByte),
            AlignedScalarOp::I8 => {
                fill_arr!(step_slice.iter().map(|&b| b as i8), ArenaValue::Byte)
            }
            AlignedScalarOp::U16Be => fill_arr!(
                step_slice
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_be_bytes),
                ArenaValue::UnsignedShort
            ),
            AlignedScalarOp::U16Le => fill_arr!(
                step_slice
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes),
                ArenaValue::UnsignedShort
            ),
            AlignedScalarOp::I16Be => fill_arr!(
                step_slice
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(i16::from_be_bytes),
                ArenaValue::Short
            ),
            AlignedScalarOp::I16Le => fill_arr!(
                step_slice
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(i16::from_le_bytes),
                ArenaValue::Short
            ),
            AlignedScalarOp::U32Be => fill_arr!(
                step_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_be_bytes),
                ArenaValue::UnsignedInt
            ),
            AlignedScalarOp::U32Le => fill_arr!(
                step_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_le_bytes),
                ArenaValue::UnsignedInt
            ),
            AlignedScalarOp::I32Be => fill_arr!(
                step_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(i32::from_be_bytes),
                ArenaValue::Int
            ),
            AlignedScalarOp::I32Le => fill_arr!(
                step_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(i32::from_le_bytes),
                ArenaValue::Int
            ),
            AlignedScalarOp::U64Be => fill_arr!(
                step_slice
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(u64::from_be_bytes),
                ArenaValue::UnsignedLong
            ),
            AlignedScalarOp::U64Le => fill_arr!(
                step_slice
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(u64::from_le_bytes),
                ArenaValue::UnsignedLong
            ),
            AlignedScalarOp::I64Be => fill_arr!(
                step_slice
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(i64::from_be_bytes),
                ArenaValue::Long
            ),
            AlignedScalarOp::I64Le => fill_arr!(
                step_slice
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(i64::from_le_bytes),
                ArenaValue::Long
            ),
            AlignedScalarOp::F32Be => fill_arr!(
                step_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_be_bytes),
                ArenaValue::Float
            ),
            AlignedScalarOp::F32Le => fill_arr!(
                step_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes),
                ArenaValue::Float
            ),
            AlignedScalarOp::F64Be => fill_arr!(
                step_slice
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(f64::from_be_bytes),
                ArenaValue::Double
            ),
            AlignedScalarOp::F64Le => fill_arr!(
                step_slice
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(f64::from_le_bytes),
                ArenaValue::Double
            ),
            _ => {
                // Non-numeric arrays route through the outlined wrapper so
                // `decode_single_aligned_op_into` is inlined strictly once (in `arena_parse_aligned_ops`).
                let mut cur_off: usize = 0;
                for (i, slot) in dst_nodes.iter_mut().enumerate() {
                    let Some(occ_slice) =
                        step_slice.get(cur_off..cur_off.saturating_add(occ_bytes))
                    else {
                        return Err((cur_off, i, err_aligned_slice_oob()));
                    };
                    if let Err((advance, e)) = decode_single_aligned_op_outlined(
                        self.schema,
                        fb,
                        step_idx,
                        aop.op,
                        occ_slice,
                        (self.has_reference_year, self.reference_year),
                        &mut slot.state,
                        writer.bytes,
                    ) {
                        let err_off = if advance {
                            cur_off.saturating_add(occ_bytes)
                        } else {
                            cur_off
                        };
                        return Err((err_off, i, e));
                    }
                    slot.name_and_flags = packed_nid;
                    slot.next_sibling = base_next.saturating_add(i as u32);
                    if let Some(locs) = writer.locations.as_deref_mut() {
                        if let Some(loc_slot) = locs.get_mut(node_idx.saturating_add(i)) {
                            let occ_bit =
                                step_start_bit.saturating_add((cur_off as u64).saturating_mul(8));
                            *loc_slot = (occ_bit, bit_stride);
                        }
                    }
                    cur_off = cur_off.saturating_add(occ_bytes);
                }
                return Ok((cur_off, rep));
            }
        }

        if let Some(locs) = writer.locations.as_deref_mut() {
            if let Some(dst_locs) = locs.get_mut(node_idx..node_idx.saturating_add(rep)) {
                for (i, loc_slot) in dst_locs.iter_mut().enumerate() {
                    let occ_bit =
                        step_start_bit.saturating_add((i as u64).saturating_mul(bit_stride));
                    *loc_slot = (occ_bit, bit_stride);
                }
            }
        }
        Ok((step_bytes, rep))
    }
}

/// Decodes one occurrence of `AlignedScalarOp` from `occ_slice` directly into `out_state`.
///
/// Writing straight into the pre-sized `ArenaNode::state` slot avoids returning a 24-byte
/// `Result<ArenaValue, (bool, DFDLError)>` through stack spills in `arena_parse_aligned_ops`.
///
/// The boolean in `Err((advance_cursor, err))` records whether the caller should advance `off`
/// past `occ_slice` before propagating `err` (preserving sequential cursor parity).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn decode_single_aligned_op_into(
    schema: &SemanticSchema,
    fb: &FixedBinarySequencePlan,
    step_idx: usize,
    op: AlignedScalarOp,
    occ_slice: &[u8],
    ref_year: (bool, i32),
    out_state: &mut ArenaElementState,
    bytes: &mut alloc::vec::Vec<u8>,
) -> Result<(), (bool, DFDLError)> {
    match op {
        AlignedScalarOp::U8 => {
            *out_state = ArenaElementState::Value(ArenaValue::UnsignedByte(
                *occ_slice.first().ok_or_else(err_aligned_width_mismatch)?,
            ));
        }
        AlignedScalarOp::I8 => {
            *out_state = ArenaElementState::Value(ArenaValue::Byte(
                *occ_slice.first().ok_or_else(err_aligned_width_mismatch)? as i8,
            ));
        }
        AlignedScalarOp::U16Be => {
            *out_state = ArenaElementState::Value(ArenaValue::UnsignedShort(u16::from_be_bytes(
                occ_slice
                    .first_chunk::<2>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::U16Le => {
            *out_state = ArenaElementState::Value(ArenaValue::UnsignedShort(u16::from_le_bytes(
                occ_slice
                    .first_chunk::<2>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::I16Be => {
            *out_state = ArenaElementState::Value(ArenaValue::Short(i16::from_be_bytes(
                occ_slice
                    .first_chunk::<2>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::I16Le => {
            *out_state = ArenaElementState::Value(ArenaValue::Short(i16::from_le_bytes(
                occ_slice
                    .first_chunk::<2>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::U32Be => {
            *out_state = ArenaElementState::Value(ArenaValue::UnsignedInt(u32::from_be_bytes(
                occ_slice
                    .first_chunk::<4>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::U32Le => {
            *out_state = ArenaElementState::Value(ArenaValue::UnsignedInt(u32::from_le_bytes(
                occ_slice
                    .first_chunk::<4>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::I32Be => {
            *out_state = ArenaElementState::Value(ArenaValue::Int(i32::from_be_bytes(
                occ_slice
                    .first_chunk::<4>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::I32Le => {
            *out_state = ArenaElementState::Value(ArenaValue::Int(i32::from_le_bytes(
                occ_slice
                    .first_chunk::<4>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::U64Be => {
            *out_state = ArenaElementState::Value(ArenaValue::UnsignedLong(u64::from_be_bytes(
                occ_slice
                    .first_chunk::<8>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::U64Le => {
            *out_state = ArenaElementState::Value(ArenaValue::UnsignedLong(u64::from_le_bytes(
                occ_slice
                    .first_chunk::<8>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::I64Be => {
            *out_state = ArenaElementState::Value(ArenaValue::Long(i64::from_be_bytes(
                occ_slice
                    .first_chunk::<8>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::I64Le => {
            *out_state = ArenaElementState::Value(ArenaValue::Long(i64::from_le_bytes(
                occ_slice
                    .first_chunk::<8>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::F32Be => {
            *out_state = ArenaElementState::Value(ArenaValue::Float(f32::from_be_bytes(
                occ_slice
                    .first_chunk::<4>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::F32Le => {
            *out_state = ArenaElementState::Value(ArenaValue::Float(f32::from_le_bytes(
                occ_slice
                    .first_chunk::<4>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::F64Be => {
            *out_state = ArenaElementState::Value(ArenaValue::Double(f64::from_be_bytes(
                occ_slice
                    .first_chunk::<8>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::F64Le => {
            *out_state = ArenaElementState::Value(ArenaValue::Double(f64::from_le_bytes(
                occ_slice
                    .first_chunk::<8>()
                    .copied()
                    .ok_or_else(err_aligned_width_mismatch)?,
            )));
        }
        AlignedScalarOp::BoolU8 {
            true_rep,
            false_rep,
        } => {
            let b = *occ_slice.first().ok_or_else(err_aligned_width_mismatch)?;
            if b == true_rep {
                *out_state = ArenaElementState::Value(ArenaValue::Boolean(true));
            } else if b == false_rep {
                *out_state = ArenaElementState::Value(ArenaValue::Boolean(false));
            } else {
                return Err(err_aligned_bool_mismatch());
            }
        }
        AlignedScalarOp::BoolGeneral => {
            *out_state = ArenaElementState::Value(decode_single_aligned_op_cold(
                schema, fb, step_idx, op, occ_slice, ref_year, bytes,
            )?);
        }
        AlignedScalarOp::AsciiPlain { .. } | AlignedScalarOp::AsciiPadRight { .. } => {
            if occ_slice.is_ascii() {
                let sp = push_slab_bytes_fast(bytes, occ_slice).map_err(|e| (false, e))?;
                *out_state = ArenaElementState::Value(ArenaValue::String(sp));
            } else {
                *out_state = ArenaElementState::Value(decode_single_aligned_op_cold(
                    schema, fb, step_idx, op, occ_slice, ref_year, bytes,
                )?);
            }
        }
        AlignedScalarOp::AsciiTrimRight { trim_pad, .. }
        | AlignedScalarOp::AsciiTrimOnly { trim_pad, .. } => {
            let mut end = occ_slice.len();
            while end > 0 {
                if occ_slice.get(end.saturating_sub(1)).copied() == Some(trim_pad) {
                    end = end.saturating_sub(1);
                } else {
                    break;
                }
            }
            let trimmed = occ_slice.get(..end).unwrap_or(&[]);
            if trimmed.is_ascii() {
                let sp = push_slab_bytes_fast(bytes, trimmed).map_err(|e| (false, e))?;
                *out_state = ArenaElementState::Value(ArenaValue::String(sp));
            } else {
                *out_state = ArenaElementState::Value(decode_single_aligned_op_cold(
                    schema, fb, step_idx, op, trimmed, ref_year, bytes,
                )?);
            }
        }
        AlignedScalarOp::AsciiGeneral => {
            *out_state = ArenaElementState::Value(decode_single_aligned_op_cold(
                schema, fb, step_idx, op, occ_slice, ref_year, bytes,
            )?);
        }
        AlignedScalarOp::BcdTimeHms { hour12 } => {
            let [b0, b1, b2] = occ_slice
                .first_chunk::<3>()
                .copied()
                .ok_or_else(err_aligned_width_mismatch)?;
            let (h_hi, h_lo) = (b0 >> 4, b0 & 0x0F);
            let (m_hi, m_lo) = (b1 >> 4, b1 & 0x0F);
            let (s_hi, s_lo) = (b2 >> 4, b2 & 0x0F);
            if h_hi > 9 || h_lo > 9 || m_hi > 9 || m_lo > 9 || s_hi > 9 || s_lo > 9 {
                return Err(err_invalid_bcd_calendar());
            }
            let h_raw = h_hi.saturating_mul(10).saturating_add(h_lo);
            let minute = m_hi.saturating_mul(10).saturating_add(m_lo);
            let second = s_hi.saturating_mul(10).saturating_add(s_lo);
            let hour = if hour12 {
                if !(1..=12).contains(&h_raw) {
                    return Err(err_invalid_bcd_calendar());
                }
                if h_raw == 12 {
                    0
                } else {
                    h_raw
                }
            } else {
                if h_raw > 23 {
                    return Err(err_invalid_bcd_calendar());
                }
                h_raw
            };
            if minute > 59 || second > 59 {
                return Err(err_invalid_bcd_calendar());
            }
            *out_state = ArenaElementState::Value(ArenaValue::Time(BinaryTime::from_hms(
                hour, minute, second,
            )));
        }
        AlignedScalarOp::BcdGeneral { .. } => {
            *out_state = ArenaElementState::Value(decode_single_aligned_op_cold(
                schema, fb, step_idx, op, occ_slice, ref_year, bytes,
            )?);
        }
    }
    Ok(())
}

/// Fast-path raw byte append into a pre-allocated slab `Vec<u8>` with cold growth fallback.
#[inline]
fn push_slab_bytes_fast(
    bytes: &mut alloc::vec::Vec<u8>,
    data: &[u8],
) -> DFDLResult<dfdl_core::infoset::ArenaBytesSpan> {
    let cur_len = bytes.len();
    let add_len = data.len();
    if let Some(new_len) = cur_len.checked_add(add_len) {
        if new_len <= (u32::MAX as usize) && new_len <= bytes.capacity() {
            bytes.extend_from_slice(data);
            return Ok(dfdl_core::infoset::ArenaBytesSpan {
                offset: cur_len as u32,
                len: add_len as u32,
            });
        }
    }
    push_slab_bytes_slow(bytes, data)
}

/// Cold slow path for [`push_slab_bytes_fast`] handling `u32` bounds and fallible allocation.
#[cold]
#[inline(never)]
fn push_slab_bytes_slow(
    bytes: &mut alloc::vec::Vec<u8>,
    data: &[u8],
) -> DFDLResult<dfdl_core::infoset::ArenaBytesSpan> {
    let offset = u32::try_from(bytes.len()).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "InfosetArena byte slab offset exceeds u32::MAX",
        )
    })?;
    let len = u32::try_from(data.len()).map_err(|_| {
        DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "InfosetArena value byte length exceeds u32::MAX",
        )
    })?;
    if offset.checked_add(len).is_none() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "InfosetArena byte slab size exceeds u32::MAX",
        ));
    }
    dfdl_core::util::try_extend_from_slice(bytes, data)?;
    Ok(dfdl_core::infoset::ArenaBytesSpan { offset, len })
}

/// Outlined wrapper for `decode_single_aligned_op_into` used by non-numeric array fallbacks.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn decode_single_aligned_op_outlined(
    schema: &SemanticSchema,
    fb: &FixedBinarySequencePlan,
    step_idx: usize,
    op: AlignedScalarOp,
    occ_slice: &[u8],
    ref_year: (bool, i32),
    out_state: &mut ArenaElementState,
    bytes: &mut alloc::vec::Vec<u8>,
) -> Result<(), (bool, DFDLError)> {
    decode_single_aligned_op_into(
        schema, fb, step_idx, op, occ_slice, ref_year, out_state, bytes,
    )
}

/// Cold error constructor for aligned fixed-binary slice bounds violations.
#[cold]
#[inline(never)]
fn err_aligned_slice_oob() -> DFDLError {
    DFDL_INTERNAL_ERR("Aligned fixed-binary slice out of bounds")
}

/// Cold error constructor for aligned fixed-binary scalar width mismatches.
#[cold]
#[inline(never)]
fn err_aligned_width_mismatch() -> (bool, DFDLError) {
    (
        false,
        DFDL_INTERNAL_ERR("Aligned fixed-binary scalar width mismatch"),
    )
}

/// Cold error constructor when an 8-bit binary boolean matches neither `trueRep` nor `falseRep`.
#[cold]
#[inline(never)]
fn err_aligned_bool_mismatch() -> (bool, DFDLError) {
    (
        true,
        DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Binary boolean value matched neither trueRep nor falseRep",
        ),
    )
}

/// Cold error constructor for invalid packed-BCD calendar nibbles/ranges.
#[cold]
#[inline(never)]
fn err_invalid_bcd_calendar() -> (bool, DFDLError) {
    (
        true,
        DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Invalid binary BCD calendar value",
        ),
    )
}

/// Outlined cold fallbacks for `decode_single_aligned_op_into` so the hot loop stays compact.
#[cold]
#[inline(never)]
fn decode_single_aligned_op_cold(
    schema: &SemanticSchema,
    fb: &FixedBinarySequencePlan,
    step_idx: usize,
    op: AlignedScalarOp,
    occ_slice: &[u8],
    ref_year: (bool, i32),
    bytes: &mut alloc::vec::Vec<u8>,
) -> Result<ArenaValue, (bool, DFDLError)> {
    let reference_year = ref_year.0.then_some(ref_year.1);
    let inv = err_aligned_width_mismatch;
    match op {
        AlignedScalarOp::BoolGeneral => {
            let Some(step) = fb.steps.get(step_idx) else {
                return Err(inv());
            };
            let FixedBinaryScalarCodec::Bool {
                byte_order,
                true_rep,
                false_rep,
                ..
            } = step.codec
            else {
                return Err(inv());
            };
            let raw_u64 = decode_aligned_raw_u64(occ_slice, byte_order).ok_or_else(inv)?;
            let b = decode_binary_boolean_bits(
                raw_u64,
                step.bits_per_occ,
                ByteOrder::BigEndian,
                true_rep,
                false_rep,
            )
            .map_err(|e| (true, e))?;
            Ok(ArenaValue::Boolean(b))
        }
        AlignedScalarOp::AsciiPlain { replace_invalid }
        | AlignedScalarOp::AsciiTrimRight {
            replace_invalid, ..
        }
        | AlignedScalarOp::AsciiPadRight {
            replace_invalid, ..
        }
        | AlignedScalarOp::AsciiTrimOnly {
            replace_invalid, ..
        } => {
            let s = decode_fixed_ascii_bytes(occ_slice, replace_invalid).map_err(|e| (true, e))?;
            Ok(ArenaValue::String(
                push_slab_bytes_fast(bytes, s.as_bytes()).map_err(|e| (false, e))?,
            ))
        }
        AlignedScalarOp::AsciiGeneral => {
            let Some(step) = fb.steps.get(step_idx) else {
                return Err(inv());
            };
            let FixedBinaryScalarCodec::FixedAsciiString {
                replace_invalid,
                trim_pad_byte,
                justification,
                ..
            } = step.codec
            else {
                return Err(inv());
            };
            let trimmed = trim_fixed_ascii_slice(occ_slice, trim_pad_byte, justification);
            if trimmed.is_ascii() {
                Ok(ArenaValue::String(
                    push_slab_bytes_fast(bytes, trimmed).map_err(|e| (false, e))?,
                ))
            } else {
                let s =
                    decode_fixed_ascii_bytes(trimmed, replace_invalid).map_err(|e| (true, e))?;
                Ok(ArenaValue::String(
                    push_slab_bytes_fast(bytes, s.as_bytes()).map_err(|e| (false, e))?,
                ))
            }
        }
        AlignedScalarOp::BcdGeneral { calendar_id } => {
            let Some(layout) = schema
                .calendar(calendar_id)
                .and_then(|c| c.bcd_layout.as_ref())
            else {
                return Err(inv());
            };
            decode_bcd_layout_arena_strict_with_reference_year(layout, occ_slice, reference_year)
                .map_err(|e| (true, e))
        }
        _ => Err(inv()),
    }
}

/// Constructs a static `DFDLErrorKind::InternalInvariant` error concisely inside `arena.rs`.
///
/// Used exclusively for invariant violations that static `arena_eligibility` guarantees cannot
/// occur on valid lowered schemas (e.g., missing precompiled step metadata or unsupported
/// codecs). Keeps error-return branches compact and allocation-free.
///
/// # Arguments
/// - `msg`: Static diagnostic message describing the broken invariant.
///
/// # Returns
/// A `DFDLError` with kind `DFDLErrorKind::InternalInvariant`.
#[allow(non_snake_case)]
#[inline]
const fn DFDL_INTERNAL_ERR(msg: &'static str) -> DFDLError {
    DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg)
}

/// Unit tests verifying direct zero-allocation arena parsing parity, capacity reuse,
/// `dfdlx:lookAhead` choice dispatch, `occursCount` sibling resolution, ineligible-schema
/// delegation, layout size invariants, and strict EOF/leftover error handling.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::InfosetArena;
    use dfdl_core::io::{BitReader, SliceByteSource};
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties,
        TermKind,
    };
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::DfdlProp;
    use dfdl_sir::types::{LengthKind, LengthUnits, Representation};

    /// Builds a baseline big-endian MSB-first implicit-length binary `ResolvedProperties` preset
    /// used across direct-arena unit tests.
    ///
    /// Configures `Representation::Binary`, `EncodingKind::Ascii` (for single-byte static
    /// initiators), `ByteOrder::BigEndian`, `BitOrder::MostSignificantBitFirst`,
    /// `LengthKind::Implicit`, `LengthUnits::Bytes`, and `OccursCountKind::Fixed`.
    fn bin_props() -> ResolvedProperties {
        ResolvedProperties {
            // Binary physical representation for integer/container elements.
            representation: Representation::Binary,
            // Single-byte ASCII encoding satisfies initiator eligibility checks.
            encoding: EncodingKind::Ascii,
            // Network byte order (MSB first across bytes).
            byte_order: ByteOrder::BigEndian,
            // Most-significant bit first within each byte.
            bit_order: BitOrder::MostSignificantBitFirst,
            // Derive width implicitly from simple type or complex children.
            length_kind: LengthKind::Implicit,
            // Measure explicit lengths in bytes when overridden.
            length_units: LengthUnits::Bytes,
            // Fixed occurrence count (`minOccurs == maxOccurs`).
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        }
    }

    /// Verifies `decode_single_ascii_pad_byte` on raw-byte entities, named DFDL entities,
    /// literal space characters, and out-of-range non-ASCII byte entities (`%#r80;`).
    #[test]
    fn test_direct_arena_pad_entity_r00() {
        // NUL raw-byte entity `%#r00;` decodes to 0x00.
        assert_eq!(decode_single_ascii_pad_byte("%#r00;"), Some(0));
        // Named space entity `%SP;` and literal `' '` both decode to ASCII 0x20.
        assert_eq!(decode_single_ascii_pad_byte("%SP;"), Some(b' '));
        assert_eq!(decode_single_ascii_pad_byte(" "), Some(b' '));
        // Non-ASCII raw-byte entity (`> 0x7F`) must be rejected for single-byte ASCII padding.
        assert_eq!(decode_single_ascii_pad_byte("%#r80;"), None);
    }

    /// Verifies fixed-binary array parsing parity with `ParserEngine::parse_document`,
    /// zero-growth `InfosetArena` capacity reuse across repeated invocations, and strict
    /// error propagation (no fallback) on truncated input.
    #[test]
    fn test_direct_arena_parse_fixed_binary_parity_and_reuse() {
        // Arrange: build `root(seq(v[4]: xs:unsignedInt))` eligible for `FixedBinarySequencePlan`.
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        // Fixed-count 4-element `xs:unsignedInt` array (4 * 32 bits = 16 bytes).
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    // Local element QName `v`.
                    name: QName::local("v"),
                    // 32-bit unsigned integer simple type (`4` bytes implicit).
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    // Fixed occurrence count = 4 (`min == max`).
                    min_occurs: 4,
                    max_occurs: Some(4),
                    // Direct arena path requires non-nillable elements with no defaults.
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        // Enclosing sequence containing only the fixed-binary array member `v`.
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        // Complex document root wrapping `seq`.
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex type backed by `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Document root always has scalar cardinality `1..1`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Register document root and lower IR to `SemanticSchema`.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        // Assert static eligibility was precomputed during semantic lowering.
        assert!(schema_supports_direct_arena(&schema));

        // Arrange: 4 big-endian u32 values `[1, 2, 3, 4]` (16 bytes total) and reference parse.
        let data: [u8; 16] = [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4];
        // Reference `BitReader` over the 16-byte payload.
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Compute ground-truth `InfosetDocument` via the general parser.
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        // Act & Assert (Pass 1): direct arena output matches general `InfosetDocument` exactly.
        // Pre-size arena for 16 nodes and 64 bytes so steady-state parses do not reallocate.
        let mut arena = InfosetArena::with_capacity(16, 64);
        // Reader positioned at byte 0 over the 16-byte big-endian payload.
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run direct arena parse via `ParserEngine` checked wrapper.
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        // Materialized `InfosetDocument` from arena must match general parser output bit-for-bit.
        assert_eq!(arena.to_document().unwrap(), expected);

        // Act & Assert (Pass 2): re-parsing into warmed arena causes zero node/byte reallocations.
        // Snapshot node-table and byte-slab capacities before the second parse.
        let cap_nodes = arena.nodes_capacity();
        let cap_bytes = arena.bytes_capacity();
        // Fresh reader over the same 16-byte input for second-pass capacity-reuse check.
        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Second parse resets cursors in-place and reuses existing arena buffers.
        ParserEngine::new(&schema, &mut r3)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        // Verify neither the node table nor the byte slab grew on the second pass.
        assert_eq!(arena.nodes_capacity(), cap_nodes);
        assert_eq!(arena.bytes_capacity(), cap_bytes);

        // Truncated input (12 bytes instead of 16) must return `Err` directly without fallback.
        // Slice only 3 of the 4 expected `xs:unsignedInt` elements (12 bytes < 16 bytes).
        let mut r_bad = BitReader::new(
            SliceByteSource::new(&data[..12]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Confirm `available_bits() < fb.total_bits` surfaces `Err(DFDLError)`.
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    /// Verifies direct-arena parsing for a composite schema combining explicit 8-byte complex
    /// framing, `dfdlx:lookAhead(0, 8)` choice dispatch, static ASCII initiator (`"A"`),
    /// `occursCount="{ ../count }"` sibling array resolution, trailing explicit-length pad skip,
    /// parity across both `ParserEngine::parse_into_arena_checked` and `crate::parse_into_arena`,
    /// and strict error reporting on an unmatched choice dispatch key.
    #[test]
    fn test_direct_arena_parse_choice_lookahead_initiator_and_expr_occurs() {
        // Arrange: build `frame[8B](choice(ack[initiator="A", key="65"](seq(count: u8, item[../count]: u16))))`.
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        // Branch 'a': initiator="A", seq(count: u8, item: u16[occursCount={ ../count }]) inside 8B explicit frame.
        // Define 1-byte `count` element read prior to `item`.
        let count_el = sb
            .add_term_with_props(
                QName::local("count"),
                TermKind::Element(CompiledElement {
                    // Element QName `count`.
                    name: QName::local("count"),
                    // 8-bit unsigned count field stored inline in `arena`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Exactly one occurrence (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base.clone(),
            )
            .unwrap();
        let mut item_props = base.clone();
        // Configure `occursCount="{ ../count }"` referencing the preceding `count` sibling.
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            dfdl_sir::types::DfdlPropExpr {
                // Raw DFDL expression string retained for diagnostics.
                raw: alloc::string::String::from("{ ../count }"),
                // Pre-parsed relative XPath AST `../count`.
                ast: dfdl_core::expr::parse_expr("../count").unwrap(),
            },
        )));
        // Define `item` array element (each occurrence is a 2-byte `xs:unsignedShort`).
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    // Array element QName `item`.
                    name: QName::local("item"),
                    // 16-bit big-endian unsigned integer per occurrence.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    // XSD bounds `1..3` (checked only when validation is active).
                    min_occurs: 1,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        // Sequence pairing `count` and its dependent `item` array.
        let ack_seq = sb
            .add_term_with_props(
                QName::local("ack_seq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered members: `count` must precede `item` so `../count` resolves.
                    members: alloc::vec![count_el, item_el],
                }),
                base.clone(),
            )
            .unwrap();
        let mut branch_a_props = base.clone();
        // Branch `ack` matches dispatch key `"65"` ('A') and consumes static initiator `"A"`.
        branch_a_props.initiator_prop = Some(DfdlProp::Constant(alloc::string::String::from("A")));
        // Decimal string `"65"` matches ASCII `'A'` (0x41) returned by `dfdlx:lookAhead(0, 8)`.
        branch_a_props.choice_branch_key = Some(alloc::string::String::from("65"));
        // Complex choice branch element `ack` wrapping `ack_seq`.
        let branch_a = sb
            .add_term_with_props(
                QName::local("ack"),
                TermKind::Element(CompiledElement {
                    // Branch element QName `ack`.
                    name: QName::local("ack"),
                    // Body sequence `ack_seq` containing `(count, item[])`.
                    type_ir: CompiledType::Complex(ack_seq),
                    // Branch occurs once when selected by choice dispatch.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                branch_a_props,
            )
            .unwrap();

        let mut choice_props = base.clone();
        // Bind `dfdlx` extension namespace so `dfdlx:lookAhead(0, 8)` lowers into `ChoiceLookaheadPlan`.
        choice_props.in_scope_namespaces = alloc::vec![(
            alloc::string::String::from("dfdlx"),
            alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
        )];
        // Direct choice dispatch evaluates 8 bits at offset 0 without consuming input.
        choice_props.choice_dispatch_key =
            Some(alloc::string::String::from("{ dfdlx:lookAhead(0, 8) }"));
        // Parse expression AST so `SemanticSchema` lowers `ChoiceLookaheadPlan`.
        choice_props.choice_dispatch_key_ast = dfdl_core::expr::parse_expr("dfdlx:lookAhead(0, 8)")
            .ok()
            .map(alloc::boxed::Box::new);
        // Single-branch choice dispatched solely via lookahead key lookup.
        let ch = sb
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    // Single candidate branch selected by matching `dfdlx:choiceBranchKey="65"`.
                    branches: alloc::vec![branch_a],
                }),
                choice_props,
            )
            .unwrap();

        let mut frame_props = base;
        // Wrap choice in an explicit 8-byte complex element to exercise trailing pad skipping.
        frame_props.length_kind = LengthKind::Explicit;
        frame_props.length_prop = Some(DfdlProp::Constant(8));
        // Outer `frame` element enforces an 8-byte `ContentBoundary::FixedBits(64)`.
        let root = sb
            .add_term_with_props(
                QName::local("frame"),
                TermKind::Element(CompiledElement {
                    // Document root `frame`.
                    name: QName::local("frame"),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                frame_props,
            )
            .unwrap();
        // Set `frame` as root and compile IR to `SemanticSchema`.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        // Confirm composite choice + lookahead + `../count` schema qualifies for direct arena parse.
        assert!(schema_supports_direct_arena(&schema));

        // 8 bytes: 'A' (65), count=2, item[0]=0x0102, item[1]=0x0304, trailing pad 'XX'
        // Total parsed child payload is 6 bytes, leaving 2 pad bytes inside the 8-byte `frame`.
        let data: [u8; 8] = [b'A', 2, 0x01, 0x02, 0x03, 0x04, b'X', b'X'];
        // Reference `BitReader` over the 8-byte frame.
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Capture general parser output as reference `InfosetDocument`.
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        // Act & Assert: `ParserEngine::parse_into_arena_checked` matches `parse_document`.
        let mut arena = InfosetArena::new();
        // Second reader for stateful `ParserEngine::parse_into_arena_checked`.
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify trailing `'XX'` pad bytes inside the 8B explicit frame are skipped cleanly.
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        // Arena infoset must match general parser output node-for-node.
        assert_eq!(arena.to_document().unwrap(), expected);

        // Stateless entry point matches `ParserEngine` on choice + lookahead + expression occurs.
        // Third reader verifies `crate::parse_into_arena` reuses `arena` and produces parity output.
        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify monomorphized `crate::parse_into_arena` produces identical infoset nodes.
        crate::parse_into_arena(&schema, &mut r3, &mut arena).unwrap();
        // Confirm reset + re-parse matches `expected` identically.
        assert_eq!(arena.to_document().unwrap(), expected);

        // Wrong lookahead dispatch byte ('Z' = 90) must fail choice key lookup strictly.
        // Byte 0 is `'Z'` (90), which has no matching `choice_branch_key`.
        let bad = [b'Z', 1, 0, 1, 0, 0, 0, 0];
        // Reader positioned at unmatched dispatch byte `'Z'`.
        let mut r_bad = BitReader::new(
            SliceByteSource::new(&bad),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Confirm unmatched dispatch key `90` raises `Parse Error` without fallback.
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    /// Verifies that schemas outside the direct-arena subset (here delimited UTF-8 text with
    /// a sequence separator) are marked ineligible by `schema_supports_direct_arena` and
    /// delegate cleanly through `ParserEngine::parse_into_arena_checked` via `ingest_document`.
    #[test]
    fn test_direct_arena_delegates_delimited_text_cleanly() {
        // Arrange: build `root(seq[sep=","](a: xs:string[delimited, UTF-8]))`.
        let mut sb = SchemaBuilder::new();
        // Delimited UTF-8 text properties are unsupported by direct zero-allocation parsing.
        let p = ResolvedProperties {
            // Text physical representation using UTF-8 encoding.
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            // Delimited scanning disqualifies direct arena execution.
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };

        // Simple delimited string child element `a`.
        let el_a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    // String simple type terminated by enclosing delimiter or EOF.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p.clone(),
            )
            .unwrap();
        let mut seq_p = p.clone();
        // Attach static comma separator to the enclosing sequence.
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        // Sequence hosting the delimited element `a`.
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![el_a],
                }),
                seq_p,
            )
            .unwrap();
        // Root complex element wrapping the delimited sequence.
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p,
            )
            .unwrap();
        // Lower delimited schema and confirm `DIRECT_ARENA_PARSE` is unset.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        // Delimited text with separator must be flagged ineligible for direct arena parsing.
        assert!(!schema_supports_direct_arena(&schema));

        // Act & Assert: delegated arena parse reproduces general `parse_document` output.
        let data = b"hello";
        // Reference reader for general `parse_document`.
        let mut r1 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Ground-truth `InfosetDocument` parsed without arena indirection.
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();
        // Empty arena populated via `InfosetArena::ingest_document`.
        let mut arena = InfosetArena::new();
        // Arena reader for delegated `parse_into_arena_checked`.
        let mut r2 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify fallback ingestion into `arena` matches direct `InfosetDocument`.
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        // Round-trip `arena.to_document()` must match `expected` exactly.
        assert_eq!(arena.to_document().unwrap(), expected);
    }

    /// Verifies three contracts on the stateless `crate::parse_into_arena` entry point:
    /// 1. `DirectArenaParser` stack size remains `<= 64` bytes.
    /// 2. Eligible fixed-binary parse matches `ParserEngine::parse_document` and fails DFDL
    ///    §9.1/§9.3 leftover-data checks when trailing unconsumed bytes exist.
    /// 3. Ineligible delimited-text schemas transparently delegate and populate `InfosetArena`.
    #[test]
    fn test_stateless_parse_into_arena_layout_parity_and_leftover() {
        // Guard stack footprint invariant for `DirectArenaParser` across compiler changes.
        assert!(core::mem::size_of::<DirectArenaParser<'_, '_, SliceByteSource<'_>>>() <= 64);

        // Fixed-binary eligible schema parity + leftover error.
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        // Single 32-bit unsigned int child `v`.
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    // Local leaf element `v`.
                    name: QName::local("v"),
                    // 32-bit unsigned int (`4` bytes implicit).
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        // Sequence wrapping `v`.
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single scalar member `v` lowers to a 1-step `FixedBinarySequencePlan`.
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        // Root element wrapping `seq`.
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root complex element `root`.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Compile IR into `SemanticSchema` with `DIRECT_ARENA_PARSE` flag enabled.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        // Act & Assert: stateless `crate::parse_into_arena` matches `ParserEngine::parse_document`.
        let data: [u8; 4] = [0x01, 0x02, 0x03, 0x04];
        // Reference `BitReader` for `ParserEngine::parse_document`.
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Baseline document from the general parser.
        let expected = ParserEngine::new(&schema, &mut r1)
            .parse_document()
            .unwrap();

        // Reusable `InfosetArena` populated by the stateless entry point.
        let mut arena = InfosetArena::new();
        // Second reader over the identical 4-byte payload.
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Exercise stateless monomorphized entry point over `SliceByteSource`.
        crate::parse_into_arena(&schema, &mut r2, &mut arena).unwrap();
        // Verify stateless output matches `ParserEngine::parse_document`.
        assert_eq!(arena.to_document().unwrap(), expected);

        // Trailing unconsumed byte must fail DFDL §9.1/§9.3 leftover check.
        let extra: [u8; 5] = [0x01, 0x02, 0x03, 0x04, 0xFF];
        // Reader holding 1 trailing byte beyond the 4-byte `root` element.
        let mut r_extra = BitReader::new(
            SliceByteSource::new(&extra),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Confirm `check_eof_leftover` rejects the 5th byte `0xFF`.
        assert!(crate::parse_into_arena(&schema, &mut r_extra, &mut arena).is_err());

        // Ineligible delimited-text schema delegates cleanly via `crate::parse_into_arena`.
        let mut sb2 = SchemaBuilder::new();
        // Configure delimited UTF-8 text properties.
        let txt_p = ResolvedProperties {
            // Text representation disqualifies fixed-binary sequence fusion.
            representation: Representation::Text,
            // UTF-8 encoding with delimited lengthKind disqualifies direct arena execution.
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        // Delimited string leaf `a`.
        let t1 = sb2
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Local name `a` under `seq`.
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory scalar element (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p.clone(),
            )
            .unwrap();
        let mut seq_p = txt_p.clone();
        // Static separator `,` is also unsupported by direct-arena execution.
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        // Sequence with comma separator disqualifying direct arena parsing.
        let tseq = sb2
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![t1],
                }),
                seq_p,
            )
            .unwrap();
        // Complex root wrapping `tseq`.
        let troot = sb2
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex type backed by `tseq`.
                    type_ir: CompiledType::Complex(tseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p,
            )
            .unwrap();
        // Finalize schema and assert direct-arena eligibility is `false`.
        sb2.set_root(troot);
        let delim_schema = sb2.build_semantic().unwrap();
        // Confirm static eligibility is `false` before testing stateless delegation.
        assert!(!schema_supports_direct_arena(&delim_schema));
        // Parse `"hello"` and verify both `root` and `a` nodes were ingested (`total_nodes == 2`).
        let mut r_delim = BitReader::new(
            SliceByteSource::new(b"hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Stateless API delegates to `ParserEngine::new(&delim_schema, reader).parse_into_arena_checked`.
        crate::parse_into_arena(&delim_schema, &mut r_delim, &mut arena).unwrap();
        // Materialize arena into `InfosetDocument` to verify node count.
        let doc = arena.to_document().unwrap();
        // Both complex `root` and simple `a` must appear in the ingested document.
        assert_eq!(doc.total_nodes, 2);
    }

    /// Ensures `DirectArenaParser` stays compact (`<= 64` bytes) after packing nesting depth caps.
    #[test]
    fn test_direct_arena_parser_size_within_64_bytes() {
        assert!(core::mem::size_of::<DirectArenaParser<'_, '_, SliceByteSource<'_>>>() <= 64);
    }

    /// Verifies `parse_into_arena_with_reference_year` parses an arena-eligible schema cleanly
    /// while accepting an explicit deterministic reference year (`AUD-10`).
    #[test]
    fn test_aud10_parse_into_arena_with_reference_year() {
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        let root = sb
            .add_term_with_props(
                QName::local("num"),
                TermKind::Element(CompiledElement {
                    name: QName::local("num"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        let mut reader = BitReader::new(
            SliceByteSource::new(&[0x2A]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut arena = InfosetArena::new();
        crate::parse_into_arena_with_reference_year(&schema, &mut reader, &mut arena, Some(2006))
            .unwrap();
        let doc = arena.to_document().unwrap();
        assert_eq!(doc.total_nodes, 1);
    }
}
