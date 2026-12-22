//! Direct zero-allocation unparsing from a reusable `InfosetArena`.
//!
//! # Architecture Role
//!
//! Walks an `InfosetArena` in-place using compact node cursors and encodes directly into
//! `BitWriter` with zero intermediate `InfosetDocument`, `DfdlValue`,
//! `Vec`, or `String` allocations when `schema_supports_direct_arena_unparse` holds:
//! - Eligible schemas unparse directly from `InfosetArena` (with zero steady-state heap
//!   allocations when writing to `FixedSliceByteSink` or a
//!   reused `VecByteSink`).
//! - Ineligible schemas delegate up-front to `InfosetArena::to_document` +
//!   `UnparserEngine::unparse_document_with_diagnostics`.
//! - Runtime unparse, encoding, or structural mismatches on direct-eligible schemas always
//!   return `Err(DFDLError)` directly and **never** fall back silently.
//!
//! # Execution Flow
//!
//! ```text
//! unparse_arena / UnparserEngine::unparse_arena_with_diagnostics
//!   ├── !schema_supports_direct_arena_unparse(schema)
//!   │     └── InfosetArena::to_document() -> UnparserEngine::unparse_document_with_diagnostics()
//!   └── schema_supports_direct_arena_unparse(schema)
//!         └── DirectArenaUnparser::arena_unparse_root()
//!               ├── ComplexElement -> arena_unparse_one_complex()
//!               │     └── arena_unparse_term()
//!               │           ├── Sequence (fixed_binary & !force_general_exec)
//!               │           │     └── arena_unparse_fixed_binary_seq() ([u8; 256] stack staging)
//!               │           ├── Sequence (general) / Choice / GroupRef
//!               │           ├── ComplexElement -> arena_unparse_complex_member()
//!               │           └── SimpleElement  -> arena_unparse_simple_member() (OVC or scalar/array)
//!               └── SimpleElement  -> arena_unparse_one_simple()
//! ```
//!
//! # Execution Paths & Key Invariants
//!
//! - **Cursored tree traversal**: `ArenaChildCursor` streams linked children of a complex
//!   `ArenaNode` sequentially using `u32` arena indices (`ARENA_NONE` sentinel at tail),
//!   avoiding child vector allocations or recursion-time cloning.
//! - **Fused fixed-binary sequences**: When `FixedBinarySequencePlan` is attached to a
//!   sequence and `force_general_exec` is `false`, byte-aligned unvalidated sequences encode
//!   into a 256-byte stack staging buffer (`[u8; 256]`) before flushing to `BitWriter`.
//! - **Strict parity & error behavior**: Element names, scalar types, bit-width bounds,
//!   `occursCount` expressions, `dfdl:outputValueCalc` (`fn:count(../<local>)`), and explicit
//!   complex `ContentBoundary::FixedBits` fill padding must match general `UnparserEngine`
//!   semantics identically.
//! - **Validation side-channel**: `ValidationMode::Off` runs with `validation: None` so no
//!   `DfdlValue` materialization occurs; `Limited`/`Full` modes materialize scalar `DfdlValue`
//!   only for elements whose `ValidationPlan` carries facet or `@fixed` checks.
//! - **Framing & byte/bit-order guarantees**: Switching `dfdl:bitOrder` mid-byte raises a
//!   `SchemaDefinition` error (`NotByteAligned`), `TextString` elements align to 8 bits before
//!   static ASCII initiators, and multi-byte binary scalars respect `dfdl:byteOrder` relative to
//!   `dfdl:bitOrder` via `needs_byte_swap_unparse`.
//! - **OVC & Absent semantics**: `dfdl:outputValueCalc="{ fn:count(../<local>) }"` counts
//!   visible non-`Absent` siblings directly in the arena and consumes any pre-populated OVC
//!   placeholder node at the cursor; complex `OccursCountKind::Implicit` arrays terminate cleanly
//!   upon encountering `ArenaElementState::Absent`.
//! - **Zero-fallback rule**: Once `schema_supports_direct_arena_unparse` returns `true`, any
//!   runtime type mismatch, missing element, trailing child, or explicit-length overflow fails
//!   immediately with `Err(DFDLError)` without falling back to `UnparserEngine::unparse_document`.
//!
//! # Supported Direct-Arena Subset
//!
//! - **Codecs**: `BinaryStandardInt` (static byteOrder, `1..=64` bits), `BinaryFloat` (32/64-bit),
//!   `BinaryBoolean` (custom `trueRep`/`falseRep`), `BinaryHex` (fixed explicit bits), fixed-length
//!   ASCII `TextString` (exact or `TextPadKind::PadChar`), and `BinaryCalendarRep::Bcd` (`<= 8` B).
//! - **Occurrences & Expressions**: `OccursCountKind::Fixed`, bounded `Implicit`, and `Expression`
//!   (scalar, constant, or `../<local>` sibling); `dfdl:outputValueCalc="{ fn:count(../<local>) }"`.
//! - **Framing & Groups**: `Sequence` (with optional `FixedBinarySequencePlan`), `Choice` (by
//!   next child `QName`), `GroupRef`, static ASCII `dfdl:initiator`, `dfdl:alignment`, `dfdl:fillByte`,
//!   and explicit-length complex `ContentBoundary::FixedBits`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Alignment)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Unparsing)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)

extern crate alloc;
use alloc::vec::Vec;

use super::framing::write_fill_padding;
use super::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{
    ArenaElementState, ArenaNode, ArenaNodeId, ArenaValue, ARENA_NONE, DfdlSimpleType,
    InfosetArena,
};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_core::io::{BitOrder, ByteOrder};
use dfdl_core::kernel::shared::binary_scalar::{arena_value_to_usize, extract_bool_reps};
use dfdl_core::kernel::shared::binary_scalar::{
    encode_aligned_int_slice, encode_bcd_layout_arena, encode_binary_boolean_bits,
    encode_fixed_ascii_padded, encode_ieee_float32_bits, encode_ieee_float64_bits,
    needs_byte_swap_unparse,
};
use dfdl_core::kernel::ValidationMode;
use dfdl_core::schema::semantic::arena_eligibility::{
    decode_single_ascii_pad_byte, extract_ovc_count_sibling_local, extract_parent_sibling_local,
    static_ascii_initiator,
};
use dfdl_core::schema::semantic::{
    ChoiceUnparseMatch, ContentBoundary, ExprOrigin, FixedBinaryScalarCodec,
    FixedBinarySequencePlan, OccurrencePlan, PhysicalCodecPlan, RuntimeValue, SemanticSchema,
    SemanticTerm, SemanticTermKind,
};
use dfdl_core::schema::types::{
    BinaryCalendarRep, NodeId, OccursCountKind, TextJustification, TextPadKind,
};
use dfdl_core::types::QName;

/// Cursor tracking unparsed child traversal inside one parent `ArenaNode` with zero allocation.
///
/// Walks the singly-linked `first_child` / `next_sibling` chain stored inside `InfosetArena`
/// by holding a single `u32` node index (`ARENA_NONE` when exhausted). Because the cursor is
/// `Copy` and 4 bytes wide, nested sequences, choices, and `GroupRef` expansions share and
/// advance the same parent stream without allocating temporary child slices.
///
/// # Edge Cases
/// - Constructing via `of_parent` on a missing `ArenaNodeId` or empty complex element yields a
///   cursor with `next_id == ARENA_NONE`, so `peek` and `take` immediately return `None`.
/// - Calling `take` on an exhausted cursor leaves `next_id` unchanged (`ARENA_NONE`).
#[derive(Clone, Copy)]
struct ArenaChildCursor {
    /// Next unconsumed child index within the parent node, or `ARENA_NONE` at tail.
    next_id: u32,
}

impl ArenaChildCursor {
    /// Creates a cursor positioned at the first child of `parent_id` in `arena`.
    ///
    /// # Arguments
    /// - `arena`: Borrowed `InfosetArena` containing the parent node and its children.
    /// - `parent_id`: `ArenaNodeId` of the enclosing complex element whose child list is traversed.
    ///
    /// # Returns
    /// An `ArenaChildCursor` pointing to `first_child`, or `ARENA_NONE` if `parent_id` is
    /// missing or has no children.
    ///
    /// # Edge Cases
    /// - Missing or unpopulated `parent_id` nodes map to `ARENA_NONE` without error.
    #[inline]
    fn of_parent(arena: &InfosetArena, parent_id: ArenaNodeId) -> Self {
        // Empty complex elements and invalid IDs both yield the `ARENA_NONE` sentinel.
        let first = arena.node(parent_id).map_or(ARENA_NONE, |n| n.first_child);
        Self { next_id: first }
    }

    /// Borrows the current unconsumed child node without advancing the cursor.
    ///
    /// # Arguments
    /// - `arena`: Borrowed `InfosetArena` holding the child nodes.
    ///
    /// # Returns
    /// `Some((ArenaNodeId, &ArenaNode))` if `next_id != ARENA_NONE` and resolves in `arena`,
    /// or `None` once the sibling chain is exhausted.
    ///
    /// # Edge Cases
    /// - Returns `None` without panicking if `next_id` points outside `arena`'s node slab.
    #[inline]
    fn peek<'a>(&self, arena: &'a InfosetArena) -> Option<(ArenaNodeId, &'a ArenaNode)> {
        // Fast-path sentinel check before indexing the arena node slab.
        if self.next_id == ARENA_NONE {
            return None;
        }
        // Construct typed node handle and look up immutable node reference.
        let id = ArenaNodeId(self.next_id);
        let node = arena.node(id)?;
        Some((id, node))
    }

    /// Pops and returns the next child `(ArenaNodeId, &ArenaNode)` while advancing `next_id`.
    ///
    /// # Arguments
    /// - `arena`: Borrowed `InfosetArena` holding the sibling chain.
    ///
    /// # Returns
    /// The current `(ArenaNodeId, &ArenaNode)` after updating `self.next_id` to
    /// `node.next_sibling`, or `None` if already at the end of the child list.
    ///
    /// # Invariants
    /// Mutates `self.next_id` in lockstep with returning the borrowed node so no node can be
    /// consumed twice from the same cursor.
    #[inline]
    fn take<'a>(&mut self, arena: &'a InfosetArena) -> Option<(ArenaNodeId, &'a ArenaNode)> {
        let (id, node) = self.peek(arena)?;
        // Advance sequentially along the intrusive sibling link before returning the borrow.
        self.next_id = node.next_sibling;
        Some((id, node))
    }
}

/// Returns `true` when `schema` was statically precomputed as eligible for direct
/// zero-allocation unparsing from `InfosetArena`.
///
/// Eligibility is computed once during schema compilation (`SemanticSchema::capabilities`)
/// so runtime callers can branch in O(1) without scanning terms.
///
/// # Invariants
/// - `schema.capabilities().supports_direct_arena_unparse()` is precomputed at schema build time
///   and guarantees every term, framing property, initiator, codec, and expression encountered by
///   `DirectArenaUnparser` belongs to the direct-eligible subset.
///
/// # Arguments
/// - `schema`: Compiled `SemanticSchema` whose precomputed capability flags are inspected.
///
/// # Returns
/// `true` if every term, framing property, codec, and expression in `schema` is supported
/// by `DirectArenaUnparser`; `false` if unparsing must delegate to `UnparserEngine`.
#[inline]
#[must_use]
pub(crate) const fn schema_supports_direct_arena_unparse(schema: &SemanticSchema) -> bool {
    schema.capabilities().supports_direct_arena_unparse()
}

/// Extracts the raw two's-complement or unsigned 64-bit representation of an integer `ArenaValue`.
///
/// Signed variants (`Byte`, `Short`, `Int`, `Long`) are sign-extended to `i64` and then bit-cast
/// to `u64`, preserving two's-complement bit patterns for sub-64-bit and 64-bit wire writes.
/// Unsigned variants zero-extend to `u64`.
///
/// # Arguments
/// - `val`: Scalar `ArenaValue` to inspect.
///
/// # Returns
/// `Some(u64)` for the eight fixed-width integer variants, or `None` for non-integer variants
/// (floats, booleans, strings, hexBinary, calendars).
///
/// # Edge Cases
/// - Negative `Byte`/`Short`/`Int` values sign-extend through `i64` so writing e.g. `-1i8` into a
///   12-bit signed field emits `0xFFF` instead of `0x0FF`.
/// - Floating-point, boolean, string, hexBinary, and calendar variants yield `None`.
///
/// # Normative References
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integers)
#[inline]
fn extract_arena_int_raw_u64(val: ArenaValue) -> Option<u64> {
    match val {
        // Sign-extend signed integers via `i64` so negative values retain upper 1-bits.
        ArenaValue::Byte(v) => Some(v as i64 as u64),
        ArenaValue::Short(v) => Some(v as i64 as u64),
        ArenaValue::Int(v) => Some(v as i64 as u64),
        ArenaValue::Long(v) => Some(v as u64),
        // Zero-extend unsigned integers into 64-bit bit-staging representation.
        ArenaValue::UnsignedByte(v) => Some(u64::from(v)),
        ArenaValue::UnsignedShort(v) => Some(u64::from(v)),
        ArenaValue::UnsignedInt(v) => Some(u64::from(v)),
        ArenaValue::UnsignedLong(v) => Some(v),
        _ => None,
    }
}

/// Converts a `usize` element count into an integer `ArenaValue` matching `st`.
///
/// Used when materializing `dfdl:outputValueCalc` values from `fn:count(../<local>)` into the
/// exact integer `DfdlSimpleType` declared on the OVC element.
///
/// # Arguments
/// - `count`: Non-negative sibling occurrence count to encode.
/// - `st`: Target `DfdlSimpleType` of the `dfdl:outputValueCalc` element.
///
/// # Returns
/// `Some(ArenaValue)` when `st` is one of the 8 fixed-width integer types and `count` fits in
/// its range without overflow; `None` if `count` overflows `st` or `st` is not a supported
/// integer type.
///
/// # Edge Cases
/// - `count` values exceeding the signed or unsigned maximum of `st` (e.g. `count > 255` for
///   `DfdlSimpleType::UnsignedByte`, or `count > 127` for `DfdlSimpleType::Byte`) return `None`.
/// - Non-integer `DfdlSimpleType` variants return `None`.
///
/// # Normative References
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
#[inline]
fn usize_to_arena_int(count: usize, st: DfdlSimpleType) -> Option<ArenaValue> {
    match st {
        // Checked conversions ensure counts exceeding target integer bounds fail cleanly.
        DfdlSimpleType::Byte => i8::try_from(count).ok().map(ArenaValue::Byte),
        DfdlSimpleType::Short => i16::try_from(count).ok().map(ArenaValue::Short),
        DfdlSimpleType::Int => i32::try_from(count).ok().map(ArenaValue::Int),
        DfdlSimpleType::Long => i64::try_from(count).ok().map(ArenaValue::Long),
        DfdlSimpleType::UnsignedByte => u8::try_from(count).ok().map(ArenaValue::UnsignedByte),
        DfdlSimpleType::UnsignedShort => u16::try_from(count).ok().map(ArenaValue::UnsignedShort),
        DfdlSimpleType::UnsignedInt => u32::try_from(count).ok().map(ArenaValue::UnsignedInt),
        DfdlSimpleType::UnsignedLong => u64::try_from(count).ok().map(ArenaValue::UnsignedLong),
        _ => None,
    }
}

/// Checks whether an `ArenaValue` has the matching runtime variant and bit/length bounds for
/// `codec`.
///
/// Enforces strict type and bit-width range invariants before writing into the fused
/// `FixedBinarySequencePlan` staging buffer or unbuffered bit writer:
/// - Signed integers must lie within `[-2^(bits-1), 2^(bits-1) - 1]`.
/// - Unsigned integers must lie within `[0, 2^bits - 1]`.
/// - Fixed ASCII strings must be pure ASCII and either match `byte_len` exactly or be shorter
///   when `pad_byte` is configured with a justification other than `TextJustification::None`.
/// - BCD calendars must pair `DateTime`/`Date`/`Time` types with their matching parsed or raw
///   `ArenaValue` representation.
///
/// # Arguments
/// - `codec`: Compiled `FixedBinaryScalarCodec` describing wire width, type, and padding.
/// - `val`: Candidate scalar `ArenaValue` from the arena node.
/// - `bytes_slab`: Shared string/byte slab from `InfosetArena::bytes_slab` for slice lookups.
///
/// # Returns
/// `true` if `val` is valid for encoding by `codec`; `false` otherwise.
///
/// # Edge Cases
/// - Fixed-width integers with `bits >= 64` accept any value of the matching `DfdlSimpleType`.
/// - Strings whose byte span is invalid in `bytes_slab` or contains non-ASCII UTF-8 bytes return
///   `false` even if `slice.len() == byte_len`.
/// - Strings shorter than `byte_len` are rejected when `pad_byte` is `None` or
///   `justification == TextJustification::None`.
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Padding)
#[inline]
fn arena_value_fits_codec(
    codec: &FixedBinaryScalarCodec,
    val: ArenaValue,
    bytes_slab: &[u8],
) -> bool {
    match *codec {
        FixedBinaryScalarCodec::Int {
            simple_type, bits, ..
        } => {
            // Compute exact signed two's-complement range in `i128` to avoid shift overflow at 64 bits.
            let fits_signed = |v: i128| -> bool {
                // Any `i8`..`i64` fits unconditionally when wire width is 64 bits or more.
                if bits >= 64 {
                    return true;
                }
                // Half-range `2^(bits - 1)` defines `[ -half, half - 1 ]`.
                let half = 1i128
                    .checked_shl(u32::from(bits.saturating_sub(1)))
                    .unwrap_or(i128::MAX);
                let min = 0i128.saturating_sub(half);
                let max = half.saturating_sub(1);
                v >= min && v <= max
            };
            // Compute exact unsigned range `[0, 2^bits - 1]` for bit widths below 64.
            let fits_unsigned = |v: u64| -> bool {
                // Any `u8`..`u64` fits unconditionally when wire width is 64 bits or more.
                if bits >= 64 {
                    return true;
                }
                v <= (1u64 << u32::from(bits)).saturating_sub(1)
            };
            // Require exact `DfdlSimpleType` to `ArenaValue` variant alignment.
            match (simple_type, val) {
                (DfdlSimpleType::Byte, ArenaValue::Byte(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::Short, ArenaValue::Short(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::Int, ArenaValue::Int(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::Long, ArenaValue::Long(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v)) => {
                    fits_unsigned(u64::from(v))
                }
                (DfdlSimpleType::UnsignedShort, ArenaValue::UnsignedShort(v)) => {
                    fits_unsigned(u64::from(v))
                }
                (DfdlSimpleType::UnsignedInt, ArenaValue::UnsignedInt(v)) => {
                    fits_unsigned(u64::from(v))
                }
                (DfdlSimpleType::UnsignedLong, ArenaValue::UnsignedLong(v)) => fits_unsigned(v),
                // Reject cross-type coercions or non-integer variants strictly.
                _ => false,
            }
        }
        // IEEE-754 single-precision float requires `ArenaValue::Float`.
        FixedBinaryScalarCodec::Float32 { .. } => matches!(val, ArenaValue::Float(_)),
        // IEEE-754 double-precision float requires `ArenaValue::Double`.
        FixedBinaryScalarCodec::Float64 { .. } => matches!(val, ArenaValue::Double(_)),
        // Binary boolean requires `ArenaValue::Boolean`.
        FixedBinaryScalarCodec::Bool { .. } => matches!(val, ArenaValue::Boolean(_)),
        FixedBinaryScalarCodec::FixedAsciiString {
            byte_len,
            pad_byte,
            justification,
            ..
        } => match val {
            ArenaValue::String(span) => {
                // Resolve string span bounds safely against the arena slab.
                let start = span.offset as usize;
                let end = start.saturating_add(span.len as usize);
                let Some(slice) = bytes_slab.get(start..end) else {
                    return false;
                };
                // Only pure ASCII strings fit single-byte fixed-ASCII encoding; shorter strings
                // require an active pad byte and non-`None` justification.
                slice.is_ascii()
                    && usize::try_from(byte_len).ok().is_some_and(|len| {
                        slice.len() == len
                            || (pad_byte.is_some()
                                && justification != TextJustification::None
                                && slice.len() < len)
                    })
            }
            _ => false,
        },
        // BCD calendar codecs accept either parsed calendar values or raw byte spans per simple type.
        FixedBinaryScalarCodec::BinaryBcdCalendar { simple_type, .. } => matches!(
            (simple_type, val),
            (
                DfdlSimpleType::DateTime,
                ArenaValue::DateTime(_) | ArenaValue::DateTimeRaw(_)
            ) | (
                DfdlSimpleType::Date,
                ArenaValue::Date(_) | ArenaValue::DateRaw(_)
            ) | (
                DfdlSimpleType::Time,
                ArenaValue::Time(_) | ArenaValue::TimeRaw(_)
            )
        ),
    }
}

/// Counts visible non-`Absent` siblings whose local name equals `local` under `parent_id` in
/// `arena`.
///
/// Implements the direct-arena fast path for `fn:count(../<local>)` in `dfdl:outputValueCalc`
/// expressions without building an XPath context. Hidden elements and `ArenaElementState::Absent`
/// placeholders are excluded from the count per DFDL infoset visibility rules.
///
/// # Arguments
/// - `arena`: Populated `InfosetArena` containing the parent and its child chain.
/// - `parent_id`: `ArenaNodeId` of the enclosing parent element (`..`).
/// - `local`: Target element local name to count among direct children.
///
/// # Returns
/// Number of matching visible, present child occurrences (saturating at `usize::MAX`).
///
/// # Edge Cases
/// - Hidden-group helper elements (`child.is_hidden()`) are skipped even if their local name
///   matches `local`.
/// - Nodes marked `ArenaElementState::Absent` do not increment the count.
///
/// # Normative References
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (`fn:count`)
#[inline]
fn count_parent_siblings(arena: &InfosetArena, parent_id: ArenaNodeId, local: &str) -> usize {
    let mut n: usize = 0;
    // Traverse linked children of `parent_id` without allocating a child vector.
    for (_, child) in arena.children(parent_id) {
        // Exclude hidden-group nodes and absent occurrences from infoset `fn:count`.
        if !child.is_hidden()
            && child.name.local_name == local
            && !matches!(child.state, ArenaElementState::Absent)
        {
            n = n.saturating_add(1);
        }
    }
    n
}

/// Mutable validation diagnostic collector borrowed when `ValidationMode != Off`.
///
/// Kept behind `Option<DirectArenaUnparseValidation<'v>>` inside `DirectArenaUnparser` so
/// stateless fast-path callers (`unparse_arena` / `ValidationMode::Off`) pay zero collector
/// overhead and never materialize `DfdlValue` instances.
///
/// # Invariants
/// - `errors` and `dropped` borrow the caller's `UnparserEngine` diagnostic storage for the
///   duration of a single `unparse_arena_with_diagnostics` invocation.
///
/// # Normative References
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
struct DirectArenaUnparseValidation<'v> {
    /// Diagnostic list accumulating non-fatal validation errors across unparsed scalars.
    errors: &'v mut Vec<DFDLError>,
    /// Counter tracking diagnostics dropped when the diagnostic buffer reaches capacity.
    dropped: &'v mut usize,
}

/// Lightweight, stack-only direct arena unparser (~40 B, zero `UndoMap`/`BTreeMap`/`RefCell`/`Vec`).
///
/// Generic over `BS: ByteSink + ?Sized` so `unparse_arena` executes with monomorphized I/O
/// while `UnparserEngine::unparse_arena_with_diagnostics` reuses the exact same runner over
/// `dyn ByteSink`.
///
/// # Type & Lifetime Parameters
/// - `'a`: Lifetime of the borrowed `SemanticSchema` and mutable `BitWriter`.
/// - `'v`: Lifetime of the borrowed validation diagnostic buffers (`'v` is unconstrained when
///   `validation` is `None`).
/// - `BS`: Destination `ByteSink` implementation (`?Sized` to support both static generics and
///   `dyn ByteSink`).
///
/// # Invariants
/// - `core::mem::size_of::<DirectArenaUnparser<'_, '_, VecByteSink>>() <= 64` (verified by unit
///   tests) so recursive complex-element descent stays compact on the call stack.
struct DirectArenaUnparser<'a, 'v, BS: ByteSink + ?Sized> {
    /// Immutable lowered Semantic IR schema guiding traversal, framing, and codecs.
    schema: &'a SemanticSchema,
    /// Borrowed bit-level output stream receiving encoded wire bits and bytes.
    writer: &'a mut BitWriter<BS>,
    /// Forces member-by-member execution instead of `FixedBinarySequencePlan` fusion when `true`.
    force_general_exec: bool,
    /// Counter incremented for each sequence executed via `FixedBinarySequencePlan`.
    fused_sequence_hits: usize,
    /// Optional validation collector (`None` on fast `ValidationMode::Off` stateless runs).
    validation: Option<DirectArenaUnparseValidation<'v>>,
}

/// Unparses directly from a populated [`InfosetArena`] into `writer` without constructing a full
/// [`UnparserEngine`] when the schema supports direct arena unparsing.
///
/// Executes with validation disabled (`ValidationMode::Off`) and static monomorphized I/O over
/// `BitWriter<BS>`, performing zero steady-state heap allocations when paired with a reused
/// [`VecByteSink`](dfdl_core::io::VecByteSink) or [`FixedSliceByteSink`](dfdl_core::io::FixedSliceByteSink).
/// Ineligible schemas automatically delegate to [`UnparserEngine::unparse_arena`].
///
/// # Arguments
/// - `schema`: Compiled schema (`&SemanticSchema` or wrapper implementing `AsRef<SemanticSchema>`).
/// - `writer`: Mutable [`BitWriter`] receiving encoded wire bits.
/// - `arena`: Populated source [`InfosetArena`] containing a valid root element.
///
/// # Returns
/// `Ok(())` after flushing `writer` once the entire root element has been unparsed.
///
/// # Errors
/// Returns `DFDLErrorKind::Unparse` if `arena` is empty, the root element name mismatches, an
/// expected occurrence is missing or out of range, or a scalar/BCD/length constraint fails;
/// returns `DFDLErrorKind::SchemaDefinition` on bit-order alignment violations or missing schema
/// nodes; returns any underlying sink I/O error on flush or write.
///
/// # Invariants
/// - `writer` must already be positioned and configured consistently with the schema root's
///   initial `bitOrder`/`byteOrder`; any subsequent term-level `bitOrder` transition requires
///   byte alignment.
/// - Calls `writer.flush()` on success so any buffered sub-byte bits are committed to the sink.
///
/// # Normative References
/// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`byteOrder`)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`bitOrder`)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
pub fn unparse_arena<BS: ByteSink, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    writer: &mut BitWriter<BS>,
    arena: &InfosetArena,
) -> DFDLResult<()> {
    let schema = schema.as_ref();
    // Delegate schemas outside the direct-arena subset up-front to the general engine.
    if !schema_supports_direct_arena_unparse(schema) {
        let mut engine = UnparserEngine::new(schema, writer);
        return engine.unparse_arena(arena);
    }

    // Reject empty arenas strictly rather than writing an empty bitstream.
    let Some(root_arena_id) = arena.root() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: InfosetArena is empty (no root element)",
        ));
    };
    // Resolve compiled root element ID before entering recursive unparse traversal.
    let root_term_id = schema.root_element_id();
    // Construct the stack-only runner with validation disabled (`None`).
    let mut runner = DirectArenaUnparser {
        schema,
        writer,
        force_general_exec: false,
        fused_sequence_hits: 0,
        validation: None,
    };
    // Traverse and encode root element tree in-place from `arena`.
    runner.arena_unparse_root(root_term_id, arena, root_arena_id)?;
    // Flush any remaining sub-byte partial octet in `BitWriter` to the underlying sink.
    runner.writer.flush()
}

impl<'a> UnparserEngine<'a> {
    /// Unparses directly from a reusable [`InfosetArena`], returning validation diagnostics.
    ///
    /// For schemas passing `schema_supports_direct_arena_unparse`, runs `DirectArenaUnparser`
    /// in-place over `self.writer` with zero intermediate `InfosetDocument` allocation, collecting
    /// validation errors only when `self.validation_mode != ValidationMode::Off` and
    /// `suppress_stop_value_side_effects` is `false`. For ineligible schemas, materializes an
    /// `InfosetDocument` via `arena.to_document()` and delegates to a temporary sub-engine
    /// writing into a `VecByteSink` before copying bytes into `self.writer`.
    ///
    /// # Arguments
    /// - `arena`: Populated `InfosetArena` containing the root infoset tree to serialize.
    ///
    /// # Returns
    /// `Ok(Vec<DFDLError>)` containing accumulated validation diagnostics when
    /// `ValidationMode != Off`, or an empty `Vec` when validation is `Off`.
    ///
    /// # Errors
    /// Returns any fatal unparse, type mismatch, BCD, frame overflow, schema definition, or
    /// missing-element error; ineligible schemas also propagate `InfosetArena::to_document` errors.
    ///
    /// # State & Telemetry
    /// - Clears `self.validation_errors` and `self.validation_errors_dropped` on entry.
    /// - Accumulates `fused_sequence_hits` (and `fused_sequence_fallbacks` / `warnings` when
    ///   delegating to the general engine).
    /// - Preserves `self.active_variable_map` across sub-engine delegation without cloning.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)
    pub fn unparse_arena_with_diagnostics(
        &mut self,
        arena: &InfosetArena,
    ) -> DFDLResult<Vec<DFDLError>> {
        // Reset diagnostic state from any prior run on this engine instance.
        self.validation_errors.clear();
        self.validation_errors_dropped = 0;

        // Delegate non-eligible schemas (e.g., delimited text, variables, complex OVC) up-front.
        if !schema_supports_direct_arena_unparse(self.schema) {
            // Materialize full `InfosetDocument` tree only when direct arena unparsing is unsupported.
            let doc = arena.to_document()?;
            // Stage sub-engine output in a temporary sink so `self.writer` is mutably free.
            let mut buf_sink = dfdl_core::io::VecByteSink::new();
            let bit_order = self.writer.bit_order();
            let byte_order = self.writer.byte_order();
            let val_errs = {
                // Mirror configuration, registries, and active variable state onto the sub-engine.
                let mut sub_writer = dfdl_core::io::BitWriter::new(&mut buf_sink, bit_order, byte_order);
                let mut sub = UnparserEngine::new(self.schema, &mut sub_writer);
                sub.validation_mode = self.validation_mode;
                sub.function_registry = self.function_registry;
                sub.layer_registry = self.layer_registry;
                sub.force_general_exec = self.force_general_exec;
                sub.debug_trace = self.debug_trace;
                // Move variable map without cloning so runtime variable bindings remain preserved.
                sub.active_variable_map = self.active_variable_map.take();
                let res = sub.unparse_document_with_diagnostics(&doc);
                // Restore variable map and merge telemetry/warnings even before propagating errors.
                self.active_variable_map = sub.active_variable_map.take();
                self.validation_errors_dropped = self
                    .validation_errors_dropped
                    .saturating_add(sub.validation_errors_dropped);
                self.warnings.extend(core::mem::take(&mut sub.warnings));
                self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(sub.fused_sequence_hits);
                self.fused_sequence_fallbacks = self
                    .fused_sequence_fallbacks
                    .saturating_add(sub.fused_sequence_fallbacks);
                let (_, errs) = res?;
                errs
            };
            // Transfer encoded bytes from temporary sink into the caller's writer and flush.
            self.writer.write_bytes(buf_sink.as_slice())?;
            self.writer.flush()?;
            return Ok(val_errs);
        }

        // Reject empty arenas on the direct-eligible path without fallback.
        let Some(root_arena_id) = arena.root() else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: InfosetArena is empty (no root element)",
            ));
        };
        let root_term_id = self.schema.root_element_id();
        // Borrow validation buffers only when active validation is enabled and not suppressed.
        let validation = if self.validation_mode != ValidationMode::Off
            && !self.suppress_stop_value_side_effects
        {
            Some(DirectArenaUnparseValidation {
                errors: &mut self.validation_errors,
                dropped: &mut self.validation_errors_dropped,
            })
        } else {
            None
        };
        // Execute stack-only runner in a limited scope so `self.writer` borrow ends before flush.
        let unparse_res = {
            let mut runner = DirectArenaUnparser {
                schema: self.schema,
                writer: self.writer,
                force_general_exec: self.force_general_exec,
                fused_sequence_hits: 0,
                validation,
            };
            let res = runner.arena_unparse_root(root_term_id, arena, root_arena_id);
            // Roll fused-sequence telemetry back into the parent engine before checking `res`.
            self.fused_sequence_hits = self
                .fused_sequence_hits
                .saturating_add(runner.fused_sequence_hits);
            res
        };
        unparse_res?;
        // Flush any final partial octet buffered in `self.writer` after root completion.
        self.writer.flush()?;

        // Drain collected validation diagnostics if validation was active; otherwise return empty.
        if self.validation_mode != ValidationMode::Off {
            Ok(core::mem::take(&mut self.validation_errors))
        } else {
            Ok(Vec::new())
        }
    }

    /// Unparses directly from a reusable [`InfosetArena`], failing on the first validation
    /// error when [`ValidationMode`] is `Limited` or `Full`.
    ///
    /// Wraps [`UnparserEngine::unparse_arena_with_diagnostics`] and converts the first collected
    /// validation diagnostic (if any) into `Err`.
    ///
    /// # Arguments
    /// - `arena`: Populated `InfosetArena` containing the root infoset tree to serialize.
    ///
    /// # Returns
    /// `Ok(())` when unparsing succeeds with zero validation diagnostics.
    ///
    /// # Errors
    /// Propagates any fatal unparse error or the first validation error reported when
    /// `ValidationMode != Off`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
    pub fn unparse_arena(&mut self, arena: &InfosetArena) -> DFDLResult<()> {
        let mut errs = self.unparse_arena_with_diagnostics(arena)?;
        // Fail fast on the first collected validation diagnostic while preserving error order.
        if !errs.is_empty() {
            return Err(errs.remove(0));
        }
        Ok(())
    }
}

impl<'a, 'v, BS: ByteSink + ?Sized> DirectArenaUnparser<'a, 'v, BS> {
    /// Validates byte-boundary alignment before switching `writer`'s `dfdl:bitOrder` (§11.3, §11.4).
    ///
    /// Per DFDL 1.0, changing `dfdl:bitOrder` is only permitted when the current bitstream bit
    /// offset is a multiple of 8 (`bit_pos % 8 == 0`); otherwise a `SchemaDefinition` error with
    /// `DFDLErrorCode::NotByteAligned` is raised.
    ///
    /// # Arguments
    /// - `target`: Desired `BitOrder` (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    ///
    /// # Returns
    /// `Ok(())` when `writer` already uses `target` or was byte-aligned before switching.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if switching bit order mid-byte.
    ///
    /// # Edge Cases
    /// - No-op when `self.writer.bit_order() == target`, even if currently mid-byte.
    /// - Switching `BitOrder` while `position().0 % 8 != 0` fails with `NotByteAligned`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`byteOrder`)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`bitOrder`)
    #[inline]
    fn ensure_bit_order(&mut self, target: BitOrder) -> DFDLResult<()> {
        if self.writer.bit_order() != target {
            // Enforce byte-boundary alignment before altering `BitWriter` bit ordering.
            dfdl_core::kernel::shared::framing::check_bit_order_byte_boundary(
                self.writer.position().0,
            )?;
            self.writer.set_bit_order(target);
        }
        Ok(())
    }

    /// Writes a multi-bit binary integer using canonical byte swapping when requested.
    ///
    /// When `needs_byte_swap` is `true`, delegates to `order_integer_bytes_unparse` with
    /// `ByteOrder::LittleEndian` so multi-byte octets (and partial leading/trailing bits) are
    /// reordered for wire emission prior to `BitWriter::write_bits`.
    ///
    /// # Arguments
    /// - `raw_u64`: Two's-complement or unsigned integer bits right-aligned in `u64`.
    /// - `bits`: Field width in bits (`1..=64`).
    /// - `needs_byte_swap`: Whether byte order relative to `bit_order` requires swapping.
    ///
    /// # Returns
    /// `Ok(())` once `bits` have been written to `self.writer`.
    ///
    /// # Errors
    /// Propagates any `BitWriter::write_bits` I/O or bit-width error.
    ///
    /// # Edge Cases
    /// - Supports both byte-multiple widths (`16`, `24`, `32`, `64`) and unaligned sub-64-bit
    ///   widths where `order_integer_bytes_unparse` preserves trailing partial bits.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`byteOrder`)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integers)
    #[inline]
    fn write_ordered_binary_int(
        &mut self,
        raw_u64: u64,
        bits: usize,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        // Reorder bytes only when wire byte order differs from host-order bit staging.
        let val_u64 = if needs_byte_swap {
            dfdl_core::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
        } else {
            raw_u64
        };
        self.writer.write_bits(val_u64, bits)
    }

    /// Records facet and `@fixed` validation diagnostics for an `ArenaValue` when validation is
    /// enabled.
    ///
    /// Short-circuits immediately with zero allocation when `self.validation` is `None` or when
    /// `term.id` has neither facet nor `@fixed` constraints in its precomputed `ValidationPlan`.
    /// Otherwise materializes a transient `DfdlValue` from `av` to evaluate XSD facets and
    /// `@fixed` equality, appending any errors into `val_state.errors`.
    ///
    /// # Arguments
    /// - `term`: Schema `SemanticTerm` owning any facet or `@fixed` constraints.
    /// - `arena`: Borrowed `InfosetArena` used to materialize string/bytes spans when needed.
    /// - `av`: Scalar `ArenaValue` being unparsed.
    /// - `elem_name`: Element `QName` reported in emitted validation diagnostics.
    ///
    /// # Preconditions & Edge Cases
    /// - `term.id` is checked against `self.schema.validation_plan(term.id)`; terms without
    ///   facets, `string_as_xml`, or `@fixed` constraints incur zero `DfdlValue` allocation.
    /// - If the engine's diagnostic capacity is exceeded, `push_facet_validation_errors` or
    ///   `push_fixed_value_validation_error` drops excess diagnostics and increments
    ///   `val_state.dropped`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation)
    fn validate_unparse_scalar(
        &mut self,
        term: &SemanticTerm,
        arena: &InfosetArena,
        av: &ArenaValue,
        elem_name: &QName,
    ) {
        // Skip immediately on `ValidationMode::Off` runs.
        let Some(ref mut val_state) = self.validation else {
            return;
        };
        // Skip terms without any compiled validation plan.
        let Some(vplan) = self.schema.validation_plan(term.id) else {
            return;
        };
        // `string_as_xml` triggers XML schema string checks alongside explicit facets.
        let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
        let check_fixed = vplan.has_fixed_constraint;
        if !check_facets && !check_fixed {
            return;
        }
        // Materialize `DfdlValue` lazily only for terms with active validation rules.
        let val = arena.to_dfdl_value(av);
        if check_facets {
            // Evaluate XSD pattern, enumeration, length, and range facets; account for dropped errors.
            let dropped = self.schema.push_facet_validation_errors(
                term,
                &val,
                elem_name,
                None,
                val_state.errors,
            );
            *val_state.dropped = val_state.dropped.saturating_add(dropped);
        }
        if check_fixed {
            // Validate `@fixed` value equality when the term carries a simple type.
            if let Some(st) = term.simple_type() {
                if !self.schema.push_fixed_value_validation_error(
                    term,
                    &val,
                    st,
                    elem_name,
                    None,
                    val_state.errors,
                ) {
                    // Increment dropped counter when diagnostic storage rejects the fixed-value error.
                    *val_state.dropped = val_state.dropped.saturating_add(1);
                }
            }
        }
    }

    /// Aligns the bitstream writer forward to a multiple of `align_bits` using `fill_byte`.
    ///
    /// Performs no write when `align_bits <= 1` or when `self.writer.position().0` is already an
    /// exact multiple of `align_bits`. Otherwise pads `align_bits - (pos % align_bits)` bits via
    /// `write_fill_padding`.
    ///
    /// # Arguments
    /// - `align_bits`: Required alignment modulus in bits (e.g., `1`, `8`, `16`, `32`).
    /// - `fill_byte`: `dfdl:fillByte` octet used to fill alignment padding bits.
    ///
    /// # Returns
    /// `Ok(())` once `self.writer` is aligned to `align_bits`.
    ///
    /// # Errors
    /// Propagates any `BitWriter` I/O error from `write_fill_padding`.
    ///
    /// # Edge Cases
    /// - `align_bits <= 1` and already-aligned positions emit zero bits.
    /// - Uses `checked_rem` so an unexpected `align_bits == 0` degenerates safely to `rem = 0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `fillByte`)
    #[inline]
    fn arena_align_writer(&mut self, align_bits: usize, fill_byte: u8) -> DFDLResult<()> {
        // 1-bit alignment (and degenerate 0-bit values) requires no padding.
        if align_bits > 1 {
            let pos = self.writer.position().0;
            let rem = pos.checked_rem(align_bits).unwrap_or(0);
            // Emit fill bits only when current position is not already aligned.
            if rem != 0 {
                // Pad only the remaining bits required to reach the next `align_bits` boundary.
                let pad_bits = align_bits.saturating_sub(rem);
                write_fill_padding(self.writer, u64::from(fill_byte), pad_bits)?;
            }
        }
        Ok(())
    }

    /// Emits a static ASCII literal initiator configured on `term`.
    ///
    /// Direct-arena eligibility guarantees that any initiator on an eligible term is a static
    /// ASCII byte slice via `static_ascii_initiator`. An empty slice emits nothing; `None`
    /// indicates a compiler/eligibility invariant breach and returns `InternalInvariant`.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` whose initiator framing property is emitted.
    ///
    /// # Returns
    /// `Ok(())` after writing any non-empty initiator bytes.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` if a non-static initiator reaches this path,
    /// or propagates any `BitWriter::write_bytes` error.
    ///
    /// # Edge Cases
    /// - Elements with no `dfdl:initiator` return `Some(&[])`, emitting zero bytes.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiators)
    #[inline]
    fn arena_write_initiator(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        // Resolve compiled static ASCII initiator bytes (`Some(&[])` when no initiator is set).
        let Some(lit) = static_ascii_initiator(self.schema, term) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Non-static initiator encountered on direct arena unparse path",
            ));
        };
        // Skip zero-byte writes when the element has no initiator.
        if !lit.is_empty() {
            self.writer.write_bytes(lit)?;
        }
        Ok(())
    }

    /// Unparses the root complex or simple element node (`root_arena_id`).
    ///
    /// Verifies that `term_id` resolves in `self.schema`, `root_arena_id` resolves in `arena`,
    /// and the root element `QName` matches `term.name` before dispatching to
    /// `arena_unparse_one_complex` or `arena_unparse_one_simple`.
    ///
    /// # Arguments
    /// - `term_id`: Root element `NodeId` from `SemanticSchema::root_element_id`.
    /// - `arena`: Populated `InfosetArena` containing the root node.
    /// - `root_arena_id`: `ArenaNodeId` of the root element in `arena`.
    ///
    /// # Returns
    /// `Ok(())` once the root element and all its descendants are written to `self.writer`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if `term_id` is missing or is not an element
    /// term, or `DFDLErrorKind::Unparse` if `root_arena_id` is missing, its name mismatches, or
    /// any descendant fails to unparse.
    ///
    /// # Edge Cases
    /// - Supports both complex root elements and standalone simple root elements (`parent_id = None`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)
    fn arena_unparse_root(
        &mut self,
        term_id: NodeId,
        arena: &InfosetArena,
        root_arena_id: ArenaNodeId,
    ) -> DFDLResult<()> {
        // Resolve root element term definition from the compiled semantic schema.
        let Some(term) = self.schema.semantic_term(term_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Root term NodeId missing from schema",
            ));
        };
        // Resolve root `ArenaNode` corresponding to `arena.root()`.
        let Some(root_node) = arena.node(root_arena_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: Root node missing from InfosetArena",
            ));
        };
        // Reject root element QName mismatches strictly rather than emitting corrupt output.
        if root_node.name != term.name {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected root element '{}', found '{}'",
                    term.name.local_name, root_node.name.local_name
                ),
            ));
        }
        match &term.kind {
            // Root element with a complex type (sequence or choice child model group).
            SemanticTermKind::ComplexElement { child_id, .. } => {
                self.arena_unparse_one_complex(term, *child_id, arena, root_arena_id, root_node)
            }
            // Root element with a standalone simple type (no parent node).
            SemanticTermKind::SimpleElement {
                simple_type, codec, ..
            } => self.arena_unparse_one_simple(
                term,
                *simple_type,
                codec,
                arena,
                None,
                root_node,
            ),
            // Non-element terms cannot serve as the schema root.
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema root term must be an element",
            )),
        }
    }

    /// Dispatches one schema term inside `parent_id` while advancing `cursor`.
    ///
    /// Handles all five `SemanticTermKind` variants:
    /// - `SimpleElement`: delegates to `arena_unparse_simple_member` (handles OVC and occurrence loops).
    /// - `ComplexElement`: delegates to `arena_unparse_complex_member`.
    /// - `Sequence`: applies bit-order and alignment framing, executes `FixedBinarySequencePlan`
    ///   when present and `force_general_exec` is `false`, or iterates `seq.members` sequentially.
    /// - `Choice`: applies bit-order and alignment framing, peeks the next child in `cursor` to
    ///   select the matching choice branch by `QName` (resolving ambiguous matches to `first_branch`),
    ///   and recurses into that branch.
    /// - `GroupRef`: applies bit-order and alignment framing, then recurses into `gr.ultimate_target`.
    ///
    /// # Arguments
    /// - `term_id`: `NodeId` of the `SemanticTerm` to unparse.
    /// - `arena`: Borrowed `InfosetArena` holding child nodes.
    /// - `parent_id`: `ArenaNodeId` of the enclosing complex element (used for `../<local>` lookups).
    /// - `cursor`: Mutable `ArenaChildCursor` iterating children of `parent_id`.
    ///
    /// # Returns
    /// `Ok(())` once `term_id` and its matched occurrences have been written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if `term_id` is absent from `self.schema`,
    /// `DFDLErrorKind::Unparse` if a choice has no remaining child or sees an unexpected element,
    /// or propagates errors from child terms and framing operations.
    ///
    /// # Edge Cases
    /// - Ambiguous choice branch names (`ChoiceUnparseMatch::Ambiguous`) resolve deterministically
    ///   to `first_branch` in schema declaration order, matching `UnparserEngine` behavior.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    fn arena_unparse_term(
        &mut self,
        term_id: NodeId,
        arena: &InfosetArena,
        parent_id: ArenaNodeId,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        let Some(term) = self.schema.semantic_term(term_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term NodeId missing from compiled schema",
            ));
        };

        match &term.kind {
            // Unparse scalar element (single, fixed array, expression array, or OVC).
            SemanticTermKind::SimpleElement {
                simple_type,
                codec,
                occurrence,
                ..
            } => self.arena_unparse_simple_member(
                term,
                *simple_type,
                codec,
                occurrence,
                arena,
                parent_id,
                cursor,
            ),
            // Unparse complex element (single or array of nested elements).
            SemanticTermKind::ComplexElement {
                child_id,
                occurrence,
                ..
            } => self.arena_unparse_complex_member(
                term, *child_id, occurrence, arena, parent_id, cursor,
            ),
            SemanticTermKind::Sequence(seq) => {
                // Apply sequence-level bit-order and alignment before entering fused or general loop.
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
                // Prefer fused `FixedBinarySequencePlan` unless general execution is forced for testing.
                if !self.force_general_exec {
                    if let Some(ref fb) = seq.fixed_binary {
                        return self.arena_unparse_fixed_binary_seq(fb, arena, cursor);
                    }
                }
                // General member-by-member traversal across the sequence's child terms.
                for mp in &seq.members {
                    self.arena_unparse_term(mp.member_id, arena, parent_id, cursor)?;
                }
                Ok(())
            }
            SemanticTermKind::Choice(ch) => {
                // Apply choice-level framing, then discriminate branch from the next child QName.
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
                // Peek next child in `parent_id` without consuming so the selected branch unparses it.
                let Some((_, child)) = cursor.peek(arena) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Choice expected element occurrence in InfosetArena",
                    ));
                };
                // Resolve branch by element `QName`; ambiguous element names deterministically pick the first.
                let branch_id = match ch.select_unparse_branch(&child.name) {
                    Some(ChoiceUnparseMatch::Unique(id)) => id,
                    Some(ChoiceUnparseMatch::Ambiguous { first_branch }) => first_branch,
                    None => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Choice found unexpected element '{}'",
                                child.name.local_name
                            ),
                        ));
                    }
                };
                self.arena_unparse_term(branch_id, arena, parent_id, cursor)
            }
            SemanticTermKind::GroupRef(gr) => {
                // Apply group-reference framing before delegating to the resolved group target.
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
                self.arena_unparse_term(gr.ultimate_target, arena, parent_id, cursor)
            }
        }
    }

    /// Unparses one materialized complex element node (`elem_id`).
    ///
    /// Checks `elem_node.name == term.name`, applies element-level `bitOrder`, `alignment`, and
    /// static ASCII initiator framing, then creates a fresh `ArenaChildCursor` over `elem_id`'s
    /// children and unparses its model group (`child_id`). After the model group completes,
    /// verifies that no unconsumed trailing children remain and enforces
    /// `ContentBoundary::FixedBits(exp_bits)` by erroring on overflow or padding short content
    /// with `term.framing.fill_byte`.
    ///
    /// # Arguments
    /// - `term`: Complex element `SemanticTerm`.
    /// - `child_id`: Model-group `NodeId` (`Sequence` or `Choice`) inside the complex type.
    /// - `arena`: Borrowed `InfosetArena` containing `elem_id` and its descendants.
    /// - `elem_id`: `ArenaNodeId` of the complex element instance being unparsed.
    /// - `elem_node`: Borrowed `ArenaNode` corresponding to `elem_id`.
    ///
    /// # Returns
    /// `Ok(())` once the complex element and any explicit fixed-length fill padding are written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if `elem_node.name` mismatches, trailing unconsumed
    /// children remain in `elem_id`, or written content bits exceed `ContentBoundary::FixedBits`.
    ///
    /// # Invariants
    /// - `start_bit` is captured *after* element-level alignment and initiator bytes so
    ///   `ContentBoundary::FixedBits(exp_bits)` measures only complex content bits.
    /// - `inner_cursor` must reach `ARENA_NONE` at the end of `child_id`; any unconsumed child
    ///   node fails strictly rather than being silently ignored.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit Length)
    fn arena_unparse_one_complex(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        arena: &InfosetArena,
        elem_id: ArenaNodeId,
        elem_node: &ArenaNode,
    ) -> DFDLResult<()> {
        // Guard against structural mismatch between expected complex term and arena child node.
        if elem_node.name != term.name {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected element '{}', found '{}'",
                    term.name.local_name, elem_node.name.local_name
                ),
            ));
        }
        // Apply complex-element framing (bitOrder, alignment, initiator) before recording content start.
        self.ensure_bit_order(term.framing.bit_order)?;
        self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
        self.arena_write_initiator(term)?;

        // Track content start bit offset (excluding initiator) for `FixedBits` length enforcement.
        let start_bit = self.writer.position().0;
        let mut inner_cursor = ArenaChildCursor::of_parent(arena, elem_id);
        self.arena_unparse_term(child_id, arena, elem_id, &mut inner_cursor)?;

        // Reject extra children not consumed by the complex type's model group.
        if inner_cursor.peek(arena).is_some() {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Unconsumed trailing children in complex element '{}'",
                    term.name.local_name
                ),
            ));
        }

        // Enforce `dfdl:lengthKind="explicit"` bit budget: reject overflow, fill short frames.
        if let ContentBoundary::FixedBits(exp_bits) = term.framing.content_boundary {
            let written = self.writer.position().0.saturating_sub(start_bit);
            // Complex elements cannot truncate excess serialized content bits.
            if written > exp_bits {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Complex element '{}' wrote {} bits exceeding explicit length {} bits",
                        term.name.local_name, written, exp_bits
                    ),
                ));
            }
            // Pad unused trailing bits of explicit-length complex frames with `fillByte`.
            if written < exp_bits {
                let pad_bits = exp_bits.saturating_sub(written);
                write_fill_padding(self.writer, u64::from(term.framing.fill_byte), pad_bits)?;
            }
        }
        Ok(())
    }

    /// Unparses consecutive occurrences of a complex element under `parent_id`.
    ///
    /// Resolves the target occurrence rule from `occ.occurs_count_kind`:
    /// - `Fixed`: requires exact count `occ.max_occurs`.
    /// - `Implicit`: requires exact count when `min_occurs == max_occurs`, or consumes up to
    ///   `max_occurs` (unbounded when `None`) while checking `>= min_occurs`.
    /// - `Expression`: requires 1 if `occ.is_scalar`, `occurs_count_constant` if folded, or the
    ///   sibling integer value `../<local>` resolved via `arena_resolve_sibling_count_value`.
    ///
    /// Consumes matching consecutive nodes from `cursor`; encountering an `ArenaElementState::Absent`
    /// node consumes the sentinel and stops the occurrence loop cleanly.
    ///
    /// # Arguments
    /// - `term`: Complex element `SemanticTerm`.
    /// - `child_id`: Model-group `NodeId` of the complex element.
    /// - `occ`: Compiled `OccurrencePlan` governing cardinality and `occursCountKind`.
    /// - `arena`: Borrowed `InfosetArena`.
    /// - `parent_id`: Enclosing parent `ArenaNodeId` for `../<local>` count expressions.
    /// - `cursor`: Mutable `ArenaChildCursor` scanning `parent_id`'s child stream.
    ///
    /// # Returns
    /// `Ok(())` once the expected number of complex occurrences have been unparsed.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::InternalInvariant` for unsupported `OccursCountKind` or `occursCount`
    /// ASTs, or `DFDLErrorKind::Unparse` if fewer or more than the required occurrences exist.
    ///
    /// # Edge Cases
    /// - When `cnode.state` is `ArenaElementState::Absent`, the placeholder node is consumed and
    ///   occurrence scanning stops immediately; subsequent `fixed_target` / `min_occurs` checks
    ///   still enforce schema cardinality bounds.
    /// - For `OccursCountKind::Expression`, dynamic `occursCount` ASTs are restricted to relative
    ///   `../<local>` sibling references resolved in `arena_resolve_sibling_count_value`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    fn arena_unparse_complex_member(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        occ: &OccurrencePlan,
        arena: &InfosetArena,
        parent_id: ArenaNodeId,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        // Determine whether an exact target occurrence count is mandated (`Some(req)`) or bounded (`None`).
        let fixed_target = match occ.occurs_count_kind {
            // `occursCountKind="fixed"` always demands `max_occurs` occurrences.
            OccursCountKind::Fixed => occ.max_occurs,
            OccursCountKind::Implicit => {
                // Treat implicit arrays with `minOccurs == maxOccurs` as fixed-count; otherwise
                // unparse all consecutive matching nodes up to `max_occurs`.
                if occ.max_occurs.is_some_and(|m| occ.min_occurs == m) {
                    occ.max_occurs
                } else {
                    None
                }
            }
            OccursCountKind::Expression => {
                if occ.is_scalar {
                    // Scalar element (`minOccurs=1, maxOccurs=1`) always expects 1 occurrence.
                    Some(1)
                } else if let Some(c) = occ.occurs_count_constant {
                    // Use statically constant-folded `occursCount` expression when available.
                    Some(c)
                } else {
                    // Extract sibling `../<local>` count field and resolve its value from `arena`.
                    let local = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::OccursCount)
                        .and_then(extract_parent_sibling_local)
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Unsupported occursCount AST in direct arena unparser",
                            )
                        })?;
                    let cnt = arena_resolve_sibling_count_value(arena, parent_id, local)?;
                    Some(cnt)
                }
            }
            // Parsed/stopValue occurrence kinds are excluded by `schema_supports_direct_arena_unparse`.
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Unsupported OccursCountKind on complex direct arena unparse",
                ));
            }
        };

        let mut unparsed: usize = 0;
        let max_limit = fixed_target.or(occ.max_occurs).unwrap_or(usize::MAX);
        // Consume consecutive matching complex siblings up to `max_limit`.
        while unparsed < max_limit {
            let Some((cid, cnode)) = cursor.peek(arena) else {
                // End of parent's child list stops the occurrence scan.
                break;
            };
            // Stop once the next sibling belongs to a subsequent member in the sequence.
            if cnode.name != term.name {
                break;
            }
            // Consume and terminate on an explicit `Absent` placeholder.
            if matches!(cnode.state, ArenaElementState::Absent) {
                let _ = cursor.take(arena);
                break;
            }
            let _ = cursor.take(arena);
            self.arena_unparse_one_complex(term, child_id, arena, cid, cnode)?;
            unparsed = unparsed.saturating_add(1);
        }

        // Verify exact count when fixed/expression-driven, or minimum bound for variable implicit arrays.
        if let Some(req) = fixed_target {
            if unparsed != req {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Element '{}' expected {} occurrences, found {}",
                        term.name.local_name, req, unparsed
                    ),
                ));
            }
        } else if unparsed < occ.min_occurs {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Element '{}' expected at least {} occurrences, found {}",
                    term.name.local_name, occ.min_occurs, unparsed
                ),
            ));
        }
        Ok(())
    }

    /// Unparses one or more occurrences of a standalone simple element member.
    ///
    /// Handles two distinct modes:
    /// 1. **`dfdl:outputValueCalc` (`fn:count(../<local>)`)**: Counts matching visible non-`Absent`
    ///    siblings under `parent_id`, converts the count to `simple_type`, optionally consumes an
    ///    existing placeholder node at `cursor` if its name matches `term.name`, and writes the
    ///    computed scalar without requiring an input node in `arena`.
    /// 2. **Standard simple scalar/array**: Resolves `target_count` from `occ` (`Fixed`, `Implicit`,
    ///    or `Expression`) and consumes exactly `target_count` consecutive nodes from `cursor`.
    ///
    /// # Arguments
    /// - `term`: Simple element `SemanticTerm`.
    /// - `simple_type`: Resolved `DfdlSimpleType` of the element.
    /// - `codec`: Compiled `PhysicalCodecPlan` used to encode each scalar occurrence.
    /// - `occ`: Compiled `OccurrencePlan` governing cardinality.
    /// - `arena`: Borrowed `InfosetArena`.
    /// - `parent_id`: Enclosing parent `ArenaNodeId` for OVC and `occursCount` sibling lookups.
    /// - `cursor`: Mutable `ArenaChildCursor` advancing over `parent_id`'s child nodes.
    ///
    /// # Returns
    /// `Ok(())` once the OVC element or all `target_count` simple occurrences are written.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if an `fn:count` result overflows `simple_type` or an
    /// expected occurrence is missing/mismatched; returns `DFDLErrorKind::InternalInvariant` for
    /// unsupported `OccursCountKind` or `occursCount` ASTs.
    ///
    /// # Edge Cases
    /// - When an `outputValueCalc` element has a pre-populated node at `cursor` (e.g. from a
    ///   parse-then-unparse round-trip), it is consumed and overwritten by the freshly computed
    ///   `fn:count(../<local>)`; hand-constructed unparse arenas that omit the OVC node also work.
    /// - Non-OVC `Fixed` or `Implicit` simple arrays require a statically bounded `max_occurs`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[allow(clippy::too_many_arguments)]
    fn arena_unparse_simple_member(
        &mut self,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
        codec: &PhysicalCodecPlan,
        occ: &OccurrencePlan,
        arena: &InfosetArena,
        parent_id: ArenaNodeId,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        // Check for a supported `dfdl:outputValueCalc="{ fn:count(../<local>) }"` expression first.
        let ovc_local = self
            .schema
            .term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
            .and_then(extract_ovc_count_sibling_local);
        if let Some(local) = ovc_local {
            // Compute `fn:count(../<local>)` directly from `parent_id`'s children in `arena`.
            let counted = count_parent_siblings(arena, parent_id, local);
            let computed = usize_to_arena_int(counted, simple_type).ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: fn:count result out of range for target OVC integer type",
                )
            })?;
            // Consume pre-existing OVC placeholder/parsed node at cursor when present.
            if let Some((_, cnode)) = cursor.peek(arena) {
                if cnode.name == term.name {
                    let _ = cursor.take(arena);
                }
            }
            return self.arena_encode_simple_element_value(term, codec, arena, computed);
        }

        // Resolve exact occurrence count required for non-OVC simple members.
        let target_count = match occ.occurs_count_kind {
            OccursCountKind::Fixed | OccursCountKind::Implicit => {
                if occ.is_scalar {
                    // Single non-array element always writes once.
                    1
                } else {
                    // Direct arena simple arrays require a statically bounded `max_occurs`.
                    occ.max_occurs.ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Unbounded non-expression simple array in direct arena unparser",
                        )
                    })?
                }
            }
            OccursCountKind::Expression => {
                if occ.is_scalar {
                    // Scalar element (`minOccurs=1, maxOccurs=1`) ignores `occursCount`.
                    1
                } else if let Some(c) = occ.occurs_count_constant {
                    // Constant-folded `occursCount` expression.
                    c
                } else {
                    // Dynamic `../<local>` count expression resolved from sibling value in `arena`.
                    let local = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::OccursCount)
                        .and_then(extract_parent_sibling_local)
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Unsupported occursCount AST in direct arena unparser",
                            )
                        })?;
                    arena_resolve_sibling_count_value(arena, parent_id, local)?
                }
            }
            // Parsed/stopValue occurrence kinds are excluded during static eligibility checking.
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Unsupported OccursCountKind on simple direct arena unparse",
                ));
            }
        };

        // Unparse exactly `target_count` consecutive arena nodes matching `term.name`.
        for _ in 0..target_count {
            // Pull next child node from `cursor`; missing nodes fail strictly.
            let Some((_, node)) = cursor.take(arena) else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Missing simple element '{}' in InfosetArena",
                        term.name.local_name
                    ),
                ));
            };
            self.arena_unparse_one_simple(
                term,
                simple_type,
                codec,
                arena,
                Some(parent_id),
                node,
            )?;
        }
        Ok(())
    }

    /// Validates element identity and scalar state, then frames and writes one simple `ArenaNode`.
    ///
    /// Rejects nodes whose `QName` differs from `term.name` or whose `state` is not
    /// `ArenaElementState::Value(av)` (e.g., `Absent`, `Nil`, or `Complex`).
    ///
    /// # Arguments
    /// - `term`: Simple element `SemanticTerm`.
    /// - `_simple_type`: `DfdlSimpleType` (retained for signature symmetry; codec enforces type).
    /// - `codec`: Compiled `PhysicalCodecPlan` for encoding `av`.
    /// - `arena`: Borrowed `InfosetArena`.
    /// - `_parent_id`: Optional enclosing parent `ArenaNodeId`.
    /// - `node`: Borrowed simple `ArenaNode` to validate and encode.
    ///
    /// # Returns
    /// `Ok(())` once `node` is framed and encoded into `self.writer`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if `node.name != term.name` or `node.state` holds no scalar
    /// value, or propagates framing/codec errors.
    ///
    /// # Edge Cases
    /// - `ArenaElementState::Nil`, `Absent`, and `Complex` are rejected with an explicit scalar-
    ///   missing unparse error because direct-arena unparsing targets non-nillable scalars.
    fn arena_unparse_one_simple(
        &mut self,
        term: &SemanticTerm,
        _simple_type: DfdlSimpleType,
        codec: &PhysicalCodecPlan,
        arena: &InfosetArena,
        _parent_id: Option<ArenaNodeId>,
        node: &ArenaNode,
    ) -> DFDLResult<()> {
        // Verify child element name matches the expected schema element.
        if node.name != term.name {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected element '{}', found '{}'",
                    term.name.local_name, node.name.local_name
                ),
            ));
        }
        // Require a materialized scalar `ArenaValue`; reject `Absent`/`Nil`/`Complex`.
        let ArenaElementState::Value(av) = node.state else {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Element '{}' has no scalar value",
                    term.name.local_name
                ),
            ));
        };
        self.arena_encode_simple_element_value(term, codec, arena, av)
    }

    /// Validates (when validation is active), frames, and writes one scalar `ArenaValue`.
    ///
    /// Sequence of operations per DFDL element framing order:
    /// 1. Run facet/`@fixed` validation if `self.validation` is `Some`.
    /// 2. Ensure `term.framing.bit_order` on a byte boundary.
    /// 3. Align to `term.framing.alignment_bits` using `term.framing.fill_byte`.
    /// 4. Enforce extra 8-bit byte alignment for `PhysicalCodecPlan::TextString`.
    /// 5. Emit static ASCII initiator if configured.
    /// 6. Encode `av` via `arena_write_simple_codec`.
    ///
    /// # Arguments
    /// - `term`: Simple element `SemanticTerm`.
    /// - `codec`: Compiled `PhysicalCodecPlan` specifying physical encoding.
    /// - `arena`: Borrowed `InfosetArena` for slab lookups and validation materialization.
    /// - `av`: Scalar `ArenaValue` to validate and write.
    ///
    /// # Returns
    /// `Ok(())` once framing and scalar content bits have been emitted.
    ///
    /// # Errors
    /// Propagates bit-order, alignment, initiator, or codec encoding errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
    fn arena_encode_simple_element_value(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        arena: &InfosetArena,
        av: ArenaValue,
    ) -> DFDLResult<()> {
        // Step 1: validate scalar value before writing any framing or payload bits.
        self.validate_unparse_scalar(term, arena, &av, &term.name);
        // Step 2: verify/switch `dfdl:bitOrder` on a byte boundary.
        self.ensure_bit_order(term.framing.bit_order)?;
        // Step 3: align writer to element's `dfdl:alignment` using `dfdl:fillByte`.
        self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
        // Text strings always begin on an 8-bit byte boundary prior to initiator/characters.
        if matches!(codec, PhysicalCodecPlan::TextString { .. }) {
            self.arena_align_writer(8, term.framing.fill_byte)?;
        }
        // Step 4: write static ASCII initiator bytes, if any.
        self.arena_write_initiator(term)?;
        // Step 5: serialize the scalar value according to its `PhysicalCodecPlan`.
        self.arena_write_simple_codec(term, codec, arena, av)
    }

    /// Encodes one standalone `PhysicalCodecPlan` directly from `ArenaValue` into `self.writer`.
    ///
    /// Supports the subset of codecs permitted by `schema_supports_direct_arena_unparse`:
    /// - `BinaryStandardInt` (with static `byte_order`, aligned fast-slice path for MSBF
    ///   byte-multiple integers up to 64 bits, and sub-byte/swapped bit fallback).
    /// - `BinaryFloat` (32-bit `f32` and 64-bit `f64` IEEE-754 with static `byte_order`).
    /// - `BinaryBoolean` (explicit `true_rep`/`false_rep`, defaults to 32 bits when unspecified).
    /// - `BinaryHex` (fixed explicit byte length `bits / 8`).
    /// - `TextString` (fixed bit length `bits / 8`, direct ASCII fast path or padded via stack
    ///   `[u8; 64]` / heap fallback for strings exceeding 64 bytes).
    /// - `BinaryCalendar` with `BinaryCalendarRep::Bcd` (up to 8-byte stack BCD buffer).
    ///
    /// # Arguments
    /// - `term`: Simple element `SemanticTerm` (used to look up text format and calendar plans).
    /// - `codec`: Compiled `PhysicalCodecPlan` for the element.
    /// - `arena`: Borrowed `InfosetArena` providing string/byte/BCD slab access.
    /// - `av`: Scalar `ArenaValue` to serialize.
    ///
    /// # Returns
    /// `Ok(())` once all content bytes or bits are written to `self.writer`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` on value/type mismatch, bit-width overflow, length
    /// mismatch, invalid ASCII padding, missing/oversized BCD layout, or unsupported codecs.
    ///
    /// # Edge Cases
    /// - `BinaryStandardInt`: MSBF byte-aligned widths (`8..=64`) take a direct slice fast path;
    ///   LSBF, unaligned, or non-byte-multiple widths fall back to bit-level `write_bits`.
    /// - `TextString`: exact-length ASCII writes directly from `arena.str_span`; shorter strings
    ///   pad in a 64-byte stack array (or heap `Vec` if `bits / 8 > 64`).
    /// - `BinaryCalendar` (BCD): limited to `<= 8` bytes (16 packed decimal digits).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integers)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Opaque / HexBinary)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar / BCD)
    fn arena_write_simple_codec(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        arena: &InfosetArena,
        av: ArenaValue,
    ) -> DFDLResult<()> {
        let err_mismatch = |msg: &'static str| DFDLError::new_static(DFDLErrorKind::Unparse, msg);
        match *codec {
            PhysicalCodecPlan::BinaryStandardInt {
                simple_type,
                implicit_bits,
                explicit_bits,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                // Explicit `dfdl:length` overrides type-implicit bit width when specified.
                let bits = explicit_bits.unwrap_or(usize::from(implicit_bits));
                self.ensure_bit_order(bit_order)?;
                // Verify simple_type matches or is coercible numeric matching general fits rules.
                let raw_u64 = arena_int_for_simple_type(av, simple_type, bits)
                    .ok_or_else(|| err_mismatch("Unparse Error: Integer value does not match element type/width"))?;
                // Fast byte-aligned slice write for MSBF byte-multiple integers up to 8 bytes.
                if bit_order == BitOrder::MostSignificantBitFirst
                    && bits % 8 == 0
                    && bits <= 64
                    && self.writer.position().0.is_multiple_of(8)
                {
                    let mut stack = [0u8; 8];
                    let nbytes = bits / 8;
                    if let Some(dst) = stack.get_mut(..nbytes) {
                        // Write directly into stack slice in target `byte_order` and flush as bytes.
                        if encode_aligned_int_slice(dst, raw_u64, byte_order) {
                            return self.writer.write_bytes(dst);
                        }
                    }
                }
                let swap = needs_byte_swap_unparse(byte_order, bit_order);
                // Single-byte and sub-byte integers never require multi-byte swapping.
                if bits <= 8 {
                    self.writer.write_bits(raw_u64, bits)
                } else {
                    self.write_ordered_binary_int(raw_u64, bits, swap)
                }
            }
            PhysicalCodecPlan::BinaryFloat {
                is_double,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                // Ensure `BitWriter` matches element `bitOrder` on a byte boundary.
                self.ensure_bit_order(bit_order)?;
                let swap = needs_byte_swap_unparse(byte_order, bit_order);
                // Encode IEEE-754 bit pattern with optional byte swap for endianness/bit-order.
                match (is_double, av) {
                    (false, ArenaValue::Float(f)) => {
                        // 32-bit IEEE 754 binary32 emission.
                        let ordered = encode_ieee_float32_bits(f, swap);
                        self.writer.write_bits(u64::from(ordered), 32)
                    }
                    (true, ArenaValue::Double(d)) => {
                        // 64-bit IEEE 754 binary64 emission.
                        let ordered = encode_ieee_float64_bits(d, swap);
                        self.writer.write_bits(ordered, 64)
                    }
                    // Reject `Float`/`Double` mismatch against `is_double`.
                    _ => Err(err_mismatch("Unparse Error: Expected IEEE float/double value")),
                }
            }
            PhysicalCodecPlan::BinaryBoolean {
                true_rep,
                false_rep,
                explicit_bits,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                // Reject non-boolean values before consulting `true_rep`/`false_rep`.
                let ArenaValue::Boolean(b) = av else {
                    return Err(err_mismatch("Unparse Error: Expected boolean value"));
                };
                // DFDL default binary boolean length when explicit length is omitted is 32 bits.
                let bits = explicit_bits.unwrap_or(32);
                self.ensure_bit_order(bit_order)?;
                // Convert `BinaryBooleanRep` settings into raw wire bits and apply endian ordering.
                let (t_rep, f_rep) = extract_bool_reps(true_rep, false_rep);
                let raw_val = encode_binary_boolean_bits(b, bits, t_rep, f_rep);
                let swap = needs_byte_swap_unparse(byte_order, bit_order);
                self.write_ordered_binary_int(raw_val, bits, swap)
            }
            PhysicalCodecPlan::BinaryHex {
                explicit_bits: Some(bits),
                ..
            } => {
                // Reject non-hexBinary variants before slicing the arena byte slab.
                let ArenaValue::HexBinary(span) = av else {
                    return Err(err_mismatch("Unparse Error: Expected hexBinary value"));
                };
                let raw = arena.bytes_span(span);
                // Explicit `xs:hexBinary` length must match the stored byte count exactly.
                let expected_bytes = bits / 8;
                if raw.len() != expected_bytes {
                    return Err(err_mismatch("Unparse Error: hexBinary length mismatch"));
                }
                self.writer.write_bytes(raw)
            }
            PhysicalCodecPlan::TextString {
                fixed_bit_length: Some(bits),
                ..
            } => {
                // Reject non-string variants before reading the UTF-8 arena string span.
                let ArenaValue::String(span) = av else {
                    return Err(err_mismatch("Unparse Error: Expected string value"));
                };
                let s = arena.str_span(span);
                let len_usize = bits / 8;
                // Zero-copy fast path when the ASCII string already matches the exact byte width.
                if s.len() == len_usize && s.is_ascii() {
                    return self.writer.write_bytes(s.as_bytes());
                }
                // Resolve DFDL text pad byte and justification when padding short strings.
                let tf = term.text_format(self.schema);
                let (pad_byte, justification) = match (term.framing.text_pad_kind, tf) {
                    // Explicit `textPadKind="padChar"` uses compiled `textPadChar` and justification.
                    (TextPadKind::PadChar, Some(t)) => (
                        decode_single_ascii_pad_byte(&t.text_pad_char),
                        t.text_string_justification,
                    ),
                    // Default to space left-justification if text format metadata is absent.
                    (TextPadKind::PadChar, None) => (Some(b' '), TextJustification::Left),
                    // `TextPadKind::None` disables padding, requiring exact byte length.
                    _ => (None, TextJustification::Left),
                };
                // Stage padded fixed ASCII in a 64-byte stack buffer; allocate only for longer fields.
                let mut stack = [0u8; 64];
                if let Some(dst) = stack.get_mut(..len_usize) {
                    if !encode_fixed_ascii_padded(dst, s, pad_byte, justification) {
                        return Err(err_mismatch("Unparse Error: ASCII string length/padding mismatch"));
                    }
                    self.writer.write_bytes(dst)
                } else {
                    // Heap-allocate staging buffer only when fixed string exceeds 64 bytes.
                    let mut heap = alloc::vec![0u8; len_usize];
                    if !encode_fixed_ascii_padded(&mut heap, s, pad_byte, justification) {
                        return Err(err_mismatch("Unparse Error: ASCII string length/padding mismatch"));
                    }
                    self.writer.write_bytes(&heap)
                }
            }
            PhysicalCodecPlan::BinaryCalendar {
                rep: BinaryCalendarRep::Bcd,
                ..
            } => {
                // Look up precompiled BCD digit/endianness layout from the term's calendar plan.
                let Some(layout) = term
                    .calendar_plan(self.schema)
                    .and_then(|c| c.bcd_layout.as_ref())
                else {
                    return Err(err_mismatch("Missing BcdNumericLayout on BCD unparse"));
                };
                let len = usize::from(layout.byte_len);
                // BCD fields are capped at 8 bytes (16 packed decimal digits).
                let mut stack = [0u8; 8];
                let Some(dst) = stack.get_mut(..len) else {
                    return Err(err_mismatch("BCD length exceeded 8 bytes"));
                };
                // Encode BCD digits directly from `av` (or raw calendar span) into `dst`.
                if !encode_bcd_layout_arena(layout, &av, arena.bytes_slab(), dst) {
                    return Err(err_mismatch("Unparse Error: Invalid BCD calendar value"));
                }
                self.writer.write_bytes(dst)
            }
            // Any dynamic-length or unsupported codec violates static direct-arena eligibility.
            _ => Err(err_mismatch("Unsupported codec on direct arena unparse")),
        }
    }

    /// Executes a `FixedBinarySequencePlan` directly from `InfosetArena` using stack `[u8; 256]`
    /// chunking.
    ///
    /// Applies sequence-level `fb.bit_order` and `fb.required_alignment_bits` (with `\0` fill)
    /// once up-front, then selects between two paths:
    /// 1. **Byte-aligned unvalidated fast path** (`fb.all_byte_aligned`, writer at byte boundary,
    ///    and `self.validation.is_none()`): stages consecutive fixed-width fields into a 256-byte
    ///    stack buffer and flushes in batches to `self.writer`. Oversized fields (`occ_bytes > 256`)
    ///    flush any buffered prefix and fall through to `arena_write_unbuffered_step`.
    /// 2. **Bit-level or validation-enabled fused loop**: validates range/type fit, evaluates
    ///    facet/fixed checks when `step.has_facets` is set, and emits each occurrence via
    ///    `arena_write_unbuffered_step`.
    ///
    /// Both paths increment `self.fused_sequence_hits` by 1.
    ///
    /// # Arguments
    /// - `fb`: Precompiled `FixedBinarySequencePlan` describing contiguous fixed-width steps.
    /// - `arena`: Borrowed `InfosetArena` holding the sequence's child nodes.
    /// - `cursor`: Mutable `ArenaChildCursor` advanced across all step occurrences.
    ///
    /// # Returns
    /// `Ok(())` once every step occurrence in `fb` has been validated and emitted.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` if an expected child is missing, has a mismatched name or
    /// non-scalar state, fails `arena_value_fits_codec`, or fails codec encoding; returns
    /// `DFDLErrorKind::InternalInvariant` if stack slice indexing fails.
    ///
    /// # Staging Buffer Invariants
    /// - `occ_bytes = step.bits_per_occ / 8` is exact whenever `fb.all_byte_aligned` is `true`.
    /// - Staging uses a fixed `[u8; 256]` stack array and flushes prior to any field whose byte
    ///   size exceeds `256` or whose addition would overflow the staging buffer.
    /// - When `self.validation.is_some()`, staging is bypassed so per-step validation diagnostics
    ///   and writes execute in exact schema order.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    fn arena_unparse_fixed_binary_seq(
        &mut self,
        fb: &FixedBinarySequencePlan,
        arena: &InfosetArena,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        // Switch `BitWriter` bit order only when the sequence's bit order differs.
        if self.writer.bit_order() != fb.bit_order {
            self.ensure_bit_order(fb.bit_order)?;
        }
        // Align bitstream to the fused sequence's required bit modulus with zero fill.
        self.arena_align_writer(fb.required_alignment_bits, b'\0')?;

        let validate = self.validation.is_some();
        let bytes_slab = arena.bytes_slab();

        // Fast zero-allocation chunked slice path when byte-aligned (supports arbitrary sizes).
        if fb.all_byte_aligned && self.writer.position().0.is_multiple_of(8) && !validate {
            let mut stack_buf = [0u8; 256];
            let mut off: usize = 0;

            for step in &fb.steps {
                // Exact byte count per occurrence (`fb.all_byte_aligned` guarantees `bits_per_occ % 8 == 0`).
                let occ_bytes = step.bits_per_occ / 8;
                if occ_bytes > stack_buf.len() {
                    // Flush pending buffered prefix before large direct write (e.g., long string).
                    if off > 0 {
                        self.writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                        off = 0;
                    }
                    // Emit oversized step occurrences individually via the unbuffered step writer.
                    for _occ in 0..step.repeat_count {
                        let (_, node) = take_expected_step_node(arena, cursor, &step.name)?;
                        let av = extract_arena_scalar(node, &step.name)?;
                        self.arena_write_unbuffered_step(fb, &step.codec, step.bits_per_occ, arena, av)?;
                    }
                    continue;
                }

                for _occ in 0..step.repeat_count {
                    // Pop next child and confirm element QName + scalar state.
                    let (_, node) = take_expected_step_node(arena, cursor, &step.name)?;
                    let av = extract_arena_scalar(node, &step.name)?;
                    // Enforce strict bit-width/ASCII/type invariants before staging into `stack_buf`.
                    if !arena_value_fits_codec(&step.codec, av, bytes_slab) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value of '{}' out of range or wrong type for binary codec",
                                step.name.local_name
                            ),
                        ));
                    }
                    // Flush staging buffer when adding `occ_bytes` would exceed 256 bytes.
                    if off.saturating_add(occ_bytes) > stack_buf.len() {
                        self.writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                        off = 0;
                    }
                    // Borrow writable staging slice `[off .. off + occ_bytes]`.
                    let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes)) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Stack staging slice overflow",
                        ));
                    };
                    // Encode directly into the staging slice according to the step's scalar codec.
                    let ok = match step.codec {
                        // Signed/unsigned integer written directly into aligned destination bytes.
                        FixedBinaryScalarCodec::Int { byte_order, .. } => {
                            let raw_u64 = extract_arena_int_raw_u64(av).unwrap_or(0);
                            encode_aligned_int_slice(dst, raw_u64, byte_order)
                        }
                        // 32-bit IEEE float serialized to big-endian staging bytes after optional swap.
                        FixedBinaryScalarCodec::Float32 { byte_order } => {
                            if let ArenaValue::Float(f) = av {
                                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                                let ordered = encode_ieee_float32_bits(f, swap);
                                // 32-bit IEEE float requires a 4-byte aligned staging slice.
                                if let Some(chunk) = dst.first_chunk_mut::<4>() {
                                    *chunk = ordered.to_be_bytes();
                                    true
                                } else {
                                    // Unreachable for valid 32-bit `Float32` steps; fails safely.
                                    false
                                }
                            } else {
                                // Non-float `ArenaValue` variant triggers unparse error below.
                                false
                            }
                        }
                        // 64-bit IEEE double serialized to big-endian staging bytes after optional swap.
                        FixedBinaryScalarCodec::Float64 { byte_order } => {
                            if let ArenaValue::Double(d) = av {
                                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                                let ordered = encode_ieee_float64_bits(d, swap);
                                // 64-bit IEEE double requires an 8-byte aligned staging slice.
                                if let Some(chunk) = dst.first_chunk_mut::<8>() {
                                    *chunk = ordered.to_be_bytes();
                                    true
                                } else {
                                    // Unreachable for valid 64-bit `Float64` steps; fails safely.
                                    false
                                }
                            } else {
                                // Non-double `ArenaValue` variant triggers unparse error below.
                                false
                            }
                        }
                        // Binary boolean mapped to `true_rep`/`false_rep` integer bit pattern.
                        FixedBinaryScalarCodec::Bool {
                            byte_order,
                            true_rep,
                            false_rep,
                            ..
                        } => {
                            if let ArenaValue::Boolean(b) = av {
                                let raw = encode_binary_boolean_bits(
                                    b,
                                    step.bits_per_occ,
                                    true_rep,
                                    false_rep,
                                );
                                encode_aligned_int_slice(dst, raw, byte_order)
                            } else {
                                // Non-boolean `ArenaValue` variant triggers unparse error below.
                                false
                            }
                        }
                        // Fixed-length ASCII string copied and padded directly into staging slice.
                        FixedBinaryScalarCodec::FixedAsciiString {
                            pad_byte,
                            justification,
                            ..
                        } => {
                            if let ArenaValue::String(span) = av {
                                let s = arena.str_span(span);
                                encode_fixed_ascii_padded(dst, s, pad_byte, justification)
                            } else {
                                // Non-string `ArenaValue` variant triggers unparse error below.
                                false
                            }
                        }
                        // Packed BCD calendar field encoded via schema's precompiled `BcdNumericLayout`.
                        FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => self
                            .schema
                            .calendar(calendar_id)
                            .and_then(|cal| cal.bcd_layout.as_ref())
                            .is_some_and(|layout| {
                                encode_bcd_layout_arena(layout, &av, bytes_slab, dst)
                            }),
                    };
                    // Convert any codec/variant/padding failure into a field-specific `Unparse` error.
                    if !ok {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Failed to encode fixed-binary field '{}'",
                                step.name.local_name
                            ),
                        ));
                    }
                    // Advance staging buffer cursor past the encoded field.
                    off = off.saturating_add(occ_bytes);
                }
            }
            // Flush any remaining staged bytes at the tail of the sequence.
            if off > 0 {
                self.writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
            }
            // Record fused-sequence execution hit before returning.
            self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
            return Ok(());
        }

        // Bit-level or validation-enabled fused loop.
        // Increment hit telemetry regardless of whether stack staging was used.
        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
        for step in &fb.steps {
            // Only resolve `SemanticTerm` when validation is active and this step carries facets.
            let step_term = if validate && step.has_facets {
                self.schema.semantic_term(step.term_id)
            } else {
                None
            };
            for _occ in 0..step.repeat_count {
                // Consume expected child node and verify it holds a scalar `ArenaValue`.
                let (_, node) = take_expected_step_node(arena, cursor, &step.name)?;
                let av = extract_arena_scalar(node, &step.name)?;
                // Verify bit width and scalar type compatibility even on the unbuffered path.
                if !arena_value_fits_codec(&step.codec, av, bytes_slab) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value of '{}' out of range or wrong type for binary codec",
                            step.name.local_name
                        ),
                    ));
                }
                // Run facet/`@fixed` validation diagnostics for constrained steps.
                if let Some(sterm) = step_term {
                    self.validate_unparse_scalar(sterm, arena, &av, &step.name);
                }
                // Emit unbuffered scalar step at current bitstream alignment.
                self.arena_write_unbuffered_step(fb, &step.codec, step.bits_per_occ, arena, av)?;
            }
        }
        Ok(())
    }

    /// Writes one bit-level or unbuffered `FixedBinaryScalarCodec` step directly to `self.writer`.
    ///
    /// Used by `arena_unparse_fixed_binary_seq` when fields are sub-byte / unaligned, when
    /// validation is enabled, or when a single fixed-ASCII occurrence exceeds the 256-byte stack
    /// staging buffer. Assumes `arena_value_fits_codec` has already verified value fit where
    /// applicable, while still guarding variant matches cleanly.
    ///
    /// # Arguments
    /// - `fb`: Enclosing `FixedBinarySequencePlan` supplying the sequence `bit_order`.
    /// - `codec`: Compiled `FixedBinaryScalarCodec` for the step.
    /// - `bits_per_occ`: Total encoded bit width per occurrence (`_`: unused for BCD).
    /// - `arena`: Borrowed `InfosetArena` for string and BCD slab lookups.
    /// - `av`: Scalar `ArenaValue` to encode.
    ///
    /// # Returns
    /// `Ok(())` once the step's bits or bytes are written to `self.writer`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` on mismatched scalar variants, invalid fixed-ASCII
    /// padding, missing BCD layouts, or BCD lengths exceeding 8 bytes; returns
    /// `DFDLErrorKind::ImplementationLimit` if `byte_len` fails `usize::try_from`.
    fn arena_write_unbuffered_step(
        &mut self,
        fb: &FixedBinarySequencePlan,
        codec: &FixedBinaryScalarCodec,
        bits_per_occ: usize,
        arena: &InfosetArena,
        av: ArenaValue,
    ) -> DFDLResult<()> {
        match *codec {
            FixedBinaryScalarCodec::Int {
                bits, byte_order, ..
            } => {
                // Widen `u16` bit count to `usize` for bit-writer calls.
                let bits_usize = usize::from(bits);
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let raw_u64 = extract_arena_int_raw_u64(av).unwrap_or(0);
                // Bypass byte-ordering helper for `<= 8`-bit fields.
                if bits_usize <= 8 {
                    self.writer.write_bits(raw_u64, bits_usize)
                } else {
                    self.write_ordered_binary_int(raw_u64, bits_usize, swap)
                }
            }
            FixedBinaryScalarCodec::Float32 { byte_order } => {
                // Extract 32-bit float and write IEEE-754 bits with sequence bit/byte order.
                let ArenaValue::Float(f) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected float"));
                };
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let ordered = encode_ieee_float32_bits(f, swap);
                self.writer.write_bits(u64::from(ordered), 32)
            }
            FixedBinaryScalarCodec::Float64 { byte_order } => {
                // Extract 64-bit double and write IEEE-754 bits with sequence bit/byte order.
                let ArenaValue::Double(d) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected double"));
                };
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let ordered = encode_ieee_float64_bits(d, swap);
                self.writer.write_bits(ordered, 64)
            }
            FixedBinaryScalarCodec::Bool {
                bits,
                byte_order,
                true_rep,
                false_rep,
            } => {
                // Map boolean to `true_rep`/`false_rep` bit pattern and reorder bytes if needed.
                let ArenaValue::Boolean(b) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected boolean"));
                };
                let bits_usize = usize::from(bits);
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let raw = encode_binary_boolean_bits(b, bits_usize, true_rep, false_rep);
                self.write_ordered_binary_int(raw, bits_usize, swap)
            }
            FixedBinaryScalarCodec::FixedAsciiString {
                byte_len,
                pad_byte,
                justification,
                ..
            } => {
                let ArenaValue::String(span) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected string"));
                };
                let s = arena.str_span(span);
                // Guard against `u32` lengths exceeding host `usize` (e.g., 16/32-bit targets).
                let Ok(len_usize) = usize::try_from(byte_len) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Fixed ASCII length exceeds usize",
                    ));
                };
                // Fast zero-copy path when exact-length ASCII string requires no padding.
                if s.len() == len_usize {
                    return self.writer.write_bytes(s.as_bytes());
                }
                // Pad into a 64-byte stack buffer when small; allocate only for longer fields.
                let mut stack = [0u8; 64];
                if let Some(dst) = stack.get_mut(..len_usize) {
                    if !encode_fixed_ascii_padded(dst, s, pad_byte, justification) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Invalid fixed ASCII padding",
                        ));
                    }
                    self.writer.write_bytes(dst)
                } else {
                    // Fallback heap buffer for padded ASCII fields wider than 64 bytes.
                    let mut heap = alloc::vec![0u8; len_usize];
                    if !encode_fixed_ascii_padded(&mut heap, s, pad_byte, justification) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Invalid fixed ASCII padding",
                        ));
                    }
                    self.writer.write_bytes(&heap)
                }
            }
            FixedBinaryScalarCodec::BinaryBcdCalendar {
                byte_len,
                calendar_id,
                ..
            } => {
                // Guard `byte_len` conversion on narrower pointer widths.
                let Ok(len_usize) = usize::try_from(byte_len) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "BCD calendar length exceeds usize",
                    ));
                };
                let _ = bits_per_occ;
                // Fetch precompiled BCD digit layout via `calendar_id`.
                let Some(layout) = self
                    .schema
                    .calendar(calendar_id)
                    .and_then(|c| c.bcd_layout.as_ref())
                else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Missing BCD layout",
                    ));
                };
                // BCD calendar representations are bounded to at most 8 bytes (16 packed digits).
                let mut stack = [0u8; 8];
                let Some(dst) = stack.get_mut(..len_usize) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: BCD length exceeds 8 bytes",
                    ));
                };
                if !encode_bcd_layout_arena(layout, &av, arena.bytes_slab(), dst) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Invalid BCD calendar value",
                    ));
                }
                self.writer.write_bytes(dst)
            }
        }
    }
}

/// Pops the next child from `cursor` and asserts its `QName` and scalar emptiness match
/// `expected_name`.
///
/// Ensures `node.name == *expected_name` and `node.first_child == ARENA_NONE` (rejecting
/// unexpected complex elements in a simple-step position).
///
/// # Arguments
/// - `arena`: Borrowed `InfosetArena` holding the child node.
/// - `cursor`: Mutable `ArenaChildCursor` advanced by one node on success.
/// - `expected_name`: Expected element `QName` for the current `FixedBinaryStep`.
///
/// # Returns
/// `Ok((ArenaNodeId, &ArenaNode))` for the consumed scalar child node.
///
/// # Errors
/// Returns `DFDLErrorKind::Unparse` if `cursor` is exhausted, the element `QName` mismatches,
/// or the node carries nested children.
///
/// # Edge Cases
/// - Even if a complex node happened to share `expected_name`, `node.first_child != ARENA_NONE`
///   rejects it so scalar step codecs never consume complex subtrees.
#[inline]
fn take_expected_step_node<'a>(
    arena: &'a InfosetArena,
    cursor: &mut ArenaChildCursor,
    expected_name: &QName,
) -> DFDLResult<(ArenaNodeId, &'a ArenaNode)> {
    // Advance cursor and fail if the parent ran out of child nodes before finishing the sequence.
    let Some((id, node)) = cursor.take(arena) else {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Missing expected element '{}' in InfosetArena",
                expected_name.local_name
            ),
        ));
    };
    // Reject both name mismatches and unexpected child subtrees under a simple step.
    if node.name != *expected_name || node.first_child != ARENA_NONE {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Expected simple element '{}', found '{}'",
                expected_name.local_name, node.name.local_name
            ),
        ));
    }
    Ok((id, node))
}

/// Extracts the scalar `ArenaValue` from a simple `ArenaNode`, returning `Err` otherwise.
///
/// Rejects `Absent`, `Nil`, and `Complex` node states where a materialized scalar value is
/// required.
///
/// # Arguments
/// - `node`: Borrowed `ArenaNode` to inspect.
/// - `expected_name`: Element `QName` formatted into the diagnostic message on failure.
///
/// # Returns
/// `Ok(ArenaValue)` when `node.state` is `ArenaElementState::Value(av)`.
///
/// # Errors
/// Returns `DFDLErrorKind::Unparse` if `node.state` holds no scalar value.
///
/// # Edge Cases
/// - Nillable or absent nodes produce `DFDLErrorKind::Unparse` instead of substituting defaults.
#[inline]
fn extract_arena_scalar(node: &ArenaNode, expected_name: &QName) -> DFDLResult<ArenaValue> {
    match node.state {
        // Return the stored scalar value directly without cloning or allocation.
        ArenaElementState::Value(av) => Ok(av),
        // Reject `Absent`, `Nil`, and `Complex` states in scalar positions.
        _ => Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Element '{}' has no scalar value",
                expected_name.local_name
            ),
        )),
    }
}

/// Validates and extracts a `u64` wire value from `av` for standalone `BinaryStandardInt`.
///
/// Enforces exact `DfdlSimpleType`-to-`ArenaValue` variant alignment and checks signed/unsigned
/// bit-width bounds (`[-2^(bits-1), 2^(bits-1)-1]` for signed; `[0, 2^bits-1]` for unsigned).
/// Signed integers are sign-extended via `i64` into `u64` so negative values retain two's-
/// complement bit patterns across sub-64-bit writes.
///
/// # Arguments
/// - `av`: Candidate scalar `ArenaValue`.
/// - `st`: Target `DfdlSimpleType` declared on the element.
/// - `bits`: Effective wire bit width (`explicit_bits` or `implicit_bits`).
///
/// # Returns
/// `Some(u64)` if `av` matches `st` and fits in `bits`; `None` on type mismatch or overflow.
///
/// # Edge Cases
/// - Both `fits_signed` and `fits_unsigned` short-circuit to `true` when `bits >= 64` so shift
///   widths never exceed `63` or overflow `u64`/`i128`.
/// - No implicit numeric coercion between distinct `DfdlSimpleType` variants (e.g. `Int` vs
///   `UnsignedInt`) is performed; the `ArenaValue` variant must match `st` exactly.
///
/// # Normative References
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integers)
#[inline]
fn arena_int_for_simple_type(av: ArenaValue, st: DfdlSimpleType, bits: usize) -> Option<u64> {
    // Check signed two's-complement range in `i128` to avoid overflow when `bits == 64`.
    let fits_signed = |v: i128| -> bool {
        // All 8..=64-bit signed values fit in `>= 64` wire bits.
        if bits >= 64 {
            return true;
        }
        // Compute `2^(bits - 1)` in `i128` to check `[ -half, half - 1 ]`.
        let half = 1i128
            .checked_shl(bits.saturating_sub(1) as u32)
            .unwrap_or(i128::MAX);
        v >= 0i128.saturating_sub(half) && v <= half.saturating_sub(1)
    };
    // Check unsigned range `[0, 2^bits - 1]` for bit widths strictly below 64.
    let fits_unsigned =
        |v: u64| -> bool { bits >= 64 || v <= (1u64 << (bits as u32)).saturating_sub(1) };
    match (st, av) {
        // Signed integer variants: sign-extend into `i64` then bit-cast to `u64`.
        (DfdlSimpleType::Byte, ArenaValue::Byte(v)) if fits_signed(i128::from(v)) => {
            Some(v as i64 as u64)
        }
        (DfdlSimpleType::Short, ArenaValue::Short(v)) if fits_signed(i128::from(v)) => {
            Some(v as i64 as u64)
        }
        (DfdlSimpleType::Int, ArenaValue::Int(v)) if fits_signed(i128::from(v)) => {
            Some(v as i64 as u64)
        }
        (DfdlSimpleType::Long, ArenaValue::Long(v)) if fits_signed(i128::from(v)) => {
            Some(v as u64)
        }
        // Unsigned integer variants: zero-extend into `u64`.
        (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v)) if fits_unsigned(u64::from(v)) => {
            Some(u64::from(v))
        }
        (DfdlSimpleType::UnsignedShort, ArenaValue::UnsignedShort(v))
            if fits_unsigned(u64::from(v)) =>
        {
            Some(u64::from(v))
        }
        (DfdlSimpleType::UnsignedInt, ArenaValue::UnsignedInt(v))
            if fits_unsigned(u64::from(v)) =>
        {
            Some(u64::from(v))
        }
        (DfdlSimpleType::UnsignedLong, ArenaValue::UnsignedLong(v)) if fits_unsigned(v) => Some(v),
        // Reject mismatched types or out-of-range values.
        _ => None,
    }
}

/// Resolves an integer occurrence count from sibling `../<local>` inside `parent_id` for
/// unparsing.
///
/// Scans visible (`!child.is_hidden()`) scalar children of `parent_id` whose `local_name` equals
/// `local`. Requires a unique match (`match_count == 1`) and converts the integer value to
/// `usize` via `arena_value_to_usize`.
///
/// # Arguments
/// - `arena`: Borrowed `InfosetArena` holding `parent_id`'s children.
/// - `parent_id`: `ArenaNodeId` of the enclosing complex element (`..`).
/// - `local`: Target sibling local name referenced by `dfdl:occursCount="{ ../<local> }"`.
///
/// # Returns
/// `Ok(usize)` containing the non-negative occurrence count.
///
/// # Errors
/// Returns `DFDLErrorKind::Unparse` if zero or multiple matching scalar siblings exist, or if the
/// sibling's value is negative, non-integer, or overflows `usize`.
///
/// # Edge Cases
/// - Hidden nodes (`child.is_hidden()`) and non-scalar (`Absent`/`Nil`/`Complex`) nodes do not
///   participate in `match_count`.
/// - `UnsignedLong` values exceeding `i64::MAX` are rejected uniformly by `arena_value_to_usize`.
///
/// # Normative References
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCount`)
fn arena_resolve_sibling_count_value(
    arena: &InfosetArena,
    parent_id: ArenaNodeId,
    local: &str,
) -> DFDLResult<usize> {
    let mut matched: Option<ArenaValue> = None;
    let mut match_count: usize = 0;
    // Scan all direct children of `parent_id`, ignoring hidden-group elements.
    for (_, child) in arena.children(parent_id) {
        if !child.is_hidden() && child.name.local_name == local {
            // Only count materialized scalar nodes (`ArenaElementState::Value`).
            if let ArenaElementState::Value(v) = child.state {
                matched = Some(v);
                match_count = match_count.saturating_add(1);
            }
        }
    }
    // Enforce uniqueness (`match_count == 1`) to match XPath `occursCount` semantics.
    if match_count != 1 {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Expected unique '../{}' count sibling (found {})",
                local, match_count
            ),
        ));
    }
    // Convert integer sibling value to `usize`, rejecting negatives, floats, strings, and overflows.
    matched.and_then(arena_value_to_usize).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Non-integer/negative '../{}' count", local),
        )
    })
}

/// Unit tests verifying direct arena unparsing parity, zero-allocation sink reuse,
/// `dfdl:outputValueCalc` / expression-count / choice / explicit `fillByte` handling,
/// ineligible-schema delegation, and `DirectArenaUnparser` stack size invariants.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::InfosetArena;
    use dfdl_core::io::{BitReader, BitWriter, ByteOrder, FixedSliceByteSink, SliceByteSource, VecByteSink};
    use dfdl_parser::ParserEngine;
    use dfdl_core::schema::types::{DfdlProp};
    use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind};
    use dfdl_core::schema::types::{DfdlPropExpr, LengthKind, LengthUnits, Representation};
    use dfdl_hir::SchemaBuilder;

    /// Builds baseline binary `ResolvedProperties` used across direct-arena unparse tests.
    ///
    /// Configures big-endian, MSBF, implicit byte-unit lengths, ASCII encoding, and
    /// `OccursCountKind::Fixed` so schemas qualify for direct arena unparsing by default.
    ///
    /// # Returns
    /// Default binary `ResolvedProperties` template suitable for element/sequence terms.
    fn bin_props() -> ResolvedProperties {
        ResolvedProperties {
            // Binary wire encoding rather than text representation.
            representation: Representation::Binary,
            // Single-byte ASCII default encoding (required by fixed ASCII fast paths).
            encoding: EncodingKind::Ascii,
            // Network big-endian multi-byte ordering.
            byte_order: ByteOrder::BigEndian,
            // Most-significant-bit-first intra-byte ordering.
            bit_order: BitOrder::MostSignificantBitFirst,
            // Length derived from element simple type unless explicitly overridden.
            length_kind: LengthKind::Implicit,
            // Explicit lengths interpreted in bytes.
            length_units: LengthUnits::Bytes,
            // Fixed occurrence cardinality by default.
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        }
    }

    /// Verifies fixed-binary direct arena unparse parity against `unparse_document` and
    /// confirms deterministic output across reused `VecByteSink` and `FixedSliceByteSink`.
    ///
    /// # Scenario
    /// - Compiles a 4-element `xs:unsignedInt` fixed array inside a `FixedBinarySequencePlan`.
    /// - Parses 16 input bytes (`[1, 2, 3, 4]` big-endian) into a pre-sized `InfosetArena`.
    /// - Compares `UnparserEngine::unparse_arena` against `UnparserEngine::unparse_document`.
    /// - Re-runs `unparse_arena` after `VecByteSink::clear()` and into a 16-byte stack
    ///   `FixedSliceByteSink` to prove zero steady-state heap growth.
    ///
    /// # Wire Layout
    /// - `v[0..4]`: 4 x 4-byte big-endian `u32` = 16 bytes total.
    #[test]
    fn test_direct_arena_unparse_fixed_binary_parity_and_zero_growth() {
        // Arrange: build a fixed-binary schema `<root><v>[4] (xs:unsignedInt, big-endian)`.
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        // Fixed-count 4-element array of 32-bit unsigned integers (`minOccurs = maxOccurs = 4`).
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    // Local element name matching infoset child nodes.
                    name: QName::local("v"),
                    // 32-bit unsigned big-endian integer simple type.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    // Exact cardinality of 4 occurrences.
                    min_occurs: 4,
                    max_occurs: Some(4),
                    // Direct arena unparse requires non-nillable elements with no defaults.
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        // Enclosing sequence eligible for `FixedBinarySequencePlan` fusion.
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Single repeated array member `v[4]`.
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        // Root complex element wrapping the sequence.
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element name expected at `arena.root()`.
                    name: QName::local("root"),
                    // Complex type wrapping sequence `seq`.
                    type_ir: CompiledType::Complex(seq),
                    // Root element occurs exactly once.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Finalize semantic schema and check static direct-arena capability flag.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        // Confirm static eligibility for direct arena unparse.
        assert!(schema_supports_direct_arena_unparse(&schema));

        // Arrange: parse four big-endian `u32` values (1..=4) into a pre-allocated arena.
        let data: [u8; 16] = [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4];
        // Pre-allocate 16 node slots and 64 slab bytes to test reuse without growth.
        let mut arena = InfosetArena::with_capacity(16, 64);
        // Configure MSBF/BigEndian bitstream reader over the 16-byte input fixture.
        let mut reader = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Populate `arena` via checked arena parsing.
        ParserEngine::new(&schema, &mut reader)
            .parse_into_arena_checked(&mut arena)
            .unwrap();

        // Act (baseline): unparse via materialized `InfosetDocument` + general engine.
        let doc = arena.to_document().unwrap();
        let mut gen_sink = VecByteSink::new();
        {
            // Wrap `gen_sink` in an MSBF/BigEndian `BitWriter`.
            let mut w = BitWriter::new(
                &mut gen_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Run general document unparser as reference output.
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }

        // Act (direct arena): unparse directly from `InfosetArena` into a pre-sized `VecByteSink`.
        let mut arena_sink = VecByteSink::with_capacity(32);
        {
            // Wrap pre-sized `arena_sink` in an MSBF/BigEndian `BitWriter`.
            let mut w = BitWriter::new(
                &mut arena_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Run direct arena unparser via `UnparserEngine::unparse_arena`.
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        // Assert: byte-for-byte parity with general unparser and original wire bytes.
        assert_eq!(arena_sink.as_slice(), gen_sink.as_slice());
        assert_eq!(arena_sink.as_slice(), &data);

        // Reuse sink via clear() + FixedSliceByteSink check.
        arena_sink.clear();
        {
            // Re-run into cleared `arena_sink` to verify stateless reproducibility.
            let mut w = BitWriter::new(
                &mut arena_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Second unparse into cleared capacity must emit the exact same 16 bytes.
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        // Assert: second pass produces identical 16-byte output.
        assert_eq!(arena_sink.as_slice(), &data);

        // Assert zero-allocation output into a fixed-size 16-byte stack array sink.
        let mut fixed_out = [0u8; 16];
        {
            // Stack-only `FixedSliceByteSink` proves no dynamic sink growth is required.
            let mut fsink = FixedSliceByteSink::new(&mut fixed_out);
            let mut w = BitWriter::new(
                &mut fsink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Write directly into the fixed 16-byte stack array.
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        // Assert: stack output buffer equals original wire bytes.
        assert_eq!(fixed_out, data);
    }

    /// Verifies direct arena unparsing across `dfdl:outputValueCalc` (`fn:count(../item)`),
    /// expression-based `occursCount` (`../count`), choice branch selection with ASCII initiator,
    /// explicit complex length padding via `dfdl:fillByte`, stateless `crate::unparse_arena`, and
    /// strict failure on root element mismatch.
    ///
    /// # Wire Layout
    /// - Byte 0: ASCII initiator `'A'` (choice key `65`)
    /// - Byte 1: `count` (`u8` = `2`, computed by `fn:count(../item)`)
    /// - Bytes 2..6: two `u16` `item` values (`0x0102`, `0x0304`)
    /// - Bytes 6..8: two `'X'` fill bytes padding `frame` to explicit length 8 bytes
    ///
    /// # Assertions
    /// - Schema passes `schema_supports_direct_arena_unparse`.
    /// - `UnparserEngine::unparse_arena` and `crate::unparse_arena` both match `unparse_document`.
    /// - Mismatched root element `<wrong/>` fails strictly with `Err`.
    #[test]
    fn test_direct_arena_unparse_ovc_count_choice_and_fill_byte() {
        // Arrange: build a schema combining OVC count, expression array, choice, and explicit frame.
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        // OVC element `count` (`xs:unsignedByte`) computed from sibling count `fn:count(../item)`.
        let mut count_props = base.clone();
        // Attach parsed OVC AST so direct-arena eligibility extracts sibling `item`.
        count_props.output_value_calc_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            DfdlPropExpr {
                raw: alloc::string::String::from("{ fn:count(../item) }"),
                ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
            },
        )));
        // Register scalar OVC `count` element (`u8`).
        let count_el = sb
            .add_term_with_props(
                QName::local("count"),
                TermKind::Element(CompiledElement {
                    // Local name `count` referenced by sibling `../count` `occursCount`.
                    name: QName::local("count"),
                    // Single unsigned byte (0..=255) computed on unparse via `fn:count(../item)`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Exactly one header count element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                count_props,
            )
            .unwrap();
        // Variable array `item` (`xs:unsignedShort`, 1..=3) sized by `../count`.
        let mut item_props = base.clone();
        // Expression-driven cardinality rather than fixed repetition.
        item_props.occurs_count_kind = OccursCountKind::Expression;
        // Attach parsed `../count` expression driving array cardinality during both parse and unparse.
        item_props.occurs_count_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            DfdlPropExpr {
                raw: alloc::string::String::from("{ ../count }"),
                ast: dfdl_core::expr::parse_expr("../count").unwrap(),
            },
        )));
        // Register `item` array element (`u16`).
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    // Local name `item` matched by both `../item` OVC count and sequence cursor.
                    name: QName::local("item"),
                    // 16-bit big-endian unsigned integer per occurrence.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    // Static schema bounds `[1..=3]` around dynamic `../count`.
                    min_occurs: 1,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        // Sequence holding `count` followed by `item` occurrences.
        let ack_seq = sb
            .add_term_with_props(
                QName::local("ack_seq"),
                TermKind::Sequence(CompiledSequence {
                    // Order matters: `count` precedes `item` on wire, yet OVC computes from `item`.
                    members: alloc::vec![count_el, item_el],
                }),
                base.clone(),
            )
            .unwrap();
        // Choice branch `ack` preceded by static ASCII initiator `"A"` (key `65`).
        let mut branch_a_props = base.clone();
        // Static ASCII initiator `'A'` emitted before `ack_seq` content.
        branch_a_props.initiator_prop =
            Some(DfdlProp::Constant(alloc::string::String::from("A")));
        // Choice branch key `"65"` matches ASCII `'A'` during parse dispatch.
        branch_a_props.choice_branch_key = Some(alloc::string::String::from("65"));
        let branch_a = sb
            .add_term_with_props(
                QName::local("ack"),
                TermKind::Element(CompiledElement {
                    // Choice branch element name used by `Choice::select_unparse_branch`.
                    name: QName::local("ack"),
                    // Complex type wrapping `ack_seq`.
                    type_ir: CompiledType::Complex(ack_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                branch_a_props,
            )
            .unwrap();
        // Choice using `dfdlx:lookAhead(0, 8)` during parse and infoset branch name during unparse.
        let mut choice_props = base.clone();
        // Bind `dfdlx` namespace prefix so `dfdlx:lookAhead` resolves cleanly.
        choice_props.in_scope_namespaces = alloc::vec![(
            alloc::string::String::from("dfdlx"),
            alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
        )];
        // Look-ahead dispatch key used on the parser path (unparser dispatches by child QName).
        choice_props.choice_dispatch_key =
            Some(alloc::string::String::from("{ dfdlx:lookAhead(0, 8) }"));
        choice_props.choice_dispatch_key_ast = dfdl_core::expr::parse_expr("dfdlx:lookAhead(0, 8)")
            .ok()
            .map(alloc::boxed::Box::new);
        let ch = sb
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    // Single branch `ack` selected during both parse and unparse.
                    branches: alloc::vec![branch_a],
                }),
                choice_props,
            )
            .unwrap();
        // Explicit 8-byte complex root `frame` padded with `fillByte = b'X'` for unused trailing bytes.
        let mut frame_props = base;
        // Enable explicit length framing on complex root `frame`.
        frame_props.length_kind = LengthKind::Explicit;
        // Require exactly 8 bytes for `frame`'s content region.
        frame_props.length_prop = Some(DfdlProp::Constant(8));
        // Pad any unused trailing bytes inside `frame` with ASCII `'X'`.
        frame_props.fill_byte = b'X';
        // Register root complex element `frame` wrapping choice `ch`.
        let root = sb
            .add_term_with_props(
                QName::local("frame"),
                TermKind::Element(CompiledElement {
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
        // Compile semantic schema and verify direct-arena unparse eligibility.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        // Confirm schema combining choice + OVC + explicit complex length remains direct-eligible.
        assert!(schema_supports_direct_arena_unparse(&schema));

        // Arrange: parse 8-byte frame (`'A'`, count=2, two u16 items, two `'X'` fill bytes).
        let data: [u8; 8] = [b'A', 2, 0x01, 0x02, 0x03, 0x04, b'X', b'X'];
        let mut arena = InfosetArena::new();
        // Create MSBF/BigEndian reader over the 8-byte framed packet.
        let mut r = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Populate `arena` using checked parser.
        ParserEngine::new(&schema, &mut r)
            .parse_into_arena_checked(&mut arena)
            .unwrap();

        // Act (baseline): unparse via general `UnparserEngine::unparse_document`.
        let doc = arena.to_document().unwrap();
        let mut gen_sink = VecByteSink::new();
        {
            // Wrap general sink in a big-endian MSBF `BitWriter`.
            let mut w = BitWriter::new(
                &mut gen_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Reference output from full document unparser.
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        // Act (direct arena): unparse via `UnparserEngine::unparse_arena`.
        let mut arena_sink = VecByteSink::new();
        {
            // Wrap direct-arena sink in a big-endian MSBF `BitWriter`.
            let mut w = BitWriter::new(
                &mut arena_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Direct arena unparse must emit initiator, OVC count, items, and `'X'` padding.
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        // Assert: exact round-trip parity with general engine and original framed input.
        assert_eq!(arena_sink.as_slice(), gen_sink.as_slice());
        assert_eq!(arena_sink.as_slice(), &data);

        // Stateless entry point matches choice + OVC unparsing.
        let mut stateless_sink = VecByteSink::new();
        {
            // Wrap stateless sink in an MSBF/BigEndian `BitWriter`.
            let mut w = BitWriter::new(
                &mut stateless_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Verify standalone `crate::unparse_arena` reproduces the identical 8-byte frame.
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        // Assert: stateless entry point matches original 8-byte wire fixture.
        assert_eq!(stateless_sink.as_slice(), &data);

        // Wrong root element must error strictly (no silent fallback).
        let mut bad_arena = InfosetArena::new();
        // Materialize an arena rooted at `<wrong/>` instead of `<frame/>`.
        bad_arena
            .start_element(QName::local("wrong"), false, None)
            .unwrap();
        bad_arena.end_element(&QName::local("wrong")).unwrap();
        let mut bad_sink = VecByteSink::new();
        // Wrap negative-test sink in `BitWriter`.
        let mut bad_w = BitWriter::new(
            &mut bad_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert: direct unparse fails rather than silently delegating or succeeding.
        assert!(UnparserEngine::new(&schema, &mut bad_w)
            .unparse_arena(&bad_arena)
            .is_err());
    }

    /// Verifies that schemas outside the direct-arena subset (here, delimited UTF-8 text with a
    /// sequence separator) report `schema_supports_direct_arena_unparse == false` and delegate
    /// seamlessly through `UnparserEngine::unparse_arena` with exact `unparse_document` parity.
    ///
    /// # Assertions
    /// - `schema_supports_direct_arena_unparse(&schema)` is `false`.
    /// - `UnparserEngine::unparse_arena` reproduces `unparse_document` output (`b"hello"`).
    #[test]
    fn test_direct_arena_unparse_delegates_delimited_text_cleanly() {
        // Arrange: construct a delimited UTF-8 text schema with `separator=","`.
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            // Text representation places this schema outside the binary-only fast path.
            representation: Representation::Text,
            // Multi-byte capable UTF-8 encoding.
            encoding: dfdl_core::encoding::EncodingKind::Utf8,
            // Delimited length triggers general unparser delimiter scanning/emission.
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };

        // Delimited UTF-8 string element `a`.
        let el_a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Local name `a` for delimited text payload.
                    name: QName::local("a"),
                    // Variable-length UTF-8 string simple type.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p.clone(),
            )
            .unwrap();
        // Separated sequence forcing general unparser delegation.
        let mut seq_p = p.clone();
        // Sequence separator disqualifies direct-arena unparsing.
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![el_a],
                }),
                seq_p,
            )
            .unwrap();
        // Complex root wrapping the separated sequence.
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
        // Build semantic schema and assert direct-arena eligibility is `false`.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        // Assert: delimited text is statically marked ineligible for direct arena unparsing.
        assert!(!schema_supports_direct_arena_unparse(&schema));

        // Arrange: parse `"hello"` into `InfosetArena`.
        let mut arena = InfosetArena::new();
        // Configure MSBF/BigEndian reader over `"hello"` byte slice.
        let mut reader = BitReader::new(
            SliceByteSource::new(b"hello"),
            BitOrder::MostSignificantBitFirst,
            dfdl_core::io::ByteOrder::BigEndian,
        );
        // Populate `arena` using general/checked parser.
        ParserEngine::new(&schema, &mut reader)
            .parse_into_arena_checked(&mut arena)
            .unwrap();

        // Act (baseline): unparse materialized `InfosetDocument`.
        let doc = arena.to_document().unwrap();
        let mut expected_sink = VecByteSink::new();
        {
            // Wrap baseline sink in MSBF/BigEndian `BitWriter`.
            let mut w = BitWriter::new(
                &mut expected_sink,
                BitOrder::MostSignificantBitFirst,
                dfdl_core::io::ByteOrder::BigEndian,
            );
            // Unparse via `unparse_document` as ground truth.
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        // Act (delegated): unparse `InfosetArena` via `UnparserEngine::unparse_arena`.
        let mut actual_sink = VecByteSink::new();
        {
            // Wrap delegated sink in MSBF/BigEndian `BitWriter`.
            let mut w = BitWriter::new(
                &mut actual_sink,
                BitOrder::MostSignificantBitFirst,
                dfdl_core::io::ByteOrder::BigEndian,
            );
            // `unparse_arena` must delegate cleanly to the general document unparser.
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        // Assert: identical output bytes for delegated path.
        assert_eq!(actual_sink.as_slice(), expected_sink.as_slice());
        assert_eq!(actual_sink.as_slice(), b"hello");
    }

    /// Verifies `DirectArenaUnparser` stack footprint (`<= 64` bytes), stateless
    /// `crate::unparse_arena` error reporting on empty arenas, direct-eligible binary round-trip
    /// parity, and clean fallback delegation for ineligible delimited-text schemas.
    ///
    /// # Assertions
    /// - `size_of::<DirectArenaUnparser<'_, '_, VecByteSink>>() <= 64`.
    /// - Empty `InfosetArena` returns `Err` from `crate::unparse_arena`.
    /// - Eligible binary payload `[0xAA, 0xBB, 0xCC, 0xDD]` round-trips identically.
    /// - Ineligible delimited-text payload `b"world"` round-trips via delegation.
    #[test]
    fn test_stateless_unparse_arena_layout_parity_and_empty_err() {
        // Assert stack footprint invariant for `DirectArenaUnparser`.
        assert!(core::mem::size_of::<DirectArenaUnparser<'_, '_, VecByteSink>>() <= 64);

        // Eligible fixed-binary schema parity + empty arena error.
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        // Single `xs:unsignedInt` scalar element `v`.
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    // Local name `v` for single u32 field.
                    name: QName::local("v"),
                    // 32-bit unsigned integer simple type.
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    // Exactly one scalar occurrence.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        // Single-member fixed-binary sequence.
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Sequence containing scalar `v`.
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        // Complex root element wrapping `seq`.
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element `root`.
                    name: QName::local("root"),
                    // Complex type wrapping `seq`.
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Finalize direct-eligible binary schema.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        // Assert: empty arena without root element fails immediately.
        let empty_arena = InfosetArena::new();
        let mut err_sink = VecByteSink::new();
        {
            // Wrap error-test sink in `BitWriter`.
            let mut w = BitWriter::new(
                &mut err_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Unparsing an empty arena must return `Err` without writing garbage.
            assert!(crate::unparse_arena(&schema, &mut w, &empty_arena).is_err());
        }

        // Act & Assert: round-trip 4-byte binary payload via `dfdl_parser::parse_into_arena` and
        // stateless `crate::unparse_arena`.
        let wire: [u8; 4] = [0xAA, 0xBB, 0xCC, 0xDD];
        let mut arena = InfosetArena::new();
        let mut r = BitReader::new(
            SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse 4-byte big-endian `u32` into `arena`.
        dfdl_parser::parse_into_arena(&schema, &mut r, &mut arena).unwrap();

        let mut sink = VecByteSink::new();
        {
            // Wrap output sink in MSBF/BigEndian `BitWriter`.
            let mut w = BitWriter::new(
                &mut sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Unparse via public stateless entry point.
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        // Assert: exact 4-byte round-trip match.
        assert_eq!(sink.as_slice(), &wire);

        // Ineligible delimited-text schema delegates cleanly via `crate::unparse_arena`.
        let mut sb2 = SchemaBuilder::new();
        // Configure UTF-8 delimited text properties for fallback schema.
        let txt_p = ResolvedProperties {
            // Text representation requires general unparser delegation.
            representation: Representation::Text,
            // UTF-8 encoding.
            encoding: EncodingKind::Utf8,
            // Delimited length kind.
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        // Delimited string element `a`.
        let t1 = sb2
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Element `a` holding UTF-8 string value `"world"`.
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p.clone(),
            )
            .unwrap();
        // Add sequence separator so schema requires general engine delegation.
        let mut seq_p = txt_p.clone();
        // Static comma separator on the sequence.
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let tseq = sb2
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![t1],
                }),
                seq_p,
            )
            .unwrap();
        // Root element wrapping the delimited-text sequence.
        let troot = sb2
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element `root` wrapping separated sequence `tseq`.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(tseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p,
            )
            .unwrap();
        // Build semantic schema and assert direct-arena unparse is disabled.
        sb2.set_root(troot);
        let delim_schema = sb2.build_semantic().unwrap();
        assert!(!schema_supports_direct_arena_unparse(&delim_schema));
        // Parse `"world"` and verify `crate::unparse_arena` reproduces `"world"` via fallback.
        let mut delim_arena = InfosetArena::new();
        let mut r_delim = BitReader::new(
            SliceByteSource::new(b"world"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Populate `delim_arena` using stateless `dfdl_parser::parse_into_arena`.
        dfdl_parser::parse_into_arena(&delim_schema, &mut r_delim, &mut delim_arena).unwrap();
        let mut delim_sink = VecByteSink::new();
        {
            // Wrap fallback output sink in MSBF/BigEndian `BitWriter`.
            let mut w_delim = BitWriter::new(
                &mut delim_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Invoke `crate::unparse_arena` and exercise general-engine delegation.
            crate::unparse_arena(&delim_schema, &mut w_delim, &delim_arena).unwrap();
        }
        // Assert: delegated stateless unparse produces `"world"`.
        assert_eq!(delim_sink.as_slice(), b"world");
    }
}
