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
    ArenaElementState, ArenaNode, ArenaNodeId, ArenaValue, DfdlSimpleType, InfosetArena, ARENA_NONE,
};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_core::io::BitOrder;
use dfdl_core::kernel::ValidationMode;
use dfdl_core::types::QName;
use dfdl_kernel::shared::binary_scalar::extract_bool_reps;
use dfdl_kernel::shared::binary_scalar::{
    encode_aligned_int_slice, encode_bcd_layout_arena, encode_binary_boolean_bits,
    encode_fixed_ascii_padded, encode_fixed_ascii_padded_with_policy, encode_ieee_float32_bits,
    encode_ieee_float64_bits, needs_byte_swap_unparse,
};
use dfdl_sir::semantic::arena_eligibility::{
    decode_single_ascii_pad_byte, extract_ovc_count_sibling_local, static_ascii_initiator,
};
use dfdl_sir::semantic::{
    AlignedScalarOp, ChoiceUnparseMatch, ContentBoundary, ExprOrigin, FixedBinaryScalarCodec,
    FixedBinarySequencePlan, FusedAlignedOp, OccurrencePlan, PhysicalCodecPlan, RuntimeValue,
    SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_sir::types::{BinaryCalendarRep, NodeId, OccursCountKind, TextJustification, TextPadKind};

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
pub(super) struct ArenaChildCursor {
    /// Next unconsumed child index within the parent node, or `ARENA_NONE` at tail.
    pub(super) next_id: u32,
    /// Exclusive upper index bound when parent has `FLAG_CHILDREN_CONTIGUOUS` set, else `0`.
    pub(super) contiguous_end: u32,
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
    pub(super) fn of_parent(arena: &InfosetArena, parent_id: ArenaNodeId) -> Self {
        // Empty complex elements and invalid IDs both yield the `ARENA_NONE` sentinel.
        match arena.node(parent_id) {
            Some(n) if n.first_child != ARENA_NONE => {
                let contiguous_end = if n.children_contiguous() {
                    n.first_child.saturating_add(n.child_count)
                } else {
                    0
                };
                Self {
                    next_id: n.first_child,
                    contiguous_end,
                }
            }
            _ => Self {
                next_id: ARENA_NONE,
                contiguous_end: 0,
            },
        }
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
    pub(super) fn peek<'a>(&self, arena: &'a InfosetArena) -> Option<(ArenaNodeId, &'a ArenaNode)> {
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
    pub(super) fn take<'a>(
        &mut self,
        arena: &'a InfosetArena,
    ) -> Option<(ArenaNodeId, &'a ArenaNode)> {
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
pub(super) fn usize_to_arena_int(count: usize, st: DfdlSimpleType) -> Option<ArenaValue> {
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
            let w = usize::from(bits);
            // Require exact `DfdlSimpleType` to `ArenaValue` variant alignment.
            match (simple_type, val) {
                (DfdlSimpleType::Byte, ArenaValue::Byte(v)) => {
                    dfdl_kernel::shared::binary_scalar::signed_int_fits_bits(
                        i128::from(v),
                        w,
                        false,
                        false,
                    )
                }
                (DfdlSimpleType::Short, ArenaValue::Short(v)) => {
                    dfdl_kernel::shared::binary_scalar::signed_int_fits_bits(
                        i128::from(v),
                        w,
                        false,
                        false,
                    )
                }
                (DfdlSimpleType::Int, ArenaValue::Int(v)) => {
                    dfdl_kernel::shared::binary_scalar::signed_int_fits_bits(
                        i128::from(v),
                        w,
                        false,
                        false,
                    )
                }
                (DfdlSimpleType::Long, ArenaValue::Long(v)) => {
                    dfdl_kernel::shared::binary_scalar::signed_int_fits_bits(
                        i128::from(v),
                        w,
                        false,
                        false,
                    )
                }
                (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v)) => {
                    dfdl_kernel::shared::binary_scalar::unsigned_int_fits_bits(u64::from(v), w)
                }
                (DfdlSimpleType::UnsignedShort, ArenaValue::UnsignedShort(v)) => {
                    dfdl_kernel::shared::binary_scalar::unsigned_int_fits_bits(u64::from(v), w)
                }
                (DfdlSimpleType::UnsignedInt, ArenaValue::UnsignedInt(v)) => {
                    dfdl_kernel::shared::binary_scalar::unsigned_int_fits_bits(u64::from(v), w)
                }
                (DfdlSimpleType::UnsignedLong, ArenaValue::UnsignedLong(v)) => {
                    dfdl_kernel::shared::binary_scalar::unsigned_int_fits_bits(v, w)
                }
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
            replace_invalid,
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
                dfdl_kernel::shared::binary_scalar::fixed_ascii_bytes_fit_codec(
                    slice,
                    byte_len,
                    replace_invalid,
                    pad_byte,
                    justification,
                )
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
pub(super) fn count_parent_siblings(
    arena: &InfosetArena,
    parent_id: ArenaNodeId,
    local: &str,
) -> usize {
    let mut n: usize = 0;
    // Traverse linked children of `parent_id` without allocating a child vector.
    for (_, child) in arena.children(parent_id) {
        // Exclude hidden-group nodes and absent occurrences from infoset `fn:count`.
        if !child.is_hidden()
            && arena
                .node_name(child)
                .is_some_and(|nm| nm.local_name == local)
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
pub(super) struct DirectArenaUnparseValidation<'v> {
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
pub(super) struct DirectArenaUnparser<'a, 'v, BS: ByteSink + ?Sized> {
    /// Immutable lowered Semantic IR schema guiding traversal, framing, and codecs.
    pub(super) schema: &'a SemanticSchema,
    /// Borrowed bit-level output stream receiving encoded wire bits and bytes.
    pub(super) writer: &'a mut BitWriter<BS>,
    /// Forces member-by-member execution instead of `FixedBinarySequencePlan` fusion when `true`.
    pub(super) force_general_exec: bool,
    /// Counter incremented for each sequence executed via `FixedBinarySequencePlan`.
    pub(super) fused_sequence_hits: usize,
    /// Optional validation collector (`None` on fast `ValidationMode::Off` stateless runs).
    pub(super) validation: Option<DirectArenaUnparseValidation<'v>>,
    /// Maximum complex-element nesting depth (packed as `u32` to keep struct `<= 64` bytes).
    pub(super) max_nesting_depth: u32,
    /// Current complex-element nesting depth tracked against `max_nesting_depth`.
    pub(super) current_nesting_depth: u32,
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
    // Delegate schemas outside both direct-arena and hybrid bytecode paths.
    let bytecode_unparse_ok = schema.linear_bytecode().is_some_and(|p| p.unparse_eligible);
    if !schema_supports_direct_arena_unparse(schema) && !bytecode_unparse_ok {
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
        max_nesting_depth: u32::try_from(
            dfdl_core::limits::ResourceLimits::default().max_nesting_depth,
        )
        .unwrap_or(u32::MAX),
        current_nesting_depth: 0,
    };
    // Traverse and encode root element tree via direct fixed-binary bypass, linear bytecode, or recursive arena.
    if let Some(plan) = schema.linear_bytecode().filter(|p| p.unparse_eligible) {
        if let Some(dfr) = plan.direct_fixed_root {
            if arena.is_bound_to_qnames(&plan.qnames) {
                if let Some(root_node) = arena.node(root_arena_id) {
                    if root_node.name_id().0 == u32::from(dfr.root_qname_idx) {
                        if let Some(SemanticTermKind::Sequence(seq)) =
                            schema.semantic_term(dfr.seq_term_id).map(|t| &t.kind)
                        {
                            if let Some(ref fb) = seq.fixed_binary {
                                if runner
                                    .writer
                                    .position()
                                    .0
                                    .is_multiple_of(usize::from(dfr.align_bits).max(1))
                                    && runner.writer.bit_order() == dfr.bit_order
                                    && runner
                                        .writer
                                        .position()
                                        .0
                                        .is_multiple_of(fb.required_alignment_bits)
                                {
                                    let tbl = usize::from(dfr.name_table_idx);
                                    let name_ids = plan
                                        .fixed_seq_name_ids
                                        .get(tbl)
                                        .map(alloc::boxed::Box::as_ref);
                                    let fused_ops = plan
                                        .fixed_seq_fused_ops
                                        .get(tbl)
                                        .map(alloc::boxed::Box::as_ref);
                                    let mut cursor =
                                        ArenaChildCursor::of_parent(arena, root_arena_id);
                                    runner.arena_unparse_fixed_binary_seq(
                                        fb,
                                        name_ids,
                                        fused_ops,
                                        0,
                                        arena,
                                        &mut cursor,
                                    )?;
                                    if cursor.next_id != ARENA_NONE {
                                        return Err(DFDLError::new_static(
                                            DFDLErrorKind::Unparse,
                                            "Unparse Error: Unexpected trailing child elements in complex element",
                                        ));
                                    }
                                    return runner.writer.flush();
                                }
                            }
                        }
                    }
                }
            }
        }
        if plan.has_general_calls {
            let mut call_gen = |r: &mut DirectArenaUnparser<'_, '_, BS>,
                                term_id: NodeId,
                                wrapper: &dfdl_core::infoset::InfosetElement|
             -> DFDLResult<()> {
                let mut sub = UnparserEngine::new(r.schema, r.writer);
                sub.unparse_term(term_id, wrapper)
            };
            super::bytecode_vm::run_unparse_bytecode(
                &mut runner,
                plan,
                arena,
                root_arena_id,
                Some(&mut call_gen),
            )?;
        } else {
            super::bytecode_vm::run_unparse_bytecode(
                &mut runner,
                plan,
                arena,
                root_arena_id,
                None,
            )?;
        }
    } else {
        runner.arena_unparse_root(root_term_id, arena, root_arena_id)?;
    }
    // Flush any remaining sub-byte partial octet in `BitWriter` to the underlying sink.
    runner.writer.flush()
}

/// Lowered simple-element metadata passed to `UnparserEngine::arena_unparse_simple_member`.
struct ArenaSimpleMember<'a> {
    simple_type: DfdlSimpleType,
    codec: &'a PhysicalCodecPlan,
    occ: &'a OccurrencePlan,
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
        self.diagnostics.errors.clear();
        self.diagnostics.errors_dropped = 0;

        // Delegate non-eligible schemas (e.g., delimited text, variables, complex OVC) up-front.
        let bytecode_unparse_ok = !self.fused_telemetry.force_general_exec
            && self
                .schema
                .linear_bytecode()
                .is_some_and(|p| p.unparse_eligible);
        if !schema_supports_direct_arena_unparse(self.schema) && !bytecode_unparse_ok {
            // Materialize full `InfosetDocument` tree only when direct arena unparsing is unsupported.
            let doc = arena.to_document()?;
            // Stage sub-engine output in a temporary sink preserving caller `max_bytes` cap (`AUD-M10`).
            let mut buf_sink = match self.writer.sink().max_bytes() {
                Some(cap) => dfdl_core::io::VecByteSink::with_max_bytes(cap),
                None => dfdl_core::io::VecByteSink::new(),
            };
            let bit_order = self.writer.bit_order();
            let byte_order = self.writer.byte_order();
            let (total_bits, end_bo, val_errs) = {
                // Mirror configuration, registries, limits, and active variable state onto the sub-engine.
                let mut sub_writer =
                    dfdl_core::io::BitWriter::new(&mut buf_sink, bit_order, byte_order);
                let mut sub = UnparserEngine::new(self.schema, &mut sub_writer);
                sub.validation_mode = self.validation_mode;
                sub.function_registry = self.function_registry;
                sub.layer_registry = self.layer_registry;
                sub.fused_telemetry.force_general_exec = self.fused_telemetry.force_general_exec;
                sub.debug_trace = self.debug_trace;
                sub.limits = self.limits;
                sub.current_nesting_depth = self.current_nesting_depth;
                // Move variable map without cloning so runtime variable bindings remain preserved.
                sub.active_variable_map = self.active_variable_map.take();
                let res = sub.unparse_document_with_diagnostics(&doc);
                // Restore variable map and merge telemetry/warnings even before propagating errors.
                self.active_variable_map = sub.active_variable_map.take();
                self.diagnostics.errors_dropped = self
                    .diagnostics
                    .errors_dropped
                    .saturating_add(sub.diagnostics.errors_dropped);
                self.diagnostics
                    .warnings
                    .extend(core::mem::take(&mut sub.diagnostics.warnings));
                self.fused_telemetry.hits = self
                    .fused_telemetry
                    .hits
                    .saturating_add(sub.fused_telemetry.hits);
                self.fused_telemetry.fallbacks = self
                    .fused_telemetry
                    .fallbacks
                    .saturating_add(sub.fused_telemetry.fallbacks);
                let (_, errs) = res?;
                // Capture exact bit count and ending bit order before flushing sub-writer padding.
                let total_bits = sub_writer.position().0;
                let end_bo = sub_writer.bit_order();
                sub_writer.flush()?;
                (total_bits, end_bo, errs)
            };
            // Splice exact payload bits into `self.writer` so sub-byte outputs are never padded to 8 bits.
            crate::suspensions::write_bit_chunk(
                self.writer,
                buf_sink.as_slice(),
                total_bits,
                0,
                bit_order,
                end_bo,
            )?;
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
        let val_mode = self.validation_mode;
        let limits = self.limits;
        let fn_reg = self.function_registry;
        let layer_reg = self.layer_registry;
        let max_nesting_depth = self.limits.max_nesting_depth;
        let cur_nesting_depth = self.current_nesting_depth;
        let force_general_exec = self.fused_telemetry.force_general_exec;
        // Borrow validation buffers only when active validation is enabled and not suppressed.
        let validation =
            if val_mode != ValidationMode::Off && !self.suppress_stop_value_side_effects {
                Some(DirectArenaUnparseValidation {
                    errors: &mut self.diagnostics.errors,
                    dropped: &mut self.diagnostics.errors_dropped,
                })
            } else {
                None
            };
        // Execute stack-only runner in a limited scope so `self.writer` borrow ends before flush.
        let unparse_res = {
            let mut runner = DirectArenaUnparser {
                schema: self.schema,
                writer: self.writer,
                force_general_exec,
                fused_sequence_hits: 0,
                validation,
                max_nesting_depth: u32::try_from(max_nesting_depth).unwrap_or(u32::MAX),
                current_nesting_depth: u32::try_from(cur_nesting_depth).unwrap_or(u32::MAX),
            };
            let res = if !force_general_exec {
                if let Some(plan) = self.schema.linear_bytecode().filter(|p| p.unparse_eligible) {
                    if plan.has_general_calls {
                        let mut call_gen =
                            |r: &mut DirectArenaUnparser<'_, '_, dyn ByteSink + '_>,
                             term_id: NodeId,
                             wrapper: &dfdl_core::infoset::InfosetElement|
                             -> DFDLResult<()> {
                                let mut sub = UnparserEngine::new_from_dyn(r.schema, r.writer);
                                sub.validation_mode = val_mode;
                                sub.limits = limits;
                                sub.function_registry = fn_reg;
                                sub.layer_registry = layer_reg;
                                sub.current_nesting_depth = r.current_nesting_depth as usize;
                                let res = sub.unparse_term(term_id, wrapper);
                                if let Some(ref mut val_state) = r.validation {
                                    for err in core::mem::take(&mut sub.diagnostics.errors) {
                                        if dfdl_core::util::try_push(val_state.errors, err).is_err()
                                        {
                                            *val_state.dropped =
                                                val_state.dropped.saturating_add(1);
                                        }
                                    }
                                    *val_state.dropped = val_state
                                        .dropped
                                        .saturating_add(sub.diagnostics.errors_dropped);
                                }
                                res
                            };
                        super::bytecode_vm::run_unparse_bytecode(
                            &mut runner,
                            plan,
                            arena,
                            root_arena_id,
                            Some(&mut call_gen),
                        )
                    } else {
                        super::bytecode_vm::run_unparse_bytecode(
                            &mut runner,
                            plan,
                            arena,
                            root_arena_id,
                            None,
                        )
                    }
                } else {
                    runner.arena_unparse_root(root_term_id, arena, root_arena_id)
                }
            } else {
                runner.arena_unparse_root(root_term_id, arena, root_arena_id)
            };
            // Roll fused-sequence telemetry back into the parent engine before checking `res`.
            self.fused_telemetry.hits = self
                .fused_telemetry
                .hits
                .saturating_add(runner.fused_sequence_hits);
            res
        };
        unparse_res?;
        // Flush any final partial octet buffered in `self.writer` after root completion.
        self.writer.flush()?;

        // Drain collected validation diagnostics if validation was active; otherwise return empty.
        if self.validation_mode != ValidationMode::Off {
            Ok(core::mem::take(&mut self.diagnostics.errors))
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
    /// `ProcessingKind::NotByteAligned` is raised.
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
    #[inline(always)]
    pub(super) fn ensure_bit_order(&mut self, target: BitOrder) -> DFDLResult<()> {
        if self.writer.bit_order() != target {
            return self.switch_bit_order(target);
        }
        Ok(())
    }

    /// Switches the active `BitWriter` bit order on an 8-bit byte boundary (cold path).
    #[cold]
    #[inline(never)]
    fn switch_bit_order(&mut self, target: BitOrder) -> DFDLResult<()> {
        // Enforce byte-boundary alignment before altering `BitWriter` bit ordering.
        dfdl_kernel::shared::framing::check_bit_order_byte_boundary(self.writer.position().0)?;
        self.writer.set_bit_order(target);
        Ok(())
    }

    /// Applies left framing in normative DFDL 1.0 §12.1 order: alignment first, then `bitOrder`.
    ///
    /// Aligning before calling `ensure_bit_order` prevents spurious `NotByteAligned` errors when
    /// transitioning from a sub-byte MSBF element to a byte-aligned LSBF element (`AUD-F02`).
    #[inline]
    pub(super) fn arena_apply_left_framing(
        &mut self,
        align_bits: usize,
        fill_byte: u8,
        bit_order: BitOrder,
    ) -> DFDLResult<()> {
        self.arena_align_writer(align_bits, fill_byte)?;
        self.ensure_bit_order(bit_order)
    }

    /// Records a bounded non-fatal `Validation` diagnostic for `occursCountKind="expression"` bounds.
    pub(super) fn push_arena_occurs_validation(
        &mut self,
        term: &SemanticTerm,
        occ: &OccurrencePlan,
        count: usize,
    ) {
        let Some(ref mut val_state) = self.validation else {
            return;
        };
        if count < occ.min_occurs {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                term.name.local_name,
                count,
                occ.min_occurs
            );
            if dfdl_core::util::try_push(
                val_state.errors,
                DFDLError::new(DFDLErrorKind::Validation, &msg),
            )
            .is_err()
            {
                *val_state.dropped = val_state.dropped.saturating_add(1);
            }
        }
        if let Some(max) = occ.max_occurs {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    term.name.local_name,
                    count,
                    max
                );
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
        dfdl_kernel::shared::binary_scalar::write_ordered_binary_int_to(
            self.writer,
            raw_u64,
            bits,
            needs_byte_swap,
        )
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
    pub(super) fn validate_unparse_scalar(
        &mut self,
        term: &SemanticTerm,
        arena: &InfosetArena,
        av: &ArenaValue,
        elem_name: &QName,
    ) -> DFDLResult<()> {
        // Skip immediately on `ValidationMode::Off` runs.
        let Some(ref mut val_state) = self.validation else {
            return Ok(());
        };
        // Skip terms without any compiled validation plan.
        let Some(vplan) = self.schema.validation_plan(term.id) else {
            return Ok(());
        };
        // `string_as_xml` triggers XML schema string checks alongside explicit facets.
        if !dfdl_sir::semantic::SemanticSchema::plan_needs_scalar_validation(vplan, false) {
            return Ok(());
        }
        // Materialize `DfdlValue` lazily only for terms with active validation rules.
        let val = arena.to_dfdl_value(av);
        self.schema.validate_term_with_plan(
            term,
            vplan,
            &val,
            elem_name,
            None,
            false,
            val_state.errors,
            val_state.dropped,
        )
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
    pub(super) fn arena_write_initiator(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        // Resolve compiled static ASCII initiator bytes (`Some(&[])` when no initiator is set).
        let Some(lit) = static_ascii_initiator(self.schema, term) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Non-static initiator encountered on direct arena unparse path",
            ));
        };
        // Skip zero-byte writes when the element has no initiator.
        // Enforce 8-bit Mandatory Text Alignment before static ASCII initiators (`AUD-02`).
        if !lit.is_empty() {
            self.arena_align_writer(8, term.framing.fill_byte)?;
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
        let root_name = arena.node_name(root_node);
        if root_name != Some(&term.name) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected root element '{}', found '{}'",
                    term.name.local_name,
                    root_name.map_or("<unknown>", |n| n.local_name.as_str())
                ),
            ));
        }
        // Count the root element as depth 1 so `DirectArenaUnparser` matches `DirectArenaParser`.
        let next_depth = self.current_nesting_depth.saturating_add(1);
        if next_depth > self.max_nesting_depth {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: Unparser nesting depth exceeded",
            ));
        }
        self.current_nesting_depth = next_depth;
        let res = match &term.kind {
            // Root element with a complex type (sequence or choice child model group).
            SemanticTermKind::ComplexElement { child_id, .. } => {
                self.arena_unparse_one_complex(term, *child_id, arena, root_arena_id, root_node)
            }
            // Root element with a standalone simple type (no parent node).
            SemanticTermKind::SimpleElement {
                simple_type, codec, ..
            } => self.arena_unparse_one_simple(term, *simple_type, codec, arena, None, root_node),
            // Non-element terms cannot serve as the schema root.
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema root term must be an element",
            )),
        };
        self.current_nesting_depth = self.current_nesting_depth.saturating_sub(1);
        res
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
    pub(super) fn arena_unparse_term(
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
        // Enforce `max_nesting_depth` uniformly on all terms, matching `DirectArenaParser` (`AUD-M10`).
        let next_depth = self.current_nesting_depth.saturating_add(1);
        if next_depth > self.max_nesting_depth {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: Unparser nesting depth exceeded",
            ));
        }
        self.current_nesting_depth = next_depth;
        let res = (|| -> DFDLResult<()> {
            match &term.kind {
                // Unparse scalar element (single, fixed array, expression array, or OVC).
                SemanticTermKind::SimpleElement {
                    simple_type,
                    codec,
                    occurrence,
                    ..
                } => self.arena_unparse_simple_member(
                    term,
                    ArenaSimpleMember {
                        simple_type: *simple_type,
                        codec,
                        occ: occurrence,
                    },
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
                    // Apply the sequence's own left framing (alignment BEFORE bitOrder, §12.1 / `AUD-F02`).
                    self.arena_apply_left_framing(
                        term.framing.alignment_bits,
                        term.framing.fill_byte,
                        term.framing.bit_order,
                    )?;
                    // Enter fused `FixedBinarySequencePlan` ONLY when the post-alignment cursor
                    // already satisfies the plan's child-LCM alignment (`AUD-F01`).
                    if !self.force_general_exec {
                        if let Some(ref fb) = seq.fixed_binary {
                            if self
                                .writer
                                .position()
                                .0
                                .is_multiple_of(fb.required_alignment_bits)
                            {
                                return self.arena_unparse_fixed_binary_seq(
                                    fb,
                                    None,
                                    None,
                                    term.framing.fill_byte,
                                    arena,
                                    cursor,
                                );
                            }
                        }
                    }
                    // General member-by-member traversal across the sequence's child terms.
                    for mp in &seq.members {
                        self.arena_unparse_term(mp.member_id, arena, parent_id, cursor)?;
                    }
                    Ok(())
                }
                SemanticTermKind::Choice(ch) => {
                    // Apply choice-level framing (alignment BEFORE bitOrder), then dispatch branch.
                    self.arena_apply_left_framing(
                        term.framing.alignment_bits,
                        term.framing.fill_byte,
                        term.framing.bit_order,
                    )?;
                    // Empty `<xs:choice/>` is a legal no-op matching `UnparserEngine::unparse_choice_term` (`AUD-F06`).
                    if ch.branches.is_empty() {
                        return Ok(());
                    }
                    // Peek next child in `parent_id`; fall back to `default_empty_branch` when absent.
                    let Some((_, child)) = cursor.peek(arena) else {
                        if let Some(empty_id) = ch.default_empty_branch {
                            return self.arena_unparse_term(empty_id, arena, parent_id, cursor);
                        }
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Choice expected element occurrence in InfosetArena",
                        ));
                    };
                    let child_name = arena.node_name(child).ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "InfosetArena node ArenaNameId out of bounds",
                        )
                    })?;
                    // Resolve branch by element `QName`; UPA ambiguity is a Schema Definition Error.
                    let branch_id = match ch.select_unparse_branch(child_name) {
                        Some(ChoiceUnparseMatch::Unique(id)) => id,
                        Some(ChoiceUnparseMatch::Ambiguous { .. }) => {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Ambiguous choice branch match for element '{}'",
                                    child_name.local_name
                                ),
                            ));
                        }
                        None => {
                            if let Some(empty_id) = ch.default_empty_branch {
                                empty_id
                            } else {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Unparse,
                                    &alloc::format!(
                                        "Unparse Error: Choice found unexpected element '{}'",
                                        child_name.local_name
                                    ),
                                ));
                            }
                        }
                    };
                    self.arena_unparse_term(branch_id, arena, parent_id, cursor)
                }
                SemanticTermKind::GroupRef(gr) => {
                    // Apply group-reference framing (alignment BEFORE bitOrder) before delegating.
                    self.arena_apply_left_framing(
                        term.framing.alignment_bits,
                        term.framing.fill_byte,
                        term.framing.bit_order,
                    )?;
                    self.arena_unparse_term(gr.ultimate_target, arena, parent_id, cursor)
                }
            }
        })();
        self.current_nesting_depth = self.current_nesting_depth.saturating_sub(1);
        res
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
        let elem_name = arena.node_name(elem_node);
        if elem_name != Some(&term.name) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected element '{}', found '{}'",
                    term.name.local_name,
                    elem_name.map_or("<unknown>", |n| n.local_name.as_str())
                ),
            ));
        }
        // Apply complex-element framing (alignment BEFORE bitOrder, then initiator) before recording content start.
        self.arena_apply_left_framing(
            term.framing.alignment_bits,
            term.framing.fill_byte,
            term.framing.bit_order,
        )?;
        self.arena_write_initiator(term)?;

        // Track content start bit offset (excluding initiator) for `FixedBits` length enforcement.
        // Nesting depth is already incremented once by `arena_unparse_root` / `arena_unparse_term`.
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
            // Restore the enclosing complex element's `bitOrder` first so child LSBF/MSBF
            // transitions cannot corrupt trailing fill bits (`AUD-F06`).
            if written < exp_bits {
                self.ensure_bit_order(term.framing.bit_order)?;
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
        _parent_id: ArenaNodeId,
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
                // Per GFD.240 §16.1.4, unparsing MUST NOT evaluate `dfdl:occursCount`;
                // consume all consecutive matching infoset occurrences (scalars still expect 1).
                if occ.is_scalar {
                    Some(1)
                } else {
                    None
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

        let is_expr_array = occ.occurs_count_kind == OccursCountKind::Expression && !occ.is_scalar;
        let mut unparsed: usize = 0;
        // Per GFD.240 §16.1.4, `occursCountKind="expression"` arrays consume ALL consecutive
        // matching occurrences on unparse; `minOccurs`/`maxOccurs` are validation-only (`AUD-F06`).
        let max_limit = if is_expr_array {
            usize::MAX
        } else {
            fixed_target.or(occ.max_occurs).unwrap_or(usize::MAX)
        };
        // Consume consecutive matching complex siblings up to `max_limit`.
        while unparsed < max_limit {
            let Some((cid, cnode)) = cursor.peek(arena) else {
                // End of parent's child list stops the occurrence scan.
                break;
            };
            // Stop once the next sibling belongs to a subsequent member in the sequence.
            if arena.node_name(cnode) != Some(&term.name) {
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

        // Verify exact count for fixed/expression-scalar, validation-only for expression arrays,
        // or minimum bound for variable implicit arrays.
        if is_expr_array {
            // Match `lib.rs:2154` / `unordered.rs` (`P1-32` / `exprReqAbsentArray_01` TDML parity):
            // absent required expression arrays (`unparsed == 0 && minOccurs > 0`) fail with `Unparse`.
            if unparsed == 0 && occ.min_occurs > 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Required element '{}' (minOccurs={}) missing from infoset",
                        term.name.local_name,
                        occ.min_occurs
                    ),
                ));
            }
            self.push_arena_occurs_validation(term, occ, unparsed);
        } else if let Some(req) = fixed_target {
            if unparsed != req {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Element '{}' expected {} occurrences, found {}",
                        term.name.local_name,
                        req,
                        unparsed
                    ),
                ));
            }
        } else if unparsed < occ.min_occurs {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Element '{}' expected at least {} occurrences, found {}",
                    term.name.local_name,
                    occ.min_occurs,
                    unparsed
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
    fn arena_unparse_simple_member(
        &mut self,
        term: &SemanticTerm,
        member: ArenaSimpleMember<'_>,
        arena: &InfosetArena,
        parent_id: ArenaNodeId,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        let ArenaSimpleMember {
            simple_type,
            codec,
            occ,
        } = member;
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
                if arena.node_name(cnode) == Some(&term.name) {
                    let _ = cursor.take(arena);
                }
            }
            return self.arena_encode_simple_element_value(term, codec, arena, computed);
        }

        // Resolve exact occurrence count required for non-OVC simple members.
        // Per GFD.240 §16.1.4, `occursCountKind="expression"` arrays consume ALL consecutive
        // matching infoset children on unparse; `minOccurs`/`maxOccurs` are validation-only (`AUD-F06`).
        if occ.occurs_count_kind == OccursCountKind::Expression && !occ.is_scalar {
            let mut unparsed: usize = 0;
            while let Some((_, cnode)) = cursor.peek(arena) {
                if arena.node_name(cnode) != Some(&term.name) {
                    break;
                }
                if matches!(cnode.state, ArenaElementState::Absent) {
                    let _ = cursor.take(arena);
                    break;
                }
                let Some((_, node)) = cursor.take(arena) else {
                    break;
                };
                self.arena_unparse_one_simple(
                    term,
                    simple_type,
                    codec,
                    arena,
                    Some(parent_id),
                    node,
                )?;
                unparsed = unparsed.saturating_add(1);
            }
            // Match `lib.rs:2154` / `unordered.rs` (`P1-32` / `exprReqAbsentArray_01` TDML parity):
            // absent required expression arrays (`unparsed == 0 && minOccurs > 0`) fail with `Unparse`.
            if unparsed == 0 && occ.min_occurs > 0 {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Required element '{}' (minOccurs={}) missing from infoset",
                        term.name.local_name,
                        occ.min_occurs
                    ),
                ));
            }
            self.push_arena_occurs_validation(term, occ, unparsed);
            return Ok(());
        }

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
                // Scalar `occursCountKind="expression"` (`minOccurs=1, maxOccurs=1`) always writes once.
                1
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
            self.arena_unparse_one_simple(term, simple_type, codec, arena, Some(parent_id), node)?;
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
        let node_name = arena.node_name(node);
        if node_name != Some(&term.name) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected element '{}', found '{}'",
                    term.name.local_name,
                    node_name.map_or("<unknown>", |n| n.local_name.as_str())
                ),
            ));
        }
        // Handle `ArenaElementState::Empty` for `xs:string` and `xs:hexBinary` identically to
        // general unparsing (`AUD-02`); reject `Absent`/`Nil`/`NoValue` on scalar positions.
        let av = match node.state {
            ArenaElementState::Value(av) => av,
            ArenaElementState::Empty => {
                // Validate empty `xs:hexBinary` / `xs:string` scalars against facets/`@fixed` (`AUD-M10`).
                if matches!(
                    *codec,
                    PhysicalCodecPlan::BinaryHex { .. } | PhysicalCodecPlan::TextString { .. }
                ) {
                    let empty_av = match *codec {
                        PhysicalCodecPlan::BinaryHex { .. } => {
                            ArenaValue::HexBinary(dfdl_core::infoset::ArenaBytesSpan {
                                offset: 0,
                                len: 0,
                            })
                        }
                        _ => ArenaValue::String(dfdl_core::infoset::ArenaBytesSpan {
                            offset: 0,
                            len: 0,
                        }),
                    };
                    self.validate_unparse_scalar(term, arena, &empty_av, &term.name)?;
                }
                return match *codec {
                    PhysicalCodecPlan::BinaryHex {
                        explicit_bits: Some(bits),
                        ..
                    } => {
                        let expected_bytes = bits / 8;
                        if let Some(max_hex) = self.schema.max_hex_binary_length_in_bytes() {
                            if expected_bytes > max_hex {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::ImplementationLimit,
                                    "Implementation Limit: hexBinary length exceeds max_hex_binary_length_in_bytes",
                                ));
                            }
                        }
                        self.arena_apply_left_framing(
                            term.framing.alignment_bits,
                            term.framing.fill_byte,
                            term.framing.bit_order,
                        )?;
                        self.arena_write_initiator(term)?;
                        let fb = term.framing.fill_byte;
                        let pad_buf = [fb; 64];
                        let mut rem = expected_bytes;
                        while rem > 0 {
                            let chunk = rem.min(pad_buf.len());
                            if let Some(slice) = pad_buf.get(..chunk) {
                                self.writer.write_bytes(slice)?;
                            }
                            rem = rem.saturating_sub(chunk);
                        }
                        Ok(())
                    }
                    PhysicalCodecPlan::TextString {
                        fixed_bit_length: Some(bits),
                        ..
                    } => {
                        let len_usize = bits / 8;
                        self.arena_apply_left_framing(
                            term.framing.alignment_bits,
                            term.framing.fill_byte,
                            term.framing.bit_order,
                        )?;
                        self.arena_align_writer(8, term.framing.fill_byte)?;
                        self.arena_write_initiator(term)?;
                        let tf = term.text_format(self.schema);
                        let (pad_byte, justification) = match (term.framing.text_pad_kind, tf) {
                            (TextPadKind::PadChar, Some(t)) => (
                                decode_single_ascii_pad_byte(&t.text_pad_char),
                                t.text_string_justification,
                            ),
                            (TextPadKind::PadChar, None) => (Some(b' '), TextJustification::Left),
                            _ => (Some(term.framing.fill_byte), TextJustification::Left),
                        };
                        let mut stack = [0u8; 64];
                        if let Some(dst) = stack.get_mut(..len_usize) {
                            if !encode_fixed_ascii_padded(dst, "", pad_byte, justification) {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Unparse,
                                    "Unparse Error: ASCII string length/padding mismatch",
                                ));
                            }
                            self.writer.write_bytes(dst)
                        } else {
                            let mut heap = alloc::vec![0u8; len_usize];
                            if !encode_fixed_ascii_padded(&mut heap, "", pad_byte, justification) {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Unparse,
                                    "Unparse Error: ASCII string length/padding mismatch",
                                ));
                            }
                            self.writer.write_bytes(&heap)
                        }
                    }
                    _ => Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Element '{}' has no scalar value",
                            term.name.local_name
                        ),
                    )),
                };
            }
            _ => {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Element '{}' has no scalar value",
                        term.name.local_name
                    ),
                ));
            }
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
    pub(super) fn arena_encode_simple_element_value(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        arena: &InfosetArena,
        av: ArenaValue,
    ) -> DFDLResult<()> {
        // Step 1: validate scalar value before writing any framing or payload bits.
        self.validate_unparse_scalar(term, arena, &av, &term.name)?;
        // Step 2: align writer to element's `dfdl:alignment` BEFORE switching `dfdl:bitOrder` (`AUD-F02`).
        self.arena_apply_left_framing(
            term.framing.alignment_bits,
            term.framing.fill_byte,
            term.framing.bit_order,
        )?;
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
    pub(super) fn arena_write_simple_codec(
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
                let raw_u64 =
                    arena_int_for_simple_type(av, simple_type, bits).ok_or_else(|| {
                        err_mismatch(
                            "Unparse Error: Integer value does not match element type/width",
                        )
                    })?;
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
                    _ => Err(err_mismatch(
                        "Unparse Error: Expected IEEE float/double value",
                    )),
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
                // Explicit `xs:hexBinary` pads short values with `fillByte` and rejects overlong values.
                let expected_bytes = bits / 8;
                // Enforce `max_hex_binary_length_in_bytes` consistently with general unparsing (`AUD-02`).
                if let Some(max_hex) = self.schema.max_hex_binary_length_in_bytes() {
                    if expected_bytes > max_hex || raw.len() > max_hex {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: hexBinary length exceeds max_hex_binary_length_in_bytes",
                        ));
                    }
                }
                if raw.len() > expected_bytes {
                    return Err(err_mismatch("Unparse Error: hexBinary length mismatch"));
                }
                self.writer.write_bytes(raw)?;
                if raw.len() < expected_bytes {
                    let pad_len = expected_bytes.saturating_sub(raw.len());
                    let fb = term.framing.fill_byte;
                    let pad_buf = [fb; 64];
                    let mut rem = pad_len;
                    while rem > 0 {
                        let chunk = rem.min(pad_buf.len());
                        if let Some(slice) = pad_buf.get(..chunk) {
                            self.writer.write_bytes(slice)?;
                        }
                        rem = rem.saturating_sub(chunk);
                    }
                }
                Ok(())
            }
            PhysicalCodecPlan::TextString {
                fixed_bit_length: Some(bits),
                ..
            } => {
                // Reject non-string variants before reading the raw arena string span.
                let ArenaValue::String(span) = av else {
                    return Err(err_mismatch("Unparse Error: Expected string value"));
                };
                let raw = arena.bytes_span(span);
                let len_usize = bits / 8;
                // Zero-copy fast path skipping `from_utf8` when the ASCII bytes match exact width.
                if raw.len() == len_usize && raw.is_ascii() {
                    return self.writer.write_bytes(raw);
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
                    // `TextPadKind::None` with a defined `fillByte` fills trailing unused bytes
                    // with `fillByte` (DFDL §13.2.1), matching general `padding.rs`.
                    _ => (Some(term.framing.fill_byte), TextJustification::Left),
                };
                // Fast ASCII padding path bypassing `from_utf8` for <= 64-byte fixed fields.
                if raw.len() < len_usize && raw.is_ascii() {
                    if let Some(pb) = pad_byte {
                        let mut stack = [pb; 64];
                        if let Some(dst) = stack.get_mut(..len_usize) {
                            let pad_count = len_usize.saturating_sub(raw.len());
                            let off = match justification {
                                TextJustification::Left => Some(0),
                                TextJustification::Right => Some(pad_count),
                                TextJustification::Center => Some(pad_count.div_ceil(2)),
                                TextJustification::None => None,
                            };
                            if let Some(start) = off {
                                let end = start.saturating_add(raw.len());
                                if let Some(target) = dst.get_mut(start..end) {
                                    target.copy_from_slice(raw);
                                    return self.writer.write_bytes(dst);
                                }
                            }
                        }
                    }
                }
                let s = arena.str_span(span);
                let replace_invalid = !term.framing.encoding_error_policy_error;
                // Stage padded fixed ASCII in a 64-byte stack buffer; allocate only for longer fields.
                let mut stack = [0u8; 64];
                if let Some(dst) = stack.get_mut(..len_usize) {
                    if !encode_fixed_ascii_padded_with_policy(
                        dst,
                        s,
                        pad_byte,
                        justification,
                        replace_invalid,
                    ) {
                        return Err(err_mismatch(
                            "Unparse Error: ASCII string length/padding mismatch",
                        ));
                    }
                    self.writer.write_bytes(dst)
                } else {
                    // Heap-allocate staging buffer only when fixed string exceeds 64 bytes.
                    let mut heap = alloc::vec![0u8; len_usize];
                    if !encode_fixed_ascii_padded_with_policy(
                        &mut heap,
                        s,
                        pad_byte,
                        justification,
                        replace_invalid,
                    ) {
                        return Err(err_mismatch(
                            "Unparse Error: ASCII string length/padding mismatch",
                        ));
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
    pub(super) fn arena_unparse_fixed_binary_seq(
        &mut self,
        fb: &FixedBinarySequencePlan,
        step_name_ids: Option<&[u32]>,
        fused_ops: Option<&[FusedAlignedOp]>,
        _fill_byte: u8,
        arena: &InfosetArena,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        // Caller must already sit on a multiple of `fb.required_alignment_bits`; never emit
        // bogus sequence-entry padding to satisfy child LCM alignment (`AUD-F01`).
        if !self
            .writer
            .position()
            .0
            .is_multiple_of(fb.required_alignment_bits)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Fused fixed-binary sequence unparser entered at misaligned bit position",
            ));
        }
        // Switch `BitWriter` bit order only when the sequence's bit order differs.
        if self.writer.bit_order() != fb.bit_order {
            self.ensure_bit_order(fb.bit_order)?;
        }

        let validate = self.validation.is_some();

        // Fast zero-allocation chunked slice path when byte-aligned (supports arbitrary sizes).
        if fb.all_byte_aligned && self.writer.position().0.is_multiple_of(8) && !validate {
            let total_bytes = fb.total_bits / 8;
            if total_bytes <= 256 {
                if let Some(fops) = fused_ops.filter(|f| !f.is_empty()) {
                    let res = if total_bytes <= 64 {
                        let mut buf = [0u8; 64];
                        let dst = buf.get_mut(..total_bytes).unwrap_or(&mut []);
                        let r = self.arena_unparse_aligned_ops(fb, fops, arena, cursor, dst);
                        if r.is_ok() {
                            self.writer.write_bytes(dst)?;
                        }
                        r
                    } else {
                        let mut buf = [0u8; 256];
                        let dst = buf.get_mut(..total_bytes).unwrap_or(&mut []);
                        let r = self.arena_unparse_aligned_ops(fb, fops, arena, cursor, dst);
                        if r.is_ok() {
                            self.writer.write_bytes(dst)?;
                        }
                        r
                    };
                    res?;
                    self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
                    return Ok(());
                }
            }
        }
        self.arena_unparse_fixed_binary_seq_general(fb, step_name_ids, arena, cursor)
    }

    /// Outlined legacy 256B `fb.steps` chunked + bit-level + validation path, keeping the hot
    /// `aligned_ops` entry frame small in L1I and stack memory.
    #[inline(never)]
    fn arena_unparse_fixed_binary_seq_general(
        &mut self,
        fb: &FixedBinarySequencePlan,
        step_name_ids: Option<&[u32]>,
        arena: &InfosetArena,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        let validate = self.validation.is_some();
        let bytes_slab = arena.bytes_slab();
        if fb.all_byte_aligned && self.writer.position().0.is_multiple_of(8) && !validate {
            let mut stack_buf = [0u8; 256];
            let mut off: usize = 0;

            for (step_idx, step) in fb.steps.iter().enumerate() {
                let step_name_id = step_name_ids.and_then(|ids| ids.get(step_idx).copied());
                // Exact byte count per occurrence (`fb.all_byte_aligned` guarantees `bits_per_occ % 8 == 0`).
                let occ_bytes = step.bits_per_occ / 8;
                if occ_bytes > stack_buf.len() {
                    // Flush pending buffered prefix before large direct write (e.g., long string).
                    if off > 0 {
                        self.writer
                            .write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                        off = 0;
                    }
                    // Emit oversized step occurrences individually via the unbuffered step writer.
                    for _occ in 0..step.repeat_count {
                        let (_, node) =
                            take_expected_step_node(arena, cursor, &step.name, step_name_id)?;
                        let av = extract_arena_scalar(node, &step.name)?;
                        self.arena_write_unbuffered_step(
                            fb,
                            &step.codec,
                            step.bits_per_occ,
                            arena,
                            av,
                        )?;
                    }
                    continue;
                }

                for _occ in 0..step.repeat_count {
                    // Pop next child and confirm element QName (u32 ID fast path) + scalar state.
                    let (_, node) =
                        take_expected_step_node(arena, cursor, &step.name, step_name_id)?;
                    let av = extract_arena_scalar(node, &step.name)?;
                    // Flush staging buffer when adding `occ_bytes` would exceed 256 bytes.
                    if off.saturating_add(occ_bytes) > stack_buf.len() {
                        self.writer
                            .write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                        off = 0;
                    }
                    // Borrow writable staging slice `[off .. off + occ_bytes]`.
                    let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes)) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Stack staging slice overflow",
                        ));
                    };
                    // Fold type/range/ASCII validation directly into the single encode match arm
                    // (eliminates redundant `arena_value_fits_codec` + double `from_utf8`/`is_ascii`).
                    let ok = match step.codec {
                        // Signed/unsigned integer validated and written directly into aligned bytes.
                        FixedBinaryScalarCodec::Int {
                            simple_type,
                            byte_order,
                            bits,
                            ..
                        } => {
                            let raw_opt =
                                arena_int_for_simple_type(av, simple_type, usize::from(bits));
                            if let Some(raw_u64) = raw_opt {
                                encode_aligned_int_slice(dst, raw_u64, byte_order)
                            } else {
                                false
                            }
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
                                    false
                                }
                            } else {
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
                                    false
                                }
                            } else {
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
                                false
                            }
                        }
                        // Fixed-length ASCII string encoded directly from `bytes_slab` with zero `from_utf8`.
                        FixedBinaryScalarCodec::FixedAsciiString {
                            replace_invalid,
                            pad_byte,
                            justification,
                            ..
                        } => {
                            if let ArenaValue::String(span) = av {
                                let start = span.offset as usize;
                                let end = start.saturating_add(span.len as usize);
                                if let Some(raw) = bytes_slab.get(start..end) {
                                    if raw.is_ascii() && raw.len() <= dst.len() {
                                        let pad_count = dst.len().saturating_sub(raw.len());
                                        if pad_count == 0 {
                                            dst.copy_from_slice(raw);
                                            true
                                        } else if let Some(pad) = pad_byte {
                                            let off_pad = match justification {
                                                TextJustification::Left => 0,
                                                TextJustification::Right => pad_count,
                                                TextJustification::Center => pad_count.div_ceil(2),
                                                TextJustification::None => usize::MAX,
                                            };
                                            let tail_start = off_pad.saturating_add(raw.len());
                                            if tail_start <= dst.len() {
                                                if off_pad > 0 {
                                                    if let Some(pre) = dst.get_mut(..off_pad) {
                                                        pre.fill(pad);
                                                    }
                                                }
                                                if tail_start < dst.len() {
                                                    if let Some(post) = dst.get_mut(tail_start..) {
                                                        post.fill(pad);
                                                    }
                                                }
                                                if let Some(t) = dst.get_mut(off_pad..tail_start) {
                                                    t.copy_from_slice(raw);
                                                    true
                                                } else {
                                                    false
                                                }
                                            } else {
                                                false
                                            }
                                        } else {
                                            false
                                        }
                                    } else if replace_invalid {
                                        if let Ok(s) = core::str::from_utf8(raw) {
                                            encode_fixed_ascii_padded_with_policy(
                                                dst,
                                                s,
                                                pad_byte,
                                                justification,
                                                true,
                                            )
                                        } else {
                                            false
                                        }
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                        // Packed BCD calendar field encoded via schema's precompiled `BcdNumericLayout`.
                        FixedBinaryScalarCodec::BinaryBcdCalendar {
                            simple_type,
                            calendar_id,
                            ..
                        } => {
                            let type_ok = matches!(
                                (simple_type, av),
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
                            );
                            type_ok
                                && self
                                    .schema
                                    .calendar(calendar_id)
                                    .and_then(|cal| cal.bcd_layout.as_ref())
                                    .is_some_and(|layout| {
                                        encode_bcd_layout_arena(layout, &av, bytes_slab, dst)
                                    })
                        }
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
                self.writer
                    .write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
            }
            // Record fused-sequence execution hit before returning.
            self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
            return Ok(());
        }

        // Bit-level or validation-enabled fused loop.
        // Increment hit telemetry regardless of whether stack staging was used.
        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
        for (step_idx, step) in fb.steps.iter().enumerate() {
            let step_name_id = step_name_ids.and_then(|ids| ids.get(step_idx).copied());
            // Only resolve `SemanticTerm` when validation is active and this step carries facets.
            let step_term = if validate && step.has_facets {
                self.schema.semantic_term(step.term_id)
            } else {
                None
            };
            for _occ in 0..step.repeat_count {
                // Consume expected child node and verify it holds a scalar `ArenaValue`.
                let (_, node) = take_expected_step_node(arena, cursor, &step.name, step_name_id)?;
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
                    self.validate_unparse_scalar(sterm, arena, &av, &step.name)?;
                }
                // Emit unbuffered scalar step at current bitstream alignment.
                self.arena_write_unbuffered_step(fb, &step.codec, step.bits_per_occ, arena, av)?;
            }
        }
        Ok(())
    }

    /// Cold error constructors keeping `alloc::fmt` / `String` temporaries off the hot stack frame.
    #[cold]
    #[inline(never)]
    fn aligned_missing_elem_err(fb: &FixedBinarySequencePlan, step_idx: usize) -> DFDLError {
        let local = fb
            .steps
            .get(step_idx)
            .map_or("<unknown>", |s| s.name.local_name.as_str());
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Missing expected element '{local}'"),
        )
    }

    #[cold]
    #[inline(never)]
    fn aligned_unexpected_elem_err(
        fb: &FixedBinarySequencePlan,
        arena: &InfosetArena,
        node: &ArenaNode,
        step_idx: usize,
    ) -> DFDLError {
        let local = fb
            .steps
            .get(step_idx)
            .map_or("<unknown>", |s| s.name.local_name.as_str());
        let got = arena
            .node_name(node)
            .map_or("<unknown>", |q| q.local_name.as_str());
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Expected element '{local}', found '{got}'"),
        )
    }

    #[cold]
    #[inline(never)]
    fn aligned_non_scalar_err(fb: &FixedBinarySequencePlan, step_idx: usize) -> DFDLError {
        let local = fb
            .steps
            .get(step_idx)
            .map_or("<unknown>", |s| s.name.local_name.as_str());
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Element '{local}' has no scalar value"),
        )
    }

    #[cold]
    #[inline(never)]
    fn aligned_encode_err(fb: &FixedBinarySequencePlan, step_idx: usize) -> DFDLError {
        let local = fb
            .steps
            .get(step_idx)
            .map_or("<unknown>", |s| s.name.local_name.as_str());
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Failed to encode fixed-binary field '{local}'"),
        )
    }

    /// Inlined zero-call node popper replacing the outlined `916 B` closure.
    #[inline(always)]
    fn take_aligned_node(
        fb: &FixedBinarySequencePlan,
        arena: &InfosetArena,
        nodes: &[ArenaNode],
        cur_id: &mut u32,
        expected_nid: u32,
        step_idx: usize,
    ) -> DFDLResult<ArenaValue> {
        let Some(node) = nodes.get(*cur_id as usize) else {
            return Err(Self::aligned_missing_elem_err(fb, step_idx));
        };
        if node.name_id().0 != expected_nid {
            return Err(Self::aligned_unexpected_elem_err(fb, arena, node, step_idx));
        }
        *cur_id = node.next_sibling;
        match node.state {
            ArenaElementState::Value(av) => Ok(av),
            _ => Err(Self::aligned_non_scalar_err(fb, step_idx)),
        }
    }

    /// Encodes 16-byte `FusedAlignedOp` steps linearly from a contiguous `FLAG_CHILDREN_CONTIGUOUS`
    /// node slice, breaking the 4-cycle `next_sibling` pointer-chasing dependency chain.
    ///
    /// Falls back to [`Self::arena_unparse_aligned_ops_linked`] for non-contiguous or truncated
    /// arenas so error reporting stays byte-for-byte identical.
    #[inline(never)]
    fn arena_unparse_aligned_ops(
        &self,
        fb: &FixedBinarySequencePlan,
        fused_ops: &[FusedAlignedOp],
        arena: &InfosetArena,
        cursor: &mut ArenaChildCursor,
        out: &mut [u8],
    ) -> DFDLResult<()> {
        let nodes = arena.nodes_slice();
        let bytes_slab = arena.bytes_slab();
        let start = cursor.next_id as usize;
        let end_opt = start.checked_add(fb.total_occurrences);
        let Some(seq_nodes) = end_opt.and_then(|end| {
            if cursor.next_id < cursor.contiguous_end && end <= cursor.contiguous_end as usize {
                nodes.get(start..end)
            } else {
                None
            }
        }) else {
            return self.arena_unparse_aligned_ops_linked(fb, fused_ops, arena, cursor, out);
        };

        let mut node_idx: usize = 0;
        let mut off: usize = 0;
        for (step_idx, aop) in fused_ops.iter().enumerate() {
            let expected_nid = aop.name_id;
            let occ_bytes = usize::from(aop.byte_len);
            let rep = usize::from(aop.repeat_count);
            let step_bytes = aop.step_bytes as usize;
            let Some(step_dst) = out.get_mut(off..off.saturating_add(step_bytes)) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Aligned unparse staging slice overflow",
                ));
            };

            if rep > 1 {
                let Some(arr_nodes) = seq_nodes.get(node_idx..node_idx.saturating_add(rep)) else {
                    return Err(Self::aligned_missing_elem_err(fb, step_idx));
                };
                macro_rules! encode_arr {
                    ($chunks:expr, $pat:path, $conv:expr) => {{
                        for (dst, node) in $chunks.zip(arr_nodes.iter()) {
                            if node.name_id().0 != expected_nid {
                                return Err(Self::aligned_unexpected_elem_err(
                                    fb, arena, node, step_idx,
                                ));
                            }
                            let ArenaElementState::Value($pat(v)) = node.state else {
                                return Err(Self::aligned_encode_err(fb, step_idx));
                            };
                            *dst = $conv(v);
                        }
                        node_idx = node_idx.saturating_add(rep);
                        off = off.saturating_add(step_bytes);
                        continue;
                    }};
                }
                match aop.op {
                    AlignedScalarOp::U32Be => encode_arr!(
                        step_dst.as_chunks_mut::<4>().0.iter_mut(),
                        ArenaValue::UnsignedInt,
                        u32::to_be_bytes
                    ),
                    AlignedScalarOp::U32Le => encode_arr!(
                        step_dst.as_chunks_mut::<4>().0.iter_mut(),
                        ArenaValue::UnsignedInt,
                        u32::to_le_bytes
                    ),
                    AlignedScalarOp::I32Be => encode_arr!(
                        step_dst.as_chunks_mut::<4>().0.iter_mut(),
                        ArenaValue::Int,
                        i32::to_be_bytes
                    ),
                    AlignedScalarOp::I32Le => encode_arr!(
                        step_dst.as_chunks_mut::<4>().0.iter_mut(),
                        ArenaValue::Int,
                        i32::to_le_bytes
                    ),
                    AlignedScalarOp::U16Be => encode_arr!(
                        step_dst.as_chunks_mut::<2>().0.iter_mut(),
                        ArenaValue::UnsignedShort,
                        u16::to_be_bytes
                    ),
                    AlignedScalarOp::U8 => {
                        encode_arr!(step_dst.iter_mut(), ArenaValue::UnsignedByte, |v: u8| v)
                    }
                    _ => {}
                }
                let mut local_off: usize = 0;
                for node in arr_nodes {
                    if node.name_id().0 != expected_nid {
                        return Err(Self::aligned_unexpected_elem_err(fb, arena, node, step_idx));
                    }
                    let ArenaElementState::Value(av) = node.state else {
                        return Err(Self::aligned_non_scalar_err(fb, step_idx));
                    };
                    let Some(dst) =
                        step_dst.get_mut(local_off..local_off.saturating_add(occ_bytes))
                    else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Aligned unparse occurrence slice overflow",
                        ));
                    };
                    if !Self::encode_single_aligned_op(
                        self.schema,
                        fb,
                        step_idx,
                        aop.op,
                        av,
                        bytes_slab,
                        dst,
                    ) {
                        return Err(Self::aligned_encode_err(fb, step_idx));
                    }
                    local_off = local_off.saturating_add(occ_bytes);
                }
                node_idx = node_idx.saturating_add(rep);
                off = off.saturating_add(step_bytes);
                continue;
            }

            let Some(node) = seq_nodes.get(node_idx) else {
                return Err(Self::aligned_missing_elem_err(fb, step_idx));
            };
            if node.name_id().0 != expected_nid {
                return Err(Self::aligned_unexpected_elem_err(fb, arena, node, step_idx));
            }
            let ArenaElementState::Value(av) = node.state else {
                return Err(Self::aligned_non_scalar_err(fb, step_idx));
            };
            if !Self::encode_single_aligned_op(
                self.schema,
                fb,
                step_idx,
                aop.op,
                av,
                bytes_slab,
                step_dst,
            ) {
                return Err(Self::aligned_encode_err(fb, step_idx));
            }
            node_idx = node_idx.saturating_add(1);
            off = off.saturating_add(step_bytes);
        }
        let end = start.saturating_add(fb.total_occurrences);
        cursor.next_id = if end < cursor.contiguous_end as usize {
            end as u32
        } else {
            ARENA_NONE
        };
        Ok(())
    }

    /// Cold linked-list fallback for [`Self::arena_unparse_aligned_ops`] when children are
    /// non-contiguous or fewer than `fb.total_occurrences` remain.
    #[cold]
    #[inline(never)]
    fn arena_unparse_aligned_ops_linked(
        &self,
        fb: &FixedBinarySequencePlan,
        fused_ops: &[FusedAlignedOp],
        arena: &InfosetArena,
        cursor: &mut ArenaChildCursor,
        out: &mut [u8],
    ) -> DFDLResult<()> {
        let nodes = arena.nodes_slice();
        let bytes_slab = arena.bytes_slab();
        let mut cur = cursor.next_id;
        let mut off: usize = 0;

        for (step_idx, aop) in fused_ops.iter().enumerate() {
            let expected_nid = aop.name_id;
            let occ_bytes = usize::from(aop.byte_len);
            let rep = usize::from(aop.repeat_count);
            let step_bytes = aop.step_bytes as usize;
            let Some(step_dst) = out.get_mut(off..off.saturating_add(step_bytes)) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Aligned unparse staging slice overflow",
                ));
            };

            let mut local_off: usize = 0;
            for _ in 0..rep {
                let av =
                    Self::take_aligned_node(fb, arena, nodes, &mut cur, expected_nid, step_idx)?;
                let Some(dst) = step_dst.get_mut(local_off..local_off.saturating_add(occ_bytes))
                else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Aligned unparse occurrence slice overflow",
                    ));
                };
                if !Self::encode_single_aligned_op(
                    self.schema,
                    fb,
                    step_idx,
                    aop.op,
                    av,
                    bytes_slab,
                    dst,
                ) {
                    return Err(Self::aligned_encode_err(fb, step_idx));
                }
                local_off = local_off.saturating_add(occ_bytes);
            }
            off = off.saturating_add(step_bytes);
        }
        cursor.next_id = cur;
        Ok(())
    }

    /// Encodes one occurrence of `AlignedScalarOp` into `dst`, returning `false` on type/width mismatch.
    #[inline(always)]
    fn encode_single_aligned_op(
        schema: &SemanticSchema,
        fb: &FixedBinarySequencePlan,
        step_idx: usize,
        op: AlignedScalarOp,
        av: ArenaValue,
        bytes_slab: &[u8],
        dst: &mut [u8],
    ) -> bool {
        match op {
            AlignedScalarOp::U8 => match (av, dst.first_mut()) {
                (ArenaValue::UnsignedByte(v), Some(b)) => {
                    *b = v;
                    true
                }
                _ => false,
            },
            AlignedScalarOp::I8 => match (av, dst.first_mut()) {
                (ArenaValue::Byte(v), Some(b)) => {
                    *b = v as u8;
                    true
                }
                _ => false,
            },
            AlignedScalarOp::U16Be => match (av, dst.first_chunk_mut::<2>()) {
                (ArenaValue::UnsignedShort(v), Some(c)) => {
                    *c = v.to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::U16Le => match (av, dst.first_chunk_mut::<2>()) {
                (ArenaValue::UnsignedShort(v), Some(c)) => {
                    *c = v.to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::I16Be => match (av, dst.first_chunk_mut::<2>()) {
                (ArenaValue::Short(v), Some(c)) => {
                    *c = v.to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::I16Le => match (av, dst.first_chunk_mut::<2>()) {
                (ArenaValue::Short(v), Some(c)) => {
                    *c = v.to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::U32Be => match (av, dst.first_chunk_mut::<4>()) {
                (ArenaValue::UnsignedInt(v), Some(c)) => {
                    *c = v.to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::U32Le => match (av, dst.first_chunk_mut::<4>()) {
                (ArenaValue::UnsignedInt(v), Some(c)) => {
                    *c = v.to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::I32Be => match (av, dst.first_chunk_mut::<4>()) {
                (ArenaValue::Int(v), Some(c)) => {
                    *c = v.to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::I32Le => match (av, dst.first_chunk_mut::<4>()) {
                (ArenaValue::Int(v), Some(c)) => {
                    *c = v.to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::U64Be => match (av, dst.first_chunk_mut::<8>()) {
                (ArenaValue::UnsignedLong(v), Some(c)) => {
                    *c = v.to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::U64Le => match (av, dst.first_chunk_mut::<8>()) {
                (ArenaValue::UnsignedLong(v), Some(c)) => {
                    *c = v.to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::I64Be => match (av, dst.first_chunk_mut::<8>()) {
                (ArenaValue::Long(v), Some(c)) => {
                    *c = v.to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::I64Le => match (av, dst.first_chunk_mut::<8>()) {
                (ArenaValue::Long(v), Some(c)) => {
                    *c = v.to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::F32Be => match (av, dst.first_chunk_mut::<4>()) {
                (ArenaValue::Float(v), Some(c)) => {
                    *c = v.to_bits().to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::F32Le => match (av, dst.first_chunk_mut::<4>()) {
                (ArenaValue::Float(v), Some(c)) => {
                    *c = v.to_bits().to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::F64Be => match (av, dst.first_chunk_mut::<8>()) {
                (ArenaValue::Double(v), Some(c)) => {
                    *c = v.to_bits().to_be_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::F64Le => match (av, dst.first_chunk_mut::<8>()) {
                (ArenaValue::Double(v), Some(c)) => {
                    *c = v.to_bits().to_le_bytes();
                    true
                }
                _ => false,
            },
            AlignedScalarOp::BoolU8 {
                true_rep,
                false_rep,
            } => match (av, dst.first_mut()) {
                (ArenaValue::Boolean(b), Some(out_b)) => {
                    *out_b = if b { true_rep } else { false_rep };
                    true
                }
                _ => false,
            },
            AlignedScalarOp::BoolGeneral => {
                Self::encode_single_aligned_op_cold(schema, fb, step_idx, op, av, bytes_slab, dst)
            }
            AlignedScalarOp::AsciiPlain { replace_invalid }
            | AlignedScalarOp::AsciiTrimOnly {
                replace_invalid, ..
            } => {
                let ArenaValue::String(span) = av else {
                    return false;
                };
                let start = span.offset as usize;
                let end = start.saturating_add(span.len as usize);
                let Some(raw) = bytes_slab.get(start..end) else {
                    return false;
                };
                if raw.len() == dst.len() && raw.is_ascii() {
                    dst.copy_from_slice(raw);
                    true
                } else if replace_invalid {
                    Self::encode_single_aligned_op_cold(
                        schema, fb, step_idx, op, av, bytes_slab, dst,
                    )
                } else {
                    false
                }
            }
            AlignedScalarOp::AsciiTrimRight {
                pad,
                replace_invalid,
                ..
            }
            | AlignedScalarOp::AsciiPadRight {
                pad,
                replace_invalid,
            } => {
                let ArenaValue::String(span) = av else {
                    return false;
                };
                let start = span.offset as usize;
                let end = start.saturating_add(span.len as usize);
                let Some(raw) = bytes_slab.get(start..end) else {
                    return false;
                };
                if raw.is_ascii() && raw.len() <= dst.len() {
                    if let Some(pre) = dst.get_mut(..raw.len()) {
                        pre.copy_from_slice(raw);
                    }
                    if raw.len() < dst.len() {
                        if let Some(post) = dst.get_mut(raw.len()..) {
                            post.fill(pad);
                        }
                    }
                    true
                } else if replace_invalid {
                    Self::encode_single_aligned_op_cold(
                        schema, fb, step_idx, op, av, bytes_slab, dst,
                    )
                } else {
                    false
                }
            }
            AlignedScalarOp::AsciiGeneral => {
                Self::encode_single_aligned_op_cold(schema, fb, step_idx, op, av, bytes_slab, dst)
            }
            AlignedScalarOp::BcdTimeHms { hour12 } => match av {
                ArenaValue::Time(ref t) => {
                    if !t.tz.is_none()
                        || t.frac_digits != 0
                        || t.hour >= 24
                        || t.minute >= 60
                        || t.second >= 60
                    {
                        return false;
                    }
                    let Some(out3) = dst.first_chunk_mut::<3>() else {
                        return false;
                    };
                    let h = if hour12 {
                        match t.hour.checked_rem(12) {
                            Some(0) | None => 12u8,
                            Some(v) => v,
                        }
                    } else {
                        t.hour
                    };
                    *out3 = [
                        ((h / 10) << 4) | (h % 10),
                        ((t.minute / 10) << 4) | (t.minute % 10),
                        ((t.second / 10) << 4) | (t.second % 10),
                    ];
                    true
                }
                ArenaValue::TimeRaw(_) => Self::encode_single_aligned_op_cold(
                    schema, fb, step_idx, op, av, bytes_slab, dst,
                ),
                _ => false,
            },
            AlignedScalarOp::BcdGeneral { .. } => {
                Self::encode_single_aligned_op_cold(schema, fb, step_idx, op, av, bytes_slab, dst)
            }
        }
    }

    /// Outlined cold fallbacks for `encode_single_aligned_op`.
    #[cold]
    #[inline(never)]
    fn encode_single_aligned_op_cold(
        schema: &SemanticSchema,
        fb: &FixedBinarySequencePlan,
        step_idx: usize,
        op: AlignedScalarOp,
        av: ArenaValue,
        bytes_slab: &[u8],
        dst: &mut [u8],
    ) -> bool {
        match op {
            AlignedScalarOp::BoolGeneral => {
                let Some(step) = fb.steps.get(step_idx) else {
                    return false;
                };
                let (
                    ArenaValue::Boolean(b),
                    FixedBinaryScalarCodec::Bool {
                        byte_order,
                        true_rep,
                        false_rep,
                        ..
                    },
                ) = (av, step.codec)
                else {
                    return false;
                };
                let raw = encode_binary_boolean_bits(b, step.bits_per_occ, true_rep, false_rep);
                encode_aligned_int_slice(dst, raw, byte_order)
            }
            AlignedScalarOp::AsciiPlain { replace_invalid }
            | AlignedScalarOp::AsciiTrimOnly {
                replace_invalid, ..
            } => {
                let ArenaValue::String(span) = av else {
                    return false;
                };
                let start = span.offset as usize;
                let end = start.saturating_add(span.len as usize);
                let Some(raw) = bytes_slab.get(start..end) else {
                    return false;
                };
                core::str::from_utf8(raw).is_ok_and(|s| {
                    encode_fixed_ascii_padded_with_policy(
                        dst,
                        s,
                        None,
                        TextJustification::None,
                        replace_invalid,
                    )
                })
            }
            AlignedScalarOp::AsciiTrimRight {
                pad,
                replace_invalid,
                ..
            }
            | AlignedScalarOp::AsciiPadRight {
                pad,
                replace_invalid,
            } => {
                let ArenaValue::String(span) = av else {
                    return false;
                };
                let start = span.offset as usize;
                let end = start.saturating_add(span.len as usize);
                let Some(raw) = bytes_slab.get(start..end) else {
                    return false;
                };
                core::str::from_utf8(raw).is_ok_and(|s| {
                    encode_fixed_ascii_padded_with_policy(
                        dst,
                        s,
                        Some(pad),
                        TextJustification::Left,
                        replace_invalid,
                    )
                })
            }
            AlignedScalarOp::AsciiGeneral => {
                let Some(step) = fb.steps.get(step_idx) else {
                    return false;
                };
                let (
                    ArenaValue::String(span),
                    FixedBinaryScalarCodec::FixedAsciiString {
                        replace_invalid,
                        pad_byte,
                        justification,
                        ..
                    },
                ) = (av, step.codec)
                else {
                    return false;
                };
                let start = span.offset as usize;
                let end = start.saturating_add(span.len as usize);
                let Some(raw) = bytes_slab.get(start..end) else {
                    return false;
                };
                core::str::from_utf8(raw).is_ok_and(|s| {
                    encode_fixed_ascii_padded_with_policy(
                        dst,
                        s,
                        pad_byte,
                        justification,
                        replace_invalid,
                    )
                })
            }
            AlignedScalarOp::BcdTimeHms { .. } => {
                let Some(step) = fb.steps.get(step_idx) else {
                    return false;
                };
                let FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } = step.codec
                else {
                    return false;
                };
                schema
                    .calendar(calendar_id)
                    .and_then(|cal| cal.bcd_layout.as_ref())
                    .is_some_and(|layout| encode_bcd_layout_arena(layout, &av, bytes_slab, dst))
            }
            AlignedScalarOp::BcdGeneral { calendar_id } => schema
                .calendar(calendar_id)
                .and_then(|cal| cal.bcd_layout.as_ref())
                .is_some_and(|layout| encode_bcd_layout_arena(layout, &av, bytes_slab, dst)),
            _ => false,
        }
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
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Expected float",
                    ));
                };
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let ordered = encode_ieee_float32_bits(f, swap);
                self.writer.write_bits(u64::from(ordered), 32)
            }
            FixedBinaryScalarCodec::Float64 { byte_order } => {
                // Extract 64-bit double and write IEEE-754 bits with sequence bit/byte order.
                let ArenaValue::Double(d) = av else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Expected double",
                    ));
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
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Expected boolean",
                    ));
                };
                let bits_usize = usize::from(bits);
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let raw = encode_binary_boolean_bits(b, bits_usize, true_rep, false_rep);
                self.write_ordered_binary_int(raw, bits_usize, swap)
            }
            FixedBinaryScalarCodec::FixedAsciiString {
                byte_len,
                replace_invalid,
                pad_byte,
                justification,
                ..
            } => {
                let ArenaValue::String(span) = av else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Expected string",
                    ));
                };
                let s = arena.str_span(span);
                // Guard against `u32` lengths exceeding host `usize` (e.g., 16/32-bit targets).
                let Ok(len_usize) = usize::try_from(byte_len) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Fixed ASCII length exceeds usize",
                    ));
                };
                // Fast zero-copy path when exact-length pure-ASCII string requires no padding (`AUD-02`).
                if s.len() == len_usize && s.is_ascii() {
                    return self.writer.write_bytes(s.as_bytes());
                }
                // Pad into a 64-byte stack buffer when small; allocate only for longer fields.
                let mut stack = [0u8; 64];
                if let Some(dst) = stack.get_mut(..len_usize) {
                    if !encode_fixed_ascii_padded_with_policy(
                        dst,
                        s,
                        pad_byte,
                        justification,
                        replace_invalid,
                    ) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Invalid fixed ASCII padding",
                        ));
                    }
                    self.writer.write_bytes(dst)
                } else {
                    // Fallback heap buffer for padded ASCII fields wider than 64 bytes.
                    let mut heap = alloc::vec![0u8; len_usize];
                    if !encode_fixed_ascii_padded_with_policy(
                        &mut heap,
                        s,
                        pad_byte,
                        justification,
                        replace_invalid,
                    ) {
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
    expected_name_id: Option<u32>,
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
    // Single-integer name match when arena is bound to the schema's `LinearBytecodePlan::qnames`.
    let name_ok = match expected_name_id {
        Some(eid) => node.name_id().0 == eid,
        None => arena.node_name(node) == Some(expected_name),
    };
    // Reject both name mismatches and unexpected child subtrees under a simple step.
    if !name_ok || node.first_child != ARENA_NONE {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Expected simple element '{}', found '{}'",
                expected_name.local_name,
                arena
                    .node_name(node)
                    .map_or("<unknown>", |n| n.local_name.as_str())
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
pub(super) fn extract_arena_scalar(
    node: &ArenaNode,
    expected_name: &QName,
) -> DFDLResult<ArenaValue> {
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
        if bits == 0 {
            return false;
        }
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
    let fits_unsigned = |v: u64| -> bool {
        if bits == 0 {
            return false;
        }
        bits >= 64 || v <= (1u64 << (bits as u32)).saturating_sub(1)
    };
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
        (DfdlSimpleType::Long, ArenaValue::Long(v)) if fits_signed(i128::from(v)) => Some(v as u64),
        // Unsigned integer variants: zero-extend into `u64`.
        (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v))
            if fits_unsigned(u64::from(v)) =>
        {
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

/// Unit tests verifying direct arena unparsing parity, zero-allocation sink reuse,
/// `dfdl:outputValueCalc` / expression-count / choice / explicit `fillByte` handling,
/// ineligible-schema delegation, and `DirectArenaUnparser` stack size invariants.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::InfosetArena;
    use dfdl_core::io::{BitWriter, ByteOrder, VecByteSink};
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::{LengthKind, LengthUnits, Representation};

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

    /// Verifies Wave 9 unparser conformance fixes:
    /// - `fixed_term_bit_width` returns `Some(32)` for implicit binary `xs:boolean` (DFDL §13.10).
    /// - `DirectArenaUnparser` pads short explicit `xs:hexBinary` with `dfdl:fillByte`.
    /// - `EncodingKind::Ucs2Be` / `Ucs2Le` use 2-byte fixed width in `fill_unit_bytes`.
    ///
    /// Verifies `DirectArenaUnparser` stays within the 64-byte stack footprint bound.
    #[test]
    fn test_direct_arena_unparser_stack_footprint() {
        assert!(core::mem::size_of::<DirectArenaUnparser<'_, '_, VecByteSink>>() <= 64);
    }

    /// Verifies Wave 9 unparser conformance fixes:
    #[test]
    fn test_wave9_unparser_conformance_fixes() {
        use dfdl_sir::types::{LengthKind, LengthUnits};

        // 1. Implicit binary `xs:boolean` has 32-bit default width (DFDL §13.10).
        let mut sb_bool = SchemaBuilder::new();
        let b_id = sb_bool
            .add_term_with_props(
                QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props(),
            )
            .unwrap();
        sb_bool.set_root(b_id);
        let bool_sch = sb_bool.build_semantic().unwrap();
        assert_eq!(
            crate::UnparserEngine::fixed_term_bit_width(&bool_sch, b_id),
            Some(32)
        );

        // 2. Short explicit `xs:hexBinary` pads trailing bytes with `fillByte` (0xFF).
        let mut sb_hex = SchemaBuilder::new();
        let mut hex_props = bin_props();
        hex_props.length_kind = LengthKind::Explicit;
        hex_props.length = Some(4);
        hex_props.length_units = LengthUnits::Bytes;
        hex_props.fill_byte = 0xFF;
        hex_props.fill_byte_defined = true;
        let h_id = sb_hex
            .add_term_with_props(
                QName::local("hex"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hex"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                hex_props,
            )
            .unwrap();
        sb_hex.set_root(h_id);
        let hex_sch = sb_hex.build_semantic().unwrap();
        let mut arena = InfosetArena::new();
        let span = arena.push_bytes(&[0xAB, 0xCD]).unwrap();
        arena
            .push_simple_arena_value(
                QName::local("hex"),
                ArenaValue::HexBinary(span),
                false,
                None,
            )
            .unwrap();
        let mut sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&hex_sch, &mut w, &arena).unwrap();
        }
        assert_eq!(sink.as_slice(), &[0xAB, 0xCD, 0xFF, 0xFF]);

        // 3. UCS-2BE / UCS-2LE character unit byte width is 2 bytes.
        assert_eq!(
            dfdl_core::encoding::encoding_char_width_bits(
                dfdl_core::encoding::EncodingKind::Ucs2Be
            ) / 8,
            2
        );
        assert_eq!(
            dfdl_core::encoding::encoding_char_width_bits(
                dfdl_core::encoding::EncodingKind::Ucs2Le
            ) / 8,
            2
        );
    }

    /// Verifies `schema_supports_direct_arena_unparse` accepts fixed binary and rejects delimited text.
    #[test]
    fn test_schema_supports_direct_arena_unparse_eligibility() {
        // Fixed binary schema -> eligible.
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        let id = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        sb.set_root(id);
        let bin_schema = sb.build_semantic().unwrap();
        assert!(schema_supports_direct_arena_unparse(&bin_schema));

        // Delimited text schema -> ineligible (falls back via delegation).
        let mut sb2 = SchemaBuilder::new();
        let text_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let tid = sb2
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                text_props,
            )
            .unwrap();
        sb2.set_root(tid);
        let text_schema = sb2.build_semantic().unwrap();
        assert!(!schema_supports_direct_arena_unparse(&text_schema));
    }
}
